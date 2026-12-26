//! SQLite 永続化。DB はアプリのデータディレクトリの belph.db。起動時にマイグレーションする。

use crate::models::*;
use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

pub struct Store {
    conn: Mutex<Connection>,
    /// 新着になってから、まだ図に流していないチケット。どこから書き込んでもここを通るので、エンジンは探しに行かなくてよい
    arrivals: Mutex<BTreeSet<i64>>,
    /// arrivals に足した合図
    pub arrived: tokio::sync::Notify,
}

/// 現在時刻（RFC3339, ローカルタイムゾーン）
pub fn now_rfc3339() -> String {
    chrono::Local::now().to_rfc3339()
}

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    executor TEXT NOT NULL,
    status_line TEXT NOT NULL DEFAULT '',
    activity TEXT NOT NULL DEFAULT '',
    blocker TEXT,
    needs TEXT,
    result TEXT,
    source TEXT NOT NULL DEFAULT 'chat',
    source_url TEXT,
    cwd TEXT,
    session_id TEXT,
    priority INTEGER NOT NULL DEFAULT 1,
    due TEXT,
    cost_usd REAL NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_tasks_status ON tasks(status);
CREATE INDEX idx_tasks_source_url ON tasks(source_url);
CREATE INDEX idx_tasks_session ON tasks(session_id);

CREATE TABLE task_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX idx_task_events_task ON task_events(task_id, id);

CREATE TABLE approvals (
    id TEXT PRIMARY KEY,
    task_id INTEGER,
    requester TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    input TEXT NOT NULL,
    summary TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    decided_at TEXT
);
CREATE INDEX idx_approvals_status ON approvals(status);

CREATE TABLE chat (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    role TEXT NOT NULL,
    text TEXT NOT NULL,
    at TEXT NOT NULL
);

CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL
);
"#, r#"
-- 並び順。既存のタスクは今までの並び（優先度 → 古い順）を初期値にして、見た目を変えない
ALTER TABLE tasks ADD COLUMN rank REAL NOT NULL DEFAULT 0;
UPDATE tasks SET rank = (
    SELECT r FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY priority DESC, created_at ASC, id ASC) AS r FROM tasks) x
    WHERE x.id = tasks.id
);
CREATE INDEX idx_tasks_rank ON tasks(rank);
"#, r#"
-- PR のマージ前確認（gate.rs）。PR ごとに確認のチケット・確認を始めた head・修正のチケット・修正の回数を持つ
CREATE TABLE pr_gates (
    pr_url TEXT PRIMARY KEY,
    task_id INTEGER NOT NULL,
    checked_sha TEXT,
    fix_task_id INTEGER,
    rounds INTEGER NOT NULL DEFAULT 0
);
"#, r#"
-- 確認役が head ごとに提出したチェックリストの結果（items は CheckResult の JSON 配列）
CREATE TABLE pr_checks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL,
    pr_url TEXT NOT NULL,
    head TEXT NOT NULL,
    summary TEXT NOT NULL,
    items TEXT NOT NULL,
    created_at TEXT NOT NULL,
    comment_url TEXT
);
CREATE INDEX idx_pr_checks_task ON pr_checks(task_id, id);
"#, r#"
-- 同じ head で確認し直した時に、前の確認のチェックリストの結果を使わないための境目（gate.rs の current_check）
ALTER TABLE pr_gates ADD COLUMN check_after INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 開発の工程（models::DevPhase）。開発でないタスクは NULL
ALTER TABLE tasks ADD COLUMN phase TEXT;
"#, r#"
-- Automaton Engine の状態（models::AutomatonState の JSON）
CREATE TABLE automaton (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL
);
"#, r#"
-- 推進（automaton.rs）がチケットごとに持つ状態。見張る PR・Issue、次に再開する時の指示、これより前には着手しない時刻
CREATE TABLE task_drive (
    task_id INTEGER PRIMARY KEY,
    watch_url TEXT,
    watch_until TEXT,
    next_instructions TEXT,
    not_before TEXT
);
"#, r#"
-- オートメーションの図（workflow::Workflow の JSON）。無ければ既定の図
CREATE TABLE workflow (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    json TEXT NOT NULL
);
"#, r#"
-- レビューの結論・修正の終わりを、オートメーションの図に1回だけ流したか（gate.rs の finished）
ALTER TABLE pr_gates ADD COLUMN judged INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pr_gates ADD COLUMN fix_seen INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 実行役の順番待ち。図の AI エージェント（チケットの会話で作業させる）か推進役が、このチケットをこの指示で動かすと決めた（空き枠ができ次第動かす）
ALTER TABLE task_drive ADD COLUMN worker TEXT;"#, r#"
-- 受け入れ要件の項目ごとの、チケットの最新の結果（実行役が report で出したもの。受け取らなかった提出の結果も残す）。
-- 画面で段階ごとに ✓ ✗ を出す。確認役が PR に出した結果は pr_checks にある
CREATE TABLE task_checks (
    task_id INTEGER NOT NULL,
    phase TEXT NOT NULL,
    item_id TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    checked TEXT NOT NULL,
    evidence TEXT NOT NULL,
    fix TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY (task_id, phase, item_id)
);
-- PR のレビュー・修正のチケットは、確認役が確かめる段階（review）に置く（前は QA に置いていた）
UPDATE tasks SET phase = 'review' WHERE source IN ('pr_gate', 'pr_fix') AND phase IS NOT NULL;"#, r#"
-- チケットごとの段階の並び（models::PhaseRule の JSON 配列）。NULL はまだ決めていない、[] は段階を踏まないと決めた。
-- 既存のチケットには、この後すぐ Rust（backfill_plans）が今の設定から写して入れる
ALTER TABLE tasks ADD COLUMN plan TEXT;
-- チケットが確認役の段階に入る時に出した PR（その PR のレビューとチケットを結ぶ）
CREATE TABLE task_prs (
    task_id INTEGER PRIMARY KEY,
    pr_url TEXT NOT NULL
);"#, r#"
-- オートメーションの実行の記録（runlog.rs。models::AutomationRun の JSON）。ファンクションごとに直近の分だけを残す
CREATE TABLE automation_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    state TEXT NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX idx_automation_runs_root ON automation_runs(root, at_ms);
CREATE TABLE automation_run_functions (
    function TEXT NOT NULL,
    run_id INTEGER NOT NULL REFERENCES automation_runs(id) ON DELETE CASCADE,
    PRIMARY KEY (function, run_id)
);
CREATE INDEX idx_automation_run_functions_run ON automation_run_functions(run_id);
"#];

/// チケットごとの段階の並び（plan 列）を足したマイグレーションの番号（1始まり）。これを通った時に1度だけ、既存のチケットの plan を埋める
const PLAN_MIGRATION: usize = 13;

/// 段階の並びをチケットが持つようにする前のチケットに、plan を入れる。
/// - 段階のあるチケット: その時の設定の段階をそのまま写す（今までと同じ並びで進む）
/// - PR のレビュー・修正のチケット: 確認役の段階だけ
/// - 段階の無いチケット: 空（段階を踏まないと決めた扱い。計画役が既存のチケットを一斉に見に行かないように）
fn backfill_plans(conn: &Connection) -> Result<()> {
    let json: Option<String> = conn.query_row("SELECT json FROM settings WHERE id = 1", [], |r| r.get(0)).optional()?;
    let mut settings: Settings = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    // チケットが踏んでいたのは保存してあった並び。normalize が足したレビューの型は、別の確認役の段階が既にあれば並びに入れない
    // （並びに確認役の段階が2つになる）
    let added_review = !settings.phase_rules.iter().any(|r| r.phase == crate::phases::PR_REVIEW)
        && settings.phase_rules.iter().any(|r| r.verifier == crate::models::Verifier::Reviewer);
    crate::phases::normalize(&mut settings);
    if added_review {
        settings.phase_rules.retain(|r| r.phase != crate::phases::PR_REVIEW);
    }
    let review: Vec<&PhaseRule> = crate::phases::review_stage(&settings.phase_rules).into_iter().collect();
    conn.execute(
        "UPDATE tasks SET plan = ?1 WHERE plan IS NULL AND source IN ('pr_gate', 'pr_fix')",
        params![serde_json::to_string(&review)?],
    )?;
    let ids: Vec<&str> = settings.phase_rules.iter().map(|r| r.phase.as_str()).collect();
    if let Some(first) = ids.first() {
        // 設定から消された段階にいたチケットは、並びの最初の段階に置く（今の段階は、必ず並びの中にある）
        let known = ids.iter().map(|id| format!("'{id}'")).collect::<Vec<_>>().join(",");
        conn.execute(&format!("UPDATE tasks SET phase = ?1 WHERE plan IS NULL AND phase IS NOT NULL AND phase NOT IN ({known})"), params![first])?;
        conn.execute("UPDATE tasks SET plan = ?1 WHERE plan IS NULL AND phase IS NOT NULL", params![serde_json::to_string(&settings.phase_rules)?])?;
    }
    // 段階の無いチケット（と、段階の型が1つも無い設定での全てのチケット）は、段階を踏まない
    conn.execute("UPDATE tasks SET plan = '[]', phase = NULL WHERE plan IS NULL", [])?;
    Ok(())
}

// comment_url 列は PR にコメントを書いていた頃の名残（使わない）
const PR_CHECK_COLUMNS: &str = "id, task_id, pr_url, head, summary, items, created_at";

fn pr_check_from_row(r: &rusqlite::Row) -> rusqlite::Result<PrCheck> {
    let items: String = r.get(5)?;
    Ok(PrCheck {
        id: r.get(0)?,
        task_id: r.get(1)?,
        pr_url: r.get(2)?,
        head: r.get(3)?,
        summary: r.get(4)?,
        items: serde_json::from_str(&items)
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e)))?,
        created_at: r.get(6)?,
    })
}

/// 初期設定の対話の章の数（Settings.onboarding_chapter の上限）
const ONBOARDING_CHAPTERS: u8 = 4;
/// 並び順の間隔がこれより詰まったら全体を振り直す
const RANK_EPSILON: f64 = 1e-6;
/// 「未完了」として並びを考える状態
const OPEN_STATUSES: &str = "'todo','running','needs_you','blocked'";

const TASK_COLUMNS: &str = "id, title, detail, status, executor, status_line, activity, blocker, needs, result, \
     source, source_url, cwd, session_id, priority, due, cost_usd, created_at, updated_at, rank, phase, plan";

fn read_automaton(conn: &Connection) -> Result<AutomatonState> {
    let json: Option<String> = conn.query_row("SELECT json FROM automaton WHERE id = 1", [], |r| r.get(0)).optional()?;
    Ok(match json {
        Some(j) => serde_json::from_str(&j).context("automaton の JSON が壊れています")?,
        None => AutomatonState::default(),
    })
}

fn write_run(conn: &Connection, run: &mut AutomationRun) -> Result<()> {
    let at_ms = chrono::DateTime::parse_from_rfc3339(&run.last_at).context("実行の記録の時刻が不正です")?.timestamp_millis();
    let state = serde_json::to_value(run.state)?.as_str().unwrap_or_default().to_string();
    let row = params![run.root(), at_ms, state, serde_json::to_string(run)?];
    if run.id == 0 {
        conn.execute("INSERT INTO automation_runs (root, at_ms, state, json) VALUES (?1, ?2, ?3, ?4)", row)?;
        run.id = conn.last_insert_rowid();
    } else {
        conn.execute(
            "UPDATE automation_runs SET root = ?1, at_ms = ?2, state = ?3, json = ?4 WHERE id = ?5",
            params![run.root(), at_ms, state, serde_json::to_string(run)?, run.id],
        )?;
    }
    for f in &run.functions {
        conn.execute("INSERT OR IGNORE INTO automation_run_functions (function, run_id) VALUES (?1, ?2)", params![f, run.id])?;
        // 動いている記録は、古くても捨てない
        conn.execute(
            "DELETE FROM automation_run_functions WHERE function = ?1 AND run_id IN (
                 SELECT r.id FROM automation_run_functions f JOIN automation_runs r ON r.id = f.run_id
                 WHERE f.function = ?1 AND r.state != 'running' ORDER BY r.at_ms DESC, r.id DESC LIMIT -1 OFFSET ?2)",
            params![f, crate::runlog::KEEP],
        )?;
    }
    conn.execute("DELETE FROM automation_runs WHERE id NOT IN (SELECT run_id FROM automation_run_functions)", [])?;
    Ok(())
}

const PR_GATE_COLUMNS: &str = "pr_url, task_id, checked_sha, fix_task_id, rounds, check_after, judged, fix_seen";

fn pr_gate_from_row(r: &Row) -> rusqlite::Result<PrGate> {
    Ok(PrGate {
        pr_url: r.get(0)?,
        task_id: r.get(1)?,
        checked_sha: r.get(2)?,
        fix_task_id: r.get(3)?,
        rounds: r.get(4)?,
        check_after: r.get(5)?,
        judged: r.get(6)?,
        fix_seen: r.get(7)?,
    })
}

fn task_from_row(r: &Row) -> rusqlite::Result<Task> {
    let status: String = r.get(3)?;
    let executor: String = r.get(4)?;
    Ok(Task {
        id: r.get(0)?,
        title: r.get(1)?,
        detail: r.get(2)?,
        status: TaskStatus::parse(&status).unwrap_or(TaskStatus::Todo),
        executor: Executor::parse(&executor).unwrap_or(Executor::Background),
        status_line: r.get(5)?,
        activity: r.get(6)?,
        blocker: r.get(7)?,
        needs: r.get(8)?,
        result: r.get(9)?,
        source: r.get(10)?,
        source_url: r.get(11)?,
        cwd: r.get(12)?,
        session_id: r.get(13)?,
        priority: r.get(14)?,
        due: r.get(15)?,
        cost_usd: r.get(16)?,
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
        rank: r.get(19)?,
        phase: r.get::<_, Option<String>>(20)?.as_deref().and_then(DevPhase::parse),
        // 読めない並びは、段階を踏まないチケットとして扱う（計画役に決め直させない）
        plan: r.get::<_, Option<String>>(21)?.map(|j| serde_json::from_str(&j).unwrap_or_default()),
    })
}

fn approval_from_row(r: &Row) -> rusqlite::Result<Approval> {
    let input: String = r.get(4)?;
    let status: String = r.get(6)?;
    Ok(Approval {
        id: r.get(0)?,
        task_id: r.get(1)?,
        requester: r.get(2)?,
        tool_name: r.get(3)?,
        input: serde_json::from_str(&input).unwrap_or(serde_json::Value::Null),
        summary: r.get(5)?,
        status: ApprovalStatus::parse(&status).unwrap_or(ApprovalStatus::Expired),
        created_at: r.get(7)?,
        decided_at: r.get(8)?,
    })
}

const APPROVAL_COLUMNS: &str = "id, task_id, requester, tool_name, input, summary, status, created_at, decided_at";

/// Some("") → NULL, Some(x) → x
fn nullable(v: Option<String>) -> Option<Option<String>> {
    v.map(|s| if s.is_empty() { None } else { Some(s) })
}

fn clamp_priority(p: i64) -> i64 {
    p.clamp(0, 2)
}

fn rank_of(conn: &Connection, id: i64) -> rusqlite::Result<Option<f64>> {
    conn.query_row("SELECT rank FROM tasks WHERE id = ?1", [id], |r| r.get(0)).optional()
}

fn set_rank(conn: &Connection, id: i64, rank: f64) -> rusqlite::Result<()> {
    conn.execute("UPDATE tasks SET rank = ?1 WHERE id = ?2", params![rank, id]).map(drop)
}

/// id 以外の全タスクより下の rank
fn rank_after_all(conn: &Connection, id: i64) -> rusqlite::Result<f64> {
    let max: Option<f64> = conn.query_row("SELECT MAX(rank) FROM tasks WHERE id != ?1", [id], |r| r.get(0))?;
    Ok(max.map_or(1.0, |m| m + 1.0))
}

/// id を before_id の直前に置く（直前のタスクとの中間）。間隔が詰まっていたら全体を振り直してからやり直す
fn place_before(conn: &Connection, id: i64, before_id: i64) -> rusqlite::Result<()> {
    for _ in 0..2 {
        let before: f64 = conn.query_row("SELECT rank FROM tasks WHERE id = ?1", [before_id], |r| r.get(0))?;
        let prev: Option<f64> = conn.query_row(
            "SELECT MAX(rank) FROM tasks WHERE rank < ?1 AND id != ?2",
            params![before, id],
            |r| r.get(0),
        )?;
        let rank = prev.map_or(before - 1.0, |p| (p + before) / 2.0);
        if before - rank >= RANK_EPSILON {
            return set_rank(conn, id, rank);
        }
        renumber_ranks(conn)?;
    }
    Ok(())
}

/// 今の並びのまま rank を 1, 2, 3… に振り直す
fn renumber_ranks(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "UPDATE tasks SET rank = (SELECT r FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY rank ASC, id ASC) AS r FROM tasks) x \
         WHERE x.id = tasks.id)",
    )
}

/// 新しいタスクの差し込み位置: 未完了のうち、自分より優先度の低い最初のチケットの直前。無ければ一番下
fn place_by_priority(conn: &Connection, id: i64, priority: i64) -> rusqlite::Result<()> {
    let lower: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM tasks WHERE id != ?1 AND priority < ?2 AND status IN ({OPEN_STATUSES}) \
                 ORDER BY rank ASC, id ASC LIMIT 1"
            ),
            params![id, priority],
            |r| r.get(0),
        )
        .optional()?;
    match lower {
        Some(b) => place_before(conn, id, b),
        None => set_rank(conn, id, rank_after_all(conn, id)?),
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            conn.execute_batch(sql).with_context(|| format!("migration {}", i + 1))?;
            if i + 1 == PLAN_MIGRATION {
                backfill_plans(&conn).context("既存のチケットの段階の並び")?;
            }
            conn.pragma_update(None, "user_version", (i + 1) as i64)?;
        }
        Ok(Store { conn: Mutex::new(conn), arrivals: Mutex::default(), arrived: tokio::sync::Notify::new() })
    }

    // ---- tasks ----

    fn note_arrivals(&self, ids: impl IntoIterator<Item = i64>) {
        self.arrivals.lock().unwrap().extend(ids);
        self.arrived.notify_one();
    }

    /// 今ある新着を全部、新着になったものとして数え直す（起動した時・図を保存した時）
    pub fn note_all_arrivals(&self) -> Result<()> {
        self.note_arrivals(self.list_tasks(Some(&[TaskStatus::Todo]), false)?.into_iter().map(|t| t.id));
        Ok(())
    }

    /// 新着になったチケットを取り出す
    pub fn take_arrivals(&self) -> BTreeSet<i64> {
        std::mem::take(&mut *self.arrivals.lock().unwrap())
    }

    /// 今は流せなかったチケットを戻す。合図は出さない（次の時計で流し直す）
    pub fn put_back_arrivals(&self, ids: impl IntoIterator<Item = i64>) {
        self.arrivals.lock().unwrap().extend(ids);
    }

    pub fn create_task(&self, t: NewTask) -> Result<Task> {
        let title = t.title.trim();
        if title.is_empty() {
            return Err(anyhow!("タスクの題が空です"));
        }
        let now = now_rfc3339();
        let priority = clamp_priority(t.priority.unwrap_or(1));
        // テストでは、段階だけ指定したチケットに初期の段階の並びを持たせる（本番では、作る側が必ず plan を決めて渡す）
        let plan = t.plan.clone();
        #[cfg(test)]
        let plan = plan.or_else(|| t.phase.map(|_| crate::phases::default_rules()));
        let plan = plan.as_ref().map(serde_json::to_string).transpose()?;
        let id = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tasks (title, detail, status, executor, status_line, blocker, needs, source, source_url, \
                 cwd, priority, due, created_at, updated_at, phase, plan) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13,?14,?15)",
                params![
                    title,
                    t.detail,
                    t.status.unwrap_or(TaskStatus::Todo).as_str(),
                    t.executor.unwrap_or(Executor::Background).as_str(),
                    t.status_line,
                    t.blocker.filter(|s| !s.is_empty()),
                    t.needs.filter(|s| !s.is_empty()),
                    t.source.filter(|s| !s.is_empty()).unwrap_or_else(|| "chat".into()),
                    t.source_url.filter(|s| !s.is_empty()),
                    t.cwd.filter(|s| !s.is_empty()),
                    priority,
                    t.due.filter(|s| !s.is_empty()),
                    now,
                    t.phase.map(DevPhase::as_str),
                    plan,
                ],
            )?;
            let id = conn.last_insert_rowid();
            place_by_priority(&conn, id, priority)?;
            id
        };
        let task = self.get_task(id)?.ok_or_else(|| anyhow!("作成したタスク #{id} が読めません"))?;
        if task.status == TaskStatus::Todo {
            self.note_arrivals([id]);
        }
        Ok(task)
    }

    pub fn get_task(&self, id: i64) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(&format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"), [id], task_from_row)
            .optional()?)
    }

    pub fn find_task_by_source_url(&self, url: &str) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE source_url = ?1 ORDER BY id DESC LIMIT 1"),
                [url],
                task_from_row,
            )
            .optional()?)
    }

    pub fn find_task_by_session(&self, session_id: &str) -> Result<Option<Task>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE session_id = ?1 ORDER BY id DESC LIMIT 1"),
                [session_id],
                task_from_row,
            )
            .optional()?)
    }

    /// statuses が Some ならその状態だけ。None なら include_closed に従い全状態 or 未完了のみ。
    /// 並び: priority 降順 → created_at 昇順
    pub fn list_tasks(&self, statuses: Option<&[TaskStatus]>, include_closed: bool) -> Result<Vec<Task>> {
        let wanted: Vec<&str> = match statuses {
            Some(list) => list.iter().map(|s| s.as_str()).collect(),
            None if include_closed => vec![],
            None => vec!["todo", "running", "needs_you", "blocked"],
        };
        let where_clause = if wanted.is_empty() {
            String::new()
        } else {
            let marks = (1..=wanted.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            format!("WHERE status IN ({marks})")
        };
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks {where_clause} ORDER BY rank ASC, id ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(wanted.iter()), task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// ボード表示用: 未完了の全件 + 直近7日に更新された done/dropped
    pub fn list_board_tasks(&self) -> Result<Vec<Task>> {
        let since = (chrono::Local::now() - chrono::Duration::days(7)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks \
             WHERE status NOT IN ('done','dropped') OR updated_at >= ?1 \
             ORDER BY rank ASC, id ASC"
        ))?;
        let rows = stmt.query_map([since], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 存在しない id はエラー。updated_at を更新する
    pub fn update_task(&self, id: i64, patch: TaskPatch) -> Result<Task> {
        // 着手できるかを決める項目に触る時だけ、前の中身と比べる
        let before = if patch.status.is_some() || patch.executor.is_some() || patch.plan.is_some() { self.get_task(id)? } else { None };
        let mut sets: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut push = |col: &str, v: rusqlite::types::Value| {
            values.push(v);
            sets.push(format!("{col} = ?{}", values.len()));
        };
        use rusqlite::types::Value as V;
        let text = |s: String| V::Text(s);
        let opt_text = |o: Option<String>| o.map(V::Text).unwrap_or(V::Null);

        if let Some(v) = patch.title {
            let v = v.trim().to_string();
            if v.is_empty() {
                return Err(anyhow!("タスクの題を空にはできません"));
            }
            push("title", text(v));
        }
        if let Some(v) = patch.detail {
            push("detail", text(v));
        }
        if let Some(v) = patch.status {
            push("status", text(v.as_str().into()));
        }
        if let Some(v) = patch.executor {
            push("executor", text(v.as_str().into()));
        }
        if let Some(v) = patch.status_line {
            push("status_line", text(v));
        }
        if let Some(v) = patch.activity {
            push("activity", text(v));
        }
        if let Some(v) = nullable(patch.blocker) {
            push("blocker", opt_text(v));
        }
        if let Some(v) = nullable(patch.needs) {
            push("needs", opt_text(v));
        }
        if let Some(v) = nullable(patch.result) {
            push("result", opt_text(v));
        }
        if let Some(v) = nullable(patch.source_url) {
            push("source_url", opt_text(v));
        }
        if let Some(v) = nullable(patch.cwd) {
            push("cwd", opt_text(v));
        }
        if let Some(v) = nullable(patch.session_id) {
            push("session_id", opt_text(v));
        }
        if let Some(v) = patch.priority {
            push("priority", V::Integer(clamp_priority(v)));
        }
        if let Some(v) = nullable(patch.due) {
            push("due", opt_text(v));
        }
        if let Some(v) = patch.phase {
            push("phase", opt_text(v.map(|p| p.as_str().to_string())));
        }
        if let Some(v) = patch.plan {
            push("plan", text(serde_json::to_string(&v)?));
        }
        push("updated_at", text(now_rfc3339()));
        values.push(V::Integer(id));
        let sql = format!("UPDATE tasks SET {} WHERE id = ?{}", sets.join(", "), values.len());
        let changed = {
            let conn = self.conn.lock().unwrap();
            conn.execute(&sql, rusqlite::params_from_iter(values.iter()))?
        };
        if changed == 0 {
            return Err(anyhow!("タスク #{id} が見つかりません"));
        }
        let task = self.get_task(id)?.ok_or_else(|| anyhow!("タスク #{id} が見つかりません"))?;
        let changed = before.is_some_and(|b| (b.status, b.executor, &b.plan) != (task.status, task.executor, &task.plan));
        if changed && task.status == TaskStatus::Todo {
            self.note_arrivals([id]);
        }
        Ok(task)
    }

    /// 並べ替え。id を before_id の直前に置く。before_id が None なら一番下。
    /// 並びは全タスク共通の rank なので、同じ列（状態）のチケットを before_id に渡せば列の中で動く
    pub fn move_task(&self, id: i64, before_id: Option<i64>) -> Result<Task> {
        {
            let conn = self.conn.lock().unwrap();
            if rank_of(&conn, id)?.is_none() {
                return Err(anyhow!("タスク #{id} が見つかりません"));
            }
            match before_id {
                Some(b) if b == id => {}
                Some(b) => {
                    if rank_of(&conn, b)?.is_none() {
                        return Err(anyhow!("タスク #{b} が見つかりません"));
                    }
                    place_before(&conn, id, b)?;
                }
                None => set_rank(&conn, id, rank_after_all(&conn, id)?)?,
            }
        }
        self.get_task(id)?.ok_or_else(|| anyhow!("タスク #{id} が見つかりません"))
    }

    pub fn get_pr_gate(&self, pr_url: &str) -> Result<Option<PrGate>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {PR_GATE_COLUMNS} FROM pr_gates WHERE pr_url = ?1"),
                [pr_url],
                pr_gate_from_row,
            )
            .optional()?)
    }

    pub fn list_pr_gates(&self) -> Result<Vec<PrGate>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {PR_GATE_COLUMNS} FROM pr_gates ORDER BY pr_url"))?;
        let rows = stmt.query_map([], pr_gate_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn save_pr_gate(&self, g: &PrGate) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!(
                "INSERT INTO pr_gates ({PR_GATE_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(pr_url) DO UPDATE SET task_id = excluded.task_id, checked_sha = excluded.checked_sha,
                   fix_task_id = excluded.fix_task_id, rounds = excluded.rounds, check_after = excluded.check_after,
                   judged = excluded.judged, fix_seen = excluded.fix_seen"
            ),
            params![g.pr_url, g.task_id, g.checked_sha, g.fix_task_id, g.rounds, g.check_after, g.judged, g.fix_seen],
        )?;
        Ok(())
    }

    pub fn add_pr_check(&self, task_id: i64, pr_url: &str, head: &str, summary: &str, items: &[CheckResult]) -> Result<PrCheck> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO pr_checks (task_id, pr_url, head, summary, items, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![task_id, pr_url, head, summary, serde_json::to_string(items)?, now_rfc3339()],
        )?;
        let id = conn.last_insert_rowid();
        drop(conn);
        self.get_pr_check(id)?.ok_or_else(|| anyhow!("レビュー結果 {id} が見つかりません"))
    }

    pub fn get_pr_check(&self, id: i64) -> Result<Option<PrCheck>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(&format!("SELECT {PR_CHECK_COLUMNS} FROM pr_checks WHERE id = ?1"), [id], pr_check_from_row).optional()?)
    }

    /// 確認のチケットの最新の結果
    pub fn latest_pr_check(&self, task_id: i64) -> Result<Option<PrCheck>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {PR_CHECK_COLUMNS} FROM pr_checks WHERE task_id = ?1 ORDER BY id DESC LIMIT 1"),
                [task_id],
                pr_check_from_row,
            )
            .optional()?)
    }

    // ---- 受け入れ要件の結果（task_checks） ----

    /// 項目ごとの結果を残す（同じ項目は新しい結果で置き換える）
    pub fn save_task_checks(&self, task_id: i64, phase: DevPhase, results: &[CheckResult]) -> Result<()> {
        let at = now_rfc3339();
        let conn = self.conn.lock().unwrap();
        for r in results {
            let status = serde_json::to_value(r.status)?.as_str().unwrap_or_default().to_string();
            conn.execute(
                "INSERT INTO task_checks (task_id, phase, item_id, title, status, checked, evidence, fix, at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) \
                 ON CONFLICT(task_id, phase, item_id) DO UPDATE SET title = excluded.title, status = excluded.status, \
                 checked = excluded.checked, evidence = excluded.evidence, fix = excluded.fix, at = excluded.at",
                params![task_id, phase.as_str(), r.id, r.title, status, r.checked, r.evidence, r.fix, at],
            )?;
        }
        Ok(())
    }

    /// チケットの、挙げた段階以外の結果を消す（段階の並びを決め直して、無くなった段階）
    pub fn keep_task_checks(&self, task_id: i64, keep: &[DevPhase]) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT phase FROM task_checks WHERE task_id = ?1")?;
        let have: Vec<String> = stmt.query_map([task_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for p in have.iter().filter(|p| !keep.iter().any(|k| k.as_str() == p.as_str())) {
            conn.execute("DELETE FROM task_checks WHERE task_id = ?1 AND phase = ?2", params![task_id, p])?;
        }
        Ok(())
    }

    /// チケットが確認役の段階に入る時に出した PR を覚える
    pub fn set_task_pr(&self, task_id: i64, pr_url: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT INTO task_prs (task_id, pr_url) VALUES (?1, ?2) ON CONFLICT(task_id) DO UPDATE SET pr_url = excluded.pr_url", params![task_id, pr_url])?;
        Ok(())
    }

    pub fn get_task_pr(&self, task_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT pr_url FROM task_prs WHERE task_id = ?1", [task_id], |r| r.get(0)).optional()?)
    }

    /// その PR を、確認役の段階に入る時に出したチケット（複数あれば新しい方）
    pub fn task_of_pr(&self, pr_url: &str) -> Result<Option<i64>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT task_id FROM task_prs WHERE pr_url = ?1 ORDER BY task_id DESC LIMIT 1", [pr_url], |r| r.get(0)).optional()?)
    }

    /// チケットの、挙げた段階の結果を消す（手戻りで確かめ直す段階）
    pub fn clear_task_checks(&self, task_id: i64, phases: &[DevPhase]) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        for p in phases {
            conn.execute("DELETE FROM task_checks WHERE task_id = ?1 AND phase = ?2", params![task_id, p.as_str()])?;
        }
        Ok(())
    }

    /// ボードに出るチケット（list_board_tasks と同じ範囲）の結果。チケットごとに、出された順
    pub fn list_board_task_checks(&self) -> Result<Vec<TaskCheck>> {
        let since = (chrono::Local::now() - chrono::Duration::days(7)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT c.task_id, c.phase, c.item_id, c.title, c.status, c.checked, c.evidence, c.fix, c.at FROM task_checks c \
             JOIN tasks t ON t.id = c.task_id WHERE t.status NOT IN ('done','dropped') OR t.updated_at >= ?1 ORDER BY c.task_id, c.rowid",
        )?;
        let rows = stmt.query_map([since], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (task_id, phase, id, title, status, checked, evidence, fix, at) = row?;
            // 読めない行（id に使えない段階・知らない結果）は出さない
            let (Some(phase), Ok(status)) = (DevPhase::parse(&phase), serde_json::from_value(serde_json::Value::String(status))) else { continue };
            out.push(TaskCheck { task_id, phase, id, title, status, checked, evidence, fix, at, head: None, stale: false });
        }
        Ok(out)
    }

    pub fn add_task_cost(&self, id: i64, usd: f64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE tasks SET cost_usd = cost_usd + ?1 WHERE id = ?2", params![usd, id])?;
        Ok(())
    }

    // ---- task events ----

    pub fn add_event(&self, task_id: i64, kind: &str, text: &str) -> Result<TaskEvent> {
        let at = now_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO task_events (task_id, at, kind, text) VALUES (?1, ?2, ?3, ?4)",
            params![task_id, at, kind, text],
        )?;
        Ok(TaskEvent { id: conn.last_insert_rowid(), task_id, at, kind: kind.into(), text: text.into() })
    }

    /// kind の履歴のうち text が prefix で始まるものを、工程が動いた（phase）・人が書き込んだ（note）最後の履歴より後の分だけ数える
    pub fn count_events_since_progress(&self, task_id: i64, kind: &str, prefix: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM task_events WHERE task_id = ?1 AND kind = ?2 AND substr(text, 1, length(?3)) = ?3 \
             AND id > COALESCE((SELECT MAX(id) FROM task_events WHERE task_id = ?1 AND kind IN ('phase', 'note')), 0)",
            params![task_id, kind, prefix],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// 新しい順に limit 件取り、古い順に並べて返す。工程の履歴（kind=phase。工程の移り変わりと受け入れ要件の結果）は
    /// ツール操作の履歴に押し出されないよう、件数に関わらず全て含める
    pub fn list_events(&self, task_id: i64, limit: i64) -> Result<Vec<TaskEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, task_id, at, kind, text FROM task_events WHERE task_id = ?1 AND (kind = 'phase' OR id IN \
             (SELECT id FROM task_events WHERE task_id = ?1 ORDER BY id DESC LIMIT ?2)) ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![task_id, limit], |r| {
            Ok(TaskEvent { id: r.get(0)?, task_id: r.get(1)?, at: r.get(2)?, kind: r.get(3)?, text: r.get(4)? })
        })?;
        let mut list = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        list.reverse();
        Ok(list)
    }

    // ---- approvals ----

    pub fn insert_approval(&self, a: &Approval) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            &format!("INSERT INTO approvals ({APPROVAL_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"),
            params![
                a.id,
                a.task_id,
                a.requester,
                a.tool_name,
                a.input.to_string(),
                a.summary,
                a.status.as_str(),
                a.created_at,
                a.decided_at
            ],
        )?;
        Ok(())
    }

    pub fn get_approval(&self, id: &str) -> Result<Option<Approval>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(&format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE id = ?1"), [id], approval_from_row)
            .optional()?)
    }

    /// decided_at を現在時刻にして更新後の値を返す。存在しなければ None
    pub fn set_approval_status(&self, id: &str, status: ApprovalStatus) -> Result<Option<Approval>> {
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE approvals SET status = ?1, decided_at = ?2 WHERE id = ?3",
                params![status.as_str(), now_rfc3339(), id],
            )?;
        }
        self.get_approval(id)
    }

    /// 古い順
    pub fn pending_approvals(&self) -> Result<Vec<Approval>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {APPROVAL_COLUMNS} FROM approvals WHERE status = 'pending' ORDER BY created_at ASC"
        ))?;
        let rows = stmt.query_map([], approval_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 起動時に、待ち手のいない pending を expired にする。件数を返す
    pub fn expire_pending_approvals(&self) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE approvals SET status = 'expired', decided_at = ?1 WHERE status = 'pending'",
            [now_rfc3339()],
        )?)
    }

    // ---- chat ----

    pub fn add_chat(&self, role: ChatRole, text: &str) -> Result<ChatMessage> {
        let at = now_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT INTO chat (role, text, at) VALUES (?1, ?2, ?3)", params![role.as_str(), text, at])?;
        Ok(ChatMessage { id: conn.last_insert_rowid(), role, text: text.into(), at })
    }

    /// 直近 limit 件を古い順で
    pub fn list_chat(&self, limit: i64) -> Result<Vec<ChatMessage>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, role, text, at FROM chat ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit], |r| {
            let role: String = r.get(1)?;
            Ok(ChatMessage {
                id: r.get(0)?,
                role: ChatRole::parse(&role).unwrap_or(ChatRole::Activity),
                text: r.get(2)?,
                at: r.get(3)?,
            })
        })?;
        let mut list = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        list.reverse();
        Ok(list)
    }

    // ---- 推進（task_drive） ----

    fn drive_set(&self, task_id: i64, col: &str, value: Option<String>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(&format!("INSERT INTO task_drive (task_id, {col}) VALUES (?1, ?2) ON CONFLICT(task_id) DO UPDATE SET {col} = excluded.{col}"), params![task_id, value])?;
        Ok(())
    }

    /// ブロックのチケットが待つ PR・Issue を付ける（None で外す）
    pub fn set_watch(&self, task_id: i64, watch: Option<&Watch>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO task_drive (task_id, watch_url, watch_until) VALUES (?1, ?2, ?3) \
             ON CONFLICT(task_id) DO UPDATE SET watch_url = excluded.watch_url, watch_until = excluded.watch_until",
            params![task_id, watch.map(|w| w.url.clone()), watch.map(|w| w.until.as_str())],
        )?;
        Ok(())
    }

    pub fn get_watch(&self, task_id: i64) -> Result<Option<Watch>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(Option<String>, Option<String>)> = conn
            .query_row("SELECT watch_url, watch_until FROM task_drive WHERE task_id = ?1", [task_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row.and_then(|(u, w)| Some(Watch { url: u?, until: WatchUntil::parse(&w?)? })))
    }

    /// ブロック中で、見張る PR・Issue を持つチケット
    pub fn list_watches(&self) -> Result<Vec<(i64, Watch)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT d.task_id, d.watch_url, d.watch_until FROM task_drive d JOIN tasks t ON t.id = d.task_id \
             WHERE t.status = 'blocked' AND d.watch_url IS NOT NULL AND d.watch_until IS NOT NULL ORDER BY d.task_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, url, until) = row?;
            if let Some(until) = WatchUntil::parse(&until) {
                out.push((id, Watch { url, until }));
            }
        }
        Ok(out)
    }

    /// 実行役の順番待ちに入れる（worker は動かすと決めたノードの id か "push"。同じチケットは置き換える）
    pub fn queue_work(&self, task_id: i64, worker: &str, instructions: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO task_drive (task_id, worker, next_instructions) VALUES (?1, ?2, ?3) \
             ON CONFLICT(task_id) DO UPDATE SET worker = excluded.worker, next_instructions = excluded.next_instructions",
            params![task_id, worker, instructions],
        )?;
        Ok(())
    }

    /// 順番待ちのチケット（ボードの並び順）。これより前には動かさない時刻も添える
    pub fn queued_work(&self) -> Result<Vec<QueuedWork>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT d.task_id, d.worker, COALESCE(d.next_instructions, ''), d.not_before FROM task_drive d JOIN tasks t ON t.id = d.task_id \
             WHERE d.worker IS NOT NULL ORDER BY t.rank, t.id",
        )?;
        let rows = stmt.query_map([], |r| Ok(QueuedWork { task_id: r.get(0)?, worker: r.get(1)?, instructions: r.get(2)?, not_before: r.get(3)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 順番待ちから外す（待たせる時刻も消す）
    pub fn unqueue_work(&self, task_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE task_drive SET worker = NULL, next_instructions = NULL, not_before = NULL WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    /// これより前には自動で着手しない時刻（RFC3339。None で外す）
    pub fn set_not_before(&self, task_id: i64, at: Option<String>) -> Result<()> {
        self.drive_set(task_id, "not_before", at)
    }

    /// since（RFC3339）以降の推進の記録
    pub fn drive_stats(&self, since: &str) -> Result<DriveStats> {
        let conn = self.conn.lock().unwrap();
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, params![since], |r| r.get(0))?) };
        Ok(DriveStats {
            pushed: count("SELECT COUNT(*) FROM task_events WHERE kind = 'push' AND at >= ?1")?,
            handed_off: count("SELECT COUNT(*) FROM task_events WHERE kind = 'handoff' AND at >= ?1")?,
            retried: count("SELECT COUNT(*) FROM task_events WHERE kind = 'retry' AND at >= ?1")?,
            unblocked: count("SELECT COUNT(*) FROM task_events WHERE kind = 'unblock' AND at >= ?1")?,
            human_replies: count("SELECT COUNT(*) FROM task_events WHERE kind = 'note' AND substr(text, 1, 3) = '自分:' AND at >= ?1")?,
        })
    }

    // ---- settings ----

    // ---- automaton ----

    pub fn get_automaton(&self) -> Result<AutomatonState> {
        let conn = self.conn.lock().unwrap();
        read_automaton(&conn)
    }

    /// 読んで変えて書くまでを1つのロックで行う（ハートビートと秘書の依頼が同時に書いても消し合わない）
    pub fn update_automaton(&self, f: impl FnOnce(&mut AutomatonState)) -> Result<AutomatonState> {
        let conn = self.conn.lock().unwrap();
        let mut st = read_automaton(&conn)?;
        f(&mut st);
        conn.execute(
            "INSERT INTO automaton (id, json) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET json = excluded.json",
            params![serde_json::to_string(&st)?],
        )?;
        Ok(st)
    }

    // ---- automation runs ----

    /// 実行の記録を残す（id が 0 なら新しく作って id を入れる）。通ったファンクションごとに、古い記録を捨てる
    pub fn save_run(&self, run: &mut AutomationRun) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        write_run(&tx, run)?;
        tx.commit()?;
        Ok(())
    }

    /// 読んで変えて書くまでを1つのロックで行う。もう捨てた記録なら None
    pub fn change_run(&self, id: i64, f: impl FnOnce(&mut AutomationRun)) -> Result<Option<AutomationRun>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let json: Option<String> = tx.query_row("SELECT json FROM automation_runs WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(json) = json else { return Ok(None) };
        let mut run: AutomationRun = serde_json::from_str(&json)?;
        run.id = id;
        f(&mut run);
        write_run(&tx, &mut run)?;
        tx.commit()?;
        Ok(Some(run))
    }

    pub fn delete_run(&self, id: i64) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM automation_runs WHERE id = ?1", [id])?;
        Ok(())
    }

    /// root から始まった、except 以外の最後の記録
    pub fn last_run_of(&self, root: &str, except: i64) -> Result<Option<AutomationRun>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, json FROM automation_runs WHERE root = ?1 AND id != ?2 ORDER BY at_ms DESC, id DESC LIMIT 1",
                params![root, except],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        row.map(|(id, json)| Ok(AutomationRun { id, ..serde_json::from_str(&json)? })).transpose()
    }

    /// 残っている記録の全部（新しい順）
    pub fn list_runs(&self) -> Result<Vec<AutomationRun>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, json FROM automation_runs ORDER BY at_ms DESC, id DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (id, json) = row?;
            Ok(AutomationRun { id, ..serde_json::from_str(&json).context("実行の記録の JSON が壊れています")? })
        })
        .collect()
    }

    /// 保存したオートメーションの図。無ければ None（既定の図を使う）
    pub fn get_workflow(&self) -> Result<Option<crate::workflow::Workflow>> {
        let conn = self.conn.lock().unwrap();
        let json: Option<String> = conn.query_row("SELECT json FROM workflow WHERE id = 1", [], |r| r.get(0)).optional()?;
        json.map(|j| serde_json::from_str(&j).context("オートメーションの図の JSON が壊れています")).transpose()
    }

    /// None で既定の図に戻す
    pub fn set_workflow(&self, wf: Option<&crate::workflow::Workflow>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        match wf {
            Some(wf) => conn.execute(
                "INSERT INTO workflow (id, json) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET json = excluded.json",
                params![serde_json::to_string(wf)?],
            )?,
            None => conn.execute("DELETE FROM workflow WHERE id = 1", [])?,
        };
        Ok(())
    }

    pub fn get_settings(&self) -> Result<Settings> {
        let conn = self.conn.lock().unwrap();
        Self::read_settings(&conn)
    }

    fn read_settings(conn: &Connection) -> Result<Settings> {
        let json: Option<String> =
            conn.query_row("SELECT json FROM settings WHERE id = 1", [], |r| r.get(0)).optional()?;
        let mut s: Settings = match json {
            Some(j) => serde_json::from_str(&j).context("settings の JSON が壊れています")?,
            None => Settings::default(),
        };
        // 前の版の保存も、ここで今の形にそろえる（読む側はどれも、そろった設定を見る）
        crate::phases::normalize(&mut s);
        Ok(s)
    }

    pub fn update_settings(&self, patch: SettingsPatch) -> Result<Settings> {
        let conn = self.conn.lock().unwrap();
        let mut s = Self::read_settings(&conn)?;
        if let Some(provider) = patch.agent_provider {
            s.agent_provider = provider;
            s.agent_provider_selected = true;
        }
        for (current, model) in [
            (&mut s.claude_code_model, patch.claude_code_model),
            (&mut s.codex_model, patch.codex_model),
            (&mut s.open_code_model, patch.open_code_model),
        ] {
            if let Some(model) = model {
                let model = model.trim();
                *current = (!model.is_empty()).then(|| model.to_string());
            }
        }
        if let Some(v) = patch.onboarding_done {
            s.onboarding_done = v;
        }
        if let Some(v) = patch.onboarding_chapter {
            s.onboarding_chapter = v.min(ONBOARDING_CHAPTERS);
        }
        if let Some(v) = patch.work_profile {
            s.work_profile = v;
        }
        if let Some(v) = nullable(patch.default_cwd) {
            s.default_cwd = v;
        }
        if let Some(v) = patch.autopilot {
            s.autopilot = v;
        }
        if let Some(v) = patch.max_parallel {
            s.max_parallel = v.clamp(1, 10);
        }
        if let Some(v) = nullable(patch.secretary_model) {
            s.secretary_model = v;
        }
        if let Some(v) = nullable(patch.worker_model) {
            s.worker_model = v;
        }
        if let Some(v) = nullable(patch.secretary_session_id) {
            s.secretary_session_id = v;
        }
        if let Some(v) = patch.pstack {
            s.pstack = v;
        }
        if let Some(v) = patch.desktop_sessions {
            s.desktop_sessions = v;
        }
        if let Some(v) = patch.phase_rules {
            s.phase_rules = crate::phases::validate_types(v)?;
        }
        if let Some(v) = patch.auto_prompts {
            s.auto_prompts = v.normalized();
        }
        Self::save_settings(&conn, &s)?;
        Ok(s)
    }

    /// 確認中に利用者がエージェントを選んだ場合は、その設定を優先する。
    pub fn select_startup_agent(&self, provider: AgentProvider) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let mut settings = Self::read_settings(&conn)?;
        if !settings.needs_startup_agent_check() {
            return Ok(false);
        }
        settings.agent_provider = provider;
        settings.agent_provider_selected = true;
        Self::save_settings(&conn, &settings)?;
        Ok(true)
    }

    fn save_settings(conn: &Connection, settings: &Settings) -> Result<()> {
        conn.execute(
            "INSERT INTO settings (id, json) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET json = excluded.json",
            [serde_json::to_string(settings)?],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn new_task(title: &str) -> NewTask {
        NewTask { title: title.into(), ..Default::default() }
    }

    #[test]
    fn create_task_applies_defaults() {
        let s = store();
        let t = s.create_task(new_task("  レビュー対応  ")).unwrap();
        assert_eq!(t.title, "レビュー対応");
        assert_eq!(t.status, TaskStatus::Todo);
        assert_eq!(t.executor, Executor::Background);
        assert_eq!(t.source, "chat");
        assert_eq!(t.priority, 1);
        assert_eq!(t.blocker, None);
    }

    #[test]
    fn create_task_rejects_empty_title() {
        assert!(store().create_task(new_task("   ")).is_err());
    }

    #[test]
    fn create_task_treats_empty_strings_as_null_and_clamps_priority() {
        let s = store();
        let t = s
            .create_task(NewTask {
                title: "x".into(),
                source_url: Some("".into()),
                blocker: Some("".into()),
                priority: Some(9),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(t.source_url, None);
        assert_eq!(t.blocker, None);
        assert_eq!(t.priority, 2);
    }

    #[test]
    fn update_task_patches_only_given_fields_and_clears_with_empty_string() {
        let s = store();
        let t = s
            .create_task(NewTask { title: "a".into(), blocker: Some("権限待ち".into()), ..Default::default() })
            .unwrap();
        let u = s
            .update_task(
                t.id,
                TaskPatch {
                    status: Some(TaskStatus::Running),
                    status_line: Some("調査中".into()),
                    blocker: Some("".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(u.status, TaskStatus::Running);
        assert_eq!(u.status_line, "調査中");
        assert_eq!(u.blocker, None);
        assert_eq!(u.title, "a");
    }

    #[test]
    fn phase_is_saved_changed_and_cleared() {
        let s = store();
        let plain = s.create_task(new_task("返信")).unwrap();
        assert_eq!(plain.phase, None);
        let t = s.create_task(NewTask { title: "機能".into(), phase: Some(DevPhase::Requirements), ..Default::default() }).unwrap();
        assert_eq!(t.phase, Some(DevPhase::Requirements));
        let u = s.update_task(t.id, TaskPatch { phase: Some(Some(DevPhase::Qa)), ..Default::default() }).unwrap();
        assert_eq!(s.get_task(u.id).unwrap().unwrap().phase, Some(DevPhase::Qa));
        // 他の項目の更新では工程は変わらない
        let u = s.update_task(t.id, TaskPatch { status_line: Some("x".into()), ..Default::default() }).unwrap();
        assert_eq!(u.phase, Some(DevPhase::Qa));
        let u = s.update_task(t.id, TaskPatch { phase: Some(None), ..Default::default() }).unwrap();
        assert_eq!(u.phase, None);
    }

    #[test]
    fn update_task_errors_for_missing_id_and_empty_title() {
        let s = store();
        assert!(s.update_task(999, TaskPatch::default()).is_err());
        let t = s.create_task(new_task("a")).unwrap();
        assert!(s.update_task(t.id, TaskPatch { title: Some(" ".into()), ..Default::default() }).is_err());
    }

    #[test]
    fn list_tasks_filters_and_orders_by_priority() {
        let s = store();
        let low = s.create_task(NewTask { title: "low".into(), priority: Some(0), ..Default::default() }).unwrap();
        let high = s.create_task(NewTask { title: "high".into(), priority: Some(2), ..Default::default() }).unwrap();
        let done = s.create_task(new_task("done")).unwrap();
        s.update_task(done.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();

        let open: Vec<i64> = s.list_tasks(None, false).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(open, vec![high.id, low.id]);
        assert_eq!(s.list_tasks(None, true).unwrap().len(), 3);
        let only_done = s.list_tasks(Some(&[TaskStatus::Done]), false).unwrap();
        assert_eq!(only_done.len(), 1);
        assert_eq!(only_done[0].id, done.id);
    }

    #[test]
    fn board_tasks_include_recent_closed_but_not_old_closed() {
        let s = store();
        let recent = s.create_task(new_task("recent")).unwrap();
        s.update_task(recent.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let old = s.create_task(new_task("old")).unwrap();
        s.update_task(old.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let old_at = (chrono::Local::now() - chrono::Duration::days(8)).to_rfc3339();
        s.conn.lock().unwrap().execute("UPDATE tasks SET updated_at = ?1 WHERE id = ?2", params![old_at, old.id]).unwrap();
        let open = s.create_task(new_task("open")).unwrap();

        let ids: Vec<i64> = s.list_board_tasks().unwrap().iter().map(|t| t.id).collect();
        assert!(ids.contains(&recent.id));
        assert!(ids.contains(&open.id));
        assert!(!ids.contains(&old.id));
    }

    #[test]
    fn find_by_source_url_and_session() {
        let s = store();
        let t = s
            .create_task(NewTask { title: "pr".into(), source_url: Some("https://x/pull/1".into()), ..Default::default() })
            .unwrap();
        s.update_task(t.id, TaskPatch { session_id: Some("sess-1".into()), ..Default::default() }).unwrap();
        assert_eq!(s.find_task_by_source_url("https://x/pull/1").unwrap().unwrap().id, t.id);
        assert!(s.find_task_by_source_url("https://x/pull/2").unwrap().is_none());
        assert_eq!(s.find_task_by_session("sess-1").unwrap().unwrap().id, t.id);
    }

    #[test]
    fn cost_accumulates() {
        let s = store();
        let t = s.create_task(new_task("a")).unwrap();
        s.add_task_cost(t.id, 0.25).unwrap();
        s.add_task_cost(t.id, 0.5).unwrap();
        assert!((s.get_task(t.id).unwrap().unwrap().cost_usd - 0.75).abs() < 1e-9);
    }

    #[test]
    fn events_return_latest_limit_in_chronological_order() {
        let s = store();
        let t = s.create_task(new_task("a")).unwrap();
        for i in 0..5 {
            s.add_event(t.id, "progress", &format!("e{i}")).unwrap();
        }
        let texts: Vec<String> = s.list_events(t.id, 3).unwrap().into_iter().map(|e| e.text).collect();
        assert_eq!(texts, vec!["e2", "e3", "e4"]);
    }

    #[test]
    fn counting_since_progress_restarts_after_a_phase_move_or_a_note() {
        let s = store();
        let t = s.create_task(new_task("a")).unwrap();
        let count = || s.count_events_since_progress(t.id, "progress", "促した").unwrap();
        s.add_event(t.id, "progress", "促した（1）").unwrap();
        s.add_event(t.id, "progress", "別の進み").unwrap();
        s.add_event(t.id, "tool", "促した（ツール）").unwrap();
        assert_eq!(count(), 1);
        s.add_event(t.id, "note", "自分: 続けて").unwrap();
        assert_eq!(count(), 0);
        s.add_event(t.id, "progress", "促した（1）").unwrap();
        s.add_event(t.id, "progress", "促した（2）").unwrap();
        assert_eq!(count(), 2);
        s.add_event(t.id, "phase", "実装 → QA").unwrap();
        assert_eq!(count(), 0);
    }

    #[test]
    fn phase_events_are_kept_beyond_the_limit() {
        let s = store();
        let t = s.create_task(new_task("a")).unwrap();
        s.add_event(t.id, "phase", "要求整理 → 詳細要件").unwrap();
        for i in 0..5 {
            s.add_event(t.id, "tool", &format!("e{i}")).unwrap();
        }
        let texts: Vec<String> = s.list_events(t.id, 2).unwrap().into_iter().map(|e| e.text).collect();
        assert_eq!(texts, vec!["要求整理 → 詳細要件", "e3", "e4"]);
    }

    fn approval(id: &str) -> Approval {
        Approval {
            id: id.into(),
            task_id: Some(1),
            requester: "worker".into(),
            tool_name: "Bash".into(),
            input: serde_json::json!({"command": "git push"}),
            summary: "Bash: git push".into(),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        }
    }

    #[test]
    fn approvals_roundtrip_decide_and_expire() {
        let s = store();
        s.insert_approval(&approval("a1")).unwrap();
        s.insert_approval(&approval("a2")).unwrap();
        assert_eq!(s.pending_approvals().unwrap().len(), 2);
        let got = s.get_approval("a1").unwrap().unwrap();
        assert_eq!(got.input["command"], "git push");

        let decided = s.set_approval_status("a1", ApprovalStatus::Allowed).unwrap().unwrap();
        assert_eq!(decided.status, ApprovalStatus::Allowed);
        assert!(decided.decided_at.is_some());
        assert!(s.set_approval_status("nope", ApprovalStatus::Denied).unwrap().is_none());

        assert_eq!(s.expire_pending_approvals().unwrap(), 1);
        assert!(s.pending_approvals().unwrap().is_empty());
        assert_eq!(s.get_approval("a2").unwrap().unwrap().status, ApprovalStatus::Expired);
    }

    #[test]
    fn chat_returns_latest_in_order() {
        let s = store();
        s.add_chat(ChatRole::User, "1").unwrap();
        s.add_chat(ChatRole::Assistant, "2").unwrap();
        s.add_chat(ChatRole::Activity, "3").unwrap();
        let list = s.list_chat(2).unwrap();
        assert_eq!(list.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["2", "3"]);
        assert_eq!(list[1].role, ChatRole::Activity);
    }

    #[test]
    fn settings_default_then_patch_and_persist() {
        let s = store();
        let d = s.get_settings().unwrap();
        assert!(!d.onboarding_done);
        assert!(d.autopilot);
        let u = s
            .update_settings(SettingsPatch {
                onboarding_done: Some(true),
                default_cwd: Some("/tmp/x".into()),
                max_parallel: Some(99),
                ..Default::default()
            })
            .unwrap();
        assert!(u.onboarding_done);
        assert_eq!(u.max_parallel, 10);
        assert_eq!((d.onboarding_chapter, u.onboarding_chapter), (0, 0), "渡さなければ章は変わらない");
        let at = s.update_settings(SettingsPatch { onboarding_chapter: Some(3), ..Default::default() }).unwrap();
        assert_eq!((at.onboarding_chapter, at.onboarding_done), (3, true), "章だけ変わる");
        assert_eq!(s.update_settings(SettingsPatch { onboarding_chapter: Some(9), ..Default::default() }).unwrap().onboarding_chapter, 4, "章は4つまで");
        let cleared = s.update_settings(SettingsPatch { default_cwd: Some("".into()), ..Default::default() }).unwrap();
        assert_eq!(cleared.default_cwd, None);
        assert_eq!(s.get_settings().unwrap(), cleared);
    }

    #[test]
    fn automaton_state_survives_reopen_and_updates_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.db");
        let s = Store::open(&path).unwrap();
        assert_eq!(s.get_automaton().unwrap(), AutomatonState::default());
        let mut obs = Observation { assigned_count: 2, ..Default::default() };
        obs.prs.insert("https://github.com/o/r/pull/1".into(), PrStatus { checks: "SUCCESS".into(), ..Default::default() });
        s.update_automaton(|st| {
            st.last_wake_at = Some("2026-12-16T09:00:00+09:00".into());
            st.baselines.insert("github".into(), obs.clone());
        })
        .unwrap();
        s.update_automaton(|st| st.last_beat_at = Some("2026-12-16T09:05:00+09:00".into())).unwrap();
        drop(s);
        let st = Store::open(&path).unwrap().get_automaton().unwrap();
        assert_eq!(st.last_wake_at.as_deref(), Some("2026-12-16T09:00:00+09:00"), "後の更新で前の値を消さない");
        assert_eq!(st.last_beat_at.as_deref(), Some("2026-12-16T09:05:00+09:00"));
        assert_eq!(st.baselines.get("github"), Some(&obs));
    }

    #[test]
    fn settings_saved_by_an_older_version_still_load() {
        let s = store();
        s.update_settings(SettingsPatch { onboarding_done: Some(true), ..Default::default() }).unwrap();
        let conn = s.conn.lock().unwrap();
        let json: String = conn.query_row("SELECT json FROM settings WHERE id = 1", [], |r| r.get(0)).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v["collectIntervalMin"] = 60.into();
        v["lastCollectedAt"] = "2026-12-01T00:00:00Z".into();
        // onboardingChapter の無い保存も読める
        assert!(v.as_object_mut().unwrap().remove("onboardingChapter").is_some());
        conn.execute("UPDATE settings SET json = ?1 WHERE id = 1", params![v.to_string()]).unwrap();
        drop(conn);
        let got = s.get_settings().unwrap();
        assert!(got.onboarding_done);
        assert_eq!(got.onboarding_chapter, 0, "無ければ最初の章");
    }

    #[test]
    fn agent_provider_is_persisted_without_reassigning_existing_sessions() {
        let store = Store::open_in_memory().unwrap();
        let original = "11111111-1111-4111-8111-111111111111";
        store.update_settings(SettingsPatch { secretary_session_id: Some(original.into()), ..Default::default() }).unwrap();
        for provider in [AgentProvider::Codex, AgentProvider::OpenCode] {
            store.update_settings(SettingsPatch { agent_provider: Some(provider), ..Default::default() }).unwrap();
            let saved = store.get_settings().unwrap();
            assert_eq!(saved.agent_provider, provider);
            assert_eq!(saved.secretary_session_id.as_deref(), Some(original));
            assert_eq!(provider.native_session_id(original), None);
            let id = provider.session_id("new-id");
            assert_eq!(provider.native_session_id(&id), Some("new-id"));
            assert_eq!(AgentProvider::ClaudeCode.native_session_id(&id), None);
        }
    }

    #[test]
    fn settings_saved_before_stages_were_configurable_move_the_pr_checklist_into_a_review_stage() {
        let s = store();
        // 前の版の保存: 名前の無い5工程と prChecklist
        let old_rules: Vec<serde_json::Value> = ["requirements", "spec", "design", "implementation", "qa"]
            .iter()
            .map(|p| serde_json::json!({ "phase": p, "workflow": "進め方", "cautions": "", "acceptance": [{ "id": "a", "title": "項目", "how": "確かめる" }] }))
            .collect();
        let old = serde_json::json!({
            "onboardingDone": true, "workProfile": "", "defaultCwd": null, "autopilot": true, "maxParallel": 3,
            "secretaryModel": null, "workerModel": null, "secretarySessionId": null,
            "prChecklist": [{ "id": "mine", "title": "自分で足した項目", "how": "確かめる" }],
            "phaseRules": old_rules,
        });
        s.conn.lock().unwrap().execute("INSERT INTO settings (id, json) VALUES (1, ?1)", params![old.to_string()]).unwrap();
        let got = s.get_settings().unwrap();
        let stages: Vec<(&str, &str)> = got.phase_rules.iter().map(|r| (r.phase.as_str(), r.label.as_str())).collect();
        assert_eq!(stages, [("requirements", "要求整理"), ("spec", "詳細要件"), ("design", "UI/UX"), ("implementation", "実装"), ("qa", "QA"), ("review", "レビュー")]);
        let review = got.phase_rules.last().unwrap();
        assert_eq!((review.verifier, review.acceptance[0].id.as_str(), review.acceptance.len()), (Verifier::Reviewer, "mine", 1));
        let json = serde_json::to_value(&got).unwrap();
        assert!(json.get("prChecklist").is_none(), "画面には渡さない");
        assert_eq!(json["phaseRules"][5]["verifier"], "reviewer");

        // 1度保存すれば今の形になる。レビューの型は消せない
        let mut rules = s.update_settings(SettingsPatch { autopilot: Some(false), ..Default::default() }).unwrap().phase_rules;
        let raw: String = s.conn.lock().unwrap().query_row("SELECT json FROM settings WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert!(!raw.contains("prChecklist") && raw.contains("\"review\""));
        rules.pop();
        let err = s.update_settings(SettingsPatch { phase_rules: Some(rules), ..Default::default() }).unwrap_err();
        assert!(format!("{err:#}").contains("レビューの型は消せません"), "{err:#}");
        assert_eq!(s.get_settings().unwrap().phase_rules.len(), 6);
    }

    #[test]
    fn stage_types_can_be_removed_or_rewritten_while_tasks_keep_the_stages_they_were_given() {
        let s = store();
        let t = s.create_task(NewTask { title: "機能".into(), phase: Some(DevPhase::Design), plan: Some(s.get_settings().unwrap().phase_rules), ..Default::default() }).unwrap();
        // 進行中のチケットがいる型も消せる・書き換えられる（型は部品。チケットは自分の並びを持つ）
        let mut types: Vec<PhaseRule> = s.get_settings().unwrap().phase_rules.into_iter().filter(|r| r.phase != DevPhase::Design).collect();
        types[0].label = "要求".into();
        types[0].acceptance.clear();
        assert_eq!(s.update_settings(SettingsPatch { phase_rules: Some(types), ..Default::default() }).unwrap().phase_rules.len(), 5);
        let kept = s.get_task(t.id).unwrap().unwrap();
        assert_eq!(kept.phase, Some(DevPhase::Design));
        assert_eq!(kept.plan, Some(crate::phases::default_rules()), "チケットの並びは、決めた時のまま");
        // レビューの型だけを残してもよい。確認役の型は、レビューの型のほかにいくつ置いてもよい
        let review = crate::phases::default_rules()[5].clone();
        assert_eq!(s.update_settings(SettingsPatch { phase_rules: Some(vec![review.clone()]), ..Default::default() }).unwrap().phase_rules.len(), 1);
        let mut three: Vec<PhaseRule> = ["r1", "r2"].iter().map(|id| PhaseRule { phase: DevPhase::parse(id).unwrap(), ..review.clone() }).collect();
        three.push(review);
        assert_eq!(s.update_settings(SettingsPatch { phase_rules: Some(three), ..Default::default() }).unwrap().phase_rules.len(), 3);
    }

    #[test]
    fn a_task_keeps_undecided_no_stages_and_decided_stages_apart() {
        let s = store();
        let undecided = s.create_task(new_task("未決定")).unwrap();
        assert_eq!((undecided.plan.clone(), undecided.phase), (None, None));
        assert!(serde_json::to_value(&undecided).unwrap()["plan"].is_null(), "未決定は null");
        let none = s.create_task(NewTask { title: "段階なし".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        assert_eq!(serde_json::to_value(&none).unwrap()["plan"], serde_json::json!([]));
        let plan = crate::phases::default_rules();
        let t = s.update_task(undecided.id, TaskPatch { plan: Some(plan.clone()), phase: Some(Some(plan[0].phase)), ..Default::default() }).unwrap();
        assert_eq!((t.plan.as_deref(), t.phase), (Some(&plan[..]), Some(DevPhase::Requirements)));
        let v = serde_json::to_value(&t).unwrap();
        assert_eq!((v["plan"][0]["phase"].as_str(), v["plan"][0]["label"].as_str(), v["plan"][5]["verifier"].as_str()), (Some("requirements"), Some("要求整理"), Some("reviewer")));
        // チケットが出した PR は、チケットごとに1つ覚える
        s.set_task_pr(t.id, "https://github.com/o/api/pull/1").unwrap();
        s.set_task_pr(t.id, "https://github.com/o/api/pull/2").unwrap();
        assert_eq!(s.get_task_pr(t.id).unwrap().as_deref(), Some("https://github.com/o/api/pull/2"));
        assert_eq!((s.task_of_pr("https://github.com/o/api/pull/2").unwrap(), s.task_of_pr("https://github.com/o/api/pull/1").unwrap()), (Some(t.id), None));
    }

    #[test]
    fn task_checks_keep_the_latest_result_per_item_and_can_be_cleared_by_stage() {
        let s = store();
        let t = s.create_task(new_task("a")).unwrap();
        let res = |id: &str, status| CheckResult { id: id.into(), title: format!("{id} の項目"), status, checked: "見た".into(), evidence: "根拠".into(), fix: String::new() };
        s.save_task_checks(t.id, DevPhase::Spec, &[res("behavior", CheckStatus::Ng), res("compat", CheckStatus::Ok)]).unwrap();
        s.save_task_checks(t.id, DevPhase::Design, &[res("screens", CheckStatus::Human)]).unwrap();
        s.save_task_checks(t.id, DevPhase::Spec, &[res("behavior", CheckStatus::Ok)]).unwrap();
        let got = |s: &Store| s.list_board_task_checks().unwrap().into_iter().map(|c| (c.phase, c.id, c.status)).collect::<Vec<_>>();
        assert_eq!(
            got(&s),
            [(DevPhase::Spec, "behavior".to_string(), CheckStatus::Ok), (DevPhase::Spec, "compat".to_string(), CheckStatus::Ok), (DevPhase::Design, "screens".to_string(), CheckStatus::Human)]
        );
        s.clear_task_checks(t.id, &[DevPhase::Design, DevPhase::Qa]).unwrap();
        assert_eq!(got(&s).len(), 2);
        // 並びを決め直した時は、残る段階の結果だけ残す
        s.save_task_checks(t.id, DevPhase::Design, &[res("screens", CheckStatus::Ok)]).unwrap();
        s.keep_task_checks(t.id, &[DevPhase::Design, DevPhase::Qa]).unwrap();
        assert_eq!(got(&s), [(DevPhase::Design, "screens".to_string(), CheckStatus::Ok)]);
    }

    /// before 番目までのマイグレーションを通した古い DB を作り、fill で中身を入れる
    fn old_db(path: &Path, before: usize, fill: impl FnOnce(&Connection)) {
        let conn = Connection::open(path).unwrap();
        for sql in &MIGRATIONS[..before] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", before as i64).unwrap();
        fill(&conn);
    }

    fn old_task(conn: &Connection, title: &str, source: &str, phase: Option<&str>) {
        conn.execute(
            "INSERT INTO tasks (title, status, executor, source, phase, created_at, updated_at) VALUES (?1,'todo','background',?2,?3,'2026-12-01','2026-12-01')",
            params![title, source, phase],
        )
        .unwrap();
    }

    #[test]
    fn migration_moves_pr_review_tasks_to_the_review_stage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        old_db(&path, PLAN_MIGRATION - 2, |conn| {
            for (title, source, phase) in [("レビュー", "pr_gate", Some("qa")), ("修正", "pr_fix", Some("qa")), ("開発", "github", Some("qa")), ("返信", "chat", None)] {
                old_task(conn, title, source, phase);
            }
        });
        let s = Store::open(&path).unwrap();
        let phases: Vec<(String, Option<DevPhase>)> = s.list_tasks(None, true).unwrap().into_iter().map(|t| (t.title, t.phase)).collect();
        assert_eq!(
            phases,
            [("レビュー".to_string(), Some(DevPhase::Review)), ("修正".to_string(), Some(DevPhase::Review)), ("開発".to_string(), Some(DevPhase::Qa)), ("返信".to_string(), None)]
        );
    }

    #[test]
    fn migration_gives_existing_tasks_the_stages_they_were_following() {
        assert!(MIGRATIONS[PLAN_MIGRATION - 1].contains("ADD COLUMN plan"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        // 利用者が段階を編集していた設定: 計画 → 作る → 点検（確認役）
        let mut custom = serde_json::to_value(Settings::default()).unwrap();
        custom["phaseRules"] = serde_json::json!([
            { "phase": "plan", "label": "計画", "verifier": "worker", "workflow": "", "cautions": "", "acceptance": [{ "id": "goal", "title": "目的", "how": "読む" }] },
            { "phase": "build", "label": "作る", "verifier": "worker", "workflow": "", "cautions": "", "acceptance": [] },
            { "phase": "check", "label": "点検", "verifier": "reviewer", "workflow": "", "cautions": "", "acceptance": [{ "id": "outcome", "title": "アウトカム", "how": "見る" }] },
        ]);
        old_db(&path, PLAN_MIGRATION - 1, |conn| {
            conn.execute("INSERT INTO settings (id, json) VALUES (1, ?1)", params![custom.to_string()]).unwrap();
            for (title, source, phase) in [("開発", "github", Some("build")), ("消えた段階", "github", Some("qa")), ("レビュー", "pr_gate", Some("check")), ("修正", "pr_fix", Some("check")), ("返信", "chat", None)] {
                old_task(conn, title, source, phase);
            }
        });
        let s = Store::open(&path).unwrap();
        type Row = (String, Option<&'static str>, Option<Vec<&'static str>>);
        let got: Vec<Row> = s
            .list_tasks(None, true)
            .unwrap()
            .into_iter()
            .map(|t| (t.title.clone(), t.phase.map(|p| p.as_str()), t.plan.as_ref().map(|p| p.iter().map(|r| r.phase.as_str()).collect())))
            .collect();
        let all = Some(vec!["plan", "build", "check"]);
        assert_eq!(
            got,
            [
                ("開発".to_string(), Some("build"), all.clone()),
                ("消えた段階".to_string(), Some("plan"), all),
                ("レビュー".to_string(), Some("check"), Some(vec!["check"])),
                ("修正".to_string(), Some("check"), Some(vec!["check"])),
                ("返信".to_string(), None, Some(vec![])),
            ],
            "段階のあるチケットは設定の並びを写し、レビュー・修正は確認役の段階だけ、段階の無いチケットは段階なしに決まる（計画役に回さない）"
        );
        // 移行の後に作るチケットは、決めるまで未決定。開き直しても、未決定は未決定のまま
        let fresh = s.create_task(new_task("新しい仕事")).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.get_task(fresh.id).unwrap().unwrap().plan, None);
    }

    fn order(s: &Store) -> Vec<String> {
        s.list_tasks(None, false).unwrap().into_iter().map(|t| t.title).collect()
    }

    fn with_priority(title: &str, p: i64) -> NewTask {
        NewTask { title: title.into(), priority: Some(p), ..Default::default() }
    }

    #[test]
    fn new_tasks_are_inserted_by_priority_but_keep_manual_order() {
        let s = store();
        s.create_task(with_priority("普通1", 1)).unwrap();
        s.create_task(with_priority("低1", 0)).unwrap();
        s.create_task(with_priority("急ぎ1", 2)).unwrap();
        s.create_task(with_priority("普通2", 1)).unwrap();
        assert_eq!(order(&s), ["急ぎ1", "普通1", "普通2", "低1"]);

        // 人が低を一番上に動かしたら、それが正。後から来た急ぎは「自分より低い最初のチケット」の前に入る
        let low = s.list_tasks(None, false).unwrap().into_iter().find(|t| t.title == "低1").unwrap();
        let top = s.list_tasks(None, false).unwrap()[0].id;
        s.move_task(low.id, Some(top)).unwrap();
        assert_eq!(order(&s), ["低1", "急ぎ1", "普通1", "普通2"]);
        s.create_task(with_priority("急ぎ2", 2)).unwrap();
        assert_eq!(order(&s), ["急ぎ2", "低1", "急ぎ1", "普通1", "普通2"]);
    }

    #[test]
    fn move_task_before_and_to_bottom() {
        let s = store();
        let ids: Vec<i64> = ["a", "b", "c", "d"].iter().map(|t| s.create_task(new_task(t)).unwrap().id).collect();
        s.move_task(ids[3], Some(ids[1])).unwrap();
        assert_eq!(order(&s), ["a", "d", "b", "c"]);
        s.move_task(ids[0], None).unwrap();
        assert_eq!(order(&s), ["d", "b", "c", "a"]);
        // 自分の前に置く・存在しない id
        s.move_task(ids[2], Some(ids[2])).unwrap();
        assert_eq!(order(&s), ["d", "b", "c", "a"]);
        assert!(s.move_task(999, None).is_err());
        assert!(s.move_task(ids[0], Some(999)).is_err());
    }

    #[test]
    fn move_task_renumbers_when_ranks_get_too_close() {
        let s = store();
        s.create_task(new_task("a")).unwrap();
        let b = s.create_task(new_task("b")).unwrap().id;
        let c = s.create_task(new_task("c")).unwrap().id;
        // a と b の間に何度も差し込み、間隔が詰まっても並びが壊れない
        for _ in 0..80 {
            s.move_task(c, Some(b)).unwrap();
            s.move_task(b, Some(c)).unwrap();
        }
        assert_eq!(order(&s), ["a", "b", "c"]);
        let ranks: Vec<f64> = s.list_tasks(None, false).unwrap().iter().map(|t| t.rank).collect();
        assert!(ranks.windows(2).all(|w| w[1] - w[0] >= RANK_EPSILON), "{ranks:?}");
    }

    #[test]
    fn migration_keeps_previous_order_for_existing_tasks() {
        // v1（rank 列なし）の DB を作ってから開き直す
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            for (title, p, at) in [("低", 0, "2026-10-01"), ("普通・新", 1, "2026-10-03"), ("普通・古", 1, "2026-10-02")] {
                conn.execute(
                    "INSERT INTO tasks (title, status, executor, priority, created_at, updated_at) VALUES (?1,'todo','background',?2,?3,?3)",
                    params![title, p, at],
                )
                .unwrap();
            }
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(order(&s), ["普通・古", "普通・新", "低"]);
    }

    #[test]
    fn reopen_file_db_keeps_data_and_does_not_rerun_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let s = Store::open(&path).unwrap();
            s.create_task(new_task("persist")).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.list_tasks(None, true).unwrap()[0].title, "persist");
    }
}

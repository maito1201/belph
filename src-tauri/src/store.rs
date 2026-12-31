//! SQLite 永続化。DB はアプリのデータディレクトリの belph.db。起動時にマイグレーションする。

use crate::models::*;
use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) mod resume_once;
mod approval_history;
mod completed_feedback;
mod decisions;
mod worktrees;
#[cfg(test)]
mod message_origin_tests;

pub(crate) struct SteerMessage {
    pub text: String,
    pub is_approval_feedback: bool,
    pub source_approval: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    /// 新着になってから、まだ図に流していないチケット。どこから書き込んでもここを通るので、エンジンは探しに行かなくてよい
    arrivals: Mutex<BTreeSet<i64>>,
    /// arrivals に足した合図
    pub arrived: tokio::sync::Notify,
    /// git の実行ファイルと子に渡す PATH。Core が環境から決める
    git: Mutex<crate::taskdiff::GitConfig>,
    /// アプリのデータディレクトリ（作業ディレクトリの既定を作るのに使う）
    data_dir: Mutex<Option<PathBuf>>,
}

/// 同じ質問の再照合用。列名やプレースホルダーだけを渡し、原文・回答・条件は変えない。
/// 前後の空白と末尾の感嘆符・疑問符だけを無視する。記号だけの質問は原文同士で比べる。
fn question_key_sql(column: &'static str) -> String {
    const SPACES: &str = "char(9,10,11,12,13,32,160,12288)";
    let text = format!("trim({column},{SPACES})");
    format!("coalesce(nullif(rtrim({text},{SPACES}||'!?！？'),''),{text})")
}

/// チケットごとのコード差分の記録（DB の task_diffs 1行）
#[derive(Debug, Clone)]
pub struct TaskDiffRow {
    pub task_id: i64,
    pub repo_root: Option<String>,
    pub base_tree: Option<String>,
    pub head_tree: Option<String>,
    pub state: DiffState,
    pub message: Option<String>,
    pub diff_json: Option<String>,
    pub captured_at: Option<String>,
    pub updated_at: String,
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
"#, r#"
-- チケットごとのコード差分。着手時の作業ツリー（git のツリー）と、実行終了時または直近のツリー・差分を覚える
CREATE TABLE task_diffs (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    repo_root TEXT,
    base_tree TEXT,
    head_tree TEXT,
    state TEXT NOT NULL,
    message TEXT,
    diff_json TEXT,
    captured_at TEXT,
    updated_at TEXT NOT NULL
);
"#, r#"
ALTER TABLE tasks ADD COLUMN report_brief TEXT;
"#, r#"
ALTER TABLE task_events ADD COLUMN source_approval TEXT;
"#, r#"
ALTER TABLE tasks ADD COLUMN worker_steps TEXT;
"#, r#"
ALTER TABLE tasks ADD COLUMN pstack_active INTEGER NOT NULL DEFAULT 0;
"#, r#"
ALTER TABLE tasks ADD COLUMN observed_checks TEXT;
ALTER TABLE tasks ADD COLUMN check_reminded INTEGER NOT NULL DEFAULT 0;
"#, r#"
ALTER TABLE task_events ADD COLUMN reply_due INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task_events ADD COLUMN reply_event_id INTEGER;
CREATE INDEX pending_replies ON task_events(task_id, id) WHERE kind='instruction' AND reply_due=1;
"#, r#"
ALTER TABLE tasks ADD COLUMN approval_wait_id TEXT;
UPDATE tasks SET approval_wait_id=(
    SELECT a.id FROM approvals a WHERE a.task_id=tasks.id AND tasks.needs='承認待ち: ' || a.summary
    AND (a.status='pending' OR EXISTS (
        SELECT 1 FROM task_events e WHERE e.task_id=tasks.id AND e.kind='approval' AND e.text=tasks.needs
        AND e.at>=a.created_at AND e.at<=tasks.updated_at
        AND NOT EXISTS (SELECT 1 FROM task_events later WHERE later.task_id=tasks.id AND later.id>e.id
                        AND later.kind IN ('status','progress','result','handoff','note','phase'))
    ))
    ORDER BY a.rowid DESC LIMIT 1
) WHERE executor='background' AND status='needs_you' AND needs LIKE '承認待ち: %';
"#, r#"
ALTER TABLE tasks ADD COLUMN previous_steps TEXT;
ALTER TABLE tasks ADD COLUMN steps_reminded INTEGER NOT NULL DEFAULT 0;
"#, r#"
ALTER TABLE task_events ADD COLUMN unread_reply INTEGER NOT NULL DEFAULT 0;
CREATE INDEX unread_replies ON task_events(task_id,id) WHERE unread_reply=1;
"#, r#"
ALTER TABLE task_events ADD COLUMN answered_question TEXT;
CREATE INDEX answered_questions ON task_events(task_id,id) WHERE answered_question IS NOT NULL;
"#, r#"
CREATE TABLE status_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    at TEXT NOT NULL,
    previous TEXT NOT NULL,
    current TEXT NOT NULL,
    reason TEXT
);
CREATE INDEX changes_by_task ON status_changes(task_id,id);
-- 承認待ちや起動時の復旧など、通常の update_task 以外の遷移も同じトランザクションで記録する。
CREATE TRIGGER record_status_change AFTER UPDATE OF status ON tasks
WHEN OLD.status IS NOT NEW.status BEGIN
    INSERT INTO status_changes(task_id,at,previous,current,reason)
    VALUES(NEW.id,strftime('%Y-%m-%dT%H:%M:%fZ','now'),OLD.status,NEW.status,
        COALESCE(NULLIF(trim(CASE
            WHEN NEW.status='needs_you' AND NEW.needs IS NOT OLD.needs THEN NEW.needs
            WHEN NEW.status='blocked' AND NEW.blocker IS NOT OLD.blocker THEN NEW.blocker
            WHEN NEW.status IN ('done','dropped') AND NEW.result IS NOT OLD.result THEN NEW.result
            WHEN NEW.status='running' AND OLD.approval_wait_id IS NOT NULL THEN
                CASE (SELECT status FROM approvals WHERE id=OLD.approval_wait_id)
                    WHEN 'allowed' THEN '操作の許可後に再開'
                    WHEN 'denied' THEN '操作の却下後に再開'
                    ELSE '承認待ちを解除' END
        END),''),
        CASE WHEN NEW.status_line IS NOT OLD.status_line THEN NULLIF(trim(NEW.status_line),'') END));
    DELETE FROM status_changes WHERE task_id=NEW.id AND id <=
        (SELECT id FROM status_changes WHERE task_id=NEW.id ORDER BY id DESC LIMIT 1 OFFSET 6);
END;
"#, r#"
CREATE INDEX delivery_issues ON task_events(task_id,kind,id)
    WHERE reply_due=1 AND (kind='missed_instruction' OR kind='uncertain_instruction');
"#, r#"
ALTER TABLE task_events ADD COLUMN steer_session TEXT;
"#, r#"
ALTER TABLE task_events ADD COLUMN answer_context TEXT;
"#, r#"
ALTER TABLE tasks ADD COLUMN pending_answer_id INTEGER;
CREATE TRIGGER clear_answer_review AFTER UPDATE OF status,executor ON tasks
WHEN NEW.pending_answer_id IS NOT NULL AND (NEW.status<>'running' OR NEW.executor<>'background')
BEGIN
    UPDATE tasks SET pending_answer_id=NULL WHERE id=NEW.id;
END;
"#, r#"
ALTER TABLE task_events ADD COLUMN tool_start_id INTEGER;
CREATE UNIQUE INDEX tool_completion ON task_events(tool_start_id) WHERE tool_start_id IS NOT NULL;
CREATE INDEX tool_issues ON task_events(task_id,id) WHERE kind IN ('tool_failed','tool_cancelled');
"#, r#"
ALTER TABLE task_events ADD COLUMN failure_series TEXT;
CREATE UNIQUE INDEX check_diagnosis ON task_events(task_id,failure_series) WHERE failure_series IS NOT NULL;
"#, r#"
ALTER TABLE task_events ADD COLUMN requested_guide TEXT;
"#, r#"
ALTER TABLE task_events ADD COLUMN guide_event_id INTEGER;
CREATE INDEX guide_history ON task_events(task_id,text,id) WHERE kind='pstack_guide';
"#, r#"
-- 旧履歴は未確認扱いにしない。直近6件の保持上限を超えても確認前の状態は残す。
CREATE TABLE status_digest (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    initial_status TEXT NOT NULL,
    change_count INTEGER NOT NULL,
    last_change INTEGER NOT NULL UNIQUE
);
CREATE TRIGGER summarize_status_change AFTER INSERT ON status_changes BEGIN
    INSERT INTO status_digest(task_id,initial_status,change_count,last_change)
    VALUES(NEW.task_id,NEW.previous,1,NEW.id)
    ON CONFLICT(task_id) DO UPDATE SET change_count=change_count+1,last_change=NEW.id;
END;
"#, r#"
CREATE INDEX answers_by_question ON task_events(task_id,answered_question,id)
    WHERE answered_question IS NOT NULL;
"#, r#"
ALTER TABLE task_events ADD COLUMN reviewed_answer_id INTEGER;
CREATE INDEX continued_answers ON task_events(task_id,id) WHERE reviewed_answer_id IS NOT NULL;
"#, r#"
ALTER TABLE task_events ADD COLUMN instruction_revision INTEGER NOT NULL DEFAULT 0;
"#, r#"
ALTER TABLE tasks ADD COLUMN last_worker_report TEXT;
ALTER TABLE tasks ADD COLUMN resume_report TEXT;
"#, r#"
-- 0 は対象外・終了済、1 は終了未確認、2 は終了通知の代わりに実行役が結果を報告。
ALTER TABLE task_events ADD COLUMN operation_review INTEGER NOT NULL DEFAULT 0;
CREATE INDEX open_operations ON task_events(task_id,operation_review,id) WHERE operation_review>0;
CREATE TRIGGER close_operation AFTER INSERT ON task_events WHEN NEW.tool_start_id IS NOT NULL
BEGIN
  UPDATE task_events SET operation_review=0 WHERE id=NEW.tool_start_id AND task_id=NEW.task_id AND operation_review=1;
END;
"#, r#"
-- 5 は照合対象として実行役に提示済み。完了の保存前に失敗・取消が届いたら新しい照合を求める。
CREATE TRIGGER resolve_presented_operation AFTER INSERT ON task_events WHEN NEW.tool_start_id IS NOT NULL
BEGIN
  UPDATE task_events SET operation_review=CASE WHEN NEW.kind IN ('tool_failed','tool_cancelled') THEN 3 ELSE 0 END
  WHERE id=NEW.tool_start_id AND task_id=NEW.task_id AND operation_review=5;
END;
"#, r#"
-- 判定用の印が再開時に消えても、実績と判断の経緯を残す。
CREATE TRIGGER operation_review_history AFTER UPDATE OF operation_review ON task_events
WHEN (NEW.operation_review=3 AND OLD.operation_review IN (2,5))
  OR (NEW.operation_review=4 AND OLD.operation_review=3) BEGIN
  INSERT INTO task_events(task_id,at,kind,text)
    SELECT NEW.task_id,
      CASE WHEN NEW.operation_review=3 THEN f.at ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now') END,
      CASE WHEN NEW.operation_review=3 THEN 'operation_issue' ELSE 'operation_reconciled' END,
      CASE f.kind WHEN 'tool_failed' THEN '失敗' ELSE '取消' END || ' · ' || NEW.text
    FROM task_events f WHERE f.task_id=NEW.task_id AND f.tool_start_id=NEW.id;
END;
CREATE INDEX operation_review_events ON task_events(task_id,id) WHERE kind IN ('operation_issue','operation_reconciled');
"#, r#"
ALTER TABLE task_events ADD COLUMN verification_record TEXT;
CREATE INDEX verification_history ON task_events(task_id,id) WHERE verification_record IS NOT NULL;
"#, r#"
CREATE TABLE reported_failures(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    method TEXT NOT NULL, observation TEXT NOT NULL, at TEXT NOT NULL,
    UNIQUE(task_id, method)
);
"#, r#"
ALTER TABLE task_events ADD COLUMN resolution_kind TEXT;
ALTER TABLE task_events ADD COLUMN resolution_preview TEXT;
ALTER TABLE task_events ADD COLUMN resolved_method TEXT;
CREATE UNIQUE INDEX active_resolution ON task_events(task_id,resolved_method) WHERE resolved_method IS NOT NULL;
CREATE TRIGGER clear_failed_resolution AFTER INSERT ON reported_failures BEGIN
    UPDATE task_events SET resolved_method=NULL WHERE task_id=NEW.task_id AND resolved_method=NEW.method;
END;
CREATE TRIGGER clear_reopened_resolutions AFTER UPDATE OF status ON tasks
WHEN OLD.status IN ('done','dropped') AND NEW.status NOT IN ('done','dropped') BEGIN
    UPDATE task_events SET resolved_method=NULL WHERE task_id=NEW.id AND resolved_method IS NOT NULL;
END;
"#, r#"
ALTER TABLE task_events ADD COLUMN step_index INTEGER;
CREATE INDEX active_step_messages ON task_events(task_id,id) WHERE step_index IS NOT NULL;
-- 計画の進捗更新では維持。差し替え・削除・再起動後に同じ名前が戻っても復活させない。
CREATE TRIGGER detach_step_messages AFTER UPDATE OF worker_steps ON tasks
WHEN OLD.worker_steps IS NOT NEW.worker_steps BEGIN
    UPDATE task_events SET step_index=NULL WHERE task_id=NEW.id AND step_index IS NOT NULL AND (
        NEW.worker_steps IS NULL OR
        json_extract(NEW.worker_steps,'$['||step_index||'].text') IS NOT
        json_extract(OLD.worker_steps,'$['||step_index||'].text')
    );
END;
"#, r#"
ALTER TABLE task_events ADD COLUMN reply_progress_id INTEGER;
"#, r#"
ALTER TABLE task_drive ADD COLUMN watch_resume TEXT;
CREATE INDEX watch_reservations ON task_drive(task_id) WHERE watch_resume IS NOT NULL;
CREATE TRIGGER detach_watch_reservation AFTER UPDATE OF watch_url,watch_until ON task_drive
WHEN NEW.watch_resume IS NOT NULL AND (OLD.watch_url IS NOT NEW.watch_url OR OLD.watch_until IS NOT NEW.watch_until)
BEGIN
    UPDATE task_drive SET worker=NULL,next_instructions=NULL,not_before=NULL,watch_resume=NULL WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER discard_watch_reservation AFTER UPDATE OF status ON tasks
WHEN OLD.status='blocked' AND NEW.status<>'blocked' BEGIN
    UPDATE task_drive SET worker=NULL,next_instructions=NULL,not_before=NULL,watch_resume=NULL
      WHERE task_id=NEW.id AND watch_resume IS NOT NULL;
END;
CREATE INDEX watch_decisions ON task_events(task_id,id) WHERE kind IN ('watch_ready','watch_recheck');
"#, r#"
DROP TRIGGER clear_failed_resolution;
ALTER TABLE reported_failures RENAME TO previous_failures;
CREATE TABLE reported_failures(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    method TEXT NOT NULL, observation TEXT NOT NULL, at TEXT NOT NULL,
    check_id TEXT, fingerprint TEXT NOT NULL DEFAULT '',
    UNIQUE(task_id, method, fingerprint)
);
INSERT INTO reported_failures(id,task_id,method,observation,at)
    SELECT id,task_id,method,observation,at FROM previous_failures;
-- 古い確認番号が、移行後の別の失敗を指さないようにする。
UPDATE sqlite_sequence SET seq=MAX(seq,COALESCE((SELECT seq FROM sqlite_sequence WHERE name='previous_failures'),0))
    WHERE name='reported_failures';
DROP TABLE previous_failures;
ALTER TABLE task_events ADD COLUMN resolved_fingerprint TEXT NOT NULL DEFAULT '';
DROP INDEX active_resolution;
CREATE UNIQUE INDEX active_resolution ON task_events(task_id,resolved_method,resolved_fingerprint) WHERE resolved_method IS NOT NULL;
CREATE TRIGGER clear_failed_resolution AFTER INSERT ON reported_failures BEGIN
    UPDATE task_events SET resolved_method=NULL WHERE task_id=NEW.task_id AND resolved_method=NEW.method
      AND resolved_fingerprint=NEW.fingerprint;
END;
"#, r#"
CREATE TABLE check_digest(
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    last_event INTEGER NOT NULL UNIQUE,
    failures INTEGER NOT NULL, recoveries INTEGER NOT NULL,
    check_at TEXT NOT NULL, check_label TEXT NOT NULL, recovered INTEGER NOT NULL
);
"#, resume_once::SCHEMA, decisions::SCHEMA, r#"
ALTER TABLE tasks ADD COLUMN running_once INTEGER NOT NULL DEFAULT 0;
-- 承認待ちの間も同じ実行が続く。実行が終わった時だけ限定実行の印を外す。
CREATE TRIGGER clear_running_once AFTER UPDATE OF status,executor,approval_wait_id ON tasks
WHEN NEW.running_once=1
 AND (NEW.executor<>'background' OR
    (NEW.status<>'running' AND (NEW.status<>'needs_you' OR NEW.approval_wait_id IS NULL)))
BEGIN
    UPDATE tasks SET running_once=0 WHERE id=NEW.id;
END;
"#, resume_once::LIMIT_SCHEMA, resume_once::ACTION_SCHEMA, approval_history::SCHEMA, worktrees::SCHEMA,
    resume_once::WORKSPACE_SCHEMA, resume_once::stopped::SCHEMA, r#"
ALTER TABLE tasks ADD COLUMN running_review INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER clear_running_review AFTER UPDATE OF status,executor,approval_wait_id ON tasks
WHEN NEW.running_review=1
 AND (NEW.executor<>'background' OR
    (NEW.status<>'running' AND (NEW.status<>'needs_you' OR NEW.approval_wait_id IS NULL)))
BEGIN
    UPDATE tasks SET running_review=0 WHERE id=NEW.id;
END;
"#, r#"
-- report の応答に同梱した既存の instruction には送信結果が残っていない。
ALTER TABLE task_events ADD COLUMN feedback_sent INTEGER NOT NULL DEFAULT 0;
CREATE INDEX latest_instruction ON task_events(task_id,id)
    WHERE kind IN ('instruction','pending_instruction','steering_instruction','retry_instruction',
                   'launching_instruction','missed_instruction','uncertain_instruction','withdrawn_instruction');
"#, completed_feedback::SCHEMA];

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
     source, source_url, cwd, session_id, priority, due, cost_usd, created_at, updated_at, rank, phase, plan, report_brief, pstack_active";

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
        pstack_active: r.get("pstack_active")?,
        brief: r.get::<_, Option<String>>("report_brief")?.and_then(|j| serde_json::from_str(&j).ok()),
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
        Self::init(conn, path.parent().map(Path::to_path_buf))
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, data_dir: Option<PathBuf>) -> Result<Store> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let migration = conn.unchecked_transaction()?;
            conn.execute_batch(sql).with_context(|| format!("migration {}", i + 1))?;
            if i + 1 == PLAN_MIGRATION {
                backfill_plans(&conn).context("既存のチケットの段階の並び")?;
            }
            if *sql == decisions::SCHEMA {
                decisions::backfill(&conn).context("中断直前の本人回答の引き継ぎ")?;
            }
            if *sql == resume_once::ACTION_SCHEMA {
                resume_once::backfill_actions(&conn).context("利用制限後の再開操作の分類")?;
            }
            conn.pragma_update(None, "user_version", (i + 1) as i64)?;
            migration.commit()?;
        }
        Ok(Store {
            conn: Mutex::new(conn),
            arrivals: Mutex::default(),
            arrived: tokio::sync::Notify::new(),
            git: Mutex::new(crate::taskdiff::GitConfig::default()),
            data_dir: Mutex::new(data_dir),
        })
    }

    pub fn set_git_config(&self, config: crate::taskdiff::GitConfig) {
        *self.git.lock().unwrap() = config;
    }

    pub fn git_config(&self) -> crate::taskdiff::GitConfig {
        self.git.lock().unwrap().clone()
    }

    pub fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir.lock().unwrap().clone()
    }

    pub fn set_data_dir(&self, dir: PathBuf) {
        *self.data_dir.lock().unwrap() = Some(dir);
    }

    // ---- tasks ----

    pub(crate) fn note_arrivals(&self, ids: impl IntoIterator<Item = i64>) {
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

    pub fn awaiting_arrival(&self, id: i64) -> bool {
        self.arrivals.lock().unwrap().contains(&id)
    }

    /// 今は流せなかったチケットを戻す。合図は出さない（次の時計で流し直す）
    pub fn put_back_arrivals(&self, ids: impl IntoIterator<Item = i64>) {
        self.arrivals.lock().unwrap().extend(ids);
    }

    pub fn create_task(&self, t: NewTask) -> Result<Task> {
        self.create_with_selection(t, false)
    }

    /// 直近の履歴の表示範囲に関係なく、最後の採否を返す。
    pub fn improvement_finding(&self, task: i64) -> Result<Option<ImprovementFinding>> {
        Self::last_finding(&self.conn.lock().unwrap(),task)
    }

    fn finding(id: i64, kind: String, text: String) -> ImprovementFinding {
        let (candidate,evidence) = text.split_once('\n').unwrap_or((&text,""));
        ImprovementFinding { id, selected:kind=="improvement_selected", candidate:candidate.into(), evidence:evidence.into() }
    }

    fn last_finding(conn: &Connection, task: i64) -> Result<Option<ImprovementFinding>> {
        Ok(conn.query_row("SELECT id,kind,text FROM task_events
            WHERE task_id=?1 AND kind IN ('improvement_selected','improvement_ruled_out')
              AND id>COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind='improvement_withdrawn'),0)
            ORDER BY id DESC LIMIT 1",
            [task], |r| Ok(Self::finding(r.get(0)?,r.get(1)?,r.get(2)?))).optional()?)
    }

    fn review_improvement(tx: &rusqlite::Transaction<'_>, id: i64, review: &crate::models::ImprovementReview, evidence: &str) -> Result<()> {
        use crate::models::ImprovementReview::*;
        match review {
            Requested(answer) => {
                // 旧チケットでは、今回届いた本人回答への最初の報告に限り選定の委任を記録する。
                let changed = tx.execute("INSERT INTO task_events(task_id,at,kind,text)
                    SELECT t.id,?3,'improvement_search',?4 FROM tasks t JOIN task_events a
                    ON a.id=t.latest_decision_id AND a.task_id=t.id
                    WHERE t.id=?1 AND t.status='running' AND t.executor='background' AND t.source<>?5
                      AND a.id=?2 AND a.answered_question IS NOT NULL AND a.first_report_at IS NULL
                      AND COALESCE((SELECT kind FROM task_events WHERE task_id=t.id
                        AND kind IN ('improvement_search','improvement_withdrawn') ORDER BY id DESC LIMIT 1),'')<>'improvement_search'",
                    params![id,answer,now_rfc3339(),"本人の回答に基づき改善箇所を調査",crate::gate::SOURCE_GATE])?;
                if changed != 1 { return Err(anyhow!("改善点の選定を依頼した本人の回答を確認できません")); }
            }
            Selected(candidate) | RuledOut(candidate) => {
                if !Self::search_active(tx, id)? { return Err(anyhow!("選定の依頼が取り消されました。本人の最新の回答を確認してください")); }
                if evidence.trim().is_empty() { return Err(anyhow!("改善案の根拠が必要です")); }
                let kind = if matches!(review, Selected(_)) { "improvement_selected" } else { "improvement_ruled_out" };
                tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,?3,?4)",
                    params![id,now_rfc3339(),kind,format!("{candidate}\n{evidence}")])?;
            }
            Verified(event) => {
                if Self::last_finding(tx,id)?.is_none_or(|f| !f.selected || f.id != *event) {
                    return Err(anyhow!("改善対象が変わりました。最新の採用理由と成果を照合してください"));
                }
            }
        }
        Ok(())
    }

    pub fn selects_improvement(&self, id: i64) -> Result<bool> {
        Self::search_active(&self.conn.lock().unwrap(), id)
    }

    fn search_active(conn: &Connection, id: i64) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT COALESCE((SELECT kind FROM task_events WHERE task_id=?1
                AND kind IN ('improvement_search','improvement_withdrawn') ORDER BY id DESC LIMIT 1),'')='improvement_search'",
            [id], |row| row.get(0),
        )?)
    }

    // 起票と同時に選定の委任を記録する。題や詳細の編集、直近の履歴の件数には依存しない。
    pub fn create_with_selection(&self, t: NewTask, discover: bool) -> Result<Task> {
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
            let mut db = self.conn.lock().unwrap();
            let conn = db.transaction()?;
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
            if discover {
                conn.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'improvement_search',?3)",
                    params![id, now, "現状を調査して改善点を選ぶ依頼"])?;
            }
            conn.commit()?;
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

    /// 状態変更番号は全チケットで一意。画面を開いてから状態が変わった仕事は残す。
    pub fn acknowledge_changes(&self, change_ids: &[i64], check_ids: &[i64]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM status_digest WHERE last_change=?1")?;
            for change in change_ids { stmt.execute([change])?; }
            let mut checks = tx.prepare("DELETE FROM check_digest WHERE last_event=?1")?;
            for event in check_ids { checks.execute([event])?; }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn board_cards(&self) -> Result<Vec<BoardTask>> {
        // 完了列の保存期間を過ぎても、本人が確認していない不一致は要対応に残す。
        let since = (chrono::Local::now() - chrono::Duration::days(7)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS}, previous_steps, worker_steps, observed_checks, resume_report, latest_decision_id,
             finding_id, finding_kind, finding_text,
             (SELECT json_object('matched',COUNT(*) FILTER (WHERE resolution_kind='matched'),
                     'reported',COUNT(*) FILTER (WHERE resolution_kind='reported'),
                     'explained',COUNT(*) FILTER (WHERE resolution_kind='explained'),
                     'kind',resolution_kind,'latest',resolution_preview)
              FROM task_events WHERE task_id=tasks.id AND resolved_method IS NOT NULL
              HAVING MAX(id) IS NOT NULL) AS resolution_summary,
             EXISTS(SELECT 1 FROM reported_failures WHERE task_id=tasks.id) AS has_open_failures,
             (SELECT json_group_array(text) FROM task_events WHERE task_id=tasks.id AND operation_review>0 AND operation_review=2) AS reviewed_ops,
             (SELECT json_group_array(e.text) FROM task_events e WHERE e.task_id=tasks.id AND e.operation_review>0 AND e.operation_review=4) AS reconciled_ops,
             (SELECT json_group_array(json_object('id',f.id,'label',e.text,'at',f.at,'outcome',f.kind))
              FROM task_events e JOIN task_events f ON f.task_id=e.task_id AND f.tool_start_id=e.id
              WHERE e.task_id=tasks.id AND e.operation_review>0 AND e.operation_review=3) AS operation_issues,
             (SELECT COUNT(*) FROM task_events WHERE task_id=tasks.id AND kind='instruction' AND reply_due=1) AS awaiting_replies,
             (SELECT json_group_object(id,reply_progress_id) FROM task_events WHERE task_id=tasks.id
              AND kind='instruction' AND reply_due=1 AND reply_progress_id IS NOT NULL) AS pending_progress,
             (SELECT json_group_array(json_object('index',e.step_index,'id',e.id,'kind',e.kind,'replyEventId',e.reply_event_id))
              FROM task_events e LEFT JOIN task_events a ON a.id=e.reply_event_id AND a.task_id=e.task_id
              WHERE e.task_id=tasks.id AND e.step_index IS NOT NULL AND
                ((e.kind IN ('pending_instruction','steering_instruction','retry_instruction','launching_instruction','instruction')
                    AND e.reply_due=1) OR (e.kind='instruction' AND a.unread_reply=1))) AS step_messages,
             (SELECT json_group_array(json_object('id',id,'kind',kind,'revision',instruction_revision)) FROM
               (SELECT id,kind,instruction_revision FROM task_events WHERE task_id=tasks.id
                AND kind IN ('pending_instruction','steering_instruction','retry_instruction','launching_instruction') ORDER BY id)) AS instruction_queue,
             ({latest_feedback}) AS latest_feedback,
             cf.evidence AS completed_feedback,
             (SELECT json_group_array(id) FROM task_events WHERE task_id=tasks.id AND kind='missed_instruction' AND reply_due=1) AS missed_ids,
             (SELECT json_group_array(id) FROM task_events WHERE task_id=tasks.id AND kind='uncertain_instruction' AND reply_due=1) AS uncertain_ids,
             CASE WHEN tasks.status='needs_you' AND tasks.executor='background' AND tasks.approval_wait_id IS NULL
                AND tasks.source<>?2 AND NOT EXISTS(SELECT 1 FROM approvals a WHERE a.task_id=tasks.id AND a.status='pending')
                THEN (SELECT json_object('answer',substr(e.text,5),'at',e.at,'context',e.answer_context)
                     FROM task_events e WHERE e.task_id=tasks.id
                     AND e.answered_question IS NOT NULL AND {answered}={current}
                     ORDER BY e.id DESC LIMIT 1) END AS previous_answer,
             CASE WHEN tasks.status='running' THEN
               (SELECT json_array(e.at,e.answered_question) FROM task_events e
                WHERE e.task_id=tasks.id AND e.answered_question IS NOT NULL
                ORDER BY e.id DESC LIMIT 1) END AS latest_answer,
             (SELECT json_group_array(json_object('previous',previous,'current',current,'at',at,
                     'reason',CASE WHEN length(reason)>240 THEN substr(reason,1,240)||'…' ELSE reason END))
              FROM (SELECT previous,current,at,reason FROM status_changes WHERE task_id=tasks.id ORDER BY id DESC)) AS changes_json,
             sd.initial_status, sd.change_count, sd.last_change,
             cd.last_event, cd.failures, cd.recoveries, cd.check_at, cd.check_label, cd.recovered,
             u.first_reply, u.last_reply, u.reply_count, u.reply_ids,
             (SELECT substr(text,1,101) FROM task_events WHERE id=u.last_reply) AS preview,
             d.worker AS queued_by, d.not_before, d.watch_url, d.watch_until
             FROM tasks LEFT JOIN task_drive d ON d.task_id = tasks.id
             LEFT JOIN completed_feedback cf ON cf.task_id=tasks.id AND tasks.status='done' AND tasks.executor='background'
             LEFT JOIN status_digest sd ON sd.task_id=tasks.id
             LEFT JOIN (SELECT id AS finding_id,kind AS finding_kind,text AS finding_text FROM task_events) f
               ON f.finding_id=CASE WHEN tasks.status IN ('running','needs_you') THEN
                 (SELECT MAX(id) FROM task_events WHERE task_id=tasks.id AND kind IN ('improvement_selected','improvement_ruled_out')
                   AND id>COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=tasks.id AND kind='improvement_withdrawn'),0)) END
             LEFT JOIN check_digest cd ON cd.task_id=tasks.id
             LEFT JOIN (SELECT task_id, MIN(id) AS first_reply, MAX(id) AS last_reply, COUNT(*) AS reply_count, json_group_array(id ORDER BY id) AS reply_ids
                        FROM task_events WHERE unread_reply=1 GROUP BY task_id) u ON u.task_id=tasks.id
             WHERE status NOT IN ('done','dropped') OR updated_at >= ?1
                OR CASE WHEN json_valid(cf.evidence) THEN
                     (json_extract(cf.evidence,'$.comparison')='changed' OR json_extract(cf.evidence,'$.unresolvedRead')=1)
                     AND json_extract(cf.evidence,'$.reviewed') IS NOT 1
                     AND cf.instruction_id=({latest_feedback})
                   END
             ORDER BY rank, id",
            latest_feedback = completed_feedback::LATEST,
            answered = question_key_sql("e.answered_question"), current = question_key_sql("tasks.needs"),
        ))?;
        let mut diagnosis = conn.prepare_cached(
            "SELECT at FROM task_events WHERE task_id=?1 AND failure_series=?2 AND kind='check_diagnosis'"
        )?;
        let rows = stmt.query_map(params![since, crate::gate::SOURCE_GATE], |r| {
            let task = task_from_row(r)?;
            let latest_decision = if task.source != crate::gate::SOURCE_GATE && task.executor == Executor::Background
                && let Some(answer) = r.get::<_,Option<i64>>("latest_decision_id")? {
                Self::decision_in(&conn,task.id,answer)?
            } else { None };
            let last_answered_at = r.get::<_, Option<String>>("latest_answer")?
                .and_then(|s| serde_json::from_str::<(String, String)>(&s).ok())
                .filter(|(_, question)| !crate::orchestrator::is_rate_limit_notice(question))
                .map(|(at, _)| at);
            let previous = r.get::<_, Option<String>>("previous_answer")?
                .filter(|_| !task.needs.as_deref().is_some_and(crate::orchestrator::is_rate_limit_notice))
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            let previous_answer = previous.as_ref().and_then(|p| p["answer"].as_str()).map(str::to_owned);
            let previous_context = previous.map(|p| serde_json::json!({
                "at":p["at"], "report":p["context"].as_str().and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            }));
            let interrupted_once = crate::orchestrator::interrupted_once(&task);
            let waiting = !crate::orchestrator::interrupted_limited_run(&task) && matches!(task.status, TaskStatus::Todo | TaskStatus::Blocked | TaskStatus::NeedsYou)
                && task.executor != Executor::Human
                && !task.blocker.as_deref().is_some_and(|s| s.ends_with(crate::orchestrator::STOPPED_BLOCKER_SUFFIX));
            let queued = waiting && r.get::<_, Option<String>>("queued_by")?
                .is_some_and(|worker| !crate::automaton::held_for_human(&worker, &task));
            let retry_at = if queued { r.get("not_before")? } else { None };
            let watch = if waiting && !queued && task.status == TaskStatus::Blocked {
                let url: Option<String> = r.get("watch_url")?;
                let until: Option<String> = r.get("watch_until")?;
                url.zip(until.as_deref().and_then(WatchUntil::parse)).map(|(url, until)| Watch { url, until })
            } else { None };
            let previous_steps = r.get::<_, Option<String>>("previous_steps")?
                .and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
            let worker_steps = r.get::<_, Option<String>>("worker_steps")?
                .and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
            let slots: Vec<crate::observed::StoredCheck> = r.get::<_, Option<String>>("observed_checks")?
                .and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
            let mut observed_checks = Vec::with_capacity(slots.len());
            for slot in slots {
                let mut check = slot.check;
                if check.failed && check.failure_count >= 2 && let Some(series) = slot.failure_series {
                    check.diagnosis_at = diagnosis.query_row(params![task.id, series], |row| row.get(0)).optional()?;
                }
                observed_checks.push(check);
            }
            let unread_replies = if let Some(last_id) = r.get::<_,Option<i64>>("last_reply")? {
                Some(UnreadReplies {
                    ids: serde_json::from_str(&r.get::<_, String>("reply_ids")?).map_err(|e|
                        rusqlite::Error::FromSqlConversionFailure(r.as_ref().column_index("reply_ids").unwrap_or(0), rusqlite::types::Type::Text, Box::new(e)))?,
                    first_id: r.get("first_reply")?, last_id, count: r.get("reply_count")?,
                    preview: r.get("preview")?,
                })
            } else { None };
            let status_changes = serde_json::from_str(&r.get::<_,String>("changes_json")?).unwrap_or_default();
            let missed_instructions = serde_json::from_str(&r.get::<_, String>("missed_ids")?).unwrap_or_default();
            let uncertain_instructions = serde_json::from_str(&r.get::<_, String>("uncertain_ids")?).unwrap_or_default();
            let check_digest = r.get::<_,Option<i64>>("last_event")?.map(|through| -> rusqlite::Result<_> {
                Ok(CheckDigest { through, failures:r.get("failures")?, recoveries:r.get("recoveries")?,
                    at:r.get("check_at")?, label:r.get("check_label")?, recovered:r.get("recovered")? })
            }).transpose()?;
            let status_digest = if let Some(previous) = r.get::<_,Option<String>>("initial_status")?
                .as_deref().and_then(TaskStatus::parse) {
                Some(StatusDigest { previous, count:r.get("change_count")?, through:r.get("last_change")? })
            } else { None };
            let instruction_queue = serde_json::from_str(&r.get::<_, String>("instruction_queue")?).unwrap_or_default();
            let resume_report = r.get::<_, Option<String>>("resume_report")?
                .and_then(|raw|serde_json::from_str(&raw).ok());
            let reviewed_operations = serde_json::from_str(&r.get::<_,String>("reviewed_ops")?).unwrap_or_default();
            let reconciled_operations = serde_json::from_str(&r.get::<_,String>("reconciled_ops")?).unwrap_or_default();
            let operation_issues = serde_json::from_str(&r.get::<_,String>("operation_issues")?).unwrap_or_default();
            let open_failures = if r.get::<_,bool>("has_open_failures")? {
                Self::open_failures_in(&conn, task.id)?
            } else { Vec::new() };
            let resolution_summary = r.get::<_,Option<String>>("resolution_summary")?.and_then(|v|serde_json::from_str(&v).ok());
            let step_messages = serde_json::from_str(&r.get::<_,String>("step_messages")?).unwrap_or_default();
            let pending_progress = serde_json::from_str(&r.get::<_,String>("pending_progress")?).unwrap_or_default();
            let improvement_finding = if let Some(id) = r.get("finding_id")? {
                Some(Self::finding(id,r.get("finding_kind")?,r.get("finding_text")?))
            } else { None };
            let completed_feedback = completed_feedback::read(r)?;
            Ok(BoardTask { improvement_finding, interrupted_once, latest_decision, pending_progress, step_messages, resolution_summary, open_failures, operation_issues, reconciled_operations, reviewed_operations, resume_report, instruction_queue, latest_feedback: r.get("latest_feedback")?, sent_feedback_id: None, previous_feedback_id: None, completed_feedback, status_digest, check_digest, quiet_since: None, active_run: None, active_operations: vec![], missed_instructions, uncertain_instructions, status_changes, read_grants: vec![], previous_answer, last_answered_at, previous_context, unread_replies, awaiting_replies: r.get("awaiting_replies")?, observed_checks, previous_steps, worker_steps, task, queued, retry_at, watch, watch_sample: None, resume_once_at: None, resume_limit_at: None, resume_limit_at_unknown: false, can_schedule_resume: false, can_schedule_resumes_once: false })
        })?;
        let mut cards = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        resume_once::annotate(&conn, &mut cards)?;
        if cards.iter().any(|c| c.watch.is_some()) {
            let history = read_automaton(&conn)?.watch_history;
            for card in &mut cards {
                card.watch_sample = card.watch.as_ref().and_then(|w| history.get(&w.url)).cloned();
            }
        }
        Ok(cards)
    }

    /// 検証結果には標準出力や引数を保存しない。前回の未解決分は次の実行でも照合する。
    pub fn stored_checks(&self, id: i64) -> Result<Vec<crate::observed::StoredCheck>> {
        Self::checks_in(&self.conn.lock().unwrap(), id)
    }

    fn checks_in(conn: &Connection, id: i64) -> Result<Vec<crate::observed::StoredCheck>> {
        let json: Option<String> = conn.query_row("SELECT observed_checks FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
        Ok(json.as_deref().map(serde_json::from_str).transpose()?.unwrap_or_default())
    }

    pub fn record_checks(&self, id: i64, checks: &[crate::observed::StoredCheck]) -> Result<bool> {
        let Some(latest) = checks.last() else { return Ok(false) };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let previous = Self::checks_in(&tx, id)?;
        let new_concern = checks.iter().any(|check| check.new_concern(&previous));
        if tx.execute(
            "UPDATE tasks SET observed_checks=?2,updated_at=?3,
             check_reminded=CASE WHEN ?4 THEN 0 ELSE check_reminded END WHERE id=?1 AND executor='background'
             AND (status='running' OR (status='needs_you' AND approval_wait_id IS NOT NULL))",
            params![id, serde_json::to_string(checks)?, now_rfc3339(), new_concern])? == 0 {
            return Ok(false);
        }
        let recovered = latest.just_recovered(&previous);
        let kind = if recovered { "check_recovered" } else { "check_result" };
        tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,?3,?4)",
            params![id,now_rfc3339(),kind,latest.check.summary()])?;
        // 連続失敗に入った時と、同じ条件で抜けた時だけ。再保存や編集通知では再掲しない。
        let check = &latest.check;
        let repeated = check.failed && check.failure_count == 2 && !check.carried
            && latest.failure_series.is_some() && !previous.iter().any(|p|
                p.failure_series == latest.failure_series && p.check.failure_count >= 2);
        if repeated || (recovered && check.failure_count >= 2) {
            tx.execute("INSERT INTO check_digest(task_id,last_event,failures,recoveries,check_at,check_label,recovered)
                VALUES(?1,?2,?3,?4,?5,?6,?4)
                ON CONFLICT(task_id) DO UPDATE SET last_event=excluded.last_event,
                failures=failures+excluded.failures,recoveries=recoveries+excluded.recoveries,
                check_at=excluded.check_at,check_label=excluded.check_label,recovered=excluded.recovered",
                params![id,tx.last_insert_rowid(),repeated,recovered,check.at,check.label])?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn needs_check_review(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Self::needs_check_review_in(&conn, id)
    }

    fn needs_check_review_in(conn: &Connection, id: i64) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks t, json_each(t.observed_checks) c
             WHERE t.id=?1 AND t.executor='background' AND (json_extract(c.value,'$.failed')=1 OR json_extract(c.value,'$.outdated')=1))",
            [id], |r| r.get(0))?)
    }

    /// 同条件で繰り返した失敗は正常終了まで一度だけ進捗の応答で知らせる。
    pub fn take_repeated_failures(&self, id: i64) -> Result<Vec<crate::observed::Check>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let json: Option<String> = tx.query_row(
            "SELECT observed_checks FROM tasks WHERE id=?1 AND status='running' AND executor='background'
             AND observed_checks IS NOT NULL", [id], |r| r.get(0)).optional()?;
        let Some(json) = json else { return Ok(vec![]) };
        let slots: Vec<crate::observed::StoredCheck> = serde_json::from_str(&json)?;
        let mut failures = Vec::new();
        for slot in slots {
            if slot.check.failed && slot.check.failure_count >= 2 && !slot.check.carried
                && let Some(series) = slot.failure_series
                && tx.execute("INSERT OR IGNORE INTO task_events(task_id,at,kind,text,failure_series)
                    VALUES(?1,?2,'check_diagnosis',?3,?4)",
                    params![id,now_rfc3339(),slot.check.summary(),series])? == 1 {
                failures.push(slot.check);
            }
        }
        if !failures.is_empty() {
            tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1",params![id,now_rfc3339()])?;
        }
        tx.commit()?;
        Ok(failures)
    }

    /// 新しい要確認項目が生じるたびに、一度だけまとめて促す。失敗が意図した再現テスト等の場合は説明して先へ進める。
    pub fn check_reminder(&self, id: i64) -> Result<Option<(String, Vec<crate::observed::Check>)>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let json: Option<String> = tx.query_row(
            "SELECT observed_checks FROM tasks WHERE id=?1 AND status='running' AND check_reminded=0
             AND observed_checks IS NOT NULL AND executor='background'", [id], |r| r.get(0)).optional()?;
        let Some(json) = json else { return Ok(None) };
        let checks: Vec<crate::observed::Check> = serde_json::from_str(&json)?;
        // 前回からの未解決項目は起動時に手渡した。新たな要確認項目がなければ同じ確認を求めない。
        if !checks.iter().any(|c| (c.failed || c.outdated) && !c.carried) { return Ok(None); }
        let review: Vec<_> = checks.into_iter().filter(|c| c.failed || c.outdated).collect();
        let failures: Vec<_> = review.iter().map(|c| c.summary()).collect();
        let text = format!("完了前に実行役へ再確認を依頼 · {}", failures.join("、"));
        let at = now_rfc3339();
        tx.execute("UPDATE tasks SET check_reminded=1,updated_at=?2 WHERE id=?1", params![id,at])?;
        tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'progress',?3)", params![id,at,text])?;
        tx.commit()?;
        let next = format!("{text}。変更の影響や失敗の原因を調べ、必要な修正と安全な再検証を行ってください。変更の影響がない場合、意図した失敗や別手段で確認できた場合は各項目の根拠を evidence に書いて再報告し、解決できない場合は blocked で報告してください。");
        Ok(Some((next,review)))
    }

    pub fn resume_report(&self, id: i64) -> Result<Option<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn.query_row(
            "SELECT resume_report FROM tasks WHERE id=?1 AND executor='background' AND status='running'",
            [id], |r|r.get(0)).optional()?.flatten();
        Ok(raw.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn worker_plan(&self, id: i64) -> Result<(Vec<WorkerStep>, bool)> {
        let conn = self.conn.lock().unwrap();
        let (json, previous): (Option<String>, bool) = conn.query_row(
            "SELECT COALESCE(worker_steps,previous_steps), previous_steps IS NOT NULL
             FROM tasks WHERE id=?1 AND executor='background'", [id],
            |r| Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or_default();
        Ok((json.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default(), previous))
    }

    pub fn open_steps(&self, id: i64) -> Result<Vec<WorkerStep>> {
        let (mut steps, _) = self.worker_plan(id)?;
        steps.retain(|s| matches!(s.status, StepStatus::Pending | StepStatus::InProgress));
        Ok(steps)
    }

    pub fn remind_steps(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute("UPDATE tasks SET steps_reminded=1 WHERE id=?1 AND status='running'
            AND executor='background' AND steps_reminded=0 AND EXISTS(
                SELECT 1 FROM json_each(COALESCE(worker_steps,previous_steps))
                WHERE json_extract(value,'$.status') IN ('pending','inProgress'))", [id])? == 1)
    }

    pub fn set_running_activity(&self, id: i64, activity: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE tasks SET activity=?2, updated_at=?3 WHERE id=?1 AND status='running'
             AND executor='background' AND activity<>?2", params![id, activity, now_rfc3339()])? > 0)
    }

    /// 計画更新は全件置換。終了後の遅延通知や同じ計画の再送ではチケットを更新しない。
    pub fn set_worker_steps(&self, id: i64, steps: &[WorkerStep]) -> Result<bool> {
        let json = if steps.is_empty() { None } else { Some(serde_json::to_string(steps)?) };
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE tasks SET worker_steps=?2, previous_steps=NULL, steps_reminded=0, updated_at=?3
             WHERE id=?1 AND worker_steps IS NOT ?2
             AND executor='background' AND (status='running' OR (status='needs_you' AND approval_wait_id IS NOT NULL))",
            params![id, json, now_rfc3339()])? == 1)
    }

    pub(crate) fn running_once(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row("SELECT running_once FROM tasks WHERE id=?1", [id], |row| row.get(0))?)
    }

    pub(crate) fn running_review(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row("SELECT running_review FROM tasks WHERE id=?1", [id], |row| row.get(0))?)
    }

    /// 元の実行枠を外す前に保存する。次の実行の起動・登録中に終了しても新着に戻さない。
    pub(crate) fn begin_completion_review(&self, id: i64, session: &str) -> Result<()> {
        if self.conn.lock().unwrap().execute(
            "UPDATE tasks SET running_review=1 WHERE id=?1 AND session_id=?2 AND status='running'
             AND executor='background' AND running_once=0 AND approval_wait_id IS NULL", params![id,session])? != 1 {
            return Err(anyhow!("照合前に仕事の状態が変わりました"));
        }
        Ok(())
    }

    /// 呼び出し元の確認後に停止された場合も、実行役からの書き込みは確定させない。
    fn ensure_not_stopped(conn: &Connection, id: i64) -> Result<()> {
        let paused = conn.query_row(
            "SELECT status FROM tasks WHERE id=?1 AND
             ((status='blocked' AND substr(blocker,-length(?2))=?2) OR
              (status='needs_you' AND executor='background' AND needs IN (?3,?4) AND report_brief IS NULL))",
            params![id, crate::orchestrator::STOPPED_BLOCKER_SUFFIX, crate::orchestrator::INTERRUPTED_ONCE, crate::orchestrator::INTERRUPTED_REVIEW],
            |row| row.get::<_, String>(0)).optional()?;
        if let Some(status) = paused {
            if status == "blocked" { return Err(anyhow!("#{id} は手動停止中です")); }
            return Err(anyhow!("#{id} の実行は中断しました"));
        }
        Ok(())
    }

    /// 画面にあった検品そのものかを完了の書き込みと同じ取引で確認する。
    /// 同じ head への再提出や承認の挿入だけでは、チケットの updated_at は変わらない。
    fn review_matches(conn: &Connection, id: i64, expected: &ExpectedReview) -> Result<bool> {
        let gate = conn.query_row(
            &format!("SELECT {PR_GATE_COLUMNS} FROM pr_gates WHERE task_id=?1"), [id], pr_gate_from_row,
        ).optional()?;
        let Some(gate) = gate else { return Ok(false) };
        if expected.head.is_empty() || gate.checked_sha.as_deref() != Some(expected.head.as_str()) {
            return Ok(false);
        }
        let current: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND source=?2 AND source_url=?3
             AND status=?4 AND updated_at=?5 AND approval_wait_id IS NULL
             AND (status='needs_you' OR (status='blocked' AND ?6 IS NOT NULL AND instr(blocker,?7)=1))
             AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending'))",
            params![id, crate::gate::SOURCE_GATE, gate.pr_url, expected.status.as_str(), expected.updated_at,
                gate.fix_task_id, crate::gate::FIX_WAIT_PREFIX], |r| r.get(0))?;
        if !current { return Ok(false); }
        let latest = Self::latest_pr_check_in(conn, id)?;
        if !latest.is_some_and(|c| c.id == expected.check_id && c.pr_url == gate.pr_url && crate::gate::is_current(&gate, &c)) {
            return Ok(false);
        }
        Ok(crate::gate::matches_observed_head(&gate, &read_automaton(conn)?))
    }

    /// 存在しない id はエラー。updated_at を更新する
    pub fn update_task(&self, id: i64, patch: TaskPatch) -> Result<Task> {
        // 着手できるかを決める項目に触る時だけ、前の中身と比べる
        let before = if patch.status.is_some() || patch.executor.is_some() || patch.plan.is_some() { self.get_task(id)? } else { None };
        let completed = patch.completed_feedback.filter(|_| {
            patch.worker_report && patch.status == Some(TaskStatus::Done)
                && patch.result.as_deref().is_some_and(|s| !s.trim().is_empty())
                && patch.session_id.is_none() && patch.executor.is_none()
                && before.as_ref().is_some_and(|t| t.status == TaskStatus::Running && t.executor == Executor::Background)
        });
        let mut sets: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut push = |col: &str, v: rusqlite::types::Value| {
            values.push(v);
            sets.push(format!("{col} = ?{}", values.len()));
        };
        use rusqlite::types::Value as V;
        let text = |s: String| V::Text(s);
        let opt_text = |o: Option<String>| o.map(V::Text).unwrap_or(V::Null);

        if patch.status.is_some() || patch.needs.is_some() || patch.executor.is_some() {
            push("approval_wait_id", V::Null);
        }
        if let Some(active) = patch.pstack_active {
            push("pstack_active", V::Integer(i64::from(active)));
        }
        if (patch.worker_report && patch.status != Some(TaskStatus::Running))
            || (patch.reset_worker_steps && !patch.keep_pending_answer) {
            push("pending_answer_id", V::Null);
        }
        if patch.reset_worker_steps {
            push("running_once", V::Integer(i64::from(patch.resume_once)));
            push("running_review", V::Integer(i64::from(patch.running_review)));
            push("worker_steps", V::Null);
            push("steps_reminded", V::Integer(0));
            push("check_reminded", V::Integer(0));
        }
        // 操作ログ・課金の更新では報告を保持し、状態や質問を差し替えたら前の回答候補を外す。
        if let Some(brief) = &patch.brief {
            push("report_brief", text(serde_json::to_string(brief)?));
        } else if patch.status.is_some() || patch.phase.is_some() || patch.plan.is_some() || patch.executor.is_some()
            || patch.needs.is_some() || patch.blocker.is_some() || patch.result.is_some() {
            push("report_brief", V::Null);
        }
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
        let (changed, ending_wait) = {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            if patch.worker_report {
                Self::ensure_not_stopped(&tx, id)?;
            }
            if let Some(expected) = &patch.expected_review && !Self::review_matches(&tx, id, expected)? {
                return Err(anyhow!("PR または検品の状態が変わりました。最新の状況を確認してください"));
            }
            let ending_wait = patch.status.is_some() && before.as_ref().is_some_and(|b| b.status == TaskStatus::NeedsYou)
                && Self::waiting_in(&tx, id)?;
            if let Some(version) = &patch.planning_from {
                let fresh: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND updated_at=?2 AND status='todo' AND plan IS NULL
                     AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending'))",
                    params![id, version], |r| r.get(0))?;
                anyhow::ensure!(fresh, "チケットが更新されたか承認待ちです。最新の状況を確認してください");
            }
            if let Some(version) = &patch.handoff_from {
                let current: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND updated_at=?2
                     AND NOT EXISTS(SELECT 1 FROM task_drive WHERE task_id=?1 AND worker IS NOT NULL)
                     AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending'))",
                    params![id, version], |row| row.get(0))?;
                if !current {
                    return Err(anyhow!("チケットが更新されたか、実行予約・承認待ちがあります。人に回さず最新の状況を確認してください"));
                }
            }
            if let Some(push) = &patch.push_work {
                let current: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND updated_at=?2
                     AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending'))",
                    params![id, push.version], |r| r.get(0))?;
                anyhow::ensure!(current && Self::queue_in(&tx, id, push.worker, &crate::prompts::push_instructions(&push.instructions), false)?,
                    "チケットが更新されたか、実行予約・承認待ちがあります。最新の状況を確認してください");
                tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'push',?3)",
                    params![id, now_rfc3339(), format!("推進役が再開させる: {}", push.instructions)])?;
            }
            if patch.worker_report && ending_wait {
                return Err(anyhow!("操作の承認待ちです。判断が届いてから再報告してください"));
            }
            if patch.worker_report && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind IN ('pending_instruction','steering_instruction','launching_instruction'))",
                [id], |r| r.get::<_, bool>(0))? {
                return Err(anyhow!("追加指示を受信中です。指示を確認してから再報告してください"));
            }
            // 照合後に終了通知が来た操作は除外し、新しい開始があれば完了を止める。
            if patch.worker_report && patch.status == Some(TaskStatus::Done) {
                let evidence = patch.brief.as_ref().and_then(|b| b.evidence.as_deref()).is_some_and(|s| !s.trim().is_empty());
                // 遅れて失敗が判明したら、失敗前の報告の再送では解消できないよう終了イベント番号に切り替える。
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM task_events e
                    LEFT JOIN task_events f ON f.task_id=e.task_id AND f.tool_start_id=e.id
                    WHERE e.task_id=?1 AND e.operation_review>0 AND e.operation_review IN (1,3,5)
                    AND (NOT ?2 OR COALESCE(f.id,e.id) NOT IN (SELECT value FROM json_each(?3))))",
                    params![id,evidence,serde_json::to_string(&patch.reviewed_operation_ids)?], |r|r.get::<_,bool>(0))? {
                    return Err(anyhow!("結果の再確認が必要な操作があります。get_task の openOperations を確認して再報告してください"));
                }
                // 3 は照合中または完了後の失敗・取消、4 はその結果を照合し直して完了。
                tx.execute("UPDATE task_events SET operation_review=CASE operation_review WHEN 3 THEN 4 ELSE 2 END
                    WHERE task_id=?1 AND operation_review>0 AND operation_review IN (1,3,5)",[id])?;
            } else if patch.status.is_some_and(|s| s.is_closed()) || patch.executor.is_some_and(|e| e != Executor::Background) {
                tx.execute("UPDATE task_events SET operation_review=0 WHERE task_id=?1 AND operation_review>0",[id])?;
            }
            if patch.reset_worker_steps {
                tx.execute("UPDATE task_events SET operation_review=0 WHERE task_id=?1 AND operation_review>0 AND operation_review IN (2,4)",[id])?;
            }
            // MCP の事前確認後に新しい失敗・編集が届いたら、旧状況の説明だけで完了させない。
            if patch.worker_report && patch.status == Some(TaskStatus::Done)
                && Self::needs_check_review_in(&tx, id)?
                && (patch.brief.as_ref().and_then(|b| b.evidence.as_ref()).is_none() || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks t, json_each(t.observed_checks) c
                     WHERE t.id=?1 AND t.check_reminded=0 AND t.status='running'
                       AND COALESCE(json_extract(c.value,'$.carried'),0)=0
                       AND (json_extract(c.value,'$.failed')=1 OR json_extract(c.value,'$.outdated')=1))",
                    [id], |r| r.get::<_,bool>(0))?) {
                return Err(anyhow!("検証記録が更新されました。再検証するか、確認の根拠を evidence に書いてください"));
            }
            if patch.worker_report && patch.status == Some(TaskStatus::Done) && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks t, json_each(COALESCE(t.worker_steps,t.previous_steps)) s
                 WHERE t.id=?1 AND t.executor='background' AND (t.steps_reminded=0 OR ?2)
                 AND json_extract(s.value,'$.status') IN ('pending','inProgress'))",
                params![id, patch.brief.as_ref().and_then(|b| b.evidence.as_ref()).is_none()], |r| r.get::<_,bool>(0))? {
                return Err(anyhow!("計画に未完了の項目があります。get_task で計画を確認して再報告してください"));
            }
            if patch.worker_report && let Some(b) = &patch.brief && !b.verification.is_empty() {
                // 報告の解析後に再実行の通知が届いた場合、古い記録を新しい結果として確定しない。
                let checks = Self::checks_in(&tx, id)?;
                let mut items = b.verification.clone();
                crate::observed::link_checks(&mut items, &checks)?;
                if items != b.verification {
                    return Err(anyhow!("検証記録が更新されました。get_task で確認して再報告してください"));
                }
            }
            if patch.worker_report {
                // 直前の差し戻しと同じ回答を明示した続行報告だけを集計する。
                // 記録後の検査で報告が通らなければ、照合履歴もロールバックする。
                let continued = if let Some(answer) = patch.continued_answer_id
                    && matches!(patch.status, Some(TaskStatus::Running | TaskStatus::Done))
                    && let Some(reason) = patch.brief.as_ref().and_then(|b| b.evidence.as_deref()).filter(|s| !s.trim().is_empty()) {
                    tx.execute(
                        "INSERT INTO task_events(task_id,at,kind,text,reviewed_answer_id)
                         SELECT t.id,?3,'answer_continued',e.answered_question||' — '||?4,e.id
                         FROM tasks t JOIN task_events e ON e.task_id=t.id AND e.id=t.pending_answer_id
                         WHERE t.id=?1 AND e.id=?2 AND t.status='running' AND t.executor='background'
                         AND t.approval_wait_id IS NULL AND e.answered_question IS NOT NULL
                         AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=t.id AND status='pending')
                         AND NOT EXISTS(SELECT 1 FROM task_events WHERE task_id=t.id AND id>e.id AND answered_question=e.answered_question)",
                        params![id, answer, now_rfc3339(), reason])? == 1
                } else { false };
                // 照合の途中で別の回答番号を指定しても、未照合の回答を消さない。
                if patch.status == Some(TaskStatus::Running) && patch.continued_answer_id.is_some() {
                    if continued {
                        tx.execute("UPDATE tasks SET pending_answer_id=NULL WHERE id=?1", [id])?;
                    } else if tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND pending_answer_id IS NOT NULL)",
                        [id], |r| r.get::<_,bool>(0))? {
                        return Err(anyhow!("未照合の回答があります。get_task の matchingAnswer と照合して再報告してください"));
                    }
                }
                // 途中経過を質問に紐づける。最終回答の未読・返信済み判定・取得手順の確定には使わない。
                if let Some(progress) = &patch.reply_progress {
                    let ids = patch.reply_to_ids.as_deref().unwrap_or_default();
                    if ids.is_empty() || patch.status != Some(TaskStatus::Running)
                        || patch.brief.as_ref().is_some_and(|b| b.reply.is_some()) {
                        return Err(anyhow!("途中経過は未回答の指示に running で報告してください"));
                    }
                    tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'reply_progress',?3)",
                        params![id,now_rfc3339(),progress])?;
                    let linked = tx.execute("UPDATE task_events SET reply_progress_id=?2
                        WHERE task_id=?1 AND kind='instruction' AND reply_due=1
                        AND id IN (SELECT value FROM json_each(?3))",params![id,tx.last_insert_rowid(),serde_json::to_string(ids)?])?;
                    if linked != ids.len() {
                        return Err(anyhow!("返答先が更新されました。get_task で未回答の指示を確認してください"));
                    }
                }
                // 報告が受理されて初めて返答を記録する。同じ処理中に届く後続の指示とは結び付けない。
                if let Some(reply) = patch.brief.as_ref().and_then(|b| b.reply.as_deref()).filter(|v| !v.trim().is_empty()) {
                    let ids = match &patch.reply_to_ids {
                        Some(ids) => ids.clone(),
                        None => {
                            let ids = Self::reply_ids_in(&tx,id)?;
                            if ids.len() > 1 { return Err(anyhow!("返答先を reply_to_ids で指定してください")); }
                            ids
                        }
                    };
                    tx.execute("INSERT INTO task_events(task_id,at,kind,text,unread_reply) VALUES(?1,?2,'worker_reply',?3,1)",
                        params![id, now_rfc3339(), reply])?;
                    // 返信時点の実行だけに限定する。前の実行や返信後の取得で過去の表示を変えない。
                    let linked = tx.execute("UPDATE task_events SET reply_due=0, reply_event_id=?2,
                        guide_event_id=CASE WHEN requested_guide IS NOT NULL
                          AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND pstack_active=1 AND executor='background')
                          THEN (SELECT MAX(g.id) FROM task_events g
                            WHERE g.task_id=?1 AND g.kind='pstack_guide' AND g.text=task_events.requested_guide
                              AND g.id<?2 AND g.id>(SELECT MAX(id) FROM task_events WHERE task_id=?1
                                AND kind IN ('pstack_start','pstack_mcp_start'))) END
                        WHERE task_id=?1 AND kind='instruction' AND reply_due=1
                          AND id IN (SELECT value FROM json_each(?3))", params![id, tx.last_insert_rowid(),serde_json::to_string(&ids)?])?;
                    if linked != ids.len() {
                        return Err(anyhow!("返答先が更新されました。get_task で未回答の指示を確認してください"));
                    }
                }
                if patch.status == Some(TaskStatus::Done) && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind='instruction' AND reply_due=1)",
                    [id], |r| r.get::<_, bool>(0))? {
                    return Err(anyhow!("追加指示への返答がありません。reply に回答や対応結果を書いて再報告してください"));
                }
            }
            if patch.reset_worker_steps {
                tx.execute(
                    "UPDATE tasks SET resume_report=CASE WHEN status NOT IN ('done','dropped')
                      AND executor='background' AND source<>?2 THEN last_worker_report END,
                     previous_steps=CASE WHEN status NOT IN ('done','dropped')
                     AND EXISTS(SELECT 1 FROM json_each(COALESCE(worker_steps,previous_steps))
                     WHERE json_extract(value,'$.status') IN ('pending','inProgress'))
                     THEN COALESCE(worker_steps,previous_steps) END WHERE id=?1", params![id,crate::gate::SOURCE_GATE])?;
                tx.execute(
                    "UPDATE tasks SET observed_checks=(
                       SELECT json_group_array(json_set(value,'$.carried',json('true')))
                       FROM json_each(tasks.observed_checks) WHERE json_extract(value,'$.failed')=1 OR json_extract(value,'$.outdated')=1
                     ) WHERE id=?1 AND observed_checks IS NOT NULL", [id])?;
            }
            // 一時停止のトリガーが照合待ちを消す前に退避する。手動の状態変更・終了には引き継がない。
            if patch.interrupted || patch.retry_at.is_some() {
                tx.execute("UPDATE tasks SET suspended_answer_id=pending_answer_id
                    WHERE id=?1 AND status='running' AND executor='background' AND pending_answer_id IS NOT NULL",[id])?;
            } else if patch.status.is_some_and(|s| s != TaskStatus::Running) {
                tx.execute("UPDATE tasks SET suspended_answer_id=NULL WHERE id=?1 AND suspended_answer_id IS NOT NULL",[id])?;
            }
            let changed = tx.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
            if changed == 1 {
                Self::resolve_message_origin(&tx, id, patch.message_origin)?;
                if let Some(limit) = patch.stopped_limit {
                    resume_once::stopped::save(&tx, id, limit)?;
                }
            }
            if changed == 1 && let Some((question,answer,context)) = patch.direct_answer {
                Self::insert_answer(&tx,id,&question,&answer,context)?;
            }
            if changed == 1 && patch.reset_worker_steps {
                tx.execute("UPDATE tasks SET pending_answer_id=suspended_answer_id,suspended_answer_id=NULL
                    WHERE id=?1 AND status='running' AND executor='background' AND suspended_answer_id IS NOT NULL",[id])?;
            }
            if changed == 1 && patch.worker_report {
                if let Some(proof) = completed {
                    completed_feedback::save(&tx, id, proof)?;
                }
                if let Some(review) = &patch.improvement {
                    let evidence = patch.brief.as_ref().and_then(|b| b.evidence.as_deref()).unwrap_or_default();
                    Self::review_improvement(&tx, id, review, evidence)?;
                }
                // 報告の受理と同じ取引で記録する。開始・停止・承認や差し戻した報告では印を付けない。
                tx.execute("UPDATE task_events SET first_report_at=COALESCE(first_report_at,?3),
                        answer_received_at=CASE WHEN id=?2 THEN COALESCE(answer_received_at,?3) ELSE answer_received_at END
                        WHERE task_id=?1 AND answered_question IS NOT NULL
                          AND id=(SELECT latest_decision_id FROM tasks WHERE id=?1 AND executor='background' AND source<>?4)",
                    params![id,patch.received_answer_id,now_rfc3339(),crate::gate::SOURCE_GATE])?;
                // 完了報告の事前確認後にも再照合する。同じ方法で再度失敗したら古い照合IDは無効。
                for failure in Self::open_failures_in(&tx, id)? {
                    if let Some((kind, reason)) = failure.resolution(patch.brief.as_ref(), &patch.reviewed_failure_ids) {
                        use crate::orchestrator::clip;
                        let preview = format!("{} · {} → {}",clip(&failure.method,32),clip(&failure.observation,36),clip(reason,64));
                        tx.execute("INSERT INTO task_events(task_id,at,kind,text,resolution_kind,resolved_method,resolution_preview,resolved_fingerprint)
                                    SELECT ?1,?2,'failure_resolved',?3,json_extract(?4,'$'),method,?6,fingerprint
                                    FROM reported_failures WHERE task_id=?1 AND id=?5",
                            params![id,now_rfc3339(),format!("{} · {} → {}",failure.method,failure.observation,reason),
                                serde_json::to_string(&kind)?,failure.id,preview])?;
                        tx.execute("DELETE FROM reported_failures WHERE task_id=?1 AND id=?2", params![id,failure.id])?;
                    } else if patch.status == Some(TaskStatus::Done) {
                        return Err(anyhow!("未解決の検証があります。get_task の openFailures を確認してください"));
                    }
                }
                if let Some(b) = &patch.brief {
                    for v in b.verification.iter().filter(|v| v.outcome == VerificationOutcome::Failed) {
                        if patch.status == Some(TaskStatus::Done) {
                            return Err(anyhow!("検証失敗を含む完了報告です。結果を確認してください"));
                        }
                        Self::record_failure(&tx, id, v, &b.reported_at)?;
                    }
                }
            }
            if changed == 1 && patch.worker_report && let Some((text,record)) = &patch.brief_history {
                tx.execute("INSERT INTO task_events(task_id,at,kind,text,verification_record) VALUES(?1,?2,'brief',?3,?4)",
                    params![id,now_rfc3339(),text,record.as_ref().map(serde_json::Value::to_string)])?;
            }
            // 実行役の報告だけを引き継ぐ。検証結果、返信、回答候補は今回のものと混ぜない。
            if patch.status.is_some_and(|s| s.is_closed()) || patch.executor.is_some_and(|e| e != Executor::Background) {
                tx.execute("UPDATE tasks SET last_worker_report=NULL,resume_report=NULL WHERE id=?1",[id])?;
            } else if patch.worker_report && patch.status.is_some() {
                tx.execute(
                    "UPDATE tasks SET last_worker_report=json_object(
                       'at',updated_at,'status',status,'line',status_line,
                       'evidence',json_extract(report_brief,'$.evidence'),
                       'nextStep',json_extract(report_brief,'$.nextStep'),
                       'playbooks',json((SELECT json_group_array(text) FROM task_events
                          WHERE task_id=tasks.id AND tasks.pstack_active=1 AND kind='pstack_guide' AND text LIKE 'playbook-%'
                          AND id>(SELECT MAX(id) FROM task_events WHERE task_id=tasks.id
                                  AND kind IN ('pstack_start','pstack_mcp_start')))))
                     WHERE id=?1 AND executor='background' AND source<>?2",
                    params![id,crate::gate::SOURCE_GATE])?;
            }
            if patch.pstack_active == Some(true) {
                let kind = if patch.pstack_via_mcp { "pstack_mcp_start" } else { "pstack_start" };
                tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,?3,'pstack 指定で着手')",
                    params![id, now_rfc3339(), kind])?;
            }
            if changed == 1 && patch.manual_resume {
                tx.execute("INSERT INTO task_events(task_id,at,kind,text,resume_action)
                    VALUES(?1,?2,'status',?3,'manual_resume')", params![id,now_rfc3339(),crate::orchestrator::RESUME_MESSAGE])?;
            }
            if patch.handoff_from.is_some() {
                tx.execute("INSERT INTO task_events(task_id,at,kind,text) SELECT id,?2,'handoff','推進役が人に回す: ' || needs FROM tasks WHERE id=?1",
                    params![id, now_rfc3339()])?;
            }
            if patch.planning_from.is_some() && patch.status == Some(TaskStatus::NeedsYou) {
                tx.execute("INSERT INTO task_events(task_id,at,kind,text) SELECT id,?2,'handoff',needs FROM tasks WHERE id=?1",
                    params![id, now_rfc3339()])?;
            }
            let stopped = patch.status.is_some_and(|s| s != TaskStatus::Running)
                || patch.executor.is_some_and(|e| e != Executor::Background);
            if stopped || patch.interrupted || patch.retry_at.is_some() {
                Self::close_approval_feedback(&tx, Some(id))?;
            }
            if patch.interrupted || patch.status.is_some_and(|s| s != TaskStatus::Running) {
                tx.execute("UPDATE task_events SET kind='uncertain_instruction' WHERE task_id=?1 AND kind IN ('steering_instruction','launching_instruction')", [id])?;
            }
            if let Some(at) = &patch.retry_at {
                tx.execute("INSERT INTO task_drive(task_id, not_before) VALUES (?1, ?2)
                    ON CONFLICT(task_id) DO UPDATE SET not_before = excluded.not_before", params![id, at])?;
            }
            if patch.retry_at.is_some() || patch.interrupted {
                tx.execute("UPDATE task_events SET kind='retry_instruction' WHERE task_id=?1 AND kind='pending_instruction'", [id])?;
            } else if stopped {
                tx.execute("UPDATE task_events SET kind='missed_instruction' WHERE task_id=?1 AND kind IN ('pending_instruction','retry_instruction')", [id])?;
            }
            tx.commit()?;
            (changed, ending_wait)
        };
        if changed == 0 {
            return Err(anyhow!("タスク #{id} が見つかりません"));
        }
        let task = self.get_task(id)?.ok_or_else(|| anyhow!("タスク #{id} が見つかりません"))?;
        let changed = before.as_ref().is_some_and(|b| (b.status, b.executor, &b.plan) != (task.status, task.executor, &task.plan));
        if changed && task.status == TaskStatus::Todo {
            self.note_arrivals([id]);
        }
        if let Some(b) = &before
            && (b.status != task.status || ending_wait)
        {
            // 着手時と終了時の作業ツリーを記録する（DB の錠は外してから git を動かす）
            crate::taskdiff::on_status_change(self, if ending_wait { TaskStatus::Running } else { b.status }, &task);
        }
        Ok(task)
    }

    pub fn get_task_diff_row(&self, task_id: i64) -> Result<Option<TaskDiffRow>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT task_id, repo_root, base_tree, head_tree, state, message, diff_json, captured_at, updated_at \
                 FROM task_diffs WHERE task_id = ?1",
                [task_id],
                |r| {
                    let state: String = r.get(4)?;
                    Ok(TaskDiffRow {
                        task_id: r.get(0)?,
                        repo_root: r.get(1)?,
                        base_tree: r.get(2)?,
                        head_tree: r.get(3)?,
                        state: DiffState::parse(&state).unwrap_or(DiffState::Unavailable),
                        message: r.get(5)?,
                        diff_json: r.get(6)?,
                        captured_at: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    /// 着手から撮影までの区間が同じ作業ツリーで重なるか。実行中・承認待ちの
    /// updated_at は直近の撮影時刻であり、そこで記録が終わったわけではない。
    pub(crate) fn has_worktree_overlap(&self, diff: &TaskDiff) -> Result<bool> {
        let (Some(root), Some(start), Some(end)) = (&diff.repo_root, &diff.captured_at, &diff.updated_at) else {
            return Ok(false);
        };
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM task_diffs d JOIN tasks t ON t.id=d.task_id
                WHERE d.task_id<>?1 AND d.base_tree IS NOT NULL
                  AND (d.repo_root=?2 OR (?5 AND d.repo_root=?2 COLLATE NOCASE))
                  AND julianday(d.captured_at)<julianday(?4)
                  AND (t.status='running' OR (t.status='needs_you' AND t.approval_wait_id IS NOT NULL)
                       OR julianday(d.updated_at)>julianday(?3))
            )",
            params![diff.task_id, root, start, end, cfg!(windows)],
            |row| row.get(0),
        )?)
    }

    pub fn save_task_diff_row(&self, row: &TaskDiffRow) -> Result<()> {
        Self::save_task_diff_in(&self.conn.lock().unwrap(), row)
    }

    /// Git の取得が遅れても、終了時の記録や別の取得で確定した版には書き戻さない。
    pub(crate) fn save_live_task_diff_row(
        &self, row: &TaskDiffRow, previous_at: &str, previous_head: Option<&str>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_diffs d JOIN tasks t ON t.id=d.task_id
                WHERE d.task_id=?1 AND d.updated_at=?2 AND d.head_tree IS ?3
                  AND (t.status='running' OR (t.status='needs_you' AND t.approval_wait_id IS NOT NULL)))",
            params![row.task_id, previous_at, previous_head], |r| r.get(0),
        )?;
        if current {
            Self::save_task_diff_in(&tx, row)?;
        }
        tx.commit()?;
        Ok(current)
    }

    // git の実行中に専用の作業ツリーが決まっても、遅れて届いた別の基準で上書きしない。
    fn save_task_diff_in(conn: &Connection, row: &TaskDiffRow) -> Result<()> {
        let changed = conn.execute(
            "INSERT INTO task_diffs (task_id, repo_root, base_tree, head_tree, state, message, diff_json, captured_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
             WHERE NOT EXISTS (SELECT 1 FROM ticket_checkouts WHERE task_id<>?1
                 AND root_key IN (SELECT value FROM json_each(?10)))
               AND NOT EXISTS (SELECT 1 FROM ticket_checkouts WHERE task_id=?1 AND admin IS NULL)
             ON CONFLICT(task_id) DO UPDATE SET repo_root = excluded.repo_root, base_tree = excluded.base_tree,
             head_tree = excluded.head_tree, state = excluded.state, message = excluded.message,
             diff_json = excluded.diff_json, captured_at = excluded.captured_at, updated_at = excluded.updated_at
             WHERE task_diffs.base_tree IS NULL OR
                 (task_diffs.repo_root IS excluded.repo_root AND task_diffs.base_tree IS excluded.base_tree
                  AND task_diffs.captured_at IS excluded.captured_at)",
            params![
                row.task_id,
                row.repo_root,
                row.base_tree,
                row.head_tree,
                row.state.as_str(),
                row.message,
                row.diff_json,
                row.captured_at,
                row.updated_at,
                worktrees::root_keys(row.repo_root.as_deref())?,
            ],
        )?;
        anyhow::ensure!(changed == 1, "作業ツリーまたは差分の記録開始時点が一致しません");
        Ok(())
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
        Self::latest_pr_check_in(&self.conn.lock().unwrap(), task_id)
    }

    fn latest_pr_check_in(conn: &Connection, task_id: i64) -> Result<Option<PrCheck>> {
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

    // 指示は現在の実行だけが受け取る。報告と停止が競合しても次の実行に持ち越さない。
    #[cfg(test)]
    pub fn queue_instruction(&self, id: i64, message: &str) -> Result<()> {
        self.queue_step_instruction(id, message, None, None)
    }

    #[cfg(test)]
    pub fn queue_step_instruction(&self, id: i64, message: &str, target: Option<&str>, guide: Option<&str>) -> Result<()> {
        let task = self.get_task(id)?.ok_or_else(|| anyhow!("チケットがありません"))?;
        self.queue_for_worker(&task, message, target, guide)
    }

    #[cfg(test)]
    pub fn queue_for_worker(&self, task: &Task, message: &str, target: Option<&str>, guide: Option<&str>) -> Result<()> {
        self.queue_message(task, message, target, guide, MessageOrigin::default())
    }

    pub fn queue_message(&self, task: &Task, message: &str, target: Option<&str>, guide: Option<&str>, origin: MessageOrigin) -> Result<()> {
        let id = task.id;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let at = now_rfc3339();
        if tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1 AND status='running' AND executor='background'
            AND (?3 IS NULL OR pstack_active=1) AND session_id IS ?4
            AND NOT EXISTS (SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending')",
            params![id, at, guide, task.session_id])? == 0 {
            return Err(anyhow!("実行状態が変わりました。もう一度確認してください"));
        }
        let step_index = if let Some(target) = target {
            #[derive(serde::Deserialize)]
            struct Target { index: usize, #[serde(flatten)] step: WorkerStep }
            let target: Target = serde_json::from_str(target)?;
            let json: Option<String> = tx.query_row("SELECT worker_steps FROM tasks WHERE id=?1", [id], |row| row.get(0))?;
            let steps: Vec<WorkerStep> = json.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            if steps.get(target.index) != Some(&target.step) {
                return Err(anyhow!("指示先の作業が変わりました。最新の計画を確認してください"));
            }
            Some(i64::try_from(target.index)?)
        } else { None };
        Self::resolve_message_origin(&tx, id, origin)?;
        tx.execute("INSERT INTO task_events(task_id,at,kind,text,reply_due,requested_guide,step_index)
            VALUES(?1,?2,'pending_instruction',?3,1,?4,?5)", params![id,at,message,guide,step_index])?;
        tx.commit()?;
        Ok(())
    }

    /// ID と並び順を維持し、確保前の利用者の指示だけを置き換える。
    pub fn edit_instruction(&self, task_id: i64, event_id: i64, revision: i64, kind: &str, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 4000 {
            return Err(anyhow!("指示は1〜4000文字で入力してください"));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let body = text.split_once("」について\n").filter(|(head,_)| head.starts_with('「')).map_or(text,|(_,body)|body);
        let changed = tx.execute(
            "UPDATE task_events SET text=?5, instruction_revision=instruction_revision+1,
               step_index=CASE WHEN step_index IS NOT NULL AND instr(?5,'「'||(
                 SELECT json_extract(worker_steps,'$['||step_index||'].text') FROM tasks WHERE id=?1
               )||'」について'||char(10))=1 THEN step_index END,
               requested_guide=CASE WHEN instr(?6,'pstack の '||requested_guide||' を参照して、')=1 THEN requested_guide END
             WHERE task_id=?1 AND id=?2 AND instruction_revision=?3 AND kind=?4
               AND kind IN ('pending_instruction','retry_instruction') AND reply_due=1 AND source_approval IS NULL",
            params![task_id,event_id,revision,kind,text,body])?;
        if changed != 1 {
            return Err(anyhow!("指示の内容か送信状況が変わりました。編集は反映されていません"));
        }
        tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1",params![task_id,now_rfc3339()])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn withdraw_instruction(&self, task_id: i64, event_id: i64) -> Result<()> {
        self.withdraw_instruction_version(task_id,event_id,0)
    }

    /// 通常送信・再開処理のどちらにも確保されていない指示だけを取り消す。
    pub fn withdraw_instruction_version(&self, task_id: i64, event_id: i64, revision: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE task_events SET kind='withdrawn_instruction',reply_due=0 WHERE task_id=?1 AND id=?2 AND instruction_revision=?3 AND kind IN ('pending_instruction','retry_instruction')",
            params![task_id, event_id, revision],
        )?;
        if changed != 1 {
            return Err(anyhow!("内容または送信状況が変わったため取り消せません。最新の指示を確認してください"));
        }
        tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1", params![task_id, now_rfc3339()])?;
        tx.commit()?;
        Ok(())
    }

    /// 却下に添えた伝言は今回の操作に限る。次の起動には持ち越さない。
    /// 未送信・受信未確認の間だけ reply_due を利用者の確認待ちとして使う。
    fn close_approval_feedback(conn: &Connection, task_id: Option<i64>) -> Result<()> {
        // 全件を見るのは起動時だけ。通常の終了時は task_id の索引を使う。
        let scope = if task_id.is_some() { "task_id=?1" } else { "?1 IS NULL" };
        conn.execute(
            &format!("UPDATE task_events SET reply_due=1, kind=CASE
               WHEN kind IN ('steering_instruction','launching_instruction') THEN 'uncertain_instruction'
               ELSE 'missed_instruction' END
             WHERE {scope} AND source_approval IS NOT NULL
               AND kind IN ('pending_instruction','steering_instruction','retry_instruction','launching_instruction')"),
            [task_id])?;
        Ok(())
    }

    /// プロセス終了後の指示を次の起動に回す。起動に失敗したら未送信のまま残す。
    pub fn defer_instructions(&self, id: i64) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::close_approval_feedback(&tx, Some(id))?;
        let changed = tx.execute("UPDATE task_events SET kind='retry_instruction' WHERE task_id=?1 AND kind='pending_instruction'", [id])?;
        tx.commit()?;
        Ok(changed > 0)
    }

    /// 実行役の登録後、プロンプトに載せる前に確保。新たに保留された指示は今回の起動に含めない。
    pub fn claim_retry_instructions(&self, id: i64) -> Result<Vec<String>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind='launching_instruction')",
            [id], |r| r.get::<_,bool>(0))? {
            return Err(anyhow!("前回の指示を再開処理中です"));
        }
        let messages = Self::retry_texts(&tx,id)?;
        if !messages.is_empty() {
            tx.execute("UPDATE task_events SET kind='launching_instruction' WHERE task_id=?1 AND kind='retry_instruction'",[id])?;
            tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1",params![id,now_rfc3339()])?;
        }
        tx.commit()?;
        Ok(messages)
    }

    /// 起動前の失敗のみ再送可能。送達の可能性が残る場合は自動で再送しない。
    pub fn release_retry_instructions(&self, id: Option<i64>, not_started: bool) -> Result<()> {
        let kind = if not_started { "retry_instruction" } else { "uncertain_instruction" };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // 起動時は旧版が保留した却下の伝言も先に切り離す。
        if id.is_none() {
            Self::close_approval_feedback(&tx, None)?;
        }
        tx.execute("UPDATE tasks SET updated_at=?2 WHERE (?1 IS NULL OR id=?1)
            AND EXISTS(SELECT 1 FROM task_events WHERE task_id=tasks.id AND kind='launching_instruction')",
            params![id,now_rfc3339()])?;
        tx.execute("UPDATE task_events SET kind=?2 WHERE (?1 IS NULL OR task_id=?1) AND kind='launching_instruction'",
            params![id,kind])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn retry_instructions(&self, id: i64) -> Result<Vec<String>> {
        Self::retry_texts(&self.conn.lock().unwrap(),id)
    }

    fn retry_texts(conn: &Connection, id: i64) -> Result<Vec<String>> {
        let mut stmt = conn.prepare("SELECT text FROM task_events WHERE task_id=?1 AND kind='retry_instruction' ORDER BY id")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn launched(&self, id: i64) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("UPDATE task_events SET kind='instruction' WHERE task_id=?1 AND kind='launching_instruction'", [id])?;
        tx.execute("UPDATE task_drive SET worker=NULL, next_instructions=NULL, not_before=NULL, watch_url=NULL, watch_until=NULL WHERE task_id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// report と同じロックで先頭の1件だけ確保する。却下理由も追加指示と同じ順に渡す。
    pub(crate) fn claim_steer(&self, id: i64, session: &str) -> Result<Option<(i64, SteerMessage)>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let item = tx.query_row(
            "SELECT e.id,e.text,e.source_approval FROM task_events e JOIN tasks t ON t.id=e.task_id
             WHERE t.id=?1 AND t.status='running' AND t.executor='background'
             AND e.kind IN ('pending_instruction','steering_instruction') ORDER BY e.id LIMIT 1",
            [id], |r| {
                let source_approval: Option<String> = r.get(2)?;
                Ok((r.get::<_,i64>(0)?, SteerMessage {
                    text: r.get(1)?, is_approval_feedback: source_approval.is_some(), source_approval,
                }))
            }).optional()?;
        let Some((event, message)) = item else { return Ok(None) };
        if tx.execute("UPDATE task_events SET kind='steering_instruction', steer_session=?2
            WHERE id=?1 AND kind='pending_instruction'", params![event, session])? == 0 {
            return Ok(None);
        }
        tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1", params![id, now_rfc3339()])?;
        tx.commit()?;
        Ok(Some((event, message)))
    }

    /// ACP の終了応答より先に、同じ会話の報告で返信（却下の伝言は受信）が確定したか。
    pub fn steer_answered(&self, id: i64, event: i64, session: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM task_events e JOIN tasks t ON t.id=e.task_id
              WHERE t.id=?1 AND e.id=?2 AND e.steer_session=?3 AND t.session_id=?3
              AND e.kind='instruction' AND (e.reply_event_id IS NOT NULL OR e.source_approval IS NOT NULL))",
            params![id,event,session], |r| r.get(0))?)
    }

    /// 遅れて届いた受信確認を元の会話の指示にだけ結び付ける。再送や返答の代用はしない。
    pub(crate) fn confirm_steer_receipt(&self, id: i64, event: i64, session: &str, feedback: bool) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE task_events SET kind='instruction', feedback_sent=?4,
               reply_due=CASE WHEN source_approval IS NOT NULL THEN 0 ELSE reply_due END
             WHERE task_id=?1 AND id=?2 AND steer_session=?3
               AND (source_approval IS NOT NULL)=?4
               AND (kind='steering_instruction' OR (kind='uncertain_instruction' AND reply_due=1))
               AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND session_id=?3
                          AND (status='running' OR (?4 AND status='needs_you' AND approval_wait_id IS NOT NULL))
                          AND executor='background')",
            params![id,event,session,feedback],
        )? == 1;
        if changed {
            tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1", params![id, now_rfc3339()])?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// 受信済みで未回答のままなら、ACP の応答後も同じ会話からの返答を照合できる。
    pub fn awaiting_steer_reply(&self, id: i64, event: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM task_events e JOIN tasks t ON t.id=e.task_id
              WHERE t.id=?1 AND e.id=?2 AND t.session_id=e.steer_session AND t.session_id LIKE 'opencode:%'
              AND t.status='running' AND t.executor='background' AND e.kind='instruction' AND e.reply_due=1)",
            params![id,event], |r| r.get(0))?)
    }

    /// 明示的に拒否された場合だけ報告待ちに戻す。通信断では再送せず受信未確認とする。
    pub fn finish_steer(&self, id: i64, event: i64, accepted: Option<bool>) -> Result<()> {
        let kind = match accepted {
            Some(true) => "instruction",
            Some(false) => "pending_instruction",
            None => "uncertain_instruction",
        };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if tx.execute("UPDATE task_events SET
            kind=CASE WHEN source_approval IS NOT NULL AND ?3='pending_instruction' THEN 'missed_instruction' ELSE ?3 END,
            reply_due=CASE WHEN source_approval IS NOT NULL THEN ?3<>'instruction' ELSE reply_due END
            WHERE task_id=?1 AND id=?2 AND kind='steering_instruction'",
            params![id,event,kind])? == 1 {
            tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1", params![id, now_rfc3339()])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 起動前にも確認する。古い下書きや別の仕事からは再送できない。
    pub fn check_message_origin(&self, task_id: i64, origin: MessageOrigin) -> Result<()> {
        if origin == MessageOrigin::default() { return Ok(()); }
        Self::validate_message_origin(&self.conn.lock().unwrap(), task_id, origin)
    }

    fn validate_message_origin(conn: &Connection, task_id: i64, origin: MessageOrigin) -> Result<()> {
        if let Some(id) = origin.restored_from
            && !conn.prepare("SELECT 1 FROM task_events WHERE task_id=?1 AND id=?2
                AND kind='missed_instruction' AND reply_due=1 AND source_approval IS NULL")?.exists(params![task_id, id])? {
            return Err(anyhow!("元の指示はすでに確認済みか、再送できません"));
        }
        if let Some(id) = origin.quoted_reply_id
            && !conn.prepare("SELECT 1 FROM task_events WHERE task_id=?1 AND id=?2 AND kind='worker_reply'")?.exists(params![task_id, id])? {
            return Err(anyhow!("返信先が見つかりません。引用を確認してください"));
        }
        Ok(())
    }

    /// 受付と同じ取引で、復元元の通知と引用先だけを消す。履歴や別の返答の未読は維持する。
    fn resolve_message_origin(tx: &rusqlite::Transaction<'_>, task_id: i64, origin: MessageOrigin) -> Result<()> {
        Self::validate_message_origin(tx, task_id, origin)?;
        if let Some(id) = origin.restored_from {
            tx.execute("UPDATE task_events SET reply_due=0 WHERE task_id=?1 AND id=?2", params![task_id,id])?;
        }
        if let Some(id) = origin.quoted_reply_id {
            tx.execute("UPDATE task_events SET unread_reply=0 WHERE task_id=?1 AND id=?2", params![task_id,id])?;
        }
        Ok(())
    }

    /// 送信に失敗した指示に限り、利用者が確認したら通知を下げる。
    /// 受信済みの指示が持つ返答義務は解除しない。送達結果・本文・更新日時も残す。
    pub fn acknowledge_delivery_issue(&self, task_id: i64, event_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE task_events SET reply_due=0 WHERE task_id=?1 AND id=?2
             AND kind IN ('missed_instruction','uncertain_instruction') AND reply_due=1",
            params![task_id, event_id],
        )?;
        Ok(())
    }


    /// 表示した返答まで。後着の返答や他のチケットには触れず、仕事の更新時刻も変えない。
    pub fn read_replies(&self, task_id: i64, through: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE task_events SET unread_reply=0
            WHERE task_id=?1 AND unread_reply=1 AND id<=?2
            AND EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND id=?2 AND kind='worker_reply')",
            params![task_id, through])?;
        Ok(())
    }

    /// 旧版の指示、取り消し、受信未確認、承認カードでの却下理由は返答待ちにしない。
    fn reply_ids_in(conn: &Connection, id: i64) -> Result<Vec<i64>> {
        let mut stmt = conn.prepare("SELECT id FROM task_events WHERE task_id=?1 AND kind='instruction' AND reply_due=1 ORDER BY id")?;
        Ok(stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending_reply_ids(&self, id: i64) -> Result<Vec<i64>> {
        Self::reply_ids_in(&self.conn.lock().unwrap(), id)
    }

    pub fn awaiting_replies(&self, id: i64) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM task_events WHERE task_id=?1 AND kind='instruction' AND reply_due=1",
            [id], |r| r.get(0))?)
    }

    /// 返答を出さずに終了したとき、最新の指示について一度だけ自動で再開する。
    pub fn retry_reply(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "INSERT INTO task_events(task_id,at,kind,text)
             SELECT ?1,?2,'reply_nudge','追加指示への返答を実行役に再依頼'
             WHERE (SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind='instruction' AND reply_due=1)
             > COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind='reply_nudge'),0)",
            params![id, now_rfc3339()])? == 1)
    }

    pub fn take_instructions(&self, id: i64) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        if conn.query_row("SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind='steering_instruction')", [id], |r| r.get::<_, bool>(0))? {
            return Err(anyhow!("追加指示を送信中です。指示を確認してから再報告してください。OpenCode では追加指示に明記された received_instruction_id を指定してください"));
        }
        let mut stmt = conn.prepare("SELECT text FROM task_events WHERE task_id=?1 AND kind='pending_instruction' ORDER BY id")?;
        let messages = stmt.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        if !messages.is_empty() {
            conn.execute("UPDATE task_events SET kind='instruction' WHERE task_id=?1 AND kind='pending_instruction'", [id])?;
        }
        Ok(messages)
    }

    /// 実行役が受信済みで、まだ返答していない利用者の質問だけ。本文から手順名を推測しない。
    pub fn requested_guides(&self, id: i64, targets: Option<&[i64]>) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT requested_guide FROM task_events WHERE task_id=?1 AND kind='instruction' AND reply_due=1
             AND (?2 IS NULL OR id IN (SELECT value FROM json_each(?2)))
             AND requested_guide IS NOT NULL AND source_approval IS NULL GROUP BY requested_guide ORDER BY MIN(id)")?;
        Ok(stmt.query_map(params![id,targets.map(serde_json::to_string).transpose()?], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// 設定や session_id が途中で変わっても、今回の起動時に選んだ手順の受け取り方で判定する。
    pub fn pstack_run(&self, id: i64) -> Result<(bool, BTreeSet<String>)> {
        let conn = self.conn.lock().unwrap();
        let Some((start, via_mcp)) = conn.query_row(
            "SELECT id,kind='pstack_mcp_start' FROM task_events WHERE task_id=?1
             AND kind IN ('pstack_start','pstack_mcp_start') ORDER BY id DESC LIMIT 1",
            [id], |r| Ok((r.get::<_,i64>(0)?, r.get::<_,bool>(1)?))).optional()? else {
                return Ok(Default::default());
            };
        let mut stmt = conn.prepare("SELECT text FROM task_events WHERE task_id=?1 AND id>?2 AND kind='pstack_guide'")?;
        let names = stmt.query_map(params![id,start], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok((via_mcp, names))
    }

    /// 同じ実行で同じ手順を再取得しても履歴は1件だけ残す。手順の本文とパスは保存しない。
    pub fn record_guide(&self, id: i64, name: &str, worker: bool) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let at = now_rfc3339();
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND status='running'
            AND pstack_active=1 AND executor='background')", [id], |r| r.get::<_,bool>(0))? {
            return Err(anyhow!("pstack を指定した実行中のチケットだけが手順を取得できます"));
        }
        let added = tx.execute(
            "INSERT INTO task_events(task_id,at,kind,text) SELECT ?1,?2,'pstack_guide',?3
             WHERE NOT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind='pstack_guide' AND text=?3
             AND id>COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind IN ('pstack_start','pstack_mcp_start')),0))",
            params![id,at,name])?;
        let worker_added = worker && tx.execute(
            "INSERT INTO task_events(task_id,at,kind,text) SELECT ?1,?2,'pstack_worker','worker.md'
             WHERE NOT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND kind='pstack_worker'
             AND id>COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind IN ('pstack_start','pstack_mcp_start')),0))",
            params![id,at])? > 0;
        if added > 0 || worker_added {
            tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1", params![id,at])?;
        }
        tx.commit()?;
        Ok(added > 0 || worker_added)
    }

    #[cfg(test)]
    pub fn record_answer(&self, task_id: i64, question: &str, answer: &str) -> Result<()> {
        self.record_answer_with_context(task_id, question, answer, None)
    }

    #[cfg(test)]
    pub fn record_answer_with_context(&self, task_id: i64, question: &str, answer: &str, brief: Option<&ReportBrief>) -> Result<()> {
        let context = brief.map(|b| b.answer_context().to_string());
        let conn = self.conn.lock().unwrap();
        Self::insert_answer(&conn,task_id,question,answer,context)
    }

    fn insert_answer(conn: &Connection, task_id: i64, question: &str, answer: &str, context: Option<String>) -> Result<()> {
        conn.execute(
            "INSERT INTO task_events(task_id,at,kind,text,answered_question,answer_context) VALUES(?1,?2,'note',?3,?4,?5)",
            params![task_id, now_rfc3339(), format!("自分: {answer}"), question, context])?;
        if crate::selection::withdrawn(answer) && Self::search_active(conn,task_id)? {
            conn.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'improvement_withdrawn','本人が改善点の選定を取り消しました')",
                params![task_id,now_rfc3339()])?;
        }
        Ok(())
    }

    /// 推進役が受け持つ版の質問と照合した、同じチケットの最後の直接回答だけ。
    pub fn matching_answer(&self, id: i64, version: &str) -> Result<Option<serde_json::Value>> {
        self.answer_for_version(id, version, None)
    }

    pub fn begin_answer_review(&self, task: &Task, answer_id: i64) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE tasks SET pending_answer_id=?3 WHERE id=?1 AND updated_at=?2
             AND status='running' AND executor='background' AND approval_wait_id IS NULL
             AND EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND id=?3 AND answered_question IS NOT NULL)",
            params![task.id, task.updated_at, answer_id])?;
        Ok(())
    }

    /// 差し戻した質問に実際に提示した回答だけ。再回答や承認待ちを経た古い照合は使わない。
    pub fn pending_answer_review(&self, task: &Task) -> Result<Option<(i64, serde_json::Value)>> {
        let pending = self.conn.lock().unwrap().query_row(
            "SELECT e.id,e.answered_question FROM tasks t JOIN task_events e ON e.id=t.pending_answer_id
             WHERE t.id=?1 AND e.task_id=t.id AND e.answered_question IS NOT NULL",
            [task.id], |row| Ok((row.get::<_,i64>(0)?, row.get::<_,String>(1)?)),
        ).optional()?;
        let Some((id, question)) = pending else { return Ok(None) };
        Ok(self.answer_before_handoff(task, &question)?
            .filter(|a| a["answerId"] == id).map(|a| (id, a)))
    }

    /// 同じ回答の再照合は一度まで。段階変更や別のメモでは回数を戻さない。
    pub fn retry_answer_review(&self, task: &Task, answer_id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "INSERT INTO task_events(task_id,at,kind,text,reviewed_answer_id)
             SELECT t.id,?3,'progress','前回の回答を照合するため再開',?2 FROM tasks t
             WHERE t.id=?1 AND t.pending_answer_id=?2 AND t.updated_at=?4
               AND t.status='running' AND t.executor='background' AND t.approval_wait_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=t.id AND status='pending')
               AND NOT EXISTS(SELECT 1 FROM task_events WHERE task_id=t.id AND kind='progress' AND reviewed_answer_id=?2)",
            params![task.id, answer_id, now_rfc3339(), task.updated_at])? == 1)
    }

    /// 実行役の質問はまだチケットに登録されていない。報告元の実行中の版だけを対象にする。
    pub fn answer_before_handoff(&self, task: &Task, question: &str) -> Result<Option<serde_json::Value>> {
        self.answer_for_version(task.id, &task.updated_at, Some(question.trim()))
    }

    fn answer_for_version(&self, id: i64, version: &str, proposed: Option<&str>) -> Result<Option<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(&format!(
            "SELECT e.at,e.answered_question,e.text,e.answer_context,e.id FROM tasks t JOIN task_events e ON e.task_id=t.id
             WHERE t.id=?1 AND t.updated_at=?2 AND t.executor='background'
               AND ((?4 IS NULL AND t.status='needs_you') OR (?4 IS NOT NULL AND t.status='running'))
               AND t.approval_wait_id IS NULL AND t.source<>?3 AND e.answered_question IS NOT NULL
               AND {answered}={current}
               AND NOT EXISTS(SELECT 1 FROM approvals a WHERE a.task_id=t.id AND a.status='pending')
             ORDER BY e.id DESC LIMIT 1",
            answered = question_key_sql("e.answered_question"), current = question_key_sql("COALESCE(?4,t.needs)")),
            params![id, version, crate::gate::SOURCE_GATE, proposed], |r| {
                let text: String = r.get(2)?;
                Ok(serde_json::json!({
                    "answerId":r.get::<_,i64>(4)?,
                    "previousReport":r.get::<_,Option<String>>(3)?.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()),
                    "taskId":id, "at":r.get::<_,String>(0)?, "question":r.get::<_,String>(1)?,
                    "answer":text.strip_prefix("自分: ").unwrap_or(&text)
                }))
            },
        ).optional()?.filter(|a| !a["question"].as_str().is_some_and(crate::orchestrator::is_rate_limit_notice)))
    }

    /// 同じチケットで最後に回答した5問。質問ごとに最新の回答とその時の判断材料だけを渡す。通常のメモ・承認・秘書の要約は含めない。
    pub fn recent_answers(&self, task_id: i64) -> Result<Vec<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT at,answered_question,text,answer_context FROM task_events WHERE id IN (
               SELECT MAX(id) FROM task_events WHERE task_id=?1 AND answered_question IS NOT NULL
               GROUP BY {question})
             ORDER BY id DESC", question = question_key_sql("answered_question")))?;
        let mut rows = stmt.query([task_id])?;
        let mut answers = Vec::new();
        while let Some(r) = rows.next()? {
            let question: String = r.get(1)?;
            // 旧版が質問への回答として記録した再開操作で、本物の回答を押し出さない。
            if crate::orchestrator::is_rate_limit_notice(&question) { continue; }
            let text: String = r.get(2)?;
            answers.push(serde_json::json!({
                "previousReport": r.get::<_,Option<String>>(3)?.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()),
                "at": r.get::<_,String>(0)?, "question": question,
                "answer": text.strip_prefix("自分: ").unwrap_or(&text)
            }));
            if answers.len() == 5 { break; }
        }
        Ok(answers)
    }

    /// 終了通知を対応付けられる操作だけを完了時の照合対象にする。
    pub fn begin_tool(&self, task_id: i64, label: &str, tracked: bool) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("INSERT INTO task_events(task_id,at,kind,text,operation_review)
            SELECT id,?2,'tool',?3,?4 AND executor='background' AND status NOT IN ('done','dropped')
            FROM tasks WHERE id=?1 RETURNING id", params![task_id,now_rfc3339(),label,tracked], |r|r.get(0))?)
    }

    fn record_failure(conn: &Connection, id: i64, v: &Verification, at: &str) -> Result<()> {
        let fingerprint = if let Some(check_id) = &v.check_id {
            conn.query_row("SELECT json_extract(c.value,'$.fingerprint') FROM tasks t, json_each(t.observed_checks) c
                WHERE t.id=?1 AND json_extract(c.value,'$.checkId')=?2 AND json_extract(c.value,'$.failed')=1
                AND json_extract(c.value,'$.carried')=0", params![id,check_id], |row| row.get::<_,String>(0))
                .optional()?.ok_or_else(|| anyhow!("検証記録が更新されました。get_task で確認して再報告してください"))?
        } else { String::new() };
        conn.execute("INSERT OR REPLACE INTO reported_failures(task_id,method,observation,at,check_id,fingerprint)
            VALUES(?1,?2,?3,?4,?5,?6)", params![id,v.method,v.observation,at,v.check_id,fingerprint])?;
        Ok(())
    }

    /// 完了を受理しない場合も失敗は残す。報告の返信・成功・段階移動は適用しない。
    pub fn reject_verification(&self, id: i64, text: &str, checks: &[Verification]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::ensure_not_stopped(&tx, id)?;
        let at = now_rfc3339();
        if tx.execute("UPDATE tasks SET updated_at=?2 WHERE id=?1 AND status NOT IN ('done','dropped')",params![id,at])? != 1 {
            return Err(anyhow!("対象のチケットはすでに終了しています"));
        }
        for v in checks.iter().filter(|v| v.outcome == VerificationOutcome::Failed) {
            Self::record_failure(&tx,id,v,&at)?;
        }
        tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'progress',?3)",params![id,at,text])?;
        tx.commit()?;
        Ok(())
    }

    // ボードと実行役に同じ照合結果を渡す。終了コードだけで報告済みにはしない。
    fn open_failures_in(conn: &Connection, task_id: i64) -> rusqlite::Result<Vec<ReportedFailure>> {
        let mut stmt = conn.prepare_cached("SELECT f.id,f.method,f.observation,f.at,f.check_id,
            (SELECT c.value FROM tasks t, json_each(t.observed_checks) c
             WHERE t.id=f.task_id AND f.check_id IS NOT NULL AND json_extract(c.value,'$.fingerprint')=f.fingerprint
             AND json_extract(c.value,'$.carried')=0)
            FROM reported_failures f WHERE f.task_id=?1 ORDER BY f.id DESC")?;
        stmt.query_map([task_id], |r| {
            let current = r.get::<_,Option<String>>(5)?
                .and_then(|s| serde_json::from_str::<crate::observed::Check>(&s).ok());
            let check_id: Option<String> = r.get(4)?;
            let recheck_exited_at = current.as_ref().filter(|c| c.check_id.is_some() && c.check_id != check_id
                && !c.failed && !c.outdated && c.exit_code == Some(0)).map(|c| c.at.clone());
            Ok(ReportedFailure {
                id: r.get(0)?, method: r.get(1)?, observation: r.get(2)?, at: r.get(3)?,
                check_id, current_check_id: current.and_then(|c| c.check_id), recheck_exited_at,
            })
        })?.collect()
    }

    pub fn open_failures(&self, task_id: i64) -> Result<Vec<ReportedFailure>> {
        Ok(Self::open_failures_in(&self.conn.lock().unwrap(), task_id)?)
    }

    /// 実行役が自分のチケットで参照する過去の検証。現行の報告と同じものは返さない。
    pub fn past_verifications(&self, id: i64) -> Result<Vec<serde_json::Value>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT verification_record FROM task_events WHERE id IN (
            SELECT MAX(e.id) FROM task_events e JOIN tasks t ON t.id=e.task_id
            WHERE e.task_id=?1 AND e.verification_record IS NOT NULL
              AND json_extract(e.verification_record,'$.reportedAt') IS NOT json_extract(t.report_brief,'$.reportedAt')
            GROUP BY json_extract(e.verification_record,'$.phase') ORDER BY MAX(e.id) DESC LIMIT 3)
            ORDER BY id DESC")?;
        let records = stmt.query_map([id], |row|row.get::<_,String>(0))?;
        records.map(|record|Ok(serde_json::from_str(&record?)?)).collect()
    }

    pub fn open_operations(&self, id: i64) -> Result<Vec<serde_json::Value>> {
        Self::open_operations_in(&self.conn.lock().unwrap(),id)
    }

    /// 実行役に返す一覧と照合対象の印を同じ時点で確定する。
    pub fn present_operations(&self, id: i64) -> Result<Vec<serde_json::Value>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("UPDATE task_events SET operation_review=5 WHERE task_id=?1
            AND operation_review>0 AND operation_review=1",[id])?;
        let operations = Self::open_operations_in(&tx,id)?;
        tx.commit()?;
        Ok(operations)
    }

    fn open_operations_in(conn: &Connection, id: i64) -> Result<Vec<serde_json::Value>> {
        let mut stmt = conn.prepare("SELECT COALESCE(finish.id,e.id),e.at,e.text,finish.kind,e.id FROM task_events e
            LEFT JOIN task_events finish ON finish.tool_start_id=e.id AND finish.task_id=e.task_id
            WHERE e.task_id=?1 AND e.operation_review>0 AND e.operation_review IN (1,3,5) ORDER BY e.id")?;
        let rows = stmt.query_map([id], |row| Ok(serde_json::json!({
            "id": row.get::<_,i64>(0)?, "startedAt":row.get::<_,String>(1)?, "label":row.get::<_,String>(2)?,
            "lateOutcome":row.get::<_,Option<String>>(3)?, "startId":row.get::<_,i64>(4)?
        })))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 操作名は開始時の要約を使い、引数や出力の本文は追加しない。
    pub fn finish_tool(&self, task_id: i64, start_id: i64, outcome: crate::stream::ToolOutcome) -> Result<Option<String>> {
        use crate::stream::ToolOutcome;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let at = now_rfc3339();
        let added = tx.execute(
            "INSERT OR IGNORE INTO task_events(task_id,at,kind,text,tool_start_id)
             SELECT task_id,?3,?4,text,id FROM task_events WHERE task_id=?1 AND id=?2 AND kind='tool'",
            params![task_id, start_id, at, outcome.kind()])?;
        let mut blocked = None;
        if added == 1 && outcome != ToolOutcome::Ended
            && let Some(label) = tx.query_row(
                "UPDATE task_events SET operation_review=3 WHERE task_id=?1 AND id=?2 AND operation_review=2 RETURNING text",
                params![task_id,start_id], |r|r.get::<_,String>(0)).optional()? {
            let result = if outcome == ToolOutcome::Failed { "失敗" } else { "取消" };
            let reason = format!("完了報告後に操作の{result}を検出 · {label}。成果への影響を再確認してください");
            if tx.execute("UPDATE tasks SET status='blocked',blocker=?2,status_line=?2,updated_at=?3,
                    result=NULL,report_brief=NULL WHERE id=?1 AND status='done' AND executor='background'",
                    params![task_id,reason,at])? == 1 {
                blocked = Some(reason.clone());
            }
            tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,'status',?3)",
                params![task_id,at,reason])?;
        }
        tx.commit()?;
        Ok(blocked)
    }

    pub fn add_event(&self, task_id: i64, kind: &str, text: &str) -> Result<TaskEvent> {
        let at = now_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO task_events (task_id, at, kind, text) VALUES (?1, ?2, ?3, ?4)",
            params![task_id, at, kind, text],
        )?;
        Ok(TaskEvent { approval:None, approval_decision:None, feedback_sent:false, is_approval_feedback:false, reply_progress:None, resolution_kind:None, verification_record:None, revision:None, reviewed_answer:None, later_answer_id:None, requested_guide:None, guide_event_id:None, guide_at:None, tool_start_id:None, tool_started_at:None, answered_question: None, awaiting_reply: false, reply_event_id: None, id: conn.last_insert_rowid(), task_id, at, kind: kind.into(), text: text.into() })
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
    /// ツール操作の履歴に押し出されないよう、件数に関わらず全て含める。直近の対話も別枠で残す。
    pub fn list_events(&self, task_id: i64, limit: i64) -> Result<Vec<TaskEvent>> {
        self.events_with_replies(task_id, limit, false)
    }

    pub fn events_with_replies(&self, task_id: i64, limit: i64, include_unread: bool) -> Result<Vec<TaskEvent>> {
        self.read_events(task_id, limit, include_unread, false)
    }

    /// Tauri の履歴だけに申請と判断の対応を添える。履歴の原本と実行役に渡す記録は変更しない。
    pub(crate) fn display_events(&self, task_id: i64, limit: i64) -> Result<Vec<TaskEvent>> {
        let mut events = self.read_events(task_id, limit, true, true)?;
        // 旧版ではシェルのパスの途中で切れ、コマンドが一文字も残らなかった。
        // 近くの申請を同じ操作とみなさず、既知の切り詰め形式だけに適用する。
        const SHELL: &str = r#""C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe""#;
        for event in &mut events {
            if matches!(event.kind.as_str(), "tool" | "tool_end" | "tool_failed" | "tool_cancelled")
                && event.text.strip_suffix('…').is_some_and(|s| s.eq_ignore_ascii_case(&SHELL[..40]))
            {
                event.text = "PowerShell（操作名の記録なし）".into();
            }
        }
        Ok(events)
    }

    fn read_events(&self, task_id: i64, limit: i64, include_unread: bool, for_display: bool) -> Result<Vec<TaskEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, task_id, at, kind, text, (kind='instruction' AND reply_due=1), reply_event_id, answered_question,
                    tool_start_id, (SELECT s.at FROM task_events s WHERE s.id=task_events.tool_start_id AND s.task_id=task_events.task_id),
                    requested_guide,guide_event_id,(SELECT g.at FROM task_events g WHERE g.id=task_events.guide_event_id
                      AND g.task_id=task_events.task_id AND g.kind='pstack_guide' AND g.text=task_events.requested_guide),
                    CASE WHEN answered_question IS NOT NULL THEN
                      (SELECT MAX(a.id) FROM task_events a WHERE a.task_id=task_events.task_id
                       AND a.id>task_events.id AND a.answered_question IS NOT NULL AND {later}={original}) END,
                    CASE WHEN source_approval IS NULL AND kind IN ('pending_instruction','retry_instruction')
                         AND reply_due=1 THEN instruction_revision END,
                    CASE WHEN ?3 THEN verification_record END, resolution_kind,
                    (SELECT json_object('id',p.id,'text',p.text,'at',p.at) FROM task_events p
                      WHERE p.id=task_events.reply_progress_id AND p.task_id=task_events.task_id AND p.kind='reply_progress'),
                    source_approval IS NOT NULL
             FROM task_events WHERE task_id = ?1 AND ((kind='instruction' AND reply_due=1)
                OR (?4 AND id IN (SELECT instruction_id FROM completed_feedback WHERE task_id=?1
                                  UNION ALL SELECT decision_id FROM completed_feedback WHERE task_id=?1))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind IN ('improvement_selected','improvement_ruled_out') ORDER BY id DESC LIMIT 3))
                OR (?3 AND id IN (SELECT MAX(id) FROM task_events WHERE task_id=?1 AND verification_record IS NOT NULL
                    AND json_extract(verification_record,'$.reportedAt') IS NOT
                        (SELECT json_extract(report_brief,'$.reportedAt') FROM tasks WHERE id=?1)
                    GROUP BY json_extract(verification_record,'$.phase') ORDER BY MAX(id) DESC LIMIT 8))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind IN ('watch_ready','watch_recheck') ORDER BY id DESC LIMIT 4))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind='check_recovered' ORDER BY id DESC LIMIT 5))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind='failure_resolved' ORDER BY id DESC LIMIT 5))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind IN ('operation_issue','operation_reconciled') ORDER BY id DESC LIMIT 10))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND kind IN ('tool_failed','tool_cancelled') ORDER BY id DESC LIMIT 5))
                OR (?3 AND reply_due=1 AND kind IN ('missed_instruction','uncertain_instruction'))
                OR (?3 AND id IN (SELECT id FROM task_events WHERE task_id=?1 AND reviewed_answer_id IS NOT NULL AND kind='answer_continued'
                                   ORDER BY id DESC LIMIT 5))
                OR (?3 AND id IN (SELECT MAX(id) FROM task_events WHERE task_id=?1 AND answered_question IS NOT NULL
                                   GROUP BY {question} ORDER BY MAX(id) DESC LIMIT 5))
                OR (?3 AND (unread_reply=1 OR reply_event_id IN
                    (SELECT id FROM task_events WHERE task_id=?1 AND unread_reply=1)))
                OR reply_event_id=(SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind='worker_reply')
                OR id=(SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind='worker_reply')
                OR (kind IN ('pstack_guide','pstack_worker') AND id>COALESCE((SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind IN ('pstack_start','pstack_mcp_start')),0))
                OR id=(SELECT MAX(id) FROM task_events WHERE task_id=?1 AND kind IN ('pstack_start','pstack_mcp_start'))
                OR kind IN ('phase','pending_instruction','steering_instruction','retry_instruction','launching_instruction') OR id IN \
             (SELECT id FROM task_events WHERE task_id = ?1 ORDER BY id DESC LIMIT ?2) OR id IN
             (SELECT id FROM task_events WHERE task_id = ?1 AND (kind IN ('instruction','worker_reply','missed_instruction','uncertain_instruction','brief','answer_continued')
                OR (kind='note' AND substr(text,1,3)='自分:')) ORDER BY id DESC LIMIT 16)) ORDER BY id DESC",
            later = question_key_sql("a.answered_question"), original = question_key_sql("task_events.answered_question"),
            question = question_key_sql("answered_question"),
        ))?;
        let rows = stmt.query_map(params![task_id, limit, include_unread, for_display], |r| {
            Ok(TaskEvent { approval:None, approval_decision:None, feedback_sent:false, is_approval_feedback:r.get(18)?, reply_progress:r.get::<_,Option<String>>(17)?.and_then(|v|serde_json::from_str(&v).ok()),
                resolution_kind:r.get::<_,Option<String>>(16)?.and_then(|v|serde_json::from_value(v.into()).ok()),
                verification_record:r.get::<_,Option<String>>(15)?.and_then(|v|serde_json::from_str(&v).ok()),
                revision:r.get(14)?, reviewed_answer:None, later_answer_id:r.get(13)?, requested_guide:r.get(10)?, guide_event_id:r.get(11)?, guide_at:r.get(12)?, tool_start_id:r.get(8)?, tool_started_at:r.get(9)?, answered_question: r.get(7)?, awaiting_reply: r.get(5)?, reply_event_id: r.get(6)?, id: r.get(0)?, task_id: r.get(1)?, at: r.get(2)?, kind: r.get(3)?, text: r.get(4)? })
        })?;
        let mut list = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for event in &mut list {
            if event.answered_question.as_deref().is_some_and(crate::orchestrator::is_rate_limit_notice) {
                event.answered_question = None;
                event.later_answer_id = None;
            }
        }
        // 回答本文や当時の判断材料は詳細画面だけに渡す。後から同じ質問に答え直しても差し替えない。
        if include_unread && list.iter().any(|e| e.kind=="answer_continued") {
            let mut linked = conn.prepare(&format!(
                "SELECT c.id,a.id,a.at,a.answered_question,a.text,a.answer_context,
                    EXISTS(SELECT 1 FROM task_events newer WHERE newer.task_id=a.task_id
                           AND newer.id>a.id AND newer.answered_question IS NOT NULL AND {later}={original})
                 FROM task_events c JOIN task_events a ON a.id=c.reviewed_answer_id AND a.task_id=c.task_id
                 WHERE c.task_id=?1 AND c.reviewed_answer_id IS NOT NULL AND c.kind='answer_continued'
                   AND a.answered_question IS NOT NULL AND a.id<c.id ORDER BY c.id DESC LIMIT 5",
                later = question_key_sql("newer.answered_question"), original = question_key_sql("a.answered_question")))?;
            let mut rows = linked.query([task_id])?;
            while let Some(row) = rows.next()? {
                let event_id: i64 = row.get(0)?;
                let Some(event) = list.iter_mut().find(|e| e.id == event_id) else { continue };
                let question: String = row.get(3)?;
                if crate::orchestrator::is_rate_limit_notice(&question) { continue; }
                let text: String = row.get(4)?;
                let Some(reason) = event.text.strip_prefix(&format!("{question} — ")) else { continue };
                event.reviewed_answer = Some(ReviewedAnswer {
                    id: row.get(1)?, at: row.get(2)?, question,
                    answer: text.strip_prefix("自分: ").unwrap_or(&text).to_owned(),
                    reason: reason.to_owned(), superseded: row.get(6)?,
                    report: row.get::<_,Option<String>>(5)?.and_then(|raw| serde_json::from_str(&raw).ok()),
                });
            }
        }
        if for_display {
            approval_history::attach(&conn, task_id, &mut list)?;
        }
        list.reverse();
        Ok(list)
    }

    // ---- approvals ----

    /// 同じチケットで同じファイルパスへの判断を何度求めたか。権限を再利用するための照合ではない。
    pub fn prior_path_decisions(&self, task_id: i64, path: &str) -> Result<(i64, i64)> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE status='denied') FROM approvals WHERE task_id=?1 AND status IN ('allowed','denied')
             AND CASE WHEN json_valid(input) THEN CASE
                    WHEN json_type(input,'$.belphApproval') IS NULL THEN NULLIF(json_extract(input,'$.rawInput.filepath'),'')
                    WHEN json_extract(input,'$.belphApproval.action') IN ('path','file','read','edit','delete')
                    THEN json_extract(input,'$.belphApproval.target') END END = ?2",
            params![task_id, path], |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    fn waiting_in(conn: &Connection, id: i64) -> Result<bool> {
        Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND approval_wait_id IS NOT NULL)", [id], |r| r.get(0))?)
    }

    pub fn waiting_for_approval(&self, id: i64) -> Result<bool> {
        Self::waiting_in(&self.conn.lock().unwrap(), id)
    }

    /// 実行中以外のチケットに紐づく申請も含む。
    pub fn has_pending_approval(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending')", [id], |r| r.get(0))?)
    }

    pub fn insert_approval(&self, a: &Approval) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if a.requester == "worker" && a.status == ApprovalStatus::Pending && let Some(id) = a.task_id {
            Self::ensure_not_stopped(&tx, id)?;
        }
        tx.execute(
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
        if let Some(task) = a.task_id && a.status == ApprovalStatus::Pending {
            let needs = format!("承認待ち: {}", a.summary);
            let at = now_rfc3339();
            if tx.execute(
                "UPDATE tasks SET approval_wait_id=?2, status='needs_you', needs=?3, updated_at=?4
                 WHERE id=?1 AND executor='background' AND (status='running' OR approval_wait_id IS NOT NULL)",
                params![task, a.id, needs, at])? == 1 {
                tx.execute("INSERT INTO task_events(task_id,at,kind,text,approval_id,approval_decision)
                    VALUES(?1,?2,'approval',?3,?4,0)", params![task,at,needs,a.id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_approval(&self, id: &str) -> Result<Option<Approval>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(&format!("SELECT {APPROVAL_COLUMNS} FROM approvals WHERE id = ?1"), [id], approval_from_row)
            .optional()?)
    }

    /// RPC の判断応答には自由文を載せられない。却下と実行役への伝言は一緒に確定する。
    /// 最後の承認待ちが解けて実行に戻った場合だけ、そのチケット番号を返す。
    pub fn decide_approval(&self, id: &str, status: ApprovalStatus, feedback: Option<&str>) -> Result<Option<i64>> {
        self.decide_approval_with_details(id, status, feedback, None, false)
    }

    pub(crate) fn decide_approval_with_details(&self, id: &str, status: ApprovalStatus, feedback: Option<&str>, message: Option<&str>, repeat_read: bool) -> Result<Option<i64>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let at = now_rfc3339();
        if tx.execute("UPDATE approvals SET status=?1, decided_at=?2 WHERE id=?3 AND status='pending'",
            params![status.as_str(), at, id])? != 1 {
            return Err(anyhow!("この承認はすでに処理済みです"));
        }
        let note = match status {
            ApprovalStatus::Allowed if repeat_read => Some("許可 · 今回の実行中は同じファイルの再読み込みも許可".to_owned()),
            ApprovalStatus::Allowed => Some("許可".to_owned()),
            ApprovalStatus::Denied => Some(message.map(|m| format!("却下: {m}")).unwrap_or_else(|| "却下".to_owned())),
            ApprovalStatus::Expired => None,
            ApprovalStatus::Pending => return Err(anyhow!("承認の判断を確認できません")),
        };
        if let Some(note) = note {
            tx.execute(
                "INSERT INTO task_events(task_id,at,kind,text,approval_id,approval_decision)
                 SELECT t.id,?2,'approval',?3,a.id,1 FROM approvals a JOIN tasks t ON t.id=a.task_id WHERE a.id=?1",
                params![id,at,note])?;
        }
        if let Some(text) = feedback {
            tx.execute(
                "INSERT INTO task_events(task_id,at,kind,text,source_approval)
                 SELECT t.id,?2,'pending_instruction',?3,a.id FROM approvals a JOIN tasks t ON t.id=a.task_id
                 WHERE a.id=?1 AND a.status='denied' AND t.executor='background'
                   AND (t.status='running' OR (t.status='needs_you' AND t.approval_wait_id IS NOT NULL))",
                params![id,at,text])?;
        }
        // この依頼を待っていたチケットだけ戻す。停止や新しい質問は優先する。
        let task = tx.query_row("SELECT id FROM tasks WHERE approval_wait_id=?1 AND status='needs_you'",
            [id], |r| r.get::<_,i64>(0)).optional()?;
        let mut resumed = None;
        if let Some(task) = task {
            let next = tx.query_row(
                "SELECT id,summary FROM approvals WHERE task_id=?1 AND status='pending' ORDER BY created_at,rowid LIMIT 1",
                [task], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?))).optional()?;
            let (waiting, needs) = match next {
                Some((id, summary)) => (Some(id), Some(format!("承認待ち: {summary}"))),
                None => {
                    resumed = Some(task);
                    (None, None)
                }
            };
            tx.execute("UPDATE tasks SET approval_wait_id=?2, needs=?3, updated_at=?4,
                status=CASE WHEN ?2 IS NULL THEN 'running' ELSE 'needs_you' END WHERE id=?1",
                params![task, waiting, needs, at])?;
        }
        tx.commit()?;
        Ok(resumed)
    }

    /// decided_at を現在時刻にして更新後の値を返す。存在しなければ None
    pub fn set_approval_status(&self, id: &str, status: ApprovalStatus) -> Result<Option<Approval>> {
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE approvals SET status = ?1, decided_at = ?2 WHERE id = ?3 AND status='pending'",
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
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let count = tx.execute("UPDATE approvals SET status='expired', decided_at=?1 WHERE status='pending'", [now_rfc3339()])?;
        // 起動時は実行役がいない。承認を待っていた仕事だけ通常の中断復旧に合流させる。
        tx.execute("UPDATE tasks SET status='running', needs=NULL, approval_wait_id=NULL
                    WHERE executor='background' AND status='needs_you' AND approval_wait_id IS NOT NULL", [])?;
        tx.commit()?;
        Ok(count)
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

    #[cfg(test)]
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
        anyhow::ensure!(Self::queue_in(&self.conn.lock().unwrap(), task_id, worker, instructions, true)?,
            "本人がこの仕事の再開を予約しています");
        Ok(())
    }

    pub fn queue_work_if_free(&self, task_id: i64, worker: &str, instructions: &str) -> Result<bool> {
        Self::queue_in(&self.conn.lock().unwrap(), task_id, worker, instructions, false)
    }

    fn queue_in(conn: &Connection, task_id: i64, worker: &str, instructions: &str, replace: bool) -> Result<bool> {
        Ok(conn.execute(
            "INSERT INTO task_drive (task_id, worker, next_instructions) SELECT ?1, ?2, ?3 \
             WHERE NOT EXISTS (SELECT 1 FROM resume_once WHERE task_id=?1) \
             ON CONFLICT(task_id) DO UPDATE SET worker = excluded.worker, next_instructions = excluded.next_instructions, watch_resume=NULL
             WHERE ?4 OR task_drive.worker IS NULL",
            params![task_id, worker, instructions, replace],
        )? == 1)
    }

    /// 人や推進役が先に決めた予約を置き換えない。監視の差し替え・観測の更新も照合する。
    pub fn queue_watch_work(&self, id: i64, worker: &str, instructions: &str, watch: &Watch) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        if !read_automaton(&conn)?.watched.get(&watch.url).is_some_and(|s| s.satisfies(watch.until)) {
            return Ok(false);
        }
        Ok(conn.execute("UPDATE task_drive SET worker=?2,next_instructions=?3,watch_resume=?4
            WHERE task_id=?1 AND worker IS NULL AND watch_url=?5 AND watch_until=?6
            AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND status='blocked')",
            params![id,worker,instructions,serde_json::to_string(watch)?,watch.url,watch.until.as_str()])? == 1)
    }

    /// 条件判定はチケットごとに呼ばれるので、全員の指示を読み直さず主キーで確認する。
    pub fn is_queued(&self, task_id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM task_drive WHERE task_id=?1 AND worker IS NOT NULL)
            OR EXISTS(SELECT 1 FROM resume_once WHERE task_id=?1)", [task_id], |row| row.get(0))?)
    }

    /// 順番待ちのチケット（ボードの並び順）。これより前には動かさない時刻も添える
    pub fn queued_work(&self) -> Result<Vec<QueuedWork>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT d.task_id, d.worker, COALESCE(d.next_instructions, ''), d.not_before, t.updated_at, d.watch_resume FROM task_drive d JOIN tasks t ON t.id = d.task_id \
             WHERE d.worker IS NOT NULL ORDER BY t.rank, t.id",
        )?;
        let rows = stmt.query_map([], |r| Ok(QueuedWork {
            watch_resume:r.get::<_,Option<String>>(5)?.and_then(|v|serde_json::from_str(&v).ok()), task_id: r.get(0)?, task_updated_at: r.get(4)?, worker: r.get(1)?, instructions: r.get(2)?, not_before: r.get(3)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 条件の確認中に取り消し・差し替え・延期された予約は消費しない。
    pub fn take_queued_work(&self, work: &QueuedWork) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Self::take_in(&conn, work)
    }

    fn take_in(conn: &Connection, work: &QueuedWork) -> Result<bool> {
        Ok(conn.execute(
            "UPDATE task_drive SET worker=NULL, next_instructions=NULL, not_before=NULL, watch_resume=NULL
             WHERE task_id=?1 AND worker=?2 AND watch_resume IS ?6 AND COALESCE(next_instructions,'')=?3 AND not_before IS ?4
             AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND updated_at=?5)",
            params![work.task_id, work.worker, work.instructions, work.not_before, work.task_updated_at,work.watch_resume.as_ref().map(serde_json::to_string).transpose()?],
        )? == 1)
    }

    /// 予約の確保・監視解除・判断の記録を同じトランザクションで行う。
    pub fn claim_work(&self, work: &QueuedWork) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if work.worker == crate::automaton::PUSH_AFTER_PLAN && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND status='todo' AND plan IS NOT NULL AND executor<>'human')",
            [work.task_id], |row| row.get::<_,bool>(0))? {
            return Ok(false);
        }
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending')",
            [work.task_id], |row| row.get::<_,bool>(0))? {
            return Ok(false);
        }
        let Some(watch) = &work.watch_resume else {
            let claimed = Self::take_in(&tx, work)?;
            tx.commit()?;
            return Ok(claimed);
        };
        let st = read_automaton(&tx)?;
        let Some(sample) = st.watched.get(&watch.url).filter(|s| s.satisfies(watch.until)) else { return Ok(false) };
        if tx.execute("UPDATE task_drive SET worker=NULL,next_instructions=NULL,not_before=NULL,
            watch_resume=NULL,watch_url=NULL,watch_until=NULL
            WHERE task_id=?1 AND worker=?2 AND COALESCE(next_instructions,'')=?3 AND not_before IS ?4
            AND watch_resume=?6 AND watch_url=?7 AND watch_until=?8
            AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND updated_at=?5 AND status='blocked')",
            params![work.task_id,work.worker,work.instructions,work.not_before,work.task_updated_at,
                serde_json::to_string(watch)?,watch.url,watch.until.as_str()])? != 1 {
            return Ok(false);
        }
        Self::watch_decision(&tx,work.task_id,watch,sample,&st,true)?;
        tx.commit()?;
        Ok(true)
    }

    fn watch_decision(tx: &Connection, id: i64, watch: &Watch, sample: &WatchedState, st: &AutomatonState, ready: bool) -> Result<()> {
        let at = st.watch_history.get(&watch.url).map(|s|s.at.clone()).unwrap_or_else(now_rfc3339);
        let state = match sample.state.as_str() {
            "MERGED" => "マージ済み", "OPEN" => "オープン", "CLOSED" => "クローズ済み",
            "FORBIDDEN" => "アクセス拒否", _ => "取得不可",
        };
        let ci = if sample.checks.is_empty() { String::new() } else { format!(" · CI {}",sample.checks) };
        let text = format!("{}待ち → {state}{ci} · {}", watch.until.label(),watch.url);
        tx.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,?3,?4)",
            params![id,at,if ready {"watch_ready"} else {"watch_recheck"},text])?;
        Ok(())
    }

    /// 順番待ちから外す（待たせる時刻も消す）
    pub fn unqueue_work(&self, task_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE task_drive SET worker = NULL, next_instructions = NULL, not_before = NULL, watch_resume=NULL WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    /// これより前には自動で着手しない時刻（RFC3339。None で外す）
    #[cfg(test)]
    pub fn set_not_before(&self, task_id: i64, at: Option<String>) -> Result<()> {
        self.drive_set(task_id, "not_before", at)
    }

    /// 直近7日に作成、または未完了の AI 担当チケットの全履歴を集計する。
    pub fn task_effort(&self) -> Result<Vec<TaskEffort>> {
        let since = (chrono::Local::now() - chrono::Duration::days(7)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        // 承認を履歴に直接 JOIN すると、履歴と承認の件数の積だけ重複する。
        let mut stmt = conn.prepare(&format!(
            "WITH judged AS (
                SELECT task_id, CASE WHEN json_valid(input) THEN CASE
                    WHEN json_type(input,'$.belphApproval') IS NULL THEN NULLIF(json_extract(input,'$.rawInput.filepath'),'')
                    WHEN json_extract(input,'$.belphApproval.action') IN ('path','file','read','edit','delete')
                    THEN json_extract(input,'$.belphApproval.target') END END AS path
                FROM approvals WHERE status IN ('allowed','denied') AND task_id IS NOT NULL
             ), decisions AS (
                SELECT task_id, COUNT(*) AS n, COUNT(path)-COUNT(DISTINCT path) AS repeated FROM judged GROUP BY task_id
             ), issues AS (
                SELECT task_id, MIN(id) AS first_id FROM task_events WHERE kind='operation_issue' GROUP BY task_id
             )
             SELECT t.id,
               COUNT(CASE WHEN e.kind IN ('instruction','uncertain_instruction','steering_instruction')
                 OR (e.kind='note' AND substr(e.text,1,3)='自分:' AND e.resume_action IS NOT 'manual_resume') THEN 1 END),
               COALESCE(d.n,0),
               COUNT(CASE WHEN e.kind='status' AND (e.text LIKE '停止: %' OR e.text LIKE '% → 完了（手動）') THEN 1 END),
               COUNT(CASE WHEN e.kind IN ('pending_instruction','retry_instruction','launching_instruction','missed_instruction') THEN 1 END),
               COUNT(CASE WHEN e.kind='handoff' THEN 1 END),
               COUNT(CASE WHEN e.kind='retry' THEN 1 END),
               COUNT(CASE WHEN e.kind IN ('push','unblock','watch_ready') THEN 1 END),
               CASE WHEN MAX(CASE WHEN e.kind='result' THEN e.id END) >
                              COALESCE(MAX(CASE WHEN e.kind IN ('check_recovered','operation_issue','operation_reconciled') THEN e.id END),0)
                    THEN MAX(CASE WHEN e.kind='result' THEN e.at END) END, COALESCE(d.repeated,0),
               COUNT(CASE WHEN e.kind='repeat_read' THEN 1 END),
               COUNT(CASE WHEN e.kind='revoke_read' THEN 1 END),
               COUNT(e.answered_question) FILTER (WHERE e.resume_action IS NULL)
                 -COUNT(DISTINCT {question}) FILTER (WHERE e.resume_action IS NULL),
               COUNT(CASE WHEN e.kind='answer_continued' THEN 1 END),
               COUNT(CASE WHEN e.kind='check_recovered' THEN 1 END),
               COUNT(CASE WHEN e.kind='operation_issue' THEN 1 END),
               COUNT(CASE WHEN e.kind='operation_reconciled' THEN 1 END),
               i.first_id IS NOT NULL AND (MAX(CASE WHEN e.id>i.first_id AND (
                   e.kind IN ('instruction','uncertain_instruction','steering_instruction','pending_instruction','retry_instruction',
                              'launching_instruction','missed_instruction','revoke_read','handoff')
                   OR (e.kind='note' AND substr(e.text,1,3)='自分:')
                   OR e.resume_action IS NOT NULL
                   OR (e.kind='status' AND (e.text LIKE '停止: %' OR e.text LIKE '% → 完了（手動）'))
                 ) THEN 1 ELSE 0 END)=1 OR EXISTS (
                   SELECT 1 FROM approvals a WHERE a.task_id=t.id AND a.status IN ('allowed','denied')
                   AND COALESCE(julianday(a.decided_at)>=julianday(first.at),1))),
               COUNT(CASE WHEN e.resume_action='manual_resume' THEN 1 END),
               COUNT(CASE WHEN e.resume_action='resume_scheduled' THEN 1 END),
               COUNT(CASE WHEN e.resume_action='resume_cancelled' THEN 1 END)
             FROM tasks t LEFT JOIN decisions d ON d.task_id=t.id
             LEFT JOIN issues i ON i.task_id=t.id LEFT JOIN task_events first ON first.id=i.first_id
             LEFT JOIN task_events e ON e.task_id=t.id AND e.source_approval IS NULL AND e.kind IN
               ('note','status','instruction','steering_instruction','uncertain_instruction','pending_instruction','retry_instruction','launching_instruction','missed_instruction','handoff','retry','push','unblock','watch_ready','result','repeat_read','revoke_read','answer_continued','check_recovered','operation_issue','operation_reconciled')
             WHERE t.executor IN ('background','desktop') AND (t.status NOT IN ('done','dropped') OR t.created_at>=?1)
             GROUP BY t.id",
            question = question_key_sql("e.answered_question"),
        ))?;
        let rows = stmt.query_map([since], |row| Ok(TaskEffort {
            task_id: row.get(0)?, replies: row.get(1)?, decisions: row.get(2)?, manual: row.get(3)?,
            unsent: row.get(4)?, handoffs: row.get(5)?, retries: row.get(6)?, resumes: row.get(7)?, result_at: row.get(8)?, repeated_paths: row.get(9)?,
            repeat_reads: row.get(10)?, revoked_reads: row.get(11)?, repeated_questions: row.get(12)?, answer_continuations: row.get(13)?, check_recoveries: row.get(14)?,
            operation_incidents: row.get(15)?, operation_reconciliations: row.get(16)?, assisted_since_issue: row.get(17)?,
            manual_resumes: row.get(18)?, resume_schedules: row.get(19)?, resume_cancellations: row.get(20)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// since（RFC3339）以降の推進の記録
    pub fn drive_stats(&self, since: &str) -> Result<DriveStats> {
        let conn = self.conn.lock().unwrap();
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, params![since], |r| r.get(0))?) };
        Ok(DriveStats {
            pushed: count("SELECT COUNT(*) FROM task_events WHERE kind = 'push' AND at >= ?1")?,
            handed_off: count("SELECT COUNT(*) FROM task_events WHERE kind = 'handoff' AND at >= ?1")?,
            retried: count("SELECT COUNT(*) FROM task_events WHERE kind = 'retry' AND at >= ?1")?,
            unblocked: count("SELECT COUNT(*) FROM task_events WHERE kind IN ('unblock','watch_ready') AND at >= ?1")?,
            human_replies: count("SELECT COUNT(*) FROM task_events WHERE (kind='instruction' OR (kind='note' AND substr(text, 1, 3)='自分:')) AND at >= ?1")?,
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
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut st = read_automaton(&tx)?;
        f(&mut st);
        // 観測対象外のバッチ・通信失敗では予約を消さない。新しい観測が条件を満たさなければ監視に戻す。
        if !st.watched.is_empty() {
            let mut stmt = tx.prepare("SELECT task_id,watch_resume FROM task_drive WHERE watch_resume IS NOT NULL")?;
            let reservations = stmt.query_map([], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id,json) in reservations {
                let watch: Watch = serde_json::from_str(&json)?;
                if let Some(sample) = st.watched.get(&watch.url).filter(|s| !s.satisfies(watch.until)) {
                    tx.execute("UPDATE task_drive SET worker=NULL,next_instructions=NULL,not_before=NULL,watch_resume=NULL WHERE task_id=?1",[id])?;
                    Self::watch_decision(&tx,id,&watch,sample,&st,false)?;
                }
            }
        }
        tx.execute(
            "INSERT INTO automaton (id, json) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET json = excluded.json",
            params![serde_json::to_string(&st)?],
        )?;
        tx.commit()?;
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
        Self::read_workflow(&self.conn.lock().unwrap())
    }

    fn read_workflow(conn: &Connection) -> Result<Option<crate::workflow::Workflow>> {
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
    fn truncated_shell_name_is_explained_only_in_displayed_operation_rows() {
        let s = store();
        let id = s.create_task(new_task("在庫確認")).unwrap().id;
        let shell = r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe""#;
        let old = format!("{}…", &shell[..40]);
        s.add_event(id, "tool_failed", &old).unwrap();
        s.add_event(id, "note", &old).unwrap();
        s.add_event(id, "tool_end", "Git · 作業ツリーの一覧を確認").unwrap();
        let rows = s.display_events(id, 3).unwrap();
        assert_eq!(rows[0].text, "PowerShell（操作名の記録なし）");
        assert_eq!(rows[1].text, old);
        assert_eq!(rows[2].text, "Git · 作業ツリーの一覧を確認");
        assert_eq!(s.events_with_replies(id, 3, true).unwrap()[0].text, old);
    }

    #[test]
    fn board_tracks_instruction_delivery_without_message_bodies() {
        let s = store();
        let id = s.create_task(new_task("集計")).unwrap().id;
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let card = || s.board_cards().unwrap().pop().unwrap();
        s.queue_instruction(id,"在庫を調べて").unwrap();
        s.queue_instruction(id,"発注も確認").unwrap();
        let waiting = card();
        assert_eq!(waiting.instruction_queue.len(),2);
        assert_eq!(waiting.instruction_queue[0].kind,"pending_instruction");
        assert!(!serde_json::to_string(&waiting).unwrap().contains("在庫を調べて"));
        let (event,_) = s.claim_steer(id,"opencode:shop").unwrap().unwrap();
        assert_eq!(card().instruction_queue[0].id,event);
        assert_eq!(card().instruction_queue[0].kind,"steering_instruction");
        assert!(s.withdraw_instruction(id,event).is_err());
        s.withdraw_instruction(id,waiting.instruction_queue[1].id).unwrap();
        assert_eq!(card().instruction_queue.len(),1);
        s.finish_steer(id,event,Some(true)).unwrap();
        assert!(card().instruction_queue.is_empty());
        assert_eq!(card().awaiting_replies,1);
        s.queue_instruction(id,"棚卸の確認").unwrap();
        s.defer_instructions(id).unwrap();
        assert_eq!(card().instruction_queue[0].kind,"retry_instruction");
    }

    #[test]
    fn edit_waiting_instruction_preserves_order_and_rejects_stale_operations() {
        let s = store();
        let id = s.create_task(new_task("注文")).unwrap().id;
        s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),pstack_active:Some(true),..Default::default()}).unwrap();
        s.queue_step_instruction(id,"pstack の why を参照して、注文を確認",None,Some("why")).unwrap();
        s.queue_instruction(id,"在庫").unwrap();
        let card = || s.board_cards().unwrap().pop().unwrap();
        let event = card().instruction_queue[0].id;
        let first = || s.list_events(id,10).unwrap().into_iter().find(|e|e.id==event).unwrap();
        assert_eq!(first().revision,Some(0));
        let update = |n,body: &str| s.edit_instruction(id,event,n,"pending_instruction",body);
        assert!(update(0," ").is_err());
        assert!(update(0,&"本".repeat(4001)).is_err());
        update(0,"pstack の why を参照して、注文の根拠を確認").unwrap();
        assert_eq!(first().requested_guide.as_deref(),Some("why"));
        assert_eq!(card().instruction_queue[0].revision,1);
        assert!(s.withdraw_instruction(id,event).is_err());
        assert!(update(0,"古い画面").is_err());
        update(1,"  書籍のみ  ").unwrap();
        assert_eq!(first().requested_guide,None);
        assert_eq!(first().text,"書籍のみ");
        s.defer_instructions(id).unwrap();
        assert!(update(2,"送信待ちの古い画面").is_err());
        s.edit_instruction(id,event,2,"retry_instruction","雑誌のみ").unwrap();
        assert_eq!(s.claim_retry_instructions(id).unwrap(),["雑誌のみ","在庫"]);
        assert!(s.edit_instruction(id,event,3,"retry_instruction","全て").is_err());
        assert_eq!(first().revision,None);
        s.launched(id).unwrap();
        assert!(s.edit_instruction(id,event,3,"instruction","全て").is_err());
        assert_eq!(card().awaiting_replies,2);
    }

    #[test]
    fn retry_claim_and_withdrawal_are_exclusive_and_failed_launch_restores_only_unsent_work() {
        let s = store();
        let id = s.create_task(new_task("集計")).unwrap().id;
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let card = || s.board_cards().unwrap().pop().unwrap();
        for text in ["在庫","注文","棚"] { s.queue_instruction(id,text).unwrap(); }
        s.defer_instructions(id).unwrap();
        let q = card().instruction_queue;
        s.withdraw_instruction(id,q[1].id).unwrap();
        assert_eq!(s.claim_retry_instructions(id).unwrap(), ["在庫","棚"]);
        assert!(s.claim_retry_instructions(id).is_err());
        assert_eq!(card().instruction_queue[0].kind,"launching_instruction");
        assert!(s.withdraw_instruction(id,q[0].id).is_err());
        s.release_retry_instructions(Some(id),true).unwrap();
        assert_eq!(s.retry_instructions(id).unwrap(),["在庫","棚"]);
        s.withdraw_instruction(id,q[2].id).unwrap();
        assert_eq!(s.claim_retry_instructions(id).unwrap(),["在庫"]);
        s.queue_instruction(id,"次の集計").unwrap();
        s.defer_instructions(id).unwrap();
        s.launched(id).unwrap();
        assert_eq!(s.retry_instructions(id).unwrap(),["次の集計"]);
        assert_eq!(card().awaiting_replies,1);
        assert_eq!(s.claim_retry_instructions(id).unwrap(),["次の集計"]);
        let next = card().instruction_queue[0].id;
        s.release_retry_instructions(None,false).unwrap();
        assert_eq!(card().uncertain_instructions,[next]);
        assert!(s.claim_retry_instructions(id).unwrap().is_empty());
        assert!(s.withdraw_instruction(id,next).is_err());
    }

    #[test]
    fn unconfirmed_delivery_cannot_be_withdrawn_or_automatically_replayed() {
        let s = store();
        let id = s.create_task(new_task("在庫")).unwrap().id;
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        s.queue_instruction(id, "集計").unwrap();
        let (event, _) = s.claim_steer(id, "opencode:books").unwrap().unwrap();
        assert!(s.withdraw_instruction(id,event).is_err());
        assert!(s.take_instructions(id).is_err());
        assert!(s.claim_steer(id, "opencode:books").unwrap().is_none());
        assert!(s.update_task(id, TaskPatch { worker_report: true, status: Some(TaskStatus::Done), ..Default::default() }).is_err());
        s.finish_steer(id,event,None).unwrap();
        s.finish_steer(id,event,Some(false)).unwrap();
        assert!(s.take_instructions(id).unwrap().is_empty());
        assert!(!s.defer_instructions(id).unwrap());
        assert_eq!(s.list_events(id,1).unwrap().last().unwrap().kind,"uncertain_instruction");
    }

    #[test]
    fn denial_feedback_only_requests_a_check_when_delivery_failed() {
        let s = store();
        let id = s.create_task(new_task("書棚")).unwrap().id;
        let session = "opencode:books";
        let running = || TaskPatch { status: Some(TaskStatus::Running), session_id: Some(session.into()), ..Default::default() };
        s.update_task(id, running()).unwrap();
        let deny = |name: &str| {
            s.insert_approval(&Approval { task_id: Some(id), ..approval(name) }).unwrap();
            s.decide_approval(name, ApprovalStatus::Denied, Some("棚の確認だけ")).unwrap();
            s.list_events(id, 10).unwrap().last().unwrap().id
        };
        let card = || s.board_cards().unwrap().pop().unwrap();
        let pending = deny("pending");
        s.update_task(id, TaskPatch { status: Some(TaskStatus::NeedsYou), ..Default::default() }).unwrap();
        assert_eq!(card().missed_instructions, [pending]);
        let events = s.events_with_replies(id, 1, true).unwrap();
        let reason = events.iter().find(|e| e.id == pending).unwrap();
        assert_eq!(serde_json::json!(reason)["isApprovalFeedback"], true);
        assert!(!reason.awaiting_reply);
        s.acknowledge_delivery_issue(id, pending).unwrap();
        s.update_task(id, running()).unwrap();
        let lost = deny("lost");
        assert_eq!(s.claim_steer(id, session).unwrap().unwrap().0, lost);
        s.finish_steer(id, lost, None).unwrap();
        assert_eq!(card().uncertain_instructions, [lost]);
        assert!(s.confirm_steer_receipt(id, lost, session, true).unwrap());
        assert!(card().uncertain_instructions.is_empty());
        assert!(s.steer_answered(id, lost, session).unwrap());
        let rejected = deny("rejected");
        s.claim_steer(id, session).unwrap().unwrap();
        s.finish_steer(id, rejected, Some(false)).unwrap();
        assert_eq!(card().missed_instructions, [rejected]);
        let unsent = deny("unsent");
        assert!(!s.defer_instructions(id).unwrap());
        assert_eq!(card().missed_instructions, [rejected, unsent]);
        assert!(s.take_instructions(id).unwrap().is_empty());
        assert!(s.claim_retry_instructions(id).unwrap().is_empty());
        assert!(s.pending_reply_ids(id).unwrap().is_empty());
        assert!(!s.retry_reply(id).unwrap());
        assert_eq!(s.task_effort().unwrap()[0].decisions, 4);
    }

    #[test]
    fn interrupted_denial_feedback_is_not_replayed_with_real_instructions() {
        let s = store();
        let id = s.create_task(new_task("棚卸し")).unwrap().id;
        s.update_task(id, TaskPatch { status:Some(TaskStatus::Running), ..Default::default() }).unwrap();
        for name in ["first", "second"] {
            s.insert_approval(&Approval { task_id: Some(id), ..approval(name) }).unwrap();
            s.decide_approval(name, ApprovalStatus::Denied, Some("書名だけ確認")).unwrap();
        }
        s.queue_instruction(id, "在庫数を教えて").unwrap();
        let (in_flight, _) = s.claim_steer(id, "codex:books").unwrap().unwrap();
        s.update_task(id, TaskPatch { status:Some(TaskStatus::Todo), interrupted:true, ..Default::default() }).unwrap();
        let card = s.board_cards().unwrap().pop().unwrap();
        assert_eq!(card.uncertain_instructions, [in_flight]);
        assert_eq!(card.missed_instructions.len(), 1);
        assert_eq!(s.claim_retry_instructions(id).unwrap(), ["在庫数を教えて"]);
        s.launched(id).unwrap();
        assert_eq!(s.awaiting_replies(id).unwrap(), 1);
        assert_eq!(s.task_effort().unwrap()[0].decisions, 2);
    }

    #[test]
    fn startup_separates_legacy_denial_feedback_from_retryable_user_instructions() {
        let s = store();
        let id = s.create_task(new_task("書棚")).unwrap().id;
        s.update_task(id, TaskPatch { status:Some(TaskStatus::Running), ..Default::default() }).unwrap();
        s.queue_instruction(id, "棚の空きを確認").unwrap();
        s.defer_instructions(id).unwrap();
        for kind in ["retry_instruction", "launching_instruction"] {
            s.insert_approval(&Approval { task_id: Some(id), ..approval(kind) }).unwrap();
            s.decide_approval(kind, ApprovalStatus::Denied, Some("棚を動かさない")).unwrap();
            s.conn.lock().unwrap().execute("UPDATE task_events SET kind=?1 WHERE source_approval=?1", [kind]).unwrap();
        }
        s.release_retry_instructions(None, false).unwrap();
        let card = s.board_cards().unwrap().pop().unwrap();
        assert_eq!(card.missed_instructions.len(), 1);
        assert_eq!(card.uncertain_instructions.len(), 1);
        assert_eq!(s.claim_retry_instructions(id).unwrap(), ["棚の空きを確認"]);
        s.acknowledge_delivery_issue(id, card.missed_instructions[0]).unwrap();
        s.acknowledge_delivery_issue(id, card.uncertain_instructions[0]).unwrap();
        s.launched(id).unwrap();
        s.release_retry_instructions(None, false).unwrap();
        let card = s.board_cards().unwrap().pop().unwrap();
        assert!(card.missed_instructions.is_empty() && card.uncertain_instructions.is_empty());
        assert_eq!(card.awaiting_replies, 1);
    }

    #[test]
    fn delivery_issues_survive_restart_and_are_acknowledged_individually() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("delivery.db");
        let s = Store::open(&path).unwrap();
        let id = s.create_task(new_task("集計")).unwrap().id;
        let running = || TaskPatch { status: Some(TaskStatus::Running), ..Default::default() };
        s.update_task(id, running()).unwrap();
        s.queue_instruction(id, "在庫").unwrap();
        let (uncertain, _) = s.claim_steer(id, "opencode:books").unwrap().unwrap();
        s.finish_steer(id, uncertain, None).unwrap();
        s.queue_instruction(id, "注文").unwrap();
        s.queue_instruction(id, "配送").unwrap();
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        s.update_task(id, running()).unwrap();
        s.queue_instruction(id, "確認").unwrap();
        let (sent, _) = s.claim_steer(id, "opencode:books").unwrap().unwrap();
        s.finish_steer(id, sent, Some(true)).unwrap();
        for _ in 0..24 { s.add_event(id, "brief", "進捗").unwrap(); }
        drop(s);
        let s = Store::open(&path).unwrap();
        let card = || s.board_cards().unwrap().pop().unwrap();
        let before = card();
        assert_eq!(before.uncertain_instructions, [uncertain]);
        assert_eq!(before.missed_instructions.len(), 2);
        let missed = before.missed_instructions[0];
        let events = s.events_with_replies(id, 1, true).unwrap();
        assert!(events.iter().any(|e| e.id == uncertain));
        assert!(events.iter().any(|e| e.id == missed));
        s.acknowledge_delivery_issue(id + 1, missed).unwrap();
        s.acknowledge_delivery_issue(id, sent).unwrap();
        assert_eq!(card().awaiting_replies, 1);
        assert_eq!(card().missed_instructions.len(), 2);
        for _ in 0..2 { s.acknowledge_delivery_issue(id, missed).unwrap(); }
        assert_eq!(card().missed_instructions, [before.missed_instructions[1]]);
        assert_eq!(card().uncertain_instructions, [uncertain]);
        s.acknowledge_delivery_issue(id, uncertain).unwrap();
        assert!(card().uncertain_instructions.is_empty());
        assert_eq!(card().task.updated_at, before.task.updated_at);
        assert!(s.list_events(id, 100).unwrap().iter().any(|e| e.id == missed && e.kind == "missed_instruction"));
        assert!(s.take_instructions(id).unwrap().is_empty());
    }

    #[test]
    fn check_failures_survive_database_reopen_and_only_matching_reruns_resolve_them() {
        use crate::observed::Observer;
        use crate::stream::StreamEvent;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checks.db");
        let s = Store::open(&path).unwrap();
        let id = s.create_task(new_task("在庫確認")).unwrap().id;
        let launch = || TaskPatch { status: Some(TaskStatus::Running), reset_worker_steps: true, ..Default::default() };
        s.update_task(id, launch()).unwrap();
        let resume = |store: &Store, provider: &str, root: &str| {
            Observer::resume(id, provider, Path::new(root), store.stored_checks(id).unwrap())
        };
        let event = |args: &str, exit_code| StreamEvent::CommandEnd {
            overlapped_edit: false,
            command: format!("cargo test {args}"), cwd: "shop".into(), exit_code, failed: false,
        };
        let mut worker = resume(&s, "codex", "books");
        for (args, code) in [("orders",0),("inventory",101)] {
            let snapshot = worker.observe(&event(args, Some(code))).unwrap();
            assert!(s.record_checks(id, &snapshot).unwrap());
        }
        drop(s);
        let s = Store::open(&path).unwrap();
        let mut worker = resume(&s, "codex", "books");
        assert!(worker.handoff().contains("cargo test #2"));
        assert!(!worker.handoff().contains("inventory"));
        s.update_task(id, launch()).unwrap();
        let card = s.board_cards().unwrap().pop().unwrap();
        assert_eq!(card.observed_checks.len(),1);
        assert!(card.observed_checks[0].carried);
        assert!(s.check_reminder(id).unwrap().is_none());
        assert!(!serde_json::to_string(&card).unwrap().contains("fingerprint"));
        assert!(s.needs_check_review(id).unwrap());
        for (provider,root) in [("opencode","books"), ("codex","other")] {
            let mut other = resume(&s, provider, root);
            let checks = other.observe(&event("inventory",Some(0))).unwrap();
            assert!(checks[0].check.failed);
            assert_ne!(checks[0].check.label,checks[1].check.label);
        }
        assert!(worker.observe(&event("inventory",None)).is_none());
        let snapshot = worker.observe(&event("orders", Some(0))).unwrap();
        s.record_checks(id,&snapshot).unwrap();
        assert!(s.needs_check_review(id).unwrap());
        let snapshot = worker.observe(&event("inventory", Some(0))).unwrap();
        s.record_checks(id,&snapshot).unwrap();
        assert!(!s.needs_check_review(id).unwrap());
        let fixed = s.board_cards().unwrap().pop().unwrap().observed_checks.pop().unwrap();
        assert!(fixed.recovered && !fixed.carried);
        s.add_event(id,"result","初回の結果").unwrap();
        let count = || s.task_effort().unwrap()[0].check_recoveries;
        assert_eq!(count(),1);
        for code in [0,0,1,1] {
            let snapshot = worker.observe(&event("inventory", Some(code))).unwrap();
            s.record_checks(id,&snapshot).unwrap();
        }
        assert_eq!(count(),1);
        assert!(worker.observe(&event("inventory",None)).is_none());
        let snapshot = worker.observe(&event("inventory",Some(0))).unwrap();
        s.record_checks(id,&snapshot).unwrap();
        assert_eq!(count(),2);
        assert!(s.task_effort().unwrap()[0].result_at.is_none());
        let result = s.add_event(id,"result","再検証後の結果").unwrap();
        assert_eq!(s.task_effort().unwrap()[0].result_at.as_ref(),Some(&result.at));
        for _ in 0..40 { s.add_event(id,"progress","確認").unwrap(); }
        let events = s.events_with_replies(id,1,true).unwrap();
        let recovered: Vec<_> = events.iter().filter(|e|e.kind=="check_recovered").collect();
        assert_eq!(recovered.len(),2);
        assert!(recovered.iter().all(|e| e.text.contains("正常終了") && !e.text.contains("inventory")));
        s.update_task(id, launch()).unwrap();
        assert!(s.stored_checks(id).unwrap().is_empty());
        assert_eq!(count(),2);
        assert!(resume(&s, "codex", "books").handoff().is_empty());
        assert!(s.check_reminder(id).unwrap().is_none());
    }

    #[test]
    fn late_instruction_and_stale_reply_target_cannot_be_silently_answered() {
        let s = store();
        let id = s.create_task(new_task("照合")).unwrap().id;
        s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),..Default::default()}).unwrap();
        let send = |q| { s.queue_instruction(id,q).unwrap(); s.take_instructions(id).unwrap(); };
        send("何冊？");
        let old = s.pending_reply_ids(id).unwrap();
        send("入荷日は？");
        let save = |status| s.update_task(id,TaskPatch {status:Some(status),worker_report:true,
            reply_to_ids:Some(old.clone()),brief:Some(ReportBrief {reply:Some("3冊".into()),..Default::default()}),
            ..Default::default()});
        assert!(save(TaskStatus::Done).is_err());
        assert_eq!(s.awaiting_replies(id).unwrap(),2);
        assert!(s.board_cards().unwrap()[0].unread_replies.is_none());
        save(TaskStatus::Running).unwrap();
        assert!(save(TaskStatus::Running).is_err());
        assert_eq!(s.awaiting_replies(id).unwrap(),1);
        assert_eq!(s.board_cards().unwrap()[0].unread_replies.as_ref().unwrap().count,1);
    }

    #[test]
    fn step_messages_follow_delivery_and_progress_but_not_replacement_or_relaunch() {
        let s = store();
        let id = s.create_task(new_task("照合")).unwrap().id;
        let launch = || s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),reset_worker_steps:true,..Default::default()}).unwrap();
        launch();
        let plan = |text:&str,status| s.set_worker_steps(id,&[WorkerStep {text:text.into(),status}]).unwrap();
        plan("在庫",StepStatus::InProgress);
        let target = r#"{"index":0,"text":"在庫","status":"inProgress"}"#;
        let send = || s.queue_step_instruction(id,"「在庫」について\n残りは？",Some(target),None).unwrap();
        let messages = || s.board_cards().unwrap().remove(0).step_messages;
        send();
        s.queue_instruction(id,"「在庫」について\n通常の連絡").unwrap();
        let event = messages()[0].id;
        assert_eq!(messages().len(),1);
        assert_eq!(messages()[0].kind,"pending_instruction");
        s.edit_instruction(id,event,0,"pending_instruction","「在庫」について\n書籍のみ").unwrap();
        assert_eq!(messages()[0].index,0);
        s.edit_instruction(id,event,1,"pending_instruction","「価格」について\n書籍のみ").unwrap();
        assert!(messages().is_empty());
        send();
        s.withdraw_instruction(id,messages()[0].id).unwrap();
        assert!(messages().is_empty());
        send();
        s.take_instructions(id).unwrap();
        plan("在庫",StepStatus::Completed);
        assert_eq!(messages()[0].kind,"instruction");
        assert!(messages()[0].reply_event_id.is_none());
        let brief = ReportBrief {reply:Some("残り3冊".into()),..Default::default()};
        s.update_task(id,TaskPatch {worker_report:true,reply_to_ids:Some(s.pending_reply_ids(id).unwrap()),brief:Some(brief),..Default::default()}).unwrap();
        let reply = messages()[0].reply_event_id.unwrap();
        s.read_replies(id,reply).unwrap();
        assert!(messages().is_empty());
        plan("在庫",StepStatus::InProgress);
        send();
        plan("価格",StepStatus::InProgress);
        plan("在庫",StepStatus::InProgress);
        assert!(messages().is_empty());
        send();
        launch();
        plan("在庫",StepStatus::InProgress);
        assert!(messages().is_empty());
        assert_eq!(s.take_instructions(id).unwrap().len(),2);
    }

    #[test]
    fn worker_plan_replaces_previous_steps_only_during_execution_and_resets_on_launch() {
        let store = Store::open_in_memory().unwrap();
        let task = store.create_task(new_task("在庫確認")).unwrap();
        let step = WorkerStep { text: "集計".into(), status: StepStatus::InProgress };
        let steps = vec![step.clone(), step.clone()];
        assert!(!store.set_worker_steps(task.id, &steps).unwrap());
        let launch = || TaskPatch { reset_worker_steps: true, status: Some(TaskStatus::Running), ..Default::default() };
        store.update_task(task.id, launch()).unwrap();
        assert!(store.set_worker_steps(task.id, &steps).unwrap());
        assert!(!store.set_worker_steps(task.id, &steps).unwrap());
        assert!(store.set_worker_steps(task.id, &steps[..1]).unwrap());
        let card = store.board_cards().unwrap().pop().unwrap();
        let target = r#"{"index":0,"text":"集計","status":"inProgress"}"#;
        store.queue_step_instruction(task.id, "在庫", Some(target), None).unwrap();
        let stale = target.replace("inProgress", "completed");
        assert!(store.queue_step_instruction(task.id, "注文", Some(&stale), None).is_err());
        assert_eq!(store.take_instructions(task.id).unwrap(), ["在庫"]);
        assert_eq!(card.worker_steps, [step]);
        assert_eq!(serde_json::to_value(card).unwrap()["workerSteps"][0]["status"], "inProgress");
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        assert!(!store.set_worker_steps(task.id, &steps).unwrap());
        store.update_task(task.id, launch()).unwrap();
        assert!(store.board_cards().unwrap()[0].worker_steps.is_empty());
    }

    #[test]
    fn status_changes_capture_transitions_only_and_keep_recent_reasons_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.db");
        old_db(&path, MIGRATIONS.iter().position(|sql| sql.contains("CREATE TABLE status_changes")).unwrap(), |conn| old_task(conn,"在庫","chat",None));
        let s = Store::open(&path).unwrap();
        let task = s.board_cards().unwrap().pop().unwrap();
        assert!(task.status_changes.is_empty());
        let id = task.task.id;
        for i in 0..5 {
            s.update_task(id,TaskPatch {status:Some(TaskStatus::Running), status_line:Some("確認中".into()),..Default::default()}).unwrap();
            s.update_task(id,TaskPatch {status:Some(TaskStatus::Blocked), blocker:Some(format!("入荷待ち{i}")),..Default::default()}).unwrap();
        }
        s.update_task(id,TaskPatch {status:Some(TaskStatus::Blocked),blocker:Some("条件を再確認".into()),..Default::default()}).unwrap();
        for _ in 0..110 { s.add_event(id,"tool","検索").unwrap(); }
        drop(s);
        let s = Store::open(&path).unwrap();
        let card = s.board_cards().unwrap().pop().unwrap();
        let digest = card.status_digest.unwrap();
        assert_eq!(digest.count,10);
        assert_eq!(digest.previous,TaskStatus::Todo);
        let changes = card.status_changes;
        assert_eq!(changes.len(),6);
        assert_eq!(changes[0].previous,TaskStatus::Running);
        assert_eq!(changes[0].current,TaskStatus::Blocked);
        assert_eq!(changes[0].reason.as_deref(),Some("入荷待ち4"));
        assert!(chrono::DateTime::parse_from_rfc3339(&changes[0].at).is_ok());
        assert_eq!(changes[1].reason,None);
        assert_eq!(changes[4].reason.as_deref(),Some("入荷待ち2"));
        s.acknowledge_changes(&[digest.through], &[]).unwrap();
        assert!(s.board_cards().unwrap()[0].status_digest.is_none());
    }

    #[test]
    fn digest_acknowledgement_only_clears_displayed_versions_and_never_replies() {
        let s = Store::open_in_memory().unwrap();
        let a = s.create_task(new_task("在庫")).unwrap().id;
        let b = s.create_task(new_task("注文")).unwrap().id;
        let card = |id| s.board_cards().unwrap().into_iter().find(|c| c.task.id==id).unwrap();
        assert!(card(a).status_digest.is_none());
        for id in [a,b] {
            s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),..Default::default()}).unwrap();
        }
        let seen = [a,b].map(|id|card(id).status_digest.unwrap().through);
        s.update_task(a,TaskPatch {status:Some(TaskStatus::Done),..Default::default()}).unwrap();
        s.update_task(b,TaskPatch {worker_report:true,brief:Some(ReportBrief {
            reply:Some("注文2件".into()),..Default::default()
        }),..Default::default()}).unwrap();
        let before = card(b);
        s.acknowledge_changes(&seen, &[]).unwrap();
        assert_eq!(card(a).status_digest.unwrap().count,2);
        assert!(card(b).status_digest.is_none());
        assert_eq!(card(b).task.updated_at,before.task.updated_at);
        assert_eq!(card(b).status_changes.len(),1);
        assert_eq!(card(b).unread_replies.unwrap().count,1);
        s.update_task(b,TaskPatch {status:Some(TaskStatus::Blocked),..Default::default()}).unwrap();
        let next = card(b).status_digest.unwrap();
        assert_eq!(next.previous,TaskStatus::Running);
        assert_eq!(next.count,1);
    }

    #[test]
    fn early_follow_up_requires_an_answer_from_the_current_session() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("在庫")).unwrap().id;
        let session = "opencode:books";
        s.update_task(id, TaskPatch {
            status: Some(TaskStatus::Running), session_id: Some(session.into()), ..Default::default()
        }).unwrap();
        s.queue_instruction(id, "入荷数は？").unwrap();
        let (event, _) = s.claim_steer(id, session).unwrap().unwrap();
        assert!(!s.steer_answered(id, event, session).unwrap());
        assert!(s.confirm_steer_receipt(id, event, session, false).unwrap());
        assert!(!s.steer_answered(id, event, session).unwrap());
        s.update_task(id, TaskPatch {
            status: Some(TaskStatus::Running), worker_report: true,
            brief: Some(ReportBrief { reply: Some("3冊".into()), ..Default::default() }),
            ..Default::default()
        }).unwrap();
        assert!(s.steer_answered(id, event, session).unwrap());
        assert!(!s.steer_answered(id, event+1, session).unwrap());
        assert!(!s.steer_answered(id+1, event, session).unwrap());
        assert!(!s.steer_answered(id, event, "opencode:other").unwrap());
        s.update_task(id, TaskPatch { session_id: Some("opencode:other".into()), ..Default::default() }).unwrap();
        assert!(!s.steer_answered(id, event, session).unwrap());
    }

    #[test]
    fn recent_answers_keep_the_latest_context_for_five_distinct_questions() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("在庫")).unwrap().id;
        let other = s.create_task(new_task("注文")).unwrap().id;
        for n in 0..5 {
            s.record_answer(id,&format!("棚{n}"),"書籍").unwrap();
        }
        for _ in 0..20 { s.record_answer(id,"倉庫は？","東側").unwrap(); }
        let brief = ReportBrief {
            evidence: Some("棚卸し中".into()), next_step: Some("再集計".into()),
            reply: Some("別の返答".into()),
            choices: vec![DecisionChoice { label:"西側".into(), consequence:"明日集計".into(), recommended:false }],
            ..Default::default()
        };
        s.record_answer_with_context(id,"倉庫は？","1番",Some(&brief)).unwrap();
        s.record_answer(other,"倉庫は？","北側").unwrap();
        let answers = s.recent_answers(id).unwrap();
        assert_eq!(answers.len(),5);
        assert_eq!(answers[4]["question"],"棚1");
        assert_eq!(answers[0]["answer"],"1番");
        assert_eq!(answers[0]["previousReport"]["choices"][0]["label"],"西側");
        assert_eq!(answers[0]["previousReport"]["nextStep"],"再集計");
        assert!(answers[0]["previousReport"].get("reply").is_none());
        assert!(answers[1]["previousReport"].is_null());
        let events = s.events_with_replies(id,1,true).unwrap();
        let newest = events.iter().find(|e| e.text=="自分: 1番").unwrap();
        assert!(newest.later_answer_id.is_none());
        assert_eq!(events.iter().filter(|e| e.later_answer_id==Some(newest.id)).count(),15);
        assert_eq!(events.iter().filter(|e| e.answered_question.is_some() && e.later_answer_id.is_none()).count(),5);
        s.record_answer(id,"倉庫は？","未定").unwrap();
        assert!(s.recent_answers(id).unwrap()[0]["previousReport"].is_null());
    }

    #[test]
    fn running_task_carries_only_its_own_latest_answer_time() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("本の集計")).unwrap().id;
        let other = s.create_task(new_task("発送")).unwrap().id;
        let time = || s.board_cards().unwrap().into_iter().find(|c| c.task.id == id).unwrap().last_answered_at;
        s.record_answer(other, "倉庫は？", "東").unwrap();
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        assert_eq!(time(), None);
        s.record_answer(id, "返品も？", "含む").unwrap();
        let at = s.list_events(id, 10).unwrap().into_iter().find(|e| e.answered_question.is_some()).unwrap().at;
        assert_eq!(time(), Some(at));
        s.record_answer(id, "エラーで止まりました: HTTP 429 Too Many Requests", "続きから再開").unwrap();
        assert_eq!(time(), None);
    }

    #[test]
    fn repeated_question_uses_the_latest_direct_answer_across_trailing_marks_and_spaces() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("書籍の受取")).unwrap().id;
        let other = s.create_task(new_task("別の注文")).unwrap().id;
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        s.record_answer(id, "受取場所は？", "店頭").unwrap();
        let original = "　受取場所は ?！\n";
        let context = ReportBrief { evidence: Some("店頭は改装中".into()), ..Default::default() };
        s.record_answer_with_context(id, original, "北口", Some(&context)).unwrap();
        let latest = s.latest_decision(id).unwrap().unwrap().answer_id;
        s.record_answer(other, "受取場所は？", "南口").unwrap();
        s.record_answer(id, "受取場所は駅前ですか？", "いいえ").unwrap();
        let task = s.get_task(id).unwrap().unwrap();
        for q in ["受取場所は？", "受取場所は?", "\t受取場所は　", "受取場所は！？", "受取場所は!"] {
            let matched = s.answer_before_handoff(&task, q).unwrap().unwrap();
            assert_eq!(matched["answerId"], latest, "{q}");
            assert_eq!(matched["answer"], "北口");
            assert_eq!(matched["question"], original);
            assert_eq!(matched["previousReport"]["evidence"], "店頭は改装中");
        }
        s.begin_answer_review(&task, latest).unwrap();
        assert_eq!(s.pending_answer_review(&task).unwrap().unwrap().0, latest);
        let recent = s.recent_answers(id).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[1]["question"], original);
        assert_eq!(recent[1]["answer"], "北口");
        let events = s.events_with_replies(id, 10, true).unwrap();
        let old = events.iter().find(|e| e.answered_question.as_deref() == Some("受取場所は？")).unwrap();
        assert_eq!(old.later_answer_id, Some(latest));
        let asked = s.update_task(id, TaskPatch {
            status: Some(TaskStatus::NeedsYou), needs: Some("受取場所は？".into()), ..Default::default()
        }).unwrap();
        assert_eq!(s.matching_answer(id, &asked.updated_at).unwrap().unwrap()["answerId"], latest);
        let card = s.board_cards().unwrap().into_iter().find(|c| c.task.id == id).unwrap();
        assert_eq!(card.previous_answer.as_deref(), Some("北口"));
        let rows = s.task_effort().unwrap();
        assert_eq!(rows.iter().find(|r|r.task_id==id).unwrap().repeated_questions,1);
        assert_eq!(rows.iter().find(|r|r.task_id==other).unwrap().repeated_questions,0);
    }

    #[test]
    fn repeated_question_keeps_numbers_conditions_and_internal_punctuation_distinct() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("書籍を発注")).unwrap().id;
        s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        s.record_answer(id, "1冊 500円なら発注？", "はい").unwrap();
        s.record_answer(id, "買う？売る？", "買う").unwrap();
        s.record_answer(id, "？", "確認します").unwrap();
        let task = s.get_task(id).unwrap().unwrap();
        for q in ["2冊 500円なら発注?", "1冊 5000円なら発注！", "1冊 500円以上なら発注？",
            "1冊500円なら発注？", "買う売る？", "買う!売る？", "！", ""] {
            assert!(s.answer_before_handoff(&task, q).unwrap().is_none(), "{q}");
            s.record_answer(id, q, "別の回答").unwrap();
        }
        assert_eq!(s.task_effort().unwrap()[0].repeated_questions, 0);
    }

    #[test]
    fn previous_answer_matches_the_current_question_only_and_never_crosses_tasks() {
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("集計")).unwrap().id;
        let other = s.create_task(new_task("注文")).unwrap().id;
        let ask = |q: &str| {
            s.update_task(id, TaskPatch {status: Some(TaskStatus::NeedsYou), needs: Some(q.into()), ..Default::default()}).unwrap();
            s.board_cards().unwrap().into_iter().find(|c| c.task.id==id).unwrap().previous_answer
        };
        s.record_answer(id,"倉庫は？","東側").unwrap();
        let prior = ReportBrief {
            reported_at: now_rfc3339(), evidence: Some("東側は棚卸中".into()), next_step: Some("在庫を確認".into()),
            choices: vec![], verification: vec![], reply: Some("別の返信".into()), handoff: false,
        };
        s.record_answer_with_context(id,"倉庫は？","西側",Some(&prior)).unwrap();
        s.record_answer(other,"倉庫は？","北側").unwrap();
        assert_eq!(ask("倉庫は？").as_deref(),Some("西側"));
        let version = s.get_task(id).unwrap().unwrap().updated_at;
        let matched = s.matching_answer(id, &version).unwrap().unwrap();
        assert_eq!(matched["answer"], "西側");
        let context = s.board_cards().unwrap().into_iter().find(|c| c.task.id==id).unwrap().previous_context.unwrap();
        assert_eq!(context["report"], matched["previousReport"]);
        assert_eq!(context["at"], matched["at"]);
        assert_eq!(context["report"]["evidence"], "東側は棚卸中");
        assert!(context["report"].get("reply").is_none());
        assert_eq!(s.matching_answer(id, "別の版").unwrap(), None);
        assert_eq!(ask("倉庫と棚は？"),None);
        assert_eq!(s.matching_answer(id, &s.get_task(id).unwrap().unwrap().updated_at).unwrap(), None);
        s.record_answer(id, "倉庫と棚は？", "西側の一段目").unwrap();
        s.record_answer(id, "倉庫は？", "西側").unwrap();
        let rows = s.task_effort().unwrap();
        let row = rows.iter().find(|r| r.task_id == id).unwrap();
        assert_eq!((row.replies, row.repeated_questions), (4, 2));
        assert_eq!(rows.iter().find(|r| r.task_id == other).unwrap().repeated_questions, 0);
    }

    #[test]
    fn guide_receipts_are_bound_per_question_at_reply_and_survive_new_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.db");
        let s = Store::open(&path).unwrap();
        let task = s.create_task(new_task("集計")).unwrap().id;
        let other = s.create_task(new_task("注文")).unwrap().id;
        let launch = |id, active| s.update_task(id, TaskPatch {status:Some(TaskStatus::Running),
            pstack_active:Some(active),pstack_via_mcp:true,..Default::default()}).unwrap();
        let ask = |guide| s.queue_step_instruction(task,"説明してください",None,Some(guide)).unwrap();
        let reply = || {
            s.take_instructions(task).unwrap();
            let brief = ReportBrief { reply:Some("確認しました".into()), ..Default::default() };
            s.update_task(task,TaskPatch {worker_report:true,reply_to_ids:Some(s.pending_reply_ids(task).unwrap()),brief:Some(brief),..Default::default()}).unwrap();
        };
        launch(other,true);
        s.record_guide(other,"blast-radius",false).unwrap();
        launch(task,true);
        s.record_guide(task,"why",false).unwrap();
        ask("why");
        ask("ketchup");
        ask("blast-radius");
        s.record_guide(task,"ketchup",false).unwrap();
        reply();
        s.record_guide(task,"blast-radius",false).unwrap();
        launch(task,true);
        ask("why");
        reply();
        s.record_guide(task,"why",false).unwrap();
        ask("why");
        launch(task,false);
        reply();
        for _ in 0..28 { s.add_event(task,"progress","確認").unwrap(); }
        drop(s);
        let reopened = Store::open(&path).unwrap();
        let events = reopened.events_with_replies(task,1,true).unwrap();
        let questions:Vec<_> = events.iter().filter(|e| e.requested_guide.is_some()).collect();
        assert_eq!(questions.len(),5);
        assert!(questions[0].guide_event_id.unwrap()<questions[0].id);
        assert!(questions[1].guide_event_id.unwrap()>questions[1].id);
        assert!(questions[..2].iter().all(|q| q.guide_at.is_some()));
        assert_eq!(questions[0].reply_event_id,questions[1].reply_event_id);
        assert!(questions[2..].iter().all(|q| q.guide_event_id.is_none() && q.guide_at.is_none()));
    }

    #[test]
    fn unread_replies_survive_restart_link_questions_and_only_clear_through_displayed_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.db");
        let s = Store::open(&path).unwrap();
        let task = s.create_task(new_task("在庫確認")).unwrap().id;
        let other = s.create_task(new_task("注文")).unwrap().id;
        let reply = |id, text: &str| {
            s.update_task(id, TaskPatch {status:Some(TaskStatus::Running), ..Default::default()}).unwrap();
            s.queue_instruction(id,"何冊？").unwrap();
            s.take_instructions(id).unwrap();
            let brief = ReportBrief {
                handoff:false, verification:Vec::new(), reported_at:now_rfc3339(),
                evidence:None, reply:Some(text.into()), next_step:None, choices:vec![],
            };
            s.update_task(id,TaskPatch {worker_report:true,brief:Some(brief),..Default::default()}).unwrap();
            s.list_events(id,1).unwrap().last().unwrap().id
        };
        let first = reply(task,"3冊です");
        let second = reply(task,"追加で2冊です");
        let foreign = reply(other,"4冊です");
        for _ in 0..25 { s.add_event(task,"progress","確認").unwrap(); }
        let updated = s.get_task(task).unwrap().unwrap().updated_at;
        drop(s);
        let s = Store::open(&path).unwrap();
        let unread = |id| s.board_cards().unwrap().into_iter().find(|t| t.task.id==id).unwrap().unread_replies;
        s.read_replies(task,foreign).unwrap();
        let summary = unread(task).unwrap();
        assert_eq!((summary.first_id,summary.last_id,summary.count),(first,second,2));
        assert_eq!(summary.preview,"追加で2冊です");
        let events = s.events_with_replies(task,1,true).unwrap();
        assert!(events.iter().any(|e|e.id==first));
        assert!(events.iter().any(|e|e.reply_event_id==Some(first)));
        s.read_replies(task,first).unwrap();
        s.read_replies(task,first).unwrap();
        assert_eq!(unread(task).unwrap().first_id,second);
        s.read_replies(task,second).unwrap();
        assert!(unread(task).is_none());
        assert_eq!(unread(other).unwrap().count,1);
        assert_eq!(s.get_task(task).unwrap().unwrap().updated_at,updated);
    }

    #[test]
    fn repeated_checks_summarize_transitions_without_consuming_newer_or_status_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("digest.db");
        let s = Store::open(&path).unwrap();
        let id = s.create_task(NewTask {title:"在庫".into(),..Default::default()}).unwrap().id;
        s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),..Default::default()}).unwrap();
        let mut worker = crate::observed::Observer::default();
        let mut record = |s: &Store, arg: &str, code| {
            let slots = worker.observe(&crate::stream::StreamEvent::CommandEnd {
                command:format!("pytest {arg}"), cwd:"shop".into(), failed:code!=0, exit_code:Some(code),
                overlapped_edit:false,
            }).unwrap();
            s.record_checks(id,&slots).unwrap();
            s.record_checks(id,&slots).unwrap();
        };
        let card = |s: &Store| s.board_cards().unwrap().remove(0);
        record(&s,"orders",1);
        record(&s,"orders",0);
        record(&s,"inventory",1);
        assert!(card(&s).check_digest.is_none());
        record(&s,"inventory",1);
        let first = card(&s).check_digest.unwrap();
        assert_eq!((first.failures, first.recoveries),(1,0));
        assert!(!first.recovered);
        assert_eq!(first.label,"pytest #2");
        drop(s);
        let s = Store::open(&path).unwrap();
        record(&s,"inventory",1);
        assert_eq!(card(&s).check_digest.unwrap().through,first.through);
        record(&s,"inventory",0);
        s.acknowledge_changes(&[], &[first.through]).unwrap();
        let next = card(&s).check_digest.unwrap();
        assert!(next.recovered && next.through > first.through);
        assert_eq!((next.failures,next.recoveries),(1,1));
        s.acknowledge_changes(&[], &[next.through]).unwrap();
        assert!(card(&s).check_digest.is_none());
        assert!(card(&s).status_digest.is_some());
        record(&s,"inventory",0);
        assert!(card(&s).check_digest.is_none());
        record(&s,"inventory",1);
        record(&s,"inventory",1);
        let status = card(&s).status_digest.unwrap().through;
        s.acknowledge_changes(&[status], &[]).unwrap();
        assert_eq!(card(&s).check_digest.unwrap().failures,1);
        assert!(card(&s).status_digest.is_none());
    }

    #[test]
    fn failure_conditions_migration_preserves_legacy_reports_and_retired_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("failures.db");
        let before = MIGRATIONS.iter().position(|sql| sql.contains("RENAME TO previous_failures")).unwrap();
        old_db(&path,before,|conn| {
            old_task(conn,"在庫","chat",None);
            conn.execute_batch("INSERT INTO reported_failures SELECT 7,id,'在庫','不足','a' FROM tasks;
                INSERT INTO reported_failures SELECT 15,id,'注文','不足','b' FROM tasks;
                DELETE FROM reported_failures WHERE id=15;").unwrap();
        });
        let s = Store::open(&path).unwrap();
        let board = s.board_cards().unwrap().remove(0);
        assert_eq!(board.open_failures[0].id,7);
        assert!(board.open_failures[0].check_id.is_none());
        let id = board.task.id;
        s.reject_verification(id,"再確認",&[Verification {method:"注文".into(),outcome:VerificationOutcome::Failed,
            observation:"不足".into(),check_id:None,guide:None}]).unwrap();
        assert!(s.open_failures(id).unwrap()[0].id > 15);
    }

    #[test]
    fn opening_an_existing_board_preserves_tasks_and_keeps_latest_reports() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        old_db(&path, MIGRATIONS.len() - 1, |conn| old_task(conn, "注文", "chat", None));
        let s = Store::open(&path).unwrap();
        let t = s.board_cards().unwrap().pop().unwrap().task;
        assert_eq!(t.title, "注文");
        assert!(t.brief.is_none());
        let brief = ReportBrief {
            handoff: false,
            verification: Vec::new(),
            reported_at: now_rfc3339(), evidence: Some("出荷票を確認".into()),
            reply: None, next_step: None, choices: vec![],
        };
        s.update_task(t.id, TaskPatch { brief: Some(brief.clone()), ..Default::default() }).unwrap();
        drop(s);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.get_task(t.id).unwrap().unwrap().brief, Some(brief));
    }

    #[test]
    fn board_discloses_wait_conditions_without_worker_instructions() {
        let s = store();
        let t = s.create_task(new_task("注文")).unwrap();
        let card = || s.board_cards().unwrap().pop().unwrap();
        let watch = Watch { url: "https://github.com/acme/book/pull/1".into(), until: WatchUntil::ChecksPassed };
        s.set_watch(t.id, Some(&watch)).unwrap();
        assert!(card().watch.is_none());
        s.update_task(t.id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        assert_eq!(card().watch, Some(watch));
        s.queue_work(t.id, "worker", "internal-context").unwrap();
        let at = now_rfc3339();
        s.set_not_before(t.id, Some(at.clone())).unwrap();
        let json = serde_json::to_value(card()).unwrap();
        assert_eq!(json["id"], t.id);
        assert_eq!(json["retryAt"], at);
        assert_eq!(json["queued"], true);
        assert!(json["watch"].is_null() && !json.to_string().contains("internal-context"));
        s.update_task(t.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        assert!(!card().queued && card().retry_at.is_none());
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
    fn effort_separates_interventions_after_an_operation_issue_from_earlier_work() {
        use crate::stream::ToolOutcome;
        let s = Store::open_in_memory().unwrap();
        let id = s.create_task(new_task("棚卸し")).unwrap().id;
        let launch = || s.update_task(id,TaskPatch {status:Some(TaskStatus::Running),reset_worker_steps:true,..Default::default()}).unwrap();
        let effort = || s.task_effort().unwrap().remove(0);
        launch();
        s.add_event(id,"instruction","在庫を確認").unwrap();
        let mut prior = approval("before");
        prior.status = ApprovalStatus::Allowed;
        prior.decided_at = Some("2020-01-01T00:00:00Z".into());
        s.insert_approval(&prior).unwrap();
        s.add_event(id,"result","以前の結果").unwrap();
        let starts = [s.begin_tool(id,"集計",true).unwrap(),s.begin_tool(id,"照合",true).unwrap()];
        s.present_operations(id).unwrap();
        s.finish_tool(id,starts[0],ToolOutcome::Failed).unwrap();
        s.finish_tool(id,starts[1],ToolOutcome::Cancelled).unwrap();
        s.finish_tool(id,starts[1],ToolOutcome::Cancelled).unwrap();
        assert_eq!(effort().operation_incidents,2);
        assert!(effort().result_at.is_none());
        assert!(!effort().assisted_since_issue);
        let ids = s.open_operations(id).unwrap().into_iter().map(|v|v["id"].as_i64().unwrap()).collect();
        s.update_task(id,TaskPatch {status:Some(TaskStatus::Done),worker_report:true,reviewed_operation_ids:ids,
            brief:Some(ReportBrief {evidence:Some("差分なし".into()),..Default::default()}),..Default::default()}).unwrap();
        assert_eq!(effort().operation_reconciliations,2);
        assert!(effort().result_at.is_none());
        let result = s.add_event(id,"result","新しい結果").unwrap();
        assert_eq!(effort().result_at,Some(result.at));
        launch();
        for _ in 0..80 { s.add_event(id,"tool","表示").unwrap(); }
        assert_eq!(s.events_with_replies(id,1,true).unwrap().iter().filter(|e|e.kind=="operation_reconciled").count(),2);
        assert_eq!(effort().operation_reconciliations,2);
        assert!(!effort().assisted_since_issue);
        s.insert_approval(&approval("after")).unwrap();
        s.decide_approval("after",ApprovalStatus::Denied,None).unwrap();
        assert!(effort().assisted_since_issue);
        assert_eq!(effort().decisions,2);
        let other = s.create_task(new_task("書棚")).unwrap().id;
        s.add_event(other,"operation_issue","取消").unwrap();
        s.add_event(other,"withdrawn_instruction","確認").unwrap();
        let row = || s.task_effort().unwrap().into_iter().find(|r|r.task_id==other).unwrap();
        assert!(!row().assisted_since_issue);
        s.add_event(other,"handoff","確認").unwrap();
        assert!(row().assisted_since_issue);
    }

    #[test]
    fn effort_counts_ticket_actions_once_even_when_history_is_long() {
        let s = store();
        let task = s.create_task(new_task("在庫を調べる")).unwrap();
        let other = s.create_task(new_task("注文")).unwrap();
        let human = s.create_task(NewTask { executor: Some(Executor::Human), ..new_task("店頭") }).unwrap();
        for (id, status) in [("a", ApprovalStatus::Allowed), ("b", ApprovalStatus::Denied), ("c", ApprovalStatus::Expired), ("d", ApprovalStatus::Pending)] {
            s.insert_approval(&Approval { task_id: Some(task.id), ..approval(id) }).unwrap();
            if status != ApprovalStatus::Pending { s.set_approval_status(id, status).unwrap(); }
        }
        for (kind, text) in [
            ("note", "自分: 在庫"), ("instruction", "注文"), ("withdrawn_instruction", "本"), ("note", "作業記録"),
            ("approval", "許可"), ("handoff", "確認"), ("retry", "再試行"), ("retry", "再試行"),
            ("push", "進行"), ("unblock", "再開"), ("status", "停止: 中断"), ("status", "実行中 → 完了（手動）"),
            ("retry_instruction", "先送り"), ("missed_instruction", "中止"),
            ("repeat_read", "書籍"), ("repeat_read", "書籍"), ("revoke_read", "書籍"),
        ] { s.add_event(task.id, kind, text).unwrap(); }
        let at = s.add_event(task.id, "result", "結果").unwrap().at;
        for _ in 0..110 { s.add_event(task.id, "tool", "検索").unwrap(); }
        let rows = s.task_effort().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.task_id != human.id));
        assert_eq!(rows.iter().find(|r| r.task_id == other.id).unwrap().decisions, 0);
        assert!(rows.contains(&TaskEffort {
            manual_resumes:0, resume_schedules:0, resume_cancellations:0,
            operation_incidents:0, operation_reconciliations:0, assisted_since_issue:false,
            task_id: task.id, replies: 2, decisions: 2, repeated_paths: 0, repeated_questions: 0, answer_continuations: 0, check_recoveries: 0, repeat_reads: 2, revoked_reads: 1, manual: 2, unsent: 2, handoffs: 1,
            retries: 2, resumes: 2, result_at: Some(at),
        }));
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
    fn approval_history_migration_does_not_guess_from_matching_labels_or_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("books.db");
        let before = MIGRATIONS.iter().position(|sql| *sql==approval_history::SCHEMA).unwrap();
        old_db(&path, before, |conn| {
            old_task(conn,"絵本の在庫照合","chat",None);
            conn.execute_batch("
                INSERT INTO approvals(id,task_id,requester,tool_name,input,summary,status,created_at,decided_at)
                VALUES('books',1,'worker','Read','{}','蔵書一覧','allowed','2026-12-01','2026-12-01');
                INSERT INTO task_events(task_id,at,kind,text) VALUES
                    (1,'2026-12-01','approval','承認待ち: 蔵書一覧'),(1,'2026-12-01','approval','許可');").unwrap();
        });
        let store = Store::open(&path).unwrap();
        let events = store.display_events(1,100).unwrap();
        assert_eq!(events.iter().map(|e|e.text.as_str()).collect::<Vec<_>>(),["承認待ち: 蔵書一覧","許可"]);
        assert!(events.iter().all(|e|e.approval.is_none() && e.approval_decision.is_none()));
    }

    #[test]
    fn direct_decision_migration_only_restores_unreported_answers_before_a_provider_pause() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let migration = MIGRATIONS.iter().position(|sql| *sql==decisions::SCHEMA).unwrap();
        old_db(&path,migration,|conn| {
            for id in 1..=5 {
                old_task(conn,"在庫","chat",None);
                conn.execute("UPDATE tasks SET status='needs_you',needs=?2 WHERE id=?1",
                    params![id, if id==4 { "新しい質問です" } else { "エラーで止まりました: HTTP 429 Too Many Requests" }]).unwrap();
                let question = if id==5 { "エラーで止まりました: HTTP 429 Too Many Requests" } else { "出荷元は？" };
                conn.execute("INSERT INTO task_events(task_id,at,kind,text,answered_question,answer_context)
                    VALUES(?1,'2026-01-01T00:01:00Z','note','自分: 2番',?2,?3)",
                    params![id,question,r#"{"choices":[{"label":"東"},{"label":"西"}]}"#]).unwrap();
            }
            conn.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(2,'2026-01-01T00:02:00Z','progress','確認済み')",[]).unwrap();
            conn.execute("UPDATE tasks SET last_worker_report=json_object('at','2026-01-01T00:03:00Z') WHERE id=3",[]).unwrap();
        });
        for _ in 0..2 {
            let s = Store::open(&path).unwrap();
            let decision = s.latest_decision(1).unwrap().unwrap();
            assert_eq!(decision.answer,"2番");
            assert_eq!(decision.previous_report.unwrap()["choices"][1]["label"],"西");
            assert!(decision.first_report_at.is_none() && decision.received_at.is_none());
            for id in 2..=5 { assert!(s.latest_decision(id).unwrap().is_none()); }
        }
    }

    #[test]
    fn migration_recovers_only_confirmed_approval_waits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("before.db");
        old_db(&path, MIGRATIONS.iter().position(|sql| sql.contains("ADD COLUMN approval_wait_id")).unwrap(), |conn| {
            for title in ["返答の直後に終了", "新しい質問", "承認中", "同じ文の別の質問"] {
                old_task(conn, title, "chat", None);
            }
            conn.execute_batch("
                UPDATE tasks SET status='needs_you', needs='承認待ち: 在庫確認';
                INSERT INTO approvals(id,task_id,requester,tool_name,input,summary,status,created_at)
                SELECT title,id,'worker','Bash','{}',CASE WHEN id=2 THEN '別の操作' ELSE '在庫確認' END,
                       CASE WHEN id IN (1,4) THEN 'denied' ELSE 'pending' END,'2026-11-29' FROM tasks;
                INSERT INTO task_events(task_id,at,kind,text)
                SELECT id,'2026-11-30','approval',needs FROM tasks WHERE id IN (1,4);
                INSERT INTO task_events(task_id,at,kind,text) VALUES(4,'2026-12-01','handoff','新しい質問');
            ").unwrap();
        });
        let store = Store::open(&path).unwrap();
        assert_eq!(store.expire_pending_approvals().unwrap(), 2);
        assert_eq!(store.expire_pending_approvals().unwrap(), 0);
        for id in [1, 3] {
            let t = store.get_task(id).unwrap().unwrap();
            assert_eq!((t.status, t.needs), (TaskStatus::Running, None));
        }
        for id in [2, 4] {
            let t = store.get_task(id).unwrap().unwrap();
            assert_eq!((t.status, t.needs.as_deref()), (TaskStatus::NeedsYou, Some("承認待ち: 在庫確認")));
        }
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

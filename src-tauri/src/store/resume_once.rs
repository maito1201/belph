//! 利用制限で止まった会話にだけ有効な、本人が指定した1回分の再開。
//! 自走の予約 (task_drive) とは独立。開始前に予約を消し、失敗・再起動で再送しない。
use super::{Store, TASK_COLUMNS, task_from_row};
use crate::{
    automaton,
    models::{AgentProvider, BoardTask, ResumeWait, ResumeWaitCause, Task},
    orchestrator,
    state::{Core, SharedCore},
    workflow::Workflow,
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

mod workspace;
pub(super) mod stopped;
pub(crate) use workspace::ready as workspace_ready;

// 従来の予約には、存在を確認していない作業場所の識別情報を後付けしない。
pub(super) const WORKSPACE_SCHEMA: &str = "ALTER TABLE resume_once ADD COLUMN workspace_key TEXT;";

pub(super) const SCHEMA: &str = r#"
CREATE TABLE resume_once (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    stopped_at TEXT NOT NULL, session_id TEXT NOT NULL, at TEXT NOT NULL
);
-- 会話を替えてから戻しても、前の会話への予約は復元しない。
CREATE TRIGGER drop_changed_resume AFTER UPDATE OF updated_at,status,executor,session_id,needs ON tasks
WHEN NEW.updated_at IS NOT OLD.updated_at OR NEW.status IS NOT OLD.status OR NEW.executor IS NOT OLD.executor
     OR NEW.session_id IS NOT OLD.session_id OR NEW.needs IS NOT OLD.needs
BEGIN DELETE FROM resume_once WHERE task_id=NEW.id; END;
CREATE TRIGGER drop_provider_resume AFTER UPDATE OF json ON settings
WHEN COALESCE(json_extract(OLD.json,'$.agentProvider'),'claude_code') IS NOT json_extract(NEW.json,'$.agentProvider')
BEGIN DELETE FROM resume_once; END;
CREATE TRIGGER drop_default_resume AFTER INSERT ON settings
WHEN json_extract(NEW.json,'$.agentProvider') <> 'claude_code'
BEGIN DELETE FROM resume_once; END;
CREATE TRIGGER drop_approval_resume AFTER INSERT ON approvals WHEN NEW.status='pending'
BEGIN DELETE FROM resume_once WHERE task_id=NEW.task_id; END;
"#;

pub(super) const LIMIT_SCHEMA: &str = r#"
ALTER TABLE resume_once ADD COLUMN limit_reset_at INTEGER;
ALTER TABLE resume_once ADD COLUMN limit_usage REAL;
"#;

// 既存履歴の表示・検索に使う kind='status' は維持する。旧版の「続きから再開」は
// 自動でも記録されていたため、本人の操作だと特定できる予約と取消だけを補う。
pub(super) const ACTION_SCHEMA: &str = r#"
ALTER TABLE task_events ADD COLUMN resume_action TEXT;
UPDATE task_events SET resume_action='resume_scheduled'
 WHERE kind='status' AND (text='15分後に1回だけ再開を予約しました'
 OR text GLOB '[01][0-9]/[0-3][0-9] [0-2][0-9]:[0-5][0-9] 以降に利用枠を再判定し、1回だけ再開を予約しました');
UPDATE task_events SET resume_action='resume_cancelled'
 WHERE kind='status' AND text='再開の予約を取り消しました';
"#;

/// さらに古い版では利用制限からの再開を「質問に答えた」形で保存していた。
/// 履歴は変えず、実際の質問・回答と同じ判定で実績の分類だけを補う。
pub(super) fn backfill_actions(conn: &Connection) -> Result<()> {
    let mut affected = Vec::new();
    let resume = format!("自分: {}", orchestrator::RESUME_MESSAGE);
    let mut stmt = conn.prepare(
        "SELECT id,answered_question,text FROM task_events WHERE answered_question IS NOT NULL
           AND kind='note' AND substr(text,1,3)='自分:'",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if orchestrator::is_rate_limit_notice(row.get_ref(1)?.as_str()?) {
            let text = row.get_ref(2)?.as_str()?;
            let action = if text == resume {
                "manual_resume"
            } else {
                "resume_instruction"
            };
            affected.push((row.get::<_, i64>(0)?, action));
        }
    }
    for (id, action) in affected {
        conn.execute("UPDATE task_events SET resume_action=?2 WHERE id=?1", params![id, action])?;
    }
    Ok(())
}

const DELAY: Duration = Duration::minutes(15);
const GRACE: Duration = Duration::hours(1);

#[cfg(test)]
mod tests;

impl Store {
    /// 後着の時刻を他の停止に転記しない。利用枠が戻った場合は古い停止時刻も失効させる。
    /// 戻り値は停止中の仕事を画面に再配信する必要があるか。
    pub(crate) fn observe_resume_limit(
        &self,
        provider: AgentProvider,
        usage: f64,
        ceiling: f64,
        reset: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let (reset, usage) = if usage >= ceiling {
            // 時刻不明の高使用率で、以前の明示時刻を推定値に置き換えない。
            let Some(at) = reset.filter(|at| *at > now.timestamp()) else {
                return Ok(false);
            };
            (Some(at), Some(usage))
        } else {
            (None, None)
        };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let rows = {
            let mut stmt = tx.prepare_cached(
                "SELECT task_id,stopped_at,session_id FROM resume_once WHERE at>?1
                 AND (limit_reset_at IS NOT ?2 OR limit_usage IS NOT ?3)",
            )?;
            stmt.query_map(params![(now - GRACE).to_rfc3339(), reset, usage], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if Store::read_settings(&tx)?.agent_provider != provider {
            return Ok(false);
        }
        let cleared = usage.is_none() && tx.execute(
            "DELETE FROM stopped_limits WHERE provider=?1",
            [provider.command()],
        )? > 0;
        for (id, version, session) in rows {
            let t = current(&tx, id)?;
            if t.updated_at == version
                && t.session_id.as_deref() == Some(&session)
                && eligible(&tx, &t, provider)?
            {
                tx.execute(
                    "UPDATE resume_once SET limit_reset_at=?2,limit_usage=?3 WHERE task_id=?1",
                    params![id, reset, usage],
                )?;
            }
        }
        tx.commit()?;
        Ok(cleared)
    }

    /// アプリを閉じている間に期限を過ぎた予約は、初回のボード取得より前に除く。
    pub(crate) fn expire_resume_once(&self, now: DateTime<Utc>) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // at と cutoff はいずれも UTC の RFC3339 で統一。
        let cutoff = (now - GRACE).to_rfc3339();
        let expired = tx.execute(
            "INSERT INTO task_events(task_id,at,kind,text)
             SELECT task_id,?2,'resume_expired','再開の予約期限を過ぎたため、実行しませんでした'
             FROM resume_once WHERE at<=?1",
            params![cutoff, super::now_rfc3339()],
        )?;
        if expired > 0 {
            tx.execute("DELETE FROM resume_once WHERE at<=?1", [cutoff])?;
        }
        tx.commit()?;
        Ok(expired)
    }

    pub(crate) fn has_resume_once(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM resume_once WHERE task_id=?1)",
            [id],
            |row| row.get(0),
        )?)
    }
}

/// 表示・予約・起動で同じ条件を使う。未送信や受信不明の指示を勝手に送らない。
const ELIGIBLE: &str = "t.approval_wait_id IS NULL
    AND NOT EXISTS (SELECT 1 FROM approvals WHERE task_id=t.id AND status='pending')
    AND NOT EXISTS (SELECT 1 FROM task_drive WHERE task_id=t.id AND worker IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM task_events WHERE task_id=t.id AND
        (kind IN ('pending_instruction','steering_instruction','retry_instruction','launching_instruction')
         OR (kind IN ('missed_instruction','uncertain_instruction') AND reply_due=1)))";

fn paused_session(task: &Task, provider: AgentProvider) -> bool {
    orchestrator::paused_by_provider(task)
        && task
            .session_id
            .as_deref()
            .and_then(|id| provider.native_session_id(id))
            .is_some_and(|id| !id.trim().is_empty())
}

fn eligible(conn: &Connection, task: &Task, provider: AgentProvider) -> Result<bool> {
    if !paused_session(task, provider) {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached(&format!("SELECT {ELIGIBLE} FROM tasks t WHERE t.id=?1"))?
        .query_row([task.id], |r| r.get(0))?)
}

struct Candidate {
    at: Option<String>,
    clear: bool,
}

impl Candidate {
    fn allows_group(&self, task: &Task) -> bool {
        self.at.is_none() && self.clear && !task.brief.as_ref().is_some_and(|b| b.handoff)
    }
}

/// 一覧と一括予約で同じ照合を行う。会話の重複は未選択の仕事も含めて調べる。
/// 期限切れ・起動失敗後は同じ停止を個別に確認する。以前の停止の履歴は引き継がない。
fn candidates(conn: &Connection) -> Result<HashMap<i64, Candidate>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT t.id, r.at,
            t.running_once=0 AND t.pending_answer_id IS NULL AND t.suspended_answer_id IS NULL
            AND t.session_id NOT IN (
                SELECT session_id FROM tasks WHERE session_id IS NOT NULL
                GROUP BY session_id HAVING COUNT(*)>1)
            AND (t.latest_decision_id IS NULL OR EXISTS (
                SELECT 1 FROM task_events a WHERE a.id=t.latest_decision_id AND a.task_id=t.id
                AND a.answered_question IS NOT NULL AND julianday(a.first_report_at) IS NOT NULL
                AND julianday(a.answer_received_at) IS NOT NULL))
            AND NOT EXISTS (SELECT 1 FROM task_drive WHERE task_id=t.id
                AND (not_before IS NOT NULL OR next_instructions IS NOT NULL OR watch_resume IS NOT NULL))
            AND NOT EXISTS (SELECT 1 FROM task_events e WHERE e.task_id=t.id AND (
                e.unread_reply=1 OR (e.kind='instruction' AND e.reply_due=1)
                OR (e.kind IN ('resume_expired','resume_failed') AND julianday(e.at)>=
                    COALESCE((SELECT julianday(at) FROM status_changes WHERE task_id=t.id
                        ORDER BY id DESC LIMIT 1),julianday(t.updated_at)))))
         FROM tasks t LEFT JOIN resume_once r ON r.task_id=t.id AND r.stopped_at=t.updated_at
         WHERE t.status='needs_you' AND t.executor='background' AND t.session_id IS NOT NULL
         AND {ELIGIBLE}"
    ))?;
    Ok(stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                Candidate {
                    at: r.get(1)?,
                    clear: r.get(2)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn annotate(conn: &Connection, cards: &mut [BoardTask]) -> Result<()> {
    let Some(first) = cards
        .iter()
        .position(|c| orchestrator::paused_by_provider(&c.task))
    else {
        return Ok(());
    };
    let settings = Store::read_settings(conn)?;
    let provider = settings.agent_provider;
    let mut choices = candidates(conn)?;
    let mut limits = stopped::windows(conn, provider, Utc::now().timestamp(), None)?;
    for card in &mut cards[first..] {
        if paused_session(&card.task, provider)
            && let Some(candidate) = choices.remove(&card.task.id)
        {
            card.can_schedule_resumes_once =
                settings.onboarding_done && candidate.allows_group(&card.task);
            card.resume_once_at = candidate.at;
            card.can_schedule_resume = settings.onboarding_done && card.resume_once_at.is_none();
            if card.can_schedule_resume && let Some(limit) = limits.remove(&card.task.id) {
                match limit {
                    stopped::Window::Known(at) => card.resume_limit_at = Some(at),
                    stopped::Window::Unknown => card.resume_limit_at_unknown = true,
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn schedule(
    core: &Core,
    id: i64,
    updated_at: &str,
    reset_at: Option<i64>,
) -> Result<()> {
    schedule_at(core, id, updated_at, Utc::now(), reset_at)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ResumeItem {
    task_id: i64,
    updated_at: String,
}

pub(crate) fn schedule_many(core: &Core, items: Vec<ResumeItem>, reset_at: i64) -> Result<()> {
    // 一括候補から選び直して1件になっても同じ条件を適用する。
    reserve(core, items, Utc::now(), Some(reset_at), true)
}

fn group_task_changed(id: i64) -> anyhow::Error {
    anyhow::anyhow!("#{id} の状態が変わりました。対象を確認してください")
}

fn schedule_at(
    core: &Core,
    id: i64,
    updated_at: &str,
    now: DateTime<Utc>,
    reset_at: Option<i64>,
) -> Result<()> {
    let item = ResumeItem {
        task_id: id,
        updated_at: updated_at.to_owned(),
    };
    reserve(core, vec![item], now, reset_at, false)
}

fn reserve(
    core: &Core,
    mut items: Vec<ResumeItem>,
    now: DateTime<Utc>,
    reset_at: Option<i64>,
    group: bool,
) -> Result<()> {
    ensure!(!items.is_empty(), "再開する仕事を選んでください");
    items.sort_unstable_by_key(|i| i.task_id);
    ensure!(
        items
            .windows(2)
            .all(|pair| pair[0].task_id != pair[1].task_id),
        "同じ仕事が重複しています"
    );
    crate::runner::expire_rate_limit(core, now.timestamp());
    {
        // 手動再開・承認・個別予約と同じロックを必ずID順に取る。
        let locks: Vec<_> = items
            .iter()
            .map(|i| core.runs.report_lock(i.task_id))
            .collect();
        let _guards: Vec<_> = locks.iter().map(|l| l.lock().unwrap()).collect();
        if let Some(i) = items.iter().find(|i| core.runs.is_task_running(i.task_id)) {
            ensure!(!group, group_task_changed(i.task_id));
            anyhow::bail!("実行中の仕事は予約できません");
        }
        // ファイル照会でエンジン・DBのロックを保持しない。専用ツリーの登録は確定後は不変。
        let locations = items.iter().map(|i| workspace::pin(&core.store, i.task_id))
            .collect::<Result<Vec<_>>>()?;
        // 本人が見た時刻と一致する観測だけを使う。照合から確定まで使用率の更新と直列にする。
        let mut engine = core.engine.lock().unwrap();
        engine.refresh_resume_limit(&automaton::engine_workflow(core)?);
        let mut conn = core.store.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let settings = Store::read_settings(&tx)?;
        let provider = settings.agent_provider;
        ensure!(
            engine.rate_limit_provider.is_none_or(|p| p == provider),
            "利用枠の提供元が変わりました。再開時刻を確認してください"
        );
        // 保存した時刻の一致は、別件の予約や一括予約の根拠にならない。
        let saved = if !group && engine.rate_limit_utilization.is_none() {
            let id = items[0].task_id;
            stopped::windows(&tx, provider, now.timestamp(), Some(id))?.remove(&id)
        } else {
            None
        };
        ensure!(
            !engine.resume_at_limit_unknown && !matches!(saved, Some(stopped::Window::Unknown)),
            "利用枠の更新時刻が不明なため、予約できません"
        );
        let expected = match saved {
            Some(stopped::Window::Known(at)) => Some(at),
            _ => engine.resume_at_limit,
        };
        ensure!(
            expected == reset_at && reset_at.is_none_or(|at| at > now.timestamp()),
            "利用枠の状況が変わりました。再開時刻を確認してください"
        );
        let (at, note) = match expected {
            Some(seconds) => {
                let at = DateTime::from_timestamp(seconds, 0)
                    .ok_or_else(|| anyhow::anyhow!("利用枠の更新時刻を確認できません"))?;
                let local = at.with_timezone(&chrono::Local);
                let when = local.format("%m/%d %H:%M");
                let note = if items.len() > 1 {
                    format!(
                        "{}件を一括予約 · {when} 以降に利用枠を再判定し、各1回だけ再開します",
                        items.len()
                    )
                } else {
                    format!("{when} 以降に利用枠を再判定し、1回だけ再開を予約しました")
                };
                (at, note)
            }
            None => (now + DELAY, "15分後に1回だけ再開を予約しました".to_owned()),
        };
        let choices = if group {
            ensure!(
                !settings.autopilot,
                "自動実行がオンのため、まとめて予約できません"
            );
            ensure!(
                engine.rate_limit_provider == Some(provider) && reset_at.is_some(),
                "利用枠の提供元が変わりました。再開時刻を確認してください"
            );
            Some(candidates(&tx)?)
        } else {
            None
        };
        let recorded = super::now_rfc3339();
        let at = at.to_rfc3339();
        for (item, location) in items.iter().zip(locations) {
            let id = item.task_id;
            let task = if let Some(choices) = &choices {
                let candidate = choices.get(&id).ok_or_else(|| group_task_changed(id))?;
                let task = current(&tx, id)?;
                ensure!(
                    settings.onboarding_done
                        && task.updated_at == item.updated_at
                        && paused_session(&task, provider)
                        && candidate.allows_group(&task),
                    group_task_changed(id)
                );
                task
            } else {
                let task = current(&tx, id)?;
                ensure!(
                    task.updated_at == item.updated_at,
                    "仕事が更新されました。停止理由を確認してください"
                );
                ensure!(
                    settings.onboarding_done && eligible(&tx, &task, provider)?,
                    "この仕事は予約できません。停止理由と未確認の指示を確認してください"
                );
                task
            };
            ensure!(
                tx.execute(
                    "INSERT OR IGNORE INTO resume_once(task_id,stopped_at,session_id,at,workspace_key) VALUES(?1,?2,?3,?4,?5)",
                    params![id, item.updated_at, task.session_id, at, location]
                )? == 1,
                "再開はすでに予約済みです"
            );
            tx.execute(
                "INSERT INTO task_events(task_id,at,kind,text,resume_action) VALUES(?1,?2,'status',?3,'resume_scheduled')",
                params![id, recorded, note],
            )?;
        }
        if let Some(reset) = reset_at {
            ensure!(
                reset > Utc::now().timestamp(),
                "利用枠の更新時刻を過ぎました。再開時刻を確認してください"
            );
        }
        tx.commit()?;
        drop(conn);
        drop(engine);
        for item in &items {
            automaton::forget_queued_task(core, item.task_id);
        }
    }
    core.emit_tasks();
    Ok(())
}

/// 古い予約を取り消してから新規作成すると、競合時に元の予約を失う。
/// 本人が確認した停止・会話・旧時刻・提供元の更新時刻が全部一致する時だけ移す。
pub(crate) fn reschedule(
    core: &Core,
    id: i64,
    updated_at: &str,
    previous: &str,
    reset_at: i64,
) -> Result<()> {
    let at = DateTime::from_timestamp(reset_at, 0)
        .ok_or_else(|| anyhow::anyhow!("利用枠の更新時刻を確認できません"))?;
    let prior = DateTime::parse_from_rfc3339(previous)?.to_utc();
    ensure!(at >= prior + GRACE, "今の予約の有効期間内です");
    crate::runner::expire_rate_limit(core, Utc::now().timestamp());
    core.runs.with_worker_request(id, None, || {
        ensure!(!core.runs.is_task_running(id), "すでに再開しています");
        let mut engine = core.engine.lock().unwrap();
        let wf = automaton::engine_workflow(core)?;
        engine.refresh_resume_limit(&wf);
        let mut conn = core.store.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let task = current(&tx, id)?;
        let settings = Store::read_settings(&tx)?;
        ensure!(
            task.updated_at == updated_at && settings.onboarding_done
                && eligible(&tx, &task, settings.agent_provider)?,
            "停止理由か実行条件が変わりました。仕事の状態を確認してください"
        );
        let (saved, usage) = tx.query_row(
            "SELECT limit_reset_at,limit_usage FROM resume_once
             WHERE task_id=?1 AND stopped_at=?2 AND session_id=?3 AND at=?4",
            params![id, updated_at, task.session_id, previous],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<f64>>(1)?)),
        ).optional()?.ok_or_else(|| anyhow::anyhow!("予約が変更されたか、すでに再開しています"))?;
        let restored = saved.filter(|_| engine.rate_limit_utilization.is_none()
            && usage.is_some_and(|u| u >= automaton::resume_usage_ceiling(&wf)));
        ensure!(
            !engine.resume_at_limit_unknown && engine.resume_at_limit.or(restored) == Some(reset_at),
            "利用枠の状況が変わりました。再開時刻を確認してください"
        );
        ensure!(Utc::now() < prior + GRACE, "予約期限を過ぎました");
        ensure!(
            tx.execute("UPDATE resume_once SET at=?3 WHERE task_id=?1 AND at=?2",
                params![id, previous, at.to_rfc3339()])? == 1,
            "予約が変更されました"
        );
        let note = format!(
            "{} の予約を {} 以降に変更しました。利用枠を再判定して1回だけ再開します",
            prior.with_timezone(&chrono::Local).format("%m/%d %H:%M"),
            at.with_timezone(&chrono::Local).format("%m/%d %H:%M")
        );
        tx.execute(
            "INSERT INTO task_events(task_id,at,kind,text,resume_action)
             VALUES(?1,?2,'status',?3,'resume_scheduled')",
            params![id, super::now_rfc3339(), note],
        )?;
        tx.commit()?;
        Ok(())
    })?;
    core.emit_tasks();
    Ok(())
}

pub(crate) fn cancel(core: &Core, id: i64, at: &str) -> Result<()> {
    let removed = core.runs.with_worker_request(id, None, || {
        let mut conn = core.store.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let removed = remove(&tx, id, at)?;
        if removed {
            tx.execute(
                "INSERT INTO task_events(task_id,at,kind,text,resume_action) VALUES(?1,?2,'status','再開の予約を取り消しました','resume_cancelled')",
                params![id, super::now_rfc3339()],
            )?;
        }
        tx.commit()?;
        Ok(removed)
    })?;
    core.emit_tasks();
    ensure!(removed, "予約が変更されたか、すでに再開しています");
    Ok(())
}

fn current(conn: &Connection, id: i64) -> Result<Task> {
    Ok(conn.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id=?1"),
        [id],
        task_from_row,
    )?)
}

fn remove(conn: &Connection, id: i64, at: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM resume_once WHERE task_id=?1 AND at=?2",
        params![id, at],
    )? == 1)
}

pub(crate) fn tick(core: &SharedCore, wf: &Workflow) -> Result<()> {
    tick_with_workspace(core, wf, Utc::now(), orchestrator::resume_once)
}

#[cfg(test)]
fn tick_at(
    core: &SharedCore,
    wf: &Workflow,
    now: DateTime<Utc>,
    mut launch: impl FnMut(&SharedCore, Task, AgentProvider) -> Result<()>,
) -> Result<()> {
    tick_with_workspace(core, wf, now, |core, task, provider, _| launch(core, task, provider))
}

fn tick_with_workspace(
    core: &SharedCore,
    wf: &Workflow,
    now: DateTime<Utc>,
    mut launch: impl FnMut(&SharedCore, Task, AgentProvider, Option<&str>) -> Result<()>,
) -> Result<()> {
    let reservations = {
        let conn = core.store.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT task_id,stopped_at,session_id,at FROM resume_once ORDER BY at,task_id",
        )?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let cutoff = (now - GRACE).to_rfc3339();
    // アプリ外で時刻が戻った場合も、予約時刻より前の待機理由を出さない。
    core.update_engine_if(|engine| {
        let before = engine.resume_waits.len();
        engine.resume_waits.retain(|id, wait| {
            reservations.iter().any(|(task, _, _, at)| {
                task == id
                    && at == &wait.at
                    && DateTime::parse_from_rfc3339(at).is_ok_and(|t| t <= now)
            })
        });
        engine.resume_waits.len() != before
    });
    if reservations
        .first()
        .is_some_and(|(_, _, _, at)| at <= &cutoff)
        && core.store.expire_resume_once(now)? > 0
    {
        core.emit_tasks();
    }
    for (id, version, session, at) in reservations {
        if at <= cutoff {
            continue;
        }
        let changed = core.runs.with_worker_request(id, None, || {
            let due = DateTime::parse_from_rfc3339(&at).ok().map(|t| t.to_utc());
            let (task, settings, saved_reset, workspace_key) = {
                let conn = core.store.conn.lock().unwrap();
                // 一覧を読んだあと、同じチケットを取り消して予約し直した場合も区別する。
                let Some((reset, usage, key)) = conn.query_row(
                    "SELECT limit_reset_at,limit_usage,workspace_key FROM resume_once WHERE task_id=?1 AND at=?2",
                    params![id, at],
                    |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<String>>(2)?)),
                ).optional()? else {
                    return Ok(false);
                };
                let task = current(&conn, id)?;
                let settings = Store::read_settings(&conn)?;
                if task.updated_at != version
                    || task.session_id.as_deref() != Some(&session)
                    || due.is_none_or(|t| now >= t + GRACE)
                    || !eligible(&conn, &task, settings.agent_provider)?
                {
                    return remove(&conn, id, &at);
                }
                let held = reset.filter(|at| {
                    *at > now.timestamp()
                        && usage.is_some_and(|u| u >= automaton::resume_usage_ceiling(wf))
                });
                (task, settings, held, key)
            };
            if due.is_some_and(|t| now < t) {
                return Ok(false);
            }
            // 新しい通知があれば現行の判定を優先。起動直後に観測が空でも過去の制限を忘れない。
            let restored = saved_reset
                .filter(|_| core.engine.lock().unwrap().rate_limit_utilization.is_none());
            let mut workspace = Ok(true);
            let cause = if !settings.onboarding_done {
                Some(ResumeWaitCause::Setup)
            } else if core.runs.running_task_ids().len() as i64 >= settings.max_parallel {
                Some(ResumeWaitCause::Capacity)
            } else if restored.is_some() || automaton::resume_usage_limited(core, wf) {
                Some(ResumeWaitCause::Limit)
            } else if let Some(key) = workspace_key.as_deref() {
                workspace = workspace_ready(&core.store, id, key);
                matches!(workspace, Ok(false)).then_some(ResumeWaitCause::Workspace)
            } else {
                None
            };
            if let Some(cause) = cause {
                core.update_engine_if(|engine| {
                    let wait = ResumeWait {
                        at,
                        cause,
                        reset_at: restored.filter(|_| cause == ResumeWaitCause::Limit),
                    };
                    if engine.resume_waits.get(&id) == Some(&wait) {
                        return false;
                    }
                    engine.resume_waits.insert(id, wait);
                    true
                });
                return Ok(false);
            }
            // 各チケットの停止・承認・手動再開と同じロックで、該当の予約だけを消費する。
            if !remove(&core.store.conn.lock().unwrap(), id, &at)? {
                return Ok(false);
            }
            if !core.runs.is_task_running(id)
                && let Err(e) = workspace.and_then(|_| launch(core, task, settings.agent_provider, workspace_key.as_deref()))
            {
                core.store.add_event(
                    id,
                    "resume_failed",
                    &format!("予約した再開に失敗しました。{e:#}"),
                )?;
            }
            Ok(true)
        })?;
        if changed {
            core.emit_tasks();
        }
    }
    Ok(())
}

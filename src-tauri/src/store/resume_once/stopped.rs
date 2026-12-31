//! 予約前にアプリを閉じても、この実行の停止時に確かめた利用枠を失わない。
//! 予約や起動待ちとは独立で、取消だけでは観測を消さない。
use super::{Store, automaton, current, paused_session};
use crate::models::{AgentProvider, ProviderLimit};
use anyhow::Result;
use chrono::Utc;
use rusqlite::{Connection, params};
use std::collections::HashMap;

pub(in crate::store) const SCHEMA: &str = r#"
CREATE TABLE stopped_limits (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    stopped_at TEXT NOT NULL, session_id TEXT NOT NULL, provider TEXT NOT NULL,
    usage REAL NOT NULL, reset_at INTEGER
);
CREATE TRIGGER drop_changed_limit AFTER UPDATE OF updated_at,status,executor,session_id,needs ON tasks
WHEN NEW.updated_at IS NOT OLD.updated_at OR NEW.status IS NOT OLD.status OR NEW.executor IS NOT OLD.executor
     OR NEW.session_id IS NOT OLD.session_id OR NEW.needs IS NOT OLD.needs
BEGIN DELETE FROM stopped_limits WHERE task_id=NEW.id; END;
CREATE TRIGGER drop_provider_limit AFTER UPDATE OF json ON settings
WHEN COALESCE(json_extract(OLD.json,'$.agentProvider'),'claude_code') IS NOT json_extract(NEW.json,'$.agentProvider')
BEGIN DELETE FROM stopped_limits; END;
CREATE TRIGGER drop_default_limit AFTER INSERT ON settings
WHEN json_extract(NEW.json,'$.agentProvider') <> 'claude_code'
BEGIN DELETE FROM stopped_limits; END;
"#;

fn ceiling(conn: &Connection) -> Result<f64> {
    let workflow = Store::read_workflow(conn)?.unwrap_or_else(crate::workflow::default_workflow);
    Ok(automaton::resume_usage_ceiling(&workflow.flatten()?))
}

pub(in crate::store) fn save(conn: &Connection, id: i64, limit: ProviderLimit) -> Result<()> {
    let task = current(conn, id)?;
    if !paused_session(&task, limit.provider)
        || Store::read_settings(conn)?.agent_provider != limit.provider
        || limit
            .reset_at
            .is_some_and(|at| at <= Utc::now().timestamp())
        || limit.usage < ceiling(conn)?
    {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO stopped_limits(task_id,stopped_at,session_id,provider,usage,reset_at)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            id,
            task.updated_at,
            task.session_id,
            limit.provider.command(),
            limit.usage,
            limit.reset_at
        ],
    )?;
    Ok(())
}

pub(super) enum Window {
    Known(i64),
    Unknown,
}

/// 表示と予約確定で同じ停止・会話・時刻・現在の使用率上限を照合する。
pub(super) fn windows(
    conn: &Connection,
    provider: AgentProvider,
    now: i64,
    id: Option<i64>,
) -> Result<HashMap<i64, Window>> {
    let mut stmt = conn.prepare_cached(
        "SELECT l.task_id,l.usage,l.reset_at FROM stopped_limits l
         JOIN tasks t ON l.task_id=t.id AND l.stopped_at=t.updated_at AND l.session_id=t.session_id
         WHERE l.provider=?1 AND (l.reset_at IS NULL OR l.reset_at>?2)
           AND (?3 IS NULL OR l.task_id=?3)",
    )?;
    let mut rows = stmt.query(params![provider.command(), now, id])?;
    let mut windows = HashMap::new();
    let mut threshold = None;
    while let Some(row) = rows.next()? {
        let usage = row.get::<_, f64>(1)?;
        let limit = match threshold {
            Some(value) => value,
            None => *threshold.insert(ceiling(conn)?),
        };
        if usage >= limit {
            let at = row.get::<_, Option<i64>>(2)?;
            windows.insert(row.get(0)?, at.map_or(Window::Unknown, Window::Known));
        }
    }
    Ok(windows)
}

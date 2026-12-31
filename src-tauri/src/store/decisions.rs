//! 本人が質問に答えた記録。追加指示の送達・返答義務と、同じ質問の再照合とは区別する。

use super::*;

pub(super) const SCHEMA: &str = r#"
ALTER TABLE task_events ADD COLUMN first_report_at TEXT;
ALTER TABLE task_events ADD COLUMN answer_received_at TEXT;
ALTER TABLE tasks ADD COLUMN latest_decision_id INTEGER;
ALTER TABLE tasks ADD COLUMN suspended_answer_id INTEGER;
CREATE TRIGGER direct_decision AFTER INSERT ON task_events
WHEN NEW.kind='note' AND NEW.answered_question IS NOT NULL BEGIN
    UPDATE tasks SET latest_decision_id=NEW.id, pending_answer_id=NULL, suspended_answer_id=NULL
    WHERE id=NEW.task_id AND executor='background' AND status='running';
END;
CREATE TRIGGER retire_decision AFTER UPDATE OF executor,status ON tasks
WHEN NEW.executor<>'background' OR (OLD.status IN ('done','dropped') AND NEW.status<>OLD.status) BEGIN
    UPDATE tasks SET latest_decision_id=NULL, suspended_answer_id=NULL WHERE id=NEW.id;
END;
"#;

/// 旧版では質問とその回答を記録していても、実行役の受信確認は記録していない。
/// 回答後に報告がなく、実行中または中断したままのチケットだけを引き継ぐ。
pub(super) fn backfill(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT t.id,t.status,t.needs,t.status_line,e.id,e.answered_question
         FROM tasks t JOIN task_events e ON e.id=(
            SELECT MAX(id) FROM task_events WHERE task_id=t.id AND answered_question IS NOT NULL)
         WHERE t.executor='background' AND t.source<>?1 AND t.status IN ('running','needs_you','blocked','todo')
           AND (t.last_worker_report IS NULL OR julianday(json_extract(t.last_worker_report,'$.at'))<=julianday(e.at))
           AND NOT EXISTS(SELECT 1 FROM task_events WHERE task_id=t.id AND id>e.id
               AND kind IN ('progress','result','brief','worker_reply','reply_progress','answer_continued'))")?;
    let mut rows = stmt.query([crate::gate::SOURCE_GATE])?;
    while let Some(row) = rows.next()? {
        let status = row.get::<_, String>(1)?;
        let paused = row
            .get::<_, Option<String>>(2)?
            .is_some_and(|n| crate::orchestrator::is_rate_limit_notice(&n));
        let line = row.get::<_, String>(3)?;
        if (status == "running"
            || (status == "needs_you" && paused)
            || (status == "blocked" && line == "実行役の利用制限で停止")
            || (status == "todo" && line.starts_with("アプリ再起動で中断")))
            && !crate::orchestrator::is_rate_limit_notice(&row.get::<_, String>(5)?)
        {
            conn.execute(
                "UPDATE tasks SET latest_decision_id=?2 WHERE id=?1",
                params![row.get::<_, i64>(0)?, row.get::<_, i64>(4)?],
            )?;
        }
    }
    Ok(())
}

impl Store {
    pub(super) fn decision_in(
        conn: &Connection,
        task: i64,
        answer: i64,
    ) -> rusqlite::Result<Option<DirectDecision>> {
        conn.prepare_cached(
            "SELECT at,answered_question,text,answer_context,first_report_at,answer_received_at
             FROM task_events WHERE id=?2 AND task_id=?1 AND answered_question IS NOT NULL",
        )?
        .query_row(params![task, answer], |r| {
            let text: String = r.get(2)?;
            Ok(DirectDecision {
                answer_id: answer,
                at: r.get(0)?,
                question: r.get(1)?,
                answer: text.strip_prefix("自分: ").unwrap_or(&text).to_string(),
                previous_report: r
                    .get::<_, Option<String>>(3)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
                first_report_at: r.get(4)?,
                received_at: r.get(5)?,
            })
        })
        .optional()
        .map(|a| a.filter(|d| !crate::orchestrator::is_rate_limit_notice(&d.question)))
    }

    pub fn latest_decision(&self, task: i64) -> Result<Option<DirectDecision>> {
        let conn = self.conn.lock().unwrap();
        let id = conn.query_row("SELECT latest_decision_id FROM tasks WHERE id=?1 AND executor='background' AND source<>?2",
            params![task,crate::gate::SOURCE_GATE], |r|r.get::<_,Option<i64>>(0)).optional()?.flatten();
        Ok(id
            .map(|id| Self::decision_in(&conn, task, id))
            .transpose()?
            .flatten())
    }

    /// 再起動や利用制限で中断した照合は、直前の本人回答が別の質問であっても引き継ぐ。
    pub fn decision_handoff(&self, task: i64) -> Result<serde_json::Value> {
        let conn = self.conn.lock().unwrap();
        let mut out = serde_json::json!({});
        let Some((latest,review,report)) = conn.query_row(
            "SELECT latest_decision_id,COALESCE(pending_answer_id,suspended_answer_id),last_worker_report
             FROM tasks WHERE id=?1 AND executor='background' AND source<>?2 AND status NOT IN ('done','dropped')
             AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending')",
            params![task,crate::gate::SOURCE_GATE], |r|Ok((r.get::<_,Option<i64>>(0)?,
                r.get::<_,Option<i64>>(1)?,r.get::<_,Option<String>>(2)?))).optional()? else { return Ok(out) };
        if let Some(id) = review && let Some(answer) = Self::decision_in(&conn,task,id)?
            && !conn.query_row("SELECT EXISTS(SELECT 1 FROM task_events WHERE task_id=?1 AND id>?2 AND answered_question=?3)",
                params![task,id,answer.question], |r|r.get::<_,bool>(0))? {
            out["matchingAnswer"] = serde_json::json!(answer);
        }
        if let Some(id) = latest
            && let Some(answer) = Self::decision_in(&conn, task, id)?
            && answer.first_report_at.is_none()
        {
            out["pendingDecision"] = serde_json::json!(answer);
        }
        if (out.get("matchingAnswer").is_some() || out.get("pendingDecision").is_some())
            && let Some(report) = report
        {
            out["resumeReport"] = serde_json::from_str(&report)?;
        }
        Ok(out)
    }
}

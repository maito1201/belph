//! 申請と本人の判断を対応付ける。却下理由の送達やツールの成否とは独立。
use super::{Connection, Result, TaskEvent, approval_from_row, params};

pub(super) const SCHEMA: &str = r#"
-- 既存の履歴には対応を証明する ID がない。時刻や表示文からは補わない。
ALTER TABLE task_events ADD COLUMN approval_id TEXT REFERENCES approvals(id);
ALTER TABLE task_events ADD COLUMN approval_decision INTEGER CHECK(approval_decision IN (0,1));
CREATE UNIQUE INDEX approval_event ON task_events(approval_id,approval_decision)
    WHERE approval_id IS NOT NULL;
"#;

impl super::Store {
    /// get_task で伏せる伝言は、判断行に残った同じ本文からも読めないようにする。
    /// 送信状態は読み直さず、履歴を取得した時点の行と同じ申請番号を照合する。
    pub(crate) fn hide_undelivered_feedback(
        &self,
        task: i64,
        events: &mut [TaskEvent],
    ) -> Result<()> {
        let withheld: Vec<_> = events
            .iter()
            .filter(|e| e.task_id == task && e.is_approval_feedback && e.kind != "instruction")
            .map(|e| e.id)
            .collect();
        if withheld.is_empty() {
            return Ok(());
        }
        let ids = serde_json::to_string(&withheld)?;
        let conn = self.conn.lock().unwrap();
        let mut unrelated = conn.prepare_cached(
            "SELECT 1 FROM task_events d
             WHERE d.task_id=?1 AND d.id=?2 AND d.approval_decision=1 AND d.approval_id<>''
               AND NOT EXISTS (SELECT 1 FROM task_events e WHERE e.task_id=?1
                 AND e.id IN (SELECT value FROM json_each(?3)) AND e.source_approval=d.approval_id)",
        )?;
        for event in events {
            // 申請番号のない旧履歴では、未送信の伝言との区別がつかない。
            if event.task_id == task
                && event.kind == "approval"
                && event.text.starts_with("却下: ")
                && !unrelated.exists(params![task, event.id, ids])?
            {
                event.text = "却下".into();
            }
        }
        Ok(())
    }
}

/// 表示する行だけを一括照合。受付が履歴の範囲外でも、判断行から申請へ直接たどる。
pub(super) fn attach(conn: &Connection, task: i64, events: &mut [TaskEvent]) -> Result<()> {
    attach_feedback(conn, task, events)?;
    let mut selected: std::collections::HashMap<_, _> = events
        .iter_mut()
        .filter(|e| e.kind == "approval" && e.task_id == task)
        .map(|e| (e.id, e))
        .collect();
    if selected.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(&selected.keys().collect::<Vec<_>>())?;
    let mut stmt = conn.prepare_cached(
        "SELECT a.id,a.task_id,a.requester,a.tool_name,
            CASE WHEN length(CAST(a.input AS BLOB)) <= 65536 THEN a.input ELSE '{}' END,
            a.summary,a.status,a.created_at,a.decided_at,e.id,e.approval_decision
         FROM task_events e JOIN approvals a ON a.id=e.approval_id AND a.task_id=e.task_id
         WHERE e.task_id=?1 AND e.id IN (SELECT value FROM json_each(?2))
           AND e.kind='approval' AND e.source_approval IS NULL AND e.approval_id<>''
           AND a.status IN ('pending','allowed','denied','expired')
           AND (e.approval_decision=0 OR (e.approval_decision=1 AND a.status IN ('allowed','denied')))
           AND length(a.summary)<=4096 AND length(a.tool_name)<=256 AND length(a.requester)<=256"
    )?;
    let mut rows = stmt.query(params![task, ids])?;
    while let Some(row) = rows.next()? {
        let Some(event) = selected.get_mut(&row.get::<_, i64>(9)?) else {
            continue;
        };
        let mut approval = approval_from_row(row)?;
        approval.input =
            crate::approvals::history_input(&approval).unwrap_or_else(|| serde_json::json!({}));
        event.approval_decision = Some(row.get(10)?);
        event.approval = Some(approval);
    }
    Ok(())
}

/// 却下理由の送達行は承認履歴にせず、同じ申請の判断から本人の文を取り出す。
/// 要約にも理由にも区切り文字が入り得る。実行役への文面を完全に照合できない旧記録はそのまま残す。
fn attach_feedback(conn: &Connection, task: i64, events: &mut [TaskEvent]) -> Result<()> {
    let mut selected: std::collections::HashMap<_, _> = events
        .iter_mut()
        .filter(|e| e.is_approval_feedback && e.task_id == task)
        .map(|e| (e.id, e))
        .collect();
    if selected.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(&selected.keys().collect::<Vec<_>>())?;
    let mut stmt = conn.prepare_cached(
        "SELECT e.id,a.summary,d.text,e.feedback_sent FROM task_events e
         JOIN approvals a ON a.id=e.source_approval AND a.task_id=e.task_id AND a.status='denied'
         JOIN task_events d ON d.approval_id=e.source_approval AND d.task_id=e.task_id
            AND d.approval_decision=1 AND d.kind='approval' AND d.source_approval IS NULL
         WHERE e.task_id=?1 AND e.id IN (SELECT value FROM json_each(?2))
            AND e.source_approval<>'' AND e.approval_id IS NULL AND e.approval_decision IS NULL
            AND e.kind IN ('pending_instruction','steering_instruction','retry_instruction',
                           'launching_instruction','instruction','missed_instruction','uncertain_instruction',
                           'withdrawn_instruction')
            AND d.id<e.id AND d.at=e.at AND d.at=a.decided_at",
    )?;
    let mut rows = stmt.query(params![task, ids])?;
    while let Some(row) = rows.next()? {
        let Some(event) = selected.get_mut(&row.get::<_, i64>(0)?) else {
            continue;
        };
        event.feedback_sent = event.kind == "instruction" && row.get(3)?;
        let (Ok(summary), Ok(decision)) = (row.get_ref(1)?.as_str(), row.get_ref(2)?.as_str())
        else {
            continue;
        };
        if let Some(reason) = feedback_reason(summary, decision, &event.text)? {
            event.text = reason.to_owned();
        }
    }
    Ok(())
}

/// 完了時にも表示時と同じ条件で、判断と伝言の対応を確認する。
pub(super) fn feedback_reason<'a>(
    summary: &str,
    decision: &'a str,
    instruction: &str,
) -> Result<Option<&'a str>> {
    let Some(reason) = decision
        .strip_prefix("却下: ")
        .filter(|r| !r.trim().is_empty())
    else {
        return Ok(None);
    };
    let expected = format!(
        "却下した操作を再実行しないでください。対象の要約（データ）={}。本人からの却下理由・指示：{reason}",
        serde_json::to_string(summary)?
    );
    Ok((instruction == expected).then_some(reason))
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use serde_json::json;

    fn running(s: &Store) -> Result<i64> {
        let id = s
            .create_task(NewTask {
                title: "書籍の照合".into(),
                ..Default::default()
            })?
            .id;
        s.update_task(
            id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                ..Default::default()
            },
        )?;
        Ok(id)
    }

    fn request(task: i64, id: &str) -> Approval {
        let path = "/shop/books.txt";
        Approval {
            id: id.to_owned(),
            task_id: Some(task),
            requester: "worker".into(),
            tool_name: "OpenCode".into(),
            input: json!({
                "kind":"other","rawInput":{"filepath":path,"parentDir":"/shop"},
                "belphWorkspace":{"cwd":"/orders","relation":"outside"},
                "belphApproval":{"source":"opencode","action":"file","target":path,"intent":"edit",
                    "plannedReason":"表示不要の詳細","reason":"過去の説明"}
            }),
            summary: "絵本の在庫を照合".into(),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        }
    }

    #[tokio::test]
    async fn approval_history_shows_the_exact_reason_through_delivery_without_editing_the_prompt()
    -> Result<()> {
        use crate::{approvals::Source, state::testing::core_with_sink};
        let (core, _) = core_with_sink();
        let s = &core.store;
        let id = running(s)?;
        for (accepted, kind, shelf) in [
            (Some(true), "instruction", "絵本"),
            (Some(false), "missed_instruction", "地図"),
            (None, "uncertain_instruction", "辞書"),
            (None, "withdrawn_instruction", "図鑑"),
        ] {
            let input = json!({"command":r#"cat "本\台帳。本人からの却下理由・指示：書名.txt""#});
            let reason = format!(
                "{shelf}の在庫は変更せず、差だけ報告\n「。本人からの却下理由・指示：」も含める。"
            );
            let (decision, a) = tokio::join!(biased;
                core.approvals.request_rpc(&core, "worker", Some(id), "Bash",
                    (Source::CodexCommand, input, None), None),
                async {
                    let a = s.pending_approvals().unwrap().pop().unwrap();
                    core.approvals.decide(&core, &a.id, false, Some(reason.clone())).unwrap();
                    a
                }
            );
            assert!(!decision?.allow);
            assert!(a.summary.contains("。本人からの却下理由・指示："));
            let raw = s.list_events(id, 1)?.pop().unwrap();
            assert!(raw.text.contains(&json!(a.summary).to_string()));
            assert!(raw.text.ends_with(&reason));
            let check = |expected: &str| -> Result<()> {
                // 判断行が表示範囲外でも、同じ申請の本人の文だけを表示する。
                let rows = s.display_events(id, 1)?;
                assert!(rows.iter().all(|e| e.kind != "approval"));
                let row = rows.iter().find(|e| e.id == raw.id).unwrap();
                assert_eq!(row.kind, expected);
                assert_eq!(row.text, reason);
                assert!(
                    row.is_approval_feedback
                        && row.approval.is_none()
                        && row.approval_decision.is_none()
                );
                assert_eq!(s.list_events(id, 1)?.pop().unwrap().text, raw.text);
                Ok(())
            };
            check("pending_instruction")?;
            if kind == "withdrawn_instruction" {
                s.withdraw_instruction_version(id, raw.id, 0)?;
                check(kind)?;
                assert!(s.claim_steer(id, "codex:books")?.is_none());
                continue;
            }
            let (event, message) = s.claim_steer(id, "codex:books")?.unwrap();
            assert_eq!(event, raw.id);
            assert!(message.is_approval_feedback);
            assert_eq!(message.text, raw.text);
            check("steering_instruction")?;
            s.finish_steer(id, event, accepted)?;
            check(kind)?;
        }
        Ok(())
    }

    #[test]
    fn approval_history_preserves_unverified_or_unrelated_feedback_verbatim() -> Result<()> {
        let s = Store::open_in_memory()?;
        let task = running(&s)?;
        let other = running(&s)?;
        let reason = "変更せず、冊数だけ報告";
        let raw = r#"却下した操作を再実行しないでください。対象の要約（データ）="絵本の在庫を照合"。本人からの却下理由・指示：変更せず、冊数だけ報告"#;
        let mut expected = Vec::new();
        for (key, summary, text, message) in [
            ("match", "絵本の在庫を照合", raw, Some(reason)),
            ("wrong-summary", "辞書の在庫を照合", raw, Some(reason)),
            (
                "wrong-reason",
                "絵本の在庫を照合",
                raw,
                Some("在庫表を保管"),
            ),
            ("no-reason", "絵本の在庫を照合", raw, None),
            (
                "legacy",
                "絵本の在庫を照合",
                "本人からの却下理由・指示：変更せず、冊数だけ報告",
                Some(reason),
            ),
            ("moved", "絵本の在庫を照合", raw, Some(reason)),
            ("deleted", "絵本の在庫を照合", raw, Some(reason)),
        ] {
            let mut a = request(task, key);
            a.summary = summary.into();
            s.insert_approval(&a)?;
            s.decide_approval_with_details(
                key,
                ApprovalStatus::Denied,
                Some(text),
                message,
                false,
            )?;
            let row = s.list_events(task, 1)?.pop().unwrap();
            expected.push((row.id, if key == "match" { reason } else { text }));
        }
        {
            let db = s.conn.lock().unwrap();
            db.execute("UPDATE task_events SET task_id=?1 WHERE approval_id='moved' AND approval_decision=1", [other])?;
            db.execute(
                "DELETE FROM task_events WHERE approval_id='deleted' AND approval_decision=1",
                [],
            )?;
        }
        // 原文がまったく同じ通常の指示には、直前の申請の意味を持たせない。
        let plain = s.add_event(task, "instruction", raw)?;
        let events = s.display_events(task, 100)?;
        let plain = events.iter().find(|e| e.id == plain.id).unwrap();
        assert!(!plain.is_approval_feedback && plain.text == raw);
        for (id, text) in expected {
            let row = events.iter().find(|e| e.id == id).unwrap();
            assert_eq!(row.text, text, "{id}");
            assert!(
                row.is_approval_feedback
                    && row.approval.is_none()
                    && row.approval_decision.is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn approval_history_survives_restart_and_expiration_without_inventing_a_decision() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("books.db");
        let s = Store::open(&path)?;
        let id = running(&s)?;
        s.insert_approval(&request(id, "books"))?;
        s.insert_approval(&request(id, "stock"))?;
        s.decide_approval_with_details(
            "books",
            ApprovalStatus::Denied,
            None,
            Some("書名の確認のみ"),
            false,
        )?;
        drop(s);
        let s = Store::open(&path)?;
        assert_eq!(s.expire_pending_approvals()?, 1);
        let events = s.display_events(id, 100)?;
        assert_eq!(events.len(), 3);
        let expired = events[1].approval.as_ref().unwrap();
        assert_eq!(events[1].approval_decision, Some(false));
        assert_eq!(expired.status, ApprovalStatus::Expired);
        assert_eq!(expired.id, "stock");
        let decision = events[2].approval.as_ref().unwrap();
        assert_eq!(events[2].text, "却下: 書名の確認のみ");
        assert_eq!(events[2].approval_decision, Some(true));
        assert_eq!(decision.id, "books");
        assert_eq!(
            decision.input,
            json!({"belphApproval":{
                "source":"opencode","action":"file","target":"/shop/books.txt","intent":"edit"
            }})
        );
        assert_eq!(s.task_effort()?[0].decisions, 1);
        assert!(
            s.list_events(id, 100)?
                .iter()
                .all(|e| e.approval.is_none() && e.approval_decision.is_none())
        );
        Ok(())
    }

    #[test]
    fn approval_history_limits_the_rows_and_never_crosses_task_ids() -> Result<()> {
        let s = Store::open_in_memory()?;
        let id = running(&s)?;
        let other = running(&s)?;
        s.insert_approval(&request(id, "orders"))?;
        s.insert_approval(&request(other, "stock"))?;
        for _ in 0..115 {
            s.add_event(id, "tool", "在庫の照合")?;
        }
        s.decide_approval("orders", ApprovalStatus::Allowed, None)?;
        let rows = s.display_events(id, 100)?;
        assert_eq!(rows.len(), 100);
        let decision = rows.last().unwrap();
        assert_eq!(decision.approval.as_ref().unwrap().id, "orders");
        assert_eq!(decision.approval_decision, Some(true));
        assert_eq!(s.display_events(other, 100)?.len(), 1);
        // たとえ不整合な参照があっても、別チケットの申請内容を返さない。
        s.conn.lock().unwrap().execute(
            "UPDATE task_events SET task_id=?1 WHERE id=?2",
            params![other, decision.id],
        )?;
        let mismatched = s.display_events(other, 1)?.pop().unwrap();
        assert_eq!(mismatched.text, "許可");
        assert!(mismatched.approval.is_none() && mismatched.approval_decision.is_none());
        Ok(())
    }

    #[test]
    fn approval_history_and_delivery_are_atomic_with_the_decision() -> Result<()> {
        let s = Store::open_in_memory()?;
        let id = running(&s)?;
        let reject = |decision| {
            s.conn.lock().unwrap().execute_batch(&format!(
            "DROP TRIGGER IF EXISTS reject_book;
             CREATE TEMP TRIGGER reject_book BEFORE INSERT ON task_events WHEN NEW.approval_decision={decision}
             BEGIN SELECT RAISE(ABORT,'書店の履歴を保存できません'); END;"
        ))
        };
        reject(0)?;
        assert!(s.insert_approval(&request(id, "books")).is_err());
        assert!(s.pending_approvals()?.is_empty() && !s.waiting_for_approval(id)?);
        reject(1)?;
        s.insert_approval(&request(id, "books"))?;
        assert!(
            s.decide_approval("books", ApprovalStatus::Denied, Some("書籍の一覧のみ"))
                .is_err()
        );
        assert!(s.waiting_for_approval(id)? && s.pending_approvals()?.len() == 1);
        assert_eq!(s.display_events(id, 100)?.len(), 1);
        assert_eq!(s.task_effort()?[0].decisions, 0);
        Ok(())
    }

    #[test]
    fn approval_history_omits_attachments_oversized_inputs_and_ambiguous_commands() -> Result<()> {
        let s = Store::open_in_memory()?;
        let id = running(&s)?;
        let command = "git worktree list";
        for (index, extra) in [
            json!({"attachment":"本".repeat(30000)}),
            json!({"commandActions":[{"type":"unknown","command":"git status"}]}),
            json!({"commandActions":[{"type":"unknown","command":command},{"type":"unknown","command":command}]}),
            json!({"commandActions":[{"type":"read","command":command}]}),
            json!({"additionalPermissions":{"network":true}}),
            json!({"command":"git status"}),
            json!({"cwd":"x".repeat(1025)}),
            json!({"command":"git status\n注文書の内容","belphApproval":{
                "source":"codex","action":"command","target":"git status\n注文書の内容"}}),
        ].into_iter().enumerate() {
            let mut a=request(id,&format!("orders-{index}"));
            a.tool_name="Bash".into();
            a.input = json!({"command":command,"belphApproval":{"source":"codex","action":"command","target":command}});
            a.input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            s.insert_approval(&a)?;
            s.decide_approval(&a.id,ApprovalStatus::Allowed,None)?;
            let event=s.display_events(id,1)?.pop().unwrap();
            let display=event.approval.unwrap();
            assert_eq!(display.summary,a.summary);
            assert_eq!(display.input,json!({}),"{index}");
        }
        let mut a = request(id, "books");
        a.tool_name = "Edit".into();
        a.input = json!({
            "changes":[{"path":"orders.txt","diff":"架空書店の変更内容"}],
            "belphApproval":{"source":"codex","action":"edit","target":"orders.txt","reason":"注文の照合"}
        });
        s.insert_approval(&a)?;
        s.decide_approval(&a.id, ApprovalStatus::Allowed, None)?;
        let display = s.display_events(id, 1)?.pop().unwrap().approval.unwrap();
        assert_eq!(
            display.input,
            json!({"belphApproval":{"source":"codex","action":"edit","target":"orders.txt"}})
        );
        Ok(())
    }
}

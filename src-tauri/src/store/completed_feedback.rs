//! 実行中のメモリから確認した指示だけを、完了報告の受理と同時に保存する。
//! 古い履歴の近さや会話 ID から、後で報告との対応を推測しない。
use super::{Connection, Result, Store, approval_history, params};
use crate::models::{CompletedFeedback, FileComparison};
use rusqlite::OptionalExtension;

pub(super) const SCHEMA: &str = r#"
CREATE TABLE completed_feedback (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    instruction_id INTEGER NOT NULL REFERENCES task_events(id) ON DELETE CASCADE,
    decision_id INTEGER NOT NULL REFERENCES task_events(id) ON DELETE CASCADE,
    evidence TEXT NOT NULL
);
CREATE TRIGGER clear_completed_feedback AFTER UPDATE OF status,result,executor,session_id ON tasks
WHEN OLD.status='done' AND (NEW.status<>'done' OR NEW.result IS NOT OLD.result
    OR NEW.executor IS NOT OLD.executor OR NEW.session_id IS NOT OLD.session_id)
BEGIN
    DELETE FROM completed_feedback WHERE task_id=NEW.id;
END;
"#;

// 先に全指示から最新の一件を決める。後続の通常指示が取消・未送信でも遡らない。
pub(super) const LATEST: &str = "SELECT CASE WHEN kind='instruction' AND feedback_sent=1
    AND source_approval IS NOT NULL AND steer_session=tasks.session_id THEN id END
    FROM task_events WHERE task_id=tasks.id
    AND kind IN ('instruction','pending_instruction','steering_instruction','retry_instruction',
                 'launching_instruction','missed_instruction','uncertain_instruction','withdrawn_instruction')
    ORDER BY id DESC LIMIT 1";

fn linked_ids(conn: &Connection, task: i64, status: &str) -> Result<Option<(i64, i64)>> {
    // OpenCode の tool_name は親ディレクトリにもなる。履歴に載せる長さと送信の照合は独立。
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT e.id,d.id,a.summary,d.text,e.text FROM tasks
         JOIN task_events e ON e.task_id=tasks.id AND e.id=({LATEST})
         JOIN approvals a ON a.id=e.source_approval AND a.task_id=e.task_id AND a.status='denied'
         JOIN task_events d ON d.approval_id=e.source_approval AND d.task_id=e.task_id
            AND d.approval_decision=1 AND d.kind='approval' AND d.source_approval IS NULL
         WHERE tasks.id=?1 AND tasks.status=?2 AND tasks.executor='background'
           AND tasks.session_id<>'' AND e.source_approval<>'' AND e.approval_id IS NULL
           AND e.approval_decision IS NULL AND d.id<e.id AND d.at=e.at AND d.at=a.decided_at
           AND length(a.summary)<=4096 AND length(a.requester)<=256"
    ))?;
    let mut rows = stmt.query(params![task, status])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let (Ok(summary), Ok(decision), Ok(instruction)) = (
        row.get_ref(2)?.as_str(),
        row.get_ref(3)?.as_str(),
        row.get_ref(4)?.as_str(),
    ) else {
        return Ok(None);
    };
    if approval_history::feedback_reason(summary, decision, instruction)?.is_none() {
        return Ok(None);
    }
    Ok(Some((row.get(0)?, row.get(1)?)))
}

impl Store {
    /// 同じ実行で送信したかは呼び出し側の実行枠でも照合する。
    pub(crate) fn latest_sent_feedback(&self, task: i64) -> Result<Option<i64>> {
        Ok(linked_ids(&self.conn.lock().unwrap(), task, "running")?.map(|pair| pair.0))
    }

    /// 開いていた報告に対応する不一致だけを確認する。通知やタスクの更新日時は変えない。
    pub(crate) fn acknowledge_file_difference(&self, task: i64, instruction: i64) -> Result<()> {
        const STALE: &str = "このファイルの照合結果は現在の完了報告と一致しません";
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let Some((latest, decision)) = linked_ids(&tx, task, "done")? else {
            anyhow::bail!(STALE);
        };
        anyhow::ensure!(latest == instruction, STALE);
        let ids = params![task, instruction, decision];
        let raw: Option<String> = tx.query_row(
            "SELECT evidence FROM completed_feedback WHERE task_id=?1 AND instruction_id=?2 AND decision_id=?3",
            ids,
            |row| row.get(0),
        ).optional()?;
        let Some(proof) = raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .map(sanitize)
        else {
            anyhow::bail!(STALE);
        };
        anyhow::ensure!(proof.id == instruction && proof.needs_review(), STALE);
        if !proof.reviewed {
            tx.execute(
                "UPDATE completed_feedback SET evidence=json_set(evidence, '$.reviewed', json('true'))
                 WHERE task_id=?1 AND instruction_id=?2 AND decision_id=?3",
                ids,
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn sanitize(mut proof: CompletedFeedback) -> CompletedFeedback {
    // 比較側から得たファイル名だけ。本文や申請のパスから表示名を補わない。
    proof.file_name = proof.file_name.filter(|name| {
        !matches!(name.trim(), "" | "." | "..")
            && name.chars().count() <= 255
            && !name.contains(['/', '\\', ':'])
            && !name.chars().any(char::is_control)
    });
    if proof.file_name.is_none() {
        proof.comparison = FileComparison::Unknown;
    }
    if proof.file_name.is_none() {
        proof.unresolved_read = false;
    }
    if proof.comparison == FileComparison::Unknown
        || proof.basis.as_ref().is_some_and(|b| b.line == 0)
    {
        proof.basis = None;
    }
    if let Some(basis) = &mut proof.basis {
        use crate::models::BasisVersion;
        proof.unresolved_read =
            matches!(basis.version, BasisVersion::Denial | BasisVersion::Neither);
        basis.rechecked &= !proof.unresolved_read;
    }
    proof.reviewed &= proof.needs_review();
    if proof.comparison != FileComparison::Changed
        || proof
            .first_difference
            .is_some_and(|line| line == 0 || (line as usize) > crate::file_comparison::MAX_LINES)
    {
        proof.first_difference = None;
    }
    proof
}

pub(super) fn save(conn: &Connection, task: i64, mut proof: CompletedFeedback) -> Result<()> {
    // 比較している間に指示が変わっていれば、完了報告だけを残す。
    let Some((id, decision)) = linked_ids(conn, task, "done")? else {
        return Ok(());
    };
    if proof.id == id {
        // 報告を受理しただけでは本人の確認にならない。
        proof.reviewed = false;
        conn.execute(
            "INSERT INTO completed_feedback(task_id,instruction_id,decision_id,evidence)
             VALUES(?1,?2,?3,?4)",
            params![task, id, decision, serde_json::to_string(&sanitize(proof))?],
        )?;
    }
    Ok(())
}

pub(super) fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<CompletedFeedback>> {
    let Some(raw) = row.get::<_, Option<String>>("completed_feedback")? else {
        return Ok(None);
    };
    let latest = row.get::<_, Option<i64>>("latest_feedback")?;
    Ok(serde_json::from_str::<CompletedFeedback>(&raw)
        .ok()
        .filter(|proof| Some(proof.id) == latest)
        .map(sanitize))
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use serde_json::json;

    const SESSION: &str = "opencode:bookshop";
    const MESSAGE: &str = "在庫表は変更せず、差だけ報告してください";
    const NAME: &str = "新刊の在庫.csv";
    const ROOT: &str = if cfg!(windows) {
        r"D:\bookshop"
    } else {
        "/bookshop"
    };

    fn running(store: &Store) -> Result<i64> {
        let task = store.create_task(NewTask {
            title: "新刊の在庫を照合".into(),
            ..Default::default()
        })?;
        store.update_task(
            task.id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                session_id: Some(SESSION.into()),
                ..Default::default()
            },
        )?;
        Ok(task.id)
    }

    fn denied(store: &Store, task: i64, approval: &str) -> Result<i64> {
        denied_in(store, task, approval, Path::new(ROOT))
    }

    fn denied_in(store: &Store, task: i64, approval: &str, parent: &Path) -> Result<i64> {
        let summary = "在庫表の編集";
        let file = parent.join(NAME);
        store.insert_approval(&Approval {
            id: approval.into(),
            task_id: Some(task),
            requester: "worker".into(),
            tool_name: parent.to_str().unwrap().into(),
            summary: summary.into(),
            input: json!({
                "kind":"other", "status":"pending", "title":parent, "locations":[{"path":file}],
                "rawInput":{"filepath":file,"parentDir":parent},
                "belphApproval":{"source":"opencode","action":"file","intent":"edit","target":file}
            }),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        })?;
        let instruction = format!(
            "却下した操作を再実行しないでください。対象の要約（データ）={}。本人からの却下理由・指示：{MESSAGE}",
            json!(summary)
        );
        store.decide_approval_with_details(
            approval,
            ApprovalStatus::Denied,
            Some(&instruction),
            Some(MESSAGE),
            false,
        )?;
        Ok(store.list_events(task, 1)?.last().unwrap().id)
    }

    #[test]
    fn differing_line_belongs_only_to_a_measured_change() {
        use super::sanitize;
        let mut proof = done(1).completed_feedback.unwrap();
        proof.first_difference = Some(17);
        assert_eq!(sanitize(proof.clone()).first_difference, None);
        proof.comparison = FileComparison::Changed;
        assert_eq!(sanitize(proof.clone()).first_difference, Some(17));
        proof.first_difference = Some(4097);
        assert_eq!(sanitize(proof.clone()).first_difference, None);
        proof.first_difference = Some(1);
        proof.file_name = None;
        assert_eq!(sanitize(proof).first_difference, None);
    }

    #[test]
    fn long_opencode_parent_path_does_not_hide_the_completion_comparison() -> Result<()> {
        let store = Store::open_in_memory()?;
        let mut parent = PathBuf::from(ROOT);
        for _ in 0..20 {
            parent.push("inventory-history");
        }
        assert!(parent.to_str().unwrap().chars().count() > 256);
        for comparison in [FileComparison::Same, FileComparison::Unknown] {
            let task = running(&store)?;
            let id = denied_in(&store, task, &format!("edit-{task}"), &parent)?;
            assert_eq!(store.claim_steer(task, SESSION)?.unwrap().0, id);
            assert!(store.confirm_steer_receipt(task, id, SESSION, true)?);
            assert_eq!(store.latest_sent_feedback(task)?, Some(id));
            let mut patch = done(id);
            patch.completed_feedback.as_mut().unwrap().comparison = comparison;
            let expected = patch.completed_feedback.clone();
            store.update_task(task, patch)?;
            assert_eq!(card(&store, task).completed_feedback, expected);
            let events = store.display_events(task, 1)?;
            assert!(events.iter().all(|e| e.approval.is_none()));
            assert!(
                events
                    .iter()
                    .any(|e| e.id == id && e.feedback_sent && e.text == MESSAGE)
            );
        }
        Ok(())
    }

    fn sent(store: &Store, task: i64, approval: &str) -> Result<i64> {
        let id = denied(store, task, approval)?;
        let (claimed, message) = store.claim_steer(task, SESSION)?.unwrap();
        assert_eq!(claimed, id);
        assert_eq!(message.source_approval.as_deref(), Some(approval));
        assert_eq!(store.latest_sent_feedback(task)?, None);
        assert!(store.confirm_steer_receipt(task, id, SESSION, true)?);
        assert_eq!(store.latest_sent_feedback(task)?, Some(id));
        Ok(id)
    }

    fn done(id: i64) -> TaskPatch {
        TaskPatch {
            worker_report: true,
            status: Some(TaskStatus::Done),
            result: Some("差は3冊です".into()),
            completed_feedback: Some(CompletedFeedback {
                id,
                basis: None,
                unresolved_read: false,
                comparison: FileComparison::Same,
                reviewed: false,
                first_difference: None,
                file_name: Some(NAME.into()),
            }),
            ..Default::default()
        }
    }

    fn card(store: &Store, task: i64) -> BoardTask {
        store
            .board_cards()
            .unwrap()
            .into_iter()
            .find(|c| c.task.id == task)
            .unwrap()
    }

    fn changed(id: i64) -> TaskPatch {
        let mut patch = done(id);
        let proof = patch.completed_feedback.as_mut().unwrap();
        proof.comparison = FileComparison::Changed;
        proof.first_difference = Some(17);
        patch
    }

    #[test]
    fn only_explicit_review_clears_the_exact_difference_across_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("shop.db");
        let store = Store::open(&path)?;
        let task = running(&store)?;
        let earlier = sent(&store, task, "earlier")?;
        let id = sent(&store, task, "current")?;
        let other = running(&store)?;
        let unrelated = sent(&store, other, "different")?;
        let mut patch = changed(id);
        patch.completed_feedback.as_mut().unwrap().reviewed = true;
        store.update_task(task, patch)?;
        store.update_task(other, changed(unrelated))?;
        let digest = card(&store, other).status_digest.unwrap();
        store.acknowledge_changes(&[digest.through], &[])?;
        drop(store);
        let store = Store::open(&path)?;
        assert!(card(&store, other).status_digest.is_none());
        assert!(!card(&store, other).completed_feedback.unwrap().reviewed);
        assert!(store.acknowledge_file_difference(task, earlier).is_err());
        assert!(store.acknowledge_file_difference(task, unrelated).is_err());
        assert!(store.acknowledge_file_difference(other, id).is_err());
        let mut expected = json!(card(&store, task));
        assert!(expected["completedFeedback"].get("reviewed").is_none());
        assert!(expected["statusDigest"].is_object());
        expected["completedFeedback"]["reviewed"] = json!(true);
        for _ in 0..2 {
            store.acknowledge_file_difference(task, id)?;
            assert_eq!(json!(card(&store, task)), expected);
        }
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!(json!(card(&store, task)), expected);
        assert!(!card(&store, other).completed_feedback.unwrap().reviewed);
        assert!(
            json!(store.get_task(task)?)
                .get("completedFeedback")
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn an_unresolved_read_survives_reopen_even_when_the_file_returned_to_its_original_contents()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("books.db");
        let store = Store::open(&path)?;
        let task = running(&store)?;
        let id = sent(&store, task, "reverted")?;
        let mut patch = done(id);
        let proof = patch.completed_feedback.as_mut().unwrap();
        proof.unresolved_read = true;
        proof.basis = Some(crate::models::ReportBasis {
            line: 6,
            version: crate::models::BasisVersion::Neither,
            rechecked: false,
        });
        store.update_task(task, patch)?;
        let old_at = (chrono::Local::now() - chrono::Duration::days(8)).to_rfc3339();
        store.conn.lock().unwrap().execute(
            "UPDATE tasks SET updated_at=?1 WHERE id=?2",
            params![old_at, task],
        )?;
        drop(store);
        let store = Store::open(&path)?;
        let proof = card(&store, task).completed_feedback.unwrap();
        assert!(proof.needs_review() && !proof.reviewed);
        assert_eq!(proof.comparison, FileComparison::Same);
        assert_eq!(json!(proof.basis), json!({"line":6,"version":"neither"}));
        store.acknowledge_file_difference(task, id)?;
        assert!(store.board_cards()?.is_empty());
        Ok(())
    }

    #[test]
    fn an_unreviewed_difference_outlives_the_closed_lane_window() -> Result<()> {
        let store = Store::open_in_memory()?;
        let task = running(&store)?;
        let id = sent(&store, task, "difference")?;
        store.update_task(task, changed(id))?;
        let old_at = (chrono::Local::now() - chrono::Duration::days(8)).to_rfc3339();
        store.conn.lock().unwrap().execute(
            "UPDATE tasks SET updated_at=?1 WHERE id=?2",
            params![old_at, task],
        )?;
        assert!(!card(&store, task).completed_feedback.unwrap().reviewed);
        store.acknowledge_file_difference(task, id)?;
        assert!(store.board_cards()?.is_empty());
        assert_eq!(store.get_task(task)?.unwrap().updated_at, old_at);
        store.acknowledge_file_difference(task, id)?;
        Ok(())
    }

    #[test]
    fn cannot_review_missing_unmeasured_replaced_or_stale_results() -> Result<()> {
        let store = Store::open_in_memory()?;
        let task = running(&store)?;
        let id = sent(&store, task, "first")?;
        assert!(store.acknowledge_file_difference(task, id).is_err());
        store.update_task(task, changed(id))?;
        store.update_task(
            task,
            TaskPatch {
                result: Some("別の完了報告".into()),
                ..Default::default()
            },
        )?;
        assert!(store.acknowledge_file_difference(task, id).is_err());
        store.update_task(
            task,
            TaskPatch {
                status: Some(TaskStatus::Running),
                ..Default::default()
            },
        )?;
        let next = sent(&store, task, "new")?;
        store.update_task(task, changed(next))?;
        assert!(store.acknowledge_file_difference(task, id).is_err());
        assert!(!card(&store, task).completed_feedback.unwrap().reviewed);
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE task_events SET text='別の指示' WHERE id=?1", [next])?;
        assert!(store.acknowledge_file_difference(task, next).is_err());
        for comparison in [FileComparison::Same, FileComparison::Unknown] {
            let other = running(&store)?;
            let same = sent(&store, other, &format!("other-{other}"))?;
            let mut patch = done(same);
            patch.completed_feedback.as_mut().unwrap().comparison = comparison;
            store.update_task(other, patch)?;
            assert!(store.acknowledge_file_difference(other, same).is_err());
            assert!(!card(&store, other).completed_feedback.unwrap().reviewed);
        }
        Ok(())
    }

    #[test]
    fn completion_keeps_its_exact_decision_across_reopen_and_long_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("shop.db");
        let store = Store::open(&path)?;
        let task = running(&store)?;
        let first = sent(&store, task, "first")?;
        let id = sent(&store, task, "second")?;
        let completed = store.update_task(task, done(id))?;
        assert!(json!(completed).get("completedFeedback").is_none());
        assert!(json!(done(id)).get("completedFeedback").is_none());
        for _ in 0..220 {
            store.add_event(task, "tool", "入荷日の照合")?;
        }
        for _ in 0..18 {
            store.add_event(task, "brief", "件数")?;
        }
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!(
            json!(card(&store, task))["completedFeedback"],
            json!({
                "id":id, "fileName":NAME, "comparison":"same"
            })
        );
        let events = store.display_events(task, 1)?;
        assert!(!events.iter().any(|e| e.id == first));
        let decision = events
            .iter()
            .find(|e| e.approval_decision == Some(true))
            .unwrap();
        assert_eq!(decision.approval.as_ref().unwrap().id, "second");
        let instruction = events.iter().find(|e| e.id == id).unwrap();
        assert!(
            instruction.feedback_sent
                && instruction.is_approval_feedback
                && instruction.text == MESSAGE
        );
        assert!(
            !store
                .events_with_replies(task, 1, true)?
                .iter()
                .any(|e| e.id == id || e.id == decision.id)
        );
        store.update_task(
            task,
            TaskPatch {
                status: Some(TaskStatus::Running),
                ..Default::default()
            },
        )?;
        store.update_task(
            task,
            TaskPatch {
                status: Some(TaskStatus::Done),
                ..Default::default()
            },
        )?;
        assert!(card(&store, task).completed_feedback.is_none());
        Ok(())
    }

    #[test]
    fn pending_and_withdrawn_instructions_supersede_the_last_sent_decision() -> Result<()> {
        for ordinary in [false, true] {
            let store = Store::open_in_memory()?;
            let task = running(&store)?;
            let id = sent(&store, task, "first")?;
            let later = if ordinary {
                store.queue_instruction(task, MESSAGE)?;
                store.list_events(task, 1)?.last().unwrap().id
            } else {
                denied(&store, task, "next")?
            };
            assert_eq!(store.latest_sent_feedback(task)?, None);
            assert!(store.update_task(task, done(id)).is_err());
            assert!(card(&store, task).completed_feedback.is_none());
            store.withdraw_instruction(task, later)?;
            store.update_task(task, done(id))?;
            assert!(card(&store, task).completed_feedback.is_none());
        }
        Ok(())
    }

    #[test]
    fn same_text_or_session_is_not_proof_and_a_path_cannot_become_a_display_name() -> Result<()> {
        let store = Store::open_in_memory()?;
        let a = running(&store)?;
        let b = running(&store)?;
        let first = sent(&store, a, "one")?;
        let second = sent(&store, b, "two")?;
        store.update_task(a, done(second))?;
        assert!(card(&store, a).completed_feedback.is_none());
        assert_ne!(first, second);
        let mut patch = done(second);
        patch.completed_feedback.as_mut().unwrap().file_name =
            Some("/bookshop/新刊の在庫.csv".into());
        store.update_task(b, patch)?;
        assert_eq!(
            json!(card(&store, b))["completedFeedback"],
            json!({"id":second, "comparison":"unknown"})
        );
        store.update_task(
            b,
            TaskPatch {
                result: Some("再照合しました".into()),
                ..Default::default()
            },
        )?;
        assert!(card(&store, b).completed_feedback.is_none());
        Ok(())
    }

    #[test]
    fn mismatched_denial_or_session_cannot_supply_proof() -> Result<()> {
        for mismatch in [false, true] {
            let store = Store::open_in_memory()?;
            let task = running(&store)?;
            let id = sent(&store, task, "one")?;
            if mismatch {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute("UPDATE task_events SET text='他の本文' WHERE id=?1", [id])?;
            } else {
                store.update_task(
                    task,
                    TaskPatch {
                        session_id: Some("opencode:orders".into()),
                        ..Default::default()
                    },
                )?;
            }
            assert_eq!(store.latest_sent_feedback(task)?, None);
            store.update_task(task, done(id))?;
            assert!(card(&store, task).completed_feedback.is_none());
        }
        Ok(())
    }
}

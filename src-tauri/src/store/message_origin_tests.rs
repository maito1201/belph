use super::*;
use crate::orchestrator::{MessageTarget, message_to_target};
use crate::runner::RunControl;
use serde_json::json;

const SESSION: &str = "opencode:bookshop";

fn test_core(path: &Path) -> crate::state::SharedCore {
    crate::state::Core::new(
        Store::open(path).unwrap(),
        std::sync::Arc::new(crate::events::RecordingSink::default()),
        crate::env::ClaudeEnv::for_tests(),
        path.parent().unwrap().to_owned(),
    )
}

fn running(s: &Store, title: &str) -> i64 {
    let id = s
        .create_task(NewTask { title: title.into(), executor: Some(Executor::Background), plan: Some(vec![]), ..Default::default() })
        .unwrap()
        .id;
    s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), session_id: Some(SESSION.into()), ..Default::default() }).unwrap();
    id
}

fn card(s: &Store, id: i64) -> BoardTask {
    s.board_cards().unwrap().into_iter().find(|c| c.task.id == id).unwrap()
}

fn missed(s: &Store, id: i64, message: &str) -> i64 {
    s.queue_instruction(id, message).unwrap();
    let event = card(s, id).instruction_queue[0].id;
    s.update_task(id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
    s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
    assert!(card(s, id).missed_instructions.contains(&event));
    event
}

fn reply(s: &Store, id: i64, text: &str) -> i64 {
    s.queue_instruction(id, "在庫は何冊ですか").unwrap();
    assert_eq!(s.take_instructions(id).unwrap(), ["在庫は何冊ですか"]);
    s.update_task(
        id,
        TaskPatch {
            worker_report: true,
            brief: Some(ReportBrief { reported_at: now_rfc3339(), reply: Some(text.into()), ..Default::default() }),
            ..Default::default()
        },
    )
    .unwrap();
    card(s, id).unread_replies.unwrap().last_id
}

fn restored(event: i64) -> MessageOrigin {
    MessageOrigin { restored_from: Some(event), ..Default::default() }
}

#[tokio::test]
async fn edited_resend_checks_the_active_run_and_only_resolves_the_selected_notification() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("books.db");
    let core = test_core(&path);
    let s = &core.store;
    let id = running(s, "書店の棚卸し");
    let original = missed(s, id, "西側の在庫を集計");
    let other = missed(s, id, "東側も集計");
    let target = |run| {
        serde_json::from_value::<MessageTarget>(json!({
            "status":"running", "executor":"background", "sessionId":SESSION,
            "activeRun":run, "restoredFrom":original
        }))
        .unwrap()
    };
    let edited = "西側は文庫だけ集計してください";
    let send = |run| message_to_target(&core, id, edited.into(), target(run), None, None);
    let old = core.runs.try_register_task(id, RunControl::new()).unwrap();
    core.runs.unregister_task(id, old);
    let next = core.runs.try_register_task(id, RunControl::new()).unwrap();
    assert!(send(old).await.is_err(), "同じ会話でも交代前の送信先は無効");
    assert_eq!(card(s, id).missed_instructions, [original, other]);
    assert!(card(s, id).instruction_queue.is_empty());

    send(next).await.unwrap();
    assert_eq!(card(s, id).missed_instructions, [other]);
    assert!(send(next).await.is_err(), "同じ下書きを二重送信しない");
    assert_eq!(card(s, id).instruction_queue.len(), 1);
    let (replacement, message) = s.claim_steer(id, SESSION).unwrap().unwrap();
    assert_ne!(replacement, original);
    assert_eq!(message.text, edited);
    s.finish_steer(id, replacement, Some(true)).unwrap();
    assert_eq!(s.pending_reply_ids(id).unwrap(), [replacement]);
    core.runs.unregister_task(id, next);
    drop(core);

    let reopened = Store::open(&path).unwrap();
    assert_eq!(card(&reopened, id).missed_instructions, [other]);
    assert!(reopened.check_message_origin(id, restored(original)).is_err());
    let history = reopened.list_events(id, 50).unwrap();
    assert!(history.iter().any(|e| e.id == original && e.kind == "missed_instruction" && e.text == "西側の在庫を集計"));
    assert!(history.iter().any(|e| e.id == replacement && e.kind == "instruction" && e.text == edited && e.awaiting_reply));
}

#[tokio::test]
async fn launch_failure_and_stale_answer_preserve_the_draft_until_an_answer_is_registered() {
    let dir = tempfile::tempdir().unwrap();
    let core = test_core(&dir.path().join("books.db"));
    let s = &core.store;
    let id = s.create_task(NewTask { title: "書棚の整理".into(), executor: Some(Executor::Background), ..Default::default() }).unwrap().id;
    s.update_task(id, TaskPatch { status: Some(TaskStatus::Running), session_id: Some(SESSION.into()), ..Default::default() }).unwrap();
    let original = missed(s, id, "西側の棚を対象に");
    let quoted = reply(s, id, "西側には文庫と新書があります");
    let target: MessageTarget = serde_json::from_value(json!({
        "status":"needs_you", "executor":"background", "sessionId":SESSION,
        "restoredFrom":original, "quotedReplyId":quoted
    }))
    .unwrap();
    let ask = |question: &str| {
        s.update_task(id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(question.into()), ..Default::default() }).unwrap()
    };
    let first = "対象の棚はどこですか";
    let edited = "西側の文庫だけ確認";
    ask(first);
    let failed = message_to_target(&core, id, edited.into(), target.clone(), Some(first), None).await.unwrap_err();
    assert!(failed.to_string().contains(crate::env::CLAUDE_NOT_FOUND), "{failed}");
    assert_eq!(card(s, id).missed_instructions, [original]);
    assert_eq!(card(s, id).unread_replies.unwrap().ids, [quoted]);
    let question = crate::prompts::plan_failed("どの棚から始めますか");
    ask(&question);
    assert!(message_to_target(&core, id, edited.into(), target.clone(), Some(first), None).await.is_err());
    assert_eq!(card(s, id).missed_instructions, [original]);
    assert_eq!(card(s, id).unread_replies.unwrap().ids, [quoted]);
    // 計画役に返す場合は実行中のキューを通らない。回答が保存されたときだけ通知を解決する。
    message_to_target(&core, id, edited.into(), target, Some(&question), None).await.unwrap();
    let after = card(s, id);
    assert_eq!(after.task.status, TaskStatus::Todo);
    assert_eq!(after.task.detail.matches(edited).count(), 1);
    assert!(after.missed_instructions.is_empty() && after.unread_replies.is_none());
    assert!(
        s.update_task(id, TaskPatch { message_origin: restored(original), status: Some(TaskStatus::Running), ..Default::default() })
            .is_err()
    );
    assert_eq!(card(s, id).task.status, TaskStatus::Todo);
}

#[test]
fn quoting_the_middle_reply_preserves_both_unread_neighbors_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("books.db");
    let s = Store::open(&path).unwrap();
    let id = running(&s, "書店の集計");
    let first = reply(&s, id, "文庫は3冊です");
    let middle = reply(&s, id, "雑誌は2冊です");
    let last = reply(&s, id, "新書は4冊です");
    assert_eq!(card(&s, id).unread_replies.unwrap().ids, [first, middle, last]);
    let quote: MessageOrigin = serde_json::from_value(json!({"quotedReplyId":middle})).unwrap();
    let task = s.get_task(id).unwrap().unwrap();
    s.queue_message(&task, "雑誌の内訳を教えて", None, None, quote).unwrap();
    assert_eq!(s.take_instructions(id).unwrap(), ["雑誌の内訳を教えて"]);
    drop(s);
    let reopened = Store::open(&path).unwrap();
    let unread = card(&reopened, id).unread_replies.unwrap();
    assert_eq!((unread.count, unread.first_id, unread.last_id), (2, first, last));
    assert_eq!(unread.ids, [first, last]);
    assert_eq!(unread.preview, "新書は4冊です");
    let events = reopened.list_events(id, 50).unwrap();
    assert!(events.iter().any(|e| e.id == middle && e.kind == "worker_reply" && e.text == "雑誌は2冊です"));
    assert!(events.iter().any(|e| e.reply_event_id == Some(middle)));
}

#[test]
fn session_change_and_failure_after_origin_resolution_roll_back_both_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("books.db")).unwrap();
    let id = running(&s, "棚卸し");
    let original = missed(&s, id, "在庫を確認");
    let quoted = reply(&s, id, "3冊です");
    let origin = MessageOrigin { restored_from: Some(original), quoted_reply_id: Some(quoted) };
    let stale = s.get_task(id).unwrap().unwrap();
    let current = s.update_task(id, TaskPatch { session_id: Some("opencode:next".into()), ..Default::default() }).unwrap();
    let unchanged = || {
        let item = card(&s, id);
        assert_eq!(item.task.updated_at, current.updated_at);
        assert_eq!(item.missed_instructions, [original]);
        assert_eq!(item.unread_replies.unwrap().ids, [quoted]);
        assert!(item.instruction_queue.is_empty());
    };
    assert!(s.queue_message(&stale, "文庫だけ確認", None, None, origin).is_err());
    unchanged();
    // 実際の INSERT だけを失敗させ、通知を解決した後でも取引ごと戻ることを確かめる。
    s.conn
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_queue BEFORE INSERT ON task_events WHEN NEW.kind='pending_instruction'
         BEGIN SELECT RAISE(ABORT,'test queue failure'); END;",
        )
        .unwrap();
    let error = s.queue_message(&current, "文庫だけ確認", None, None, origin).unwrap_err();
    assert!(error.to_string().contains("test queue failure"), "{error}");
    unchanged();
}

#[test]
fn uncertain_feedback_and_foreign_events_cannot_be_restored_or_clear_other_messages() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("books.db")).unwrap();
    let id = running(&s, "在庫の照合");
    let other = running(&s, "注文の照合");
    let foreign = missed(&s, other, "返品数を確認");
    let foreign_reply = reply(&s, other, "返品はありません");
    let original = missed(&s, id, "棚の冊数を確認");
    let quoted = reply(&s, id, "文庫が3冊です");
    s.queue_instruction(id, "新書も確認").unwrap();
    let (uncertain, _) = s.claim_steer(id, SESSION).unwrap().unwrap();
    s.finish_steer(id, uncertain, None).unwrap();
    s.insert_approval(&Approval {
        id: "books".into(),
        task_id: Some(id),
        requester: "worker".into(),
        tool_name: "Read".into(),
        input: json!({}),
        summary: "台帳の閲覧".into(),
        status: ApprovalStatus::Pending,
        created_at: now_rfc3339(),
        decided_at: None,
    })
    .unwrap();
    s.decide_approval("books", ApprovalStatus::Denied, Some("台帳は対象外です")).unwrap();
    let (feedback, message) = s.claim_steer(id, SESSION).unwrap().unwrap();
    assert!(message.is_approval_feedback);
    s.finish_steer(id, feedback, Some(false)).unwrap();
    let task = s.get_task(id).unwrap().unwrap();
    for invalid in [
        restored(uncertain),
        restored(feedback),
        restored(foreign),
        restored(quoted),
        MessageOrigin { restored_from: Some(original), quoted_reply_id: Some(foreign_reply) },
        MessageOrigin { restored_from: Some(foreign), quoted_reply_id: Some(quoted) },
        MessageOrigin { restored_from: None, quoted_reply_id: Some(original) },
    ] {
        assert!(s.check_message_origin(id, invalid).is_err());
        assert!(s.queue_message(&task, "在庫を確認", None, None, invalid).is_err());
        assert!(s.update_task(id, TaskPatch { status: Some(TaskStatus::Blocked), message_origin: invalid, ..Default::default() }).is_err());
    }
    let same = card(&s, id);
    assert_eq!(same.task.status, TaskStatus::Running);
    assert_eq!(same.missed_instructions, [original, feedback]);
    assert_eq!(same.uncertain_instructions, [uncertain]);
    assert_eq!(same.unread_replies.unwrap().ids, [quoted]);
    assert!(same.instruction_queue.is_empty());
    assert_eq!(card(&s, other).missed_instructions, [foreign]);
    assert_eq!(card(&s, other).unread_replies.unwrap().ids, [foreign_reply]);
}

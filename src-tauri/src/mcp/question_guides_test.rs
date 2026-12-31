//! 追加指示が届いたら、回答の作成に入る前に指定された手順を読めること。
use super::*;
use crate::models::{SettingsPatch, TaskPatch};
use anyhow::Context;

fn fixture(session: &str) -> Result<(tempfile::TempDir, SharedCore, i64)> {
    let dir = tempfile::tempdir()?;
    let core = crate::state::testing::core_with_fake_claude(dir.path(), "");
    let root = dir.path().join("pstack");
    for name in ["poteto-mode", "why", "blast-radius", "ketchup"] {
        let path = root.join("skills").join(name);
        std::fs::create_dir_all(&path)?;
        std::fs::write(path.join("SKILL.md"), format!("orders-{name}"))?;
    }
    let plugins = dir.path().join(".claude/plugins");
    std::fs::create_dir_all(&plugins)?;
    std::fs::write(
        plugins.join("installed_plugins.json"),
        json!({"plugins":{"pstack@cursor-plugins":[{"installPath":root}]}}).to_string(),
    )?;
    core.store.update_settings(SettingsPatch {
        pstack: Some(true),
        ..Default::default()
    })?;
    let id = core
        .store
        .create_task(NewTask {
            title: "注文一覧".into(),
            plan: Some(vec![]),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            pstack_active: Some(true),
            pstack_via_mcp: true,
            session_id: Some(session.into()),
            ..Default::default()
        },
    )?;
    core.runs
        .try_register_task(id, crate::runner::RunControl::new())
        .unwrap();
    Ok((dir, core, id))
}

async fn steer(core: &SharedCore, id: i64, name: &str, session: &str) -> Result<i64> {
    orchestrator::message_task(
        core,
        id,
        "注文数を確認".into(),
        TaskStatus::Running,
        None,
        Some(name),
    )
    .await?;
    let (event, _) = core.store.claim_steer(id, session)?.unwrap();
    Ok(event)
}

#[tokio::test]
async fn receipt_alone_supplies_the_requested_guide_without_marking_an_answer() -> Result<()> {
    let (_dir, core, id) = fixture("opencode:orders")?;
    let event = steer(&core, id, "why", "opencode:orders").await?;
    core.store.finish_steer(id, event, None)?;
    let report = |args| test_call(&core, McpScope::Task(id), "report", args);
    let receipt = json!({"state":"running","status_line":"注文数を確認中",
        "received_instruction_id":event});
    let (_, before) = report(json!({"state":"running","status_line":"照合中"})).await;
    assert!(before.get("questionGuides").is_none());
    let (_, received) = report(receipt.clone()).await;
    assert_eq!(received["questionGuides"][0]["instructions"], "orders-why");
    assert_eq!(received["awaitingInstructions"][0]["id"], event);
    let (_, again) = report(receipt).await;
    assert!(again.get("questionGuides").is_none());
    assert_eq!(core.store.pending_reply_ids(id)?, [event]);
    assert!(core.board_cards()?[0].pending_progress.is_empty());
    Ok(())
}

#[tokio::test]
async fn progress_delivers_only_the_acknowledged_guide_before_the_first_reply() -> Result<()> {
    let (_dir, core, id) = fixture("opencode:orders")?;
    let first = steer(&core, id, "why", "opencode:orders").await?;
    core.store.finish_steer(id, first, None)?;
    let second = steer(&core, id, "blast-radius", "opencode:orders").await?;
    core.store.finish_steer(id, second, Some(true))?;
    let report = |args| test_call(&core, McpScope::Task(id), "report", args);
    let (err, progress) = report(
        json!({"state":"running","status_line":"確認中","received_instruction_id":first,
        "reply_progress":"注文を照合中","reply_to_ids":[first]}),
    )
    .await;
    assert!(!err && progress["status"] == "running", "{progress}");
    let guides = progress["questionGuides"]
        .as_array()
        .context("途中経過の時点で手順が渡っていない")?;
    assert_eq!(guides.len(), 1);
    assert_eq!(guides[0]["instructions"], "orders-why");
    let pending = progress["awaitingInstructions"].as_array().unwrap();
    assert!(
        pending
            .iter()
            .any(|q| q["id"] == first && q["requestedGuide"] == "why")
    );
    assert!(
        pending
            .iter()
            .any(|q| q["id"] == second && q["requestedGuide"] == "blast-radius")
    );
    assert_eq!(core.store.awaiting_replies(id)?, 2);
    assert!(core.board_cards()?[0].unread_replies.is_none());
    let (_, reply) = report(json!({"state":"running","status_line":"注文数を確認",
        "reply":"注文は3件","reply_to_ids":[first]}))
    .await;
    assert_eq!(reply["status"], "running", "{reply}");
    assert!(reply.get("questionGuides").is_none());
    assert_eq!(core.store.pending_reply_ids(id)?, [second]);
    let (_, review) = report(json!({"state":"running","status_line":"注文の影響を確認",
        "reply":"3件に影響","reply_to_ids":[second]}))
    .await;
    assert_eq!(review["reportAccepted"], false);
    assert_eq!(review["questionGuides"][0]["name"], "blast-radius");
    assert_eq!(core.store.pending_reply_ids(id)?, [second]);
    Ok(())
}

#[tokio::test]
async fn get_task_delivers_a_received_guide_once_to_its_own_worker_only() -> Result<()> {
    let (_dir, core, id) = fixture("codex:orders")?;
    let event = steer(&core, id, "why", "codex:orders").await?;
    let own = || test_call(&core, McpScope::Task(id), "get_task", json!({}));
    let (_, pending) = own().await;
    assert!(pending.get("questionGuides").is_none());
    core.store.finish_steer(id, event, Some(true))?;
    let other = core
        .store
        .create_task(NewTask {
            title: "書棚".into(),
            ..Default::default()
        })?
        .id;
    let (_, foreign) = test_call(&core, McpScope::Task(other), "get_task", json!({"id":id})).await;
    assert!(foreign.get("questionGuides").is_none());
    let (_, first) = own().await;
    assert_eq!(
        first["questionGuides"][0]["instructions"], "orders-why",
        "{first}"
    );
    let (_, again) = own().await;
    assert!(again.get("questionGuides").is_none());
    let (_, reply) = test_call(
        &core,
        McpScope::Task(id),
        "report",
        json!({
        "state":"running","status_line":"注文を照合","reply":"注文は3件","reply_to_ids":[event]}),
    )
    .await;
    assert_eq!(reply["status"], "running", "{reply}");
    let events = core.store.list_events(id, 30)?;
    let question = events.iter().find(|e| e.id == event).unwrap();
    assert!(question.guide_event_id.is_some() && question.reply_event_id.is_some());
    assert!(!events.iter().any(|e| e.text.contains("orders-why")));
    Ok(())
}

#[tokio::test]
async fn missing_answer_and_missing_guide_are_returned_in_the_same_review() -> Result<()> {
    let (_dir, core, id) = fixture("codex:orders")?;
    let event = steer(&core, id, "ketchup", "codex:orders").await?;
    core.store.finish_steer(id, event, Some(true))?;
    let report = |args| test_call(&core, McpScope::Task(id), "report", args);
    let (_, progress) =
        report(json!({"state":"running","status_line":"確認中","received_instruction_id":event+1}))
            .await;
    assert!(progress.get("questionGuides").is_none());
    let mut done = json!({"state":"done","status_line":"注文を照合","result":"注文は3件",
        "verification":[{"method":"件数を照合","outcome":"passed","observation":"3件で一致"}]});
    let (_, review) = report(done.clone()).await;
    assert_eq!(review["reportAccepted"], false);
    assert_eq!(review["awaitingInstructions"][0]["id"], event);
    assert_eq!(
        review["questionGuides"][0]["instructions"], "orders-ketchup",
        "{review}"
    );
    done["reply_to_ids"] = json!([event]);
    done["reply"] = json!("注文は3件です");
    done["verification"][0]["guide"] = json!("ketchup");
    let (_, finish) = report(done).await;
    assert_eq!(finish["status"], "done", "{finish}");
    assert_eq!(core.store.awaiting_replies(id)?, 0);
    Ok(())
}

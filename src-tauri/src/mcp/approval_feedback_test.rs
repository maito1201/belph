//! 却下そのものは伝え、別便の指示が履歴から先に届くことを防ぐ。
use super::*;
use crate::{approvals::Source, state::testing::core_with_sink};

async fn deny(core: &SharedCore, id: i64, reason: &str) -> Result<i64> {
    let input = json!({"changes":[{"path":"books.csv"}]});
    let (answer, ()) = tokio::join!(biased;
        core.approvals.request_rpc(core, "worker", Some(id), "Edit",
            (Source::CodexChange, input, None), None),
        async {
            let a = core.store.pending_approvals().unwrap().pop().unwrap();
            core.approvals.decide(core, &a.id, false, Some(reason.into())).unwrap();
        }
    );
    assert!(!answer?.allow);
    let row = core.store.list_events(id, 1)?.pop().unwrap();
    assert!(row.is_approval_feedback && row.kind == "pending_instruction");
    Ok(row.id)
}

#[tokio::test]
async fn get_task_keeps_undelivered_feedback_out_of_the_approval_copy() -> Result<()> {
    let (core, _) = core_with_sink();
    let s = &core.store;
    let id = s
        .create_task(NewTask {
            title: "入荷数の照合".into(),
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
    let other = s
        .create_task(NewTask {
            title: "週報の作成".into(),
            ..Default::default()
        })?
        .id;

    // MCP が判断と一緒に直接返した理由は、別の申請の送信待ちで隠さない。
    let ((error, reply), ()) = tokio::join!(biased;
        test_call(&core, McpScope::Task(id), "approve", json!({
            "tool_name":"Edit","input":{"file_path":"books.csv"}
        })),
        async {
            let a = s.pending_approvals().unwrap().pop().unwrap();
            core.approvals.decide(&core, &a.id, false, Some("入荷前です".into())).unwrap();
        }
    );
    assert!(!error);
    assert_eq!(reply["message"], "入荷前です");

    let first = deny(&core, id, "差だけ報告").await?;
    let second = deny(&core, id, "返品も照合").await?;
    let read = |scope| test_call(&core, scope, "get_task", json!({"id":id}));
    for scope in [
        McpScope::Task(id),
        McpScope::Task(other),
        McpScope::Secretary,
        McpScope::Desktop,
    ] {
        let (error, body) = read(scope).await;
        assert!(!error, "{body}");
        let events = body["events"].as_array().unwrap();
        assert_eq!(events.iter().filter(|e| e["text"] == "却下").count(), 2);
        assert!(events.iter().any(|e| e["text"] == "却下: 入荷前です"));
        assert!(!body.to_string().contains("差だけ報告"));
        assert!(!body.to_string().contains("返品も照合"));
    }
    s.withdraw_instruction(id, second)?;
    let (event, _) = s.claim_steer(id, "codex:books")?.unwrap();
    assert_eq!(event, first);
    let (_, sending) = read(McpScope::Task(id)).await;
    assert!(!sending.to_string().contains("差だけ報告"));
    assert!(!sending.to_string().contains("返品も照合"));
    s.finish_steer(id, first, Some(true))?;
    let (_, sent) = read(McpScope::Task(id)).await;
    assert!(
        sent["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == first
                && e["kind"] == "instruction"
                && e["text"].as_str().unwrap().contains("差だけ報告"))
    );
    assert!(!sent.to_string().contains("返品も照合"));

    for (reason, accepted) in [("予約数も確認", Some(false)), ("倉庫別に集計", None)] {
        let event = deny(&core, id, reason).await?;
        assert_eq!(s.claim_steer(id, "codex:books")?.unwrap().0, event);
        s.finish_steer(id, event, accepted)?;
        s.acknowledge_delivery_issue(id, event)?;
        let (error, body) = read(McpScope::Task(other)).await;
        assert!(!error && !body.to_string().contains(reason), "{body}");
    }
    let personal = s.display_events(id, 100)?;
    assert!(
        personal
            .iter()
            .any(|e| e.id == second && e.kind == "withdrawn_instruction" && e.text == "返品も照合")
    );
    assert!(
        personal
            .iter()
            .any(|e| e.approval_decision == Some(true) && e.text == "却下: 返品も照合")
    );
    Ok(())
}

const SESSION: &str = "opencode:books";

fn worker(core: &SharedCore, title: &str) -> Result<(i64, Connection)> {
    let id = core
        .store
        .create_task(NewTask {
            title: title.into(),
            plan: Some(vec![]),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            session_id: Some(SESSION.into()),
            ..Default::default()
        },
    )?;
    let control = crate::runner::RunControl::new();
    core.runs.try_register_task(id, control.clone()).unwrap();
    Ok((
        id,
        Connection {
            scope: McpScope::Task(id),
            generation: Some(control.generation()),
        },
    ))
}

fn markers(core: &SharedCore, id: i64) -> (Option<i64>, Option<i64>) {
    let card = core
        .board_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.task.id == id)
        .unwrap();
    let serialized = json!(card);
    assert!(serialized.get("latestFeedback").is_none());
    assert_eq!(
        serialized.get("sentFeedbackId"),
        card.sent_feedback_id.map(|v| json!(v)).as_ref()
    );
    assert_eq!(
        serialized.get("previousFeedbackId"),
        card.previous_feedback_id.map(|v| json!(v)).as_ref()
    );
    assert!(card.sent_feedback_id.is_none() || card.previous_feedback_id.is_none());
    (card.sent_feedback_id, card.previous_feedback_id)
}

fn sent(core: &SharedCore, id: i64) -> Option<i64> {
    markers(core, id).0
}

fn history(core: &SharedCore, id: i64) -> Vec<i64> {
    let mut ids = vec![];
    for event in core.store.display_events(id, 100).unwrap() {
        if event.feedback_sent {
            assert!(event.is_approval_feedback && event.kind == "instruction");
            assert_eq!(json!(event)["feedbackSent"], true);
            ids.push(event.id);
        } else {
            assert!(json!(event).get("feedbackSent").is_none());
        }
    }
    ids
}

#[tokio::test]
async fn sent_feedback_survives_rejected_report_and_expires_on_progress() -> Result<()> {
    let (core, _) = core_with_sink();
    let (id, peer) = worker(&core, "入荷数")?;
    let (other, unrelated) = worker(&core, "返品数")?;
    let event = deny(&core, id, "差分だけ確認").await?;
    let (claim, _) = core
        .claim_steer(id, SESSION, peer.generation.unwrap())?
        .unwrap();
    assert_eq!(claim, event);
    assert_eq!(sent(&core, id), None);
    let receipt =
        json!({"state":"running","status_line":"在庫を照合","received_instruction_id":event});
    call_tool(&core, &unrelated, "report", receipt.clone()).await?;
    assert_eq!(sent(&core, other), None);
    assert!(history(&core, id).is_empty());

    let mut wrong_reply = receipt.clone();
    wrong_reply["reply"] = json!("この伝言への返信は不要です");
    let rejected = call_tool(&core, &peer, "report", wrong_reply).await?;
    assert_eq!(rejected["reportAccepted"], false);
    assert_eq!(rejected["awaitingReplies"], 0);
    assert_eq!(sent(&core, id), Some(event));
    assert_eq!(history(&core, id), [event]);
    core.store.add_event(id, "tool", "目録を照合")?;
    core.runs.worker_activity(id);
    call_tool(&core, &unrelated, "report", receipt.clone()).await?;
    let empty = json!({"state":"running","status_line":"  ","received_instruction_id":event});
    call_tool(&core, &peer, "report", empty.clone()).await?;
    assert_eq!(sent(&core, id), Some(event));
    let accepted = call_tool(&core, &peer, "report", receipt).await?;
    assert_eq!(accepted["status"], "running");
    assert_eq!(sent(&core, id), None);
    assert_eq!(markers(&core, id), (None, Some(event)));
    call_tool(&core, &peer, "report", empty).await?;
    assert_eq!(sent(&core, id), None);
    assert_eq!(markers(&core, id), (None, Some(event)));
    assert_eq!(history(&core, id), [event]);
    Ok(())
}

#[tokio::test]
async fn sent_feedback_keeps_a_reference_when_the_receipt_also_reports_progress() -> Result<()> {
    for change in ["session", "stop", "replacement", "newer"] {
        let (core, _) = core_with_sink();
        let (id, peer) = worker(&core, "入荷数")?;
        let event = deny(&core, id, "差分だけ確認").await?;
        assert_eq!(
            core.claim_steer(id, SESSION, peer.generation.unwrap())?
                .unwrap()
                .0,
            event
        );
        let report =
            json!({"state":"running","status_line":"差分は2冊","received_instruction_id":event});
        assert_eq!(
            call_tool(&core, &peer, "report", report.clone()).await?["status"],
            "running"
        );
        assert_eq!(markers(&core, id), (None, Some(event)));
        call_tool(&core, &peer, "report", report).await?;
        assert_eq!(markers(&core, id), (None, Some(event)));
        match change {
            "session" => {
                core.store.update_task(
                    id,
                    TaskPatch {
                        session_id: Some("opencode:other".into()),
                        ..Default::default()
                    },
                )?;
            }
            "stop" => {
                core.runs.kill_task(id).unwrap();
            }
            "replacement" => {
                core.runs.unregister_task(id, core.runs.run_id(id).unwrap());
                core.runs
                    .try_register_task(id, crate::runner::RunControl::new())
                    .unwrap();
            }
            "newer" => {
                let pending = deny(&core, id, "在庫を再集計").await?;
                assert_eq!(markers(&core, id), (None, None));
                core.store.withdraw_instruction(id, pending)?;
            }
            _ => unreachable!(),
        }
        assert_eq!(markers(&core, id), (None, None), "{change}");
        assert_eq!(history(&core, id), [event]);
    }
    Ok(())
}

#[tokio::test]
async fn sent_feedback_is_superseded_by_any_later_ordinary_instruction() -> Result<()> {
    for line in ["", "差分の照合中"] {
        for kind in [
            "withdrawn_instruction",
            "instruction",
            "uncertain_instruction",
            "missed_instruction",
            "launching_instruction",
        ] {
            let (core, _) = core_with_sink();
            let (id, peer) = worker(&core, "入荷数")?;
            let event = deny(&core, id, "差分だけ確認").await?;
            let generation = peer.generation.unwrap();
            assert_eq!(core.claim_steer(id, SESSION, generation)?.unwrap().0, event);
            let report =
                json!({"state":"running","status_line":line,"received_instruction_id":event});
            call_tool(&core, &peer, "report", report.clone()).await?;
            assert_eq!(
                markers(&core, id),
                if line.is_empty() {
                    (Some(event), None)
                } else {
                    (None, Some(event))
                }
            );
            let s = &core.store;
            s.queue_instruction(id, "返品は何冊ですか")?;
            let next = core.board_cards()?[0].instruction_queue[0].id;
            assert_eq!(markers(&core, id), (None, None));
            match kind {
                "withdrawn_instruction" => s.withdraw_instruction(id, next)?,
                "instruction" => {
                    let rejected = call_tool(&core, &peer, "report", report).await?;
                    assert_eq!(rejected["reportAccepted"], false);
                    assert_eq!(rejected["userMessages"], json!(["返品は何冊ですか"]));
                }
                "uncertain_instruction" => {
                    assert_eq!(core.claim_steer(id, SESSION, generation)?.unwrap().0, next);
                    assert_eq!(markers(&core, id), (None, None));
                    s.finish_steer(id, next, None)?;
                }
                "missed_instruction" => {
                    for status in [TaskStatus::Blocked, TaskStatus::Running] {
                        s.update_task(
                            id,
                            TaskPatch {
                                status: Some(status),
                                ..Default::default()
                            },
                        )?;
                    }
                }
                "launching_instruction" => {
                    assert!(s.defer_instructions(id)?);
                    assert_eq!(markers(&core, id), (None, None));
                    s.claim_retry_instructions(id)?;
                }
                _ => unreachable!(),
            }
            assert!(
                s.list_events(id, 20)?
                    .iter()
                    .any(|e| e.id == next && e.kind == kind)
            );
            assert_eq!(markers(&core, id), (None, None), "{kind}");
            assert_eq!(history(&core, id), [event]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn sent_feedback_never_represents_newer_unsent_feedback_or_a_resumed_worker() -> Result<()> {
    let (core, _) = core_with_sink();
    let (id, peer) = worker(&core, "入荷数")?;
    let generation = peer.generation.unwrap();
    let claim = || {
        core.claim_steer(id, SESSION, generation)
            .unwrap()
            .unwrap()
            .0
    };
    let report =
        |event| json!({"state":"running","status_line":"","received_instruction_id":event});
    let first = deny(&core, id, "差分だけ確認").await?;
    assert_eq!(claim(), first);
    call_tool(&core, &peer, "report", report(first)).await?;
    assert_eq!(sent(&core, id), Some(first));
    let next = deny(&core, id, "返品も確認").await?;
    assert_eq!(sent(&core, id), None);
    core.store.withdraw_instruction(id, next)?;
    assert_eq!(sent(&core, id), None);

    let late = deny(&core, id, "予約も確認").await?;
    assert_eq!(claim(), late);
    core.store.finish_steer(id, late, None)?;
    call_tool(&core, &peer, "report", report(first)).await?;
    assert_eq!(sent(&core, id), None);
    assert_eq!(history(&core, id), [first]);
    call_tool(&core, &peer, "report", report(late)).await?;
    assert_eq!(sent(&core, id), Some(late));
    let run = core.runs.run_id(id).unwrap();
    core.runs.release_task(id, run);
    let replacement = crate::runner::RunControl::new();
    core.runs
        .try_register_task(id, replacement.clone())
        .unwrap();
    let resumed = Connection {
        scope: McpScope::Task(id),
        generation: Some(replacement.generation()),
    };
    assert_eq!(sent(&core, id), None);
    assert!(
        call_tool(&core, &peer, "report", report(late))
            .await
            .is_err()
    );
    call_tool(&core, &resumed, "report", report(late)).await?;
    assert_eq!(sent(&core, id), None);
    assert_eq!(history(&core, id), [first, late]);
    Ok(())
}

#[tokio::test]
async fn sent_feedback_requires_an_explicit_receipt_from_the_worker_that_claimed_it() -> Result<()>
{
    let (core, _) = core_with_sink();
    let (id, peer) = worker(&core, "入荷数")?;
    let event = deny(&core, id, "差分だけ確認").await?;
    let generation = peer.generation.unwrap();
    assert_eq!(core.claim_steer(id, SESSION, generation)?.unwrap().0, event);
    core.store.finish_steer(id, event, None)?;
    assert!(!core.confirm_steer_receipt(id, event, "opencode:other", peer.generation)?);
    core.runs.kill_task(id).unwrap();
    let next = crate::runner::RunControl::new();
    core.runs.try_register_task(id, next.clone()).unwrap();
    let resumed = Connection {
        scope: McpScope::Task(id),
        generation: Some(next.generation()),
    };
    assert!(core.claim_steer(id, SESSION, generation).is_err());
    let report = json!({"state":"running","status_line":"","received_instruction_id":event});
    call_tool(&core, &resumed, "report", report.clone()).await?;
    assert_eq!(core.board_cards()?[0].uncertain_instructions, [event]);
    let pending = deny(&core, id, "返品は除外").await?;
    let fallback = call_tool(&core, &resumed, "report", report).await?;
    assert_eq!(fallback["reportAccepted"], false);
    assert!(
        fallback["userMessages"][0]
            .as_str()
            .unwrap()
            .contains("返品は除外")
    );
    assert!(
        core.store
            .list_events(id, 20)?
            .iter()
            .any(|e| e.id == pending && e.kind == "instruction")
    );
    assert_eq!(sent(&core, id), None);
    assert!(history(&core, id).is_empty());
    Ok(())
}

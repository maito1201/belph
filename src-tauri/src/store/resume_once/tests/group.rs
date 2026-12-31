use super::*;

fn item(t: &Task) -> ResumeItem {
    ResumeItem {
        task_id: t.id,
        updated_at: t.updated_at.clone(),
    }
}

fn limit(core: &Core) -> i64 {
    let reset = Utc::now().timestamp() + 7200;
    runner::update_rate_limit(core, AgentProvider::Codex, 1.0, Some(reset));
    reset
}

fn no_reservation(core: &Core) -> Result<()> {
    let conn = core.store.conn.lock().unwrap();
    assert!(conn.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM resume_once)
            AND NOT EXISTS (SELECT 1 FROM task_events WHERE resume_action='resume_scheduled')",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[test]
fn selected_books_share_one_confirmation_but_keep_individual_limits_and_history() -> Result<()> {
    let (core, sink) = core_with_sink();
    let a = paused(&core)?;
    let skipped = paused(&core)?;
    let b = paused(&core)?;
    let reset = limit(&core);
    let due = DateTime::from_timestamp(reset, 0).unwrap();
    let snapshot = serde_json::to_value(commands::build_snapshot(&core)?)?;
    assert!(
        snapshot["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["canScheduleResumesOnce"] == true)
    );
    let request = serde_json::from_value(serde_json::json!([
        {"taskId":b.id, "updatedAt":b.updated_at},
        {"taskId":a.id, "updatedAt":a.updated_at}
    ]))?;
    schedule_many(&core, request, reset)?;
    assert_eq!(
        sink.names()
            .iter()
            .filter(|k| *k == events::TASKS_CHANGED)
            .count(),
        1
    );
    assert!(!core.store.has_resume_once(skipped.id)?);
    assert!(card(&core, skipped.id).can_schedule_resumes_once);
    let mut times = Vec::new();
    for t in [&a, &b] {
        let c = card(&core, t.id);
        assert!(!c.can_schedule_resumes_once && !c.can_schedule_resume);
        assert_eq!(c.resume_once_at, Some(due.to_rfc3339()));
        let event = core.store.list_events(t.id, 1)?.pop().unwrap();
        assert_eq!(event.kind, "status");
        assert!(event.text.contains("2件を一括予約"));
        times.push(event.at);
    }
    assert_eq!(times[0], times[1]);
    for e in core.store.task_effort()? {
        assert_eq!(e.resume_schedules, i64::from(e.task_id != skipped.id));
        assert_eq!((e.replies, e.decisions, e.manual_resumes), (0, 0, 0));
    }
    let wf = automaton::engine_workflow(&core)?;
    tick_at(&core, &wf, due - Duration::seconds(1), never)?;
    runner::expire_rate_limit(&core, reset);
    let mut launches = Vec::new();
    let mut run = None;
    tick_at(&core, &wf, due, |core, t, provider| {
        assert_eq!(provider, AgentProvider::Codex);
        launches.push((t.id, t.session_id));
        run = core.runs.try_register_task(t.id, RunControl::new());
        Ok(())
    })?;
    assert_eq!(launches.len(), 1);
    assert!(core.store.has_resume_once(b.id)?);
    core.runs.unregister_task(a.id, run.unwrap());
    tick_at(&core, &wf, due, |_, t, _| {
        launches.push((t.id, t.session_id));
        Ok(())
    })?;
    tick_at(&core, &wf, due, never)?;
    assert_eq!(launches, [(a.id, a.session_id), (b.id, b.session_id)]);
    assert!(!core.store.get_settings()?.autopilot);
    Ok(())
}

#[test]
fn stale_second_item_and_concurrent_reservation_never_leave_a_partial_batch() -> Result<()> {
    let (core, sink) = core_with_sink();
    let a = paused(&core)?;
    let b = paused(&core)?;
    let reset = limit(&core);
    assert!(schedule_many(&core, vec![], reset).is_err());
    assert!(schedule_many(&core, vec![item(&a), item(&a)], reset).is_err());
    let mut stale = item(&b);
    stale.updated_at = "古い版".into();
    let error = schedule_many(&core, vec![item(&a), stale], reset).unwrap_err();
    assert!(error.to_string().starts_with(&format!("#{} ", b.id)));
    assert!(
        serde_json::from_value::<ResumeItem>(serde_json::json!({
            "taskId":a.id, "updatedAt":a.updated_at, "replaceAt":"古い予約"
        }))
        .is_err()
    );
    no_reservation(&core)?;
    assert!(!sink.names().iter().any(|k| k == events::TASKS_CHANGED));
    let third = paused(&core)?;
    std::thread::scope(|scope| {
        let one = scope.spawn(|| schedule_many(&core, vec![item(&a), item(&b)], reset));
        let two = scope.spawn(|| schedule_many(&core, vec![item(&b), item(&a)], reset));
        assert_ne!(one.join().unwrap().is_ok(), two.join().unwrap().is_ok());
    });
    assert!(schedule_many(&core, vec![item(&third), item(&b)], reset).is_err());
    assert!(!core.store.has_resume_once(third.id)?);
    assert!(core.store.has_resume_once(a.id)? && core.store.has_resume_once(b.id)?);
    assert_eq!(
        core.store
            .task_effort()?
            .iter()
            .map(|e| e.resume_schedules)
            .sum::<i64>(),
        2
    );
    Ok(())
}

#[test]
fn checking_only_one_box_still_requires_the_confirmed_active_limit_and_manual_mode() -> Result<()> {
    let (core, _) = core_with_sink();
    let a = paused(&core)?;
    let reset = limit(&core);
    let request = |at| schedule_many(&core, vec![item(&a)], at);
    assert!(request(reset + 1).is_err());
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, None);
    assert!(request(reset).is_err());
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.5, Some(reset));
    assert!(request(reset).is_err());
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    let settings = |automatic, ready| {
        core.store.update_settings(SettingsPatch {
            autopilot: Some(automatic),
            onboarding_done: Some(ready),
            ..Default::default()
        })
    };
    settings(true, true)?;
    assert!(request(reset).is_err());
    settings(false, false)?;
    assert!(request(reset).is_err());
    settings(false, true)?;
    let run = core
        .runs
        .try_register_task(a.id, RunControl::new())
        .unwrap();
    assert!(!card(&core, a.id).can_schedule_resumes_once && request(reset).is_err());
    core.runs.unregister_task(a.id, run);
    runner::expire_rate_limit(&core, reset);
    assert!(request(reset).is_err());
    no_reservation(&core)?;
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    request(reset)?;
    assert!(core.store.has_resume_once(a.id)?);
    Ok(())
}

#[test]
fn one_conversation_cannot_be_selected_twice_or_use_a_different_provider_limit() -> Result<()> {
    let (core, _) = core_with_sink();
    let a = paused(&core)?;
    let b = paused(&core)?;
    let reset = limit(&core);
    let update_session = |sid| {
        core.store.update_task(
            b.id,
            TaskPatch {
                session_id: sid,
                ..Default::default()
            },
        )
    };
    let same = update_session(a.session_id.clone())?;
    assert!(!card(&core, a.id).can_schedule_resumes_once);
    assert!(!card(&core, b.id).can_schedule_resumes_once);
    assert!(schedule_many(&core, vec![item(&a), item(&same)], reset).is_err());
    assert!(schedule_many(&core, vec![item(&a)], reset).is_err());
    let other = update_session(Some("opencode:books".into()))?;
    assert!(card(&core, a.id).can_schedule_resumes_once);
    assert!(!card(&core, b.id).can_schedule_resumes_once);
    assert!(schedule_many(&core, vec![item(&a), item(&other)], reset).is_err());
    // 設定が変わって通知を消す前も、別の提供元の更新時刻を使わない。
    core.store.update_settings(SettingsPatch {
        agent_provider: Some(AgentProvider::OpenCode),
        ..Default::default()
    })?;
    assert!(schedule_many(&core, vec![item(&other)], reset).is_err());
    no_reservation(&core)?;
    runner::update_rate_limit(&core, AgentProvider::OpenCode, 1.0, Some(reset));
    schedule_many(&core, vec![item(&other)], reset)
}

#[test]
fn only_a_confirmed_answer_with_no_pending_review_can_join() -> Result<()> {
    let (core, _) = core_with_sink();
    let first = paused(&core)?;
    let reset = limit(&core);
    for (reported, received, review) in [
        (false, false, false),
        (true, false, false),
        (true, true, true),
        (true, true, false),
    ] {
        let t = paused(&core)?;
        let mut running = core.store.update_task(
            t.id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                direct_answer: Some(("どの棚を確認しますか".into(), "絵本の棚".into(), None)),
                ..Default::default()
            },
        )?;
        let answer = core.store.latest_decision(t.id)?.unwrap().answer_id;
        if reported {
            running = core.store.update_task(
                t.id,
                TaskPatch {
                    status: Some(TaskStatus::Running),
                    worker_report: true,
                    received_answer_id: received.then_some(answer),
                    ..Default::default()
                },
            )?;
        }
        if review {
            core.store.begin_answer_review(&running, answer)?;
        }
        let stopped = core.store.update_task(
            t.id,
            TaskPatch {
                status: Some(TaskStatus::NeedsYou),
                needs: t.needs,
                interrupted: true,
                ..Default::default()
            },
        )?;
        let c = card(&core, t.id);
        let decision = c.latest_decision.unwrap();
        assert_eq!(decision.first_report_at.is_some(), reported);
        assert_eq!(decision.received_at.is_some(), received);
        let expected = received && !review;
        assert!(c.can_schedule_resume);
        assert_eq!(c.can_schedule_resumes_once, expected);
        assert_eq!(
            schedule_many(&core, vec![item(&first), item(&stopped)], reset).is_ok(),
            expected
        );
        if !expected {
            no_reservation(&core)?;
        }
    }
    Ok(())
}

#[test]
fn delivery_approval_or_retry_arriving_after_selection_blocks_every_item() -> Result<()> {
    let (core, _) = core_with_sink();
    let first = paused(&core)?;
    let reset = limit(&core);
    for kind in [
        "worker_reply",
        "instruction",
        "missed_instruction",
        "uncertain_instruction",
        "pending_instruction",
        "steering_instruction",
        "retry_instruction",
        "launching_instruction",
        "approval",
        "retry",
        "queued",
        "question",
        "handoff",
    ] {
        let mut t = paused(&core)?;
        assert!(card(&core, t.id).can_schedule_resumes_once);
        match kind {
            "approval" => core.store.insert_approval(&Approval {
                id: "books".into(),
                task_id: Some(t.id),
                requester: "worker".into(),
                tool_name: "Read".into(),
                input: serde_json::json!({}),
                summary: "在庫台帳".into(),
                status: ApprovalStatus::Pending,
                created_at: Utc::now().to_rfc3339(),
                decided_at: None,
            })?,
            "retry" => core
                .store
                .set_not_before(t.id, Some((Utc::now() - DELAY).to_rfc3339()))?,
            "queued" => core.store.queue_work(t.id, "worker", "絵本の在庫を確認")?,
            "question" => {
                t = core.store.update_task(
                    t.id,
                    TaskPatch {
                        needs: Some("絵本の棚はどちらですか".into()),
                        ..Default::default()
                    },
                )?;
            }
            "handoff" => {
                t = core.store.update_task(
                    t.id,
                    TaskPatch {
                        brief: Some(crate::models::ReportBrief {
                            handoff: true,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )?;
            }
            _ => {
                core.store.conn.lock().unwrap().execute(
                    "INSERT INTO task_events(task_id,kind,at,text,reply_due,unread_reply)
                     VALUES(?1,?2,?3,'蔵書の確認',?4,?5)",
                    params![
                        t.id,
                        kind,
                        Utc::now().to_rfc3339(),
                        kind != "worker_reply",
                        kind == "worker_reply"
                    ],
                )?;
            }
        };
        assert!(!card(&core, t.id).can_schedule_resumes_once, "{kind}");
        assert!(
            schedule_many(&core, vec![item(&first), item(&t)], reset).is_err(),
            "{kind}"
        );
        no_reservation(&core)?;
    }
    Ok(())
}

#[test]
fn expired_or_failed_attempt_stays_individual_even_after_renaming_the_task() -> Result<()> {
    let (core, _) = core_with_sink();
    let now = Utc::now();
    let expired = paused(&core)?;
    let failed = paused(&core)?;
    schedule_at(
        &core,
        expired.id,
        &expired.updated_at,
        now - DELAY - GRACE,
        None,
    )?;
    schedule_at(&core, failed.id, &failed.updated_at, now - DELAY, None)?;
    tick_at(
        &core,
        &automaton::engine_workflow(&core)?,
        now,
        |_, t, _| {
            assert_eq!(t.id, failed.id);
            anyhow::bail!("在庫の照会を開始できません")
        },
    )?;
    let reset = limit(&core);
    for t in [&expired, &failed] {
        let edited = core.store.update_task(
            t.id,
            TaskPatch {
                title: Some("書店の絵本の在庫確認".into()),
                ..Default::default()
            },
        )?;
        let c = card(&core, t.id);
        assert!(c.can_schedule_resume && !c.can_schedule_resumes_once);
        assert!(schedule_many(&core, vec![item(&edited)], reset).is_err());
        assert!(!core.store.has_resume_once(t.id)?);
    }
    Ok(())
}

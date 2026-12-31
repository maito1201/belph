use super::*;
use crate::{
    commands,
    env::ClaudeEnv,
    events,
    events::RecordingSink,
    models::{Approval, ApprovalStatus, Executor, NewTask, SettingsPatch, TaskPatch, TaskStatus},
    runner,
    runner::RunControl,
    state::testing::core_with_sink,
};
use std::sync::Arc;

mod group;
mod stopped_limit;
mod workspace;

fn paused(core: &Core) -> Result<Task> {
    core.store.update_settings(SettingsPatch {
        agent_provider: Some(AgentProvider::Codex),
        autopilot: Some(false),
        onboarding_done: Some(true),
        max_parallel: Some(1),
        ..Default::default()
    })?;
    let id = core
        .store
        .create_task(NewTask {
            title: "書店の在庫確認".into(),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        id,
        TaskPatch {
            status: Some(TaskStatus::NeedsYou),
            session_id: Some(format!("codex:books-{id}")),
            needs: Some("エラーで止まりました: HTTP 429 Too Many Requests".into()),
            ..Default::default()
        },
    )
}

fn card(core: &Core, id: i64) -> BoardTask {
    core.board_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.task.id == id)
        .unwrap()
}

fn never(_: &SharedCore, _: Task, _: AgentProvider) -> Result<()> {
    panic!("予約の対象外・時刻外の仕事が再開された");
}

fn displayed_limit(sink: &RecordingSink) -> (Option<i64>, bool) {
    let events = sink.events.lock().unwrap();
    let (_, payload) = events
        .iter()
        .rev()
        .find(|(key, _)| key == events::ENGINE_CHANGED)
        .unwrap();
    (
        payload["resumeAtLimit"].as_i64(),
        payload["resumeAtLimitUnknown"].as_bool().unwrap(),
    )
}

#[test]
fn wait_reason_follows_the_actual_check_even_with_autopilot_off() -> Result<()> {
    let (core, sink) = core_with_sink();
    let t = paused(&core)?;
    let other = paused(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let now = Utc::now();
    let due = now + DELAY;
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    let at = card(&core, t.id).resume_once_at.unwrap();
    let engine_events = || {
        sink.names()
            .iter()
            .filter(|n| *n == events::ENGINE_CHANGED)
            .count()
    };
    let reason = || {
        let engine = core.engine.lock().unwrap();
        serde_json::json!(*engine)["resumeWaits"][t.id.to_string()].clone()
    };
    let run = core
        .runs
        .try_register_task(other.id, RunControl::new())
        .unwrap();
    // 実行枠を占めるプロセスが、画面では要対応として表示されている場合もある。
    assert!(card(&core, other.id).active_run.is_none());
    assert!(!core.store.get_settings()?.autopilot);
    let events = engine_events();
    tick_at(&core, &wf, due - Duration::seconds(1), never)?;
    assert!(reason().is_null());
    assert_eq!(engine_events(), events);
    tick_at(&core, &wf, due, never)?;
    assert_eq!(reason(), serde_json::json!({"at":at, "cause":"capacity"}));
    tick_at(&core, &wf, due + Duration::seconds(10), never)?;
    assert_eq!(engine_events(), events + 1);

    core.store.update_settings(SettingsPatch {
        onboarding_done: Some(false),
        ..Default::default()
    })?;
    tick_at(&core, &wf, due + Duration::seconds(20), never)?;
    assert_eq!(reason(), serde_json::json!({"at":at, "cause":"setup"}));
    core.store.update_settings(SettingsPatch {
        onboarding_done: Some(true),
        ..Default::default()
    })?;
    core.runs.unregister_task(other.id, run);
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(due.timestamp() + 90));
    tick_at(&core, &wf, due + Duration::seconds(30), never)?;
    assert_eq!(reason(), serde_json::json!({"at":at, "cause":"limit"}));
    let count = engine_events();
    tick_at(&core, &wf, due + Duration::seconds(40), never)?;
    assert_eq!(engine_events(), count);
    runner::expire_rate_limit(&core, due.timestamp() + 90);
    let mut calls = 0;
    tick_at(&core, &wf, due + Duration::seconds(90), |_, _, _| {
        calls += 1;
        Ok(())
    })?;
    assert_eq!(calls, 1);
    assert!(reason().is_null());
    assert!(card(&core, t.id).resume_once_at.is_none());
    Ok(())
}

#[test]
fn waits_clear_on_cancellation_expiry_and_manual_restart_without_a_tick() -> Result<()> {
    let (core, _) = core_with_sink();
    let t = paused(&core)?;
    let other = paused(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let now = Utc::now();
    let due = now + DELAY;
    core.runs
        .try_register_task(other.id, RunControl::new())
        .unwrap();
    let waiting = || core.engine.lock().unwrap().resume_waits.get(&t.id).cloned();
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    tick_at(&core, &wf, due, never)?;
    let first = waiting().unwrap();
    cancel(&core, t.id, &first.at)?;
    assert!(waiting().is_none());
    schedule_at(&core, t.id, &t.updated_at, due, None)?;
    assert!(waiting().is_none());
    let second = due + DELAY;
    tick_at(&core, &wf, second, never)?;
    assert_ne!(waiting().unwrap().at, first.at);
    tick_at(&core, &wf, second + GRACE, never)?;
    assert!(waiting().is_none());
    assert_eq!(
        core.store.list_events(t.id, 1)?.last().unwrap().kind,
        "resume_expired"
    );
    schedule_at(&core, t.id, &t.updated_at, second + GRACE, None)?;
    tick_at(&core, &wf, second + GRACE + DELAY, never)?;
    assert!(waiting().is_some());
    core.store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            ..Default::default()
        },
    )?;
    core.emit_tasks();
    assert!(waiting().is_none());
    Ok(())
}

#[test]
fn rescheduling_a_late_reset_moves_only_the_confirmed_reservation_once() -> Result<()> {
    for after_restart in [false, true] {
        let (core, _) = core_with_sink();
        let task = paused(&core)?;
        let other = paused(&core)?;
        let wf = automaton::engine_workflow(&core)?;
        let now = Utc::now();
        schedule_at(&core, task.id, &task.updated_at, now - Duration::minutes(20), None)?;
        let old = card(&core, task.id).resume_once_at.unwrap();
        let reset = now.timestamp() + 7200;
        let due = DateTime::from_timestamp(reset, 0).unwrap();
        runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
        tick_at(&core, &wf, now, never)?;
        if after_restart {
            core.engine.lock().unwrap().clear_rate_limit();
            tick_at(&core, &wf, now, never)?;
        }
        assert!(reschedule(&core, task.id, "old", &old, reset).is_err());
        assert!(reschedule(&core, task.id, &task.updated_at, &old, reset + 1).is_err());
        assert_eq!(card(&core, task.id).resume_once_at.as_deref(), Some(old.as_str()));
        reschedule(&core, task.id, &task.updated_at, &old, reset)?;
        assert_eq!(card(&core, task.id).resume_once_at, Some(due.to_rfc3339()));
        assert!(!core.store.has_resume_once(other.id)?);
        assert!(reschedule(&core, task.id, &task.updated_at, &old, reset).is_err());
        assert!(cancel(&core, task.id, &old).is_err());
        let effort = core.store.task_effort()?.into_iter().find(|e| e.task_id == task.id).unwrap();
        assert_eq!((effort.resume_schedules, effort.resume_cancellations), (2, 0));
        tick_at(&core, &wf, due - Duration::seconds(1), never)?;
        runner::expire_rate_limit(&core, reset);
        let mut launches = vec![];
        tick_at(&core, &wf, due, |_, t, _| {
            launches.push((t.id, t.session_id));
            Ok(())
        })?;
        tick_at(&core, &wf, due + Duration::seconds(1), never)?;
        assert_eq!(launches, [(task.id, task.session_id)]);
    }
    Ok(())
}

#[test]
fn rescheduling_cannot_revive_expired_or_cancelled_work_or_use_an_old_observation() -> Result<()> {
    let (core, _) = core_with_sink();
    let task = paused(&core)?;
    let now = Utc::now();
    schedule_at(&core, task.id, &task.updated_at, now, None)?;
    let old = card(&core, task.id).resume_once_at.unwrap();
    let reset = now.timestamp() + 7200;
    let move_to = |at| reschedule(&core, task.id, &task.updated_at, &old, at);
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(now.timestamp() + 1800));
    assert!(move_to(now.timestamp() + 1800).is_err());
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, None);
    assert!(move_to(reset).is_err());
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    cancel(&core, task.id, &old)?;
    assert!(move_to(reset).is_err());
    assert!(!core.store.has_resume_once(task.id)?);
    core.engine.lock().unwrap().clear_rate_limit();
    schedule_at(&core, task.id, &task.updated_at, now - Duration::hours(2), None)?;
    let expired = card(&core, task.id).resume_once_at.unwrap();
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    assert!(reschedule(&core, task.id, &task.updated_at, &expired, reset).is_err());
    assert_eq!(core.store.expire_resume_once(now)?, 1);
    Ok(())
}

#[test]
fn reported_reset_replaces_fifteen_minutes_and_usage_is_checked_again() -> Result<()> {
    for seconds in [120, 7200] {
        let (core, sink) = core_with_sink();
        let task = paused(&core)?;
        let wf = automaton::engine_workflow(&core)?;
        let now = Utc::now();
        let reset = now.timestamp() + seconds;
        let at = DateTime::from_timestamp(reset, 0).unwrap();
        // ミリ秒を切り捨てて、利用枠の更新より早く起動しない。
        runner::update_rate_limit(&core, AgentProvider::Codex, 0.95, Some(reset * 1000 - 1));
        assert_eq!(displayed_limit(&sink), (Some(reset), false));
        assert!(schedule(&core, task.id, &task.updated_at, None).is_err());
        schedule(&core, task.id, &task.updated_at, Some(reset))?;
        assert_eq!(card(&core, task.id).resume_once_at, Some(at.to_rfc3339()));
        let history = core.store.list_events(task.id, 5)?;
        assert!(history.last().unwrap().text.contains("利用枠を再判定"));
        assert!(!history.last().unwrap().text.contains("15分後"));
        tick_at(&core, &wf, at - Duration::seconds(1), never)?;
        // 後から届いた利用枠の情報で、既存の予約が前倒しされたり制限を越えたりしない。
        runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset + 20));
        runner::expire_rate_limit(&core, reset);
        tick_at(&core, &wf, at, never)?;
        assert!(core.store.has_resume_once(task.id)?);
        runner::expire_rate_limit(&core, reset + 20);
        assert_eq!(displayed_limit(&sink), (None, false));
        let mut calls = vec![];
        tick_at(&core, &wf, at + Duration::seconds(20), |_, t, _| {
            calls.push(t.id);
            Ok(())
        })?;
        tick_at(&core, &wf, at + Duration::seconds(21), never)?;
        assert_eq!(calls, [task.id]);
    }
    Ok(())
}

#[test]
fn unknown_limit_is_not_a_reservation_even_with_an_estimated_expiry() -> Result<()> {
    let (core, sink) = core_with_sink();
    let task = paused(&core)?;
    let now = Utc::now();
    let known = now.timestamp() + 7200;
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(known));
    for invalid in [None, Some(0), Some(i64::MAX)] {
        runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, invalid);
        assert_eq!(displayed_limit(&sink), (None, true));
        assert!(card(&core, task.id).can_schedule_resume);
        let estimate = core.engine.lock().unwrap().rate_limit_expires_at.unwrap();
        for shown in [None, Some(known), Some(estimate)] {
            let error = schedule(&core, task.id, &task.updated_at, shown).unwrap_err();
            assert!(error.to_string().contains("更新時刻が不明"));
        }
        assert!(!core.store.has_resume_once(task.id)?);
    }
    runner::expire_rate_limit(&core, now.timestamp() + 6 * 3600);
    assert_eq!(displayed_limit(&sink), (None, false));
    schedule_at(&core, task.id, &task.updated_at, now, None)?;
    assert_eq!(
        card(&core, task.id).resume_once_at,
        Some((now + DELAY).to_rfc3339())
    );
    Ok(())
}

#[test]
fn changed_provider_reset_or_workflow_requires_a_fresh_choice() -> Result<()> {
    let (core, sink) = core_with_sink();
    let task = paused(&core)?;
    let reset = Utc::now().timestamp() + 1800;
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.74, Some(reset));
    assert_eq!(displayed_limit(&sink), (None, false));
    let mut wf = crate::workflow::default_workflow();
    let gate = wf.nodes.iter_mut().find(|n| n.id == "ready").unwrap();
    gate.config
        .insert("rate_ceiling".into(), serde_json::json!(74));
    commands::apply_workflow(&core, Some(wf))?;
    assert_eq!(displayed_limit(&sink), (Some(reset), false));
    let stale = |shown| {
        let err = schedule(&core, task.id, &task.updated_at, shown).unwrap_err();
        assert!(err.to_string().contains("再開時刻を確認"));
        assert!(!core.store.has_resume_once(task.id).unwrap());
    };
    stale(None);
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.74, Some(reset + 60));
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.20, Some(reset - 3600));
    runner::update_rate_limit(&core, AgentProvider::ClaudeCode, 0.30, Some(reset + 90));
    assert_eq!(displayed_limit(&sink), (Some(reset + 60), false));
    stale(Some(reset));
    commands::apply_workflow(&core, None)?;
    assert_eq!(displayed_limit(&sink), (None, false));
    stale(Some(reset + 60));
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    assert_eq!(
        commands::build_snapshot(&core)?.engine.resume_at_limit,
        Some(reset)
    );
    commands::apply_settings_patch(
        &core,
        SettingsPatch {
            agent_provider: Some(AgentProvider::OpenCode),
            ..Default::default()
        },
    )?;
    assert_eq!(displayed_limit(&sink), (None, false));
    assert!(core.engine.lock().unwrap().rate_limit_utilization.is_none());
    stale(Some(reset));
    Ok(())
}

#[test]
fn expired_reset_cannot_turn_into_a_fifteen_minute_reservation() -> Result<()> {
    let (core, sink) = core_with_sink();
    let task = paused(&core)?;
    let at = Utc::now() + Duration::minutes(10);
    let reset = Some(at.timestamp());
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, reset);
    assert!(schedule_at(&core, task.id, &task.updated_at, at, reset).is_err());
    assert_eq!(displayed_limit(&sink), (None, false));
    assert!(!core.store.has_resume_once(task.id)?);
    Ok(())
}

#[test]
fn initial_setup_cannot_create_or_launch_a_reservation() -> Result<()> {
    let (core, _) = core_with_sink();
    let t = paused(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let now = Utc::now();
    let setup = |done| {
        core.store.update_settings(SettingsPatch {
            onboarding_done: Some(done),
            ..Default::default()
        })
    };
    setup(false)?;
    assert!(!card(&core, t.id).can_schedule_resume);
    assert!(schedule_at(&core, t.id, &t.updated_at, now, None).is_err());
    setup(true)?;
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    setup(false)?;
    tick_at(&core, &wf, now + DELAY, never)?;
    assert!(core.store.has_resume_once(t.id)?);
    Ok(())
}

#[test]
fn concurrent_ticks_claim_a_reservation_only_once() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (core, _) = core_with_sink();
    let t = paused(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let now = Utc::now();
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    let calls = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                tick_at(&core, &wf, now + DELAY, |_, _, _| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .unwrap()
            });
        }
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn prompt_for_human_judgment_and_account_failures_never_offer_scheduling() -> Result<()> {
    let (core, _) = core_with_sink();
    for message in [
        "エラーで止まりました: HTTP 429 insufficient_quota",
        "エラーで止まりました: HTTP 429 invalid_api_key",
        "倉庫を指定してください",
    ] {
        let t = paused(&core)?;
        let current = core.store.update_task(
            t.id,
            TaskPatch {
                needs: Some(message.into()),
                ..Default::default()
            },
        )?;
        assert!(!card(&core, t.id).can_schedule_resume);
        assert!(schedule(&core, t.id, &current.updated_at, None).is_err());
    }
    Ok(())
}

#[test]
fn scheduled_launch_failure_is_visible_once_and_normal_jobs_remain_queued() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let core = Core::new(
        Store::open_in_memory()?,
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        dir.path().to_owned(),
    );
    let t = paused(&core)?;
    let other = paused(&core)?;
    core.store
        .queue_work(other.id, "worker", "別の書籍を照合")?;
    assert!(schedule(&core, other.id, &other.updated_at, None).is_err());
    schedule_at(&core, t.id, &t.updated_at, Utc::now() - DELAY, None)?;
    let wf = automaton::engine_workflow(&core)?;
    for _ in 0..2 {
        tick(&core, &wf)?;
    }
    assert_eq!(
        core.store
            .count_events_since_progress(t.id, "resume_failed", "予約した再開に失敗")?,
        1
    );
    assert!(!core.store.is_queued(t.id)?);
    assert!(card(&core, t.id).can_schedule_resume);
    assert_eq!(
        core.store
            .queued_work()?
            .iter()
            .map(|w| w.task_id)
            .collect::<Vec<_>>(),
        [other.id]
    );
    assert!(!core.store.get_settings()?.autopilot);
    Ok(())
}

fn reopen_books(dir: &tempfile::TempDir) -> SharedCore {
    Core::new(
        Store::open(&dir.path().join("books.db")).unwrap(),
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        dir.path().to_owned(),
    )
}

#[test]
fn first_tick_after_restart_honors_a_later_provider_reset_only_for_the_reserved_task() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let core = reopen_books(&dir);
    let t = paused(&core)?;
    let now = Utc::now();
    let at = now - Duration::seconds(30);
    schedule_at(&core, t.id, &t.updated_at, at - DELAY, None)?;
    let reset = now.timestamp() + 1800;
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(reset));
    drop(core);
    let core = reopen_books(&dir);
    orchestrator::recover_on_startup(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    assert!(!automaton::resume_usage_limited(&core, &wf));
    tick_at(&core, &wf, Utc::now(), never)?;
    assert_eq!(card(&core, t.id).resume_once_at, Some(at.to_rfc3339()));
    let engine = serde_json::json!(*core.engine.lock().unwrap());
    let wait = &engine["resumeWaits"][t.id.to_string()];
    assert_eq!(wait["cause"], "limit");
    assert_eq!(wait["resetAt"], reset);
    assert!(engine["resumeAtLimit"].is_null());
    // 再起動前の観測は別の予約や新しく開始する仕事を止めない。
    let other = paused(&core)?;
    schedule_at(&core, other.id, &other.updated_at, now, None)?;
    let mut independent = vec![];
    tick_at(&core, &wf, now + DELAY, |_, t, _| {
        independent.push(t.id);
        Ok(())
    })?;
    assert_eq!(independent, [other.id]);
    let when = DateTime::from_timestamp(reset, 0).unwrap();
    tick_at(&core, &wf, when - Duration::seconds(1), never)?;
    let mut launched = vec![];
    tick_at(&core, &wf, when, |_, t, _| {
        launched.push(t.id);
        Ok(())
    })?;
    assert_eq!(launched, [t.id]);
    tick_at(&core, &wf, when + Duration::seconds(1), never)?;
    Ok(())
}

#[test]
fn restart_uses_the_latest_confirmation_without_extending_the_reservation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let core = reopen_books(&dir);
    let t = paused(&core)?;
    let now = Utc::now();
    let due = now + DELAY;
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    runner::update_rate_limit(
        &core,
        AgentProvider::Codex,
        1.0,
        Some(due.timestamp() + 7200),
    );
    runner::update_rate_limit(&core, AgentProvider::ClaudeCode, 0.2, None);
    drop(core);
    let core = reopen_books(&dir);
    let wf = automaton::engine_workflow(&core)?;
    tick_at(&core, &wf, due, never)?;
    assert_eq!(
        core.engine.lock().unwrap().resume_waits[&t.id].reset_at,
        Some(due.timestamp() + 7200)
    );
    tick_at(&core, &wf, due + GRACE, never)?;
    assert!(!core.store.has_resume_once(t.id)?);
    assert_eq!(
        core.store.list_events(t.id, 1)?.last().unwrap().kind,
        "resume_expired"
    );
    Ok(())
}

#[test]
fn later_updates_can_bring_the_reset_forward_or_release_it_without_persisting_estimates()
-> Result<()> {
    for (first, usage, updated, wait) in [
        (Some(2000), 1.0, Some(60), 60),
        (Some(2000), 1.0, Some(-60), 0),
        (Some(2000), 0.94, Some(1800), 0),
        (Some(2000), 0.30, None, 0),
        (None, 1.0, None, 0),
    ] {
        let dir = tempfile::tempdir()?;
        let core = reopen_books(&dir);
        let t = paused(&core)?;
        let now = Utc::now();
        let due = DateTime::from_timestamp((now + DELAY).timestamp(), 0).unwrap();
        schedule_at(&core, t.id, &t.updated_at, due - DELAY, None)?;
        let reset = |offset: i64| due.timestamp() + offset;
        runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, first.map(reset));
        runner::update_rate_limit(&core, AgentProvider::Codex, usage, updated.map(reset));
        drop(core);
        let core = reopen_books(&dir);
        orchestrator::recover_on_startup(&core)?;
        let wf = automaton::engine_workflow(&core)?;
        let when = due + Duration::seconds(wait);
        tick_at(&core, &wf, when - Duration::seconds(1), never)?;
        let mut launched = vec![];
        tick_at(&core, &wf, when, |_, t, _| {
            launched.push(t.id);
            Ok(())
        })?;
        assert_eq!(launched, [t.id]);
    }
    Ok(())
}

#[test]
fn migration_counts_only_unambiguous_reservations_and_keeps_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("books.db");
    let db = Connection::open(&path)?;
    let migrations = super::super::MIGRATIONS;
    let before = migrations.iter().position(|sql| *sql == ACTION_SCHEMA).unwrap();
    for sql in &migrations[..before] {
        db.execute_batch(sql)?;
    }
    db.pragma_update(None, "user_version", before as i64)?;
    let now = Utc::now().to_rfc3339();
    db.execute("INSERT INTO tasks (title,status,executor,created_at,updated_at)
                VALUES ('注文台帳','running','background',?1,?1)", [&now])?;
    let id = db.last_insert_rowid();
    let history = [
        ("status", "15分後に1回だけ再開を予約しました"),
        ("status", "再開の予約を取り消しました"),
        ("status", "03/05 13:25 以降に利用枠を再判定し、1回だけ再開を予約しました"),
        ("status", "予約時刻を迎えたため1回だけ再開"),
        ("status", "続きから再開"),
        ("status", "在庫の確認 以降に利用枠を再判定し、1回だけ再開を予約しました"),
        ("progress", "再開の予約を取り消しました"),
    ];
    for (kind, text) in history {
        db.execute("INSERT INTO task_events(task_id,at,kind,text) VALUES(?1,?2,?3,?4)",
            params![id, now, kind, text])?;
    }
    let notice = "エラーで止まりました: HTTP 429 Too Many Requests";
    let notes = [
        (notice, "自分: 続きから再開"),
        (notice, "自分: 返品分を除外"),
        ("どこから調べる？", "自分: 続きから再開"),
        ("どこから調べる?", "自分: 発送から"),
    ];
    for (question, text) in notes {
        db.execute("INSERT INTO task_events(task_id,at,kind,text,answered_question) VALUES(?1,?2,'note',?3,?4)",
            params![id, now, text, question])?;
    }
    drop(db);
    for _ in 0..2 {
        let core = reopen_books(&dir);
        let row = core.store.task_effort()?.remove(0);
        assert_eq!((row.resume_schedules, row.resume_cancellations, row.manual_resumes), (2, 1, 1));
        assert_eq!((row.replies, row.repeated_questions), (3, 1));
        let events = core.store.list_events(id, 20)?;
        let expected: Vec<_> = history.into_iter().chain(notes.map(|(_, text)| ("note", text))).collect();
        assert_eq!(events.iter().map(|e| (e.kind.as_str(), e.text.as_str())).collect::<Vec<_>>(), expected);
    }
    Ok(())
}

#[test]
fn migration_preserves_existing_reservations_without_inventing_a_reset() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("books.db");
    let db = Connection::open(&path)?;
    let migrations = super::super::MIGRATIONS;
    let before = migrations
        .iter()
        .position(|sql| *sql == LIMIT_SCHEMA)
        .unwrap();
    for sql in &migrations[..before] {
        db.execute_batch(sql)?;
    }
    db.pragma_update(None, "user_version", before as i64)?;
    let now = Utc::now();
    let due = now + DELAY;
    db.execute("INSERT INTO tasks (title,status,executor,session_id,needs,created_at,updated_at)
                VALUES ('注文台帳','needs_you','background','books','エラーで止まりました: HTTP 429 Too Many Requests',?1,?1)",
               [now.to_rfc3339()])?;
    let id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO resume_once(task_id,stopped_at,session_id,at) VALUES(?1,?2,'books',?3)",
        params![id, now.to_rfc3339(), due.to_rfc3339()],
    )?;
    drop(db);
    let core = reopen_books(&dir);
    core.store.update_settings(SettingsPatch {
        onboarding_done: Some(true),
        ..Default::default()
    })?;
    let wf = automaton::engine_workflow(&core)?;
    assert_eq!(card(&core, id).resume_once_at, Some(due.to_rfc3339()));
    let mut called = vec![];
    tick_at(&core, &wf, due, |_, t, _| {
        called.push(t.id);
        Ok(())
    })?;
    assert_eq!(called, [id]);
    Ok(())
}

#[test]
fn only_selected_conversation_runs_once_after_restart_even_with_autopilot_off() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let reopen = || reopen_books(&dir);
    let core = reopen();
    let first = paused(&core)?;
    let second = paused(&core)?;
    let now = Utc::now();
    let due = now + Duration::minutes(15);
    assert!(card(&core, first.id).can_schedule_resume);
    assert!(schedule_at(&core, first.id, "old", now, None).is_err());
    schedule_at(&core, first.id, &first.updated_at, now, None)?;
    assert!(schedule_at(&core, first.id, &first.updated_at, now, None).is_err());
    let reserved = card(&core, first.id);
    assert!(!reserved.can_schedule_resume && !reserved.queued && reserved.retry_at.is_none());
    assert_eq!(reserved.resume_once_at, Some(due.to_rfc3339()));
    assert!(
        core.store
            .queue_work(first.id, "worker", "別の指示")
            .is_err()
    );
    assert!(core.store.is_queued(first.id)? && core.store.queued_work()?.is_empty());
    assert!(card(&core, second.id).resume_once_at.is_none());
    schedule_at(
        &core,
        second.id,
        &second.updated_at,
        now - Duration::minutes(76),
        None,
    )?;
    drop(core);

    let core = reopen();
    orchestrator::recover_on_startup(&core)?;
    assert!(card(&core, second.id).can_schedule_resume);
    assert!(!core.store.has_resume_once(second.id)?);
    assert_eq!(
        core.store
            .count_events_since_progress(second.id, "resume_expired", "")?,
        1
    );
    let wf = automaton::engine_workflow(&core)?;
    assert_eq!(card(&core, first.id).resume_once_at, Some(due.to_rfc3339()));
    tick_at(&core, &wf, due - Duration::seconds(1), never)?;
    let run = core
        .runs
        .try_register_task(second.id, RunControl::new())
        .unwrap();
    tick_at(&core, &wf, due, never)?;
    core.runs.unregister_task(second.id, run);
    core.update_engine(|s| s.rate_limit_utilization = Some(0.95));
    tick_at(&core, &wf, due + Duration::seconds(1), never)?;
    core.update_engine(|s| s.rate_limit_utilization = Some(0.94));
    let mut launched = vec![];
    tick_at(
        &core,
        &wf,
        due + Duration::seconds(2),
        |core, task, provider| {
            assert!(!core.store.has_resume_once(task.id)?);
            assert_eq!(
                (provider, task.session_id),
                (AgentProvider::Codex, first.session_id.clone())
            );
            launched.push(task.id);
            anyhow::bail!("実行役の起動に失敗")
        },
    )?;
    assert_eq!(launched, [first.id]);
    tick_at(&core, &wf, due + Duration::seconds(3), never)?;
    assert!(!core.store.get_settings()?.autopilot);
    assert!(card(&core, first.id).can_schedule_resume);
    assert_eq!(card(&core, second.id).task.updated_at, second.updated_at);
    Ok(())
}

#[test]
fn cancel_matches_the_exact_reservation_and_expiry_releases_the_task() -> Result<()> {
    let (core, _) = core_with_sink();
    let t = paused(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let now = Utc::now();
    schedule_at(&core, t.id, &t.updated_at, now, None)?;
    let at = card(&core, t.id).resume_once_at.unwrap();
    core.store.add_event(t.id, "operation_issue", "確認が必要")?;
    assert!(!core.store.task_effort()?[0].assisted_since_issue);
    cancel(&core, t.id, &at)?;
    let after_cancel = core.store.task_effort()?.remove(0);
    assert!(after_cancel.assisted_since_issue);
    assert_eq!((after_cancel.resume_schedules, after_cancel.resume_cancellations), (1, 1));
    assert!(card(&core, t.id).can_schedule_resume);
    let next = now + Duration::seconds(1);
    schedule_at(&core, t.id, &t.updated_at, next, None)?;
    assert!(cancel(&core, t.id, &at).is_err());
    assert!(core.store.has_resume_once(t.id)?);
    core.update_engine(|e| e.rate_limit_utilization = Some(1.0));
    let expiry = next + Duration::minutes(75);
    tick_at(&core, &wf, expiry - Duration::seconds(1), never)?;
    assert!(core.store.has_resume_once(t.id)?);
    core.update_engine(|e| e.rate_limit_utilization = None);
    tick_at(&core, &wf, expiry, never)?;
    tick_at(&core, &wf, expiry + Duration::seconds(5), never)?;
    assert_eq!(
        core.store
            .count_events_since_progress(t.id, "resume_expired", "")?,
        1
    );
    assert_eq!(
        core.store
            .count_events_since_progress(t.id, "status", "15分後")?,
        2
    );
    assert_eq!(
        core.store
            .count_events_since_progress(t.id, "status", "再開の予約を取り消し")?,
        1
    );
    assert!(card(&core, t.id).can_schedule_resume);
    assert!(!core.store.is_queued(t.id)?);
    let row = core.store.task_effort()?.remove(0);
    assert_eq!((row.resume_schedules, row.resume_cancellations, row.manual_resumes), (2, 1, 0));
    assert_eq!((row.manual, row.replies, row.resumes), (0, 0, 0));
    Ok(())
}

#[test]
fn provider_or_version_change_and_manual_resume_invalidate_the_reservation() -> Result<()> {
    let (core, _) = core_with_sink();
    let t = paused(&core)?;
    schedule(&core, t.id, &t.updated_at, None)?;
    for provider in [AgentProvider::OpenCode, AgentProvider::Codex] {
        core.store.update_settings(SettingsPatch {
            agent_provider: Some(provider),
            ..Default::default()
        })?;
        assert!(!core.store.has_resume_once(t.id)?);
        if provider == AgentProvider::OpenCode {
            assert!(schedule(&core, t.id, &t.updated_at, None).is_err());
            assert!(!card(&core, t.id).can_schedule_resume);
        }
    }
    for patch in [
        TaskPatch {
            status: Some(TaskStatus::Running),
            ..Default::default()
        },
        TaskPatch {
            session_id: Some("codex:other".into()),
            ..Default::default()
        },
        TaskPatch {
            executor: Some(Executor::Human),
            ..Default::default()
        },
        TaskPatch {
            detail: Some("返品分を除外".into()),
            ..Default::default()
        },
        TaskPatch {
            needs: Some("倉庫を指定してください".into()),
            ..Default::default()
        },
    ] {
        let t = paused(&core)?;
        schedule(&core, t.id, &t.updated_at, None)?;
        core.store.update_task(t.id, patch)?;
        assert!(!core.store.has_resume_once(t.id)?);
        assert!(schedule(&core, t.id, &t.updated_at, None).is_err());
    }
    tick_at(
        &core,
        &automaton::engine_workflow(&core)?,
        Utc::now() + DELAY,
        never,
    )?;
    Ok(())
}

#[test]
fn approvals_and_unsent_instructions_take_priority_on_both_sides_of_scheduling() -> Result<()> {
    let (core, _) = core_with_sink();
    let wf = automaton::engine_workflow(&core)?;
    for kind in [
        "approval",
        "uncertain_instruction",
        "missed_instruction",
        "retry_instruction",
        "pending_instruction",
    ] {
        let t = paused(&core)?;
        let now = Utc::now();
        schedule_at(&core, t.id, &t.updated_at, now, None)?;
        if kind == "approval" {
            core.store.insert_approval(&Approval {
                id: "books".into(),
                task_id: Some(t.id),
                requester: "worker".into(),
                tool_name: "Read".into(),
                input: serde_json::json!({}),
                summary: "蔵書一覧".into(),
                status: ApprovalStatus::Pending,
                created_at: now.to_rfc3339(),
                decided_at: None,
            })?;
        } else {
            core.store.conn.lock().unwrap().execute(
                "INSERT INTO task_events(task_id,kind,at,text,reply_due) VALUES(?1,?2,?3,'在庫の確認',1)",
                params![t.id, kind, now.to_rfc3339()],
            )?;
        }
        tick_at(&core, &wf, now + DELAY, never)?;
        assert!(!core.store.has_resume_once(t.id)?, "{kind}");
        assert!(!card(&core, t.id).can_schedule_resume, "{kind}");
        assert!(
            schedule(&core, t.id, &t.updated_at, None).is_err(),
            "{kind}"
        );
    }
    assert_eq!(core.store.pending_approvals()?.len(), 1);
    Ok(())
}

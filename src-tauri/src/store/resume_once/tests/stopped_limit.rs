use super::*;
use crate::models::ProviderLimit;

fn limited(core: &Core, usage: f64, reset_at: Option<i64>) -> Result<Task> {
    let t = paused(core)?;
    core.store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::NeedsYou),
            needs: t.needs,
            stopped_limit: Some(ProviderLimit {
                provider: AgentProvider::Codex,
                usage,
                reset_at,
            }),
            ..Default::default()
        },
    )
}

#[test]
fn matching_times_do_not_grant_group_consent_and_cancellation_preserves_the_stop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let core = reopen_books(&dir);
    let reset = Utc::now().timestamp() + 3600;
    let due = DateTime::from_timestamp(reset, 0).unwrap();
    let a = limited(&core, 1.0, Some(reset))?;
    let b = limited(&core, 1.0, Some(reset))?;
    drop(core);
    let core = reopen_books(&dir);
    orchestrator::recover_on_startup(&core)?;
    let wf = automaton::engine_workflow(&core)?;
    let group = [&a, &b]
        .into_iter()
        .map(|t| ResumeItem {
            task_id: t.id,
            updated_at: t.updated_at.clone(),
        })
        .collect();
    assert!(schedule_many(&core, group, reset).is_err());
    tick_at(&core, &wf, due, never)?;
    for t in [&a, &b] {
        assert!(!core.store.is_queued(t.id)?);
        assert_eq!(card(&core, t.id).resume_limit_at, Some(reset));
    }
    schedule(&core, a.id, &a.updated_at, Some(reset))?;
    drop(core);
    let core = reopen_books(&dir);
    orchestrator::recover_on_startup(&core)?;
    let scheduled = card(&core, a.id);
    assert!(scheduled.resume_limit_at.is_none() && !scheduled.resume_limit_at_unknown);
    assert_eq!(scheduled.resume_once_at, Some(due.to_rfc3339()));
    cancel(&core, a.id, &due.to_rfc3339())?;
    assert_eq!(card(&core, a.id).resume_limit_at, Some(reset));
    assert!(schedule(&core, a.id, &a.updated_at, None).is_err());
    schedule(&core, a.id, &a.updated_at, Some(reset))?;
    tick_at(&core, &wf, due - Duration::seconds(1), never)?;
    let mut launched = vec![];
    tick_at(&core, &wf, due, |_, t, _| {
        launched.push((t.id, t.session_id));
        Ok(())
    })?;
    assert_eq!(launched, [(a.id, a.session_id)]);
    tick_at(&core, &wf, due + Duration::seconds(1), never)?;
    assert!(schedule_at(&core, b.id, &b.updated_at, due, Some(reset)).is_err());
    assert!(!core.store.has_resume_once(b.id)?);
    schedule_at(&core, b.id, &b.updated_at, due, None)?;
    assert_eq!(
        card(&core, b.id).resume_once_at,
        Some((due + DELAY).to_rfc3339())
    );
    Ok(())
}

#[test]
fn new_observations_override_the_stop_and_recovery_removes_it_permanently() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let core = reopen_books(&dir);
    let reset = Utc::now().timestamp() + 3600;
    let known = limited(&core, 1.0, Some(reset))?;
    let unknown = limited(&core, 1.0, None)?;
    runner::update_rate_limit(&core, AgentProvider::ClaudeCode, 0.0, None);
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.0, Some(reset - 7200));
    assert_eq!(card(&core, known.id).resume_limit_at, Some(reset));
    assert!(card(&core, unknown.id).resume_limit_at_unknown);
    let reserve = |t: &Task, at| schedule(&core, t.id, &t.updated_at, at);
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, None);
    assert!(reserve(&known, Some(reset)).is_err());
    assert!(reserve(&known, None).is_err());
    let next = reset + 600;
    runner::update_rate_limit(&core, AgentProvider::Codex, 1.0, Some(next));
    assert!(reserve(&known, Some(reset)).is_err());
    reserve(&unknown, Some(next))?;
    cancel(
        &core,
        unknown.id,
        &card(&core, unknown.id).resume_once_at.unwrap(),
    )?;
    runner::update_rate_limit(&core, AgentProvider::Codex, 0.0, None);
    assert!(reserve(&known, Some(reset)).is_err());
    drop(core);
    let core = reopen_books(&dir);
    for t in [&known, &unknown] {
        let c = card(&core, t.id);
        assert!(c.resume_limit_at.is_none() && !c.resume_limit_at_unknown);
        schedule(&core, t.id, &t.updated_at, None)?;
    }
    Ok(())
}

#[test]
fn later_edits_and_provider_or_session_round_trips_cannot_restore_old_times() -> Result<()> {
    let (core, _) = core_with_sink();
    let reset = Utc::now().timestamp() + 3600;
    let changed = limited(&core, 1.0, Some(reset))?;
    let session = limited(&core, 1.0, Some(reset))?;
    let same = limited(&core, 1.0, Some(reset))?;
    let unknown = limited(&core, 1.0, None)?;
    core.store.update_task(
        changed.id,
        TaskPatch {
            detail: Some("返品を確認".into()),
            ..Default::default()
        },
    )?;
    assert!(schedule(&core, changed.id, &changed.updated_at, Some(reset)).is_err());
    // 停止の版を変えず会話だけ差し替えてから戻しても復元しない。
    for id in [Some("codex:other".to_owned()), session.session_id.clone()] {
        core.store.conn.lock().unwrap().execute(
            "UPDATE tasks SET session_id=?2 WHERE id=?1",
            params![session.id, id],
        )?;
    }
    for t in [&changed, &session] {
        assert!(card(&core, t.id).resume_limit_at.is_none());
        let current = core.store.get_task(t.id)?.unwrap();
        assert!(schedule(&core, t.id, &current.updated_at, Some(reset)).is_err());
    }
    assert_eq!(card(&core, same.id).resume_limit_at, Some(reset));
    assert!(card(&core, unknown.id).resume_limit_at_unknown);
    for p in [AgentProvider::OpenCode, AgentProvider::Codex] {
        core.store.update_settings(SettingsPatch {
            agent_provider: Some(p),
            ..Default::default()
        })?;
        assert!(card(&core, same.id).resume_limit_at.is_none());
        assert!(!card(&core, unknown.id).resume_limit_at_unknown);
        assert!(schedule(&core, same.id, &same.updated_at, Some(reset)).is_err());
    }
    Ok(())
}

#[test]
fn configured_ceiling_applies_to_both_display_and_confirmation_after_restart() -> Result<()> {
    let (core, _) = core_with_sink();
    let reset = Utc::now().timestamp() + 3600;
    let t = limited(&core, 0.95, Some(reset))?;
    let below = limited(&core, 0.94, None)?;
    assert!(!card(&core, below.id).resume_limit_at_unknown);
    assert_eq!(card(&core, t.id).resume_limit_at, Some(reset));
    let mut wf = crate::workflow::default_workflow();
    let gate = wf.nodes.iter_mut().find(|n| n.id == "ready").unwrap();
    gate.config
        .insert("rate_ceiling".into(), serde_json::json!(100));
    commands::apply_workflow(&core, Some(wf))?;
    assert!(card(&core, t.id).resume_limit_at.is_none());
    assert!(schedule(&core, t.id, &t.updated_at, Some(reset)).is_err());
    schedule(&core, t.id, &t.updated_at, None)
}

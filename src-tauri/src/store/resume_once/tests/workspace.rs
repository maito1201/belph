use super::*;
use crate::{env::Quiet, ticket_git};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .quiet()
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

fn app(dir: &Path) -> Result<SharedCore> {
    Ok(Core::new(
        Store::open(&dir.join("bookstore.db"))?,
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        dir.to_owned(),
    ))
}

struct Reservation {
    core: SharedCore,
    dir: tempfile::TempDir,
    id: i64,
    root: PathBuf,
    aside: PathBuf,
    due: DateTime<Utc>,
    reply: i64,
}

impl Reservation {
    fn missing() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let core = app(dir.path())?;
        let store = &core.store;
        store.update_settings(SettingsPatch {
            agent_provider: Some(AgentProvider::Codex),
            autopilot: Some(false),
            onboarding_done: Some(true),
            max_parallel: Some(1),
            ..Default::default()
        })?;
        let source = dir.path().join("books");
        fs::create_dir(&source)?;
        git(&source, &["init", "-q", "-b", "main"])?;
        fs::write(source.join("catalog"), "book A\n")?;
        git(&source, &["add", "catalog"])?;
        git(
            &source,
            &[
                "-c",
                "user.name=Books",
                "-c",
                "user.email=books@example.com",
                "commit",
                "-qm",
                "books",
            ],
        )?;
        let t = store.create_task(NewTask {
            title: "書籍の在庫確認".into(),
            plan: Some(crate::phases::default_rules()),
            ..Default::default()
        })?;
        let id = t.id;
        let cfg = store.git_config();
        let tickets = dir.path().join("tickets");
        fs::create_dir(&tickets)?;
        let plan = ticket_git::plan(&cfg, &source, &tickets.join("orders"), "orders", "main")?;
        let c = ticket_git::create(&cfg, &plan)?;
        store.bind_ticket_checkout(&t, &c, &ticket_git::tree(&cfg, &c)?)?;
        store.update_task(
            id,
            TaskPatch {
                session_id: Some("codex:books".into()),
                status: Some(TaskStatus::Running),
                ..Default::default()
            },
        )?;
        store.queue_instruction(id, "返品分も確認")?;
        assert_eq!(store.take_instructions(id)?, ["返品分も確認"]);
        let reply = store.pending_reply_ids(id)?[0];
        orchestrator::finalize_worker(
            &core,
            id,
            orchestrator::Outcome::Error {
                message: "HTTP 429 Too Many Requests".into(),
            },
        )?;
        let stopped = store.get_task(id)?.unwrap();
        let now = Utc::now();
        schedule_at(&core, id, &stopped.updated_at, now, None)?;
        let aside = dir.path().join("aside");
        fs::rename(&c.root, &aside)?;
        Ok(Self {
            dir,
            core,
            id,
            root: c.root,
            aside,
            due: now + DELAY,
            reply,
        })
    }

    fn wait(&self, cause: ResumeWaitCause) -> Result<()> {
        let wf = automaton::engine_workflow(&self.core)?;
        tick_at(&self.core, &wf, self.due, never)?;
        let at = self.due.to_rfc3339();
        let wait = self.core.engine.lock().unwrap().resume_waits[&self.id].clone();
        assert_eq!(wait.cause, cause);
        assert_eq!(wait.at, at);
        if cause == ResumeWaitCause::Workspace {
            assert_eq!(serde_json::to_value(wait)?["cause"], "workspace");
        }
        assert_eq!(card(&self.core, self.id).resume_once_at, Some(at));
        assert_eq!(self.core.store.pending_reply_ids(self.id)?, [self.reply]);
        assert!(!self.root.exists());
        Ok(())
    }
}

#[test]
fn original_worktree_can_return_after_restart_without_resending_the_instruction() -> Result<()> {
    let mut r = Reservation::missing()?;
    let run = r
        .core
        .runs
        .try_register_task(r.id + 1, RunControl::new())
        .unwrap();
    r.wait(ResumeWaitCause::Capacity)?;
    r.core.runs.unregister_task(r.id + 1, run);
    r.core
        .update_engine(|s| s.rate_limit_utilization = Some(1.0));
    r.wait(ResumeWaitCause::Limit)?;
    r.core.update_engine(|s| s.rate_limit_utilization = None);
    r.wait(ResumeWaitCause::Workspace)?;
    let parent = r.root.parent().unwrap();
    let other = r.dir.path().join("away");
    fs::rename(parent, &other)?;
    r.wait(ResumeWaitCause::Workspace)?;
    fs::rename(&other, parent)?;
    drop(r.core);
    r.core = app(r.dir.path())?;
    orchestrator::recover_on_startup(&r.core)?;
    r.wait(ResumeWaitCause::Workspace)?;
    fs::rename(&r.aside, &r.root)?;
    let wf = automaton::engine_workflow(&r.core)?;
    let mut calls = 0;
    tick_with_workspace(
        &r.core,
        &wf,
        r.due + Duration::minutes(1),
        |core, t, provider, key| {
            assert_eq!(provider, AgentProvider::Codex);
            assert_eq!(t.session_id.as_deref(), Some("codex:books"));
            assert!(!core.store.has_resume_once(t.id)?);
            assert_eq!(orchestrator::task_cwd(core, &t)?, r.root);
            assert!(workspace_ready(&core.store, t.id, key.unwrap())?);
            assert_eq!(core.store.pending_reply_ids(t.id)?, [r.reply]);
            assert!(core.store.claim_retry_instructions(t.id)?.is_empty());
            calls += 1;
            Ok(())
        },
    )?;
    tick_at(&r.core, &wf, r.due + Duration::minutes(2), never)?;
    assert_eq!(calls, 1);
    Ok(())
}

#[test]
fn same_path_and_git_registration_do_not_authorize_a_copied_directory() -> Result<()> {
    let r = Reservation::missing()?;
    r.wait(ResumeWaitCause::Workspace)?;
    fs::create_dir(&r.root)?;
    for name in [".git", "catalog"] {
        fs::copy(r.aside.join(name), r.root.join(name))?;
    }
    let store = &r.core.store;
    // Git のポインター・ブランチ・起点だけでは同じツリーに見える。
    ticket_git::validate(&store.git_config(), &store.ticket_checkout(r.id)?.unwrap())?;
    let wf = automaton::engine_workflow(&r.core)?;
    tick_at(&r.core, &wf, r.due + Duration::seconds(1), never)?;
    assert!(!store.has_resume_once(r.id)?);
    let history = store.list_events(r.id, 50)?;
    assert_eq!(
        history
            .iter()
            .filter(|e| e.kind == "resume_failed" && e.text.contains("予約時と異なる"))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn restored_worktree_must_still_be_on_the_reserved_branch() -> Result<()> {
    let r = Reservation::missing()?;
    r.wait(ResumeWaitCause::Workspace)?;
    fs::rename(&r.aside, &r.root)?;
    git(&r.root, &["switch", "-qc", "returns"])?;
    let wf = automaton::engine_workflow(&r.core)?;
    tick_with_workspace(
        &r.core,
        &wf,
        r.due + Duration::seconds(1),
        orchestrator::resume_once,
    )?;
    let history = r.core.store.list_events(r.id, 50)?;
    assert!(
        history
            .iter()
            .any(|e| e.kind == "resume_failed" && e.text.contains("ブランチ"))
    );
    assert!(!r.core.store.has_resume_once(r.id)?);
    Ok(())
}

#[test]
fn waiting_for_workspace_does_not_extend_the_one_hour_deadline() -> Result<()> {
    let r = Reservation::missing()?;
    r.wait(ResumeWaitCause::Workspace)?;
    let wf = automaton::engine_workflow(&r.core)?;
    tick_at(&r.core, &wf, r.due + GRACE, never)?;
    fs::rename(&r.aside, &r.root)?;
    tick_at(&r.core, &wf, r.due + GRACE + Duration::seconds(1), never)?;
    assert!(!r.core.store.has_resume_once(r.id)?);
    assert_eq!(
        r.core
            .store
            .count_events_since_progress(r.id, "resume_expired", "")?,
        1
    );
    assert_eq!(r.core.store.pending_reply_ids(r.id)?, [r.reply]);
    Ok(())
}

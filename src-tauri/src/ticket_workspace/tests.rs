use super::*;
use crate::{
    env::{ClaudeEnv, Quiet},
    events::RecordingSink,
    models::{Approval, ApprovalStatus, DiffState, NewTask, SettingsPatch, TaskPatch},
    state::SharedCore,
    taskdiff::get_task_diff,
};
use serde_json::json;
use std::{fs, process::Command, sync::Arc};

struct Shop {
    dir: tempfile::TempDir,
    core: SharedCore,
    source: PathBuf,
    parent: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let cmd = Command::new("git")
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
        cmd.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&cmd.stderr)
    );
    Ok(())
}

fn app(dir: &Path) -> Result<SharedCore> {
    Ok(Core::new(
        Store::open(&dir.join("books.db"))?,
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        dir.to_owned(),
    ))
}

fn path(p: &Path) -> String {
    p.to_str().unwrap().replace('\\', "/")
}

impl Shop {
    fn init() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("bookshop");
        let parent = dir.path().join("orders");
        fs::create_dir(&source)?;
        fs::create_dir(&parent)?;
        git(&source, &["init", "-q", "-b", "main"])?;
        git(&source, &["config", "user.name", "Books"])?;
        git(&source, &["config", "user.email", "books@example.com"])?;
        fs::write(source.join("stock.txt"), "books\n")?;
        git(&source, &["add", "."])?;
        git(&source, &["commit", "-qm", "catalog"])?;
        let core = app(dir.path())?;
        core.store.update_settings(SettingsPatch {
            default_cwd: Some(path(&source)),
            ..Default::default()
        })?;
        Ok(Self {
            dir,
            core,
            source,
            parent,
        })
    }
    fn order(&self, dir: Option<&Path>) -> Result<Task> {
        self.core.store.create_task(NewTask {
            title: "入荷分を登録".into(),
            cwd: dir.map(path),
            plan: Some(crate::phases::default_rules()),
            ..Default::default()
        })
    }
    fn legacy(&self) -> Result<(Task, Value, PathBuf)> {
        let store = &self.core.store;
        let t = self.order(Some(&self.parent))?;
        let t = store.update_task(
            t.id,
            TaskPatch {
                session_id: Some("codex:orders".into()),
                status: Some(TaskStatus::Running),
                ..Default::default()
            },
        )?;
        assert_eq!(
            store.get_task_diff_row(t.id)?.unwrap().state,
            DiffState::NotGit
        );
        let branch = format!("ticket-{}", t.id);
        let root = self.parent.join(&branch);
        let body = format!(
            "git -C {} -c core.autocrlf=input worktree add -b {branch} {} main",
            path(&self.source),
            path(&root)
        );
        let command = format!(
            r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command '{body}'"#
        );
        let input = json!({"threadId":"orders","command":command,"kind":"command","cwd":self.parent,
            "commandActions":[{"command":body,"type":"unknown"}]});
        Ok((t, input, root))
    }
    fn allow(&self, task: &Task, input: Value) -> Result<()> {
        self.core.store.insert_approval(&Approval {
            id: "create".into(),
            requester: "worker".into(),
            tool_name: "Bash".into(),
            task_id: Some(task.id),
            input,
            status: ApprovalStatus::Allowed,
            summary: "作業場所を作成".into(),
            created_at: chrono::Utc::now().to_rfc3339(),
            decided_at: None,
        })
    }
}

#[test]
fn stale_start_never_creates_or_reuses_another_destination() -> Result<()> {
    let s = Shop::init()?;
    let t = s.order(Some(&s.parent))?;
    let mut displayed = view(&s.core, t.id)?.unwrap();
    assert_eq!(displayed.state, State::Available);
    let root = displayed.root.clone();
    assert_eq!(root, s.parent.join(format!("ticket-{}", t.id)));
    displayed.root = s.source.clone();
    assert!(prepare(&s.core, &t, &displayed).is_err());
    displayed.root = root.clone();
    git(
        &s.source,
        &["commit", "--allow-empty", "-qm", "new catalog"],
    )?;
    assert!(prepare(&s.core, &t, &displayed).is_err());
    assert!(!root.exists());
    assert!(s.core.store.pending_checkout_creation(t.id)?.is_none());
    let plan = view(&s.core, t.id)?.unwrap();
    let _new = s.core.store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::Blocked),
            ..Default::default()
        },
    )?;
    assert!(prepare(&s.core, &t, &plan).is_err());
    assert!(!root.exists());
    assert!(view(&s.core, t.id)?.is_none());
    Ok(())
}

#[test]
fn fresh_start_uses_only_the_new_checkout_across_resume_and_final_diff() -> Result<()> {
    let s = Shop::init()?;
    let core = &s.core;
    let t = s.order(None)?;
    let displayed = view(core, t.id)?.unwrap();
    fs::write(s.source.join("secret.txt"), "not part of this task")?;
    prepare(core, &t, &displayed)?;
    let root = &displayed.root;
    assert!(!root.join("secret.txt").exists());
    assert!(prepare(core, &t, &displayed).is_err());
    assert!(launch(core, &t, &s.source, &mut String::new()).is_err());
    assert_eq!(cwd(core, &t)?, *root);
    assert_eq!(view(core, t.id)?.unwrap().state, State::Ready);
    let t = core.store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            session_id: Some("codex:orders".into()),
            ..Default::default()
        },
    )?;
    assert_eq!(get_task_diff(&core.store, t.id)?.state, DiffState::Empty);
    fs::write(root.join("入荷.txt"), "新刊\n")?;
    let live = get_task_diff(&core.store, t.id)?;
    assert!(live.live && !live.shared_worktree);
    assert_eq!(live.files.len(), 1);
    assert_eq!(live.files[0].path, "入荷.txt");
    let t = core.store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::NeedsYou),
            ..Default::default()
        },
    )?;
    let reopened = app(s.dir.path())?;
    assert_eq!(cwd(&reopened, &t)?, *root);
    let saved = get_task_diff(&reopened.store, t.id)?;
    assert!(!saved.live);
    assert_eq!(saved.files, live.files);
    let other = s.order(Some(root))?;
    assert!(cwd(core, &other).is_err());
    fs::create_dir(root.join("notes"))?;
    let sub = s.order(Some(&root.join("notes")))?;
    assert!(cwd(core, &sub).is_err());
    git(root, &["checkout", "--detach", "-q"])?;
    assert_eq!(view(core, t.id)?.unwrap().state, State::Missing);
    assert!(cwd(core, &t).is_err());
    assert_eq!(get_task_diff(&core.store, t.id)?.files, live.files);
    Ok(())
}

#[test]
fn crash_before_creation_presents_the_same_plan_without_creating_on_resume() -> Result<()> {
    let s = Shop::init()?;
    let t = s.order(Some(&s.parent))?;
    let planned = new_plan(&s.core, &t)?;
    s.core.store.begin_checkout_creation(&t, &planned)?;
    let core = app(s.dir.path())?;
    assert!(cwd(&core, &t).is_err());
    let shown = view(&core, t.id)?.unwrap();
    assert_eq!(shown.state, State::Available);
    assert!(!planned.root.exists());
    prepare(&core, &t, &shown)?;
    assert_eq!(cwd(&core, &t)?, planned.root);
    Ok(())
}

#[test]
fn crash_after_creation_recovers_only_the_pinned_checkout() -> Result<()> {
    let s = Shop::init()?;
    let t = s.order(Some(&s.parent))?;
    let planned = new_plan(&s.core, &t)?;
    s.core.store.begin_checkout_creation(&t, &planned)?;
    assert!(cwd(&s.core, &t).is_err());
    assert!(!planned.root.exists());
    let c = ticket_git::create(&s.core.store.git_config(), &planned)?;
    let core = app(s.dir.path())?;
    assert_eq!(view(&core, t.id)?.unwrap().state, State::Ready);
    assert_eq!(cwd(&core, &t)?, c.root);
    assert_eq!(core.store.ticket_checkout(t.id)?, Some(c));
    Ok(())
}

#[test]
fn existing_approved_checkout_recovers_paused_work_and_keeps_session_parent() -> Result<()> {
    let s = Shop::init()?;
    let (t, input, root) = s.legacy()?;
    let branch = format!("ticket-{}", t.id);
    git(
        &s.source,
        &["worktree", "add", "-b", &branch, &path(&root), "main"],
    )?;
    let store = &s.core.store;
    assert!(
        view(&s.core, t.id)?.is_none(),
        "フォルダー名だけで引き取らない"
    );
    s.allow(&t, input)?;
    fs::write(root.join("stock.txt"), "books\norders\n")?;
    git(&root, &["commit", "-qam", "orders"])?;
    fs::write(s.source.join("stock.txt"), "different catalog\n")?;
    git(&s.source, &["commit", "-qam", "later edits on main"])?;
    let paused = store.update_task(
        t.id,
        TaskPatch {
            status: Some(TaskStatus::NeedsYou),
            ..Default::default()
        },
    )?;
    assert_eq!(view(&s.core, t.id)?.unwrap().state, State::Detected);
    let diff = get_task_diff(store, t.id)?;
    assert!(!diff.live, "利用制限で停止中の差分に実行中と表示しない");
    assert_eq!((diff.additions, diff.deletions), (1, 0));
    assert_eq!(diff.files[0].path, "stock.txt");
    assert!(store.ticket_checkout(t.id)?.is_none());
    assert_eq!(cwd(&s.core, &paused)?, s.parent);
    let mut prompt = "回答".to_string();
    assert!(launch(&s.core, &paused, &s.parent, &mut prompt)?);
    assert!(prompt.contains(&branch) && prompt.contains("作成済み"));
    let record = store.ticket_checkout(t.id)?.unwrap();
    assert_eq!(record.root, root);
    git(
        &s.source,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/books/orders.git",
        ],
    )?;
    let worker_view = Task {
        cwd: Some(path(&root)),
        ..paused.clone()
    };
    for ticket in [&paused, &worker_view] {
        assert_eq!(
            crate::mcp::repo_of_task(&s.core, ticket),
            Some(("books/orders".into(), "orders".into()))
        );
    }
    let base = store.get_task_diff_row(t.id)?.unwrap().base_tree;
    assert_eq!(base, Some(ticket_git::tree(&store.git_config(), &record)?));
    Ok(())
}

#[test]
fn approval_never_creates_a_directory_and_live_confirmation_never_rebases() -> Result<()> {
    let s = Shop::init()?;
    let (t, mut input, root) = s.legacy()?;
    let command = input["command"].as_str().unwrap().to_owned();
    input["belphApproval"] = json!({"source":"codex","action":"command","target":command});
    s.allow(&t, input)?;
    let store = &s.core.store;
    assert!(cwd(&s.core, &t).is_err());
    assert!(!root.exists());
    assert!(store.ticket_checkout(t.id)?.is_none());
    git(
        &s.source,
        &[
            "worktree",
            "add",
            "-b",
            &format!("ticket-{}", t.id),
            &path(&root),
            "main",
        ],
    )?;
    after_command(&s.core, t.id, &command)?;
    let baseline = store.get_task_diff_row(t.id)?.unwrap().base_tree.unwrap();
    fs::write(root.join("ordered"), "title")?;
    after_command(&s.core, t.id, &command)?;
    assert_eq!(
        store.get_task_diff_row(t.id)?.unwrap().base_tree,
        Some(baseline)
    );
    assert_eq!(get_task_diff(store, t.id)?.files[0].path, "ordered");
    git(&root, &["checkout", "--detach", "-q"])?;
    assert!(get_task_diff(store, t.id).is_err());
    Ok(())
}

#[test]
fn mismatched_or_composite_commands_never_identify_a_workspace() -> Result<()> {
    let s = Shop::init()?;
    let (t, input, _) = s.legacy()?;
    assert!(approved(&t, &input).is_some());
    let mut modern = input.clone();
    modern.as_object_mut().unwrap().remove("kind");
    modern["belphApproval"] =
        json!({"source":"codex","action":"command","target":input["command"]});
    assert!(approved(&t, &modern).is_some());
    for (key, value) in [
        ("cwd", json!(s.source)),
        ("kind", json!("edit")),
        ("threadId", json!("other")),
        ("commandActions", json!([])),
        ("additionalPermissions", json!({})),
        ("networkApprovalContext", json!({})),
        ("belphApproval", json!({"source":"mcp"})),
    ] {
        let mut v = input.clone();
        v[key] = value;
        assert!(approved(&t, &v).is_none(), "{key}");
    }
    let body = input["commandActions"][0]["command"].as_str().unwrap();
    for altered in [
        body.replace(" -b ", " -B "),
        body.replace("ticket-", "other-"),
        body.replace(" -C ", " -C ../"),
        format!("{body};git status"),
        format!("{body}\nwhoami"),
        body.replace("core.autocrlf=input", "core.hooksPath=hooks"),
    ] {
        let mut v = input.clone();
        v["command"] = json!(altered);
        v["commandActions"][0]["command"] = json!(altered);
        assert!(approved(&t, &v).is_none(), "{altered}");
    }
    Ok(())
}

//! チケットの作業場所。依頼時の cwd、実行中の会話を開く場所、差分を読む
//! 作業ツリーを分ける。ツリーの作成は本人が表示済みの計画で開始した時だけ。
use crate::{
    gate,
    models::{AgentProvider, Executor, Task, TaskStatus},
    orchestrator,
    state::Core,
    store::Store,
    ticket_git::{self, Checkout},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum State {
    Available,
    Ready,
    Detected,
    Missing,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TaskWorkspace {
    task_id: i64,
    updated_at: String,
    state: State,
    source: PathBuf,
    root: PathBuf,
    base: String,
    branch: String,
    commit: String,
}

impl TaskWorkspace {
    fn view(task: &Task, state: State, c: &Checkout) -> Self {
        Self {
            task_id: task.id,
            updated_at: task.updated_at.clone(),
            state,
            source: c.source.clone(),
            root: c.root.clone(),
            base: c.base.clone(),
            branch: c.branch.clone(),
            commit: c.commit.clone(),
        }
    }
}

pub(crate) fn initial(t: &Task) -> bool {
    t.executor == Executor::Background
        && t.status == TaskStatus::Todo
        && t.plan.is_some()
        && t.session_id.is_none()
        && !gate::is_gate_or_fix(t)
}

fn absolute(p: Option<&str>) -> Option<&Path> {
    p.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .filter(|p| p.is_absolute())
}

fn new_plan(core: &Core, t: &Task) -> Result<Checkout> {
    let store = &core.store;
    ensure!(
        initial(t)
            && !store.has_pending_approval(t.id)?
            && !store.waiting_for_approval(t.id)?
            && store.get_task_diff_row(t.id)?.is_none(),
        "初めて着手するチケットで選べます"
    );
    let settings = store.get_settings()?;
    let default = absolute(settings.default_cwd.as_deref());
    let assigned = absolute(t.cwd.as_deref());
    ensure!(
        assigned.is_some() || t.cwd.as_deref().is_none_or(|s| s.trim().is_empty()),
        "作業場所を確認してください"
    );
    let cwd = assigned.or(default).context("作業場所がありません")?;
    let (source, parent) = if cwd.join(".git").is_dir() {
        (cwd, core.data_dir.as_path())
    } else {
        // 既存の Git 作業ツリーの内側に新たなリポジトリを作らない。
        ensure!(
            assigned.is_some() && cwd.is_dir() && outside_repository(cwd),
            "作業場所を確認してください"
        );
        (default.context("元のリポジトリがありません")?, cwd)
    };
    let root = parent.join(format!("ticket-{}", t.id));
    let cfg = store.git_config();
    let base = ticket_git::current_branch(&cfg, source)?;
    let plan = ticket_git::plan(
        &cfg,
        source,
        &root,
        &format!("belph/ticket-{}", t.id),
        &base,
    )?;
    store.check_checkout_available(t.id, &plan.root)?;
    Ok(plan)
}

fn outside_repository(path: &Path) -> bool {
    path.ancestors().all(|p| matches!(std::fs::symlink_metadata(p.join(".git")), Err(e) if e.kind()==std::io::ErrorKind::NotFound))
}

// 既存の Codex の会話で、本人が許可した単独の作成コマンドだけを照合する。
// パスの探索・シェルでの展開・許可の再利用はしない。申請だけでは成功とみなさない。
fn approved(task: &Task, input: &Value) -> Option<Checkout> {
    let sid = AgentProvider::Codex.native_session_id(task.session_id.as_deref()?)?;
    let parent = absolute(task.cwd.as_deref())?;
    let command = input["command"].as_str()?;
    if command.len() > 4096
        || input["threadId"] != sid
        || !(input["kind"] == "command"
            || (input.get("belphApproval").is_some()
                && (input.get("kind").is_none() || input["kind"] == "commandExecution")))
        || Path::new(input["cwd"].as_str()?) != parent
        || !input["networkApprovalContext"].is_null()
        || !input["additionalPermissions"].is_null()
    {
        return None;
    }
    let body = match command.split_once(" -Command '") {
        None => command,
        Some((shell, script))
            if shell.eq_ignore_ascii_case(
                r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe""#,
            ) || shell.eq_ignore_ascii_case(
                r#""C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe""#,
            ) =>
        {
            script.strip_suffix('\'')?
        }
        _ => return None,
    };
    if !body
        .chars()
        .all(|c| c.is_alphanumeric() || r" -_.:/\=".contains(c))
    {
        return None;
    }
    if let Some(meta) = input.get("belphApproval") {
        if meta["source"] != "codex" || meta["action"] != "command" || meta["target"] != command {
            return None;
        }
    } else if input["commandActions"].is_null() {
        return None;
    }
    if !input["commandActions"].is_null()
        && !matches!(input["commandActions"].as_array()?.as_slice(),
        [one] if one["type"]=="unknown" && one.as_object()?.len()==2 && (one["command"]==body || one["command"]==command))
    {
        return None;
    }
    let parts: Vec<_> = body.split(' ').collect();
    let ["git", "-C", src, args @ ..] = parts.as_slice() else {
        return None;
    };
    let args = args
        .strip_prefix(&["-c", "core.autocrlf=input"])
        .unwrap_or(args);
    let ["worktree", "add", "-b", branch, dest, base] = args else {
        return None;
    };
    let name = format!("ticket-{}", task.id);
    let source = absolute(Some(src))?;
    let root = parent.join(&name);
    if root != Path::new(dest)
        || (*branch != name && *branch != format!("belph/{name}"))
        || base.is_empty()
    {
        return None;
    }
    Some(Checkout {
        source: source.to_owned(),
        root,
        branch: (*branch).into(),
        base: (*base).into(),
        commit: String::new(),
        admin: PathBuf::new(),
    })
}

fn candidate(store: &Store, task: &Task) -> Result<Option<Checkout>> {
    if let Some(pending) = store.pending_checkout_creation(task.id)? {
        return Ok(Some(pending));
    }
    if task.executor != Executor::Background
        || task.status.is_closed()
        || gate::is_gate_or_fix(task)
        || task
            .session_id
            .as_deref()
            .and_then(|id| AgentProvider::Codex.native_session_id(id))
            .is_none()
        || task.cwd.is_none()
        || store
            .get_task_diff_row(task.id)?
            .is_some_and(|r| r.base_tree.is_some())
    {
        return Ok(None);
    }
    let mut found = None;
    for input in store.worktree_add_inputs(task.id)? {
        if let Some(one) = approved(task, &input) {
            ensure!(
                found.as_ref().is_none_or(|c| c == &one),
                "許可した作業場所が複数あります。作成先を確認してください"
            );
            found = Some(one);
        }
    }
    Ok(found)
}

fn verified(store: &Store, id: i64, plan: &Checkout) -> Result<Checkout> {
    if plan.commit.is_empty() {
        let settings = store.get_settings()?;
        ensure!(
            absolute(settings.default_cwd.as_deref()) == Some(plan.source.as_path()),
            "元のリポジトリが変わりました"
        );
    }
    let actual = ticket_git::inspect(
        &store.git_config(),
        &plan.source,
        &plan.root,
        &plan.branch,
        &plan.base,
    )?;
    ensure!(
        plan.commit.is_empty() || plan.commit == actual.commit,
        "作成時の起点が変わっています"
    );
    store.check_checkout_available(id, &actual.root)?;
    Ok(actual)
}

pub(crate) fn view(core: &Core, id: i64) -> Result<Option<TaskWorkspace>> {
    let task = orchestrator::get_task(core, id)?;
    let store = &core.store;
    let view = if let Some(c) = store.ticket_checkout(id)? {
        let state = if ticket_git::validate(&store.git_config(), &c).is_ok() {
            State::Ready
        } else {
            State::Missing
        };
        TaskWorkspace::view(&task, state, &c)
    } else if let Some(plan) = candidate(store, &task)? {
        match verified(store, id, &plan) {
            Ok(c) => TaskWorkspace::view(
                &task,
                if plan.commit.is_empty() {
                    State::Detected
                } else {
                    State::Ready
                },
                &c,
            ),
            // 予定を記録した直後・作成前に終了した場合。新規作成が依然可能であることを
            // Git に照会し、作成先・ブランチ・起点を改めて本人に提示する。
            Err(_)
                if !plan.commit.is_empty()
                    && new_plan(core, &task).is_ok_and(|new| new == plan) =>
            {
                TaskWorkspace::view(&task, State::Available, &plan)
            }
            // 初回の許可から git の実行までに一度 running に戻る。まだ作成失敗ではない。
            Err(_)
                if plan.commit.is_empty()
                    && task.status == TaskStatus::Running
                    && !plan.root.join(".git").is_file() =>
            {
                return Ok(None);
            }
            Err(_) => TaskWorkspace::view(&task, State::Missing, &plan),
        }
    } else if initial(&task)
        && !core.runs.is_task_running(id)
        && let Ok(c) = new_plan(core, &task)
    {
        TaskWorkspace::view(&task, State::Available, &c)
    } else {
        return Ok(None);
    };
    Ok(Some(view))
}

fn bind(store: &Store, t: &Task, c: &Checkout) -> Result<()> {
    let tree = ticket_git::tree(&store.git_config(), c)?;
    store.bind_ticket_checkout(t, c, &tree)
}

// app からは表示済みの情報を比較にだけ使う。実行の引数は全て同じチケットから再決定する。
pub(crate) fn prepare(core: &Core, t: &Task, displayed: &TaskWorkspace) -> Result<()> {
    let store = &core.store;
    ensure!(
        store.ticket_checkout(t.id)?.is_none(),
        "作業場所が変わりました。もう一度確認してください"
    );
    let plan = new_plan(core, t)?;
    ensure!(
        &TaskWorkspace::view(t, State::Available, &plan) == displayed,
        "作成先または起点が変わりました。もう一度確認してください"
    );
    if let Some(old) = candidate(store, t)? {
        ensure!(
            plan == old && orchestrator::get_task(core, t.id)?.updated_at == t.updated_at,
            "作成先または起点が変わりました。もう一度確認してください"
        );
    } else {
        store.begin_checkout_creation(t, &plan)?;
    }
    let c = match ticket_git::create(&store.git_config(), &plan) {
        Ok(c) => c,
        Err(e) => {
            if matches!(std::fs::symlink_metadata(&plan.root),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                store.cancel_checkout_creation(t.id)?;
            }
            return Err(e);
        }
    };
    bind(store, t, &c)
}

pub(crate) fn preview(store: &Store, t: &Task) -> Result<Option<Checkout>> {
    candidate(store, t)?
        .map(|plan| verified(store, t.id, &plan))
        .transpose()
}

// 起動時、または実行役のコマンド成功時にのみ追加記録する。
// 親の中で始まった会話はそこで開き、実装と QA の場所は子に固定する。
fn recover(store: &Store, t: &Task) -> Result<Option<Checkout>> {
    if let Some(c) = store.ticket_checkout(t.id)? {
        return Ok(Some(c));
    }
    if let Some(plan) = store.pending_checkout_creation(t.id)?
        && !plan.root.exists()
    {
        anyhow::bail!("作成前に中断しました。専用の作業場所を選び直してください")
    }
    let Some(c) = preview(store, t)
        .context("専用の作業場所を確認できません。作成先とブランチを確認してください")?
    else {
        return Ok(None);
    };
    bind(store, t, &c)?;
    Ok(Some(c))
}

pub(crate) fn after_command(core: &Core, id: i64, command: &str) -> Result<()> {
    if command.contains("worktree add -b ") && core.store.ticket_checkout(id)?.is_none() {
        let t = orchestrator::get_task(core, id)?;
        if t.status == TaskStatus::Running && recover(&core.store, &t)?.is_some() {
            core.emit_tasks();
        }
    }
    Ok(())
}

fn run_dir(store: &Store, t: &Task, c: &Checkout) -> Result<PathBuf> {
    if store.checkout_uses_parent(t.id)? {
        let parent = absolute(t.cwd.as_deref()).context("元の会話の場所を確認できません")?;
        ensure!(
            parent.canonicalize()?
                == c.root
                    .parent()
                    .context("作業場所の親を確認できません")?
                    .canonicalize()?,
            "元の会話の場所が変わりました"
        );
        Ok(parent.to_owned())
    } else {
        Ok(c.root.clone())
    }
}

pub(crate) fn check_owner(store: &Store, id: i64, path: &Path) -> Result<()> {
    let canonical = path.canonicalize().context("作業場所を確認できません")?;
    #[cfg(windows)]
    let canonical = canonical
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(PathBuf::from)
        .unwrap_or(canonical);
    if let Some(other) = store.checkout_owner(&canonical)? {
        ensure!(
            other == id,
            "ここは #{other} 専用の作業場所です。別の場所を指定してください"
        );
    }
    Ok(())
}

pub(crate) fn cwd(core: &Core, t: &Task) -> Result<PathBuf> {
    let store = &core.store;
    if let Some(c) = recover(store, t)? {
        ticket_git::validate(&store.git_config(), &c).context(
            "専用の作業場所またはブランチが変わりました。元に戻してから再開してください",
        )?;
        return run_dir(store, t, &c);
    }
    let settings = store.get_settings()?;
    let path = orchestrator::resolve_cwd(
        t.cwd.as_deref(),
        settings.default_cwd.as_deref(),
        &core.workspace_dir(),
        &core.env.home,
    )?;
    check_owner(store, t.id, &path)?;
    Ok(path)
}

// 実行枠を確保する前に決めた作業場所が、別の起動操作で置き換わっていないか再照合する。
pub(crate) fn launch(core: &Core, t: &Task, cwd: &Path, prompt: &mut String) -> Result<bool> {
    let store = &core.store;
    if let Some(c) = store.ticket_checkout(t.id)? {
        ensure!(
            run_dir(store, t, &c)? == cwd,
            "作業場所が変わりました。最新の内容を確認してください"
        );
        let data = serde_json::json!({"cwd":c.root,"branch":c.branch});
        prompt.push_str(&format!("\nこのチケットの作業ツリーは作成済みです。実装・修正・検証には次の場所とブランチを使ってください。元のリポジトリや別チケットのファイルは編集しないでください。作業場所が違う場合は新規作成や切り替えをせず報告してください。\n{data}"));
        return Ok(true);
    }
    ensure!(
        store.pending_checkout_creation(t.id)?.is_none(),
        "専用の作業場所を確認中です"
    );
    check_owner(store, t.id, cwd)?;
    Ok(false)
}

pub(crate) fn validate_diff(store: &Store, id: i64, root: &Path) -> Result<()> {
    if let Some(c) = store.ticket_checkout(id)? {
        ensure!(c.root == root, "差分の記録先が異なります");
        ticket_git::validate(&store.git_config(), &c)?;
    } else if root.is_dir() {
        check_owner(store, id, root)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

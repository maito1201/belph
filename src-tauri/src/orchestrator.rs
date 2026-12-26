//! タスクの実行・収集・自動運転。担当: Agent B（claude engine）

use crate::desktop::{self, Brief};
use crate::gate;
use crate::mcp::McpScope;
use crate::models::{AgentProvider, DevPhase, Executor, RunSource, RunState, Task, TaskPatch, TaskStatus};
use crate::prompts;
use crate::runlog;
use crate::runner::{self, RunControl, RunKind, RunMsg, RunSpec, SessionMode};
use crate::sessions::{self, Holder};
use crate::state::{Core, SharedCore};
use crate::stream::{self, StreamEvent};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// チケットの一言の上限
const STATUS_LINE_MAX: usize = 40;
const RESULT_MAX: usize = 300;
const NEEDS_CHECK: &str = "結果を確認してください";
/// 人が手で完了にしたチケットの結果（結果が空の時だけ書く）
const MANUAL_DONE: &str = "手動で完了にしました";
/// 人や秘書が止めたチケットの blocker の結び。自動では再開しない印（推進役も触らない）
pub(crate) const STOPPED_BLOCKER_SUFFIX: &str = "。再開するときはアシスタントに伝えてください";

/// worker が mcp の report ツールで送ってくる進捗
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerReport {
    /// running | needs_you | blocked | done
    pub state: TaskStatus,
    /// 今の一言（目安30字）
    pub status_line: String,
    pub needs: Option<String>,
    pub blocker: Option<String>,
    pub result: Option<String>,
    /// 開発の工程を進めた（戻した）時の、今の工程
    pub phase: Option<DevPhase>,
    /// 終えた工程で決めたことの要約と、その置き場所
    pub phase_note: Option<String>,
}

/// 先頭 max 字で切る（切ったら "…" を付ける）
pub(crate) fn clip(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() { format!("{head}…") } else { head }
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub(crate) fn get_task(core: &Core, task_id: i64) -> Result<Task> {
    core.store.get_task(task_id)?.ok_or_else(|| anyhow!("タスク #{task_id} が見つかりません"))
}

/// 作業ディレクトリ: task.cwd → settings.default_cwd → workspace（無ければ作る）。指定先が無ければエラー
pub fn resolve_cwd(task_cwd: Option<&str>, default_cwd: Option<&str>, workspace: &Path, home: &Path) -> Result<PathBuf> {
    let chosen = [task_cwd, default_cwd].into_iter().flatten().map(str::trim).find(|s| !s.is_empty());
    match chosen {
        Some(p) => {
            let path = match p.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None if p == "~" => home.to_path_buf(),
                None => PathBuf::from(p),
            };
            if !path.is_dir() {
                bail!("作業ディレクトリ {} が見つかりません", path.display());
            }
            Ok(path)
        }
        None => {
            std::fs::create_dir_all(workspace)?;
            Ok(workspace.to_path_buf())
        }
    }
}

pub(crate) fn task_cwd(core: &Core, task: &Task) -> Result<PathBuf> {
    let settings = core.store.get_settings()?;
    resolve_cwd(task.cwd.as_deref(), settings.default_cwd.as_deref(), &core.workspace_dir(), &core.env.home)
}

/// 着手させる。background は claude -p を裏で動かす（セッションがあれば --resume で続きから）。
/// desktop は Claude Desktop の会話に依頼する（desktop.rs）。executor=human のタスク・実行中のタスクはエラー。
pub async fn start_task(core: &SharedCore, task_id: i64, instructions: Option<String>) -> anyhow::Result<Task> {
    let task = get_task(core, task_id)?;
    if task.executor == Executor::Human {
        bail!("#{task_id} はあなたが担当するタスクなので、AI では着手しません");
    }
    // 設定 desktop_sessions が OFF なら、まだ Desktop に会話を作っていない desktop のチケットは background で進める
    let task = if task.executor == Executor::Desktop && task.session_id.is_none() && executor_for(core, Executor::Desktop)? != Executor::Desktop {
        let t = core.store.update_task(task_id, TaskPatch { executor: Some(Executor::Background), ..Default::default() })?;
        core.store.add_event(task_id, "note", "Claude Desktop の会話を使わない設定なので、バックグラウンドで進める")?;
        t
    } else {
        task
    };
    if task.executor == Executor::Desktop {
        return desktop::delegate_in_background(core, task_id, Brief::Start(non_empty(instructions)));
    }
    if core.runs.is_task_running(task_id) {
        bail!("#{task_id} はすでに実行中です");
    }
    let provider = runner::ensure_ready(core)?;
    let cwd = task_cwd(core, &task)?;
    let instructions = non_empty(instructions);
    // 検品は着手のたびに新しい会話で確かめる。中断・人が新着に戻した後も、前の会話と結論を引き継がない
    let session_id = if task.source == gate::SOURCE_GATE {
        gate::begin_fresh_check(core, &task)?;
        None
    } else {
        task.session_id.as_deref().and_then(|id| provider.native_session_id(id))
    };
    let (session, prompt, system) = match session_id {
        Some(sid) => {
            let prompt = instructions.unwrap_or_else(prompts::worker_resume_prompt);
            (SessionMode::Resume(sid.to_string()), prompt, None)
        }
        None => {
            let settings = core.store.get_settings()?;
            let resolved = Task { cwd: Some(cwd.to_string_lossy().into_owned()), ..task.clone() };
            let mut prompt = prompts::worker_initial_prompt(&resolved, instructions.as_deref(), resolved.stages());
            if provider == AgentProvider::ClaudeCode && poteto_mode_for(core, &task)?.is_some() {
                prompt = prompts::with_poteto_mode(&prompt);
            }
            let system = prompts::worker_system_prompt(&task, &settings.auto_prompts.effective().autonomy, &settings.work_profile);
            (SessionMode::New(uuid::Uuid::new_v4().to_string()), prompt, Some(system))
        }
    };
    let started = launch(core, task, cwd, session, prompt, system, provider)?;
    log_err(core.store.add_event(task_id, "status", "着手").map(drop));
    Ok(started)
}

/// AI に任せる仕事の実行役。設定 desktop_sessions が OFF なら desktop を background に読み替える
pub(crate) fn executor_for(core: &Core, requested: Executor) -> Result<Executor> {
    if requested == Executor::Desktop {
        let settings = core.store.get_settings()?;
        if settings.agent_provider != AgentProvider::ClaudeCode || !settings.desktop_sessions {
            return Ok(Executor::Background);
        }
    }
    Ok(requested)
}

/// 設定 pstack が ON なら、実行役に読ませる poteto-mode の SKILL.md。検品の確認役は対象外。
/// ON なのに pstack が入っていなければ、黙って素の手順で進めずエラーにする
pub(crate) fn poteto_mode_for(core: &Core, task: &Task) -> Result<Option<PathBuf>> {
    if !core.store.get_settings()?.pstack || task.source == gate::SOURCE_GATE {
        return Ok(None);
    }
    crate::env::find_poteto_mode(&core.env.home).map(Some).ok_or_else(|| anyhow!(crate::env::PSTACK_NOT_FOUND))
}

/// needs_you のタスクに人の返事を渡して再開する（--resume）
pub async fn reply_to_task(core: &SharedCore, task_id: i64, message: String) -> anyhow::Result<Task> {
    let task = get_task(core, task_id)?;
    if let Some(question) = task.needs.as_deref().filter(|n| task.plan.is_none() && n.starts_with(prompts::PLAN_NEEDS_PREFIX)) {
        return answer_planner(core, &task, question, &message);
    }
    if task.executor == Executor::Desktop {
        // Desktop の会話は作業中でも受け取れる（次のターンで読まれる）
        let message = non_empty(Some(message)).ok_or_else(|| anyhow!("返事が空です"))?;
        let t = desktop::delegate_in_background(core, task_id, Brief::Reply(message.clone()))?;
        log_err(core.store.add_event(task_id, "note", &format!("自分: {message}")).map(drop));
        return Ok(t);
    }
    let Some(sid) = task.session_id.clone() else {
        bail!("#{task_id} にはまだセッションがありません。先に着手させてください");
    };
    if core.runs.is_task_running(task_id) {
        bail!("#{task_id} は実行中です。止まってから返事を渡してください");
    }
    let message = non_empty(Some(message)).ok_or_else(|| anyhow!("返事が空です"))?;
    let provider = runner::ensure_ready(core)?;
    let prompt = prompts::worker_reply_prompt(&message);
    let updated = match provider.native_session_id(&sid) {
        Some(id) => {
            let cwd = task_cwd(core, &task)?;
            let started = launch(core, task, cwd, SessionMode::Resume(id.to_string()), prompt, None, provider)?;
            log_err(core.store.add_event(task_id, "status", "返事を受けて再開").map(drop));
            started
        }
        None => start_task(core, task_id, Some(prompt)).await?,
    };
    log_err(core.store.add_event(task_id, "note", &format!("自分: {message}")).map(drop));
    Ok(updated)
}

/// 計画役の質問への返事。実行役の会話はまだ無いので、質問と返事をチケットの内容に足して新着に戻す（計画役が読み直して決める）
fn answer_planner(core: &SharedCore, task: &Task, question: &str, message: &str) -> Result<Task> {
    let message = message.trim();
    if message.is_empty() {
        bail!("返事が空です");
    }
    let question = question.trim_start_matches(prompts::PLAN_NEEDS_PREFIX).trim_end_matches(prompts::PLAN_NEEDS_HOWTO);
    let detail = format!("{}\n\n## 着手前の質問と利用者の返事\n質問: {question}\n\n返事: {message}", task.detail.trim_end()).trim_start().to_string();
    // 人が書き込んだ履歴（note）があると、計画役にもう一度渡る
    core.store.add_event(task.id, "note", &format!("自分: {message}"))?;
    let updated = core.store.update_task(
        task.id,
        TaskPatch { detail: Some(detail), status: Some(TaskStatus::Todo), needs: Some(String::new()), ..Default::default() },
    )?;
    core.emit_tasks();
    Ok(updated)
}

/// worker を起動して running にし、監視を始める
fn launch(
    core: &SharedCore,
    task: Task,
    cwd: PathBuf,
    session: SessionMode,
    prompt: String,
    system: Option<String>,
    provider: AgentProvider,
) -> Result<Task> {
    let id = task.id;
    let settings = core.store.get_settings()?;
    let control = RunControl::new();
    let run_id = core.runs.try_register_task(id, control.clone()).ok_or_else(|| anyhow!("#{id} はすでに実行中です"))?;
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd: cwd.clone(),
        prompt: Some(prompt),
        session: session.clone(),
        name: Some(format!("Belph #{id} {}", task.title)),
        append_system_prompt: system,
        scope: McpScope::Task(id),
        model: settings.agent_model(provider, false),
        stream_input: false,
        include_partial: false,
        can_ask: true,
    };
    let running = match runner::spawn_with_core(core, provider, &spec, control.clone()) {
        Ok(r) => r,
        Err(e) => {
            core.runs.unregister_task(id, run_id);
            return Err(e);
        }
    };
    let mut patch = TaskPatch {
        status: Some(TaskStatus::Running),
        activity: Some(String::new()),
        needs: Some(String::new()),
        blocker: Some(String::new()),
        ..Default::default()
    };
    if task.status_line.trim().is_empty() {
        patch.status_line = Some("着手しました".into());
    }
    if let SessionMode::New(sid) = &session {
        if provider == AgentProvider::ClaudeCode {
            patch.session_id = Some(sid.clone());
        }
        // 後から --resume / Desktop で開く時に同じ場所で開けるよう、決まった作業ディレクトリを残す
        if task.cwd.is_none() {
            patch.cwd = Some(cwd.to_string_lossy().into_owned());
        }
    }
    // 監視より先に running にする（すぐ終わった時の確定処理が running を前提にするため）
    let updated = match core.store.update_task(id, patch) {
        Ok(t) => t,
        Err(e) => {
            control.kill();
            core.runs.unregister_task(id, run_id);
            return Err(e);
        }
    };
    let (node, name) = crate::automaton::worker_node(core, id);
    let log = runlog::begin_ai(core, RunSource::Work, &node, &name, Some(id), vec![format!("#{id} {}", task.title)]);
    tokio::spawn(monitor_worker(core.clone(), id, run_id, log, control, running.rx, provider));
    core.emit_tasks();
    Ok(updated)
}

/// worker の最後の result
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub ok: bool,
    pub text: String,
    pub permission_denials: usize,
}

/// worker の最後のターン要約
#[derive(Debug, Clone, PartialEq)]
pub struct TurnSummary {
    pub category: String,
    pub needs_action: String,
}

/// worker が最終 report をせずに終わった時の扱い
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done { result: String },
    NeedsYou { needs: String },
    Error { message: String },
    /// --resume した会話が無かった。セッションを捨てて最初からやり直す
    ConversationLost,
}

pub fn decide_outcome(result: Option<&RunResult>, summary: Option<&TurnSummary>, code: Option<i32>, stderr_tail: &str) -> Outcome {
    let stderr_line = || stderr_tail.lines().rev().map(str::trim).find(|l| !l.is_empty()).map(String::from);
    let Some(r) = result else {
        if stream::is_missing_conversation(stderr_tail) {
            return Outcome::ConversationLost;
        }
        let why = stderr_line().unwrap_or_else(|| format!("終了コード {}", code.map_or("不明".into(), |c| c.to_string())));
        return Outcome::Error { message: clip(&why, 200) };
    };
    if !r.ok {
        if stream::is_missing_conversation(&r.text) || stream::is_missing_conversation(stderr_tail) {
            return Outcome::ConversationLost;
        }
        let why = non_empty(Some(r.text.clone())).or_else(stderr_line).unwrap_or_else(|| "原因不明".into());
        return Outcome::Error { message: clip(&why, 200) };
    }
    let needs_action = summary.map(|s| s.needs_action.trim()).filter(|s| !s.is_empty());
    if let Some(n) = needs_action {
        return Outcome::NeedsYou { needs: n.to_string() };
    }
    if r.permission_denials > 0 {
        return Outcome::NeedsYou { needs: format!("許可されなかった操作があります。{NEEDS_CHECK}") };
    }
    if summary.is_some_and(|s| s.category == "completed") {
        return Outcome::Done { result: clip(r.text.trim(), RESULT_MAX) };
    }
    Outcome::NeedsYou { needs: NEEDS_CHECK.into() }
}

/// worker のツール呼び出しをチケットの activity（直近の動き）にする。Belph 自身のツールは None
pub fn worker_activity(name: &str, input: &Value) -> Option<String> {
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let file_name = |k: &str| Path::new(field(k)).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    if name.starts_with("mcp__belph__") {
        return None;
    }
    Some(match name {
        "Bash" => clip(field("command").lines().next().unwrap_or(""), 40),
        "Read" | "Edit" | "Write" => format!("{name} {}", file_name("file_path")),
        "WebFetch" => {
            let url = field("url");
            let host = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("");
            format!("WebFetch {host}")
        }
        "Grep" => format!("Grep {}", clip(field("pattern"), 40)),
        _ => match name.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
            Some((server, tool)) => format!("{server}: {tool}"),
            None => name.to_string(),
        },
    })
}

async fn monitor_worker(core: SharedCore, id: i64, run_id: u64, log: Option<i64>, control: Arc<RunControl>, mut rx: mpsc::UnboundedReceiver<RunMsg>, provider: AgentProvider) {
    let mut last_activity = String::new();
    let mut summary: Option<TurnSummary> = None;
    let mut result: Option<RunResult> = None;
    let mut exit: Option<(Option<i32>, String, bool)> = None;
    while let Some(msg) = rx.recv().await {
        match msg {
            RunMsg::Event(StreamEvent::Init { session_id, .. }) if provider != AgentProvider::ClaudeCode && !control.is_killed() => {
                let patch = TaskPatch { session_id: Some(provider.session_id(&session_id)), ..Default::default() };
                log_err(core.store.update_task(id, patch).map(drop));
                core.emit_tasks();
            }
            RunMsg::Event(StreamEvent::ToolUse { name, input, .. }) => {
                if control.is_killed() {
                    continue;
                }
                if let Some(act) = worker_activity(&name, &input) {
                    log_err(core.store.add_event(id, "tool", &act).map(drop));
                    runlog::act(&core, log, &act);
                    if act != last_activity && is_running(&core, id) {
                        log_err(core.store.update_task(id, TaskPatch { activity: Some(act.clone()), ..Default::default() }).map(drop));
                        core.emit_tasks();
                        last_activity = act;
                    }
                }
            }
            RunMsg::Event(StreamEvent::TurnSummary { category, detail, needs_action }) => {
                if !control.is_killed() && !detail.trim().is_empty() && is_running(&core, id) {
                    let line = clip(detail.trim(), STATUS_LINE_MAX);
                    log_err(core.store.update_task(id, TaskPatch { status_line: Some(line), ..Default::default() }).map(drop));
                    core.emit_tasks();
                }
                summary = Some(TurnSummary { category, needs_action });
            }
            RunMsg::Event(StreamEvent::RateLimit { utilization: Some(u) }) => runner::update_rate_limit(&core, provider, u),
            RunMsg::Event(StreamEvent::Result { ok, text, cost_usd, permission_denials, .. }) => {
                if cost_usd > 0.0 {
                    log_err(core.store.add_task_cost(id, cost_usd));
                }
                result = Some(RunResult { ok, text, permission_denials });
            }
            RunMsg::Event(_) => {}
            RunMsg::Exited { code, stderr_tail, killed } => {
                exit = Some((code, stderr_tail, killed));
                break;
            }
        }
    }
    let (code, stderr_tail, killed) = exit.unwrap_or((None, String::new(), control.is_killed()));
    if killed {
        runlog::end_ai(&core, log, RunState::Stopped, "途中で止めた");
        core.runs.unregister_task(id, run_id);
        return; // stop_task / update_task が状態を決める
    }
    let outcome = decide_outcome(result.as_ref(), summary.as_ref(), code, &stderr_tail);
    // 再開するかは実行枠を持ったまま決める。その間に人が止めたら（kill の印）再開しない
    let guarded = guard_done(&core, id, outcome);
    // 次の着手を受け付けられるよう、確定より先に実行枠を外す
    core.runs.unregister_task(id, run_id);
    if control.is_killed() {
        runlog::end_ai(&core, log, RunState::Stopped, "途中で止めた");
        return;
    }
    let (state, text) = match &guarded {
        Ok(Guarded::Retry(_)) => (RunState::Done, "受け入れ要件の結果が無いので、出し直させる".to_string()),
        Ok(Guarded::Finalize(o)) => run_end(&core, id, o),
        Err(e) => (RunState::Error, format!("{e:#}")),
    };
    runlog::end_ai(&core, log, state, &text);
    let outcome = match guarded {
        Ok(Guarded::Retry(nudge)) => match Box::pin(start_task(&core, id, Some(nudge))).await {
            Ok(_) => return,
            Err(e) => Outcome::Error { message: format!("受け入れ要件の報告を促す再開に失敗しました: {e:#}") },
        },
        Ok(Guarded::Finalize(o)) => o,
        Err(e) => {
            log::error!("{e:#}");
            return;
        }
    };
    log_err(finalize_worker(&core, id, outcome));
}

/// 実行の記録に残す終わり方。実行役が自分で報告して状態を変えていれば（running でない）、その報告の一言
fn run_end(core: &Core, id: i64, outcome: &Outcome) -> (RunState, String) {
    if let Outcome::Error { message } = outcome {
        return (RunState::Error, message.clone());
    }
    let reported = core.store.get_task(id).ok().flatten().filter(|t| t.status != TaskStatus::Running);
    let text = match (reported, outcome) {
        (Some(t), _) => t.status_line,
        (None, Outcome::Done { result }) => result.clone(),
        (None, Outcome::NeedsYou { needs }) => format!("人に回した: {needs}"),
        (None, _) => "会話が見つからないので、最初からやり直す".into(),
    };
    (RunState::Done, text)
}

/// 工程の決まりに従うタスクの実行役が、受け入れ要件の結果を受け取られないまま「終わった」と言って終了した時の扱い
pub(crate) enum Guarded {
    /// この指示で同じ会話を再開して、受け入れ要件を付けた done を出させる
    Retry(String),
    /// そのまま確定する（回数を使い切った時は人に回す）
    Finalize(Outcome),
}

/// 受け入れ要件の報告を促して再開する回数の上限
pub(crate) const MAX_ACCEPTANCE_RETRIES: usize = 2;
const ACCEPTANCE_RETRY_EVENT: &str = "受け入れ要件の結果を出さずに終了したので、出し直すよう促して再開";

pub(crate) fn guard_done(core: &Core, id: i64, outcome: Outcome) -> Result<Guarded> {
    let task = get_task(core, id)?;
    if !matches!(outcome, Outcome::Done { .. }) || task.status != TaskStatus::Running || !crate::phases::governed(&task) {
        return Ok(Guarded::Finalize(outcome));
    }
    // 数えるのは、工程が動いた・人が返事した後の分だけ（進んでいる間・人が続けさせた後は、また促せる）
    let tried = core.store.count_events_since_progress(id, "progress", ACCEPTANCE_RETRY_EVENT)?;
    if tried >= MAX_ACCEPTANCE_RETRIES {
        return Ok(Guarded::Finalize(Outcome::NeedsYou {
            needs: format!("{tried}回促しても受け入れ要件の結果が出ないまま終わりました。履歴を見て、続けさせるか完了にするか決めてください"),
        }));
    }
    core.store.add_event(id, "progress", &format!("{ACCEPTANCE_RETRY_EVENT}（{}/{MAX_ACCEPTANCE_RETRIES}）", tried + 1))?;
    Ok(Guarded::Retry(prompts::acceptance_nudge(id, false)))
}

fn is_running(core: &Core, id: i64) -> bool {
    core.store.get_task(id).ok().flatten().is_some_and(|t| t.status == TaskStatus::Running)
}

fn log_err(r: Result<()>) {
    if let Err(e) = r {
        log::error!("{e:#}");
    }
}

/// 待てば直るエラー（API の混雑・一時的な障害・通信の失敗・時間切れ）。人や推進役が判断することは無い
pub(crate) fn is_transient(message: &str) -> bool {
    let m = message.to_lowercase();
    ["overloaded", "api error: 5", "529", "503", "502", "rate limit", "rate_limit", "timed out", "timeout", "econnreset", "network", "socket hang up", "internal server error"]
        .iter()
        .any(|k| m.contains(k))
}

/// プロセス終了時の確定。worker が最終 report 済み（running でない）なら activity を消すだけ
pub(crate) fn finalize_worker(core: &SharedCore, id: i64, outcome: Outcome) -> Result<()> {
    let task = get_task(core, id)?;
    if task.status != TaskStatus::Running {
        if !task.activity.is_empty() {
            core.store.update_task(id, TaskPatch { activity: Some(String::new()), ..Default::default() })?;
            core.emit_tasks();
        }
        return Ok(());
    }
    let mut patch = TaskPatch { activity: Some(String::new()), ..Default::default() };
    match &outcome {
        Outcome::Done { result } => {
            patch.status = Some(TaskStatus::Done);
            patch.result = Some(result.clone());
            core.store.add_event(id, "result", result)?;
        }
        Outcome::NeedsYou { needs } => {
            patch.status = Some(TaskStatus::NeedsYou);
            patch.needs = Some(needs.clone());
            core.store.add_event(id, "status", &format!("要対応: {needs}"))?;
        }
        // オートメーションの図が引き受けたら（一時的なエラーのやり直しなど）、人に回さない
        Outcome::Error { message } if crate::automaton::on_run_error(core, id, message)? => return Ok(()),
        Outcome::Error { message } => {
            patch.status = Some(TaskStatus::NeedsYou);
            patch.needs = Some(format!("エラーで止まりました: {message}"));
            core.store.add_event(id, "error", message)?;
        }
        Outcome::ConversationLost => {
            patch.status = Some(TaskStatus::Todo);
            patch.session_id = Some(String::new());
            patch.status_line = Some("会話が見つからないので最初からやり直します".into());
            core.store.add_event(id, "error", "再開しようとした会話が見つかりませんでした")?;
        }
    }
    let t = core.store.update_task(id, patch)?;
    core.emit_tasks();
    match &outcome {
        Outcome::Done { .. } => core.toast("done", format!("#{id} {}", t.title), Some(id)),
        Outcome::NeedsYou { needs } => core.toast("needs_you", format!("#{id} {needs}"), Some(id)),
        Outcome::Error { .. } => core.toast("error", format!("#{id} {} がエラーで停止しました", t.title), Some(id)),
        Outcome::ConversationLost => {}
    }
    Ok(())
}

/// 実行中なら止めて承認待ちを片付ける。止めた実行の RunControl を返す
/// 実行中の worker を止めて終了を待つ（最大5秒）。状態は変えない（呼び出し側が決める）
pub(crate) async fn halt_and_wait(core: &Core, task_id: i64) {
    if let Some(control) = halt(core, task_id)
        && !control.wait_exited(Duration::from_secs(5)).await
    {
        log::warn!("#{task_id} の停止を待ちきれませんでした");
    }
}

fn halt(core: &Core, task_id: i64) -> Option<Arc<RunControl>> {
    let control = core.runs.kill_task(task_id);
    core.approvals.expire_for_task(core, task_id);
    control
}

/// 実行を止める。承認待ちは expired にする。状態は blocked にして（自動運転で再開させない）理由を書く
pub async fn stop_task(core: &SharedCore, task_id: i64, reason: Option<String>) -> anyhow::Result<Task> {
    get_task(core, task_id)?;
    halt(core, task_id);
    // 手で止めたものは blocked にして、自動運転が再開しないようにする（再起動後も保つ）。
    // 再開は秘書への依頼（start_task）で行う
    let line = non_empty(reason).unwrap_or_else(|| "停止しました".into());
    let t = core.store.update_task(
        task_id,
        TaskPatch {
            status: Some(TaskStatus::Blocked),
            activity: Some(String::new()),
            status_line: Some(clip(&line, STATUS_LINE_MAX)),
            blocker: Some(format!("{line}{STOPPED_BLOCKER_SUFFIX}")),
            needs: Some(String::new()),
            ..Default::default()
        },
    )?;
    core.store.unqueue_work(task_id)?;
    core.store.add_event(task_id, "status", &format!("停止: {line}"))?;
    core.emit_tasks();
    Ok(t)
}

/// 人が手で完了にする（秘書を介さない直接操作）。実行中なら先に止める（止めないと遅れた report で状態が戻る）。
/// 検品のチケットは「この head は人が見て良しとした」扱いにし、ゲートは新しい push まで差し戻さない（gate::MANUAL_OK）
pub async fn complete_task(core: &SharedCore, task_id: i64) -> anyhow::Result<Task> {
    let before = get_task(core, task_id)?;
    if before.status.is_closed() {
        bail!("#{task_id} はすでに{}です", crate::mcp::status_label(before.status));
    }
    halt_and_wait(core, task_id).await;
    let result = if before.source == gate::SOURCE_GATE {
        Some(gate::MANUAL_OK.to_string())
    } else if before.result.as_deref().unwrap_or("").is_empty() {
        Some(MANUAL_DONE.to_string())
    } else {
        None
    };
    let t = core.store.update_task(
        task_id,
        TaskPatch {
            status: Some(TaskStatus::Done),
            result,
            // 前の状況（「権限待ち」など）を完了のチケットに残さない
            status_line: Some("手動で完了".into()),
            activity: Some(String::new()),
            needs: Some(String::new()),
            blocker: Some(String::new()),
            ..Default::default()
        },
    )?;
    core.store.add_event(task_id, "status", &format!("{} → 完了（手動）", crate::mcp::status_label(before.status)))?;
    core.emit_tasks();
    Ok(t)
}

/// タスクのセッションを Claude Desktop で開く（claude --desktop --resume <id>）。
/// worker が実行中なら開かない（実行中の会話は claude が開くのを拒否する。止めるかは人が決める）。
/// 開けたら executor=desktop, status=needs_you にする。開けなければ状態は変えず、手で開くコマンドをエラーに添える
pub async fn open_in_desktop(core: &SharedCore, task_id: i64) -> anyhow::Result<Task> {
    let task = get_task(core, task_id)?;
    let Some(sid) = task.session_id.clone() else {
        bail!("まだ会話がありません。アシスタントに「#{task_id} を着手して」と依頼すると、準備後に Desktop で開けます");
    };
    if AgentProvider::ClaudeCode.native_session_id(&sid).is_none() {
        bail!("Claude Code の会話を Claude Desktop で開けます");
    }
    if core.runs.is_task_running(task_id) {
        bail!("#{task_id} は作業中なので Desktop で開けません。終わるのを待つか、止めてよければ止めてから開いてください");
    }
    let cwd = task_cwd(core, &task)?;
    // 使用中の会話は claude --desktop が拒否するので、誰が開いているかを先に見る
    if let Err(e) = sessions::poll_once(core).await {
        log::warn!("セッション一覧を更新できませんでした: {e:#}");
    }
    let holder = sessions::holder_of(&core.sessions.lock().unwrap(), &sid, sessions::executable_path);
    match holder {
        // すでに Desktop で開いている会話は、その会話を前に出すだけ
        Some(Holder::Desktop) => show_in_desktop(&sid).await?,
        Some(Holder::Other(name)) => {
            bail!("#{task_id} の会話は別の場所（{name}）で開いています。そこで /desktop を実行すると Desktop に移せます")
        }
        None => {
            open_new_in_desktop(&core.env, &sid, &cwd)
                .await
                .map_err(|e| anyhow!("{e:#}\nターミナルで次を実行すると開けます: {}", desktop_command_line(&sid, &cwd)))?;
        }
    }
    // 完了・取り下げ済みを見返すだけなら状態は変えない
    if task.status.is_closed() {
        core.store.add_event(task_id, "note", "Claude Desktop で開いた")?;
        return Ok(task);
    }
    let t = core.store.update_task(
        task_id,
        TaskPatch {
            executor: Some(Executor::Desktop),
            status: Some(TaskStatus::NeedsYou),
            needs: Some("Claude Desktop で続きを確認してください（会話の状況はタスクに自動で反映されます）".into()),
            status_line: Some("Claude Desktop に引き継ぎました".into()),
            activity: Some(String::new()),
            ..Default::default()
        },
    )?;
    core.store.add_event(task_id, "status", "Claude Desktop に引き継ぎ")?;
    core.emit_tasks();
    Ok(t)
}

/// 利用者が自分のターミナルで Desktop を開くためのコマンド
#[cfg(unix)]
fn desktop_command_line(sid: &str, cwd: &Path) -> String {
    let dir = cwd.to_string_lossy().replace('\'', "'\\''");
    format!("cd '{dir}' && claude --desktop --resume {sid}")
}

/// Windows の PowerShell 用（' は '' で表す。&& は使えない版がある）
#[cfg(windows)]
fn desktop_command_line(sid: &str, cwd: &Path) -> String {
    let dir = cwd.to_string_lossy().replace('\'', "''");
    format!("cd '{dir}'; claude --desktop --resume {sid}")
}

/// 誰も開いていない会話を Desktop で開く
#[cfg(unix)]
pub(crate) async fn open_new_in_desktop(env: &crate::env::ClaudeEnv, sid: &str, cwd: &Path) -> Result<()> {
    let mut cmd = env.claude_tty_command()?;
    launch_desktop(&mut cmd, sid, cwd).await
}

/// Windows には script(1) のように端末を割り当てる道具が無く、claude --desktop は端末なしだと拒否する（2.1.353 で確認）。
/// claude --desktop が最後に開くのと同じ deep link を直接開く
#[cfg(windows)]
pub(crate) async fn open_new_in_desktop(_env: &crate::env::ClaudeEnv, sid: &str, _cwd: &Path) -> Result<()> {
    show_in_desktop(sid).await
}

/// Desktop で開いている会話を前に出す（claude --desktop が最後に開くのと同じ deep link）
async fn show_in_desktop(sid: &str) -> Result<()> {
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        url_opener().arg(format!("claude://resume?session={sid}")).stdin(Stdio::null()).output(),
    )
    .await
    .map_err(|_| anyhow!("Claude Desktop で開けませんでした: open が10秒以内に終わりませんでした"))?
    .map_err(|e| anyhow!("Claude Desktop で開けませんでした: {e}"))?;
    if !out.status.success() {
        bail!("Claude Desktop で開けませんでした: {}", clip(String::from_utf8_lossy(&out.stderr).trim(), 200));
    }
    Ok(())
}

/// URL を、その種類に登録されたアプリで開くコマンド
#[cfg(unix)]
fn url_opener() -> tokio::process::Command {
    tokio::process::Command::new("/usr/bin/open")
}

#[cfg(windows)]
fn url_opener() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("rundll32");
    crate::env::Quiet::quiet(cmd.arg("url.dll,FileProtocolHandler"));
    cmd
}

#[cfg(unix)]
pub(crate) async fn launch_desktop(cmd: &mut tokio::process::Command, sid: &str, cwd: &std::path::Path) -> Result<()> {
    cmd.args(["--desktop", "--resume", sid])
        .current_dir(cwd)
        // script は入力の終わりを端末に流し、"^D" が出力に混ざる。終わるまで入力を開けておく
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 待ちきれなくても Desktop への引き渡しは続けさせる
        .kill_on_drop(false);
    let mut child = cmd.spawn().map_err(|e| anyhow!("Claude Desktop で開けませんでした: {e}"))?;
    let _stdin = child.stdin.take();
    match tokio::time::timeout(Duration::from_secs(15), child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => {}
        Ok(Ok(out)) => {
            // 疑似端末越しだと stderr も stdout に混ざり、色などの制御文字が付く
            let text = plain_text(&format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
            let why = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("原因不明");
            bail!("Claude Desktop で開けませんでした: {}", clip(why, 200));
        }
        Ok(Err(e)) => bail!("Claude Desktop で開けませんでした: {e}"),
        Err(_) => log::warn!("claude --desktop が15秒以内に終わりませんでした（開けている可能性があります）"),
    }
    Ok(())
}

/// 端末向けの出力から制御シーケンス（ESC [ … 英字）と制御文字を取り除く。改行は残す
#[cfg_attr(windows, allow(dead_code))]
fn plain_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                // パラメータ・中間バイトを読み飛ばし、終端の英字（0x40-0x7E）まで捨てる
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
        } else if c == '\n' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// オートメーションの AI エージェントを1回起こす。起こしてよいか・何を渡すかは automaton が決める（ここを直接呼ばない）。
/// 同じノードが動いていれば Ok(false)。tasks は渡すチケット（失敗したら、その理由を履歴に残す）、
/// given は渡す物の名前（実行の記録に出す）
pub(crate) fn run_agent(core: &SharedCore, node: &str, name: &str, system: &str, prompt: String, tasks: Vec<i64>, given: Vec<String>) -> anyhow::Result<bool> {
    if !core.runs.try_begin_agent(node) {
        return Ok(false);
    }
    let started = (|| -> Result<(AgentProvider, runner::Running)> {
        let provider = runner::ensure_ready(core)?;
        let settings = core.store.get_settings()?;
        let cwd = core.workspace_dir();
        std::fs::create_dir_all(&cwd)?;
        let scope = McpScope::Agent(node.to_string());
        let spec = RunSpec {
            kind: RunKind::Agent(node.to_string()),
            cwd,
            prompt: Some(prompt),
            session: SessionMode::Ephemeral,
            name: Some(format!("Belph {name}")),
            append_system_prompt: Some(prompts::agent_system_prompt(system)),
            can_ask: scope.tool_names(core).contains(&"approve"),
            scope,
            model: settings.agent_model(provider, false),
            stream_input: false,
            include_partial: false,
        };
        Ok((provider, runner::spawn_with_core(core, provider, &spec, RunControl::new())?))
    })();
    match started {
        Ok((provider, running)) => {
            core.update_engine(|e| {
                e.agents.insert(node.to_string(), name.to_string());
            });
            let log = runlog::begin_ai(core, RunSource::Agent, node, name, None, given);
            tokio::spawn(monitor_agent(core.clone(), node.to_string(), name.to_string(), tasks, log, running.rx, provider));
            Ok(true)
        }
        Err(e) => {
            core.runs.end_agent(node);
            set_error(core, format!("{name}を起こせません: {e:#}"));
            Err(e)
        }
    }
}

/// AI エージェントの失敗を伝える文の書き出し（渡したチケットの履歴から、失敗を見分けるのにも使う）
pub(crate) fn agent_failure_prefix(name: &str) -> String {
    format!("{name}が失敗しました: ")
}

async fn monitor_agent(core: SharedCore, node: String, name: String, tasks: Vec<i64>, log: Option<i64>, mut rx: mpsc::UnboundedReceiver<RunMsg>, provider: AgentProvider) {
    let mut result: Option<(bool, String)> = None;
    let mut stderr = String::new();
    while let Some(msg) = rx.recv().await {
        match msg {
            RunMsg::Event(StreamEvent::RateLimit { utilization: Some(u) }) => runner::update_rate_limit(&core, provider, u),
            RunMsg::Event(StreamEvent::Result { ok, text, .. }) => result = Some((ok, text)),
            RunMsg::Event(StreamEvent::ToolUse { name, input, .. }) => {
                if let Some(text) = runlog::agent_activity(&name, &input) {
                    runlog::act(&core, log, &text);
                }
            }
            RunMsg::Event(_) => {}
            RunMsg::Exited { stderr_tail, .. } => {
                stderr = stderr_tail;
                break;
            }
        }
    }
    let failure = match result {
        Some((true, text)) => {
            log::info!("{name}: {}", clip(text.trim(), 200));
            runlog::end_ai(&core, log, RunState::Done, &text);
            None
        }
        Some((false, text)) => Some(text),
        None => Some(stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("途中で終了しました").to_string()),
    }
    .map(|why| format!("{}{}", agent_failure_prefix(&name), clip(why.trim(), 200)));
    if let Some(msg) = &failure {
        runlog::end_ai(&core, log, RunState::Error, msg);
    }
    // 終わった印より先に残す（終わったと見えた時には、渡したチケットから失敗の理由を読める）
    if let Some(msg) = &failure {
        for id in tasks {
            log_err(core.store.add_event(id, "error", msg).map(drop));
        }
    }
    core.runs.end_agent(&node);
    core.update_engine(|e| {
        e.agents.remove(&node);
    });
    match failure {
        None => clear_error(&core, &name),
        Some(msg) => {
            set_error(&core, msg.clone());
            core.toast("error", msg, None);
        }
    }
}

/// prefix で始まる engine.last_error を消す（その処理が成功した時に呼ぶ）
pub(crate) fn clear_error(core: &Core, prefix: &str) {
    if core.engine.lock().unwrap().last_error.as_deref().is_some_and(|e| e.starts_with(prefix)) {
        core.update_engine(|e| e.last_error = None);
    }
}

/// engine.last_error を設定する（同じ内容なら通知しない）
pub(crate) fn set_error(core: &Core, msg: String) {
    log::warn!("{msg}");
    if core.engine.lock().unwrap().last_error.as_deref() != Some(msg.as_str()) {
        core.update_engine(|e| e.last_error = Some(msg));
    }
}

/// worker の report を反映する（状態遷移・履歴・toast・通知）
pub fn apply_report(core: &Core, task_id: i64, report: WorkerReport) -> anyhow::Result<Task> {
    let before = get_task(core, task_id)?;
    // 人や秘書が終わらせたチケットを、遅れて届いた報告で生き返らせない
    if before.status.is_closed() {
        bail!("#{task_id} はすでに{}です。報告は不要です", if before.status == TaskStatus::Done { "完了" } else { "取り下げ" });
    }
    let line = clip(report.status_line.trim(), STATUS_LINE_MAX);
    let or_line = |v: Option<String>| non_empty(v).unwrap_or_else(|| report.status_line.trim().to_string());
    let mut patch = TaskPatch { status: Some(report.state), status_line: Some(line.clone()), ..Default::default() };
    let (kind, history) = match report.state {
        TaskStatus::Running => {
            patch.needs = Some(String::new());
            patch.blocker = Some(String::new());
            ("progress", line.clone())
        }
        TaskStatus::NeedsYou => {
            let needs = or_line(report.needs.clone());
            patch.needs = Some(needs.clone());
            patch.blocker = Some(String::new());
            ("progress", format!("要対応: {needs}"))
        }
        TaskStatus::Blocked => {
            let blocker = or_line(report.blocker.clone());
            patch.blocker = Some(blocker.clone());
            patch.needs = Some(String::new());
            ("progress", format!("ブロック: {blocker}"))
        }
        TaskStatus::Done => {
            let result = or_line(report.result.clone());
            patch.result = Some(result.clone());
            patch.needs = Some(String::new());
            patch.blocker = Some(String::new());
            ("result", result)
        }
        other => bail!("report の state に {} は使えません（running / needs_you / blocked / done）", other.as_str()),
    };
    if report.state != TaskStatus::Running {
        patch.activity = Some(String::new());
    }
    let moved = report.phase.filter(|p| before.phase != Some(*p));
    let rules = before.stages().to_vec();
    let phase_history = moved.map(|p| {
        patch.phase = Some(Some(p));
        let label = |p: DevPhase| crate::phases::label_of(&rules, p);
        let from = before.phase.map_or_else(|| "段階なし".to_string(), label);
        match non_empty(report.phase_note.clone()) {
            Some(note) => format!("{from} → {}: {note}", label(p)),
            None => format!("{from} → {}", label(p)),
        }
    });
    let t = core.store.update_task(task_id, patch)?;
    if let Some(text) = phase_history {
        core.store.add_event(task_id, "phase", &text)?;
    }
    core.store.add_event(task_id, kind, &history)?;
    core.emit_tasks();
    // 同じ内容の報告が繰り返されても知らせは1回
    let changed = before.status != t.status || before.needs != t.needs || before.blocker != t.blocker;
    if changed {
        match t.status {
            TaskStatus::Done => core.toast("done", format!("#{task_id} {}", t.title), Some(task_id)),
            TaskStatus::NeedsYou => {
                core.toast("needs_you", format!("#{task_id} {}", t.needs.as_deref().unwrap_or("")), Some(task_id))
            }
            TaskStatus::Blocked => {
                core.toast("blocked", format!("#{task_id} {}", t.blocker.as_deref().unwrap_or("")), Some(task_id))
            }
            _ => {}
        }
    }
    Ok(t)
}

/// 起動時: 前回実行中のまま終わったタスクを todo に戻す等
pub fn recover_on_startup(core: &Core) -> anyhow::Result<()> {
    for run in core.store.list_runs()?.iter().filter(|r| r.state == RunState::Running) {
        runlog::end_ai(core, Some(run.id), RunState::Stopped, "アプリの終了で途切れた");
    }
    // 承認待ちで needs_you にしていたタスクは、待ち手（worker）が居ないので todo に戻す
    let waiting: Vec<i64> = core.store.pending_approvals()?.iter().filter_map(|a| a.task_id).collect();
    for id in waiting {
        if core.store.get_task(id)?.is_some_and(|t| t.status == TaskStatus::NeedsYou) {
            core.store.update_task(
                id,
                TaskPatch {
                    status: Some(TaskStatus::Running),
                    needs: Some(String::new()),
                    ..Default::default()
                },
            )?;
        }
    }
    let expired = core.store.expire_pending_approvals()?;
    if expired > 0 {
        log::info!("承認待ち {expired} 件を期限切れにしました");
    }
    // Desktop に任せたタスクは Desktop で動き続けているので触らない（会話の記録から追い直す）
    for t in core.store.list_tasks(Some(&[TaskStatus::Running]), false)?.into_iter().filter(|t| t.executor != Executor::Desktop) {
        core.store.update_task(
            t.id,
            TaskPatch {
                status: Some(TaskStatus::Todo),
                status_line: Some("アプリ再起動で中断しました（続きから再開できます）".into()),
                activity: Some(String::new()),
                ..Default::default()
            },
        )?;
        core.store.add_event(t.id, "status", "アプリ再起動で中断")?;
    }
    core.emit_tasks();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SettingsPatch;
    use crate::events::{self, RecordingSink};
    use crate::models::{Approval, ApprovalStatus, NewTask};
    use crate::state::testing::{core_with_fake_claude, core_with_sink};

    fn new_task(core: &Core, title: &str) -> Task {
        core.store.create_task(NewTask { title: title.into(), ..Default::default() }).unwrap()
    }

    fn set(core: &Core, id: i64, patch: TaskPatch) -> Task {
        core.store.update_task(id, patch).unwrap()
    }

    #[tokio::test]
    async fn complete_task_stops_the_worker_and_closes_by_hand() {
        let (core, _) = core_with_sink();
        let t = new_task(&core, "手で閉じる");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), activity: Some("書いている".into()), ..Default::default() });
        let control = RunControl::new();
        core.runs.try_register_task(t.id, control.clone()).unwrap();
        let c = control.clone();
        tokio::spawn(async move {
            while !c.is_killed() {
                tokio::task::yield_now().await;
            }
            c.mark_exited();
        });
        let done = complete_task(&core, t.id).await.unwrap();
        assert!(control.is_killed(), "実行中なら先に止める");
        assert_eq!((done.status, done.result.as_deref(), done.activity.as_str()), (TaskStatus::Done, Some(MANUAL_DONE), ""));
        assert_eq!(done.status_line, "手動で完了");
        let events = core.store.list_events(t.id, 10).unwrap();
        assert!(events.iter().any(|e| e.text == "実行中 → 完了（手動）"));
        // 遅れて届いた worker の報告で生き返らない
        let late = WorkerReport { state: TaskStatus::NeedsYou, status_line: "x".into(), needs: Some("y".into()), blocker: None, result: None, phase: None, phase_note: None };
        assert!(apply_report(&core, t.id, late).is_err());
        // 閉じたチケットはもう閉じられない
        assert!(complete_task(&core, t.id).await.unwrap_err().to_string().contains("すでに完了"));
    }

    #[tokio::test]
    async fn complete_task_keeps_an_existing_result() {
        let (core, _) = core_with_sink();
        let t = new_task(&core, "結果あり");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::NeedsYou), result: Some("下書きを作った".into()), ..Default::default() });
        assert_eq!(complete_task(&core, t.id).await.unwrap().result.as_deref(), Some("下書きを作った"));
    }

    #[tokio::test]
    async fn stop_task_blocks_so_autopilot_does_not_restart_it() {
        let (core, _) = core_with_sink();
        let t = new_task(&core, "止める");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), needs: Some("承認待ち".into()), ..Default::default() });
        let stopped = stop_task(&core, t.id, Some("手動で停止しました".into())).await.unwrap();
        assert_eq!(stopped.status, TaskStatus::Blocked);
        assert_eq!(stopped.status_line, "手動で停止しました");
        assert!(stopped.blocker.as_deref().unwrap().contains("アシスタント"));
        assert_eq!(stopped.needs, None);
    }

    fn toasts(sink: &RecordingSink) -> Vec<(String, String)> {
        sink.events
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == events::TOAST)
            .map(|(_, v)| (v["kind"].as_str().unwrap().to_string(), v["text"].as_str().unwrap().to_string()))
            .collect()
    }

    fn report(state: TaskStatus, line: &str) -> WorkerReport {
        WorkerReport { state, status_line: line.into(), needs: None, blocker: None, result: None, phase: None, phase_note: None }
    }

    #[test]
    fn report_needs_you_falls_back_to_status_line_and_toasts_once() {
        let (core, sink) = core_with_sink();
        let t = new_task(&core, "請求書");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), blocker: Some("前の".into()), ..Default::default() });

        let u = apply_report(&core, t.id, report(TaskStatus::NeedsYou, "送付先を教えて")).unwrap();
        assert_eq!(u.status, TaskStatus::NeedsYou);
        assert_eq!(u.needs.as_deref(), Some("送付先を教えて"));
        assert_eq!(u.blocker, None);
        apply_report(&core, t.id, report(TaskStatus::NeedsYou, "送付先を教えて")).unwrap();
        assert_eq!(toasts(&sink), vec![("needs_you".to_string(), format!("#{} 送付先を教えて", t.id))]);
        assert!(sink.names().contains(&events::TASKS_CHANGED.to_string()));
    }

    #[test]
    fn report_advances_phase_with_note_without_stopping_and_ignores_same_phase() {
        let (core, sink) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知機能".into(), phase: Some(DevPhase::Requirements), ..Default::default() }).unwrap();
        let mut r = report(TaskStatus::Running, "詳細要件を整理中");
        r.phase = Some(DevPhase::Spec);
        r.phase_note = Some("アウトカムと範囲を Issue #3 の本文から確定".into());
        let u = apply_report(&core, t.id, r).unwrap();
        assert_eq!((u.status, u.phase), (TaskStatus::Running, Some(DevPhase::Spec)));
        let ev = core.store.list_events(t.id, 10).unwrap();
        let phase_events: Vec<&str> = ev.iter().filter(|e| e.kind == "phase").map(|e| e.text.as_str()).collect();
        assert_eq!(phase_events, vec!["要求整理 → 詳細要件: アウトカムと範囲を Issue #3 の本文から確定"]);

        // 同じ工程の報告・工程なしの報告では履歴を増やさず、工程も消さない
        let mut same = report(TaskStatus::Running, "続き");
        same.phase = Some(DevPhase::Spec);
        apply_report(&core, t.id, same).unwrap();
        let u = apply_report(&core, t.id, report(TaskStatus::Running, "続き2")).unwrap();
        assert_eq!(u.phase, Some(DevPhase::Spec));
        let n = core.store.list_events(t.id, 20).unwrap().iter().filter(|e| e.kind == "phase").count();
        assert_eq!(n, 1);
        // 工程が変わるだけでは人に知らせない（止まらない）
        assert!(toasts(&sink).is_empty());
    }

    #[test]
    fn report_done_records_result_history_and_toast() {
        let (core, sink) = core_with_sink();
        let t = new_task(&core, "週報");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), activity: Some("Bash".into()), ..Default::default() });
        let mut r = report(TaskStatus::Done, "書きました");
        r.result = Some("週報を Notion に投稿".into());
        let u = apply_report(&core, t.id, r).unwrap();
        assert_eq!(u.status, TaskStatus::Done);
        assert_eq!(u.result.as_deref(), Some("週報を Notion に投稿"));
        assert_eq!(u.activity, "");
        let ev = core.store.list_events(t.id, 10).unwrap();
        assert_eq!((ev[0].kind.as_str(), ev[0].text.as_str()), ("result", "週報を Notion に投稿"));
        assert_eq!(toasts(&sink), vec![("done".to_string(), format!("#{} 週報", t.id))]);
    }

    #[test]
    fn report_blocked_and_running_manage_blocker_and_needs() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "デプロイ");
        let mut r = report(TaskStatus::Blocked, "権限待ち");
        r.blocker = Some("本番の権限がありません".into());
        let u = apply_report(&core, t.id, r).unwrap();
        assert_eq!(u.blocker.as_deref(), Some("本番の権限がありません"));

        let u = apply_report(&core, t.id, report(TaskStatus::Running, &"長".repeat(50))).unwrap();
        assert_eq!(u.status, TaskStatus::Running);
        assert_eq!(u.blocker, None);
        assert_eq!(u.needs, None);
        assert_eq!(u.status_line.chars().count(), 41); // 40字 + "…"
        assert_eq!(core.store.list_events(t.id, 1).unwrap()[0].kind, "progress");
    }

    #[test]
    fn report_rejects_non_report_states_and_missing_task() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "x");
        assert!(apply_report(&core, t.id, report(TaskStatus::Todo, "a")).is_err());
        assert!(apply_report(&core, 999, report(TaskStatus::Done, "a")).is_err());
    }

    #[test]
    fn decide_outcome_cases() {
        let ok = |text: &str| RunResult { ok: true, text: text.into(), permission_denials: 0 };
        let completed = TurnSummary { category: "completed".into(), needs_action: "".into() };
        assert_eq!(
            decide_outcome(Some(&ok("できた")), Some(&completed), Some(0), ""),
            Outcome::Done { result: "できた".into() }
        );
        // 要約が無い・完了でない → 人が確認
        assert_eq!(decide_outcome(Some(&ok("x")), None, Some(0), ""), Outcome::NeedsYou { needs: NEEDS_CHECK.into() });
        let asks = TurnSummary { category: "completed".into(), needs_action: "PR を承認して".into() };
        assert_eq!(decide_outcome(Some(&ok("x")), Some(&asks), Some(0), ""), Outcome::NeedsYou { needs: "PR を承認して".into() });
        // 許可されなかった操作があれば完了扱いにしない
        let denied = RunResult { permission_denials: 2, ..ok("x") };
        assert!(matches!(decide_outcome(Some(&denied), Some(&completed), Some(0), ""), Outcome::NeedsYou { .. }));
        // エラー
        let err = RunResult { ok: false, text: "API Error: 500".into(), permission_denials: 0 };
        assert_eq!(decide_outcome(Some(&err), None, Some(1), ""), Outcome::Error { message: "API Error: 500".into() });
        assert_eq!(
            decide_outcome(None, None, Some(1), "warn\nError: spawn failed\n"),
            Outcome::Error { message: "Error: spawn failed".into() }
        );
        assert_eq!(decide_outcome(None, None, None, ""), Outcome::Error { message: "終了コード 不明".into() });
        let lost = RunResult { ok: false, text: "No conversation found with session ID: x".into(), permission_denials: 0 };
        assert_eq!(decide_outcome(Some(&lost), None, Some(1), ""), Outcome::ConversationLost);
    }

    #[test]
    fn finalize_does_not_double_toast_after_final_report() {
        let (core, sink) = core_with_sink();
        let t = new_task(&core, "棚卸し");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), activity: Some("Bash ls".into()), ..Default::default() });
        apply_report(&core, t.id, report(TaskStatus::Done, "終わり")).unwrap();
        finalize_worker(&core, t.id, Outcome::NeedsYou { needs: NEEDS_CHECK.into() }).unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Done);
        assert_eq!(toasts(&sink).len(), 1);
    }

    #[test]
    fn transient_errors_are_retried_without_ai_then_go_to_a_person() {
        let (core, sink) = core_with_sink();
        // 自動実行が OFF なら、やり直しても誰も着手しないので人に回す
        let off = new_task(&core, "止める");
        set(&core, off.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        finalize_worker(&core, off.id, Outcome::Error { message: "API Error: 529 Overloaded".into() }).unwrap();
        assert_eq!(core.store.get_task(off.id).unwrap().unwrap().status, TaskStatus::NeedsYou);
        sink.events.lock().unwrap().clear();
        core.store
            .update_settings(crate::models::SettingsPatch { onboarding_done: Some(true), autopilot: Some(true), ..Default::default() })
            .unwrap();
        let t = new_task(&core, "調査");
        for (n, wait) in [(1, 2), (2, 4), (3, 8)] {
            set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
            finalize_worker(&core, t.id, Outcome::Error { message: "API Error: 529 Overloaded".into() }).unwrap();
            let u = core.store.get_task(t.id).unwrap().unwrap();
            assert_eq!((u.status, u.status_line.clone()), (TaskStatus::Blocked, format!("{wait}分後にやり直す")), "{n} 回目");
            let queued = core.store.queued_work().unwrap();
            assert!(queued.iter().any(|w| w.task_id == t.id && w.worker == "worker" && w.not_before.is_some() && w.instructions.contains("529")), "{queued:?}");
            core.store.unqueue_work(t.id).unwrap();
        }
        assert!(toasts(&sink).is_empty(), "やり直す間は人に知らせない");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        finalize_worker(&core, t.id, Outcome::Error { message: "API Error: 529 Overloaded".into() }).unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::NeedsYou, "回数を使い切ったら止める");
        assert_eq!(core.store.drive_stats("").unwrap().retried, 3);
        assert!(!is_transient("boom") && !is_transient("作業ディレクトリ /x が見つかりません"));
    }

    #[test]
    fn finalize_running_task_by_outcome() {
        let (core, sink) = core_with_sink();
        let t = new_task(&core, "調査");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), activity: Some("Read a.rs".into()), session_id: Some("s1".into()), ..Default::default() });
        finalize_worker(&core, t.id, Outcome::Error { message: "boom".into() }).unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(u.status, TaskStatus::NeedsYou);
        assert_eq!(u.needs.as_deref(), Some("エラーで止まりました: boom"));
        assert_eq!(u.activity, "");
        assert_eq!(toasts(&sink)[0].0, "error");

        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        finalize_worker(&core, t.id, Outcome::ConversationLost).unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(u.status, TaskStatus::Todo);
        assert_eq!(u.session_id, None);

        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        finalize_worker(&core, t.id, Outcome::Done { result: "まとめ".into() }).unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((u.status, u.result.as_deref()), (TaskStatus::Done, Some("まとめ")));
    }

    #[test]
    fn a_phased_worker_that_ends_without_accepted_done_is_resumed_then_handed_to_the_human() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Implementation), ..Default::default() }).unwrap();
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        for _ in 0..MAX_ACCEPTANCE_RETRIES {
            match guard_done(&core, t.id, Outcome::Done { result: "PR を出した".into() }).unwrap() {
                Guarded::Retry(nudge) => assert!(nudge.contains("acceptance") && nudge.contains("mcp__belph__report")),
                Guarded::Finalize(_) => panic!("まず促して再開する"),
            }
        }
        match guard_done(&core, t.id, Outcome::Done { result: "PR を出した".into() }).unwrap() {
            Guarded::Finalize(Outcome::NeedsYou { needs }) => assert!(needs.contains("受け入れ要件の結果が出ないまま")),
            _ => panic!("回数を使い切ったら人に回す"),
        }
        // 工程の無いタスク・done 以外の終わり方はそのまま確定する
        let plain = new_task(&core, "返信");
        set(&core, plain.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() });
        assert!(matches!(guard_done(&core, plain.id, Outcome::Done { result: "x".into() }).unwrap(), Guarded::Finalize(Outcome::Done { .. })));
        assert!(matches!(
            guard_done(&core, t.id, Outcome::NeedsYou { needs: "x".into() }).unwrap(),
            Guarded::Finalize(Outcome::NeedsYou { .. })
        ));
    }

    #[test]
    fn worker_activity_is_short_and_hides_belph_tools() {
        assert_eq!(worker_activity("Bash", &serde_json::json!({"command": "gh pr view 123\n--json"})).unwrap(), "gh pr view 123");
        assert_eq!(worker_activity("Edit", &serde_json::json!({"file_path": "/repo/src/main.rs"})).unwrap(), "Edit main.rs");
        assert_eq!(worker_activity("WebFetch", &serde_json::json!({"url": "https://docs.github.com/a/b"})).unwrap(), "WebFetch docs.github.com");
        assert_eq!(worker_activity("Grep", &serde_json::json!({"pattern": "TODO"})).unwrap(), "Grep TODO");
        assert_eq!(worker_activity("mcp__slack__post_message", &serde_json::json!({})).unwrap(), "slack: post_message");
        assert_eq!(worker_activity("mcp__belph__report", &serde_json::json!({})), None);
        assert_eq!(worker_activity("Agent", &serde_json::json!({})).unwrap(), "Agent");
    }

    #[test]
    fn resolve_cwd_order_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("workspace");
        let home = dir.path();
        let a = dir.path().join("a");
        std::fs::create_dir(&a).unwrap();
        let a_str = a.to_str().unwrap();

        assert_eq!(resolve_cwd(Some(a_str), Some("/nope"), &ws, home).unwrap(), a);
        assert_eq!(resolve_cwd(None, Some(a_str), &ws, home).unwrap(), a);
        assert_eq!(resolve_cwd(Some("~/a"), None, &ws, home).unwrap(), a);
        assert_eq!(resolve_cwd(Some(" "), None, &ws, home).unwrap(), ws);
        assert!(ws.is_dir());
        let err = resolve_cwd(Some("/definitely/not/here"), None, &ws, home).unwrap_err();
        assert!(err.to_string().contains("見つかりません"));
    }

    #[tokio::test]
    async fn start_task_rejects_missing_human_running_and_missing_claude() {
        let (core, _sink) = core_with_sink();
        assert!(start_task(&core, 999, None).await.unwrap_err().to_string().contains("見つかりません"));

        let human = core.store.create_task(NewTask { title: "電話".into(), executor: Some(Executor::Human), ..Default::default() }).unwrap();
        assert!(start_task(&core, human.id, None).await.unwrap_err().to_string().contains("あなたが担当"));

        let t = new_task(&core, "レビュー");
        let run_id = core.runs.try_register_task(t.id, RunControl::new()).unwrap();
        assert!(start_task(&core, t.id, None).await.unwrap_err().to_string().contains("実行中"));
        core.runs.unregister_task(t.id, run_id);

        // claude が無いテスト環境: 状態は変えずにエラー
        let err = start_task(&core, t.id, None).await.unwrap_err();
        assert!(err.to_string().contains("claude コマンドが見つかりません"));
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Todo);
        assert!(!core.runs.is_task_running(t.id));
    }

    #[tokio::test]
    async fn reply_requires_session_and_not_running() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "x");
        assert!(reply_to_task(&core, t.id, "OK".into()).await.unwrap_err().to_string().contains("セッションがありません"));
        set(&core, t.id, TaskPatch { session_id: Some("s1".into()), ..Default::default() });
        core.runs.try_register_task(t.id, RunControl::new()).unwrap();
        assert!(reply_to_task(&core, t.id, "OK".into()).await.unwrap_err().to_string().contains("実行中"));
    }

    #[tokio::test]
    async fn open_in_desktop_requires_session() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "x");
        let err = open_in_desktop(&core, t.id).await.unwrap_err();
        assert!(err.to_string().starts_with("まだ会話がありません"), "{err}");
    }

    /// 本物と同じく、出力が端末でなければ --desktop を非対話として拒否する
    const DESKTOP_NEEDS_TTY: &str = r#"if [ -t 1 ]; then echo "Opening session $3 in Claude Desktop"; exit 0; fi
echo "--desktop opens the Claude Desktop app and can't run non-interactively (redirected output)." >&2; exit 1"#;

    fn task_with_session(core: &Core, dir: &std::path::Path, status: TaskStatus) -> Task {
        let t = new_task(core, "調査");
        set(
            core,
            t.id,
            TaskPatch {
                status: Some(status),
                session_id: Some("s-1".into()),
                cwd: Some(dir.to_string_lossy().into()),
                status_line: Some("コードを読み中".into()),
                ..Default::default()
            },
        );
        core.store.get_task(t.id).unwrap().unwrap()
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn open_in_desktop_never_stops_a_running_worker() {
        // Desktop で開こうとして worker が止められ、開けずに needs_you にエラー文が入った
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_fake_claude(dir.path(), DESKTOP_NEEDS_TTY);
        let t = task_with_session(&core, dir.path(), TaskStatus::Running);
        let control = RunControl::new();
        core.runs.try_register_task(t.id, control.clone()).unwrap();

        let err = open_in_desktop(&core, t.id).await.unwrap_err();
        assert!(err.to_string().contains("作業中なので Desktop で開けません"), "{err}");

        assert!(!control.is_killed(), "worker が止められた");
        assert!(core.runs.is_task_running(t.id));
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((u.status, u.needs, u.status_line.as_str()), (TaskStatus::Running, None, "コードを読み中"));
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn open_in_desktop_failure_returns_command_and_keeps_task_as_is() {
        let dir = tempfile::tempdir().unwrap();
        // 疑似端末越しの本物の出力と同じく、色の制御文字付きで理由を出す
        let core = core_with_fake_claude(dir.path(), r#"printf '\033[31mNo session found with ID %s.\033[0m\n' "$3" >&2; exit 1"#);
        let t = task_with_session(&core, dir.path(), TaskStatus::Blocked);

        let err = open_in_desktop(&core, t.id).await.unwrap_err().to_string();
        assert!(err.starts_with("Claude Desktop で開けませんでした: No session found with ID s-1.\n"), "{err}");
        let cmd = format!("ターミナルで次を実行すると開けます: cd '{}' && claude --desktop --resume s-1", dir.path().display());
        assert!(err.ends_with(&cmd), "{err}");

        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((u.status, u.executor, u.status_line.as_str()), (TaskStatus::Blocked, t.executor, "コードを読み中"));
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn open_in_desktop_points_to_the_holder_instead_of_launching() {
        let dir = tempfile::tempdir().unwrap();
        // pid 1 は launchd（Desktop ではない）。--desktop で起動されたら印を残す
        let core = core_with_fake_claude(
            dir.path(),
            r#"if [ "$1" = agents ]; then echo '[{"pid":1,"cwd":"/x","kind":"interactive","startedAt":1,"sessionId":"s-1","name":"acme-api-40","status":"idle"}]'; exit 0; fi
touch "$(dirname "$0")/launched"; exit 0"#,
        );
        let t = task_with_session(&core, dir.path(), TaskStatus::NeedsYou);

        let err = open_in_desktop(&core, t.id).await.unwrap_err().to_string();
        assert!(err.contains("別の場所（acme-api-40）で開いています"), "{err}");
        assert!(!dir.path().join("launched").exists(), "使用中の会話に --desktop を実行した");
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((u.status, u.executor), (TaskStatus::NeedsYou, t.executor));
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn open_in_desktop_runs_claude_on_a_terminal_and_hands_over() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_fake_claude(dir.path(), DESKTOP_NEEDS_TTY);
        let t = task_with_session(&core, dir.path(), TaskStatus::NeedsYou);

        let u = open_in_desktop(&core, t.id).await.unwrap();
        assert_eq!((u.status, u.executor), (TaskStatus::NeedsYou, Executor::Desktop));
        assert_eq!(u.status_line, "Claude Desktop に引き継ぎました");
    }

    #[test]
    fn plain_text_strips_terminal_control_sequences() {
        // claude --desktop を script 越しに動かした時の実際の出力
        let raw = "^D\u{8}\u{8}\u{1b}[0m\u{1b}[31mSession abc is open in another terminal.\u{1b}[0m\r\n\u{1b}[?25h";
        assert_eq!(plain_text(raw), "^DSession abc is open in another terminal.\n");
    }

    #[tokio::test]
    async fn an_agent_runs_one_at_a_time_and_surfaces_start_failure() {
        let (core, _sink) = core_with_sink();
        assert!(core.runs.try_begin_agent("collector"));
        assert!(!run_agent(&core, "collector", "収集役", "役割", "指示".into(), vec![], vec![]).unwrap()); // 動いていれば false
        core.runs.end_agent("collector");

        assert!(run_agent(&core, "collector", "収集役", "役割", "指示".into(), vec![], vec![]).is_err()); // claude なし
        assert!(!core.runs.is_agent_running("collector"));
        assert!(core.engine.lock().unwrap().last_error.as_deref().unwrap().starts_with("収集役を起こせません"));
    }

    #[test]
    fn recover_resets_running_and_expires_approvals() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "x");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), activity: Some("Bash ls".into()), ..Default::default() });
        // 承認待ちのまま終了したタスク（approvals が needs_you「承認待ち: …」にしている）
        let waiting = new_task(&core, "z");
        set(&core, waiting.id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some("承認待ち: Bash".into()), ..Default::default() });
        let other = new_task(&core, "y");
        core.store
            .insert_approval(&Approval {
                id: "a1".into(),
                task_id: Some(waiting.id),
                requester: "worker".into(),
                tool_name: "Bash".into(),
                input: serde_json::json!({}),
                summary: "Bash".into(),
                status: ApprovalStatus::Pending,
                created_at: crate::store::now_rfc3339(),
                decided_at: None,
            })
            .unwrap();
        recover_on_startup(&core).unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(u.status, TaskStatus::Todo);
        assert_eq!(u.activity, "");
        assert_eq!(u.status_line, "アプリ再起動で中断しました（続きから再開できます）");
        let w = core.store.get_task(waiting.id).unwrap().unwrap();
        assert_eq!(w.status, TaskStatus::Todo);
        assert_eq!(w.needs, None);
        assert_eq!(core.store.get_task(other.id).unwrap().unwrap().status, TaskStatus::Todo);
        assert!(core.store.pending_approvals().unwrap().is_empty());
    }


    #[test]
    fn recover_leaves_tasks_running_in_desktop_alone() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "Desktop で開発");
        set(&core, t.id, TaskPatch { status: Some(TaskStatus::Running), executor: Some(Executor::Desktop), ..Default::default() });
        recover_on_startup(&core).unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Running);
    }

    #[tokio::test]
    async fn start_and_reply_hand_desktop_tasks_to_the_desktop_session_without_waiting() {
        let (core, _sink) = core_with_sink();
        core.store.update_settings(SettingsPatch { desktop_sessions: Some(true), ..Default::default() }).unwrap();
        let t = new_task(&core, "API 改修");
        set(&core, t.id, TaskPatch { executor: Some(Executor::Desktop), ..Default::default() });
        let u = start_task(&core, t.id, None).await.unwrap();
        assert_eq!(u.status_line, "Claude Desktop に依頼を準備中");
        assert!(!core.runs.is_task_running(t.id), "background の worker を起動しない");
        // claude が無いので裏で失敗して needs_you になる。その後の返事も Desktop 経由で受け付ける
        for _ in 0..50 {
            if core.store.get_task(t.id).unwrap().unwrap().status == TaskStatus::NeedsYou {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let r = reply_to_task(&core, t.id, "B案で".into()).await.unwrap();
        assert_eq!(r.status_line, "Claude Desktop に依頼を準備中");
        assert!(core.store.list_events(t.id, 50).unwrap().iter().any(|e| e.text == "自分: B案で"));
    }

    #[tokio::test]
    async fn without_desktop_sessions_a_desktop_task_not_yet_in_desktop_runs_in_the_background() {
        let (core, _sink) = core_with_sink();
        let t = new_task(&core, "API 改修");
        set(&core, t.id, TaskPatch { executor: Some(Executor::Desktop), ..Default::default() });
        // テストの環境には claude が無いので background の起動で失敗する。Desktop には依頼しない
        let err = start_task(&core, t.id, None).await.unwrap_err();
        assert_eq!(err.to_string(), crate::env::CLAUDE_NOT_FOUND);
        assert!(!core.desktop.is_sending(t.id));
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().executor, Executor::Background);

        // すでに Desktop に会話があるチケットは、設定を OFF にしても Desktop のまま続ける
        let d = new_task(&core, "Desktop で進行中");
        set(&core, d.id, TaskPatch { executor: Some(Executor::Desktop), session_id: Some("s-1".into()), ..Default::default() });
        let u = start_task(&core, d.id, None).await.unwrap();
        assert_eq!((u.executor, u.status_line.as_str()), (Executor::Desktop, "Claude Desktop に依頼を準備中"));
    }

    /// 偽の claude が受け取った引数（1行1つ）を待って返す
    async fn args_seen_by_claude(dir: &Path) -> Vec<String> {
        let path = dir.join("args.txt");
        for _ in 0..100 {
            if let Ok(s) = std::fs::read_to_string(&path) {
                return s.lines().map(String::from).collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("claude が起動されなかった");
    }

    fn install_pstack(home: &Path) {
        let skill = home.join("pstack/skills/poteto-mode");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "# Poteto mode").unwrap();
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        let installed = serde_json::json!({ "plugins": { "pstack@cursor-plugins": [{ "installPath": home.join("pstack") }] } });
        std::fs::write(home.join(".claude/plugins/installed_plugins.json"), installed.to_string()).unwrap();
    }

    /// 最初のプロンプト（引数の最後。複数行なので "--" の後ろを全部つなぐ）
    fn prompt_arg(args: &[String]) -> String {
        let at = args.iter().rposition(|a| a == "--").expect("-- が無い");
        args[at + 1..].join("\n")
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn pstack_on_starts_background_workers_in_poteto_mode_but_not_pr_checks() {
        let dir = tempfile::tempdir().unwrap();
        let record = format!(r#"printf '%s\n' "$@" > "{}/args.txt""#, dir.path().display());
        let core = core_with_fake_claude(dir.path(), &record);
        crate::mcp::serve(core.clone()).await.unwrap();
        core.store.update_settings(SettingsPatch { pstack: Some(true), ..Default::default() }).unwrap();

        let t = new_task(&core, "API 改修");
        let err = start_task(&core, t.id, None).await.unwrap_err();
        assert_eq!(err.to_string(), crate::env::PSTACK_NOT_FOUND, "入っていないのに素の手順で進めない");
        assert!(!core.runs.is_task_running(t.id));

        install_pstack(dir.path());
        start_task(&core, t.id, None).await.unwrap();
        assert!(prompt_arg(&args_seen_by_claude(dir.path()).await).starts_with("/pstack:poteto-mode\n"));

        std::fs::remove_file(dir.path().join("args.txt")).unwrap();
        let check = core.store.create_task(NewTask { title: "検品 api#7".into(), source: Some(gate::SOURCE_GATE.into()), ..Default::default() }).unwrap();
        start_task(&core, check.id, None).await.unwrap();
        assert!(!prompt_arg(&args_seen_by_claude(dir.path()).await).contains("pstack"), "確認役は対象外");
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn pstack_off_starts_workers_as_before() {
        let dir = tempfile::tempdir().unwrap();
        install_pstack(dir.path());
        let record = format!(r#"printf '%s\n' "$@" > "{}/args.txt""#, dir.path().display());
        let core = core_with_fake_claude(dir.path(), &record);
        crate::mcp::serve(core.clone()).await.unwrap();
        let t = new_task(&core, "API 改修");
        start_task(&core, t.id, None).await.unwrap();
        assert!(!prompt_arg(&args_seen_by_claude(dir.path()).await).contains("pstack"));
    }

    #[test]
    fn clip_counts_chars() {
        assert_eq!(clip("あいう", 3), "あいう");
        assert_eq!(clip("あいうえ", 3), "あいう…");
    }
}

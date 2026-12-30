//! エージェントの起動と実行中プロセスの管理。
//! 起動形: claude -p --output-format stream-json --verbose [--input-format stream-json]
//!   [--include-partial-messages] [--session-id <uuid> | --resume <uuid>] [-n <name>]
//!   [--append-system-prompt <text>] --mcp-config <json> --allowedTools mcp__belph
//!   --permission-prompt-tool mcp__belph__approve [--model <m>] [prompt]
//! --permission-mode は渡さない（ユーザーの Claude Code 設定に従う）。
//! env: PATH=ClaudeEnv.path_var, MCP_TOOL_TIMEOUT=86400000（承認待ちが長くなりうるため）

use crate::mcp::{self, McpScope};
use crate::models::AgentProvider;
use crate::state::Core;
use crate::stream::{self, StreamEvent};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Notify};

/// stderr はこの長さの末尾だけ保持する（終了時のエラー文に使う）
const STDERR_TAIL_BYTES: usize = 4096;

/// 起動中の claude のプロセスグループ（= claude の pid）。アプリ終了時にまとめて止める
#[cfg(unix)]
static LIVE_GROUPS: Mutex<std::collections::BTreeSet<u32>> = Mutex::new(std::collections::BTreeSet::new());

/// Windows にはプロセスグループへのシグナルが無いので、claude ごとにジョブを作り、子孫ごと止める（キーは claude の pid）
#[cfg(windows)]
static LIVE_GROUPS: Mutex<std::collections::BTreeMap<u32, crate::winproc::Job>> = Mutex::new(std::collections::BTreeMap::new());

/// claude と、claude が起動したツールのプロセス（Bash 等）をまとめて止める
#[cfg(unix)]
fn kill_group(pgid: u32) {
    signal_group(pgid, libc::SIGKILL);
}

#[cfg(windows)]
fn kill_group(pid: u32) {
    match LIVE_GROUPS.lock().unwrap().get(&pid) {
        Some(job) => job.kill(),
        // ジョブを作れなかった時は claude 本体だけでも止める
        None => {
            if let Err(e) = crate::winproc::terminate(pid) {
                log::warn!("エージェント（pid {pid}）を止められませんでした: {e}");
            }
        }
    }
}

/// 起動した claude を、後でまとめて止められるよう覚える
#[cfg(unix)]
fn track_group(child: &tokio::process::Child) -> Option<u32> {
    let pgid = child.id()?;
    LIVE_GROUPS.lock().unwrap().insert(pgid);
    Some(pgid)
}

#[cfg(windows)]
fn track_group(child: &tokio::process::Child) -> Option<u32> {
    let pid = child.id()?;
    match child.raw_handle().map(crate::winproc::Job::around) {
        Some(Ok(job)) => {
            LIVE_GROUPS.lock().unwrap().insert(pid, job);
        }
        Some(Err(e)) => log::warn!("エージェント（pid {pid}）をジョブに入れられませんでした。止める時は本体だけを止めます: {e}"),
        None => {}
    }
    Some(pid)
}

#[cfg(unix)]
fn signal_group(pgid: u32, sig: libc::c_int) {
    // SAFETY: killpg はシグナルを送るだけ。pgid は自分が起動した claude の pid
    unsafe {
        libc::killpg(pgid as libc::pid_t, sig);
    }
}

/// 停止時に SIGTERM の後で待つ時間。claude が自分の子を片付ける猶予
const TERM_GRACE: Duration = Duration::from_secs(3);

/// アプリ終了時に、まだ動いている claude（秘書・worker・収集）とその子孫を止める
pub fn kill_all_process_groups() {
    #[cfg(unix)]
    for pgid in std::mem::take(&mut *LIVE_GROUPS.lock().unwrap()) {
        kill_group(pgid);
    }
    #[cfg(windows)]
    for job in std::mem::take(&mut *LIVE_GROUPS.lock().unwrap()).into_values() {
        job.kill();
    }
}

/// 会話セッションの扱い
#[derive(Debug, Clone, PartialEq)]
pub enum SessionMode {
    /// 新しい会話（--session-id <uuid>）
    New(String),
    /// 続き（--resume <uuid>）
    Resume(String),
    /// 保存しない（--no-session-persistence）
    Ephemeral,
}

/// 何のための実行か（ログ用）
#[derive(Debug, Clone, PartialEq)]
pub enum RunKind {
    Secretary,
    Worker(i64),
    /// オートメーションの AI エージェント（ノードの id）
    Agent(String),
}

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub kind: RunKind,
    pub cwd: PathBuf,
    /// 引数で渡す最初のプロンプト（stream_input の時は通常 None）
    pub prompt: Option<String>,
    pub session: SessionMode,
    pub name: Option<String>,
    pub append_system_prompt: Option<String>,
    pub scope: McpScope,
    pub model: Option<String>,
    /// stdin から stream-json でメッセージを送り続ける
    pub stream_input: bool,
    /// 書いている途中の文章（text_delta）も受け取る
    pub include_partial: bool,
    /// 許可が要る操作を利用者に確かめる（道具 approve を持つ）。持たないのに確かめる先として渡すと、claude は起動直後に落ちる
    pub can_ask: bool,
}

/// 秘書はチケットの整理と受け答えが中心なので、軽いモデル・低い effort で動かす。
/// モデルは設定 secretary_model が空の時の既定（Claude Code 側の既定 = 重いモデルを引き継がない）
const SECRETARY_DEFAULT_MODEL: &str = "sonnet";
const SECRETARY_EFFORT: &str = "low";
/// 秘書に持たせる組み込みツール（MCP の Belph ツールは別。遅延読み込みされた時に探すための ToolSearch だけ）
const SECRETARY_TOOLS: &str = "ToolSearch";

/// claude に渡す引数。mcp_config は CLI が読み込む設定ファイルのパス
pub fn build_args(spec: &RunSpec, mcp_config: &str) -> Vec<String> {
    let mut a: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"].map(String::from).to_vec();
    let mut push = |k: &str, v: &str| {
        a.push(k.to_string());
        a.push(v.to_string());
    };
    if spec.stream_input {
        push("--input-format", "stream-json");
    }
    match &spec.session {
        SessionMode::New(id) => push("--session-id", id),
        SessionMode::Resume(id) => push("--resume", id),
        SessionMode::Ephemeral => {}
    }
    if let Some(n) = &spec.name {
        push("-n", n);
    }
    if let Some(p) = &spec.append_system_prompt {
        push("--append-system-prompt", p);
    }
    if spec.kind == RunKind::Secretary {
        // 秘書の会話は長く続くので、指示文の更新が --resume でも効くよう記録しない（2.1.296 で確認済み）
        push("--system-prompt-snapshot", "off");
        push("--effort", SECRETARY_EFFORT);
        // 秘書はチケットを作って任せる役。Bash・Edit やプラグインの MCP（Playwright 等）を持たせると、
        // 頼まれた作業を自分で始めてチャットを塞ぐ。Belph のツールだけにする
        push("--tools", SECRETARY_TOOLS);
    }
    // --mcp-config と --allowedTools は可変長なので、直後は必ず別のオプションにする
    push("--mcp-config", mcp_config);
    push("--allowedTools", mcp::ALLOWED_TOOLS);
    if spec.can_ask {
        push("--permission-prompt-tool", mcp::PERMISSION_TOOL);
    }
    let default_model = (spec.kind == RunKind::Secretary).then_some(SECRETARY_DEFAULT_MODEL);
    if let Some(m) = spec.model.as_deref().or(default_model) {
        push("--model", m);
    }
    if spec.include_partial {
        a.push("--include-partial-messages".into());
    }
    if spec.kind == RunKind::Secretary {
        // 渡した Belph の MCP だけを使う（プラグインの MCP を読み込まない）
        a.push("--strict-mcp-config".into());
    }
    if spec.session == SessionMode::Ephemeral {
        a.push("--no-session-persistence".into());
    }
    if let Some(p) = &spec.prompt {
        // "- 箇条書き" のような先頭 '-' のプロンプトをオプション扱いさせない（2.1.296 で確認済み）
        a.push("--".into());
        a.push(p.clone());
    }
    a
}

/// 実行中プロセスから流れてくるもの
#[derive(Debug, Clone, PartialEq)]
pub enum RunMsg {
    Event(StreamEvent),
    /// プロセス終了。stdout は読み切ってから送る
    Exited { code: Option<i32>, stderr_tail: String, killed: bool },
}

/// 実行ターンが所有し、画面からは許可ごとの番号で解除する。
#[derive(Debug, Default)]
pub(crate) struct ReadGrants(Mutex<HashMap<String, (PathBuf, crate::models::ReadGrant)>>);

impl ReadGrants {
    pub fn set(&self, file: String, resolved: PathBuf) {
        let entry = crate::models::ReadGrant {
            id: uuid::Uuid::new_v4().to_string(), path: file.clone(), uses: 0,
        };
        self.0.lock().unwrap().insert(file, (resolved, entry));
    }

    pub fn contains(&self, file: &str) -> bool {
        self.0.lock().unwrap().contains_key(file)
    }

    pub fn forget(&self, file: &str) {
        self.0.lock().unwrap().remove(file);
    }

    // 解決先の確認中に利用者が取り消した場合は受理しない。
    pub fn authorize(&self, file: &str, resolved: Option<PathBuf>) -> bool {
        let mut entries = self.0.lock().unwrap();
        if let Some((original, grant)) = entries.get_mut(file)
            && resolved.as_ref() == Some(original) {
            grant.uses += 1;
            return true;
        }
        entries.remove(file);
        false
    }

    fn revoke(&self, id: &str) -> Option<String> {
        let mut entries = self.0.lock().unwrap();
        let path = entries.values().find(|(_, g)| g.id == id)?.1.path.clone();
        entries.remove(&path);
        Some(path)
    }
}

/// 実行の停止スイッチと終了の知らせ
#[derive(Debug, Default)]
pub struct RunControl {
    /// 会話の再開でもプロセスごとに変わる。アプリを再起動しても番号を再利用しない。
    generation: std::sync::OnceLock<uuid::Uuid>,
    killed: AtomicBool,
    exited: AtomicBool,
    kill: Notify,
    pub(crate) instruction: Notify,
    operations: Mutex<Vec<crate::models::ActiveOperation>>,
    quiet_since: Mutex<Option<chrono::DateTime<chrono::FixedOffset>>>,
    pub(crate) reads: Mutex<std::sync::Weak<ReadGrants>>,
}

impl RunControl {
    pub fn new() -> Arc<RunControl> {
        Arc::new(RunControl::default())
    }

    pub(crate) fn generation(&self) -> uuid::Uuid {
        *self.generation.get_or_init(uuid::Uuid::new_v4)
    }

    pub(crate) fn set_operations(&self, operations: Vec<crate::models::ActiveOperation>) -> bool {
        let mut current = self.operations.lock().unwrap();
        if *current == operations { return false; }
        *current = operations;
        true
    }

    pub(crate) fn set_quiet(&self, since: Option<chrono::DateTime<chrono::FixedOffset>>) -> bool {
        let mut current = self.quiet_since.lock().unwrap();
        if *current == since { return false; }
        *current = since;
        true
    }

    pub fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        self.shutdown();
    }

    pub(crate) fn shutdown(&self) {
        self.kill.notify_one();
    }

    pub fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// テスト用: プロセスが終わったことにする
    #[cfg(test)]
    pub fn mark_exited(&self) {
        self.exited.store(true, Ordering::SeqCst);
    }

    /// プロセスが終わるまで待つ（最大 timeout）。終わっていれば true
    pub async fn wait_exited(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while !self.has_exited() {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        true
    }
}

pub struct Running {
    pub rx: mpsc::UnboundedReceiver<RunMsg>,
    /// stream_input の時だけ Some
    pub input: Option<mpsc::UnboundedSender<String>>,
}

fn spawn_claude(mut cmd: Command, spec: &RunSpec, mcp_config: McpConfig, control: Arc<RunControl>) -> Result<Running> {
    cmd.args(build_args(spec, &mcp_config.path.to_string_lossy()));
    let Process { mut rx, stdin } = spawn_process(cmd, AgentProvider::ClaudeCode, spec, spec.stream_input, control)?;
    let input = stdin.map(|mut stdin| {
        let (tx, mut messages) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(text) = messages.recv().await {
                if stdin.write_all(user_message_line(&text).as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        tx
    });
    let (tx, events) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _config = mcp_config;
        while let Some(msg) = rx.recv().await {
            match msg {
                ProcessMsg::Line(line) => {
                    for ev in stream::parse_line(&line) {
                        let _ = tx.send(RunMsg::Event(ev));
                    }
                }
                ProcessMsg::Exited(exit) => {
                    let _ = tx.send(exit);
                    break;
                }
                ProcessMsg::Stderr(_) => {}
            }
        }
    });
    Ok(Running { rx: events, input })
}

pub(crate) enum ProcessMsg {
    Line(String),
    Stderr(String),
    Exited(RunMsg),
}

pub(crate) struct Process {
    pub rx: mpsc::UnboundedReceiver<ProcessMsg>,
    pub stdin: Option<ChildStdin>,
}

pub(crate) fn spawn_process(mut cmd: Command, provider: AgentProvider, spec: &RunSpec, stdin: bool, control: Arc<RunControl>) -> Result<Process> {
    let label = provider.label();
    cmd.current_dir(&spec.cwd)
        .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // 停止時にツールの子孫プロセスごと止められるよう、claude を新しいプロセスグループの長にする
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().with_context(|| format!("{label} を起動できません（{}）", spec.cwd.display()))?;
    log::info!("{label} started: {:?} pid={:?}", spec.kind, child.id());
    let pgid = track_group(&child);

    let (tx, rx) = mpsc::unbounded_channel();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().context("stdout を取得できません")?;
    let stderr = child.stderr.take().context("stderr を取得できません")?;

    let out_tx = tx.clone();
    let reader = tokio::spawn(async move {
        let mut r = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf).await {
                Ok(0) => break,
                Ok(_) => {
                    if out_tx.send(ProcessMsg::Line(String::from_utf8_lossy(&buf).into_owned())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    log::warn!("{label} stdout: {e}");
                    break;
                }
            }
        }
    });
    let err_tx = tx.clone();
    let err_reader = tokio::spawn(async move {
        let mut tail: Vec<u8> = Vec::new();
        let mut line = Vec::new();
        let mut r = BufReader::new(stderr);
        while let Ok(n) = r.read_until(b'\n', &mut line).await {
            if n == 0 {
                break;
            }
            if provider == AgentProvider::OpenCode {
                let _ = err_tx.send(ProcessMsg::Stderr(String::from_utf8_lossy(&line).into_owned()));
            }
            tail.extend_from_slice(&line);
            if tail.len() > STDERR_TAIL_BYTES {
                tail.drain(..tail.len() - STDERR_TAIL_BYTES);
            }
            line.clear();
        }
        String::from_utf8_lossy(&tail).trim().to_string()
    });

    let kind = spec.kind.clone();
    tokio::spawn(async move {
        let status = tokio::select! {
            s = child.wait() => s,
            _ = control.kill.notified() => {
                match pgid {
                    Some(p) => {
                        // Windows には子孫まで届く穏やかな合図が無いので、待たずに止める
                        #[cfg(unix)]
                        signal_group(p, libc::SIGTERM);
                        #[cfg(unix)]
                        let waited = tokio::time::timeout(TERM_GRACE, child.wait()).await;
                        // 本体が終わっていても、グループに残ったツールのプロセスは止める
                        kill_group(p);
                        #[cfg(windows)]
                        let waited = tokio::time::timeout(TERM_GRACE, child.wait()).await;
                        match waited {
                            Ok(s) => s,
                            Err(_) => child.wait().await,
                        }
                    }
                    None => {
                        let _ = child.start_kill();
                        child.wait().await
                    }
                }
            }
        };
        if let Some(p) = pgid {
            LIVE_GROUPS.lock().unwrap().remove(&p);
        }
        let code = status.as_ref().ok().and_then(|s| s.code());
        // claude が残した子孫プロセスがパイプを握っていても止まらないよう、読み切りは少しだけ待つ
        let _ = tokio::time::timeout(Duration::from_secs(3), reader).await;
        let stderr_tail = tokio::time::timeout(Duration::from_secs(1), err_reader)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        log::info!("{label} exited: {kind:?} code={code:?}");
        control.exited.store(true, Ordering::SeqCst);
        let _ = tx.send(ProcessMsg::Exited(RunMsg::Exited { code, stderr_tail, killed: control.is_killed() }));
    });

    Ok(Process { rx, stdin })
}

/// 起動の前提が揃っているか。プロンプトを組み立てる前に確かめる
pub fn ensure_ready(core: &Core) -> Result<AgentProvider> {
    let provider = core.store.get_settings()?.agent_provider;
    core.env.agent_command(provider)?;
    endpoint(core)?;
    Ok(provider)
}

pub fn update_rate_limit(core: &Core, provider: AgentProvider, utilization: f64, resets_at: Option<i64>) {
    let now = chrono::Utc::now().timestamp();
    let expiry = resets_at.map(|t| if t >= 1_000_000_000_000 { t / 1000 } else { t }).unwrap_or(now + 5 * 3600);
    if expiry > now && core.store.get_settings().is_ok_and(|s| s.agent_provider == provider) {
        core.update_engine(|s| {
            s.rate_limit_utilization = Some(utilization);
            s.rate_limit_expires_at = Some(expiry);
        });
    }
}

/// 使用率の上限で全員が待っていると、新しい使用率イベントは来ない。時計で古い観測値を外す。
pub fn expire_rate_limit(core: &Core, now: i64) {
    let expired = |expiry: Option<i64>| expiry.is_some_and(|t| t <= now);
    if expired(core.engine.lock().unwrap().rate_limit_expires_at) {
        core.update_engine(|s| {
            if expired(s.rate_limit_expires_at) {
                s.rate_limit_expires_at = None;
                s.rate_limit_utilization = None;
            }
        });
    }
}

fn endpoint(core: &Core) -> Result<&mcp::McpEndpoint> {
    core.mcp.get().context("内部サーバーが起動していません")
}

/// core の MCP 接続先（spec.scope）を使って起動する
pub fn spawn_with_core(core: &crate::state::SharedCore, provider: AgentProvider, spec: &RunSpec, control: Arc<RunControl>) -> Result<Running> {
    let cmd = core.env.agent_command(provider)?;
    let endpoint = endpoint(core)?;
    if provider != AgentProvider::ClaudeCode {
        return crate::agent_rpc::spawn(core, cmd, provider, spec, &endpoint.run_url(&spec.scope, &control), control);
    }
    let config = write_mcp_config(&core.data_dir.join("mcp"), &spec.scope, &endpoint.config_json(&spec.scope, &control))?;
    spawn_claude(cmd, spec, config, control)
}

struct McpConfig {
    path: PathBuf,
    temporary: bool,
}

impl Drop for McpConfig {
    fn drop(&mut self) {
        if self.temporary && let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound {
            log::warn!("実行役の接続設定を削除できませんでした: {e}");
        }
    }
}

/// MCP 設定（Bearer トークンを含む）を本人だけが読めるファイルに書き、そのパスを返す。
/// コマンドライン引数に JSON を直接載せると、同じ Mac の他ユーザーからも ps で見えるため
fn write_mcp_config(dir: &std::path::Path, scope: &McpScope, json: &str) -> Result<McpConfig> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    #[cfg(unix)]
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    // Windows のデータディレクトリ（%APPDATA% の下）は、本人のプロファイルの権限を引き継ぐ
    #[cfg(windows)]
    std::fs::create_dir_all(dir)?;
    let name = match scope {
        McpScope::Secretary => "hisho".to_string(),
        McpScope::StartupCheck => "startup-check".to_string(),
        McpScope::Agent(node) => format!("agent-{node}"),
        // 以前のプロセスが設定を読み直しても、新しい実行の URL は渡らない。
        McpScope::Task(id) => format!("task-{id}-{}", uuid::Uuid::new_v4()),
        McpScope::Desktop => "desktop".to_string(),
    };
    let path = dir.join(format!("{name}.json"));
    let mut open = std::fs::OpenOptions::new();
    let temporary = matches!(scope, McpScope::Task(_));
    open.write(true).create(true).truncate(true).create_new(temporary);
    #[cfg(unix)]
    open.mode(0o600);
    let mut f = open.open(&path)?;
    let config = McpConfig { path, temporary };
    let result = f.write_all(json.as_bytes());
    drop(f);
    result?;
    Ok(config)
}

/// stream-json 入力の1メッセージ（改行付き）
pub fn user_message_line(text: &str) -> String {
    let v = serde_json::json!({"type": "user", "message": {"role": "user", "content": text}});
    format!("{v}\n")
}

/// 枠を外したら待機中の回答を起こす。回答処理が終わるか取り消されたら推進役の判定に戻す。
struct PendingReply {
    released: oneshot::Sender<()>,
    finished: oneshot::Receiver<()>,
}

struct TaskRun {
    run_id: u64,
    /// report がプロセス終了より先に届いた。実行枠を解放してから図に流す。
    settlement: Option<crate::models::TaskStatus>,
    reply: Option<PendingReply>,
    control: Arc<RunControl>,
}

#[derive(Default)]
struct Inner {
    tasks: HashMap<i64, TaskRun>,
    /// 報告は段階の照合・監視の更新も伴う。停止と同じチケットの報告だけを直列化する。
    reports: HashMap<i64, std::sync::Weak<Mutex<()>>>,
    /// 動いている AI エージェント（ノードの id）
    agents: std::collections::HashSet<String>,
}

pub struct RunRegistry {
    inner: Mutex<Inner>,
    next_id: AtomicU64,
}

impl RunRegistry {
    pub fn new() -> Self {
        RunRegistry { inner: Mutex::new(Inner::default()), next_id: AtomicU64::new(1) }
    }

    pub fn is_task_running(&self, task_id: i64) -> bool {
        self.inner.lock().unwrap().tasks.contains_key(&task_id)
    }

    pub(crate) fn run_id(&self, task_id: i64) -> Option<u64> {
        self.inner.lock().unwrap().tasks.get(&task_id).map(|run| run.run_id)
    }

    pub(crate) fn is_current_run(&self, task_id: i64, run_id: u64) -> bool {
        self.run_id(task_id) == Some(run_id)
    }

    /// 実行枠の解放後や別の実行への切り替え後に、前のプロセスの要求を通さない。
    pub(crate) fn accepts_worker(&self, task_id: i64, generation: uuid::Uuid) -> bool {
        self.inner.lock().unwrap().tasks.get(&task_id).is_some_and(|run| {
            let ctl = &run.control;
            !ctl.is_killed() && !ctl.has_exited() && ctl.generation() == generation
        })
    }

    /// 受け付けてから保存までに停止・再開した場合も、古い要求を新しい実行に混ぜない。
    /// 承認は保存までをこの区間で行い、ユーザーの決定を待つ前に必ず解放する。
    pub(crate) fn with_worker_request<T>(
        &self, task_id: i64, generation: Option<uuid::Uuid>, f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let lock = self.report_lock(task_id);
        let _guard = lock.lock().unwrap();
        if let Some(generation) = generation && !self.accepts_worker(task_id, generation) {
            anyhow::bail!("#{task_id} の実行は終了しています。前の実行からの要求を破棄しました");
        }
        f()
    }

    pub(crate) fn report_lock(&self, task_id: i64) -> Arc<Mutex<()>> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(lock) = inner.reports.get(&task_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        inner.reports.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(Mutex::new(()));
        inner.reports.insert(task_id, Arc::downgrade(&lock));
        lock
    }

    fn current_reads(&self, task_id: i64) -> Option<Arc<ReadGrants>> {
        let control = self.inner.lock().unwrap().tasks.get(&task_id)?.control.clone();
        if control.is_killed() || control.has_exited() { return None; }
        control.reads.lock().unwrap().upgrade()
    }

    pub(crate) fn read_grants(&self, task_id: i64) -> Vec<crate::models::ReadGrant> {
        let Some(reads) = self.current_reads(task_id) else { return vec![] };
        let mut result: Vec<_> = reads.0.lock().unwrap().values().map(|(_, g)| g.clone()).collect();
        result.sort_by(|a, b| a.path.cmp(&b.path));
        result
    }

    pub(crate) fn revoke_read(&self, task_id: i64, id: &str) -> Option<String> {
        self.current_reads(task_id)?.revoke(id)
    }

    pub(crate) fn active_operations(&self, task: &crate::models::Task) -> Vec<crate::models::ActiveOperation> {
        if task.status != crate::models::TaskStatus::Running || task.executor != crate::models::Executor::Background {
            return vec![];
        }
        let inner = self.inner.lock().unwrap();
        let Some(run) = inner.tasks.get(&task.id) else { return vec![] };
        if run.control.is_killed() || run.control.has_exited() { return vec![]; }
        run.control.operations.lock().unwrap().clone()
    }

    pub(crate) fn quiet_since(&self, task: &crate::models::Task) -> Option<String> {
        if task.status != crate::models::TaskStatus::Running || task.executor != crate::models::Executor::Background {
            return None;
        }
        let inner = self.inner.lock().unwrap();
        let control = &inner.tasks.get(&task.id)?.control;
        if control.is_killed() || control.has_exited() { return None; }
        let since = (*control.quiet_since.lock().unwrap())?;
        (chrono::DateTime::parse_from_rfc3339(&task.updated_at).ok()? <= since).then(|| since.to_rfc3339())
    }

    pub(crate) fn notify_instruction(&self, task_id: i64) {
        if let Some(run) = self.inner.lock().unwrap().tasks.get(&task_id) {
            run.control.instruction.notify_one();
        }
    }

    pub fn running_task_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.inner.lock().unwrap().tasks.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// AI エージェント（ノードの id）が動いているか
    pub fn is_agent_running(&self, node: &str) -> bool {
        self.inner.lock().unwrap().agents.contains(node)
    }

    /// 実行枠を確保する。すでに実行中なら None。戻り値の run_id で解除する
    pub(crate) fn try_register_task(&self, task_id: i64, control: Arc<RunControl>) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap();
        if inner.tasks.contains_key(&task_id) {
            return None;
        }
        let run_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        inner.tasks.insert(task_id, TaskRun { run_id, control, settlement: None, reply: None });
        Some(run_id)
    }

    pub(crate) fn reply_when_released(&self, task_id: i64) -> Result<Option<(oneshot::Receiver<()>, oneshot::Sender<()>)>> {
        let mut inner = self.inner.lock().unwrap();
        let Some(run) = inner.tasks.get_mut(&task_id) else { return Ok(None) };
        if run.reply.as_ref().is_some_and(|reply| !reply.released.is_closed()) {
            anyhow::bail!("このチケットの回答はすでに送信待ちです");
        }
        let (released, ready) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        run.reply = Some(PendingReply { released, finished });
        Ok(Some((ready, done)))
    }

    pub(crate) fn defer_settlement(&self, task_id: i64, status: crate::models::TaskStatus) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(run) = inner.tasks.get_mut(&task_id) else { return false };
        run.settlement = Some(status);
        true
    }

    /// 自分の実行だけ外し、同じ実行から届いた最後の停止報告と回答の待ち手を返す。
    pub(crate) fn release_task(&self, task_id: i64, run_id: u64) -> (Option<crate::models::TaskStatus>, Option<oneshot::Receiver<()>>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.tasks.get(&task_id).is_none_or(|run| run.run_id != run_id) {
            return (None, None);
        }
        let run = inner.tasks.remove(&task_id).unwrap();
        let finished = run.reply.and_then(|reply| {
            (!run.control.is_killed() && reply.released.send(()).is_ok()).then_some(reply.finished)
        });
        (run.settlement, finished)
    }

    pub(crate) fn unregister_task(&self, task_id: i64, run_id: u64) {
        self.release_task(task_id, run_id);
    }

    /// 止めて外す。止めた実行の RunControl を返す（終了待ちに使う）
    pub(crate) fn kill_task(&self, task_id: i64) -> Option<Arc<RunControl>> {
        let run = self.inner.lock().unwrap().tasks.remove(&task_id)?;
        run.control.kill();
        Some(run.control)
    }

    /// AI エージェントを起こしてよければ true（ノードごとに1つだけ。動いている印を付ける）
    pub(crate) fn try_begin_agent(&self, node: &str) -> bool {
        self.inner.lock().unwrap().agents.insert(node.to_string())
    }

    pub(crate) fn end_agent(&self, node: &str) {
        self.inner.lock().unwrap().agents.remove(node);
    }
}

impl Default for RunRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod claude_test;

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> RunSpec {
        RunSpec {
            kind: RunKind::Worker(3),
            cwd: PathBuf::from("/tmp"),
            prompt: Some("- 箇条書きで始まる指示".into()),
            session: SessionMode::New("uuid-1".into()),
            name: Some("Belph #3 請求書".into()),
            append_system_prompt: Some("SYS".into()),
            scope: McpScope::Task(3),
            model: Some("sonnet".into()),
            stream_input: false,
            include_partial: false,
            can_ask: true,
        }
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter().position(|a| a == flag).map(|i| args[i + 1].as_str())
    }

    #[test]
    fn worker_args_carry_session_mcp_and_permission_tool_without_permission_mode() {
        let args = build_args(&spec(), "{\"mcpServers\":{}}");
        assert_eq!(&args[..4], ["-p", "--output-format", "stream-json", "--verbose"]);
        assert_eq!(value_after(&args, "--session-id"), Some("uuid-1"));
        assert_eq!(value_after(&args, "-n"), Some("Belph #3 請求書"));
        assert_eq!(value_after(&args, "--append-system-prompt"), Some("SYS"));
        assert_eq!(value_after(&args, "--mcp-config"), Some("{\"mcpServers\":{}}"));
        assert_eq!(value_after(&args, "--allowedTools"), Some("mcp__belph"));
        assert_eq!(value_after(&args, "--permission-prompt-tool"), Some("mcp__belph__approve"));
        assert_eq!(value_after(&args, "--model"), Some("sonnet"));
        assert!(!args.iter().any(|a| a == "--permission-mode" || a == "--input-format" || a == "--resume"));
        // プロンプトは最後、'--' の後
        assert_eq!(&args[args.len() - 2..], ["--", "- 箇条書きで始まる指示"]);
    }

    #[test]
    fn variadic_options_are_followed_by_another_option() {
        let mut s = spec();
        s.model = None;
        let args = build_args(&s, "{}");
        for flag in ["--mcp-config", "--allowedTools"] {
            let i = args.iter().position(|a| a == flag).unwrap();
            assert!(args[i + 2].starts_with('-'), "{flag} の値の後が {}", args[i + 2]);
        }
    }

    #[test]
    fn secretary_args_use_stream_input_partial_and_resume() {
        let mut s = spec();
        s.kind = RunKind::Secretary;
        s.prompt = None;
        s.session = SessionMode::Resume("sec-1".into());
        s.stream_input = true;
        s.include_partial = true;
        let args = build_args(&s, "{}");
        assert_eq!(value_after(&args, "--input-format"), Some("stream-json"));
        assert_eq!(value_after(&args, "--resume"), Some("sec-1"));
        assert!(args.contains(&"--include-partial-messages".to_string()));
        assert!(!args.contains(&"--".to_string()));
        assert!(!args.contains(&"--session-id".to_string()));
        // 指示文の更新が再開後も効くよう、秘書だけ記録を切る
        assert_eq!(value_after(&args, "--system-prompt-snapshot"), Some("off"));
        assert_eq!(value_after(&build_args(&spec(), "{}"), "--system-prompt-snapshot"), None);
        // 道具 approve を持たない会話に、確かめる先として渡さない（claude が起動直後に落ちる）
        assert_eq!(value_after(&build_args(&spec(), "{}"), "--permission-prompt-tool"), Some(mcp::PERMISSION_TOOL));
        assert!(!build_args(&RunSpec { can_ask: false, ..spec() }, "{}").iter().any(|a| a == "--permission-prompt-tool"));
    }

    #[test]
    fn secretary_defaults_to_sonnet_low_effort_unless_model_is_set() {
        let mut s = spec();
        s.kind = RunKind::Secretary;
        s.model = None;
        let args = build_args(&s, "{}");
        assert_eq!(value_after(&args, "--model"), Some("sonnet"));
        assert_eq!(value_after(&args, "--effort"), Some("low"));
        // 設定でモデルを指定したらそれを使う
        s.model = Some("haiku".into());
        assert_eq!(value_after(&build_args(&s, "{}"), "--model"), Some("haiku"));
        // 作業担当は従来どおり Claude Code の既定（--model / --effort を付けない）
        let mut w = spec();
        w.model = None;
        let args = build_args(&w, "{}");
        assert_eq!(value_after(&args, "--model"), None);
        assert_eq!(value_after(&args, "--effort"), None);
    }

    #[test]
    fn only_the_secretary_is_limited_to_belph_tools() {
        let mut s = spec();
        s.kind = RunKind::Secretary;
        let args = build_args(&s, "{}");
        assert_eq!(value_after(&args, "--tools"), Some("ToolSearch"), "Bash・Edit などで自分で作業させない");
        assert!(args.contains(&"--strict-mcp-config".to_string()), "プラグインの MCP（Playwright 等）も持たせない");
        // 実行役は作業するので制限しない
        let w = build_args(&spec(), "{}");
        assert_eq!(value_after(&w, "--tools"), None);
        assert!(!w.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn ephemeral_session_disables_persistence() {
        let mut s = spec();
        s.session = SessionMode::Ephemeral;
        let args = build_args(&s, "{}");
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(!args.iter().any(|a| a == "--session-id" || a == "--resume"));
    }

    #[test]
    fn user_message_line_is_one_json_line() {
        let line = user_message_line("改行\nあり");
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        let v: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(v["message"]["content"], "改行\nあり");
        assert_eq!(v["type"], "user");
    }

    #[test]
    fn registry_prevents_double_start_and_ignores_stale_unregister() {
        let reg = RunRegistry::new();
        let first = reg.try_register_task(1, RunControl::new()).unwrap();
        assert!(reg.try_register_task(1, RunControl::new()).is_none());
        assert!(reg.is_task_running(1));

        let c = reg.kill_task(1).unwrap();
        assert!(c.is_killed());
        assert!(!reg.is_task_running(1));

        let second = reg.try_register_task(1, RunControl::new()).unwrap();
        assert!(reg.defer_settlement(1, crate::models::TaskStatus::NeedsYou));
        assert_eq!(reg.release_task(1, first).0, None);
        assert!(reg.is_task_running(1));
        assert_eq!(reg.release_task(1, second).0, Some(crate::models::TaskStatus::NeedsYou));
        assert!(reg.running_task_ids().is_empty());
    }

    #[test]
    fn mcp_config_file_is_private_to_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let mcp_dir = dir.path().join("mcp");
        let first = write_mcp_config(&mcp_dir, &McpScope::Task(7), "{\"x\":1}").unwrap();
        let p = first.path.clone();
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("task-7-"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"x\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&mcp_dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let next = write_mcp_config(&mcp_dir, &McpScope::Task(7), "{}").unwrap();
        assert_ne!(p, next.path);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"x\":1}");
        drop(first);
        assert!(!p.exists());
        assert_eq!(std::fs::read_to_string(&next.path).unwrap(), "{}");
        let last_path = next.path.clone();
        drop(next);
        assert!(!last_path.exists());
    }

    #[test]
    fn each_agent_runs_one_at_a_time() {
        let reg = RunRegistry::new();
        assert!(reg.try_begin_agent("collector"));
        assert!(!reg.try_begin_agent("collector"));
        assert!(reg.try_begin_agent("pusher"), "別のエージェントは同時に動ける");
        assert!(reg.is_agent_running("collector"));
        reg.end_agent("collector");
        assert!(reg.try_begin_agent("collector"));
    }
}

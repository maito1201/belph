//! Claude Desktop の会話に仕事を任せ、進み具合をチケットに映す。担当: Agent B（claude engine）
//! - 任せる: -p の1ターンで会話を作る → claude --desktop --resume で Desktop に開く →
//!   指示書をファイルに書き、SendMessage（uds:/tmp/cc-socks/<pid>.sock 宛て）で「読んで進めて」と届ける
//! - 追う: claude agents の busy/idle と transcript（~/.claude/projects/*/<sid>.jsonl）を見る。
//!   idle になって記録が伸びていたら、判定役（Haiku）がチケットの状態を決める。
//!   利用者が Desktop で直接話した内容も同じ記録に残るので、Belph の管理は途切れない
//!
//! 2.1.327 で確認: --desktop はプロンプトも --name も受け取らない。SendMessage は pid のソケット宛てで
//! Desktop の会話に届き、承認待ちにならずに実行された。対話セッションの記録には post_turn_summary が無い

use crate::models::{Executor, MessageOrigin, PhaseRule, Task, TaskPatch, TaskStatus};
use crate::orchestrator::{self, clip, WorkerReport};
use crate::prompts;
use crate::state::{Core, SharedCore};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

/// 判定に使う補助の claude のモデル
const HELPER_MODEL: &str = "haiku";
/// 補助の claude にはユーザーの MCP を読ませない（速く、副作用なく終わらせる）
const EMPTY_MCP: &str = r#"{"mcpServers":{}}"#;
/// 各セッションの受け口。pid ごとに <pid>.sock がある
#[cfg(unix)]
const SOCK_DIR: &str = "/tmp/cc-socks";
const HOLD_TIMEOUT: Duration = Duration::from_secs(30);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(90);
const HELPER_TIMEOUT: Duration = Duration::from_secs(180);
/// 判定に渡す会話記録の末尾の長さ（文字）
const DIGEST_CHARS: usize = 12_000;
/// transcript は大きくなるので末尾だけ読む
const TAIL_BYTES: u64 = 512 * 1024;
const ENTRY_CHARS: usize = 600;
/// 失敗の項目に入れる理由の長さ（残りに、失敗した操作のコマンドを入れる）
const ERROR_REASON_CHARS: usize = 250;
/// Claude Desktop の動作記録。会話を開けなかった理由（同時実行の上限）をここから読む
#[cfg(unix)]
const DESKTOP_LOG: &str = "Library/Logs/Claude/main.log";
/// Windows の Desktop の記録（19.39161 で確認。AppData/Roaming の側にも同名の古い記録が残っている）
#[cfg(windows)]
const DESKTOP_LOG: &str = "AppData/Local/Claude/logs/main.log";
/// Desktop が同時に動かす会話の上限（5.11492 で確認: `[CliGovernor] at cap=16`）。
/// 上限だと --desktop --resume で開いても会話を動かさないので、Belph から指示を届けられない
const DESKTOP_CAP_MARK: &str = "[CliGovernor] at cap";

/// 判定役の出力の形
const JUDGE_SCHEMA: &str = r#"{"type":"object","properties":{"state":{"type":"string","enum":["running","needs_you","stalled","blocked","done"]},"status_line":{"type":"string"},"needs":{"type":"string"},"nudge":{"type":"string"},"blocker":{"type":"string"},"result":{"type":"string"}},"required":["state","status_line"]}"#;
/// 人の判断が要らないのに止まった会話を、続けて自動で促す上限。超えたら人に回す
pub const MAX_NUDGES: u32 = 3;

/// 判定役の結論
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Judgement {
    Report(WorkerReport),
    /// 人の判断が要らないのに止まっている。nudge を会話に送って続けさせる
    Stalled { status_line: String, nudge: String },
}

/// Desktop に送る指示
#[derive(Debug, Clone, PartialEq)]
pub enum Brief {
    /// 着手・再開（追加の指示つき）
    Start(Option<String>),
    /// 利用者の返事・追加の指示を伝える
    Reply(String),
    /// 人の判断が要らないのに止まった会話に、Belph が次の手を促す
    Nudge(String),
}

impl Brief {
    /// 「ultracode」と書かれた時だけ、送る文にもその語を入れる（Desktop 側でマルチエージェントの Workflow を使える）
    fn wants_ultracode(&self) -> bool {
        match self {
            Brief::Start(Some(s)) | Brief::Reply(s) => s.to_lowercase().contains("ultracode"),
            Brief::Start(None) | Brief::Nudge(_) => false,
        }
    }

    /// 会話に送る全文。Desktop の画面にそのまま出るので、人が見ても何を頼んだか分かる。autonomy は自走の方針（設定 auto_prompts）
    fn text(&self, task: &Task, poteto_mode: Option<&Path>, rules: &[PhaseRule], autonomy: &str, work_profile: &str) -> String {
        let mut text = match self {
            Brief::Start(instructions) => prompts::desktop_brief(task, instructions.as_deref(), poteto_mode, rules, autonomy, work_profile),
            Brief::Reply(message) => prompts::desktop_reply_brief(task.id, message),
            Brief::Nudge(next) => prompts::desktop_nudge_brief(task.id, next, autonomy),
        };
        if self.wants_ultracode() {
            text.push_str("\n規模が大きいので ultracode で進めてください。");
        }
        text
    }
}

/// 送信中・判定中のタスクと、最後に判定した記録の長さ
#[derive(Debug, Default)]
pub struct DesktopTracker {
    inner: Mutex<TrackState>,
}

#[derive(Debug, Default)]
struct TrackState {
    sending: HashSet<i64>,
    judging: HashSet<i64>,
    judged_len: HashMap<i64, u64>,
    /// 続けて自動で促した回数（停滞以外の判定で 0 に戻す）
    nudges: HashMap<i64, u32>,
    /// 止めた Desktop の会話の pid（止まるまで何度も止めない）
    released: HashSet<i64>,
}

impl DesktopTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 止めるのが初めての pid なら true
    fn try_release(&self, pid: i64) -> bool {
        self.inner.lock().unwrap().released.insert(pid)
    }

    /// Desktop への依頼を送っている最中か
    pub fn is_sending(&self, id: i64) -> bool {
        self.inner.lock().unwrap().sending.contains(&id)
    }

    fn try_begin_send(&self, id: i64) -> bool {
        self.inner.lock().unwrap().sending.insert(id)
    }

    /// 送り終えたら、次に idle になった時に必ず判定し直す
    fn end_send(&self, id: i64) {
        let mut s = self.inner.lock().unwrap();
        s.sending.remove(&id);
        s.judged_len.remove(&id);
    }

    /// 送信中・判定中でなく、前回の判定から記録が変わっていれば判定を始める
    /// 判定役を起こす会話か（送っている・判定中・前に判定した時から記録が増えていない会話は起こさない）
    pub fn would_judge(&self, id: i64, len: u64) -> bool {
        let s = self.inner.lock().unwrap();
        !(s.sending.contains(&id) || s.judging.contains(&id) || s.judged_len.get(&id) == Some(&len))
    }

    fn try_begin_judge(&self, id: i64, len: u64) -> bool {
        let mut s = self.inner.lock().unwrap();
        if s.sending.contains(&id) || s.judging.contains(&id) || s.judged_len.get(&id) == Some(&len) {
            return false;
        }
        s.judging.insert(id)
    }

    /// 促した回数を1増やして返す
    fn count_nudge(&self, id: i64) -> u32 {
        let mut s = self.inner.lock().unwrap();
        let n = s.nudges.entry(id).or_insert(0);
        *n += 1;
        *n
    }

    fn reset_nudges(&self, id: i64) {
        self.inner.lock().unwrap().nudges.remove(&id);
    }

    /// 失敗しても長さは記録する（同じ記録で判定を繰り返してトークンを使わない）
    fn end_judge(&self, id: i64, len: u64) {
        let mut s = self.inner.lock().unwrap();
        s.judging.remove(&id);
        s.judged_len.insert(id, len);
    }
}

/// タスクを Claude Desktop の会話に任せる（会話が無ければ作り、Desktop で開き、指示を届ける）。
/// claude を何度か動かすので裏で進め、すぐ返る。届いたことを transcript で確かめてから running にし、
/// 失敗したら needs_you にして知らせる
pub fn delegate_in_background(core: &SharedCore, task_id: i64, brief: Brief) -> Result<Task> {
    delegate_message(core, task_id, brief, MessageOrigin::default())
}

pub(crate) fn delegate_message(core: &SharedCore, task_id: i64, brief: Brief, origin: MessageOrigin) -> Result<Task> {
    let task = orchestrator::get_task(core, task_id)?;
    if task.status.is_closed() {
        bail!("#{task_id} はすでに終わっています");
    }
    if core.runs.is_task_running(task_id) {
        bail!("#{task_id} はバックグラウンドで実行中です。停止してから Claude Desktop で開いてください");
    }
    if !core.desktop.try_begin_send(task_id) {
        bail!("#{task_id} は Claude Desktop への依頼を準備中です");
    }
    let patch = TaskPatch {
        executor: Some(Executor::Desktop),
        status_line: Some("Claude Desktop に依頼を準備中".into()),
        ..Default::default()
    };
    let t = match core.store.update_task(task_id, patch) {
        Ok(t) => t,
        Err(e) => {
            core.desktop.end_send(task_id);
            return Err(e);
        }
    };
    core.emit_tasks();
    let core = core.clone();
    tokio::spawn(async move {
        let r = delegate_inner(&core, task_id, &brief, origin).await;
        core.desktop.end_send(task_id);
        if let Err(e) = r {
            report_failure(&core, task_id, &e);
        }
    });
    Ok(t)
}

fn report_failure(core: &Core, task_id: i64, e: &anyhow::Error) {
    log::warn!("#{task_id} を Claude Desktop に依頼できませんでした: {e:#}");
    let needs = format!("Claude Desktop に依頼できませんでした: {}", clip(&format!("{e:#}"), 200));
    let patch = TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(needs.clone()), ..Default::default() };
    if let Err(e) = core.store.update_task(task_id, patch).and_then(|_| core.store.add_event(task_id, "error", &needs).map(drop)) {
        log::error!("{e:#}");
    }
    core.emit_tasks();
    core.toast("error", format!("#{task_id} {needs}"), Some(task_id));
}

/// Belph から Desktop の会話へ指示を送れる OS か（Windows は can_send_to_desktop の説明のとおり、まだ送れない）。
/// 送れない OS では「Claude Desktop で進める」の設定を出さない
pub const CAN_SEND: bool = cfg!(unix);

/// Belph から Desktop の会話へ指示を送れるか
#[cfg(unix)]
fn can_send_to_desktop() -> Result<()> {
    Ok(())
}

/// Windows の受け口（名前付きパイプ）は、最初の行で鍵つきの名乗りを求める（2.1.353 で確認。名乗らない行は捨てられ、
/// 指示は届かない）。会話が置いている鍵（peerToken）だけで名乗っても届かなかった（1回試した）。
/// 会話を開いて待たせる前に止める
#[cfg(windows)]
fn can_send_to_desktop() -> Result<()> {
    bail!("Windows では、Claude Desktop の会話に Belph から指示を送る部分がまだ動きません。チケットの「Desktop で開く」は使えます")
}

async fn delegate_inner(core: &SharedCore, task_id: i64, brief: &Brief, origin: MessageOrigin) -> Result<Task> {
    can_send_to_desktop()?;
    let task = orchestrator::get_task(core, task_id)?;
    if task.status.is_closed() {
        bail!("#{task_id} はすでに終わっています");
    }
    if core.runs.is_task_running(task_id) {
        bail!("#{task_id} はバックグラウンドで実行中です。停止してから Claude Desktop で開いてください");
    }
    let cwd = orchestrator::task_cwd(core, &task)?;
    let poteto_mode = match brief {
        Brief::Start(_) => orchestrator::poteto_mode_for(core, &task)?,
        Brief::Reply(_) | Brief::Nudge(_) => None,
    };
    // 会話が無ければ作る（Desktop は既にある会話しか開けないため）。作るターンはツールが無いので仕事はさせない
    let sid = match &task.session_id {
        Some(sid) => sid.clone(),
        None => {
            let sid = uuid::Uuid::new_v4().to_string();
            create_session(core, &cwd, &sid, &task).await?;
            let patch = TaskPatch {
                session_id: Some(sid.clone()),
                cwd: task.cwd.is_none().then(|| cwd.to_string_lossy().into_owned()),
                ..Default::default()
            };
            core.store.update_task(task_id, patch)?;
            sid
        }
    };
    crate::taskdiff::remember_baseline(core, task_id, &cwd);
    let pid = ensure_held(core, &sid, &cwd).await?;
    let settings = core.store.get_settings()?;
    // 受け入れ要件の対象リポジトリを report の確かめと揃えるため、解決済みの作業ディレクトリで指示書を作る
    let resolved = Task { cwd: Some(cwd.to_string_lossy().into_owned()), ..task.clone() };
    let text = brief.text(&resolved, poteto_mode.as_deref(), resolved.stages(), &settings.auto_prompts.effective().autonomy, &settings.work_profile);
    send_text(&core.env.home, &inbox_of(&core.env.home, pid)?, &sid, &text).await?;
    core.store.add_event(task_id, "brief", &format!("Claude Desktop に送った指示:\n{text}"))?;
    let (line, event) = match brief {
        Brief::Start(_) => ("Claude Desktop で作業中", "Claude Desktop に依頼"),
        Brief::Reply(_) => ("返事を受けて Desktop で再開", "Claude Desktop に返事を伝えた"),
        Brief::Nudge(_) => ("止まっていたので続きを促した", "Claude Desktop に続きを促した"),
    };
    let t = core.store.update_task(
        task_id,
        TaskPatch {
            executor: Some(Executor::Desktop),
            message_origin: origin,
            pstack_active: matches!(brief, Brief::Start(_)).then_some(poteto_mode.is_some()),
            status: Some(TaskStatus::Running),
            status_line: Some(line.into()),
            needs: Some(String::new()),
            blocker: Some(String::new()),
            activity: Some(String::new()),
            ..Default::default()
        },
    )?;
    core.store.add_event(task_id, "status", event)?;
    core.emit_tasks();
    Ok(t)
}

/// Belph の窓口を、Claude Desktop の会話も読むユーザー設定に belph-desktop として登録する。
/// Desktop の会話は Desktop が起動するので --mcp-config を渡せず、ここに無いと report を呼べない
/// （2.1.331 で確認: Desktop が開いた会話はユーザー設定の HTTP の MCP を読み、承認待ちにならずに呼べた。既定の権限モード auto で）。
/// すでに同じ URL で登録されていれば何もしない（~/.claude.json を毎回書き換えない）
pub async fn register_mcp_server(core: &Core) -> Result<()> {
    let endpoint = core.mcp.get().ok_or_else(|| anyhow!("MCP サーバーがまだ起動していません"))?;
    let url = endpoint.url(&crate::mcp::McpScope::Desktop);
    let name = crate::mcp::DESKTOP_SERVER_NAME;
    let mut get = core.env.claude_command()?;
    get.args(["mcp", "get", name]).current_dir(&core.env.home);
    // 未登録なら失敗で返るので、出力だけを見る
    let current = run_helper(get, "登録を確かめられませんでした").await.unwrap_or_default();
    if registered_at(&current, &url) {
        return Ok(());
    }
    let mut remove = core.env.claude_command()?;
    remove.args(["mcp", "remove", "--scope", "user", name]).current_dir(&core.env.home);
    // 古い URL の登録があれば消す。無ければ失敗するが、それでよい
    let _ = run_helper(remove, "古い登録を消せませんでした").await;
    let mut add = core.env.claude_command()?;
    add.args(["mcp", "add", "--scope", "user", "--transport", "http", name, &url]).current_dir(&core.env.home);
    run_helper(add, "Claude Desktop 用の窓口をユーザー設定に登録できませんでした").await?;
    log::info!("{name} を {url} でユーザー設定に登録しました");
    Ok(())
}

/// `claude mcp get` の出力が、ユーザー設定に url で登録されていることを示すか
fn registered_at(get_output: &str, url: &str) -> bool {
    let lines: Vec<&str> = get_output.lines().map(str::trim).collect();
    lines.iter().any(|l| l.starts_with("Scope: User")) && lines.iter().any(|l| l.strip_prefix("URL: ") == Some(url))
}

/// 補助の claude を動かし、標準出力を返す。失敗したら what と最後のエラー行
async fn run_helper(mut cmd: tokio::process::Command, what: &str) -> Result<String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(HELPER_TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow!("{what}: {} 秒以内に終わりませんでした", HELPER_TIMEOUT.as_secs()))?
        .with_context(|| format!("{what}: claude を起動できません"))?;
    if !out.status.success() {
        let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let why = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("原因不明");
        bail!("{what}: {}", clip(why, 200));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Desktop で開く会話を作る。Desktop には新しい会話を作って動かす入口が無い（claude://code/new も
/// --desktop も入力欄に入れるだけ）ので、-p の短い1ターンで作る。この -p にはツールを渡さない。
/// 仕事の指示を入れると、ツール無しで考え込んで終わらない（180 秒を超えることがある）
/// モデルは渡さない（Desktop で再開した時に既定のモデルで動かすため）
async fn create_session(core: &Core, cwd: &Path, sid: &str, task: &Task) -> Result<()> {
    let name = format!("Belph #{} {}", task.id, task.title);
    let mut cmd = core.env.claude_command()?;
    cmd.args(["-p", "--session-id", sid, "-n", &name, "--tools", "", "--strict-mcp-config", "--mcp-config", EMPTY_MCP])
        .args(["--", &prompts::desktop_session_opener(task)])
        .current_dir(cwd);
    run_helper(cmd, "Claude Desktop 用の会話を作れませんでした").await.map(drop)
}

/// 会話を使っているプロセスの pid。誰も使っていなければ Desktop で開いて、開くのを待つ
async fn ensure_held(core: &SharedCore, sid: &str, cwd: &Path) -> Result<i64> {
    refresh_sessions(core).await;
    if let Some(pid) = held_by(core, sid) {
        return Ok(pid);
    }
    // 終わったタスクの会話が Desktop の同時実行の枠を使ったままだと、新しい会話が動かない
    if release_finished(core) > 0 {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    orchestrator::open_new_in_desktop(&core.env, sid, cwd).await?;
    let deadline = tokio::time::Instant::now() + HOLD_TIMEOUT;
    loop {
        refresh_sessions(core).await;
        if let Some(pid) = held_by(core, sid) {
            return Ok(pid);
        }
        if tokio::time::Instant::now() >= deadline {
            if desktop_was_at_cap(&core.env.home, sid) {
                bail!(
                    "Claude Desktop で同時に動かせる会話が上限に達していて、この会話を動かせませんでした。\
                     Desktop で使っていない会話を閉じてから、もう一度頼んでください"
                );
            }
            bail!("Claude Desktop が会話を開いたことを {} 秒以内に確かめられませんでした", HOLD_TIMEOUT.as_secs());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn refresh_sessions(core: &Core) {
    if let Err(e) = crate::sessions::poll_once(core).await {
        log::warn!("セッション一覧を更新できませんでした: {e:#}");
    }
}

/// 終わった（done・dropped）Desktop のタスクの会話で、idle のまま Desktop が動かし続けているもの。
/// 会話の記録は残るので、止めても Desktop から開き直せる
fn finished_holders(core: &Core) -> Vec<(i64, i64)> {
    let sessions = core.sessions.lock().unwrap().clone();
    sessions
        .iter()
        .filter(|s| s.kind == "interactive" && s.status == "idle")
        .filter_map(|s| {
            let t = core.store.find_task_by_session(&s.session_id).ok().flatten()?;
            (t.executor == Executor::Desktop && t.status.is_closed()).then_some((t.id, s.pid))
        })
        .collect()
}

/// 終わったタスクの会話のプロセスを止めて、Desktop の同時実行の枠を空ける。止めた数を返す
pub(crate) fn release_finished(core: &Core) -> usize {
    let mut released = 0;
    for (task_id, pid) in finished_holders(core) {
        if !core.desktop.try_release(pid) {
            continue;
        }
        if let Err(e) = stop_conversation(pid) {
            log::warn!("#{task_id} の Desktop の会話（pid {pid}）を止められませんでした: {e}");
            continue;
        }
        released += 1;
        if let Err(e) = core.store.add_event(task_id, "status", "終わったので Claude Desktop の会話を止めた（記録は残り、Desktop から開き直せる）") {
            log::warn!("#{task_id} の記録を書けませんでした: {e:#}");
        }
    }
    released
}

/// 会話を動かしているプロセスを止める
#[cfg(unix)]
fn stop_conversation(pid: i64) -> std::io::Result<()> {
    // SAFETY: kill は pid とシグナル番号を受け取るだけで、メモリには触れない
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn stop_conversation(pid: i64) -> std::io::Result<()> {
    let pid = u32::try_from(pid).map_err(|_| std::io::Error::other("pid が範囲外です"))?;
    crate::winproc::terminate(pid)
}

/// 会話の受け口の場所
#[cfg(unix)]
fn inbox_of(_home: &Path, pid: i64) -> Result<PathBuf> {
    Ok(Path::new(SOCK_DIR).join(format!("{pid}.sock")))
}

/// Windows の受け口は名前付きパイプで、名前は会話ごとに違う。
/// claude が自分の記録（~/.claude/sessions/<pid>.json の messagingSocketPath）に書いている（2.1.353 で確認）
#[cfg(windows)]
fn inbox_of(home: &Path, pid: i64) -> Result<PathBuf> {
    let record = home.join(".claude").join("sessions").join(format!("{pid}.json"));
    let text = std::fs::read_to_string(&record).with_context(|| format!("会話の記録（{}）を読めません", record.display()))?;
    let v: Value = serde_json::from_str(&text).with_context(|| format!("会話の記録（{}）を解釈できません", record.display()))?;
    let path = v.get("messagingSocketPath").and_then(Value::as_str).filter(|p| !p.is_empty());
    path.map(PathBuf::from).ok_or_else(|| anyhow!("会話の記録（{}）に受け口の場所がありません", record.display()))
}

#[cfg(unix)]
async fn write_inbox(_home: &Path, sock: &Path, line: &str) -> Result<()> {
    let mut stream = tokio::net::UnixStream::connect(sock)
        .await
        .with_context(|| format!("Claude Desktop の会話の受け口（{}）につなげません", sock.display()))?;
    tokio::io::AsyncWriteExt::write_all(&mut stream, line.as_bytes()).await.context("Claude Desktop に指示を送れませんでした")?;
    Ok(())
}

/// Windows の受け口は、最初の行で名乗らないと受け取らない（2.1.353 で確認。Unix の受け口には無い決まり）。
/// 名乗りは入れていないので、ここで書いた行は今は捨てられる（can_send_to_desktop が手前で止めている）
#[cfg(windows)]
async fn write_inbox(_home: &Path, sock: &Path, line: &str) -> Result<()> {
    let mut pipe = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(sock)
        .with_context(|| format!("Claude Desktop の会話の受け口（{}）につなげません", sock.display()))?;
    tokio::io::AsyncWriteExt::write_all(&mut pipe, line.as_bytes()).await.context("Claude Desktop に指示を送れませんでした")?;
    tokio::io::AsyncWriteExt::flush(&mut pipe).await.context("Claude Desktop に指示を送れませんでした")?;
    Ok(())
}

/// Desktop の記録で、この会話を開こうとした直後に同時実行の上限で止められていたか
fn desktop_was_at_cap(home: &Path, sid: &str) -> bool {
    let Ok(log) = read_tail(&home.join(DESKTOP_LOG), 256 * 1024) else { return false };
    let opening = format!("Warming session local_{sid}");
    let lines: Vec<&str> = log.lines().collect();
    let Some(i) = lines.iter().rposition(|l| l.contains(&opening)) else { return false };
    lines[i + 1..].iter().take(4).any(|l| l.contains(DESKTOP_CAP_MARK))
}

fn holder_pid(core: &Core, sid: &str) -> Option<i64> {
    core.sessions.lock().unwrap().iter().find(|s| s.session_id == sid).map(|s| s.pid)
}

/// 指示を送る相手: 会話を動かしているプロセスの pid
#[cfg(unix)]
fn held_by(core: &Core, sid: &str) -> Option<i64> {
    holder_pid(core, sid)
}

#[cfg(windows)]
fn held_by(core: &Core, sid: &str) -> Option<i64> {
    holder_pid(core, sid).or_else(|| recorded_holder(&core.env.home, sid, |pid| crate::sessions::executable_path(pid).is_some()))
}

/// Windows の Desktop が開いたばかりで、まだ発言の無い会話は `claude agents --json` に出ない
/// （会話の記録に spare: true が付く。2.1.353 で確認）。記録（~/.claude/sessions/<pid>.json）から、動いているプロセスを探す
#[cfg(windows)]
fn recorded_holder(home: &Path, sid: &str, alive: impl Fn(i64) -> bool) -> Option<i64> {
    std::fs::read_dir(home.join(".claude").join("sessions"))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str::<Value>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .filter(|v| v.get("sessionId").and_then(Value::as_str) == Some(sid))
        .filter_map(|v| v.get("pid").and_then(Value::as_i64))
        .find(|pid| alive(*pid))
}

/// 会話の受け口（/tmp/cc-socks/<pid>.sock）に全文を直接書き、会話の記録に現れるまで待つ。
/// 受け口は 1 行の JSON を受け取る（2.1.339 の SendMessage が書く形。認証は無い）。
/// LLM に写させないので長い指示も欠けずに届き、Desktop の画面に全文が出る
async fn send_text(home: &Path, sock: &Path, sid: &str, text: &str) -> Result<()> {
    let transcript = find_transcript(home, sid).ok_or_else(|| anyhow!("会話の記録（{sid}）が見つかりません"))?;
    let offset = std::fs::metadata(&transcript)?.len();
    write_inbox(home, sock, &inbox_line(text)).await?;
    // 記録には JSON の文字列として残るので、最初の行を同じ形にして探す
    let needle = delivery_needle(text);
    let deadline = tokio::time::Instant::now() + DELIVERY_TIMEOUT;
    loop {
        if read_from(&transcript, offset).is_ok_and(|t| t.contains(&needle)) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("Claude Desktop に指示が届いたことを {} 秒以内に確かめられませんでした", DELIVERY_TIMEOUT.as_secs());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn inbox_line(text: &str) -> String {
    let msg = serde_json::json!({
        "msgV": 1,
        "msg_id": uuid::Uuid::new_v4().to_string(),
        "type": "user",
        "message": {"role": "user", "content": text},
        "priority": "next",
        "from": "belph",
    });
    format!("{msg}\n")
}

/// 送った文の最初の行を、会話の記録（JSON）に書かれる形にしたもの
fn delivery_needle(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(text);
    let quoted = serde_json::to_string(first).unwrap_or_default();
    quoted.trim_matches('"').to_string()
}

/// ファイルの offset バイト目以降
fn read_from(path: &Path, offset: u64) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// ~/.claude/projects/<作業ディレクトリ由来の名前>/<sid>.jsonl
pub(crate) fn find_transcript(home: &Path, sid: &str) -> Option<PathBuf> {
    let file = format!("{sid}.jsonl");
    std::fs::read_dir(home.join(".claude/projects"))
        .ok()?
        .flatten()
        .map(|e| e.path().join(&file))
        .find(|p| p.is_file())
}

/// ファイルの末尾 max_bytes を読む。途中から読んだ時は最初の欠けた行を捨てる
pub(crate) fn read_tail(path: &Path, max_bytes: u64) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok(if start > 0 { text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default() } else { text })
}

/// 会話記録の1項目
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Entry {
    /// 利用者・Belph・他の会話からの発言
    User(String),
    Claude(String),
    /// ツールの操作（チケットの activity と同じ書き方）
    Tool(String),
    /// 失敗したツールの結果（権限の拒否とその理由など）。なぜ止まったかをチケットと秘書に見せるため残す
    Error(String),
}

/// transcript（jsonl）から発言と操作を順に取り出す。成功したツールの結果・内部の記録は捨てる
pub(crate) fn parse_entries(jsonl: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    // 失敗した時に「何をして」失敗したかを添えるため、ツールの呼び出しを id で覚えておく
    let mut calls: HashMap<String, String> = HashMap::new();
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let role = v.get("type").and_then(Value::as_str).unwrap_or("");
        let content = &v["message"]["content"];
        match (role, content) {
            ("user", Value::String(s)) => push_text(&mut out, Entry::User, s),
            ("user" | "assistant", Value::Array(blocks)) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let s = b.get("text").and_then(Value::as_str).unwrap_or("");
                            if role == "user" { push_text(&mut out, Entry::User, s) } else { push_text(&mut out, Entry::Claude, s) }
                        }
                        Some("tool_use") => {
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("");
                            if let Some(id) = b.get("id").and_then(Value::as_str) {
                                let what = b["input"].get("command").and_then(Value::as_str).map_or(name.to_string(), str::to_string);
                                calls.insert(id.to_string(), what);
                            }
                            if let Some(act) = orchestrator::worker_activity(name, &b["input"]) {
                                out.push(Entry::Tool(act));
                            }
                        }
                        Some("tool_result") if b.get("is_error").and_then(Value::as_bool) == Some(true) => {
                            let why = clip(tool_result_text(&b["content"]).trim(), ERROR_REASON_CHARS);
                            let what = b.get("tool_use_id").and_then(Value::as_str).and_then(|id| calls.get(id));
                            let text = match what {
                                Some(w) => format!("{why} ／ 操作: {}", without_heredocs(w).split_whitespace().collect::<Vec<_>>().join(" ")),
                                None => why,
                            };
                            push_text(&mut out, Entry::Error, &text);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// コマンドからヒアドキュメントの本文を除く（コミットメッセージなどで長くなり、後ろの git push が切れて見えなくなるため）
fn without_heredocs(cmd: &str) -> String {
    let mut out = Vec::new();
    let mut end: Option<String> = None;
    for line in cmd.lines() {
        if let Some(term) = &end {
            if line.trim() == term {
                out.push(line);
                end = None;
            }
            continue;
        }
        out.push(line);
        if let Some((_, rest)) = line.split_once("<<") {
            let term: String = rest.trim_start_matches('-').split_whitespace().next().unwrap_or("").trim_matches(['\'', '"']).to_string();
            if !term.is_empty() {
                end = Some(term);
            }
        }
    }
    out.join("\n")
}

/// tool_result の content（文字列か、text ブロックの配列）を文字列にする
fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn push_text(out: &mut Vec<Entry>, make: fn(String) -> Entry, s: &str) {
    let s = s.trim();
    if !s.is_empty() {
        out.push(make(clip(s, ENTRY_CHARS)));
    }
}

/// 判定役に渡す会話の末尾（新しい方から max_chars まで）
pub(crate) fn digest(entries: &[Entry], max_chars: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for e in entries.iter().rev() {
        let line = match e {
            Entry::User(s) => format!("[依頼・利用者] {s}"),
            Entry::Claude(s) => format!("[Claude] {s}"),
            Entry::Tool(s) => format!("[操作] {s}"),
            Entry::Error(s) => format!("[エラー] {s}"),
        };
        used += line.chars().count() + 1;
        if used > max_chars && !lines.is_empty() {
            break;
        }
        lines.push(line);
    }
    lines.reverse();
    lines.join("\n")
}

/// タスクの会話（Desktop・裏の実行役のどちらも）の末尾。秘書が「なぜ止まったか」を答えるのに使う。記録が無ければ None
pub(crate) fn recent_conversation(home: &Path, sid: &str, max_chars: usize) -> Option<String> {
    let path = find_transcript(home, sid)?;
    let entries = parse_entries(&read_tail(&path, TAIL_BYTES).ok()?);
    (!entries.is_empty()).then(|| digest(&entries, max_chars))
}

/// 直近の操作（チケットの activity）
pub(crate) fn last_activity(entries: &[Entry]) -> Option<String> {
    entries.iter().rev().find_map(|e| match e {
        Entry::Tool(s) => Some(s.clone()),
        _ => None,
    })
}

/// 判定役の出力（--output-format json）を結論と費用にする
pub(crate) fn parse_judgement(stdout: &str) -> Result<(Judgement, f64)> {
    let v: Value = serde_json::from_str(stdout.trim()).context("判定役の出力を読めません")?;
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        bail!("判定役がエラーで終わりました: {}", clip(v.get("result").and_then(Value::as_str).unwrap_or(""), 200));
    }
    let o = v.get("structured_output").filter(|o| o.is_object()).ok_or_else(|| anyhow!("判定役の出力に structured_output がありません"))?;
    let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let cost = v.get("total_cost_usd").and_then(Value::as_f64).unwrap_or(0.0);
    if o.get("state").and_then(Value::as_str) == Some("stalled") {
        let nudge = text("nudge").ok_or_else(|| anyhow!("判定役が stalled なのに nudge がありません"))?;
        return Ok((Judgement::Stalled { status_line: text("status_line").unwrap_or_default(), nudge }, cost));
    }
    let state = match o.get("state").and_then(Value::as_str) {
        Some("running") => TaskStatus::Running,
        Some("needs_you") => TaskStatus::NeedsYou,
        Some("blocked") => TaskStatus::Blocked,
        Some("done") => TaskStatus::Done,
        other => bail!("判定役の state が不正です: {other:?}"),
    };
    let report = WorkerReport {
        state,
        status_line: text("status_line").unwrap_or_default(),
        needs: text("needs"),
        blocker: text("blocker"),
        result: text("result"),
        phase: None,
        brief: None,
        phase_note: None,
    };
    Ok((Judgement::Report(report), cost))
}

/// Desktop に任せたチケット（running / needs_you）を、会話の様子に合わせて更新する。セッション監視の後に呼ぶ。
/// 会話が閉じられたチケットはそのままにする（Desktop で再び開けば追い始める）
/// 止まっている Desktop の会話（記録の長さ付き）
#[derive(Debug, Clone)]
pub struct Idle {
    pub task: Task,
    pub path: PathBuf,
    pub len: u64,
}

/// Desktop に任せたチケットの会話を見る。動いている会話は running にし（LLM は使わない）、止まっている会話を返す
pub fn scan(core: &SharedCore) -> Result<Vec<Idle>> {
    release_finished(core);
    let tasks = core.store.list_tasks(Some(&[TaskStatus::Running, TaskStatus::NeedsYou]), false)?;
    let sessions = core.sessions.lock().unwrap().clone();
    let mut idle = Vec::new();
    for t in tasks.into_iter().filter(|t| t.executor == Executor::Desktop) {
        let Some(sid) = t.session_id.clone() else { continue };
        let Some(s) = sessions.iter().find(|s| s.session_id == sid) else { continue };
        let Some(path) = find_transcript(&core.env.home, &sid) else { continue };
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if s.status == "busy" {
            if let Err(e) = mark_busy(core, &t, &path) {
                log::warn!("#{} の作業の様子を読めませんでした: {e:#}", t.id);
            }
        } else {
            idle.push(Idle { task: t, path, len });
        }
    }
    Ok(idle)
}

/// 止まった会話ごとに判定役を起こす（裏で進める）。起こした数を返す
pub fn judge(core: &SharedCore, idle: Vec<Idle>) -> usize {
    let mut started = 0;
    for Idle { task, path, len } in idle {
        if !core.desktop.try_begin_judge(task.id, len) {
            continue;
        }
        started += 1;
        let core = core.clone();
        tokio::spawn(async move {
            if let Err(e) = judge_and_apply(&core, task.id, &path).await {
                log::warn!("#{} の判定: {e:#}", task.id);
            }
            core.desktop.end_judge(task.id, len);
        });
    }
    started
}

/// 既定の図の Desktop の流れ（会話を見る → 記録が増えた会話だけ判定役）
#[cfg(test)]
pub async fn track_tick(core: &SharedCore) -> Result<()> {
    let idle = scan(core)?.into_iter().filter(|i| core.desktop.would_judge(i.task.id, i.len)).collect();
    judge(core, idle);
    Ok(())
}

/// 会話が動いている間: running にし、直近の操作を activity に出す（LLM は使わない）
fn mark_busy(core: &Core, t: &Task, path: &Path) -> Result<()> {
    let activity = last_activity(&parse_entries(&read_tail(path, TAIL_BYTES)?)).unwrap_or_default();
    if t.status == TaskStatus::Running && t.activity == activity {
        return Ok(());
    }
    let mut patch = TaskPatch { activity: Some(activity), ..Default::default() };
    if t.status != TaskStatus::Running {
        patch.status = Some(TaskStatus::Running);
        patch.needs = Some(String::new());
        patch.status_line = Some("Claude Desktop で作業中".into());
        core.store.add_event(t.id, "status", "Claude Desktop で作業再開")?;
    }
    core.store.update_task(t.id, patch)?;
    core.emit_tasks();
    Ok(())
}

/// 会話が止まった時: 判定役が記録の末尾を読んでチケットの状態を決める
async fn judge_and_apply(core: &SharedCore, id: i64, path: &Path) -> Result<()> {
    let task = orchestrator::get_task(core, id)?;
    let entries = parse_entries(&read_tail(path, TAIL_BYTES)?);
    if entries.is_empty() {
        return Ok(());
    }
    let prompt = prompts::desktop_judge_prompt(&task, &digest(&entries, DIGEST_CHARS));
    let mut cmd = core.env.claude_command()?;
    cmd.args(["-p", "--model", HELPER_MODEL, "--no-session-persistence", "--output-format", "json", "--tools", ""])
        .args(["--strict-mcp-config", "--mcp-config", EMPTY_MCP, "--json-schema", JUDGE_SCHEMA, "--", &prompt])
        .current_dir(&core.env.home);
    let (judgement, cost) = parse_judgement(&run_helper(cmd, "Claude Desktop の進み具合を判定できませんでした").await?)?;
    if cost > 0.0 {
        core.store.add_task_cost(id, cost)?;
    }
    // 判定中に人や秘書がチケットを動かしていたら上書きしない
    let now = orchestrator::get_task(core, id)?;
    if now.status != task.status || now.executor != Executor::Desktop {
        return Ok(());
    }
    apply_judgement(core, &task, judgement)
}

/// 判定をチケットに反映する。停滞なら人に回さず、次の手を会話に送って続けさせる（MAX_NUDGES 回まで）
pub(crate) fn apply_judgement(core: &SharedCore, task: &Task, judgement: Judgement) -> Result<()> {
    let id = task.id;
    // 工程の決まりに従うタスクは、受け入れ要件が受け取られた報告（mcp の report）でしか完了にしない。
    // 会話が「完了」と言って止まっただけなら、受け入れ要件を付けて報告し直すよう促す
    let judgement = match judgement {
        Judgement::Report(r) if r.state == TaskStatus::Done && task.pstack_active => {
            Judgement::Stalled {
                status_line: "実行役の検証報告待ち".into(),
                nudge: format!("チケット #{id} の完了報告では task_id={id} を指定してください。{} 受け入れ要件がある場合は acceptance も付けてください。", prompts::VERIFICATION_NUDGE),
            }
        }
        Judgement::Report(r) if r.state == TaskStatus::Done && crate::phases::governed(task) => {
            Judgement::Stalled { status_line: "受け入れ要件の報告待ち".into(), nudge: prompts::acceptance_nudge(id, true) }
        }
        j => j,
    };
    let mut report = match judgement {
        Judgement::Report(r) => {
            core.desktop.reset_nudges(id);
            r
        }
        Judgement::Stalled { status_line, nudge } => {
            let n = core.desktop.count_nudge(id);
            if n > MAX_NUDGES {
                core.desktop.reset_nudges(id);
                WorkerReport {
                    state: TaskStatus::NeedsYou,
                    status_line,
                    needs: Some(format!("{MAX_NUDGES}回促しても進みません。会話を見て指示してください（次の手の案: {nudge}）")),
                    blocker: None,
                    result: None,
                    phase: None,
                    brief: None,
                    phase_note: None,
                }
            } else {
                core.store.add_event(id, "progress", &format!("止まっていたので自動で促した（{n}/{MAX_NUDGES}）: {nudge}"))?;
                delegate_in_background(core, id, Brief::Nudge(nudge))?;
                return Ok(());
            }
        }
    };
    if report.status_line.is_empty() {
        report.status_line = task.status_line.clone();
    }
    orchestrator::apply_report(core, id, report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NewTask;
    use crate::state::testing::core_with_sink;

    /// 2.1.327 の Desktop の会話記録（抜粋・実物の形）
    const TRANSCRIPT: &str = r#"{"type":"user","message":{"role":"user","content":"これは Belph の接続テストです。"}}
{"type":"assistant","message":{"content":[{"type":"text","text":"待機します"}]}}
{"type":"attachment","attachment":{}}
{"type":"user","message":{"content":[{"type":"text","text":"Another Claude session sent a message: <cross-session-message from=\"uds:/tmp/cc-socks/1.sock\">Belph からの依頼です</cross-session-message>"}]}}
{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"..."},{"type":"tool_use","name":"Bash","input":{"command":"gh pr view 12\necho"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"巨大な出力"}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__belph__report","input":{}},{"type":"text","text":"完了: PR を出しました https://github.com/o/r/pull/1"}]}}
{"type":"system","subtype":"stop_hook_summary"}
not json"#;

    #[test]
    fn parse_entries_keeps_messages_and_tools_and_drops_results() {
        let e = parse_entries(TRANSCRIPT);
        assert_eq!(
            e,
            vec![
                Entry::User("これは Belph の接続テストです。".into()),
                Entry::Claude("待機します".into()),
                Entry::User(
                    "Another Claude session sent a message: <cross-session-message from=\"uds:/tmp/cc-socks/1.sock\">Belph からの依頼です</cross-session-message>"
                        .into()
                ),
                Entry::Tool("gh pr view 12".into()),
                Entry::Claude("完了: PR を出しました https://github.com/o/r/pull/1".into()),
            ]
        );
        assert_eq!(last_activity(&e).as_deref(), Some("gh pr view 12"));
    }

    #[test]
    fn a_denied_command_keeps_the_reason_and_the_command_without_its_heredoc() {
        // コミットメッセージのヒアドキュメントの後ろに git push があり、auto mode に拒否された
        let jsonl = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"cd /repo && git add a.md && git commit -q -F - <<'EOF'\ndocs: 長いコミットメッセージ\n\n本文がここに何行も続く\nEOF\ngit push -q origin docs/x"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","is_error":true,"content":"Permission for this action was denied by the Claude Code auto mode classifier. Reason: [Destructive or Unwanted Actions]."}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"成功した結果は捨てる"}]}}"#;
        let e = parse_entries(jsonl);
        assert_eq!(e.len(), 2, "{e:?}");
        let Entry::Error(text) = &e[1] else { panic!("{e:?}") };
        assert!(text.contains("auto mode classifier. Reason: [Destructive or Unwanted Actions]"), "{text}");
        assert!(text.contains("git push -q origin docs/x"), "後ろの push が見える: {text}");
        assert!(!text.contains("本文がここに"), "ヒアドキュメントの本文は除く: {text}");
        assert!(digest(&e, 2000).contains("[エラー] Permission for this action"));
    }

    #[test]
    fn digest_keeps_the_newest_entries_within_the_limit() {
        let e = vec![Entry::User("古い依頼".into()), Entry::Tool("Bash ls".into()), Entry::Claude("新しい報告".into())];
        assert_eq!(digest(&e, 1000), "[依頼・利用者] 古い依頼\n[操作] Bash ls\n[Claude] 新しい報告");
        assert_eq!(digest(&e, 15), "[Claude] 新しい報告");
        // 最新の1件は上限を超えても落とさない
        assert_eq!(digest(&e, 1), "[Claude] 新しい報告");
    }

    #[test]
    fn read_tail_drops_the_partial_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        std::fs::write(&p, "first line\nsecond\nthird\n").unwrap();
        assert_eq!(read_tail(&p, 1024).unwrap(), "first line\nsecond\nthird\n");
        assert_eq!(read_tail(&p, 10).unwrap(), "third\n");
    }

    #[test]
    fn find_transcript_searches_every_project_dir() {
        let home = tempfile::tempdir().unwrap();
        let proj = home.path().join(".claude/projects/-Users-x-repo");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sid-1.jsonl"), "").unwrap();
        assert_eq!(find_transcript(home.path(), "sid-1"), Some(proj.join("sid-1.jsonl")));
        assert_eq!(find_transcript(home.path(), "sid-2"), None);
    }

    #[test]
    fn parse_judgement_reads_structured_output_and_cost() {
        // 2.1.327 の -p --output-format json --json-schema の実際の形（抜粋）
        let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"{}","total_cost_usd":0.0021,
            "structured_output":{"state":"needs_you","status_line":"方針の確認待ち","needs":"A案かB案か決めてください","result":""}}"#;
        let (r, cost) = parse_judgement(out).unwrap();
        assert_eq!(
            r,
            Judgement::Report(WorkerReport {
                state: TaskStatus::NeedsYou,
                status_line: "方針の確認待ち".into(),
                needs: Some("A案かB案か決めてください".into()),
                blocker: None,
                result: None,
                phase: None,
                brief: None,
                phase_note: None,
            })
        );
        assert_eq!(cost, 0.0021);
        let stalled = r#"{"is_error":false,"structured_output":{"state":"stalled","status_line":"CI 待ちで停止","nudge":"gh pr checks 1 --watch で待つ"}}"#;
        assert_eq!(
            parse_judgement(stalled).unwrap().0,
            Judgement::Stalled { status_line: "CI 待ちで停止".into(), nudge: "gh pr checks 1 --watch で待つ".into() }
        );
        assert!(parse_judgement(r#"{"is_error":false,"structured_output":{"state":"stalled","status_line":"x"}}"#).is_err());
        assert!(parse_judgement(r#"{"is_error":true,"result":"boom"}"#).unwrap_err().to_string().contains("boom"));
        assert!(parse_judgement(r#"{"is_error":false,"structured_output":{"state":"todo","status_line":"x"}}"#).is_err());
        assert!(parse_judgement(r#"{"is_error":false}"#).is_err());
    }

    #[test]
    fn tracker_judges_once_per_transcript_length_and_never_while_sending() {
        let t = DesktopTracker::new();
        assert!(t.try_begin_judge(1, 100));
        assert!(!t.try_begin_judge(1, 200), "判定中は重ねない");
        t.end_judge(1, 100);
        assert!(!t.try_begin_judge(1, 100), "記録が同じなら判定し直さない");
        assert!(t.try_begin_send(1));
        assert!(!t.try_begin_send(1), "送信は重ねない");
        assert!(!t.try_begin_judge(1, 300), "送信中は判定しない");
        t.end_send(1);
        assert!(t.try_begin_judge(1, 100), "送った後は同じ長さでも判定し直す");
    }

    /// 終わった修正の会話が Desktop の同時実行の枠（16件）を埋め、新しい依頼が全部失敗した
    #[test]
    fn finished_desktop_sessions_are_stopped_once_to_free_desktop_slots() {
        let (core, _) = core_with_sink();
        #[cfg(unix)]
        let mut done_proc = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        #[cfg(windows)]
        let mut done_proc = std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let session = |sid: &str, pid: i64, status: &str| crate::models::ClaudeSession {
            session_id: sid.into(),
            pid,
            cwd: "/repo".into(),
            kind: "interactive".into(),
            name: None,
            status: status.into(),
            started_at: 0,
            task_id: None,
        };
        let task = |sid: &str, executor, status| {
            let t = core.store.create_task(NewTask { title: sid.into(), executor: Some(executor), ..Default::default() }).unwrap();
            let patch = TaskPatch { status: Some(status), session_id: Some(sid.into()), ..Default::default() };
            core.store.update_task(t.id, patch).unwrap()
        };
        let done = task("done", Executor::Desktop, TaskStatus::Done);
        task("running", Executor::Desktop, TaskStatus::Running);
        task("done-busy", Executor::Desktop, TaskStatus::Done);
        task("background", Executor::Background, TaskStatus::Done);
        let fake_pid = 999_999; // 止めてはいけない会話の pid（存在しない）
        *core.sessions.lock().unwrap() = vec![
            session("done", done_proc.id() as i64, "idle"),
            session("running", fake_pid, "idle"),
            session("done-busy", fake_pid, "busy"),
            session("background", fake_pid, "idle"),
            session("not-belph", fake_pid, "idle"),
        ];

        assert_eq!(finished_holders(&core), vec![(done.id, done_proc.id() as i64)], "終わった Desktop の idle の会話だけ");
        assert_eq!(release_finished(&core), 1);
        let status = done_proc.wait().unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGTERM));
        #[cfg(windows)]
        assert!(!status.success(), "止められていない: {status:?}");
        assert_eq!(release_finished(&core), 0, "同じ会話は2度止めない");
        let events = core.store.list_events(done.id, 50).unwrap();
        assert_eq!(events.iter().filter(|e| e.text.contains("会話を止めた")).count(), 1);
    }

    #[test]
    fn a_timeout_says_desktop_was_full_only_when_its_log_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(DESKTOP_LOG);
        assert!(!desktop_was_at_cap(dir.path(), "sid-1"), "記録が無ければ分からない");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(
            &log,
            "[info] [CCD] Warming session local_sid-1\n[info] [CliGovernor] at cap=16; would evict local_x\n[info] [CliGovernor] at cap; yielding warm spawn\n\
             [info] [CCD] Warming session local_sid-2\n[info] [CCD] Session local_sid-2 warmed successfully in 145ms\n",
        )
        .unwrap();
        assert!(desktop_was_at_cap(dir.path(), "sid-1"));
        assert!(!desktop_was_at_cap(dir.path(), "sid-2"));
    }

    /// Desktop の画面に「タスク #1 用の会話です」としか出ず、何の仕事か分からなかった。
    /// 指示がファイルの場所だけで、Desktop の画面で何を頼んだか見えなかった。全文を送る
    #[test]
    fn desktop_shows_what_the_work_is_and_its_link() {
        let (core, _) = core_with_sink();
        let task = core
            .store
            .create_task(NewTask {
                title: "修正 api#118".into(),
                detail: "\n確認役の指摘: 切り戻し手順が PR 本文に無い\n詳細…".into(),
                source: Some("pr_fix".into()),
                source_url: Some("https://github.com/example/api/pull/118#belph-fix-2".into()),
                ..Default::default()
            })
            .unwrap();
        let opener = prompts::desktop_session_opener(&task);
        assert!(opener.contains("修正 api#118") && opener.contains("https://github.com/example/api/pull/118\n"), "{opener}");

        const A: &str = "- 方針";
        let start = Brief::Start(Some("先に設計を見せて".into())).text(&task, Some(Path::new("/p/SKILL.md")), &[], A, "");
        for want in ["切り戻し手順が PR 本文に無い", "先に設計を見せて", &format!("task_id={}", task.id), "/p/SKILL.md を Read"] {
            assert!(start.contains(want), "{want} が無い: {start}");
        }
        assert!(Brief::Reply("B案で".into()).text(&task, None, &[], A, "").contains("B案で"));
        assert!(Brief::Nudge("gh pr checks 118 --watch で待つ".into()).text(&task, None, &[], A, "").contains("gh pr checks 118 --watch で待つ"));
        assert!(Brief::Reply("ultracode で進めて".into()).text(&task, None, &[], A, "").ends_with("ultracode で進めてください。"));
    }

    /// Windows の受け口は名前付きパイプ。場所を会話の記録から引き、同じ1行の JSON を書く
    #[cfg(windows)]
    #[tokio::test]
    async fn on_windows_the_brief_goes_to_the_named_pipe_the_session_record_points_to() {
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join(".claude/projects/-work");
        std::fs::create_dir_all(&projects).unwrap();
        let transcript = projects.join("sid-1.jsonl");
        std::fs::write(&transcript, "").unwrap();
        let sessions = home.path().join(".claude/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        assert!(inbox_of(home.path(), 42).is_err(), "記録が無ければ場所は分からない");
        std::fs::write(sessions.join("42.json"), r#"{"pid":42,"sessionId":"sid-1"}"#).unwrap();
        assert!(inbox_of(home.path(), 42).unwrap_err().to_string().contains("受け口の場所がありません"));
        let pipe = format!(r"\\.\pipe\LOCAL\belph-test-{}", uuid::Uuid::new_v4().simple());
        std::fs::write(sessions.join("42.json"), serde_json::json!({"pid": 42, "sessionId": "sid-1", "messagingSocketPath": pipe}).to_string()).unwrap();
        let sock = inbox_of(home.path(), 42).unwrap();
        assert_eq!(sock, PathBuf::from(&pipe));
        // 一覧に出ない会話も、記録から持ち主が分かる。終わったプロセスの記録は数えない
        std::fs::write(sessions.join("42.abc.key"), "x").unwrap();
        assert_eq!(recorded_holder(home.path(), "sid-1", |_| true), Some(42));
        assert_eq!(recorded_holder(home.path(), "sid-1", |_| false), None);
        assert_eq!(recorded_holder(home.path(), "other", |_| true), None);

        let mut server = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();
        let t = transcript.clone();
        let receiver = tokio::spawn(async move {
            server.connect().await.unwrap();
            let mut reader = tokio::io::BufReader::new(&mut server);
            let mut line = String::new();
            tokio::io::AsyncBufReadExt::read_line(&mut reader, &mut line).await.unwrap();
            let msg: Value = serde_json::from_str(line.trim_end()).unwrap();
            let content = msg["message"]["content"].as_str().unwrap().to_string();
            let entry = serde_json::json!({"type": "user", "message": {"content": content}});
            std::fs::write(&t, format!("{entry}\n")).unwrap();
            content
        });
        let text = "（Belph からの依頼です）\n\n# 内容\n長い指示の本文";
        send_text(home.path(), &sock, "sid-1", text).await.unwrap();
        assert_eq!(receiver.await.unwrap(), text, "全文がそのまま届く");
    }

    /// 受け口に全文を1行の JSON で書き、受け手の記録に現れたら届いたとする（送り手の成功を信じない）
    #[cfg(unix)]
    #[tokio::test]
    async fn the_whole_brief_reaches_the_conversation_through_its_inbox() {
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join(".claude/projects/-work");
        std::fs::create_dir_all(&projects).unwrap();
        let transcript = projects.join("sid-1.jsonl");
        std::fs::write(&transcript, "{\"type\":\"user\",\"message\":{\"content\":\"前の発言\"}}\n").unwrap();
        let sock = home.path().join("1.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        // 受け手の代わり: 受け取った行の本文を、Claude と同じく JSON の文字列で記録に足す
        let t = transcript.clone();
        let receiver = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut buf = String::new();
            tokio::io::AsyncReadExt::read_to_string(&mut conn, &mut buf).await.unwrap();
            let msg: Value = serde_json::from_str(buf.trim_end()).unwrap();
            let content = msg["message"]["content"].as_str().unwrap().to_string();
            let entry = serde_json::json!({"type": "user", "message": {"content": format!("Another Claude session sent a message:\n{content}")}});
            let mut f = std::fs::OpenOptions::new().append(true).open(&t).unwrap();
            std::io::Write::write_all(&mut f, format!("{entry}\n").as_bytes()).unwrap();
            (msg, content)
        });
        let text = "（Belph からの依頼です。\"引用\"あり）\n\n# 内容\n長い指示の本文";
        send_text(home.path(), &sock, "sid-1", text).await.unwrap();
        let (msg, content) = receiver.await.unwrap();
        assert_eq!(content, text, "全文がそのまま届く");
        assert_eq!((msg["msgV"].as_i64(), msg["type"].as_str(), msg["priority"].as_str()), (Some(1), Some("user"), Some("next")));
    }

    #[test]
    fn ultracode_is_passed_only_when_asked() {
        assert!(!Brief::Start(None).wants_ultracode());
        assert!(!Brief::Start(Some("調べて".into())).wants_ultracode());
        assert!(Brief::Start(Some("大規模なので UltraCode で".into())).wants_ultracode());
        assert!(Brief::Reply("ultracode で進めて".into()).wants_ultracode());
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn the_desktop_endpoint_is_registered_in_user_settings_once_per_url() {
        let dir = std::env::temp_dir().join(format!("belph-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // 偽の claude: 呼ばれた引数を calls に残し、mcp add の登録を registered に書いて mcp get で返す
        let core = crate::state::testing::core_with_fake_claude(
            &dir,
            r#"d=$(dirname "$0"); echo "$*" >> "$d/calls"
case "$1 $2" in
  "mcp get") case "$3" in belph-desktop) [ -f "$d/registered" ] && cat "$d/registered" || exit 1 ;; esac ;;
  "mcp remove") case "$5" in belph-desktop) rm -f "$d/registered" ;; esac ;;
  "mcp add") eval "url=\${$#}"; printf 'belph-desktop:\n  Scope: User config\n  URL: %s\n' "$url" > "$d/registered" ;;
esac"#,
        );
        crate::mcp::serve(core.clone()).await.unwrap();
        let url = format!("http://127.0.0.1:{}/mcp/desktop", core.mcp.get().unwrap().port);
        let calls = || std::fs::read_to_string(dir.join("calls")).unwrap_or_default();

        register_mcp_server(&core).await.unwrap();
        assert!(calls().contains(&format!("mcp add --scope user --transport http belph-desktop {url}")), "{}", calls());

        let before = calls();
        register_mcp_server(&core).await.unwrap();
        assert_eq!(calls().lines().count(), before.lines().count() + 1, "同じ URL なら確かめるだけで書き換えない: {}", calls());

        // 前のポートの登録が残っていたら、消して登録し直す
        std::fs::write(dir.join("registered"), "belph-desktop:\n  Scope: User config\n  URL: http://127.0.0.1:1/mcp/desktop\n").unwrap();
        register_mcp_server(&core).await.unwrap();
        assert!(calls().contains("mcp remove --scope user belph-desktop"));
        assert!(std::fs::read_to_string(dir.join("registered")).unwrap().contains(&url));
    }

    /// home=dir に Desktop の会話（sid-1、記録あり）と、それを持つセッションを用意する
    fn desktop_task(core: &SharedCore, dir: &Path, session_status: &str) -> Task {
        let proj = dir.join(".claude/projects/-repo");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sid-1.jsonl"), TRANSCRIPT).unwrap();
        let t = core.store.create_task(NewTask { title: "API 改修".into(), ..Default::default() }).unwrap();
        let patch = TaskPatch {
            status: Some(TaskStatus::Running),
            executor: Some(Executor::Desktop),
            session_id: Some("sid-1".into()),
            ..Default::default()
        };
        core.store.update_task(t.id, patch).unwrap();
        *core.sessions.lock().unwrap() = vec![crate::models::ClaudeSession {
            session_id: "sid-1".into(),
            pid: 1,
            cwd: "/repo".into(),
            kind: "interactive".into(),
            name: None,
            status: session_status.into(),
            started_at: 0,
            task_id: Some(t.id),
        }];
        core.store.get_task(t.id).unwrap().unwrap()
    }

    async fn wait_status(core: &Core, id: i64, want: TaskStatus) -> Task {
        for _ in 0..100 {
            let t = core.store.get_task(id).unwrap().unwrap();
            if t.status == want {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("#{id} が {want:?} になりませんでした");
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn track_shows_the_latest_operation_while_desktop_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "echo 呼ばれてはいけない >&2; exit 1");
        let t = desktop_task(&core, dir.path(), "busy");
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some("確認".into()), ..Default::default() }).unwrap();
        track_tick(&core).await.unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((u.status, u.activity.as_str(), u.needs), (TaskStatus::Running, "gh pr view 12", None));
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn track_judges_an_idle_desktop_session_once_and_applies_the_verdict() {
        let dir = tempfile::tempdir().unwrap();
        // 判定役の実際の出力の形。呼ばれた回数を数える
        let body = format!(
            "echo x >> '{}'\necho '{}'",
            dir.path().join("calls").display(),
            r#"{"is_error":false,"total_cost_usd":0.001,"structured_output":{"state":"done","status_line":"PR を出した","result":"https://github.com/o/r/pull/1"}}"#
        );
        let core = crate::state::testing::core_with_fake_claude(dir.path(), &body);
        let t = desktop_task(&core, dir.path(), "idle");
        track_tick(&core).await.unwrap();
        let u = wait_status(&core, t.id, TaskStatus::Done).await;
        assert_eq!(u.result.as_deref(), Some("https://github.com/o/r/pull/1"));
        assert!(u.cost_usd > 0.0);
        // 記録が変わらない限り、もう一度は判定しない（done は追わないので running に戻して確かめる）
        for _ in 0..50 {
            if !core.desktop.inner.lock().unwrap().judging.contains(&t.id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        track_tick(&core).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(std::fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 1);
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn track_ignores_sessions_closed_in_desktop_and_other_executors() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "exit 1");
        let t = desktop_task(&core, dir.path(), "busy");
        core.sessions.lock().unwrap().clear();
        track_tick(&core).await.unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().activity, "");
        let t = desktop_task(&core, dir.path(), "busy");
        core.store.update_task(t.id, TaskPatch { executor: Some(Executor::Background), ..Default::default() }).unwrap();
        track_tick(&core).await.unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().activity, "", "background のチケットは追わない");
    }

    #[tokio::test]
    async fn stalled_sessions_are_nudged_instead_of_asking_the_human_until_the_limit() {
        // CI 待ちや「push してよいか」で止まった会話を、判定役が人に回して1時間半止まった
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "修正".into(), executor: Some(Executor::Desktop), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let stalled = || Judgement::Stalled { status_line: "CI 待ち".into(), nudge: "CI の終わりを待って確かめる".into() };
        for n in 1..=MAX_NUDGES {
            let cur = core.store.get_task(t.id).unwrap().unwrap();
            apply_judgement(&core, &cur, stalled()).unwrap();
            let events = core.store.list_events(t.id, 50).unwrap();
            assert!(events.iter().any(|e| e.text == format!("止まっていたので自動で促した（{n}/{MAX_NUDGES}）: CI の終わりを待って確かめる")));
            for _ in 0..100 {
                if !core.desktop.is_sending(t.id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let cur = core.store.get_task(t.id).unwrap().unwrap();
        apply_judgement(&core, &cur, stalled()).unwrap();
        let u = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(u.status, TaskStatus::NeedsYou);
        assert!(u.needs.unwrap().starts_with(&format!("{MAX_NUDGES}回促しても進みません")));
    }

    #[tokio::test]
    async fn a_phased_dev_task_is_not_closed_by_the_judge_but_asked_to_report_acceptance() {
        let (core, _) = core_with_sink();
        let t = core
            .store
            .create_task(NewTask { title: "通知".into(), executor: Some(Executor::Desktop), phase: Some(crate::models::DevPhase::Qa), ..Default::default() })
            .unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let done = || {
            Judgement::Report(WorkerReport {
                state: TaskStatus::Done,
                status_line: "完了".into(),
                needs: None,
                blocker: None,
                result: Some("PR を出した".into()),
                phase: None,
                brief: None,
                phase_note: None,
            })
        };
        let cur = core.store.get_task(t.id).unwrap().unwrap();
        apply_judgement(&core, &cur, done()).unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Running, "受け入れ要件なしでは完了にしない");
        let events = core.store.list_events(t.id, 50).unwrap();
        assert!(events.iter().any(|e| e.text.contains("止まっていたので自動で促した（1/") && e.text.contains("acceptance")), "{events:?}");

        // 工程の無いタスク・検品のタスクは今まで通り判定で完了になる
        for (phase, source) in [(None, "chat"), (Some(crate::models::DevPhase::Qa), crate::gate::SOURCE_FIX)] {
            let o = core
                .store
                .create_task(NewTask { title: "x".into(), executor: Some(Executor::Desktop), phase, source: Some(source.into()), ..Default::default() })
                .unwrap();
            core.store.update_task(o.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
            let cur = core.store.get_task(o.id).unwrap().unwrap();
            apply_judgement(&core, &cur, done()).unwrap();
            assert_eq!(core.store.get_task(o.id).unwrap().unwrap().status, TaskStatus::Done);
        }
    }

    #[test]
    fn a_real_verdict_resets_the_nudge_count() {
        let (core, _) = core_with_sink();
        assert_eq!(core.desktop.count_nudge(1), 1);
        assert_eq!(core.desktop.count_nudge(1), 2);
        core.desktop.reset_nudges(1);
        assert_eq!(core.desktop.count_nudge(1), 1);
    }

    #[tokio::test]
    async fn delegate_refuses_closed_tasks_and_surfaces_failures_as_needs_you() {
        let (core, _) = core_with_sink();
        let done = core.store.create_task(NewTask { title: "x".into(), ..Default::default() }).unwrap();
        core.store.update_task(done.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        assert!(delegate_in_background(&core, done.id, Brief::Start(None)).unwrap_err().to_string().contains("終わっています"));

        // claude が無い環境: すぐ返り、裏で失敗して needs_you になる。送信中の印は外れる
        let t = core.store.create_task(NewTask { title: "y".into(), ..Default::default() }).unwrap();
        let started = delegate_in_background(&core, t.id, Brief::Start(None)).unwrap();
        assert_eq!((started.executor, started.status_line.as_str()), (Executor::Desktop, "Claude Desktop に依頼を準備中"));
        let mut u = core.store.get_task(t.id).unwrap().unwrap();
        for _ in 0..50 {
            if u.status == TaskStatus::NeedsYou {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            u = core.store.get_task(t.id).unwrap().unwrap();
        }
        assert_eq!(u.status, TaskStatus::NeedsYou);
        assert!(u.needs.unwrap().starts_with("Claude Desktop に依頼できませんでした: "));
        assert!(core.desktop.try_begin_send(t.id), "失敗した後も送信中のままにしない");
    }
}

//! アシスタント（画面上の名前。コード上は秘書 = Secretary。常駐の claude -p --input-format stream-json）。担当: Agent B（claude engine）
//! ユーザーの全ての操作は秘書への依頼として行う。秘書は MCP の secretary スコープのツールでチケットを操作する。

use crate::events;
use crate::mcp::McpScope;
use crate::models::{ChatRole, SettingsPatch};
use crate::orchestrator::clip;
use crate::prompts;
use crate::runner::{self, RunControl, RunKind, RunMsg, RunSpec, SessionMode};
use crate::state::{Core, SharedCore};
use crate::stream::{self, StreamEvent};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

const SECRETARY_NAME: &str = "Belph アシスタント";
/// 起動失敗を last_error に書く時の文言。この由来の last_error は「アシスタント」で始め、次に応答できたら消す
const START_ERROR_PREFIX: &str = "アシスタントの起動に失敗しました";

pub struct Secretary {
    state: Mutex<SecState>,
}

#[derive(Default)]
struct SecState {
    proc: Option<SecProc>,
    /// 応答待ちのメッセージがある
    busy: bool,
    /// 応答待ちのメッセージ本文（resume 失敗時に送り直す）
    in_flight: Option<String>,
    /// busy 中に来たメッセージ
    queue: VecDeque<String>,
    next_generation: u64,
    /// 秘書が着手・返信して、結果をチャットで待たせているチケット
    awaiting: HashSet<i64>,
}

/// 常駐中の秘書プロセス
struct SecProc {
    /// 何番目に起動したプロセスか（古いプロセスの終了通知を無視するため）
    generation: u64,
    /// stdin への書き込み（1要素 = 1行）
    tx: mpsc::UnboundedSender<String>,
    /// --resume で起動したか
    resumed: bool,
}

impl Secretary {
    pub fn new() -> Self {
        Secretary { state: Mutex::new(SecState::default()) }
    }

    pub fn is_busy(&self) -> bool {
        self.state.lock().unwrap().busy
    }

    /// チケットの結果が出たら秘書に知らせて回答させる（秘書が start_task / reply_to_task した時）
    pub(crate) fn await_result(&self, task_id: i64) {
        self.state.lock().unwrap().awaiting.insert(task_id);
    }

    /// 秘書がこのチケットの結果を待っているか（待っている間は秘書が受け答えするので、推進役は手を出さない）
    pub(crate) fn is_awaiting(&self, task_id: i64) -> bool {
        self.state.lock().unwrap().awaiting.contains(&task_id)
    }

    /// 着手に失敗した等で、結果を待たなくなった
    pub(crate) fn forget_result(&self, task_id: i64) {
        self.state.lock().unwrap().awaiting.remove(&task_id);
    }
}

/// チケットが区切りを迎えた（Core::toast から）。秘書が結果を待たせているチケットなら、秘書に回答のターンを起こす。
/// これが無いと、秘書は「調べて回答します」でターンを終えたまま、利用者が「結果は？」と聞くまで答えない
pub(crate) fn on_task_settled(core: &SharedCore, task_id: i64, kind: &str) {
    let state = match kind {
        "done" => "完了",
        "needs_you" => "要対応",
        "blocked" => "ブロック",
        "error" => "エラーで停止",
        _ => return,
    };
    if !core.secretary.state.lock().unwrap().awaiting.remove(&task_id) {
        return;
    }
    if let Err(e) = send_internal(core, prompts::task_settled_notice(task_id, state)) {
        log::error!("#{task_id} の結果を秘書に知らせられません: {e:#}");
    }
}

impl Default for Secretary {
    fn default() -> Self {
        Self::new()
    }
}

/// チャットからの発言を送る。ChatRole::User で保存・通知してから秘書に渡す。
/// 秘書が応答中なら順番待ちにする。プロセスが無ければ起動する（2回目以降は --resume）。
pub async fn send(core: &SharedCore, text: String) -> anyhow::Result<()> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(anyhow!("空のメッセージは送れません"));
    }
    add_chat(core, ChatRole::User, &text)?;
    send_internal(core, text)
}

/// チャットに出さずに秘書へ送る（kickoff など）
pub(crate) fn send_internal(core: &SharedCore, text: String) -> Result<()> {
    core.secretary.state.lock().unwrap().queue.push_back(text);
    pump(core)
}

/// アプリ起動時。初回インタビュー未完了なら、秘書から話しかけるきっかけ（チャットに出さない）を送る。
pub async fn kickoff(core: &SharedCore) -> anyhow::Result<()> {
    if core.store.get_settings()?.onboarding_done {
        return Ok(());
    }
    send_internal(core, prompts::interview_kickoff())
}

/// 秘書のツール呼び出しをチャットの Activity 行にする。出さないものは None
pub fn describe_tool_use(name: &str, input: &Value) -> Option<String> {
    let id = || match input.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => "?".into(),
    };
    if let Some(tool) = name.strip_prefix("mcp__belph__") {
        return match tool {
            "create_task" => Some(format!("タスクを追加: {}", input.get("title").and_then(Value::as_str).unwrap_or(""))),
            "update_task" => Some(format!("#{} を更新", id())),
            "start_task" => Some(format!("#{} に着手", id())),
            "reply_to_task" => Some(format!("#{} に返信", id())),
            "stop_task" => Some(format!("#{} を停止", id())),
            "open_in_desktop" => Some(format!("#{} を Claude Desktop で開く", id())),
            "collect_tasks_now" => Some("タスクを収集".into()),
            "save_profile" => Some("プロフィールを保存".into()),
            "analyze_claude_history" => Some("Claude の利用履歴を分析".into()),
            "list_tasks" | "get_task" | "get_profile" | "list_claude_sessions" => None,
            _ => Some(name.to_string()),
        };
    }
    match name {
        "ToolSearch" => None,
        "Bash" => {
            let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
            Some(clip(cmd.lines().next().unwrap_or(""), 60))
        }
        _ => Some(name.to_string()),
    }
}

fn add_chat(core: &Core, role: ChatRole, text: &str) -> Result<()> {
    let msg = core.store.add_chat(role, text)?;
    core.sink.emit(events::CHAT_MESSAGE, json!(msg));
    Ok(())
}

fn add_activity(core: &Core, text: &str) {
    if let Err(e) = add_chat(core, ChatRole::Activity, text) {
        log::error!("チャットに保存できません: {e:#}");
    }
}

fn emit_stream(core: &Core, text: &str) {
    core.sink.emit(events::CHAT_STREAM, json!({ "text": text }));
}

/// 待ち行列の先頭を秘書に渡す（応答中なら何もしない）。プロセスが無ければ起動する
fn pump(core: &SharedCore) -> Result<()> {
    let mut st = core.secretary.state.lock().unwrap();
    if st.busy {
        return Ok(());
    }
    let Some(text) = st.queue.pop_front() else {
        return Ok(());
    };
    if st.proc.is_none() {
        match start_process(core, &mut st) {
            Ok(p) => st.proc = Some(p),
            Err(e) => {
                // 起動できない間に溜まった分も届けられないので捨てる（チャットには残っている）
                st.queue.clear();
                drop(st);
                let msg = format!("{START_ERROR_PREFIX}: {e:#}");
                core.update_engine(|s| s.last_error = Some(msg.clone()));
                add_activity(core, &msg);
                return Err(e);
            }
        }
    }
    let sent = st.proc.as_ref().is_some_and(|p| p.tx.send(runner::user_message_line(&text)).is_ok());
    if !sent {
        // 書き込み役が終わっている = プロセスが終わりかけ。終了通知で片付くので、次の送信で起動し直す
        st.proc = None;
        return Err(anyhow!("アシスタントへの送信に失敗しました"));
    }
    st.busy = true;
    st.in_flight = Some(text);
    drop(st);
    core.update_engine(|s| s.secretary_busy = true);
    Ok(())
}

/// 秘書の会話を新しく始めるか、続きから再開するか
fn session_mode(saved: Option<&str>) -> (SessionMode, bool) {
    match saved {
        Some(id) if !id.is_empty() => (SessionMode::Resume(id.to_string()), true),
        _ => (SessionMode::New(uuid::Uuid::new_v4().to_string()), false),
    }
}

fn start_process(core: &SharedCore, st: &mut SecState) -> Result<SecProc> {
    runner::ensure_ready(core)?;
    let settings = core.store.get_settings()?;
    let (session, resumed) = session_mode(settings.secretary_session_id.as_deref());
    let cwd = core.workspace_dir();
    std::fs::create_dir_all(&cwd)?;
    let spec = RunSpec {
        kind: RunKind::Secretary,
        cwd,
        prompt: None,
        session: session.clone(),
        name: Some(SECRETARY_NAME.into()),
        append_system_prompt: Some(prompts::secretary_system_prompt()),
        scope: McpScope::Secretary,
        model: settings.secretary_model.clone(),
        stream_input: true,
        include_partial: true,
        can_ask: true,
    };
    let running = runner::spawn_with_core(core, &spec, RunControl::new())?;
    if let SessionMode::New(id) = &session {
        core.store.update_settings(SettingsPatch { secretary_session_id: Some(id.clone()), ..Default::default() })?;
        core.emit_settings();
    }

    let generation = st.next_generation;
    st.next_generation += 1;
    let (tx, mut lines) = mpsc::unbounded_channel::<String>();
    let mut stdin = running.stdin.ok_or_else(|| anyhow!("秘書の stdin を取得できません"))?;
    tokio::spawn(async move {
        while let Some(line) = lines.recv().await {
            if let Err(e) = async {
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await
            }
            .await
            {
                log::warn!("秘書への書き込みに失敗: {e}");
                break;
            }
        }
    });
    let core2 = core.clone();
    let rx = running.rx;
    tokio::spawn(async move { monitor(core2, generation, rx).await });
    Ok(SecProc { generation, tx, resumed })
}

async fn monitor(core: SharedCore, generation: u64, mut rx: mpsc::UnboundedReceiver<RunMsg>) {
    let mut partial = String::new();
    let mut missing_conversation = false;
    while let Some(msg) = rx.recv().await {
        match msg {
            RunMsg::Event(ev) => match ev {
                StreamEvent::MessageStart => partial.clear(),
                StreamEvent::TextDelta { text } => {
                    partial.push_str(&text);
                    emit_stream(&core, &partial);
                }
                StreamEvent::AssistantText { text } => {
                    partial.clear();
                    if let Err(e) = add_chat(&core, ChatRole::Assistant, text.trim()) {
                        log::error!("チャットに保存できません: {e:#}");
                    }
                    emit_stream(&core, "");
                }
                StreamEvent::ToolUse { name, input, .. } => {
                    if let Some(line) = describe_tool_use(&name, &input) {
                        add_activity(&core, &line);
                    }
                }
                StreamEvent::RateLimit { utilization: Some(u) } => core.update_engine(|s| s.rate_limit_utilization = Some(u)),
                StreamEvent::Result { ok, text, .. } => {
                    if !partial.is_empty() {
                        partial.clear();
                        emit_stream(&core, "");
                    }
                    if !ok && stream::is_missing_conversation(&text) {
                        // 終了通知で新しい会話として送り直す
                        missing_conversation = true;
                        continue;
                    }
                    on_turn_end(&core, ok, &text);
                }
                _ => {}
            },
            RunMsg::Exited { code, stderr_tail, killed } => {
                if !partial.is_empty() {
                    emit_stream(&core, "");
                }
                let missing = missing_conversation || stream::is_missing_conversation(&stderr_tail);
                on_exit(&core, generation, code, &stderr_tail, killed, missing);
                break;
            }
        }
    }
}

/// 1ターン終わった: 次の順番待ちを送る
fn on_turn_end(core: &SharedCore, ok: bool, text: &str) {
    if ok {
        let clear = core.engine.lock().unwrap().last_error.as_deref().is_some_and(|e| e.starts_with("アシスタント"));
        if clear {
            core.update_engine(|s| s.last_error = None);
        }
    } else {
        add_activity(core, &format!("アシスタントがエラーで停止しました: {}", clip(text.trim(), 200)));
    }
    {
        let mut st = core.secretary.state.lock().unwrap();
        st.busy = false;
        st.in_flight = None;
    }
    core.update_engine(|s| s.secretary_busy = false);
    if let Err(e) = pump(core) {
        log::error!("secretary pump: {e:#}");
    }
}

fn on_exit(core: &SharedCore, generation: u64, code: Option<i32>, stderr_tail: &str, killed: bool, missing: bool) {
    let (resumed, lost) = {
        let mut st = core.secretary.state.lock().unwrap();
        if st.proc.as_ref().is_some_and(|p| p.generation != generation) {
            return; // すでに次のプロセスが動いている
        }
        let resumed = st.proc.take().is_some_and(|p| p.resumed);
        st.busy = false;
        let lost = st.in_flight.take();
        if resumed && missing {
            // 保存していた会話が無い → 新しい会話で同じメッセージを送り直す
            if let Some(t) = &lost {
                st.queue.push_front(t.clone());
            }
        }
        (resumed, lost)
    };
    core.update_engine(|s| s.secretary_busy = false);
    log::info!("secretary exited code={code:?} killed={killed} missing={missing}");

    if resumed && missing {
        log::warn!("秘書の会話が見つからないため新しく始めます");
        if let Err(e) = core.store.update_settings(SettingsPatch { secretary_session_id: Some(String::new()), ..Default::default() }) {
            log::error!("update_settings: {e:#}");
        }
        core.emit_settings();
    } else if lost.is_some() && !killed {
        let why = last_line(stderr_tail).map(String::from).unwrap_or_else(|| format!("終了コード {code:?}"));
        let msg = format!("アシスタントが停止しました: {}", clip(&why, 200));
        core.update_engine(|s| s.last_error = Some(msg.clone()));
        add_activity(core, &msg);
    }
    // 順番待ちが残っていれば起動し直して続ける（失敗は pump がチャットに出す）
    if let Err(e) = pump(core) {
        log::error!("secretary restart: {e:#}");
    }
}

fn last_line(s: &str) -> Option<&str> {
    s.lines().rev().map(str::trim).find(|l| !l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_belph_tools() {
        let id = json!({"id": 12});
        assert_eq!(describe_tool_use("mcp__belph__create_task", &json!({"title":"請求書"})).unwrap(), "タスクを追加: 請求書");
        assert_eq!(describe_tool_use("mcp__belph__update_task", &id).unwrap(), "#12 を更新");
        assert_eq!(describe_tool_use("mcp__belph__start_task", &id).unwrap(), "#12 に着手");
        assert_eq!(describe_tool_use("mcp__belph__reply_to_task", &id).unwrap(), "#12 に返信");
        assert_eq!(describe_tool_use("mcp__belph__stop_task", &json!({"id":"7"})).unwrap(), "#7 を停止");
        assert_eq!(describe_tool_use("mcp__belph__open_in_desktop", &id).unwrap(), "#12 を Claude Desktop で開く");
        assert_eq!(describe_tool_use("mcp__belph__collect_tasks_now", &json!({})).unwrap(), "タスクを収集");
        assert_eq!(describe_tool_use("mcp__belph__save_profile", &json!({})).unwrap(), "プロフィールを保存");
        assert_eq!(describe_tool_use("mcp__belph__analyze_claude_history", &json!({})).unwrap(), "Claude の利用履歴を分析");
    }

    #[test]
    fn read_only_tools_are_hidden() {
        for name in ["list_tasks", "get_task", "get_profile", "list_claude_sessions"] {
            assert_eq!(describe_tool_use(&format!("mcp__belph__{name}"), &json!({})), None, "{name}");
        }
        assert_eq!(describe_tool_use("ToolSearch", &json!({"query":"x"})), None);
    }

    #[test]
    fn bash_shows_first_line_clipped_and_others_show_name() {
        let long = format!("gh pr list --repo {}\necho second", "x".repeat(80));
        let line = describe_tool_use("Bash", &json!({ "command": long })).unwrap();
        assert!(line.starts_with("gh pr list --repo "));
        assert!(!line.contains("second"));
        assert_eq!(line.chars().count(), 61); // 60字 + "…"
        assert_eq!(describe_tool_use("WebFetch", &json!({})).unwrap(), "WebFetch");
    }

    #[test]
    fn session_mode_resumes_saved_id_or_starts_new() {
        assert_eq!(session_mode(Some("abc")), (SessionMode::Resume("abc".into()), true));
        let (mode, resumed) = session_mode(None);
        assert!(matches!(mode, SessionMode::New(_)) && !resumed);
        assert!(matches!(session_mode(Some("")).0, SessionMode::New(_)));
    }

    #[tokio::test]
    async fn send_rejects_empty_text() {
        let (core, sink) = crate::state::testing::core_with_sink();
        assert!(send(&core, "  ".into()).await.is_err());
        assert!(sink.names().is_empty());
    }

    #[tokio::test]
    async fn start_failure_is_visible_in_chat_and_engine_and_not_left_busy() {
        // テスト環境は claude なし → 起動できない
        let (core, sink) = crate::state::testing::core_with_sink();
        let err = send(&core, "今日もよろしく".into()).await.unwrap_err();
        assert!(err.to_string().contains("claude コマンドが見つかりません"));

        let chat = core.store.list_chat(10).unwrap();
        assert_eq!(chat[0].role, ChatRole::User);
        assert_eq!(chat[0].text, "今日もよろしく");
        assert_eq!(chat[1].role, ChatRole::Activity);
        assert!(chat[1].text.starts_with("アシスタントの起動に失敗しました"));
        assert!(core.engine.lock().unwrap().last_error.as_deref().unwrap().starts_with(START_ERROR_PREFIX));
        assert!(!core.secretary.is_busy());
        assert!(sink.names().contains(&events::CHAT_MESSAGE.to_string()));
    }

    #[test]
    fn last_line_skips_blank_tail() {
        assert_eq!(last_line("a\nError: boom\n\n"), Some("Error: boom"));
        assert_eq!(last_line(""), None);
    }
}

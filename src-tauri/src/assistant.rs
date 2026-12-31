//! アシスタント（画面上の名前。コード上は秘書 = Secretary。常駐の claude -p --input-format stream-json）。担当: Agent B（claude engine）
//! ユーザーの全ての操作は秘書への依頼として行う。秘書は MCP の secretary スコープのツールでチケットを操作する。

use crate::events;
use crate::mcp::McpScope;
use crate::models::{AgentProvider, ChatRole, OnboardingTurn, Settings, SettingsPatch};
use crate::orchestrator::clip;
use crate::prompts;
use crate::runner::{self, RunControl, RunKind, RunMsg, RunSpec, SessionMode};
use crate::state::{Core, SharedCore};
use crate::stream::{self, StreamEvent};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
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
    /// 応答待ちのメッセージ（resume 失敗時に送り直す）
    in_flight: Option<Outgoing>,
    /// busy 中に来たメッセージ
    queue: VecDeque<Outgoing>,
    next_generation: u64,
    /// 設定の対話の手に振った、最後の番号
    last_turn: i64,
    /// 秘書が着手・返信して、結果をチャットで待たせているチケット
    awaiting: HashSet<i64>,
}

/// 秘書へ送る1通
struct Outgoing {
    text: String,
    /// 設定の対話の手の番号。ほかのメッセージは None
    turn: Option<i64>,
}

/// 常駐中の秘書プロセス
struct SecProc {
    /// 何番目に起動したプロセスか（古いプロセスの終了通知を無視するため）
    generation: u64,
    provider: AgentProvider,
    model: Option<String>,
    /// エージェントへのチャット入力
    tx: mpsc::UnboundedSender<String>,
    /// --resume で起動したか
    resumed: bool,
}

impl SecProc {
    fn matches(&self, settings: &Settings) -> bool {
        self.provider == settings.agent_provider
            && self.model == settings.agent_model(self.provider, true)
    }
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

/// チャットに出さずに秘書へ送る（チケットの結果の知らせ、設定の対話の指示など）
pub(crate) fn send_internal(core: &SharedCore, text: String) -> Result<()> {
    core.secretary.state.lock().unwrap().queue.push_back(Outgoing { text, turn: None });
    pump(core)
}

/// 初期設定・パーソナライズ設定の対話の1手を送る。画面が聞いた文（asked）を Assistant、利用者の答え（text）を User として
/// チャットに残し、場面の指示（prompts::onboarding_step）を秘書に渡す。
/// 返すのは、この手の番号。秘書が応答中なら順番待ちになるので、どこからがこの手への応答で、いつ終わったかは、
/// EngineState.onboarding_turn で知らせる
pub fn onboarding_say(core: &SharedCore, step: &str, asked: Option<String>, text: Option<String>) -> Result<i64> {
    // 指示を作れない手（知らない step、答えの無い答え）は、チャットに残す前に断る
    let prompt = prompts::onboarding_step(step, asked.as_deref(), text.as_deref())?;
    // 秘書に渡せない時も、チャットに残す前に断る。画面は送り直させるので、残すと同じ行が送り直すたびに重なる
    ensure_reachable(core)?;
    for (role, said) in [(ChatRole::Assistant, &asked), (ChatRole::User, &text)] {
        if let Some(said) = said.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            add_chat(core, role, said)?;
        }
    }
    let turn = {
        let mut st = core.secretary.state.lock().unwrap();
        st.last_turn += 1;
        let turn = st.last_turn;
        st.queue.push_back(Outgoing { text: prompt, turn: Some(turn) });
        turn
    };
    pump(core)?;
    Ok(turn)
}

/// 初期設定を終えた時にチャットへ残す一言。collects は、続けて仕事を集めるか
fn onboarding_finished_message(collects: bool) -> String {
    let collecting = if collects { "今ある仕事を集めています。集まった仕事はボードに出ます。" } else { "" };
    format!("初期設定が終わりました。{collecting}決めた内容は、右下の設定の「設定する」から、いつでも変えられます。")
}

/// 初期設定を終える。先に onboarding_done を保存する（AI エージェントは、これが true になるまで起きない）。
/// 業務の説明があれば、続けて今ある仕事を集める。空のままだと収集役は何も拾えないので、集めない。
/// 収集を始められなくても初期設定は終わっているので、失敗にはせず、理由をチャットに出す
pub async fn finish_onboarding(core: &SharedCore) -> Result<Settings> {
    let settings = core.store.update_settings(SettingsPatch { onboarding_done: Some(true), ..Default::default() })?;
    core.emit_settings();
    let collects = !settings.work_profile.trim().is_empty();
    add_chat(core, ChatRole::Assistant, &onboarding_finished_message(collects))?;
    if collects {
        match crate::automaton::request_collect(core).await {
            Ok(_) => add_activity(core, "タスクを収集"),
            Err(e) => add_activity(core, &format!("仕事の収集を始められませんでした: {e:#}")),
        }
    }
    Ok(settings)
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
            "update_stage_type" => Some("段階の型を変更".into()),
            "update_node" | "edit_automation" => Some("オートメーションを変更".into()),
            "analyze_claude_history" => Some("Claude の利用履歴を分析".into()),
            "list_tasks" | "get_task" | "get_profile" | "get_personalization" | "show_settings" | "list_claude_sessions" => None,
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

fn last_chat_id(core: &Core) -> Result<i64> {
    Ok(core.store.list_chat(1)?.last().map_or(0, |m| m.id))
}

/// 起動の失敗を、エンジンの状態とチャットに出す
fn report_start_failure(core: &Core, e: &anyhow::Error) {
    let msg = format!("{START_ERROR_PREFIX}: {e:#}");
    core.update_engine(|s| s.last_error = Some(msg.clone()));
    add_activity(core, &msg);
}

/// 秘書に渡せずに捨てた設定の対話の手を、終わったことにする（画面は、この手の応答を待ち続けない）。
/// since より後にチャットへ出した理由の行が、この手への応答として画面に出る
fn drop_turn(core: &Core, turn: Option<i64>, since: i64) {
    if let Some(id) = turn {
        core.update_engine(|s| s.onboarding_turn = Some(OnboardingTurn { id, since, done: true }));
    }
}

/// 秘書が応答中でなければ、今すぐ渡せる状態にする（プロセスが無ければ起動する）。応答中なら、順番待ちにできるので何もしない
fn ensure_reachable(core: &SharedCore) -> Result<()> {
    let mut st = core.secretary.state.lock().unwrap();
    if st.busy {
        return Ok(());
    }
    let settings = core.store.get_settings()?;
    if st.proc.as_ref().is_some_and(|p| !p.matches(&settings)) {
        st.proc = None;
    }
    if st.proc.as_ref().is_some_and(|p| p.tx.is_closed()) {
        // 書き込み役が終わっている = プロセスが終わりかけ。終了通知で片付くので、次の送信で起動し直す
        st.proc = None;
        return Err(anyhow!("アシスタントへの送信に失敗しました"));
    }
    if st.proc.is_none() {
        match start_process(core, &mut st, &settings) {
            Ok(p) => st.proc = Some(p),
            Err(e) => {
                drop(st);
                report_start_failure(core, &e);
                return Err(e);
            }
        }
    }
    Ok(())
}

/// 待ち行列の先頭を秘書に渡す（応答中なら何もしない）。プロセスが無ければ起動する
fn pump(core: &SharedCore) -> Result<()> {
    let mut st = core.secretary.state.lock().unwrap();
    if st.busy || st.queue.is_empty() {
        return Ok(());
    }
    let since = last_chat_id(core)?;
    let settings = core.store.get_settings()?;
    let Some(out) = st.queue.pop_front() else {
        return Ok(());
    };
    if st.proc.as_ref().is_some_and(|p| !p.matches(&settings)) {
        st.proc = None;
    }
    if st.proc.is_none() {
        match start_process(core, &mut st, &settings) {
            Ok(p) => st.proc = Some(p),
            Err(e) => {
                // 起動できない間に溜まった分も届けられないので捨てる（チャットには残っている）
                let dropped = st.queue.drain(..).filter_map(|o| o.turn).max().or(out.turn);
                drop(st);
                report_start_failure(core, &e);
                drop_turn(core, dropped, since);
                return Err(e);
            }
        }
    }
    let sent = st.proc.as_ref().is_some_and(|p| p.tx.send(out.text.clone()).is_ok());
    if !sent {
        // 書き込み役が終わっている = プロセスが終わりかけ。終了通知で片付くので、次の送信で起動し直す
        st.proc = None;
        drop(st);
        drop_turn(core, out.turn, since);
        return Err(anyhow!("アシスタントへの送信に失敗しました"));
    }
    let turn = out.turn;
    st.busy = true;
    st.in_flight = Some(out);
    drop(st);
    core.update_engine(|s| {
        s.secretary_busy = true;
        if let Some(id) = turn {
            s.onboarding_turn = Some(OnboardingTurn { id, since, done: false });
        }
    });
    Ok(())
}

/// 応答が終わった手が設定の対話の手なら、終わったと知らせる
fn finish_turn(s: &mut crate::models::EngineState, turn: Option<i64>) {
    if let Some(t) = s.onboarding_turn.as_mut().filter(|t| Some(t.id) == turn) {
        t.done = true;
    }
}

/// 秘書の会話を新しく始めるか、続きから再開するか
fn session_mode(saved: Option<&str>) -> (SessionMode, bool) {
    match saved {
        Some(id) if !id.is_empty() => (SessionMode::Resume(id.to_string()), true),
        _ => (SessionMode::New(uuid::Uuid::new_v4().to_string()), false),
    }
}

fn start_process(core: &SharedCore, st: &mut SecState, settings: &Settings) -> Result<SecProc> {
    let provider = settings.agent_provider;
    let (session, resumed) = session_mode(settings.secretary_session_id.as_deref().and_then(|id| provider.native_session_id(id)));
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
        model: settings.agent_model(provider, true),
        stream_input: true,
        include_partial: true,
        can_ask: true,
    };
    let running = runner::spawn_with_core(core, provider, &spec, RunControl::new())?;
    if provider == AgentProvider::ClaudeCode && let SessionMode::New(id) = &session {
        core.store.update_settings(SettingsPatch { secretary_session_id: Some(id.clone()), ..Default::default() })?;
        core.emit_settings();
    }

    let generation = st.next_generation;
    st.next_generation += 1;
    let tx = running.input.context("秘書の入力を取得できません")?;
    let core2 = core.clone();
    let rx = running.rx;
    tokio::spawn(async move { monitor(core2, generation, provider, rx).await });
    Ok(SecProc { generation, provider, model: spec.model, tx, resumed })
}

async fn monitor(core: SharedCore, generation: u64, provider: AgentProvider, mut rx: mpsc::UnboundedReceiver<RunMsg>) {
    let mut partial = String::new();
    let mut missing_conversation = false;
    while let Some(msg) = rx.recv().await {
        if !core.secretary.state.lock().unwrap().proc.as_ref().is_some_and(|p| p.generation == generation) {
            break;
        }
        match msg {
            RunMsg::Event(ev) => match ev {
                StreamEvent::Init { session_id, .. } if provider != AgentProvider::ClaudeCode => {
                    let patch = SettingsPatch { secretary_session_id: Some(provider.session_id(&session_id)), ..Default::default() };
                    match core.store.update_settings(patch) {
                        Ok(_) => core.emit_settings(),
                        Err(e) => log::error!("秘書の会話 ID を保存できません: {e:#}"),
                    }
                }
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
                StreamEvent::RateLimit { utilization: Some(u), resets_at } => runner::update_rate_limit(&core, provider, u, resets_at),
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
    } else if crate::orchestrator::provider_throttled(text) {
        add_activity(core, "アシスタントの利用制限で応答が止まりました。自動再送はしません。時間をおいて、作業状況を確認してから再度依頼してください。");
    } else {
        add_activity(core, &format!("アシスタントがエラーで停止しました: {}", clip(text.trim(), 200)));
    }
    let turn = {
        let mut st = core.secretary.state.lock().unwrap();
        st.busy = false;
        st.in_flight.take().and_then(|o| o.turn)
    };
    core.update_engine(|s| {
        s.secretary_busy = false;
        finish_turn(s, turn);
    });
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
        // 保存していた会話が無い → 新しい会話で同じメッセージを送り直す
        let resend = resumed && missing;
        let lost = match lost {
            Some(out) if resend => {
                st.queue.push_front(out);
                None
            }
            lost => lost,
        };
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
    // 応答の途中で止まった手は、送り直さない
    if let Some(turn) = lost.and_then(|o| o.turn) {
        core.update_engine(|s| finish_turn(s, Some(turn)));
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
    fn throttled_chat_explains_the_interruption_without_replaying_an_action() {
        let (core, _) = crate::state::testing::core_with_sink();
        add_chat(&core, ChatRole::User, "配送状況を調べて").unwrap();
        on_turn_end(&core, false, "HTTP 429 Too Many Requests");
        let chat = core.store.list_chat(10).unwrap();
        assert_eq!(chat.len(), 2);
        assert!(chat[1].text.contains("利用制限") && chat[1].text.contains("自動再送はしません"));
        assert!(!core.secretary.is_busy());
        assert!(!crate::orchestrator::provider_throttled("HTTP 429 insufficient_quota"));
    }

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
        assert_eq!(describe_tool_use("mcp__belph__update_stage_type", &json!({"phase": "implementation"})).unwrap(), "段階の型を変更");
        assert_eq!(describe_tool_use("mcp__belph__update_node", &json!({"id": "pr_loop", "enabled": false})).unwrap(), "オートメーションを変更");
        assert_eq!(describe_tool_use("mcp__belph__edit_automation", &json!({"remove_nodes": ["pr_loop"]})).unwrap(), "オートメーションを変更");
    }

    #[test]
    fn read_only_tools_are_hidden() {
        for name in ["list_tasks", "get_task", "get_profile", "get_personalization", "show_settings", "list_claude_sessions"] {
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

    /// 偽の claude: 受け取った入力を、自分と同じ場所の secretary_in に書く
    const RECORDS_STDIN: &str = r#"cat >> "$(dirname "$0")/secretary_in""#;

    async fn wait_file(path: &std::path::Path) -> String {
        for _ in 0..250 {
            if let Ok(s) = std::fs::read_to_string(path).map(|s| s.trim().to_string())
                && !s.is_empty()
            {
                return s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("{} に何も届かなかった", path.display());
    }

    fn chat(core: &Core) -> Vec<(ChatRole, String)> {
        core.store.list_chat(20).unwrap().into_iter().map(|m| (m.role, m.text)).collect()
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn an_onboarding_turn_is_kept_in_chat_and_reaches_the_secretary_with_its_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), RECORDS_STDIN);
        crate::mcp::serve(core.clone()).await.unwrap();
        core.store.add_chat(ChatRole::Assistant, "業務の説明を作ります").unwrap();

        let asked = "決まった曜日にやる作業はありますか？";
        let text = "毎週月曜の10時に、先週の注文エラーの集計を出してる";
        let turn = onboarding_say(&core, "profile_routine", Some(asked.into()), Some(format!("  {text}\n"))).unwrap();

        // 聞いた文 → 答えの順でチャットに残る。すぐ秘書に渡したので、この手への応答は、答えより後の発言
        let saved = core.store.list_chat(10).unwrap();
        let rows: Vec<(ChatRole, &str)> = saved.iter().map(|m| (m.role, m.text.as_str())).collect();
        assert_eq!(rows, [(ChatRole::Assistant, "業務の説明を作ります"), (ChatRole::Assistant, asked), (ChatRole::User, text)]);
        assert_eq!(turn_now(&core), Some(OnboardingTurn { id: turn, since: saved[2].id, done: false }));
        // 秘書には、場面の指示と、聞いた文と、利用者の答えが1つの内部メッセージで届く
        let line = wait_file(&dir.path().join("secretary_in")).await;
        let got: Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
        let content = got["message"]["content"].as_str().unwrap();
        assert_eq!(content, prompts::onboarding_step("profile_routine", Some(asked), Some(text)).unwrap());
        assert!(content.contains(asked) && content.contains(text) && content.contains("「## ルーチン」を書いて保存します"), "{content}");
        assert!(core.secretary.is_busy(), "応答を待っている間は busy");

        // 裏で先に送る手は、チャットに何も足さない。手ごとに別の番号が返る
        assert_eq!(onboarding_say(&core, "policy_carry", None, None).unwrap(), turn + 1);
        assert_eq!(core.store.list_chat(10).unwrap().len(), 3);
    }

    fn turn_now(core: &Core) -> Option<OnboardingTurn> {
        core.engine.lock().unwrap().onboarding_turn.clone()
    }

    fn last_id(core: &Core) -> i64 {
        last_chat_id(core).unwrap()
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn an_onboarding_turn_sent_while_the_secretary_answers_something_else_is_told_apart_from_that_answer() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), RECORDS_STDIN);
        crate::mcp::serve(core.clone()).await.unwrap();
        // 秘書は、チケットの結果の知らせに応答している最中
        send_internal(&core, prompts::task_settled_notice(12, "完了")).unwrap();
        assert!(core.secretary.is_busy());

        let turn = onboarding_say(&core, "edit", Some("何を変えたいですか？".into()), Some("検査のステップを足して".into())).unwrap();
        assert_eq!(turn_now(&core), None, "順番待ちの間は、まだ秘書に渡していない");

        // 先の応答が終わる。応答中の印は1度消えるが、この手はここで秘書に渡っただけで、終わっていない
        add_chat(&core, ChatRole::Assistant, "#12 が完了しました。").unwrap();
        let earlier = last_id(&core);
        on_turn_end(&core, true, "");
        assert_eq!(turn_now(&core), Some(OnboardingTurn { id: turn, since: earlier, done: false }), "先の応答は、この手への応答に数えない");
        assert!(core.secretary.is_busy());

        add_chat(&core, ChatRole::Assistant, "検査のステップを足しました。").unwrap();
        on_turn_end(&core, true, "");
        assert_eq!(turn_now(&core), Some(OnboardingTurn { id: turn, since: earlier, done: true }));
        assert!(!core.secretary.is_busy());
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn an_onboarding_turn_resent_after_the_conversation_was_lost_is_not_reported_as_ended() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), RECORDS_STDIN);
        crate::mcp::serve(core.clone()).await.unwrap();
        core.store.update_settings(SettingsPatch { secretary_session_id: Some("lost-conversation".into()), ..Default::default() }).unwrap();
        let turn = onboarding_say(&core, "profile_guess", None, None).unwrap();

        // 続きから始めた会話が無かった: 新しい会話で同じ手を送り直す
        on_exit(&core, 0, Some(1), "", false, true);
        assert_eq!(turn_now(&core).map(|t| (t.id, t.done)), Some((turn, false)));
        assert!(core.secretary.is_busy(), "送り直した手の応答を待っている");
        on_turn_end(&core, true, "");
        assert_eq!(turn_now(&core).map(|t| (t.id, t.done)), Some((turn, true)));

        // 応答の途中で秘書が止まった手は送り直さないので、理由をチャットに出して、終わったことにする
        let turn = onboarding_say(&core, "policy_carry", None, None).unwrap();
        let since = last_id(&core);
        on_exit(&core, 1, Some(1), "Error: boom", false, false);
        assert_eq!(turn_now(&core), Some(OnboardingTurn { id: turn, since, done: true }));
        assert_eq!(chat(&core).last().unwrap(), &(ChatRole::Activity, "アシスタントが停止しました: Error: boom".to_string()));
    }

    #[tokio::test]
    async fn an_onboarding_turn_that_cannot_be_instructed_is_refused_before_it_is_saved() {
        let (core, sink) = crate::state::testing::core_with_sink();
        let err = onboarding_say(&core, "profile_everything", Some("聞いた文".into()), Some("答え".into())).unwrap_err();
        assert!(err.to_string().contains("知らない step です"), "{err}");
        assert!(onboarding_say(&core, "edit", Some("何を変えたいですか？".into()), None).is_err(), "答えの要る手に答えが無い");
        assert!(chat(&core).is_empty() && sink.names().is_empty(), "断った手はチャットに残さない");
        // テスト環境は claude なしなので、秘書に渡せない。聞いた文と答えは残さず（送り直すたびに重なる）、理由だけを出す
        for _ in 0..2 {
            let err = onboarding_say(&core, "profile_routine", Some("決まった曜日にやる作業はありますか？".into()), Some("毎週月曜に集計".into())).unwrap_err();
            assert!(err.to_string().contains("claude コマンドが見つかりません"), "{err}");
        }
        let rows = chat(&core);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|(role, text)| *role == ChatRole::Activity && text.starts_with(START_ERROR_PREFIX)), "{rows:?}");
        assert_eq!(core.engine.lock().unwrap().onboarding_turn, None);
    }

    #[tokio::test]
    async fn queued_onboarding_turns_that_can_no_longer_be_delivered_are_ended_with_the_reason() {
        // 応答中に順番待ちにした手は、後で秘書を起動できなくなると捨てる。画面が待ち続けないよう、終わったことにする
        let (core, _) = crate::state::testing::core_with_sink();
        {
            let mut st = core.secretary.state.lock().unwrap();
            st.busy = true;
            st.in_flight = Some(Outgoing { text: "先の手".into(), turn: None });
        }
        add_chat(&core, ChatRole::Assistant, "前の発言").unwrap();
        let since = last_id(&core);
        let first = onboarding_say(&core, "edit_end", None, None).unwrap();
        let second = onboarding_say(&core, "profile_guess", None, None).unwrap();
        assert_eq!(second, first + 1);
        on_exit(&core, 0, Some(1), "", true, false);
        assert_eq!(core.engine.lock().unwrap().onboarding_turn, Some(OnboardingTurn { id: second, since, done: true }));
        let last = chat(&core).pop().unwrap();
        assert!(last.0 == ChatRole::Activity && last.1.starts_with(START_ERROR_PREFIX), "{last:?}");
    }

    #[tokio::test]
    async fn finishing_the_onboarding_marks_it_done_and_collects_only_when_there_is_a_profile() {
        // 業務の説明が空: 終わりにするだけで、集めない
        let (core, sink) = crate::state::testing::core_with_sink();
        core.store.update_settings(SettingsPatch { onboarding_chapter: Some(4), work_profile: Some(" \n".into()), ..Default::default() }).unwrap();
        let s = finish_onboarding(&core).await.unwrap();
        assert!(s.onboarding_done && core.store.get_settings().unwrap().onboarding_done);
        assert_eq!(s.onboarding_chapter, 4, "ほかの設定は変えない");
        assert_eq!(
            chat(&core),
            [(ChatRole::Assistant, "初期設定が終わりました。決めた内容は、右下の設定の「設定する」から、いつでも変えられます。".to_string())]
        );
        assert_eq!(sink.names(), [events::SETTINGS_CHANGED, events::CHAT_MESSAGE], "先に done を知らせてから一言を出す");
        let announced = sink.events.lock().unwrap()[0].1.clone();
        assert_eq!(announced["onboardingDone"], true);
        assert!(core.agent_queue.lock().unwrap().is_empty() && !core.runs.is_agent_running("collector"), "収集役を起こさない");

        // 業務の説明がある: 収集を頼む。収集のきっかけを図から外してあって頼めなくても、初期設定は終わり、理由がチャットに出る
        let (core, _) = crate::state::testing::core_with_sink();
        core.store.update_settings(SettingsPatch { work_profile: Some("## 役割\nネット書店の注文 API の開発".into()), ..Default::default() }).unwrap();
        let mut wf = crate::workflow::default_workflow();
        wf.nodes.retain(|n| n.id != "requested");
        wf.edges.retain(|e| e.from != "requested" && e.to != "requested");
        core.store.set_workflow(Some(&wf)).unwrap();
        assert!(finish_onboarding(&core).await.unwrap().onboarding_done);
        let rows = chat(&core);
        assert_eq!(
            rows[0],
            (
                ChatRole::Assistant,
                "初期設定が終わりました。今ある仕事を集めています。集まった仕事はボードに出ます。決めた内容は、右下の設定の「設定する」から、いつでも変えられます。".to_string()
            )
        );
        assert_eq!(rows[1].0, ChatRole::Activity);
        assert!(rows[1].1.starts_with("仕事の収集を始められませんでした: ") && rows[1].1.contains("きっかけがありません"), "{rows:?}");
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn finishing_the_onboarding_wakes_the_collector_because_it_is_marked_done_first() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), "sleep 5");
        crate::mcp::serve(core.clone()).await.unwrap();
        core.store.update_settings(SettingsPatch { work_profile: Some("## 役割\nネット書店の注文 API の開発".into()), ..Default::default() }).unwrap();
        assert!(!core.store.get_settings().unwrap().onboarding_done);
        finish_onboarding(&core).await.unwrap();
        assert!(core.runs.is_agent_running("collector"), "done を先に保存しているので、収集役が起きる");
        assert_eq!(chat(&core).last().unwrap(), &(ChatRole::Activity, "タスクを収集".to_string()));
    }

    #[test]
    fn last_line_skips_blank_tail() {
        assert_eq!(last_line("a\nError: boom\n\n"), Some("Error: boom"));
        assert_eq!(last_line(""), None);
    }
}

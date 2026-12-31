//! Codex App Server と OpenCode ACP の標準入出力を Belph の実行イベントに変換する。

use crate::agent_models::{self, AgentModel};
use crate::approvals::OpenCodeIntent;
use crate::models::AgentProvider;
use crate::runner::{self, ProcessMsg, RunControl, RunKind, RunMsg, RunSpec, Running, SessionMode};
use crate::state::SharedCore;
use crate::stream::StreamEvent;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

mod read_witness;

const ACP_CLEANUP_INTERVAL: Duration = Duration::from_secs(30);
const START_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) fn spawn(
    core: &SharedCore,
    mut cmd: Command,
    provider: AgentProvider,
    spec: &RunSpec,
    mcp_url: &str,
    control: Arc<RunControl>,
) -> Result<Running> {
    let secretary = spec.kind == RunKind::Secretary;
    match provider {
        AgentProvider::Codex => {
            cmd.args([
                "app-server",
                "-c",
                &format!("mcp_servers.belph.url={}", json!(mcp_url)),
                "-c",
                "mcp_servers.belph.required=true",
                // Belph 自身のチケット操作は各 MCP スコープが制限する。
                "-c",
                "mcp_servers.belph.default_tools_approval_mode=\"approve\"",
                "-c",
                "mcp_servers.belph.tool_timeout_sec=86400",
            ]);
        }
        AgentProvider::OpenCode => {
            cmd.args(["acp", "--print-logs", "--log-level", "ERROR"]);
            if secretary {
                // OpenCode の一部のモデルは read がツール一覧にないと応答を拒否する。
                // read は承認必須にし、秘書の承認要求は server_request で拒否する。
                cmd.env(
                    "OPENCODE_PERMISSION",
                    json!({"*": "deny", "belph_*": "allow", "read": "ask"}).to_string(),
                );
            }
        }
        AgentProvider::ClaudeCode => unreachable!(),
    }
    let (rpc, rx) = start_rpc(core, cmd, provider, spec, control.clone())?;
    let (input, messages) = mpsc::unbounded_channel();
    tokio::spawn(rpc.run(spec.clone(), mcp_url.to_string(), messages, control));
    Ok(Running {
        rx,
        input: spec.stream_input.then_some(input),
    })
}

fn start_rpc(
    core: &SharedCore,
    cmd: Command,
    provider: AgentProvider,
    spec: &RunSpec,
    control: Arc<RunControl>,
) -> Result<(Rpc, mpsc::UnboundedReceiver<RunMsg>)> {
    let cwd = std::path::absolute(&spec.cwd)?;
    let process = runner::spawn_process(cmd, provider, spec, true, control.clone())?;
    let (tx, rx) = mpsc::unbounded_channel();
    let rpc = Rpc {
        control,
        steer: None,
        active_turn: None,
        cwd,
        provider,
        core: core.clone(),
        kind: spec.kind.clone(),
        can_ask: spec.can_ask && spec.kind != RunKind::Secretary,
        stdin: process
            .stdin
            .context("エージェントの stdin を取得できません")?,
        output: process.rx,
        events: tx,
        approvals: JoinSet::new(),
        next_id: 0,
        exit: None,
        turn: Turn::default(),
        prompting: false,
        can_delete_session: false,
        codex_models: CodexModels::default(),
        opencode_models: None,
    };
    Ok((rpc, rx))
}

pub(crate) async fn codex_model_catalog(
    core: &SharedCore,
    spec: &RunSpec,
    control: Arc<RunControl>,
) -> Result<Vec<AgentModel>> {
    let mut cmd = core.env.agent_command(AgentProvider::Codex)?;
    cmd.arg("app-server");
    let (mut rpc, _events) = start_rpc(core, cmd, AgentProvider::Codex, spec, control)?;
    rpc.initialize_codex().await?;
    Ok(agent_models::parse_models(
        &rpc.read_codex_catalog().await?["data"],
        "model",
        "displayName",
    ))
}

#[derive(Default)]
struct Turn {
    // 追加指示を送れなくなっても、出力・完了の照合には開始応答の ID を使い続ける。
    codex_id: Option<String>,
    before_codex_start: Vec<(String, Value)>,
    // タイムアウト後も同じターンの間だけ、返ってきた Codex の受理応答を照合する。
    late_steer: Option<Steer>,
    // report で返答まで届き、ACP の終了応答だけが残る prompt。
    answered_prompts: HashSet<u64>,
    acp_cleanup: Option<tokio::time::Instant>,
    acp_pending: HashMap<String, AcpTool>,
    acp_seen: HashSet<String>,
    read_grants: Arc<runner::ReadGrants>,
    read_witnesses: HashMap<String, read_witness::Call>,
    held_reads: std::collections::VecDeque<HeldRead>,
    running_tools: HashMap<String, bool>,
    acp_commands: HashMap<String, (String, String)>,
    acp_edits: HashSet<String>,
    session: String,
    text: String,
    partial: String,
    denials: usize,
    completed: Option<Value>,
    file_changes: HashMap<String, Value>,
    started_work: bool,
    opencode_rate_errors: u8,
}

struct ApprovalRequest {
    id: Value,
    tool: String,
    input: Value,
    source: crate::approvals::Source,
    planned_reason: Option<crate::approvals::PlannedReason>,
    repeat_path: Option<String>,
    read_input: read_witness::Input,
    denials_at_start: usize,
    allow: Value,
    deny: Value,
}

/// 到着時に既に許可を持つ再読だけ。別の判断を待つ間、応答も使用回数の加算もしない。
struct HeldRead {
    request: ApprovalRequest,
    grant_id: String,
    invalid: bool,
}

impl Turn {
    /// コマンドの承認などは待たせない。ファイル申請の表示には同じ会話・ターン・操作だけを使う。
    fn codex_changes(&mut self, params: &Value) -> Option<Value> {
        let item = params["itemId"].as_str()?;
        let turn = params["turnId"].as_str()?;
        if params["threadId"].as_str() != Some(&self.session) || turn.is_empty() || item.is_empty() {
            return None;
        }
        if let Some(current) = &self.codex_id {
            return (turn == current).then(|| self.file_changes.remove(item)).flatten();
        }
        // 開始応答より前に申請が届いた場合も、終了済みの変更や同じ ID の別操作を流用しない。
        let (method, event) = self.before_codex_start.iter().rev().find(|(method, event)| {
            matches!(method.as_str(), "item/started" | "item/completed")
                && event["turnId"] == turn && event["item"]["id"] == item
        })?;
        if method != "item/started" || event["item"]["type"] != "fileChange" { return None; }
        event["item"].get("changes").cloned()
    }

    // 終了時だけでは、並行していた検証がどの版を読んだか分からない。
    fn tool_started(&mut self, id: &str) {
        if !id.is_empty() && self.running_tools.len() < 128 {
            self.running_tools.entry(id.into()).or_default();
        }
    }

    fn files_changed(&mut self) -> StreamEvent {
        self.running_tools.values_mut().for_each(|dirty| *dirty = true);
        StreamEvent::FilesChanged
    }

    fn acp_command(&mut self, update: &Value) -> Option<StreamEvent> {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return None;
        }
        let id = update["toolCallId"].as_str().filter(|id| !id.is_empty())?;
        self.tool_started(id);
        if matches!(update["kind"].as_str(), Some("edit" | "delete" | "move")) && self.acp_edits.len() < 128 {
            self.acp_edits.insert(id.into());
        }
        let raw = &update["rawInput"];
        if let Some(command) = raw["command"].as_str().filter(|c| c.len() <= 4096)
            && self.acp_commands.len() < 128 {
            self.acp_commands.insert(id.into(), (command.into(), crate::observed::directory(raw)));
        }
        let status = update["status"].as_str()?;
        if !matches!(status, "completed" | "failed" | "cancelled") {
            return None;
        }
        let overlapped_edit = self.running_tools.remove(id).unwrap_or_default();
        if self.acp_edits.remove(id) {
            self.acp_commands.remove(id);
            return (status == "completed").then(|| self.files_changed());
        }
        let (command, cwd) = self.acp_commands.remove(id)?;
        if status == "cancelled" { return None; }
        let output = &update["rawOutput"];
        let exit_code = output["exitCode"].as_i64().or_else(|| output["metadata"]["exit"].as_i64());
        Some(StreamEvent::CommandEnd { overlapped_edit, command, cwd, exit_code, failed: status == "failed" })
    }

    // 外部パス申請の kind は other になる。操作名は親セッションの開始通知だけから取得する。
    // 終了、重複、矛盾した更新が一度でもあれば、このターン中に同じ ID が来ても復活させない。
    fn observe_acp_tool(&mut self, params: &Value) {
        let update = &params["update"];
        let Some(id) = self.acp_call_id(params, update) else { return };
        if let Some(call) = self.read_witnesses.get_mut(id) {
            call.observe(params);
            return;
        }
        if let Some(read) = self.held_reads.iter_mut().find(|r| r.request.input["toolCallId"] == id) {
            // 判断を待つ間に終了した呼び出しや、対象・操作が変わった呼び出しは通さない。
            if !read.request.read_input.observe_progress(params, read.request.repeat_path.as_deref()) {
                read.invalid = true;
            }
            return;
        }
        let previous = self.acp_pending.remove(id);
        let first = self.first_acp_event(id);
        if params.as_object().is_none_or(|obj| obj.len() != 2)
            || self.acp_pending.len() >= 128 {
            return;
        }
        let tool = match (update["sessionUpdate"].as_str(), first, previous) {
            (Some("tool_call"), true, None) if update["status"] == "pending" => AcpTool::parse(update, self.denials),
            (Some("tool_call_update"), false, Some(previous)) if update["status"] == "in_progress" => {
                AcpTool::parse(update, previous.denials_at_start)
                    .filter(|next| next.intent == previous.intent && next.path.is_some()
                        && (previous.path.is_none() || previous.path == next.path))
                    .map(|mut next| {
                        next.read_input = previous.read_input.then(next.read_input);
                        next
                    })
            }
            _ => None,
        };
        if let Some(tool) = tool {
            self.acp_pending.insert(id.into(), tool);
        }
    }

    fn first_acp_event(&mut self, id: &str) -> bool {
        // 長いターンでも照合履歴を無制限に保持しない。上限を超えた新規 ID は未確認扱い。
        self.acp_seen.len() < 4096 && self.acp_seen.insert(id.into())
    }

    fn acp_call_id<'a>(&self, params: &Value, tool: &'a Value) -> Option<&'a str> {
        if self.session.is_empty() || params["sessionId"].as_str() != Some(&self.session) {
            return None;
        }
        tool["toolCallId"].as_str().filter(|id| !id.is_empty() && id.len() <= 512
            && !id.chars().any(|c| c.is_control() || c.is_whitespace()))
    }

    fn take_acp_intent(&mut self, params: &Value) -> Option<OpenCodeIntent> {
        let call = &params["toolCall"];
        let id = self.acp_call_id(params, call)?;
        if let Some(read) = self.read_witnesses.remove(id) {
            read.invalidate();
        }
        if let Some(read) = self.held_reads.iter_mut().find(|r| r.request.input["toolCallId"] == id) {
            read.request.read_input = read_witness::Input::Invalid;
        }
        self.first_acp_event(id);
        let tool = self.acp_pending.remove(id)?;
        if params.as_object()?.keys().any(|k| !matches!(k.as_str(), "sessionId" | "toolCall" | "options")) {
            return None;
        }
        let (path, same_parent) = crate::approvals::external_path(call)?;
        if tool.path.as_deref().is_some_and(|previous| previous != path) {
            return None;
        }
        match tool.intent {
            OpenCodeIntent::Edit | OpenCodeIntent::Write if same_parent => None,
            OpenCodeIntent::Glob if !same_parent => None,
            intent => Some(intent),
        }
    }
}

struct AcpTool {
    intent: OpenCodeIntent,
    path: Option<String>,
    read_input: read_witness::Input,
    denials_at_start: usize,
}

impl AcpTool {
    fn parse(update: &Value, denials_at_start: usize) -> Option<Self> {
        if update.as_object()?.keys().any(|k| !matches!(k.as_str(),
            "sessionUpdate" | "toolCallId" | "status" | "kind" | "title" | "locations" | "rawInput")) {
            return None;
        }
        let intent = match (update["kind"].as_str()?, update["title"].as_str()?) {
            ("read", "read") => OpenCodeIntent::Read,
            ("edit", "edit") => OpenCodeIntent::Edit,
            ("edit", "write") => OpenCodeIntent::Write,
            ("search", "glob") => OpenCodeIntent::Glob,
            ("search", "grep") => OpenCodeIntent::Grep,
            _ => return None,
        };
        // 開始通知ではまだ引数が空の場合がある。届いていれば操作ごとの型・対象を照合し、
        // 原稿、置換内容、検索式などは照合用の状態に残さない。
        let mut path = None;
        if let Some(raw) = update.get("rawInput") {
            let fields = raw.as_object()?;
            if !fields.is_empty() {
                if fields.iter().any(|(key, value)| !match (intent, key.as_str()) {
                    (OpenCodeIntent::Read | OpenCodeIntent::Edit | OpenCodeIntent::Write, "filePath")
                    | (OpenCodeIntent::Edit, "oldString" | "newString")
                    | (OpenCodeIntent::Write, "content")
                    | (OpenCodeIntent::Glob | OpenCodeIntent::Grep, "path" | "pattern")
                    | (OpenCodeIntent::Grep, "include") => value.is_string(),
                    (OpenCodeIntent::Read, "offset" | "limit") => value.is_u64(),
                    (OpenCodeIntent::Edit, "replaceAll") => value.is_boolean(),
                    _ => false,
                }) {
                    return None;
                }
                let key = if matches!(intent, OpenCodeIntent::Glob | OpenCodeIntent::Grep) { "path" } else { "filePath" };
                path = Some(raw[key].as_str()?);
            }
        }
        if let Some(locations) = update.get("locations") {
            match locations.as_array()?.as_slice() {
                [] if path.is_none() => (),
                [location] if location.as_object()?.len() == 1 && path.is_some() && location["path"].as_str() == path => (),
                _ => return None,
            }
        }
        let read_input = read_witness::Input::from_raw(&update["rawInput"]);
        Some(Self { intent, path: path.map(String::from), read_input, denials_at_start })
    }
}

#[derive(Default)]
struct CodexModels {
    selected: Option<String>,
    fallback: Option<String>,
}

struct OpenCodeModels {
    current: Option<String>,
    fixed: Option<String>,
    follow_recents: bool,
    available: HashSet<String>,
    config_option: bool,
}

fn opencode_model_option(value: &Value) -> Option<&Value> {
    value["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["id"] == "model")
}

fn opencode_current_model(value: &Value) -> Option<&str> {
    opencode_model_option(value)
        .and_then(|option| option["currentValue"].as_str())
        .or_else(|| {
            value
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
        })
}

impl OpenCodeModels {
    fn from_session(session: &Value, fixed: Option<String>, follow_recents: bool) -> Self {
        let option = opencode_model_option(session);
        let available = if let Some(option) = option {
            option["options"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|entry| {
                    entry.get("value").into_iter().chain(
                        entry["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|item| item.get("value")),
                    )
                })
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        } else {
            session
                .pointer("/models/availableModels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| item["modelId"].as_str())
                .map(String::from)
                .collect()
        };
        Self {
            current: opencode_current_model(session).map(String::from),
            fixed,
            follow_recents,
            available,
            config_option: option.is_some(),
        }
    }

    fn preferred(&self, recents: impl IntoIterator<Item = String>) -> Option<String> {
        self.fixed.clone().or_else(|| {
            if self.follow_recents {
                recents
                    .into_iter()
                    .find(|model| self.available.contains(model))
            } else {
                None
            }
        })
    }
}

impl CodexModels {
    fn from_catalog(configured: Option<&str>, catalog: &Value) -> Self {
        let models = catalog["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let model = entry["model"].as_str().filter(|model| !model.is_empty())?;
                Some((
                    model,
                    entry["isDefault"].as_bool().unwrap_or(false),
                    entry["hidden"].as_bool().unwrap_or(false),
                ))
            });
        let default = models
            .clone()
            .filter(|(_, _, hidden)| !hidden)
            .max_by_key(|(_, default, _)| *default)
            .map(|(model, _, _)| model);
        let selected = configured
            .filter(|configured| models.clone().any(|(model, _, _)| model == *configured))
            .or(default);
        let fallback = default.filter(|model| Some(*model) != selected);
        Self {
            selected: selected.map(String::from),
            fallback: fallback.map(String::from),
        }
    }
}

#[derive(Clone)]
struct Steer {
    task: i64,
    event: i64,
    feedback: bool,
    request: u64,
    turn: String,
    deadline: Option<tokio::time::Instant>,
}

impl Steer {
    fn receipt(&self, provider: AgentProvider, message: &Value) -> Option<bool> {
        if message.get("error").is_some_and(Value::is_object) && message.get("result").is_some_and(Value::is_object) {
            return None;
        }
        if provider == AgentProvider::OpenCode {
            // ACP は処理を終えるまで応答しない。その他のエラーは受理後にも起こる。
            return if message["result"]["stopReason"] == "end_turn" {
                Some(true)
            } else if matches!(message["error"]["code"].as_i64(), Some(-32601 | -32602)) {
                Some(false)
            } else {
                None
            };
        }
        if message.get("error").is_some_and(Value::is_object) {
            Some(false)
        } else if message.pointer("/result/turnId").and_then(Value::as_str) == Some(&self.turn) {
            Some(true)
        } else {
            None
        }
    }
}

struct Rpc {
    control: Arc<RunControl>,
    steer: Option<Steer>,
    active_turn: Option<String>,
    cwd: std::path::PathBuf,
    provider: AgentProvider,
    core: SharedCore,
    kind: RunKind,
    can_ask: bool,
    stdin: ChildStdin,
    output: mpsc::UnboundedReceiver<ProcessMsg>,
    events: mpsc::UnboundedSender<RunMsg>,
    approvals: JoinSet<(Value, Value, bool)>,
    next_id: u64,
    exit: Option<RunMsg>,
    turn: Turn,
    prompting: bool,
    can_delete_session: bool,
    codex_models: CodexModels,
    opencode_models: Option<OpenCodeModels>,
}

impl Rpc {
    fn emit(&self, event: StreamEvent) {
        let _ = self.events.send(RunMsg::Event(event));
    }

    fn result(&self, ok: bool, text: String, session_id: Option<String>) {
        self.emit(StreamEvent::Result {
            ok,
            text,
            cost_usd: 0.0,
            session_id,
            permission_denials: self.turn.denials,
        });
    }

    async fn run(
        mut self,
        spec: RunSpec,
        url: String,
        messages: mpsc::UnboundedReceiver<String>,
        control: Arc<RunControl>,
    ) {
        let failure = self.conversation(spec, &url, messages).await.err();
        if let Err(e) = self.finish_steer(None) {
            log::error!("steer: {e:#}");
        }
        self.approvals.shutdown().await;
        drop(self.stdin);
        if self.exit.is_none() {
            // ACP は stdin が閉じても待ち続ける版があるので、実行の終了と一緒に片付ける。
            control.shutdown();
            while let Some(msg) = self.output.recv().await {
                if let ProcessMsg::Exited(exit) = msg {
                    self.exit = Some(exit);
                    break;
                }
            }
        }
        if let Some(RunMsg::Exited {
            code,
            mut stderr_tail,
            killed,
        }) = self.exit
        {
            if let Some(error) = failure
                && !killed
            {
                stderr_tail = if stderr_tail.is_empty() {
                    format!("{error:#}")
                } else {
                    format!("{stderr_tail}\n{error:#}")
                };
            }
            let _ = self.events.send(RunMsg::Exited {
                code,
                stderr_tail,
                killed,
            });
        }
    }

    async fn conversation(
        &mut self,
        spec: RunSpec,
        url: &str,
        mut messages: mpsc::UnboundedReceiver<String>,
    ) -> Result<()> {
        let (id, model) = tokio::time::timeout(START_TIMEOUT, self.open(&spec, url))
            .await
            .with_context(|| format!("{} の起動がタイムアウトしました", self.provider.label()))??;
        self.emit(StreamEvent::Init {
            session_id: id.clone(),
            model,
        });
        if let Some(prompt) = spec.prompt.as_deref() {
            self.prompt(&id, prompt, spec.append_system_prompt.as_deref())
                .await?;
        }
        if spec.stream_input {
            loop {
                tokio::select! {
                    message = messages.recv() => match message {
                        Some(text) => self.prompt(&id, &text, spec.append_system_prompt.as_deref()).await?,
                        None => break,
                    },
                    event = self.next() => { event?; }
                }
            }
        } else if self.can_delete_session && spec.session == SessionMode::Ephemeral {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                self.call("session/delete", json!({"sessionId": id})),
            )
            .await;
        }
        Ok(())
    }

    async fn open(&mut self, spec: &RunSpec, url: &str) -> Result<(String, String)> {
        let client =
            json!({"name": "belph", "title": "Belph", "version": env!("CARGO_PKG_VERSION")});
        let cwd = self.cwd.clone();
        let resume = match &spec.session {
            SessionMode::Resume(id) => Some(id),
            _ => None,
        };
        let (method, params) = match self.provider {
            AgentProvider::Codex => {
                self.initialize_codex().await?;
                self.codex_models = self.codex_models_for(&cwd, spec.model.as_deref()).await?;
                let secretary = spec.kind == RunKind::Secretary;
                let instructions = spec
                    .append_system_prompt
                    .as_ref()
                    .map(|text| provider_instructions(self.provider, text));
                let mut params = json!({
                    "cwd": cwd,
                    "sandbox": if secretary { "read-only" } else { "workspace-write" },
                    "approvalPolicy": if self.can_ask { "on-request" } else { "never" },
                    "approvalsReviewer": "user",
                    "developerInstructions": instructions,
                });
                if let Some(model) = &self.codex_models.selected {
                    params["model"] = json!(model);
                }
                if let Some(id) = resume {
                    params["threadId"] = json!(id);
                    params["excludeTurns"] = json!(true);
                    ("thread/resume", params)
                } else {
                    params["ephemeral"] = json!(spec.session == SessionMode::Ephemeral);
                    ("thread/start", params)
                }
            }
            AgentProvider::OpenCode => {
                let initialized = self.call("initialize", json!({"protocolVersion": 1, "clientInfo": client, "clientCapabilities": {}})).await?;
                self.can_delete_session = initialized
                    .pointer("/agentCapabilities/sessionCapabilities/delete")
                    .is_some();
                let mut params = json!({"cwd": cwd, "mcpServers": [{"name":"belph", "type":"http", "url":url, "headers":[]}]});
                if let Some(id) = resume {
                    params["sessionId"] = json!(id);
                    let method = if initialized
                        .pointer("/agentCapabilities/sessionCapabilities/resume")
                        .is_some()
                    {
                        "session/resume"
                    } else {
                        "session/load"
                    };
                    (method, params)
                } else {
                    ("session/new", params)
                }
            }
            AgentProvider::ClaudeCode => unreachable!(),
        };
        let session = self.call(method, params).await.map_err(|error| {
            let text = error.to_string();
            if resume.is_some() && is_missing_session(&text) {
                anyhow!("No conversation found: {text}")
            } else {
                error
            }
        })?;
        let id = opened_session_id(&session, resume.map(String::as_str), &self.control)?;
        let model = if self.provider == AgentProvider::OpenCode {
            let (fixed, follow_recents) = if let Some(model) = &spec.model {
                (Some(model.clone()), false)
            } else {
                match agent_models::configured_opencode_model(&self.core, &cwd).await {
                    Ok(configured) => (configured, true),
                    Err(error) => {
                        log::debug!("OpenCode のモデル設定を確認できません: {error:#}");
                        (None, false)
                    }
                }
            };
            self.opencode_models = Some(OpenCodeModels::from_session(
                &session,
                fixed,
                follow_recents,
            ));
            self.sync_opencode_model(&id).await?;
            self.opencode_models
                .as_ref()
                .and_then(|models| models.current.clone())
                .unwrap_or_default()
        } else {
            session["model"].as_str().unwrap_or_default().to_string()
        };
        self.turn = Turn::default(); // session/load の履歴は画面に再掲しない。
        Ok((id, model))
    }

    async fn sync_opencode_model(&mut self, session_id: &str) -> Result<()> {
        let Some(models) = &self.opencode_models else {
            return Ok(());
        };
        let recents = if models.fixed.is_none() && models.follow_recents {
            agent_models::recent_opencode_models(&self.core.env.home)
        } else {
            Vec::new()
        };
        let Some(model) = models
            .preferred(recents)
            .filter(|model| Some(model) != models.current.as_ref())
        else {
            return Ok(());
        };
        let (method, params) = if models.config_option {
            (
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": "model", "value": model}),
            )
        } else {
            (
                "session/set_model",
                json!({"sessionId": session_id, "modelId": model}),
            )
        };
        let result = self
            .call(method, params)
            .await
            .with_context(|| format!("OpenCode のモデル {model} を使用できません"))?;
        if opencode_current_model(&result).is_some_and(|current| current != model) {
            bail!("OpenCode がモデル {model} に切り替わりませんでした");
        }
        log::info!("Belph uses OpenCode model {model}");
        if let Some(models) = &mut self.opencode_models {
            models.current = Some(model);
        }
        Ok(())
    }

    async fn initialize_codex(&mut self) -> Result<()> {
        self.call("initialize", json!({"clientInfo": {"name":"belph", "title":"Belph", "version":env!("CARGO_PKG_VERSION")}})).await?;
        self.send(json!({"method": "initialized"})).await
    }

    async fn read_codex_catalog(&mut self) -> Result<Value> {
        let mut models = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .call("model/list", json!({"limit": 100, "cursor": cursor}))
                .await?;
            models.extend(page["data"].as_array().into_iter().flatten().cloned());
            let next = page["nextCursor"].as_str().map(String::from);
            if next.is_none() || next == cursor {
                return Ok(json!({"data":models}));
            }
            cursor = next;
        }
    }

    async fn codex_models_for(
        &mut self,
        cwd: &std::path::Path,
        preferred: Option<&str>,
    ) -> Result<CodexModels> {
        let config = self
            .call("config/read", json!({"cwd": cwd, "includeLayers": false}))
            .await?;
        // 独自のプロバイダーは CLI の設定に従う。OpenAI のモデル一覧を流用しない。
        if preferred.is_none()
            && config
                .pointer("/config/model_provider")
                .and_then(Value::as_str)
                .is_some_and(|name| name != "openai")
        {
            return Ok(CodexModels::default());
        }
        let configured = config.pointer("/config/model").and_then(Value::as_str);
        let catalog = self.read_codex_catalog().await?;
        if let Some(model) = preferred {
            if !catalog["data"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| entry["model"] == model)
            {
                bail!("Codex のモデル {model} は現在の一覧にありません");
            }
            return Ok(CodexModels {
                selected: Some(model.into()),
                fallback: None,
            });
        }
        let models = CodexModels::from_catalog(configured, &catalog);
        if let Some(model) = &models.selected
            && Some(model.as_str()) != configured
        {
            log::info!("Belph uses Codex model {model} from the available model catalog");
        }
        Ok(models)
    }

    async fn codex_turn(&mut self, id: &str, text: &str) -> Result<Value> {
        self.turn.late_steer = None;
        let mut params = json!({"threadId": id, "input": [{"type": "text", "text": text}]});
        if let Some(model) = &self.codex_models.selected {
            params["model"] = json!(model);
        }
        let started = self.call("turn/start", params).await?;
        self.turn.codex_id = Some(started.pointer("/turn/id").and_then(Value::as_str)
            .filter(|id| !id.is_empty()).context("Codex の開始応答にターン ID がありません")?.to_string());
        // 最初の出力が turn/start の応答を追い越していても、取りこぼさず到着順に処理する。
        for (method, params) in std::mem::take(&mut self.turn.before_codex_start) {
            self.notification(&method, &params);
        }
        if matches!(self.kind, RunKind::Worker(_)) {
            self.active_turn.clone_from(&self.turn.codex_id);
        }
        loop {
            if self.steer.is_none() && let Some(turn) = self.turn.completed.take() {
                self.active_turn = None;
                return Ok(turn);
            }
            self.next().await?;
        }
    }

    async fn send_steer(&mut self) -> Result<()> {
        let (RunKind::Worker(task), Some(turn)) = (&self.kind, &self.active_turn) else { return Ok(()) };
        if self.control.is_killed() || self.turn.completed.is_some() {
            return Ok(());
        }
        let session = self.provider.session_id(&self.turn.session);
        if let Some(sent) = &self.steer
            && (self.provider != AgentProvider::OpenCode
                || !self.core.store.steer_answered(*task, sent.event, &session)?)
        {
            return Ok(());
        }
        let Some((event, message)) = self.core.claim_steer(*task, &session, self.control.generation())?
            else { return Ok(()) };
        if let Some(previous) = self.steer.take() {
            self.turn.answered_prompts.insert(previous.request);
        }
        self.core.emit_tasks();
        self.next_id += 1;
        let request = self.next_id;
        self.steer = Some(Steer {
            task: *task, event, feedback: message.is_approval_feedback, request, turn: turn.clone(),
            deadline: (self.provider == AgentProvider::Codex)
                .then(|| tokio::time::Instant::now() + Duration::from_secs(10)),
        });
        let text = message.text;
        let acp = self.provider == AgentProvider::OpenCode;
        let cite = if message.is_approval_feedback && acp && self.core.runs.can_cite(*task, self.control.generation(), &session, event) {
            "却下したファイルの本文を根拠にする場合のみ、許可の範囲内で read で全文を読み、get_task の sourceRead があれば、done の source_read に instruction_id（この伝言の受信番号）、read_id（sourceRead.readId）、根拠の行番号 line を指定してください。"
        } else { "" };
        let content = match (message.is_approval_feedback, acp) {
            (true, true) => format!("却下に添えた本人の伝言です。次の report で received_instruction_id に {event} を指定してください。この伝言への返信は不要です。{cite}\n{text}"),
            (true, false) => format!("却下に添えた本人の伝言です。この伝言への返信は不要です。\n{text}"),
            (false, true) => format!("利用者の追加指示です。次の report で received_instruction_id に {event} を指定し、reply_to_ids に [{event}] を指定してください。途中経過や対応方針は running の reply_progress に、最終回答・反映結果は reply に書いてください。\n{text}"),
            (false, false) => format!("利用者からの追加指示です。report の reply_to_ids に [{event}] を指定してください。途中経過や対応方針は running の reply_progress に、最終回答・反映結果は reply に書いてください。\n{text}"),
        };
        if acp {
            return self.send(json!({"method":"session/prompt","id":request,"params":{
                "sessionId":self.turn.session,"prompt":[{"type":"text","text":content}]
            }})).await;
        }
        self.send(json!({"method":"turn/steer", "id":request, "params":{
            "threadId":self.turn.session, "expectedTurnId":turn,
            "input":[{"type":"text","text":content}]
        }})).await
    }

    fn confirm_steer(&self, sent: &Steer) -> Result<bool> {
        let session = self.provider.session_id(&self.turn.session);
        let generation = Some(self.control.generation());
        self.core.runs.with_worker_request(sent.task, generation, || {
            self.core.confirm_steer_receipt(sent.task, sent.event, &session, generation)
        })
    }

    fn finish_steer(&mut self, receipt: Option<bool>) -> Result<()> {
        if let Some(sent) = self.steer.take() {
            if sent.feedback && receipt == Some(true) {
                self.confirm_steer(&sent)?;
            } else {
                self.core.store.finish_steer(sent.task, sent.event, receipt)?;
            }
            self.core.emit_tasks();
            if receipt == Some(true) {
                // Notify は複数の送信をまとめるため、残りをもう一度確認する。
                self.control.instruction.notify_one();
            } else {
                // このターンの以後の指示は report で順に渡す。
                self.active_turn = None;
            }
        }
        Ok(())
    }

    async fn acp_prompt(&mut self, id: &str, content: &str) -> Result<Value> {
        if matches!(self.kind, RunKind::Worker(_)) {
            self.active_turn = Some(id.into());
        }
        let result = self.acp_exchange(id, content).await;
        self.active_turn = None;
        result
    }

    async fn acp_exchange(&mut self, id: &str, content: &str) -> Result<Value> {
        let result = self.call("session/prompt",
            json!({"sessionId": id, "prompt": [{"type": "text", "text": content}]})).await?;
        // ACP の追加指示も独立した実行。元の応答が先に返っても、再読中や
        // 承認待ちの担当を止めない。別の指示も同じ会話で受け取れる。
        self.turn.acp_cleanup = Some(tokio::time::Instant::now() + ACP_CLEANUP_INTERVAL);
        while self.steer.is_some() || !self.turn.answered_prompts.is_empty() {
            self.next().await?;
        }
        self.turn.acp_cleanup = None;
        Ok(result)
    }

    async fn prompt(&mut self, id: &str, text: &str, instructions: Option<&str>) -> Result<()> {
        self.sync_opencode_model(id).await?;
        self.turn = Turn::default();
        self.turn.session = id.to_string();
        self.prompting = true;
        self.emit(StreamEvent::MessageStart);
        let result = match self.provider {
            AgentProvider::Codex => {
                let turn = self.codex_turn(id, text).await?;
                if !self.turn.started_work
                    && turn
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .is_some_and(unavailable_codex_model)
                    && let Some(model) = self.codex_models.fallback.take()
                {
                    log::info!("Codex rejected the selected model. Retrying with {model}");
                    self.codex_models.selected = Some(model);
                    self.turn = Turn { session: id.to_string(), ..Default::default() };
                    self.codex_turn(id, text).await?
                } else {
                    turn
                }
            }
            AgentProvider::OpenCode => {
                let content = match instructions {
                    Some(instructions) => format!(
                        "{}\n\n# 今回の依頼\n{text}",
                        provider_instructions(self.provider, instructions)
                    ),
                    None => text.to_string(),
                };
                self.acp_prompt(id, &content).await?
            }
            AgentProvider::ClaudeCode => unreachable!(),
        };
        self.complete_message();
        self.prompting = false;
        let status = result
            .get("status")
            .or_else(|| result.get("stopReason"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let ok = matches!(status, "completed" | "end_turn");
        let text = if ok {
            self.turn.text.clone()
        } else {
            result
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map(provider_error_message)
                .unwrap_or_else(|| {
                    format!(
                        "{} が応答を完了できませんでした（{status}）",
                        self.provider.label()
                    )
                })
        };
        self.result(ok, text, Some(id.to_string()));
        Ok(())
    }

    async fn send(&mut self, mut message: Value) -> Result<()> {
        if self.provider == AgentProvider::OpenCode {
            message["jsonrpc"] = json!("2.0");
        }
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        self.stdin
            .write_all(&bytes)
            .await
            .context("エージェントへの送信に失敗しました")
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"id": id, "method": method, "params": params}))
            .await?;
        loop {
            let msg = self.next().await?;
            if msg.get("method").is_none() && msg["id"].as_u64() == Some(id) {
                if let Some(error) = msg.get("error") {
                    let detail = error
                        .get("data")
                        .filter(|data| !data.is_null())
                        .map_or_else(String::new, |data| format!(" {data}"));
                    bail!(
                        "{} ({method}): {}{detail}",
                        self.provider.label(),
                        error["message"].as_str().unwrap_or("エラー")
                    );
                }
                return msg
                    .get("result")
                    .cloned()
                    .context("エージェントの応答に結果がありません");
            }
        }
    }

    async fn next(&mut self) -> Result<Value> {
        loop {
            let deadline = self.steer.as_ref().and_then(|s| s.deadline).or(self.turn.acp_cleanup);
            tokio::select! {
                _ = self.control.instruction.notified(), if self.active_turn.is_some() && self.approvals.is_empty() => {
                    self.send_steer().await?;
                }
                _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                    if self.provider == AgentProvider::Codex {
                        self.turn.late_steer = self.steer.clone();
                    } else if let RunKind::Worker(task) = self.kind {
                        // 作業中は通常の prompt と同じく停止・切断も監視し続ける。
                        // 最終報告後に終了応答だけが欠けた場合は実行枠を解放する。
                        if !self.approvals.is_empty() || self.core.store.get_task(task)?
                            .is_some_and(|t| t.status == crate::models::TaskStatus::Running)
                        {
                            self.turn.acp_cleanup = Some(tokio::time::Instant::now() + ACP_CLEANUP_INTERVAL);
                            continue;
                        }
                        self.turn.answered_prompts.clear();
                    }
                    self.finish_steer(None)?;
                    return Ok(Value::Null);
                }
                reply = self.approvals.join_next(), if !self.approvals.is_empty() => {
                    if let Some(Ok((id, result, denied))) = reply {
                        self.turn.denials += usize::from(denied);
                        self.send(json!({"id": id, "result": result})).await?;
                    } else if !self.turn.held_reads.is_empty() {
                        self.turn.denials += 1;
                    }
                    // 判断応答を先に書く。最後の申請が解決してから同じ実行・許可・ファイルかを再確認する。
                    while self.approvals.is_empty() && let Some(read) = self.turn.held_reads.pop_front() {
                        if read.invalid {
                            self.turn.denials += 1;
                            self.send(json!({"id":read.request.id,"result":read.request.deny})).await?;
                        } else {
                            self.decide_or_ask(read.request, Some(read.grant_id)).await?;
                        }
                    }
                    if self.approvals.is_empty() && self.active_turn.is_some() {
                        self.send_steer().await?;
                    }
                }
                msg = self.output.recv() => match msg {
                    Some(ProcessMsg::Line(line)) => {
                        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                        if message.get("method").is_none()
                            && let Some(request) = message["id"].as_u64()
                            && self.turn.answered_prompts.remove(&request) {
                            return Ok(Value::Null);
                        }
                        if message.get("method").is_none() && let Some(sent) = &self.steer
                            && message["id"].as_u64() == Some(sent.request) {
                            self.finish_steer(sent.receipt(self.provider, &message))?;
                        }
                        if message.get("method").is_none() && let Some(sent) = &self.turn.late_steer
                            && message["id"].as_u64() == Some(sent.request) {
                            if !self.control.is_killed() && sent.receipt(self.provider, &message) == Some(true)
                                && self.confirm_steer(sent)? {
                                self.core.emit_tasks();
                            }
                            self.turn.late_steer = None;
                        }
                        if let Some(method) = message["method"].as_str() {
                            if let Some(id) = message.get("id") {
                                self.server_request(method, id, &message["params"]).await?;
                            } else {
                                self.notification(method, &message["params"]);
                            }
                        }
                        return Ok(message);
                    }
                    Some(ProcessMsg::Stderr(line)) => {
                        if self.prompting && let Some(error) = opencode_terminal_error(&line, &mut self.turn.opencode_rate_errors) {
                            bail!("{error}");
                        }
                    }
                    Some(ProcessMsg::Exited(exit)) => {
                        self.exit = Some(exit);
                        bail!("{} が停止しました", self.provider.label());
                    }
                    None => bail!("{} との接続が切れました", self.provider.label()),
                }
            }
        }
    }

    async fn server_request(&mut self, method: &str, id: &Value, params: &Value) -> Result<()> {
        use crate::approvals::Source;
        let mut repeat_path = None;
        let mut read_input = read_witness::Input::Invalid;
        let mut denials_at_start = self.turn.denials;
        let mut planned_reason = None;
        let mut source = Source::CodexUnknown;
        let (tool, input, allow, deny) = match method {
            "item/commandExecution/requestApproval" if params["command"].is_string() && params["networkApprovalContext"].is_null() =>
                ("Bash", params.clone(), json!({"decision":"accept"}), json!({"decision":"decline"})),
            "item/commandExecution/requestApproval" => {
                let tool = params.pointer("/networkApprovalContext/host").and_then(Value::as_str).unwrap_or("Codex");
                (tool, params.clone(), json!({"decision":"accept"}), json!({"decision":"decline"}))
            }
            "item/fileChange/requestApproval" => {
                let mut input = params.clone();
                if let Some(changes) = self.turn.codex_changes(params) {
                    source = Source::CodexChange;
                    input["file_path"] = changes.pointer("/0/path").cloned().unwrap_or(Value::Null);
                    input["changes"] = changes;
                }
                ("Edit", input, json!({"decision":"accept"}), json!({"decision":"decline"}))
            }
            "item/permissions/requestApproval" => ("Codex", params.clone(),
                json!({"permissions":params["permissions"], "scope":"turn"}), json!({"permissions":{}, "scope":"turn"})),
            "session/request_permission" => {
                let intent = if self.provider == AgentProvider::OpenCode && self.prompting {
                    // 開始は並行でも申請は1件ずつ届く。先の申請を却下した後は同時に始まった再読も確認する。
                    if let Some(tool) = self.turn.acp_call_id(params, &params["toolCall"])
                        .and_then(|id| self.turn.acp_pending.get(id)) {
                        denials_at_start = tool.denials_at_start;
                        read_input = tool.read_input;
                    }
                    self.turn.take_acp_intent(params)
                } else { None };
                if self.provider == AgentProvider::OpenCode { source = Source::OpenCode(intent); }
                let call = &params["toolCall"];
                // 並列の承認待ちに分ける前に受信順で消費。自動再読や無効な申請を挟んでも再利用しない。
                if self.provider == AgentProvider::OpenCode && let RunKind::Worker(task) = self.kind {
                    planned_reason = crate::approvals::take_planned_reason(
                        &self.core, task, self.control.generation(), intent, call, &self.cwd,
                    );
                }
                let tool = call["title"].as_str().unwrap_or("OpenCode");
                let cancelled = json!({"outcome":{"outcome":"cancelled"}});
                let Some(once) = permission_option(params, "allow_once") else {
                    return self.send(json!({"id":id, "result":cancelled})).await;
                };
                let allow = json!({"outcome":{"outcome":"selected", "optionId":once}});
                let deny = permission_option(params, "reject_once").map_or(cancelled, |reject| json!({"outcome":{"outcome":"selected", "optionId":reject}}));
                let mut input = acp_input(call, &self.cwd);
                if self.can_ask && self.provider == AgentProvider::OpenCode && self.prompting
                    && matches!(self.kind, RunKind::Worker(_))
                    && intent == Some(OpenCodeIntent::Read)
                    && let Some(path) = repeatable_read(call)
                {
                    input["belphRepeatRead"] = json!(path);
                    repeat_path = Some(path.to_string());
                }
                (tool, input, allow, deny)
            }
            _ => return self.send(json!({"id":id, "error":{"code":-32601, "message":"Belph does not support this request"}})).await,
        };
        if !self.can_ask {
            self.turn.denials += 1;
            return self.send(json!({"id":id, "result":deny})).await;
        }
        let source = match (self.provider, method) {
            (AgentProvider::Codex, "item/commandExecution/requestApproval") => Source::CodexCommand,
            (AgentProvider::Codex, "item/permissions/requestApproval") => Source::CodexPermissions,
            _ => source,
        };
        self.decide_or_ask(ApprovalRequest {
            id: id.clone(), tool: tool.to_string(), input, source, planned_reason, repeat_path, read_input, denials_at_start, allow, deny,
        }, None).await
    }

    async fn decide_or_ask(&mut self, request: ApprovalRequest, held: Option<String>) -> Result<()> {
        use crate::models::{Executor, TaskStatus};
        if let RunKind::Worker(task) = self.kind && let Some(path) = request.repeat_path.as_deref()
            && let Some((grant_id, target)) = self.turn.read_grants.target(path) {
            let live = self.core.runs.accepts_worker(task, self.control.generation()) && self.prompting;
            let status = self.core.store.get_task(task)?.filter(|t| live && t.executor == Executor::Background
                && t.session_id.as_deref().and_then(|s| s.strip_prefix("opencode:")) == Some(&self.turn.session))
                .map(|t| t.status);
            // 並行中の RPC だけを待つ。質問や停止で要対応になった仕事には適用しない。
            if held.is_none() && !self.approvals.is_empty() && self.turn.held_reads.len() < 128
                && request.denials_at_start == self.turn.denials
                && (status == Some(TaskStatus::Running)
                    || status == Some(TaskStatus::NeedsYou) && self.core.store.waiting_for_approval(task)?)
                && resolve_read(path).as_ref() == Some(&target) {
                self.turn.held_reads.push_back(HeldRead { request, grant_id, invalid: false });
                return Ok(());
            }
            if self.approvals.is_empty() && status == Some(TaskStatus::Running)
                && request.denials_at_start == self.turn.denials && held.as_ref().is_none_or(|id| *id == grant_id)
                && self.turn.read_grants.authorize(path, &grant_id, resolve_read(path)) {
                self.send(json!({"id":request.id, "result":request.allow})).await?;
                self.turn.begin_read_witness(request.input["toolCallId"].as_str(), request.read_input, path, &grant_id);
                self.core.store.add_event(task, "repeat_read", &format!("許可範囲内の再読み込み · {path}"))?;
                self.core.emit_tasks();
                return Ok(());
            }
            if held.is_none_or(|id| id == grant_id) {
                self.turn.read_grants.forget(path);
                self.core.emit_tasks();
            }
        }
        let ApprovalRequest { id, tool, input, source, planned_reason, repeat_path, allow, deny, .. } = request;
        let (requester, task_id) = match self.kind {
            RunKind::Worker(id) => ("worker", Some(id)),
            RunKind::Agent(_) => ("agent", None),
            RunKind::Secretary => ("secretary", None),
        };
        let core = self.core.clone();
        let grants = self.turn.read_grants.clone();
        let grant_session = self.provider.session_id(&self.turn.session);
        let control = self.control.clone();
        self.approvals.spawn(async move {
            let generation = task_id.map(|_| control.generation());
            let decision = core.approvals.request_rpc(&core, requester, task_id, &tool, (source, input, planned_reason), generation).await;
            let allowed = decision.as_ref().is_ok_and(|d| d.allow)
                && task_id.is_none_or(|task| core.runs.accepts_worker(task, control.generation()));
            if let Some(path) = repeat_path {
                if allowed && decision.is_ok_and(|d| d.repeat_read) && let Some(resolved) = resolve_read(&path) {
                    grants.set_for_session(path, resolved, grant_session);
                    *control.reads.lock().unwrap() = Arc::downgrade(&grants);
                } else {
                    grants.forget(&path);
                }
                core.emit_tasks();
            }
            (id, if allowed { allow } else { deny }, !allowed)
        });
        Ok(())
    }

    fn notification(&mut self, method: &str, params: &Value) {
        if !self.prompting && method != "account/rateLimits/updated" {
            return;
        }
        if matches!(method, "turn/completed" | "turn/plan/updated" | "item/agentMessage/delta" | "item/started" | "item/completed") {
            if self.provider != AgentProvider::Codex || params["threadId"].as_str() != Some(&self.turn.session) {
                return;
            }
            let id = if method == "turn/completed" { &params["turn"]["id"] } else { &params["turnId"] };
            let Some(id) = id.as_str().filter(|s| !s.is_empty()) else { return };
            let Some(current) = &self.turn.codex_id else {
                self.turn.before_codex_start.push((method.into(), params.clone()));
                return;
            };
            if id != current { return; }
        }
        match method {
            "turn/plan/updated" => {
                self.emit(StreamEvent::WorkerPlan(crate::stream::worker_steps(&params["plan"], "step")));
            }
            "turn/completed" => self.turn.completed = params.get("turn").cloned(),
            "item/agentMessage/delta" => self.message_delta(&params["delta"]),
            "item/completed"
                if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") =>
            {
                self.turn.started_work = true;
                if let Some(text) = params.pointer("/item/text").and_then(Value::as_str) {
                    self.turn.partial = text.to_string();
                }
                self.complete_message();
            }
            "item/completed" if params["item"]["type"] == "commandExecution" => {
                let item = &params["item"];
                let overlapped_edit = item["id"].as_str()
                    .and_then(|id| self.turn.running_tools.remove(id)).unwrap_or_default();
                if let Some(command) = item["command"].as_str()
                    && matches!(item["status"].as_str(), Some("completed" | "failed")) {
                    self.emit(StreamEvent::CommandEnd {
                        overlapped_edit,
                        command: command.into(), cwd: crate::observed::directory(item),
                        exit_code: item["exitCode"].as_i64(), failed: item["status"] == "failed",
                    });
                }
            }
            "item/completed" if params["item"]["type"] == "fileChange" => {
                let item = &params["item"];
                if let Some(id) = item["id"].as_str() {
                    self.turn.file_changes.remove(id);
                }
                if item["status"] == "completed" && item["changes"].as_array().is_some_and(|v| !v.is_empty()) {
                    let event = self.turn.files_changed();
                    self.emit(event);
                }
            }
            "item/started" => {
                let item = &params["item"];
                let (name, input) = match item["type"].as_str() {
                    Some("mcpToolCall") => (
                        format!(
                            "mcp__{}__{}",
                            item["server"].as_str().unwrap_or("?"),
                            item["tool"].as_str().unwrap_or("?")
                        ),
                        item["arguments"].clone(),
                    ),
                    Some("commandExecution") => {
                        if let Some(id) = item["id"].as_str() {
                            self.turn.tool_started(id);
                        }
                        ("Bash".into(), item.clone())
                    }
                    Some("fileChange") => {
                        if let (Some(id), Some(changes)) =
                            (item["id"].as_str(), item.get("changes"))
                        {
                            self.turn
                                .file_changes
                                .insert(id.to_string(), changes.clone());
                        }
                        ("ファイルを変更".into(), item.clone())
                    }
                    _ => return,
                };
                self.turn.started_work = true;
                self.emit(StreamEvent::ToolUse {
                    id: item["id"].as_str().unwrap_or_default().into(),
                    name,
                    input,
                });
            }
            "account/rateLimits/updated" => {
                let primary = &params["rateLimits"]["primary"];
                if primary["windowDurationMins"].as_u64() == Some(300) {
                    self.emit(StreamEvent::RateLimit {
                        resets_at: primary["resetsAt"].as_i64(),
                        utilization: primary["usedPercent"].as_f64().map(|p| p / 100.0),
                    });
                }
            }
            "session/update" => {
                let update = &params["update"];
                if self.provider == AgentProvider::OpenCode {
                    self.turn.observe_acp_tool(params);
                }
                if params["sessionId"].as_str() == Some(&self.turn.session)
                    && update.pointer("/_meta/opencode~1child-session").is_none()
                    && let Some(event) = self.turn.acp_command(update) {
                    self.emit(event);
                }
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk")
                        if update.pointer("/_meta/opencode~1child-session").is_none() =>
                    {
                        self.message_delta(&update["content"]["text"]);
                    }
                    Some("plan") if params["sessionId"].as_str() == Some(&self.turn.session)
                        && update.pointer("/_meta/opencode~1child-session").is_none() => {
                        self.emit(StreamEvent::WorkerPlan(crate::stream::worker_steps(&update["entries"], "content")));
                    }
                    Some("tool_call") if params["sessionId"].as_str() == Some(&self.turn.session)
                        && update.pointer("/_meta/opencode~1child-session").is_none() => {
                        self.complete_message();
                        let title = update["title"].as_str().unwrap_or("OpenCode");
                        let name = title.strip_prefix("belph_").map_or_else(
                            || title.to_string(),
                            |tool| format!("mcp__belph__{tool}"),
                        );
                        self.emit(StreamEvent::ToolUse {
                            id: update["toolCallId"].as_str().unwrap_or_default().into(),
                            name,
                            input: update["rawInput"].clone(),
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        // コマンド結果や編集通知とは分離し、失敗・取消・同時完了も表示から外す。
        if matches!(self.kind, RunKind::Worker(_)) {
            let update = &params["update"];
            let finished = match method {
                "item/completed" if matches!(params["item"]["type"].as_str(),Some("commandExecution" | "fileChange" | "mcpToolCall"))
                    => params["item"]["id"].as_str(),
                "session/update" if params["sessionId"].as_str() == Some(&self.turn.session)
                    && update.pointer("/_meta/opencode~1child-session").is_none()
                    && matches!(update["sessionUpdate"].as_str(),Some("tool_call" | "tool_call_update"))
                    && matches!(update["status"].as_str(),Some("completed" | "failed" | "cancelled"))
                    => update["toolCallId"].as_str(),
                _ => None,
            };
            if let Some(id) = finished.filter(|s| !s.is_empty()) {
                use crate::stream::ToolOutcome;
                let (item, result) = if method == "session/update" {
                    (update, &update["rawOutput"])
                } else {
                    (&params["item"], &params["item"])
                };
                let code = result["exitCode"].as_i64().or_else(|| result["metadata"]["exit"].as_i64());
                let outcome = match item["status"].as_str() {
                    Some("cancelled" | "canceled" | "declined" | "interrupted") => ToolOutcome::Cancelled,
                    Some("failed") => ToolOutcome::Failed,
                    _ if code.is_some_and(|n| n != 0) || result["isError"] == true => ToolOutcome::Failed,
                    _ => ToolOutcome::Ended,
                };
                self.emit(StreamEvent::ToolFinished {id:id.into(), outcome});
            }
        }
    }

    fn message_delta(&mut self, value: &Value) {
        if let Some(text) = value.as_str() {
            self.turn.started_work = true;
            self.turn.partial.push_str(text);
            if self.kind == RunKind::Secretary {
                self.emit(StreamEvent::TextDelta { text: text.into() });
            }
        }
    }

    fn complete_message(&mut self) {
        let text = std::mem::take(&mut self.turn.partial);
        if !text.trim().is_empty() {
            self.turn.text.clone_from(&text);
            self.emit(StreamEvent::AssistantText { text });
        }
    }
}

fn opened_session_id(session: &Value, resume: Option<&str>, control: &RunControl) -> Result<String> {
    let id = session
        .pointer("/thread/id")
        .or_else(|| session.get("sessionId"))
        .and_then(Value::as_str)
        .or(resume)
        .filter(|id| !id.is_empty())
        .context("会話 ID を取得できません")?;
    // Init で保存先を変えたり、別の会話へ照合指示を送ったりする前に止める。
    if control.review.is_some() && resume != Some(id) {
        bail!("再開先が完了報告を差し戻した会話と異なるため、照合を中止しました");
    }
    Ok(id.to_owned())
}

fn provider_error(value: &str) -> Option<Value> {
    let start = value.find('{')?;
    serde_json::Deserializer::from_str(&value[start..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

fn provider_error_message(message: &str) -> String {
    provider_error(message)
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| message.to_string())
}

fn unavailable_codex_model(message: &str) -> bool {
    provider_error(message).is_some_and(|v| {
        v.pointer("/error/code").and_then(Value::as_str) == Some("model_not_found")
    }) || message.contains("model is not supported when using Codex with a ChatGPT account")
}

pub(crate) const OPENCODE_TEMPORARY_LIMIT: &str =
    "OpenCode のモデル提供元が現在利用を制限しています。時間をおいて再試行するか、設定で利用可能なモデルを選んでください。";

fn opencode_terminal_error(line: &str, rate_errors: &mut u8) -> Option<&'static str> {
    // 一部の ACP 版はモデル側の利用制限を stderr に記録したまま応答を返さない。
    if !line.contains("stream error") {
        return None;
    }
    if line.contains("Free usage limit reached") {
        return Some(
            "OpenCode の無料モデルの利用上限に達しました。OpenCode で利用可能なモデルを設定してください。",
        );
    }
    if line.contains("temporarily rate-limited upstream") {
        *rate_errors += 1;
        if *rate_errors >= 3 {
            return Some(OPENCODE_TEMPORARY_LIMIT);
        }
    }
    None
}

// 外部ディレクトリ要求は read でも kind=other。先行する親セッションの
// read 通知と照合できたときにだけ、既知の単一ファイル形式を受け入れる。
fn repeatable_read(call: &Value) -> Option<&str> {
    use std::path::{Component, Path};
    if call["kind"]!="other" || call["status"]!="pending"
        || call.as_object()?.keys().any(|key| !matches!(key.as_str(),
            "kind" | "status" | "title" | "toolCallId" | "locations" | "rawInput")) {
        return None;
    }
    let raw = call["rawInput"].as_object()?;
    let file = raw.get("filepath")?.as_str()?;
    let parent = raw.get("parentDir")?.as_str()?;
    let path = Path::new(file);
    if raw.len()!=2 || !path.is_absolute() || path.parent()? != Path::new(parent)
        || file.starts_with(['\\', '/']) && cfg!(windows)
        || file.chars().any(|c| c.is_control() || matches!(c, '*' | '?'))
        || path.components().any(|c| c==Component::ParentDir)
        || path.file_name()?.to_str()?.contains(':') {
        return None;
    }
    let locations = call["locations"].as_array()?;
    if locations.is_empty() || !locations.iter().all(|l| l["path"]==file || l["path"]==parent) { return None; }
    Some(file)
}

fn resolve_read(file: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(file);
    if !path.is_file() { return None; }
    path.canonicalize().ok()
}

// 表示用の位置比較ではリンクをたどらず、許可の条件にも使わない。
fn acp_input(call: &Value, cwd: &std::path::Path) -> Value {
    use std::path::{Component, Path};
    let mut input = call.clone();
    let Some(object) = input.as_object_mut() else { return input };
    object.remove("belphWorkspace");
    object.remove("belphRepeatRead");
    object.remove("belphApproval");
    let raw = &call["rawInput"];
    let mut paths = Vec::new();
    for key in ["filepath", "parentDir"] {
        if let Some(path) = raw.get(key) {
            paths.push(path);
        }
    }
    for key in ["directories", "patterns"] {
        if let Some(list) = raw.get(key) {
            match list.as_array() {
                Some(items) => paths.extend(items),
                None => paths.push(list),
            }
        }
    }
    if let Some(locations) = call["locations"].as_array() {
        paths.extend(locations.iter().map(|loc| &loc["path"]));
    }
    if paths.is_empty() {
        return input;
    }
    let mut unknown = false;
    let mut outside = false;
    for item in paths {
        let path = Path::new(item.as_str().unwrap_or_default());
        if !path.is_absolute() || [path, cwd].iter().any(|p| p.components().any(|c| c == Component::ParentDir)) {
            unknown = true;
        } else if !path.starts_with(cwd) {
            outside = true;
        }
    }
    let relation = if outside { "outside" } else if unknown { "unknown" } else { "inside" };
    object.insert("belphWorkspace".into(), json!({"cwd":cwd,"relation":relation}));
    input
}

fn permission_option<'a>(params: &'a Value, kind: &str) -> Option<&'a str> {
    params["options"]
        .as_array()?
        .iter()
        .find(|option| option["kind"] == kind)?["optionId"]
        .as_str()
}

fn provider_instructions(provider: AgentProvider, text: &str) -> String {
    let prefix = if provider == AgentProvider::OpenCode {
        "belph_"
    } else {
        "mcp__belph__"
    };
    format!(
        "{}\n\nBelph のツールは接続した MCP サーバー {prefix} の道具を使ってください。利用者に判断を求めるときは、タスクなら report で要対応として伝え、それ以外は返答に質問を書いてください。",
        text.replace("mcp__belph__", prefix)
    )
}

fn is_missing_session(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "no rollout found",
        "thread not found",
        "session not found",
        "notfounderror",
        "no conversation found",
    ]
    .iter()
    .any(|message| text.contains(message))
}

#[cfg(test)]
mod codex_test;

#[cfg(test)]
mod opencode_test;

#[cfg(test)]
mod parallel_read_test;

#[cfg(test)]
mod tests {
    use super::*;
    mod acp_followup;
    mod completed_feedback;
    use crate::models::{ChatRole, NewTask, SettingsPatch, Task, TaskStatus};
    use crate::{
        assistant, env::ClaudeEnv, events::RecordingSink, mcp, orchestrator, state::Core,
        store::Store,
    };

    #[test]
    fn completion_review_only_opens_the_requested_session() {
        let control = RunControl::for_review(runner::ReviewKind::Plan);
        let open = |response: Value| opened_session_id(&response, Some("orders"), &control);
        assert_eq!(open(json!({"thread":{"id":"orders"}})).unwrap(), "orders");
        assert_eq!(open(json!({"sessionId":"orders"})).unwrap(), "orders");
        assert_eq!(open(json!({})).unwrap(), "orders", "ACP は再開先の ID を省略できる");
        for response in [json!({"thread":{"id":"stock"}}), json!({"sessionId":"stock"})] {
            assert!(open(response.clone()).is_err(), "別の会話を照合先に選んだ {response}");
            assert!(opened_session_id(&response, None, &control).is_err());
            assert_eq!(opened_session_id(&response, None, &RunControl::new()).unwrap(), "stock");
        }
    }

    #[test]
    fn acp_marks_only_completed_edits_as_changes() {
        let mut turn = Turn::default();
        for status in ["cancelled", "failed", "completed"] {
            let start = json!({"sessionUpdate":"tool_call","kind":"edit","toolCallId":"change"});
            assert!(turn.acp_command(&start).is_none());
            let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"change","status":status});
            assert_eq!(turn.acp_command(&update), (status=="completed").then_some(StreamEvent::FilesChanged));
            assert!(turn.acp_command(&update).is_none());
        }
    }

    #[test]
    fn acp_parallel_edit_tracks_checks_even_when_input_arrives_late() {
        let mut turn = Turn::default();
        for status in ["completed", "failed", "cancelled"] {
            turn.acp_command(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute"}));
            turn.acp_command(&json!({"sessionUpdate":"tool_call","toolCallId":"b","kind":"edit","status":status}));
            let result = turn.acp_command(&json!({"sessionUpdate":"tool_call_update","toolCallId":"a",
                "rawInput":{"command":"pytest"},"rawOutput":{"exitCode":0},"status":"completed"}));
            assert!(matches!(result, Some(StreamEvent::CommandEnd { overlapped_edit, .. }) if overlapped_edit == (status == "completed")));
            assert!(turn.running_tools.is_empty());
        }
    }

    #[test]
    fn acp_command_retains_input_across_updates_until_completion() {
        let mut turn = Turn::default();
        let start = json!({"sessionUpdate":"tool_call","toolCallId":"a","rawInput":{"command":"go test ./..."}});
        assert!(turn.acp_command(&start).is_none());
        let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"a","rawInput":null,
            "status":"completed","rawOutput":{"metadata":{"exit":1}}});
        let event = turn.acp_command(&update).unwrap();
        assert!(matches!(event, StreamEvent::CommandEnd {exit_code:Some(1),command,..} if command=="go test ./..."));
        assert!(turn.acp_command(&update).is_none());
    }

    // テストバイナリ自身をスタブとして起動し、標準入出力を含めて検証する。
    #[test]
    fn denial_peer() {
        let Ok(provider) = std::env::var("BELPH_TEST_DENIAL_PEER") else { return };
        let acp = provider == "opencode";
        let read = || -> Value {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let start = read();
        if !acp {
            println!("\n{}", json!({"id":start["id"],"result":{"turn":{"id":"active"}}}));
        }
        for id in [41, 42] {
            let command = if id == 41 { "git push" } else { "git status" };
            let request = if acp {
                json!({"id":id,"method":"session/request_permission","params":{"sessionId":"books",
                    "toolCall":{"toolCallId":id.to_string(),"title":"Bash","rawInput":{"command":command}},
                    "options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}})
            } else {
                json!({"id":id,"method":"item/commandExecution/requestApproval","params":{"command":command}})
            };
            println!("\n{request}");
        }
        for _ in 0..2 {
            let reply = read();
            let denied = reply["id"] == 41;
            assert!(denied || reply["id"] == 42);
            if acp {
                assert_eq!(reply["result"]["outcome"]["optionId"], if denied { "no" } else { "yes" });
            } else {
                assert_eq!(reply["result"]["decision"], if denied { "decline" } else { "accept" });
            }
        }
        let steer = read();
        assert_eq!(steer["method"], if acp { "session/prompt" } else { "turn/steer" });
        let text = steer["params"][if acp { "prompt" } else { "input" }][0]["text"].as_str().unwrap();
        assert!(text.contains("git push") && text.ends_with("差分だけ確認"));
        assert!(!text.contains("reply_to_ids") && !text.contains("reply_progress"));
        assert_eq!(text.contains("received_instruction_id"), acp);
        if acp {
            println!("{}",json!({"id":steer["id"],"result":{"stopReason":"end_turn"}}));
            println!("{}",json!({"id":start["id"],"result":{"stopReason":"end_turn"}}));
        } else {
            println!("{}",json!({"id":steer["id"],"result":{"turnId":"active"}}));
            println!("{}",json!({"method":"turn/completed","params":{"threadId":"books","turn":{"id":"active","status":"completed"}}}));
        }
        assert_eq!(read()["method"], "release");
    }

    #[tokio::test]
    async fn rpc_denial_steers_after_both_decisions_without_waiting_for_report() {
        for provider in [AgentProvider::OpenCode, AgentProvider::Codex] {
            let (core, _) = crate::state::testing::core_with_sink();
            let id = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() }).unwrap().id;
            core.store.update_task(id, crate::models::TaskPatch {
                status: Some(TaskStatus::Running), session_id: Some(provider.session_id("books")), ..Default::default()
            }).unwrap();
            let spec = RunSpec {
                kind: RunKind::Worker(id), cwd: std::env::current_dir().unwrap(), session: SessionMode::Ephemeral,
                scope: mcp::McpScope::Task(id), name: None, append_system_prompt: None, prompt: None,
                model: None, stream_input: false, include_partial: false, can_ask: true,
            };
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact","agent_rpc::tests::denial_peer","--nocapture"]).env("BELPH_TEST_DENIAL_PEER",provider.command());
            let control = RunControl::new();
            core.runs.try_register_task(id, control.clone()).unwrap();
            let (mut rpc, _events) = start_rpc(&core, cmd, provider, &spec, control).unwrap();
            rpc.prompting = true;
            rpc.turn.session = "books".into();
            let answer = async {
                loop {
                    let pending = core.store.pending_approvals().unwrap();
                    if pending.len() == 2 {
                        let push = pending.iter().find(|a| a.summary.contains("git push")).unwrap();
                        let status = pending.iter().find(|a| a.summary.contains("git status")).unwrap();
                        core.approvals.decide(&core, &push.id, false, Some("差分だけ確認".into())).unwrap();
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        core.approvals.decide(&core, &status.id, true, None).unwrap();
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let run = async {
                if provider == AgentProvider::OpenCode { rpc.acp_prompt("books","確認").await }
                else { rpc.codex_turn("books","確認").await }
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(12), async { tokio::join!(run, answer) }).await.unwrap();
            result.unwrap();
            assert!(core.store.take_instructions(id).unwrap().is_empty());
            assert_eq!(core.store.list_events(id, 20).unwrap().iter().filter(|e| e.kind == "instruction").count(), 1);
            assert_eq!(core.store.awaiting_replies(id).unwrap(), 0);
            let row = core.store.task_effort().unwrap().remove(0);
            assert_eq!((row.decisions, row.replies), (2, 0));
            let event = core.store.display_events(id, 20).unwrap().into_iter().find(|e| e.is_approval_feedback).unwrap();
            assert_eq!(json!(core.board_cards().unwrap()[0])["sentFeedbackId"], event.id);
            assert_eq!(json!(event)["feedbackSent"], true);
            rpc.send(json!({"method": "release"})).await.unwrap();
        }
    }

    #[test]
    fn codex_steer_peer() {
        if std::env::var_os("BELPH_TEST_STEER_PEER").is_none() { return; }
        let read = || -> Value {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let start = read();
        if std::env::var("BELPH_TEST_STEER_PEER").as_deref() == Ok("late") {
            assert_eq!(start["method"], "turn/steer");
            let next = read();
            assert_eq!(next["method"], "release");
            println!("\n{}", json!({"id":start["id"],"result":{"turnId":"active"}}));
            return;
        }
        assert_eq!(start["method"], "turn/start");
        println!("\n{}", json!({"id":start["id"],"result":{"turn":{"id":"active"}}}));
        for (index, text) in ["在庫", "注文"].iter().enumerate() {
            let request = read();
            assert_eq!(request["method"], "turn/steer");
            assert_eq!(request["params"]["threadId"], "books");
            assert_eq!(request["params"]["expectedTurnId"], "active");
            assert!(request["params"]["input"][0]["text"].as_str().unwrap().ends_with(text));
            println!("{}", json!({"method":"turn/plan/updated","params":{"threadId":"books","turnId":"active",
                "plan":[{"step":"集計","status":"inProgress"}]}}));
            let reply = if index == 0 {
                json!({"id":request["id"],"result":{"turnId":"active"}})
            } else {
                json!({"id":request["id"],"error":{"code":-32602,"message":"turn ended"}})
            };
            println!("{reply}");
        }
        println!("{}", json!({"method":"turn/completed","params":{"threadId":"books","turn":{"id":"active","status":"completed"}}}));
    }

    #[tokio::test]
    async fn codex_late_receipt_restores_reply_wait_without_replaying_the_instruction() {
        let (core, _) = crate::state::testing::core_with_sink();
        let id = core.store.create_task(NewTask { title: "集計".into(), ..Default::default() }).unwrap().id;
        core.store.update_task(id, crate::models::TaskPatch {
            status: Some(TaskStatus::Running), session_id: Some("codex:books".into()), ..Default::default()
        }).unwrap();
        let spec = RunSpec {
            kind: RunKind::Worker(id), cwd: std::env::current_dir().unwrap(), session: SessionMode::Ephemeral,
            scope: mcp::McpScope::Task(id), name: None, append_system_prompt: None, prompt: None,
            model: None, stream_input: false, include_partial: false, can_ask: true,
        };
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact","agent_rpc::tests::codex_steer_peer","--nocapture"]).env("BELPH_TEST_STEER_PEER","late");
        let control = RunControl::new();
        core.runs.try_register_task(id, control.clone()).unwrap();
        let (mut rpc, _events) = start_rpc(&core, cmd, AgentProvider::Codex, &spec, control).unwrap();
        rpc.turn.session = "books".into();
        rpc.active_turn = Some("active".into());
        core.store.queue_instruction(id, "在庫").unwrap();
        rpc.send_steer().await.unwrap();
        rpc.steer.as_mut().unwrap().deadline = Some(tokio::time::Instant::now());
        assert!(rpc.next().await.unwrap().is_null());
        assert_eq!(core.board_cards().unwrap()[0].uncertain_instructions.len(), 1);
        rpc.send(json!({"method":"release"})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), rpc.next()).await.unwrap().unwrap();
        let card = &core.board_cards().unwrap()[0];
        assert!(card.uncertain_instructions.is_empty());
        assert_eq!(card.awaiting_replies, 1);
        assert!(core.store.take_instructions(id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn codex_steering_preserves_order_and_only_rejected_messages_reach_report() {
        let (core, _) = crate::state::testing::core_with_sink();
        let id = core.store.create_task(NewTask { title: "集計".into(), ..Default::default() }).unwrap().id;
        core.store.update_task(id, crate::models::TaskPatch {status: Some(TaskStatus::Running), ..Default::default()}).unwrap();
        let spec = RunSpec {
            kind: RunKind::Worker(id), cwd: std::env::current_dir().unwrap(), session: SessionMode::Ephemeral,
            scope: mcp::McpScope::Task(id), name: None, append_system_prompt: None, prompt: None,
            model: None, stream_input: false, include_partial: false, can_ask: true,
        };
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact","agent_rpc::tests::codex_steer_peer","--nocapture"]).env("BELPH_TEST_STEER_PEER","1");
        let control = RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        let (mut rpc, mut events) = start_rpc(&core, cmd, AgentProvider::Codex, &spec, control).unwrap();
        rpc.prompting = true;
        rpc.turn.session = "books".into();
        for text in ["在庫","注文"] {
            orchestrator::message_task(&core,id,text.into(),TaskStatus::Running,None, None).await.unwrap();
        }
        let result = tokio::time::timeout(Duration::from_secs(15),rpc.codex_turn("books","集計")).await.unwrap().unwrap();
        assert_eq!(result["id"], "active");
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::WorkerPlan(steps))) if steps.len() == 1));
        rpc.notification("item/completed", &json!({"threadId":"books","turnId":"active","item":{
            "type":"commandExecution","command":"cargo test","status":"failed","exitCode":101}}));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::WorkerPlan(_)))));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::CommandEnd {failed:true,exit_code:Some(101),..}))));
        rpc.notification("item/started", &json!({"threadId":"books","turnId":"active","item":{
            "id":"test","type":"commandExecution","command":"cargo test"}}));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::ToolUse {..}))));
        for (thread, status) in [("other","completed"), ("books","failed"), ("books","completed")] {
            rpc.notification("item/completed", &json!({"threadId":thread,"turnId":"active","item":{
                "type":"fileChange","changes":[{"path":"orders.rs"}],"status":status}}));
            assert_eq!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::FilesChanged))),
                thread == "books" && status == "completed");
        }
        rpc.notification("item/completed", &json!({"threadId":"books","turnId":"active","item":{
            "id":"test","type":"commandExecution","command":"cargo test","status":"completed","exitCode":0}}));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::CommandEnd {overlapped_edit:true,..}))));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::ToolFinished {id, outcome:crate::stream::ToolOutcome::Ended})) if id=="test"));
        for (status, code, expected) in [("cancelled",1,"tool_cancelled"),("failed",0,"tool_failed"),
                ("completed",1,"tool_failed"),("completed",0,"tool_end")] {
            let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"lookup","status":status,"rawOutput":{"metadata":{"exit":code}}});
            rpc.notification("session/update",&json!({"sessionId":"other","update":update}));
            assert!(events.try_recv().is_err());
            rpc.notification("session/update",&json!({"sessionId":"books","update":update}));
            assert!(matches!(events.try_recv(),Ok(RunMsg::Event(StreamEvent::ToolFinished {id,outcome})) if id=="lookup" && outcome.kind()==expected));
        }
        assert_eq!(core.store.take_instructions(id).unwrap(), ["注文"]);
        assert!(core.store.take_instructions(id).unwrap().is_empty());
        core.runs.unregister_task(id, run);
    }

    #[test]
    fn repeat_read_requires_a_single_consistent_file_and_a_live_read_call() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        std::fs::write(&file,"books").unwrap();
        let mut turn = Turn { session: "books".into(), ..Turn::default() };
        let request = json!({"kind":"other","status":"pending","toolCallId":"a","title":dir.path(),
            "rawInput":{"filepath":file,"parentDir":dir.path()},"locations":[{"path":file}]});
        assert_eq!(repeatable_read(&request),file.to_str());
        assert!(resolve_read(file.to_str().unwrap()).is_some());
        assert!(resolve_read(dir.path().to_str().unwrap()).is_none());
        for (field,value) in [("kind",json!("edit")),("locations",json!([{"path":"elsewhere"}])),
            ("_meta",json!({"opencode/child-session":"child"})),("status",json!("failed"))] {
            let mut bad = request.clone();
            bad[field] = value;
            assert!(repeatable_read(&bad).is_none());
        }
        let mut command = request.clone();
        command["rawInput"]["command"]=json!("test");
        assert!(repeatable_read(&command).is_none());
        let mut call = json!({"sessionId":"books","update":{
            "toolCallId":"a","kind":"read","title":"read","status":"pending","sessionUpdate":"tool_call"}});
        turn.observe_acp_tool(&call);
        assert!(turn.acp_pending.contains_key("a"));
        call["update"]["kind"]=json!("edit");
        turn.observe_acp_tool(&call);
        assert!(turn.take_acp_intent(&json!({"sessionId":"books","toolCall":request})).is_none());
        let mut forged = request;
        forged["belphRepeatRead"]=json!("forged");
        assert!(acp_input(&forged,dir.path()).get("belphRepeatRead").is_none());
    }

    fn acp_external_request(path: &std::path::Path, directory: bool) -> Value {
        let parent = if directory { path } else { path.parent().unwrap() };
        let mut locations = vec![json!({"path":path})];
        if !directory { locations.push(json!({"path":parent})); }
        json!({"sessionId":"books","toolCall":{"kind":"other","title":parent,"status":"pending","toolCallId":"a",
            "rawInput":{"filepath":path,"parentDir":parent},"locations":locations}})
    }

    fn acp_start(kind: &str, title: &str) -> Value {
        json!({"sessionId":"books","update":{"sessionUpdate":"tool_call","kind":kind,"title":title,
            "status":"pending","toolCallId":"a","rawInput":{},"locations":[]}})
    }

    #[test]
    fn acp_external_permission_matches_only_the_live_tool_before_or_after_input() {
        use OpenCodeIntent::*;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        for (kind, title, intent, folder, raw) in [
            ("read","read",Read,false,json!({"filePath":file,"offset":0,"limit":12})),
            ("read","read",Read,true,json!({"filePath":dir.path()})),
            ("edit","edit",Edit,false,json!({"filePath":file,"oldString":"1","newString":"2","replaceAll":true})),
            ("edit","write",Write,false,json!({"filePath":file,"content":"冊数"})),
            ("search","glob",Glob,true,json!({"path":dir.path(),"pattern":"*.txt"})),
            ("search","grep",Grep,true,json!({"path":dir.path(),"pattern":"冊数","include":"*.txt"})),
            ("search","grep",Grep,false,json!({"path":file,"pattern":"冊数"})),
        ] {
            let path = if folder { dir.path() } else { &file };
            let request = acp_external_request(path, folder);
            for early in [false,true] {
                let mut turn = Turn { session:"books".into(), ..Turn::default() };
                let mut notice = acp_start(kind,title);
                turn.observe_acp_tool(&notice);
                notice["update"]["sessionUpdate"] = json!("tool_call_update");
                notice["update"]["status"] = json!("in_progress");
                notice["update"]["rawInput"] = raw.clone();
                notice["update"]["locations"] = json!([{"path":path}]);
                if early { turn.observe_acp_tool(&notice); }
                assert_eq!(turn.take_acp_intent(&request),Some(intent),"{title} early={early}");
                if folder { assert!(repeatable_read(&request["toolCall"]).is_none()); }
                turn.observe_acp_tool(&notice);
                turn.observe_acp_tool(&acp_start("read","read"));
                assert!(turn.take_acp_intent(&request).is_none());
            }
        }
    }

    #[test]
    fn acp_parallel_read_and_write_of_the_same_file_use_their_own_ids() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        let mut turn = Turn { session:"books".into(), ..Turn::default() };
        let mut write = acp_start("edit","write");
        write["update"]["toolCallId"] = json!("b");
        turn.observe_acp_tool(&acp_start("read","read"));
        turn.observe_acp_tool(&write);
        let mut permission = acp_external_request(&file,false);
        permission["toolCall"]["toolCallId"] = json!("b");
        assert_eq!(turn.take_acp_intent(&permission),Some(OpenCodeIntent::Write));
        permission["toolCall"]["toolCallId"] = json!("a");
        assert_eq!(turn.take_acp_intent(&permission),Some(OpenCodeIntent::Read));
    }

    #[test]
    fn acp_conflicting_progress_or_reused_id_never_recovers_a_pending_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        let other = dir.path().join("orders.txt");
        let request = acp_external_request(&file,false);
        let start = acp_start("read","read");
        let progress = json!({"sessionId":"books","update":{"toolCallId":"a","kind":"read","title":"read",
            "sessionUpdate":"tool_call_update","status":"in_progress","rawInput":{"filePath":file}}});
        for (field,value) in [
            ("kind",json!("edit")), ("kind",Value::Null), ("title",json!("write")),
            ("status",json!("failed")), ("status",json!("completed")), ("status",json!("cancelled")),
            ("status",json!("unknown")), ("_meta",json!({"opencode/child-session":"child"})),
            ("rawInput",json!({"filePath":other})), ("locations",json!([{"path":other}])),
            ("rawInput",json!({"filePath":file,"command":"pwd"})), ("rawInput",json!({"filePath":file,"content":"x"})),
            ("rawInput",json!({"filePath":file,"limit":"1"})), ("rawInput",Value::Null),
            ("belphApproval",json!({"intent":"read"})),
        ] {
            let mut turn = Turn { session:"books".into(), ..Turn::default() };
            turn.observe_acp_tool(&start);
            turn.observe_acp_tool(&progress);
            let mut conflict = progress.clone();
            conflict["update"][field] = value;
            turn.observe_acp_tool(&conflict);
            assert!(turn.acp_pending.is_empty(),"{conflict}");
            turn.observe_acp_tool(&progress);
            turn.observe_acp_tool(&start);
            assert!(turn.take_acp_intent(&request).is_none(),"{conflict}");
        }
        let mut turn = Turn { session:"books".into(), ..Turn::default() };
        turn.observe_acp_tool(&start);
        turn.observe_acp_tool(&progress);
        assert!(turn.take_acp_intent(&acp_external_request(&other,false)).is_none());
        assert!(turn.take_acp_intent(&request).is_none());
    }

    #[test]
    fn acp_external_permission_rejects_unknown_child_stale_or_forged_calls() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        let request = acp_external_request(&file,false);
        let start = acp_start("read","read");
        let matches = |update:&Value, permission:&Value| {
            let mut turn = Turn { session:"books".into(), ..Turn::default() };
            turn.observe_acp_tool(update);
            turn.take_acp_intent(permission)
        };
        for (key,value) in [
            ("sessionId",json!("other")), ("_meta",json!({"opencode/child-session":"child"})),
        ] {
            let mut notice = start.clone();
            notice[key] = value.clone();
            assert!(matches(&notice,&request).is_none());
            let mut permission = request.clone();
            permission[key] = value;
            assert!(matches(&start,&permission).is_none());
        }
        for (key,value) in [
            ("toolCallId",json!("b")), ("kind",json!("edit")), ("title",json!("Read")), ("status",json!("completed")),
            ("_meta",json!({"opencode/child-session":"child"})), ("rawInput",json!({"command":"pwd"})),
            ("rawInput",json!({"filePath":dir.path().join("prices.txt")})),
        ] {
            let mut notice = start.clone();
            notice["update"][key] = value;
            assert!(matches(&notice,&request).is_none(),"{notice}");
        }
        for (key,value) in [
            ("_meta",json!({})), ("kind",json!("read")), ("title",json!("read")), ("status",json!("completed")),
            ("belphApproval",json!({"intent":"read"})), ("belphRepeatRead",json!(file)),
            ("locations",json!([{"path":file},{"path":file}])), ("locations",json!([{"path":dir.path()}])),
            ("locations",json!([{"path":file,"command":"pwd"}])),
            ("rawInput",json!({"filepath":file,"parentDir":dir.path(),"command":"pwd"})),
        ] {
            let mut permission = request.clone();
            permission["toolCall"][key] = value;
            assert!(matches(&start,&permission).is_none(),"{permission}");
        }
        let folder = acp_external_request(dir.path(),true);
        assert!(matches(&acp_start("edit","edit"),&folder).is_none());
        assert!(matches(&acp_start("edit","write"),&folder).is_none());
        assert!(matches(&acp_start("search","glob"),&request).is_none());
        let mut turn = Turn { session:"books".into(), ..Turn::default() };
        turn.observe_acp_tool(&start);
        let mut next = Turn { session:turn.session, ..Turn::default() };
        assert!(next.take_acp_intent(&request).is_none());
        next.observe_acp_tool(&start);
        assert!(next.take_acp_intent(&request).is_none());
    }

    #[test]
    fn acp_compares_all_reported_paths_with_the_launch_directory_without_opening_them() {
        let root = std::env::current_dir().unwrap();
        let cwd = root.join("books");
        let book = cwd.join("orders.csv");
        let sibling = root.join("books-old");
        let call = json!({"rawInput":{"filepath": book,"parentDir": cwd}});
        assert_eq!(acp_input(&call, &cwd)["belphWorkspace"]["relation"], "inside");
        for raw in [
            json!({"filepath": book,"parentDir": sibling}),
            json!({"directories":[cwd,sibling],"command":"list"}),
            json!({"directories":[cwd],"patterns":[sibling.join("*")],"command":"list"}),
        ] {
            let input = acp_input(&json!({"rawInput":raw,"belphWorkspace":{"relation":"inside"}}), &cwd);
            assert_eq!(input["belphWorkspace"]["relation"], "outside");
            assert_eq!(input["rawInput"], raw);
        }
        for path in [std::path::PathBuf::from("orders.csv"), cwd.join("../orders.csv")] {
            let input = acp_input(&json!({"locations":[{"path":path}]}), &cwd);
            assert_eq!(input["belphWorkspace"]["relation"], "unknown");
        }
        assert!(acp_input(&json!({"belphWorkspace":{"relation":"inside"}}), &cwd)["belphWorkspace"].is_null());
    }

    #[test]
    fn codex_keeps_a_listed_model_and_replaces_an_unavailable_model_with_the_catalog_default() {
        let catalog = json!({"data": [
            {"model": "example-hidden", "isDefault": true, "hidden": true},
            {"model": "example-configured", "isDefault": false},
            {"model": "example-default", "isDefault": true}
        ]});
        let available = CodexModels::from_catalog(Some("example-configured"), &catalog);
        assert_eq!(available.selected.as_deref(), Some("example-configured"));
        assert_eq!(available.fallback.as_deref(), Some("example-default"));
        let unavailable = CodexModels::from_catalog(Some("example-unavailable"), &catalog);
        assert_eq!(unavailable.selected.as_deref(), Some("example-default"));
        assert_eq!(unavailable.fallback, None);
    }

    #[test]
    fn codex_retries_model_rejections_and_displays_the_provider_message() {
        let unavailable = r#"unexpected status 400: {"error":{"message":"This model is unavailable.","code":"model_not_found"}}"#;
        assert!(unavailable_codex_model(unavailable));
        assert_eq!(
            provider_error_message(unavailable),
            "This model is unavailable."
        );
        let denied = r#"{"error":{"message":"Login required.","code":"invalid_api_key"}}"#;
        assert!(!unavailable_codex_model(denied));
        assert_eq!(provider_error_message(denied), "Login required.");
    }

    #[test]
    fn opencode_uses_the_first_available_recent_model_instead_of_the_saved_session_model() {
        let session = json!({"configOptions": [{"id":"model", "currentValue":"public/old", "options":[
            {"name":"Public", "options":[{"value":"public/old"}]},
            {"name":"Local", "options":[{"value":"local/selected"}]}
        ]}]});
        let recents = ["public/retired".to_string(), "local/selected".to_string()];
        let models = OpenCodeModels::from_session(&session, None, true);
        assert_eq!(models.current.as_deref(), Some("public/old"));
        assert_eq!(
            models.preferred(recents.clone()).as_deref(),
            Some("local/selected")
        );
        let configured = OpenCodeModels::from_session(&session, Some("public/old".into()), true);
        assert_eq!(configured.preferred(recents).as_deref(), Some("public/old"));
    }

    #[test]
    fn opencode_free_limit_finishes_a_stalled_acp_turn() {
        let line = r#"level=ERROR message="stream error" error.error="AI_APICallError: Free usage limit reached.""#;
        let mut rate_errors = 0;
        let free = opencode_terminal_error(line, &mut rate_errors).unwrap();
        assert!(!crate::orchestrator::provider_throttled(free));
        assert!(!crate::orchestrator::is_transient(free));
        assert!(opencode_terminal_error("Free usage limit reached", &mut rate_errors).is_none());
        let retry = r#"message="stream error" error.error="This model is temporarily rate-limited upstream.""#;
        assert!(opencode_terminal_error(retry, &mut rate_errors).is_none());
        assert!(opencode_terminal_error(retry, &mut rate_errors).is_none());
        let limit = opencode_terminal_error(retry, &mut rate_errors).unwrap();
        assert!(crate::orchestrator::provider_throttled(limit));
        assert!(crate::orchestrator::is_transient(limit));
        assert!(!crate::orchestrator::provider_throttled(&format!("billing: {limit}")));
    }

    async fn wait_until_idle(core: &SharedCore, task_id: Option<i64>) {
        tokio::time::timeout(Duration::from_secs(150), async {
            while task_id.map_or_else(
                || core.secretary.is_busy(),
                |id| core.runs.is_task_running(id),
            ) {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("エージェントの応答がタイムアウトしました");
    }

    async fn live_round_trip(provider: AgentProvider) {
        let _ = env_logger::try_init();
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(
            Store::open_in_memory().unwrap(),
            Arc::new(RecordingSink::default()),
            ClaudeEnv::resolve(),
            dir.path().to_owned(),
        );
        let workspace = core.workspace_dir();
        std::fs::create_dir_all(&workspace).unwrap();
        core.store
            .update_settings(SettingsPatch {
                agent_provider: Some(provider),
                open_code_model: std::env::var("BELPH_E2E_OPENCODE_MODEL").ok(),
                onboarding_done: Some(true),
                autopilot: Some(false),
                default_cwd: Some(workspace.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        mcp::serve(core.clone()).await.unwrap();

        assistant::send(&core, "MCP の create_task を使い、「動作確認用」という人が担当するチケットを1件作ってください。着手はせず、保存できたら返事に BELPH_CHAT_OK と書いてください。".into()).await.unwrap();
        wait_until_idle(&core, None).await;
        let chat = core.store.list_chat(20).unwrap();
        assert!(
            chat.iter()
                .any(|m| m.role == ChatRole::Assistant && m.text.contains("BELPH_CHAT_OK")),
            "{chat:?}"
        );
        eprintln!("[{}] チャットと MCP チケット作成を確認", provider.label());
        assert!(
            core.store
                .list_tasks(None, true)
                .unwrap()
                .iter()
                .any(|t| t.title == "動作確認用"),
            "MCP でチケットを作成できませんでした"
        );

        let task = core.store.create_task(NewTask {
            title: "確認用ファイルを作る".into(),
            detail: "最初はファイルを作らず、report の needs_you で『内容は何ですか』と質問してください。返事を受けたら、現在の作業ディレクトリの belph-check.txt にその内容だけを書き、report の done で完了を報告してください。".into(),
            plan: Some(Vec::new()), ..Default::default()
        }).unwrap();
        let load = || -> Task { core.store.get_task(task.id).unwrap().unwrap() };
        orchestrator::start_task(&core, task.id, None)
            .await
            .unwrap();
        wait_until_idle(&core, Some(task.id)).await;
        let question = load();
        assert_eq!(question.status, TaskStatus::NeedsYou, "{question:?}");
        assert!(
            question
                .needs
                .as_deref()
                .is_some_and(|n| n.contains("内容")),
            "{question:?}"
        );
        eprintln!("[{}] 実行役が質問して待機", provider.label());
        assert!(
            question
                .session_id
                .as_deref()
                .and_then(|id| provider.native_session_id(id))
                .is_some()
        );

        orchestrator::reply_to_task(&core, task.id, "BELPH_FILE_OK".into())
            .await
            .unwrap();
        wait_until_idle(&core, Some(task.id)).await;
        let done = load();
        assert_eq!(done.status, TaskStatus::Done, "{done:?}");
        assert_eq!(question.session_id, done.session_id);
        assert_eq!(
            std::fs::read_to_string(workspace.join("belph-check.txt"))
                .unwrap()
                .trim(),
            "BELPH_FILE_OK"
        );
        eprintln!("[{}] 同じ会話で再開して完了を確認", provider.label());
        runner::kill_all_process_groups();
    }

    #[tokio::test]
    #[ignore = "認証済みの Codex CLI とモデル使用枠が必要"]
    async fn live_codex_round_trip() {
        live_round_trip(AgentProvider::Codex).await;
    }

    #[tokio::test]
    #[ignore = "モデル設定済みの OpenCode CLI とモデル使用枠が必要"]
    async fn live_opencode_round_trip() {
        live_round_trip(AgentProvider::OpenCode).await;
    }

    #[tokio::test]
    #[ignore = "モデル設定済みの OpenCode CLI とモデル使用枠が必要"]
    async fn live_opencode_answers_through_belph_chat() {
        let _ = env_logger::try_init();
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(
            Store::open_in_memory().unwrap(),
            Arc::new(RecordingSink::default()),
            ClaudeEnv::resolve(),
            dir.path().to_owned(),
        );
        std::fs::create_dir_all(core.workspace_dir()).unwrap();
        core.store
            .update_settings(SettingsPatch {
                agent_provider: Some(AgentProvider::OpenCode),
                open_code_model: std::env::var("BELPH_E2E_OPENCODE_MODEL").ok(),
                onboarding_done: Some(true),
                autopilot: Some(false),
                ..Default::default()
            })
            .unwrap();
        mcp::serve(core.clone()).await.unwrap();
        let check = crate::startup_agent::check_model(&core, AgentProvider::OpenCode).await;
        eprintln!("OpenCode の応答確認: {check:?}");
        assistant::send(
            &core,
            "Reply with exactly BELPH_READY. Do not use any tools.".into(),
        )
        .await
        .unwrap();
        wait_until_idle(&core, None).await;
        let chat = core.store.list_chat(10).unwrap();
        runner::kill_all_process_groups();
        assert!(check.is_ok(), "OpenCode の応答確認に失敗: {check:?}");
        assert!(
            chat.iter()
                .any(|m| m.role == ChatRole::Assistant && m.text.contains("BELPH_READY")),
            "{chat:?}"
        );
    }
}

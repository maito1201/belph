//! Codex App Server と OpenCode ACP の標準入出力を Belph の実行イベントに変換する。

use crate::agent_models::{self, AgentModel};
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
    // タイムアウト後も同じターンの間だけ、返ってきた Codex の受理応答を照合する。
    late_steer: Option<Steer>,
    // report で返答まで届き、ACP の終了応答だけが残る prompt。
    answered_prompts: HashSet<u64>,
    pending_reads: HashSet<String>,
    read_grants: Arc<runner::ReadGrants>,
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

impl Turn {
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
        if update["sessionUpdate"] == "tool_call" {
            self.pending_reads.remove(id);
            if update["kind"]=="read" && update["title"]=="read" && update["status"]=="pending"
                && self.pending_reads.len() < 128 {
                self.pending_reads.insert(id.into());
            }
        } else if update["kind"].as_str().is_some_and(|kind| kind != "read")
            || matches!(update["status"].as_str(), Some("completed" | "failed" | "cancelled")) {
            self.pending_reads.remove(id);
        }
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
    request: u64,
    turn: String,
    deadline: Option<tokio::time::Instant>,
}

impl Steer {
    fn receipt(&self, provider: AgentProvider, message: &Value) -> Option<bool> {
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
        let id = session
            .pointer("/thread/id")
            .or_else(|| session.get("sessionId"))
            .and_then(Value::as_str)
            .or(resume.map(String::as_str))
            .filter(|id| !id.is_empty())
            .context("会話 ID を取得できません")?
            .to_string();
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
        if matches!(self.kind, RunKind::Worker(_)) {
            self.active_turn = started.pointer("/turn/id").and_then(Value::as_str)
                .filter(|id| !id.is_empty()).map(str::to_string);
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
        let Some((event, text)) = self.core.store.claim_steer(*task, &session)? else { return Ok(()) };
        if let Some(previous) = self.steer.take() {
            self.turn.answered_prompts.insert(previous.request);
        }
        self.core.emit_tasks();
        self.next_id += 1;
        let request = self.next_id;
        self.steer = Some(Steer {
            task: *task, event, request, turn: turn.clone(),
            deadline: (self.provider == AgentProvider::Codex)
                .then(|| tokio::time::Instant::now() + Duration::from_secs(10)),
        });
        if self.provider == AgentProvider::OpenCode {
            let content = format!("利用者の追加指示です。次の report で received_instruction_id に {event} を指定し、reply_to_ids に [{event}] を指定してください。途中経過や対応方針は running の reply_progress に、最終回答・反映結果は reply に書いてください。\n{text}");
            return self.send(json!({"method":"session/prompt","id":request,"params":{
                "sessionId":self.turn.session,"prompt":[{"type":"text","text":content}]
            }})).await;
        }
        self.send(json!({"method":"turn/steer", "id":request, "params":{
            "threadId":self.turn.session, "expectedTurnId":turn,
            "input":[{"type":"text","text":format!("利用者からの追加指示です。report の reply_to_ids に [{event}] を指定してください。途中経過や対応方針は running の reply_progress に、最終回答・反映結果は reply に書いてください。\n{text}")}]
        }})).await
    }

    fn finish_steer(&mut self, receipt: Option<bool>) -> Result<()> {
        if let Some(sent) = self.steer.take() {
            self.core.store.finish_steer(sent.task, sent.event, receipt)?;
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
        let primary = self.call("session/prompt",
            json!({"sessionId": id, "prompt": [{"type": "text", "text": content}]})).await;
        self.active_turn = None;
        let result = primary?;
        // 同じ会話の複数の prompt は終了時に順不同で応答する。先に元の応答が
        // 来ても、追加分の応答を読み取るまではプロセスを片付けない。
        let until = tokio::time::Instant::now() + Duration::from_secs(30);
        if let Some(sent) = &mut self.steer {
            sent.deadline = Some(until);
            while self.steer.is_some() {
                self.next().await?;
            }
        }
        while !self.turn.answered_prompts.is_empty() {
            match tokio::time::timeout_at(until, self.next()).await {
                Ok(result) => { result?; }
                Err(_) => break,
            }
        }
        self.turn.answered_prompts.clear();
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
            let deadline = self.steer.as_ref().and_then(|s| s.deadline);
            tokio::select! {
                _ = self.control.instruction.notified(), if self.active_turn.is_some() && self.approvals.is_empty() => {
                    self.send_steer().await?;
                }
                _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                    if self.provider == AgentProvider::Codex {
                        self.turn.late_steer = self.steer.clone();
                    }
                    self.finish_steer(None)?;
                    return Ok(Value::Null);
                }
                reply = self.approvals.join_next(), if !self.approvals.is_empty() => {
                    if let Some(Ok((id, result, denied))) = reply {
                        self.turn.denials += usize::from(denied);
                        self.send(json!({"id": id, "result": result})).await?;
                        // 判断応答を先に書く。並行承認では最後の許可で running に戻った時にも却下理由を拾う。
                        if self.approvals.is_empty() && self.active_turn.is_some() {
                            self.send_steer().await?;
                        }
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
                                && self.core.store.confirm_steer_receipt(sent.task, sent.event, &self.provider.session_id(&self.turn.session))? {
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
        let mut repeat_path = None;
        let (tool, input, allow, deny) = match method {
            "item/commandExecution/requestApproval" if params["command"].is_string() && params["networkApprovalContext"].is_null() =>
                ("Bash", params.clone(), json!({"decision":"accept"}), json!({"decision":"decline"})),
            "item/commandExecution/requestApproval" => {
                let tool = params.pointer("/networkApprovalContext/host").and_then(Value::as_str).unwrap_or("Codex");
                (tool, params.clone(), json!({"decision":"accept"}), json!({"decision":"decline"}))
            }
            "item/fileChange/requestApproval" => {
                let mut input = params.clone();
                if let Some(changes) = params["itemId"].as_str().and_then(|id| self.turn.file_changes.remove(id)) {
                    input["file_path"] = changes.pointer("/0/path").cloned().unwrap_or(Value::Null);
                    input["changes"] = changes;
                }
                ("Edit", input, json!({"decision":"accept"}), json!({"decision":"decline"}))
            }
            "item/permissions/requestApproval" => ("Codex", params.clone(),
                json!({"permissions":params["permissions"], "scope":"turn"}), json!({"permissions":{}, "scope":"turn"})),
            "session/request_permission" => {
                let call = &params["toolCall"];
                let tool = call["title"].as_str().unwrap_or("OpenCode");
                let cancelled = json!({"outcome":{"outcome":"cancelled"}});
                let Some(once) = permission_option(params, "allow_once") else {
                    return self.send(json!({"id":id, "result":cancelled})).await;
                };
                let allow = json!({"outcome":{"outcome":"selected", "optionId":once}});
                let deny = permission_option(params, "reject_once").map_or(cancelled, |reject| json!({"outcome":{"outcome":"selected", "optionId":reject}}));
                let mut input = acp_input(call, &self.cwd);
                if self.can_ask && self.provider == AgentProvider::OpenCode && self.prompting
                    && let RunKind::Worker(task) = self.kind
                    && !self.turn.session.is_empty() && params["sessionId"].as_str() == Some(&self.turn.session)
                    && params.get("_meta").is_none()
                    && let Some(call_id) = call["toolCallId"].as_str()
                    && self.turn.pending_reads.remove(call_id)
                    && let Some(path) = repeatable_read(call)
                {
                    if self.turn.read_grants.contains(path) {
                        if self.core.runs.accepts_worker(task, self.control.generation())
                            && self.core.store.get_task(task)?.is_some_and(|t| t.status == crate::models::TaskStatus::Running
                                && t.executor == crate::models::Executor::Background
                                && t.session_id.as_deref().and_then(|s| s.strip_prefix("opencode:")) == Some(&self.turn.session))
                            && self.turn.read_grants.authorize(path, resolve_read(path))
                        {
                            self.send(json!({"id":id, "result":allow})).await?;
                            self.core.store.add_event(task, "repeat_read", &format!("許可範囲内の再読み込み · {path}"))?;
                            self.core.emit_tasks();
                            return Ok(());
                        }
                        self.turn.read_grants.forget(path);
                        self.core.emit_tasks();
                    }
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
        let (requester, task_id) = match self.kind {
            RunKind::Worker(id) => ("worker", Some(id)),
            RunKind::Agent(_) => ("agent", None),
            RunKind::Secretary => ("secretary", None),
        };
        let core = self.core.clone();
        let id = id.clone();
        let tool = tool.to_string();
        let grants = self.turn.read_grants.clone();
        let control = self.control.clone();
        self.approvals.spawn(async move {
            let generation = task_id.map(|_| control.generation());
            let decision = core.approvals.request_rpc(&core, requester, task_id, &tool, input, generation).await;
            let allowed = decision.as_ref().is_ok_and(|d| d.allow)
                && task_id.is_none_or(|task| core.runs.accepts_worker(task, control.generation()));
            if let Some(path) = repeat_path {
                if allowed && decision.is_ok_and(|d| d.repeat_read) && let Some(resolved) = resolve_read(&path) {
                    grants.set(path, resolved);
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
        match method {
            "turn/plan/updated" if params["threadId"].as_str() == Some(&self.turn.session) => {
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
            "item/completed" if params["threadId"].as_str() == Some(&self.turn.session)
                && params["item"]["type"] == "commandExecution" => {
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
            "item/completed" if params["threadId"].as_str() == Some(&self.turn.session)
                && params["item"]["type"] == "fileChange" => {
                let item = &params["item"];
                if let Some(id) = item["id"].as_str() {
                    self.turn.file_changes.remove(id);
                }
                if item["status"] == "completed" && item["changes"].as_array().is_some_and(|v| !v.is_empty()) {
                    let event = self.turn.files_changed();
                    self.emit(event);
                }
            }
            "item/started" if params["threadId"].as_str() == Some(&self.turn.session) => {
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
                        if params["threadId"].as_str() == Some(&self.turn.session)
                            && let Some(id) = item["id"].as_str() {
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
                "item/completed" if params["threadId"].as_str() == Some(&self.turn.session)
                    && matches!(params["item"]["type"].as_str(),Some("commandExecution" | "fileChange" | "mcpToolCall"))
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
            return Some(
                "OpenCode のモデル提供元が現在利用を制限しています。時間をおいて再試行するか、設定で利用可能なモデルを選んでください。",
            );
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
    let raw = &call["rawInput"];
    let mut paths = Vec::new();
    for key in ["filepath", "parentDir"] {
        if let Some(path) = raw.get(key) {
            paths.push(path);
        }
    }
    if let Some(dirs) = raw.get("directories") {
        match dirs.as_array() {
            Some(items) => paths.extend(items),
            None => paths.push(dirs),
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
mod tests {
    use super::*;
    use crate::models::{ChatRole, NewTask, SettingsPatch, Task, TaskStatus};
    use crate::{
        assistant, env::ClaudeEnv, events::RecordingSink, mcp, orchestrator, state::Core,
        store::Store,
    };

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
        if acp {
            println!("{}",json!({"id":steer["id"],"result":{"stopReason":"end_turn"}}));
            println!("{}",json!({"id":start["id"],"result":{"stopReason":"end_turn"}}));
        } else {
            println!("{}",json!({"id":steer["id"],"result":{"turnId":"active"}}));
            println!("{}",json!({"method":"turn/completed","params":{"turn":{"id":"active","status":"completed"}}}));
        }
    }

    #[tokio::test]
    async fn rpc_denial_steers_after_both_decisions_without_waiting_for_report() {
        for provider in [AgentProvider::OpenCode, AgentProvider::Codex] {
            let (core, _) = crate::state::testing::core_with_sink();
            let id = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() }).unwrap().id;
            core.store.update_task(id, crate::models::TaskPatch {status: Some(TaskStatus::Running), ..Default::default()}).unwrap();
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
            println!("{}", json!({"method":"turn/plan/updated","params":{"threadId":"books",
                "plan":[{"step":"集計","status":"inProgress"}]}}));
            let reply = if index == 0 {
                json!({"id":request["id"],"result":{"turnId":"active"}})
            } else {
                json!({"id":request["id"],"error":{"code":-32602,"message":"turn ended"}})
            };
            println!("{reply}");
        }
        println!("{}", json!({"method":"turn/completed","params":{"turn":{"id":"active","status":"completed"}}}));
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
        rpc.notification("item/completed", &json!({"threadId":"books","item":{
            "type":"commandExecution","command":"cargo test","status":"failed","exitCode":101}}));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::WorkerPlan(_)))));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::CommandEnd {failed:true,exit_code:Some(101),..}))));
        rpc.notification("item/started", &json!({"threadId":"books","item":{
            "id":"test","type":"commandExecution","command":"cargo test"}}));
        assert!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::ToolUse {..}))));
        for (thread, status) in [("other","completed"), ("books","failed"), ("books","completed")] {
            rpc.notification("item/completed", &json!({"threadId":thread,"item":{
                "type":"fileChange","changes":[{"path":"orders.rs"}],"status":status}}));
            assert_eq!(matches!(events.try_recv(), Ok(RunMsg::Event(StreamEvent::FilesChanged))),
                thread == "books" && status == "completed");
        }
        rpc.notification("item/completed", &json!({"threadId":"books","item":{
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
        let mut turn = Turn::default();
        let request = json!({"kind":"other","status":"pending","toolCallId":"a",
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
        let mut call = json!({"toolCallId":"a","kind":"read","title":"read","status":"pending","sessionUpdate":"tool_call"});
        turn.acp_command(&call);
        assert!(turn.pending_reads.contains("a"));
        call["kind"]=json!("edit");
        turn.acp_command(&call);
        assert!(!turn.pending_reads.contains("a"));
        let mut forged = request;
        forged["belphRepeatRead"]=json!("forged");
        assert!(acp_input(&forged,dir.path()).get("belphRepeatRead").is_none());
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
        assert!(opencode_terminal_error(line, &mut rate_errors).is_some());
        assert!(opencode_terminal_error("Free usage limit reached", &mut rate_errors).is_none());
        let retry = r#"message="stream error" error.error="This model is temporarily rate-limited upstream.""#;
        assert!(opencode_terminal_error(retry, &mut rate_errors).is_none());
        assert!(opencode_terminal_error(retry, &mut rate_errors).is_none());
        assert!(opencode_terminal_error(retry, &mut rate_errors).is_some());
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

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
    let process = runner::spawn_process(cmd, provider, spec, true, control)?;
    let (tx, rx) = mpsc::unbounded_channel();
    let rpc = Rpc {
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
    text: String,
    partial: String,
    denials: usize,
    completed: Option<Value>,
    file_changes: HashMap<String, Value>,
    started_work: bool,
    opencode_rate_errors: u8,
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

struct Rpc {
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
        let cwd = std::path::absolute(&spec.cwd)?;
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
        let mut params = json!({"threadId": id, "input": [{"type": "text", "text": text}]});
        if let Some(model) = &self.codex_models.selected {
            params["model"] = json!(model);
        }
        self.call("turn/start", params).await?;
        loop {
            if let Some(turn) = self.turn.completed.take() {
                return Ok(turn);
            }
            self.next().await?;
        }
    }

    async fn prompt(&mut self, id: &str, text: &str, instructions: Option<&str>) -> Result<()> {
        self.sync_opencode_model(id).await?;
        self.turn = Turn::default();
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
                    self.turn = Turn::default();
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
                self.call(
                    "session/prompt",
                    json!({"sessionId": id, "prompt": [{"type": "text", "text": content}]}),
                )
                .await?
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
            tokio::select! {
                reply = self.approvals.join_next(), if !self.approvals.is_empty() => {
                    if let Some(Ok((id, result, denied))) = reply {
                        self.turn.denials += usize::from(denied);
                        self.send(json!({"id": id, "result": result})).await?;
                    }
                }
                msg = self.output.recv() => match msg {
                    Some(ProcessMsg::Line(line)) => {
                        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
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
                (tool, call.clone(), allow, deny)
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
        self.approvals.spawn(async move {
            let allowed = core
                .approvals
                .request(&core, requester, task_id, &tool, input)
                .await
                .is_ok_and(|d| d.allow);
            (id, if allowed { allow } else { deny }, !allowed)
        });
        Ok(())
    }

    fn notification(&mut self, method: &str, params: &Value) {
        if !self.prompting && method != "account/rateLimits/updated" {
            return;
        }
        match method {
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
                    Some("commandExecution") => ("Bash".into(), item.clone()),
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
                        utilization: primary["usedPercent"].as_f64().map(|p| p / 100.0),
                    });
                }
            }
            "session/update" => {
                let update = &params["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk")
                        if update.pointer("/_meta/opencode~1child-session").is_none() =>
                    {
                        self.message_delta(&update["content"]["text"]);
                    }
                    Some("tool_call") => {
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
mod tests {
    use super::*;
    use crate::models::{ChatRole, NewTask, SettingsPatch, Task, TaskStatus};
    use crate::{
        assistant, env::ClaudeEnv, events::RecordingSink, mcp, orchestrator, state::Core,
        store::Store,
    };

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

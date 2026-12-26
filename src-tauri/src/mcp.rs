//! Belph の MCP サーバー（Streamable HTTP, JSON 応答）。担当: Agent C（mcp & approvals）
//! 127.0.0.1 の固定ポート（データディレクトリに保存して使い回す）で待ち受ける。
//! 認証のトークンは持たない。ブラウザ経由の通信（Origin 付き・Host が 127.0.0.1/localhost 以外）だけを断る
//! （Web ページから 127.0.0.1 に命令を送る手口・DNS rebinding への備え。MCP の仕様がローカルのサーバーに求める対策）。
//! スコープは URL で分ける: /mcp/secretary, /mcp/agent/<ノードの id>, /mcp/task/<id>, /mcp/desktop
//! /mcp/desktop は Claude Desktop の会話用。Desktop の会話は Desktop が起動するので --mcp-config を渡せない。
//! そこでユーザー設定に belph-desktop として登録し（register_desktop_server）、チケットの番号は引数で受け取る
//! 検証済みの claude 2.1.296 の挙動:
//!  - 最初に "server/discover" を送ってくる → -32601 を返せば initialize にフォールバックする
//!  - initialize → notifications/initialized(202) → GET /mcp（SSE。405 で良い）→ tools/list → tools/call
//!  - permission prompt tool の arguments は {tool_name, input, tool_use_id}
//!    応答は text content に JSON: {"behavior":"allow","updatedInput":{...}} か {"behavior":"deny","message":"..."}

use crate::history;
use crate::models::{AgentProvider, AutoPrompts, DevPhase, Executor, NewTask, PhaseRule, SettingsPatch, Task, TaskPatch, TaskStatus, Verifier};
use crate::phases::StageSpec;
use crate::orchestrator::{self, WorkerReport};
use crate::state::{Core, SharedCore};
use anyhow::{anyhow, bail, Result};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

pub const SERVER_NAME: &str = "belph";
/// ユーザー設定に登録する、Claude Desktop の会話用の名前（--mcp-config で渡す Belph と混ざらないよう分ける）
pub const DESKTOP_SERVER_NAME: &str = "belph-desktop";
/// 待ち受けたポートを保存するファイル（データディレクトリ直下）。Desktop の会話は起動時の URL を持ち続けるので変えない
const PORT_FILE: &str = "mcp_port";
/// --permission-prompt-tool に渡す名前
pub const PERMISSION_TOOL: &str = "mcp__belph__approve";
/// --allowedTools に渡す（Belph 自身のツールは承認なしで使わせる）
pub const ALLOWED_TOOLS: &str = "mcp__belph";

const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, Clone)]
pub struct McpEndpoint {
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub enum McpScope {
    Secretary,
    /// 初回起動の応答確認。チケットや設定を操作する道具は渡さない。
    StartupCheck,
    /// オートメーションの AI エージェント（ノードの id）。使える道具はノードの設定で決まる
    Agent(String),
    Task(i64),
    /// Claude Desktop の会話。どのチケットかは引数の task_id で受け取る
    Desktop,
}

impl McpScope {
    fn path(&self) -> String {
        match self {
            McpScope::Secretary => "secretary".into(),
            McpScope::StartupCheck => "startup-check".into(),
            McpScope::Agent(node) => format!("agent/{node}"),
            McpScope::Task(id) => format!("task/{id}"),
            McpScope::Desktop => "desktop".into(),
        }
    }

    /// 承認依頼の requester
    fn requester(&self) -> &'static str {
        match self {
            McpScope::Secretary => "secretary",
            McpScope::StartupCheck => "startup-check",
            McpScope::Agent(_) => "agent",
            McpScope::Task(_) | McpScope::Desktop => "worker",
        }
    }

    /// 使える道具。AI エージェントは、今の図のそのノードの設定で決まる（図から消えたノードは何も使えない）
    pub(crate) fn tool_names(&self, core: &Core) -> Vec<&'static str> {
        let fixed: &[&'static str] = match self {
            McpScope::Agent(node) => {
                let picked = crate::automaton::engine_workflow(core)
                    .ok()
                    .and_then(|wf| wf.node(node).filter(|n| n.kind == crate::workflow::NodeKind::Agent).map(|n| n.choices("tools")))
                    .unwrap_or_default();
                return crate::workflow::AGENT_TOOLS.iter().map(|(t, _)| *t).filter(|t| picked.iter().any(|p| p == t)).collect();
            }
            McpScope::Secretary => &[
                "list_tasks",
                "get_task",
                "create_task",
                "update_task",
                "move_task",
                "start_task",
                "reply_to_task",
                "stop_task",
                "open_in_desktop",
                "list_claude_sessions",
                "collect_tasks_now",
                "get_profile",
                "save_profile",
                "get_personalization",
                "update_stage_type",
                "update_node",
                "edit_automation",
                "show_settings",
                "analyze_claude_history",
                "approve",
            ],
            McpScope::StartupCheck => &[],
            McpScope::Task(_) => &["report", "submit_pr_check", "create_task", "get_task", "approve"],
            McpScope::Desktop => &["report", "get_task"],
        };
        fixed.to_vec()
    }
}

impl McpEndpoint {
    pub fn url(&self, scope: &McpScope) -> String {
        format!("http://127.0.0.1:{}/mcp/{}", self.port, scope.path())
    }

    /// --mcp-config に渡す JSON 文字列
    /// {"mcpServers":{"belph":{"type":"http","url":...}}}
    pub fn config_json(&self, scope: &McpScope) -> String {
        json!({ "mcpServers": { SERVER_NAME: { "type": "http", "url": self.url(scope) } } }).to_string()
    }
}

// ---- HTTP ----

#[derive(Clone)]
struct HttpState {
    core: SharedCore,
}

/// サーバーを起動し core.mcp に McpEndpoint を設定して返す
pub async fn serve(core: SharedCore) -> Result<McpEndpoint> {
    if core.mcp.get().is_some() {
        bail!("MCP サーバーはすでに起動しています");
    }
    let listener = bind_saved_port(&core.data_dir).await?;
    let port = listener.local_addr()?.port();
    let state = HttpState { core: core.clone() };
    let app = Router::new()
        .route("/mcp/secretary", any(secretary_route))
        .route("/mcp/startup-check", any(startup_check_route))
        .route("/mcp/agent/{node}", any(agent_route))
        .route("/mcp/task/{id}", any(task_route))
        .route("/mcp/desktop", any(desktop_route))
        .with_state(state);
    let endpoint = McpEndpoint { port };
    core.mcp.set(endpoint.clone()).map_err(|_| anyhow!("MCP サーバーはすでに起動しています"))?;
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            log::error!("mcp server stopped: {e}");
        }
    });
    log::info!("mcp server listening on 127.0.0.1:{port}");
    Ok(endpoint)
}

/// 前回のポートで待ち受ける。使われていたら空いているポートにし、それを保存する
/// （その場合、開いたままの Desktop の会話からは届かなくなり、記録を読む判定だけで追う）
async fn bind_saved_port(data_dir: &std::path::Path) -> Result<tokio::net::TcpListener> {
    let file = data_dir.join(PORT_FILE);
    let saved = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<u16>().ok());
    let listener = match saved {
        Some(p) => match tokio::net::TcpListener::bind(("127.0.0.1", p)).await {
            Ok(l) => l,
            Err(e) => {
                log::warn!("前回のポート {p} で待ち受けられませんでした（{e}）。別のポートにします");
                tokio::net::TcpListener::bind("127.0.0.1:0").await?
            }
        },
        None => tokio::net::TcpListener::bind("127.0.0.1:0").await?,
    };
    let port = listener.local_addr()?.port();
    if saved != Some(port) {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&file, port.to_string())?;
    }
    Ok(listener)
}

async fn secretary_route(State(s): State<HttpState>, method: Method, headers: HeaderMap, body: Bytes) -> Response {
    dispatch(s, McpScope::Secretary, method, headers, body).await
}

async fn startup_check_route(State(s): State<HttpState>, method: Method, headers: HeaderMap, body: Bytes) -> Response {
    dispatch(s, McpScope::StartupCheck, method, headers, body).await
}

async fn agent_route(
    State(s): State<HttpState>,
    Path(node): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    dispatch(s, McpScope::Agent(node), method, headers, body).await
}

async fn task_route(
    State(s): State<HttpState>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match id.parse::<i64>() {
        Ok(id) => dispatch(s, McpScope::Task(id), method, headers, body).await,
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn desktop_route(State(s): State<HttpState>, method: Method, headers: HeaderMap, body: Bytes) -> Response {
    dispatch(s, McpScope::Desktop, method, headers, body).await
}

async fn dispatch(s: HttpState, scope: McpScope, method: Method, headers: HeaderMap, body: Bytes) -> Response {
    if !from_local_client(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match method {
        Method::POST => post(&s.core, scope, &body).await,
        Method::DELETE => StatusCode::OK.into_response(),
        _ => (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST, DELETE")]).into_response(),
    }
}

/// ブラウザ経由でない、この Mac の claude からの通信か。
/// ブラウザは必ず Origin を付け、DNS rebinding では Host が攻撃者のドメインになる。
/// claude（CLI 2.1.339・Desktop 2.1.331 で確認）は Origin を付けず、Host は 127.0.0.1:<port>
fn from_local_client(headers: &HeaderMap) -> bool {
    if headers.contains_key(header::ORIGIN) {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    matches!(name, "127.0.0.1" | "localhost")
}

async fn post(core: &SharedCore, scope: McpScope, body: &[u8]) -> Response {
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (StatusCode::BAD_REQUEST, Json(rpc_error(Value::Null, -32700, "Parse error"))).into_response(),
    };
    let initializing = match &req {
        Value::Array(items) => items.iter().any(is_initialize),
        one => is_initialize(one),
    };
    let reply = match req {
        Value::Array(items) if items.is_empty() => {
            return (StatusCode::BAD_REQUEST, Json(rpc_error(Value::Null, -32600, "Invalid Request"))).into_response();
        }
        Value::Array(items) => {
            // 承認待ちで長く止まる呼び出しがあっても他を待たせないよう並行に処理する
            let handles: Vec<_> = items
                .into_iter()
                .map(|item| {
                    let core = core.clone();
                    let scope = scope.clone();
                    tokio::spawn(async move { handle_rpc(&core, scope, item).await })
                })
                .collect();
            let mut out = Vec::new();
            for h in handles {
                match h.await {
                    Ok(Some(v)) => out.push(v),
                    Ok(None) => {}
                    Err(e) => log::error!("mcp batch item panicked: {e}"),
                }
            }
            (!out.is_empty()).then_some(Value::Array(out))
        }
        one => handle_rpc(core, scope, one).await,
    };
    let Some(reply) = reply else {
        return StatusCode::ACCEPTED.into_response();
    };
    let mut res = Json(reply).into_response();
    if initializing && let Ok(v) = HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()) {
        res.headers_mut().insert("mcp-session-id", v);
    }
    res
}

fn is_initialize(v: &Value) -> bool {
    v.get("method").and_then(Value::as_str) == Some("initialize")
}

// ---- JSON-RPC ----

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// JSON-RPC 1件を処理する。通知（id なし）は None
pub async fn handle_rpc(core: &SharedCore, scope: McpScope, req: Value) -> Option<Value> {
    if !req.is_object() {
        return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
    }
    // 通知と、クライアントからの応答（method なし）には返さない
    let id = req.get("id").cloned()?;
    let method = req.get("method").and_then(Value::as_str)?;
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    let reply = match method {
        "initialize" => rpc_result(id, initialize_result(&params)),
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({ "tools": tool_list(core, &scope) })),
        "tools/call" => rpc_result(id, call_tool_result(core, &scope, params).await),
        other => rpc_error(id, -32601, &format!("Method not found: {other}")),
    };
    Some(reply)
}

fn initialize_result(params: &Value) -> Value {
    let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(DEFAULT_PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Belph のチケットボードです。チケット（タスク）の確認・作成・更新と進捗報告は、このツールで行ってください。",
    })
}

async fn call_tool_result(core: &SharedCore, scope: &McpScope, params: Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let args = match params.get("arguments") {
        Some(Value::Null) | None => json!({}),
        Some(v) => v.clone(),
    };
    match call_tool(core, scope, &name, args).await {
        Ok(v) => {
            let text = serde_json::to_string(&v).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
            json!({ "content": [{ "type": "text", "text": text }], "isError": false })
        }
        Err(e) => {
            log::warn!("mcp tool {name} failed: {e:#}");
            json!({ "content": [{ "type": "text", "text": format!("エラー: {e:#}") }], "isError": true })
        }
    }
}

async fn call_tool(core: &SharedCore, scope: &McpScope, name: &str, args: Value) -> Result<Value> {
    if !scope.tool_names(core).contains(&name) {
        bail!("このツールはここでは使えません: {name}");
    }
    match (name, scope) {
        ("list_tasks", _) => list_tasks(core, parse(args)?),
        ("get_task", McpScope::Task(own)) => {
            let a: OptIdArgs = parse(args)?;
            with_phase_guide(core, get_task(core, a.id.unwrap_or(*own))?)
        }
        ("get_task", McpScope::Secretary) => get_task_with_conversation(core, parse::<IdArgs>(args)?.id),
        // オートメーションの AI エージェントは、工程の受け入れ要件のどれが足りないかから次の一手を決める
        ("get_task", McpScope::Agent(_)) => with_phase_guide(core, get_task_with_conversation(core, parse::<IdArgs>(args)?.id)?),
        ("get_task", McpScope::Desktop) => with_phase_guide(core, get_task(core, parse::<IdArgs>(args)?.id)?),
        ("create_task", _) => create_task(core, scope, parse(args)?).await,
        ("update_task", _) => update_task(core, scope, parse(args)?).await,
        ("start_task", _) => {
            let a: StartArgs = parse(args)?;
            // 踏む段階を決めないまま、秘書・AI エージェントが着手させない（人が画面から始めるのは止めない）
            if let Some(t) = core.store.get_task(a.id)?.filter(|t| t.plan.is_none() && t.status == TaskStatus::Todo) {
                bail!("#{} は、踏む段階がまだ決まっていません。先に update_task の stages で決めてください（段階を踏まない仕事なら stages=[]）", t.id);
            }
            awaiting_result(core, scope, a.id, orchestrator::start_task(core, a.id, non_empty(a.instructions))).await.map(|t| json!(t))
        }
        ("reply_to_task", _) => {
            let a: ReplyArgs = parse(args)?;
            if a.message.trim().is_empty() {
                bail!("message が空です");
            }
            awaiting_result(core, scope, a.id, orchestrator::reply_to_task(core, a.id, a.message)).await.map(|t| json!(t))
        }
        ("move_task", _) => move_task(core, parse(args)?),
        ("stop_task", _) => {
            let a: StopArgs = parse(args)?;
            Ok(json!(orchestrator::stop_task(core, a.id, non_empty(a.reason)).await?))
        }
        ("open_in_desktop", _) => Ok(json!(orchestrator::open_in_desktop(core, parse::<IdArgs>(args)?.id).await?)),
        ("list_claude_sessions", _) => Ok(json!(core.sessions.lock().unwrap().clone())),
        ("collect_tasks_now", _) => {
            let started = crate::automaton::request_collect(core).await?;
            let message = if started { "収集を始めました（チケットは数分かけて後から増えます）" } else { "すでに収集中です" };
            Ok(json!({ "started": started, "message": message }))
        }
        ("get_profile", _) => get_profile(core),
        ("save_profile", _) => save_profile(core, parse(args)?),
        ("get_personalization", _) => get_personalization(core, parse(args)?),
        ("update_stage_type", _) => update_stage_type(core, parse(args)?),
        ("update_node", _) => update_node(core, parse(args)?),
        ("edit_automation", _) => edit_automation(core, parse(args)?),
        ("show_settings", _) => show_settings(core, parse(args)?),
        ("analyze_claude_history", _) => {
            let a: HistoryArgs = parse(args)?;
            let path = history::default_history_path(&core.env.home);
            let days = a.days.unwrap_or(30).clamp(1, 365);
            let now = chrono::Utc::now().timestamp_millis();
            tokio::task::spawn_blocking(move || history::analyze(&path, days, now)).await?
        }
        ("report", McpScope::Task(id)) => report(core, *id, parse(args)?),
        ("report", McpScope::Desktop) => {
            let a: DesktopReportArgs = parse(args)?;
            desktop_report(core, a.task_id, a.report)
        }
        ("submit_pr_check", McpScope::Task(id)) => submit_pr_check(core, *id, parse(args)?),
        ("push_task", McpScope::Agent(_)) => {
            let a: PushArgs = parse(args)?;
            let executor = non_empty(a.executor).as_deref().map(parse_executor).transpose()?;
            crate::automaton::push_task(core, a.id, &a.instructions, executor).await.map(|t| json!(t))
        }
        ("plan_task", McpScope::Agent(_)) => plan_task(core, parse(args)?),
        ("hand_off_task", McpScope::Agent(_)) => {
            let a: HandOffArgs = parse(args)?;
            crate::automaton::hand_off_task(core, a.id, &a.needs).map(|t| json!(t))
        }
        ("approve", _) => approve(core, scope, parse(args)?).await,
        _ => bail!("このツールはここでは使えません: {name}"),
    }
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| anyhow!("引数が正しくありません: {e}"))
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}

// ---- 引数 ----

#[derive(Deserialize)]
struct IdArgs {
    id: i64,
}

#[derive(Deserialize)]
struct OptIdArgs {
    id: Option<i64>,
}

#[derive(Deserialize)]
struct ListArgs {
    status: Option<Vec<String>>,
    #[serde(default)]
    include_closed: bool,
}

#[derive(Deserialize)]
struct CreateArgs {
    title: String,
    detail: Option<String>,
    executor: Option<String>,
    status: Option<String>,
    blocker: Option<String>,
    needs: Option<String>,
    priority: Option<i64>,
    due: Option<String>,
    cwd: Option<String>,
    source: Option<String>,
    source_url: Option<String>,
    phase: Option<String>,
    /// 踏む段階の並び。省くと未決定（計画役が決める）
    stages: Option<Vec<StageSpec>>,
    /// この仕事のアウトカム。段階を踏む仕事には必ず書く
    outcome: Option<String>,
    #[serde(default)]
    start_now: bool,
}

#[derive(Deserialize)]
struct MoveArgs {
    id: i64,
    before_id: Option<i64>,
    to: Option<String>,
}

#[derive(Deserialize)]
struct UpdateArgs {
    id: i64,
    title: Option<String>,
    detail: Option<String>,
    status: Option<String>,
    executor: Option<String>,
    status_line: Option<String>,
    blocker: Option<String>,
    needs: Option<String>,
    result: Option<String>,
    priority: Option<i64>,
    due: Option<String>,
    cwd: Option<String>,
    phase: Option<String>,
    /// 踏む段階の並びを決め直す
    stages: Option<Vec<StageSpec>>,
    watch_url: Option<String>,
    watch_until: Option<String>,
}

#[derive(Deserialize)]
struct PlanArgs {
    id: i64,
    stages: Option<Vec<StageSpec>>,
    /// 決められない時に、人に聞くこと
    question: Option<String>,
    outcome: Option<String>,
    phase: Option<String>,
}

#[derive(Deserialize)]
struct PushArgs {
    id: i64,
    instructions: String,
    executor: Option<String>,
}

#[derive(Deserialize)]
struct HandOffArgs {
    id: i64,
    needs: String,
}

#[derive(Deserialize)]
struct StartArgs {
    id: i64,
    instructions: Option<String>,
}

#[derive(Deserialize)]
struct ReplyArgs {
    id: i64,
    message: String,
}

#[derive(Deserialize)]
struct StopArgs {
    id: i64,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct ProfileArgs {
    work_profile: Option<String>,
    default_cwd: Option<String>,
    autopilot: Option<bool>,
    max_parallel: Option<i64>,
    pstack: Option<bool>,
    desktop_sessions: Option<bool>,
    /// 自走方針の全文。空は既定に戻す
    autonomy: Option<String>,
}

#[derive(Deserialize)]
struct PersonalizationArgs {
    part: String,
    /// part=automation で読む階層（ファンクションの id。最上位は空）。省くと見取り図
    parent: Option<String>,
}

#[derive(Deserialize)]
struct ShowArgs {
    part: String,
    /// part=stages で開く段階の型の id
    phase: Option<String>,
    /// part=automation で選ぶノードの id
    node: Option<String>,
}

#[derive(Deserialize)]
struct NodeArgs {
    id: String,
    enabled: Option<bool>,
    /// 渡したキーだけ上書きする
    config: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
struct HistoryArgs {
    days: Option<i64>,
}

#[derive(Deserialize)]
struct DesktopReportArgs {
    task_id: i64,
    #[serde(flatten)]
    report: ReportArgs,
}

#[derive(Deserialize)]
struct ReportArgs {
    state: String,
    status_line: String,
    needs: Option<String>,
    blocker: Option<String>,
    result: Option<String>,
    phase: Option<String>,
    phase_note: Option<String>,
    watch_url: Option<String>,
    watch_until: Option<String>,
    /// 別の確認役が確かめる段階に入る時の、確かめてもらう PR の URL
    pr_url: Option<String>,
    /// 工程を終える時の受け入れ要件の結果（id は「工程:項目」）
    #[serde(default)]
    acceptance: Vec<crate::checklist::Submitted>,
}

#[derive(Deserialize)]
struct ApproveArgs {
    tool_name: String,
    #[serde(default)]
    input: Value,
    #[allow(dead_code)]
    tool_use_id: Option<String>,
}

fn parse_executor(s: &str) -> Result<Executor> {
    Executor::parse(s).ok_or_else(|| anyhow!("executor は background / desktop / human のどれかです（受け取った値: {s}）"))
}

/// phase に書かれた id を、そのチケットの段階の並びと突き合わせる
fn parse_phase(plan: &[PhaseRule], s: &str) -> Result<DevPhase> {
    if plan.is_empty() {
        bail!("このチケットには踏む段階が決まっていないので、phase は付けられません（受け取った値: {s}）");
    }
    match plan.iter().find(|r| r.phase.as_str() == s) {
        Some(rule) => Ok(rule.phase),
        None => bail!("phase は、このチケットの段階 {} のどれかです（受け取った値: {s}）", plan.iter().map(|r| r.phase.as_str()).collect::<Vec<_>>().join(" / ")),
    }
}

/// 段階の並びを1行で（id=名前 → id=名前）
fn plan_line(plan: &[PhaseRule]) -> String {
    plan.iter().map(|r| format!("{}={}", r.phase.as_str(), r.label)).collect::<Vec<_>>().join(" → ")
}

/// stages の説明（ツールの説明に使う）。設定の段階の型を、id・名前・受け入れ要件の題で並べる
fn stages_desc(types: &[PhaseRule], lead: &str) -> String {
    let list: Vec<String> = types
        .iter()
        .map(|r| {
            let items: Vec<&str> = r.acceptance.iter().filter(|a| a.enabled).map(|a| a.title.as_str()).collect();
            let who = if r.verifier == Verifier::Reviewer { "。作った会話とは別の確認役が PR を確かめる" } else { "" };
            format!("- {}: {}（受け入れ要件: {}{who}）", r.phase.as_str(), r.label, if items.is_empty() { "なし".to_string() } else { items.join(" / ") })
        })
        .collect();
    format!(
        "{lead}{}\n要素は、段階の型の id（文字列。設定からそのまま写す）か、その仕事だけの段階 {{label, workflow, cautions, verifier, acceptance:[{{title, how}}]}}。並べた順に踏む。\n\
         段階を踏まない仕事（調査・返信・連絡など）は []。\n段階の型:\n{}",
        crate::prompts::STAGES_RULE,
        if list.is_empty() { "（型は登録されていない。全てその仕事だけの段階で書く）".to_string() } else { list.join("\n") }
    )
}

/// stages の入力の形（ツールの定義）
fn stages_prop(types: &[PhaseRule], lead: &str) -> Value {
    json!({
        "type": "array",
        "description": stages_desc(types, lead),
        "items": {
            "anyOf": [
                { "type": "string", "description": "段階の型の id" },
                {
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "description": "段階の名前（例: 原因の調査）" },
                        "workflow": { "type": "string", "description": "この段階で何をどう進めるか。実行役がそのまま読む" },
                        "cautions": { "type": "string", "description": "注意点" },
                        "verifier": { "type": "string", "enum": ["worker", "reviewer"], "description": "誰が受け入れ要件を確かめるか。worker=作業した実行役（既定） / reviewer=別の確認役が PR を確かめる（1つの仕事に1つまで）" },
                        "acceptance": {
                            "type": "array",
                            "description": "この段階を終える条件。全て満たすまで次へ進めない",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string", "description": "満たすべきこと" },
                                    "how": { "type": "string", "description": "どう確かめるか" },
                                },
                                "required": ["title"],
                            },
                        },
                    },
                    "required": ["label"],
                },
            ],
        },
    })
}

fn parse_status(s: &str) -> Result<TaskStatus> {
    TaskStatus::parse(s)
        .ok_or_else(|| anyhow!("status は todo / running / needs_you / blocked / done / dropped のどれかです（受け取った値: {s}）"))
}

fn check_priority(p: i64) -> Result<i64> {
    if (0..=2).contains(&p) { Ok(p) } else { bail!("priority は 0（低）/ 1（普通）/ 2（高）のどれかです（受け取った値: {p}）") }
}

/// "" はそのまま（消す指示）、それ以外は YYYY-MM-DD であること
fn check_due(d: String) -> Result<String> {
    if d.is_empty() || chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").is_ok() {
        Ok(d)
    } else {
        bail!("due は YYYY-MM-DD の形で指定してください（受け取った値: {d}）")
    }
}

pub(crate) fn status_label(s: TaskStatus) -> &'static str {
    match s {
        TaskStatus::Todo => "新着",
        TaskStatus::Running => "実行中",
        TaskStatus::NeedsYou => "要対応",
        TaskStatus::Blocked => "ブロック",
        TaskStatus::Done => "完了",
        TaskStatus::Dropped => "取りやめ",
    }
}

// ---- ツール実装 ----

fn brief(t: &Task) -> Value {
    json!({
        "id": t.id,
        "title": t.title,
        "status": t.status,
        "executor": t.executor,
        "statusLine": t.status_line,
        "needs": t.needs,
        "blocker": t.blocker,
        "priority": t.priority,
        "due": t.due,
        "source": t.source,
        "sourceUrl": t.source_url,
        "cwd": t.cwd,
        "phase": t.phase,
        "hasSession": t.session_id.is_some(),
        "updatedAt": t.updated_at,
    })
}

fn list_tasks(core: &SharedCore, a: ListArgs) -> Result<Value> {
    let statuses = a.status.map(|list| list.iter().map(|s| parse_status(s)).collect::<Result<Vec<_>>>()).transpose()?;
    let tasks = core.store.list_tasks(statuses.as_deref(), a.include_closed)?;
    Ok(Value::Array(tasks.iter().map(brief).collect()))
}

/// 並べ替え。同じ列（状態）の中で動かす。before_id か to（"top" | "bottom"）のどちらか一方
fn move_task(core: &SharedCore, a: MoveArgs) -> Result<Value> {
    let task = core.store.get_task(a.id)?.ok_or_else(|| anyhow!("タスク #{} が見つかりません", a.id))?;
    let before = match (a.before_id, a.to.as_deref()) {
        (Some(b), None) => Some(b),
        (None, Some("bottom")) => None,
        (None, Some("top")) => {
            // 同じ列の先頭（自分以外）の前。自分が先頭なら何もしない
            let column = core.store.list_tasks(Some(&[task.status]), false)?;
            match column.first() {
                Some(first) if first.id != task.id => Some(first.id),
                _ => return Ok(json!(task)),
            }
        }
        (None, Some(other)) => bail!("to は top か bottom です（受け取った値: {other}）"),
        _ => bail!("before_id か to のどちらか一方を指定してください"),
    };
    let moved = core.store.move_task(task.id, before)?;
    core.emit_tasks();
    Ok(json!(moved))
}

fn get_task(core: &SharedCore, id: i64) -> Result<Value> {
    let task = core.store.get_task(id)?.ok_or_else(|| anyhow!("タスク #{id} が見つかりません"))?;
    let events = core.store.list_events(id, 30)?;
    Ok(json!({ "task": task, "events": events }))
}

/// 秘書が見るタスク。会話があれば末尾（発言・操作・失敗した操作とその理由）も付ける。
/// チケットの要約だけでは「なぜ止まったか」（拒否されたコマンドと拒否の理由）が分からないため
fn get_task_with_conversation(core: &SharedCore, id: i64) -> Result<Value> {
    let mut v = get_task(core, id)?;
    let sid = v["task"]["sessionId"].as_str().map(str::to_string);
    if let Some(conv) = sid.and_then(|sid| crate::desktop::recent_conversation(&core.env.home, &sid, CONVERSATION_CHARS)) {
        v["conversation"] = json!(conv);
    }
    Ok(v)
}

/// 秘書に見せる会話の末尾の長さ（文字）
const CONVERSATION_CHARS: usize = 6_000;

async fn create_task(core: &SharedCore, scope: &McpScope, a: CreateArgs) -> Result<Value> {
    if let Some(url) = a.source_url.as_deref().filter(|u| !u.is_empty())
        && let Some(existing) = core.store.find_task_by_source_url(url)?
    {
        return Ok(json!({ "created": false, "id": existing.id, "task": existing }));
    }
    let status = match a.status.as_deref() {
        None => None,
        Some(s @ ("todo" | "blocked" | "needs_you")) => TaskStatus::parse(s),
        Some(s) => bail!("作成時の status は todo / blocked / needs_you のどれかです（受け取った値: {s}）"),
    };
    let parent = match scope {
        McpScope::Task(id) => core.store.get_task(*id)?,
        _ => None,
    };
    let source = match (scope, non_empty(a.source)) {
        (_, Some(s)) => Some(s),
        (McpScope::Task(_), None) => Some("followup".to_string()),
        _ => None,
    };
    // 段階を決められるのは、秘書とオートメーションの AI エージェント（収集役など）。実行役が作る後続のチケットは未決定にして、計画役が決める
    if matches!(scope, McpScope::Task(_) | McpScope::Desktop) && (a.stages.is_some() || non_empty(a.phase.clone()).is_some()) {
        bail!("後続のタスクが踏む段階は、ここでは決められません（Belph の計画役が決めます）。stages と phase を付けずに作ってください");
    }
    let plan = match a.stages {
        Some(specs) => Some(crate::phases::resolve_plan(&core.store.get_settings()?.phase_rules, &[], specs)?),
        None => None,
    };
    let detail = with_outcome(a.detail.as_deref().unwrap_or_default(), a.outcome, plan.as_deref().unwrap_or_default())?;
    let phase = match (non_empty(a.phase), &plan) {
        (Some(p), Some(plan)) => Some(parse_phase(plan, &p)?),
        (Some(_), None) => bail!("phase は stages（踏む段階の並び）と一緒に付けてください"),
        (None, plan) => plan.as_ref().and_then(|p| p.first()).map(|r| r.phase),
    };
    if a.start_now && plan.is_none() {
        bail!("start_now で着手させる時は、踏む段階を stages で決めてください（段階を踏まない仕事なら stages=[]）");
    }
    let new = NewTask {
        title: a.title,
        detail,
        status,
        executor: a.executor.as_deref().map(parse_executor).transpose()?.map(|e| orchestrator::executor_for(core, e)).transpose()?,
        status_line: String::new(),
        blocker: a.blocker,
        needs: a.needs,
        source,
        source_url: a.source_url,
        // 後続タスクは親の作業ディレクトリを引き継ぐ
        cwd: non_empty(a.cwd).or_else(|| parent.as_ref().and_then(|p| p.cwd.clone())),
        priority: a.priority.map(check_priority).transpose()?,
        due: a.due.map(check_due).transpose()?,
        phase,
        plan,
    };
    let mut task = core.store.create_task(new)?;
    let origin = match (&parent, task.source.as_str()) {
        (Some(p), _) => format!("#{} の後続", p.id),
        (None, "chat") => "チャット".to_string(),
        (None, s) => s.to_string(),
    };
    core.store.add_event(task.id, "created", &format!("{origin} から: {}", task.title))?;
    if matches!(scope, McpScope::Agent(_) | McpScope::Task(_)) {
        core.toast("found", format!("新しいタスク: #{} {}", task.id, task.title), Some(task.id));
    }
    core.emit_tasks();

    let mut out = json!({ "created": true, "id": task.id });
    if *scope == McpScope::Secretary && a.start_now && matches!(task.executor, Executor::Background | Executor::Desktop) {
        match awaiting_result(core, scope, task.id, orchestrator::start_task(core, task.id, None)).await {
            Ok(t) => task = t,
            Err(e) => out["startError"] = json!(format!("{e:#}")),
        }
    }
    out["task"] = json!(task);
    Ok(out)
}

/// 秘書がチケットを動かす時は、結果が出たら秘書に知らせる印を付けてから動かす（速く終わっても取りこぼさない）。
/// 動かせなかった時は、秘書がその場でエラーを受け取るので印を外す
async fn awaiting_result(
    core: &SharedCore,
    scope: &McpScope,
    id: i64,
    run: impl std::future::Future<Output = Result<Task>>,
) -> Result<Task> {
    if *scope != McpScope::Secretary {
        return run.await;
    }
    core.secretary.await_result(id);
    let r = run.await;
    if r.is_err() {
        core.secretary.forget_result(id);
    }
    r
}

async fn update_task(core: &SharedCore, scope: &McpScope, a: UpdateArgs) -> Result<Value> {
    let before = core.store.get_task(a.id)?.ok_or_else(|| anyhow!("タスク #{} が見つかりません", a.id))?;
    let new_status = a.status.as_deref().map(parse_status).transpose()?;
    // 段階の並びを決め直すなら先に（phase は新しい並びの中から選ぶ）
    let before = match a.stages {
        Some(specs) => {
            if crate::gate::is_gate_or_fix(&before) {
                bail!("PR のレビュー・修正のチケットが踏む段階は変えられません（PR を出したチケットの段階で決まります）");
            }
            let plan = crate::phases::resolve_plan(&core.store.get_settings()?.phase_rules, before.stages(), specs)?;
            let phase = non_empty(a.phase.clone()).as_deref().map(|p| parse_phase(&plan, p)).transpose()?;
            crate::phases::set_plan(core, a.id, plan, phase, if *scope == McpScope::Secretary { "アシスタント" } else { "AI エージェント" })?
        }
        None => before,
    };
    let rules = before.stages().to_vec();
    if a.phase.as_deref().is_some_and(|p| p.trim().is_empty()) && !rules.is_empty() {
        bail!("段階を踏むチケットの phase は外せません。段階を踏まない仕事にするなら stages=[] を渡してください");
    }
    // 実行中のタスクを running 以外にするなら先に worker を止める（止めないと次の report で状態が戻る）
    if new_status.is_some_and(|s| s != TaskStatus::Running) && core.runs.is_task_running(a.id) {
        orchestrator::halt_and_wait(core, a.id).await;
    }
    let patch = TaskPatch {
        title: a.title,
        detail: a.detail,
        status: new_status,
        // Desktop で動いているチケットはそのまま。新しく desktop にする時だけ設定 desktop_sessions に従う
        executor: a
            .executor
            .as_deref()
            .map(parse_executor)
            .transpose()?
            .map(|e| if e == before.executor { Ok(e) } else { orchestrator::executor_for(core, e) })
            .transpose()?,
        status_line: a.status_line,
        blocker: a.blocker,
        needs: a.needs,
        result: a.result,
        priority: a.priority.map(check_priority).transpose()?,
        due: a.due.map(check_due).transpose()?,
        cwd: a.cwd,
        phase: non_empty(a.phase).as_deref().map(|p| parse_phase(&rules, p).map(Some)).transpose()?,
        ..Default::default()
    };
    let watch = crate::automaton::parse_watch(a.watch_url.as_deref(), a.watch_until.as_deref())?;
    let task = core.store.update_task(a.id, patch)?;
    // 止めた・人に回したチケットは、前に決まっていた実行役の順番待ちから外す（残すと、空きができた時に動き出す）
    if matches!(new_status, Some(TaskStatus::Blocked | TaskStatus::NeedsYou)) {
        core.store.unqueue_work(a.id)?;
    }
    if watch.is_some() && task.status != TaskStatus::Blocked {
        bail!("watch_url / watch_until は status=blocked のチケットにだけ付けられます");
    }
    // ブロックでなくなったチケットの見張りは外す
    if watch.is_some() || task.status != TaskStatus::Blocked {
        core.store.set_watch(task.id, watch.as_ref())?;
    }
    if task.status != before.status {
        let text = format!("{} → {}", status_label(before.status), status_label(task.status));
        core.store.add_event(task.id, "status", &text)?;
    }
    if task.phase != before.phase {
        let label = |p: Option<DevPhase>| p.map_or_else(|| "段階なし".to_string(), |p| crate::phases::label_of(&rules, p));
        core.store.add_event(task.id, "phase", &format!("{} → {}", label(before.phase), label(task.phase)))?;
        // 戻した段階から後の受け入れ要件は確かめ直すので、前の結果を消す
        if let Some(p) = task.phase {
            core.store.clear_task_checks(task.id, &crate::phases::checks_to_clear(&rules, before.phase, p))?;
        }
    }
    core.emit_tasks();
    Ok(json!(task))
}

fn get_profile(core: &SharedCore) -> Result<Value> {
    let s = core.store.get_settings()?;
    Ok(json!({
        "workProfile": s.work_profile,
        "defaultCwd": s.default_cwd,
        "autopilot": s.autopilot,
        "maxParallel": s.max_parallel,
        "onboardingDone": s.onboarding_done,
        "lastWakeAt": core.store.get_automaton()?.last_wake_at,
        "agentProvider": s.agent_provider,
        "pstack": s.pstack && s.agent_provider == AgentProvider::ClaudeCode,
        "desktopSessions": s.desktop_sessions && s.agent_provider == AgentProvider::ClaudeCode,
        "now": crate::store::now_rfc3339(),
    }))
}

fn save_profile(core: &SharedCore, a: ProfileArgs) -> Result<Value> {
    let patch = SettingsPatch {
        work_profile: a.work_profile,
        default_cwd: a.default_cwd,
        autopilot: a.autopilot,
        max_parallel: a.max_parallel,
        pstack: a.pstack,
        // Windows では Desktop の会話に指示を送れないので、この設定は変えさせない
        desktop_sessions: a.desktop_sessions.filter(|_| crate::desktop::CAN_SEND),
        auto_prompts: a.autonomy.map(|autonomy| AutoPrompts { autonomy }),
        ..Default::default()
    };
    core.store.update_settings(patch)?;
    core.emit_settings();
    get_profile(core)
}

/// 段階の型1つを、アシスタントに見せる形にする（項目の対象リポジトリは画面で決めるので出さない）
fn stage_type_view(r: &PhaseRule) -> Value {
    let acceptance: Vec<Value> = r.acceptance.iter().map(|i| json!({ "id": i.id, "title": i.title, "how": i.how, "enabled": i.enabled })).collect();
    json!({ "phase": r.phase, "label": r.label, "workflow": r.workflow, "cautions": r.cautions, "acceptance": acceptance })
}

/// パーソナライズ設定のうち、頼まれた部分の今の中身。
/// 図は大きいので、まず見取り図（全部のノードの名前）を返し、設定値・線・部品の決まりは、選んだ階層の分だけ返す
fn get_personalization(core: &SharedCore, a: PersonalizationArgs) -> Result<Value> {
    match a.part.as_str() {
        "autonomy" => {
            let saved = core.store.get_settings()?.auto_prompts;
            Ok(json!({ "autonomy": saved.effective().autonomy, "isDefault": saved.autonomy.trim().is_empty() }))
        }
        "stages" => Ok(json!({ "stages": core.store.get_settings()?.phase_rules.iter().map(stage_type_view).collect::<Vec<_>>() })),
        "automation" => {
            let wf = crate::automaton::current_workflow(core)?;
            let Some(parent) = a.parent else {
                return Ok(json!({ "nodes": crate::workflow::overview(&wf) }));
            };
            let mut level = crate::workflow::level_view(&wf, parent.trim())?;
            let parts = crate::workflow::catalog(&core.store.get_settings()?.phase_rules);
            level["kinds"] = json!(parts.kinds);
            level["ruleFields"] = json!(parts.fields);
            level["ruleOps"] = json!(parts.ops);
            Ok(level)
        }
        other => bail!("part は autonomy / stages / automation のどれかです（受け取った値: {other}）"),
    }
}

/// 段階の型を1つだけ直して保存する。返すのは直した後の型（消した時は消した id）
fn update_stage_type(core: &SharedCore, a: crate::phases::TypeEdit) -> Result<Value> {
    let asked = a.phase.clone();
    let (rules, phase) = crate::phases::edit_type(&core.store.get_settings()?.phase_rules, a)?;
    let s = core.store.update_settings(SettingsPatch { phase_rules: Some(rules), ..Default::default() })?;
    core.emit_settings();
    Ok(match phase.and_then(|p| crate::phases::rule_of(&s.phase_rules, p)) {
        Some(r) => stage_type_view(r),
        None => json!({ "removed": asked }),
    })
}

/// オートメーションの図のノードを1つだけ直して保存する。返すのは保存した後のそのノード（範囲に収めた値などが分かるように）
fn update_node(core: &SharedCore, a: NodeArgs) -> Result<Value> {
    let wf = crate::workflow::edit_node(crate::automaton::current_workflow(core)?, &a.id, a.enabled, a.config)?;
    let saved = crate::commands::apply_workflow(core, Some(wf))?;
    Ok(saved.node(&a.id).map_or(Value::Null, crate::workflow::node_view))
}

/// パーソナライズ設定の対話の画面に、話題にしている設定の画面を出させる。設定は変えない。
/// 無い段階やノードを指した時は、画面を出さずにエラーを返す（何も無い所を開かせない）
fn show_settings(core: &SharedCore, a: ShowArgs) -> Result<Value> {
    let mut shown = json!({ "part": a.part });
    match a.part.as_str() {
        "profile" | "autonomy" => {}
        "stages" => {
            if let Some(phase) = a.phase {
                let rules = core.store.get_settings()?.phase_rules;
                if !rules.iter().any(|r| r.phase.as_str() == phase) {
                    bail!("段階の型 {phase} はありません");
                }
                shown["phase"] = json!(phase);
            }
        }
        "automation" => {
            if let Some(node) = a.node {
                if crate::automaton::current_workflow(core)?.node(&node).is_none() {
                    bail!("ノード {node} はありません");
                }
                shown["node"] = json!(node);
            }
        }
        other => bail!("part は profile / autonomy / stages / automation のどれかです: {other}"),
    }
    core.sink.emit(crate::events::PERSONALIZE_SHOW, shown.clone());
    Ok(shown)
}

/// オートメーションの図にノードと線を足し、消して保存する。全部を当てた図が保存できなければ、何も保存しない。
/// 返すのは、足したノード（仮の名前と、振った id）と、消したノードの id
fn edit_automation(core: &SharedCore, a: crate::workflow::GraphEdit) -> Result<Value> {
    let edited = crate::workflow::edit_graph(crate::automaton::current_workflow(core)?, a)?;
    let saved = crate::commands::apply_workflow(core, Some(edited.workflow))?;
    let added: Vec<Value> = edited
        .added
        .iter()
        .filter_map(|(name, id)| {
            let mut view = crate::workflow::node_view(saved.node(id)?);
            view["ref"] = json!(name);
            Some(view)
        })
        .collect();
    Ok(json!({ "added": added, "removed": edited.removed }))
}

/// Claude Desktop の会話からの報告。番号の書き間違いで他のチケットを書き換えないよう、Desktop 担当のチケットだけ受け取る
fn desktop_report(core: &SharedCore, task_id: i64, a: ReportArgs) -> Result<Value> {
    let task = core.store.get_task(task_id)?.ok_or_else(|| anyhow!("タスク #{task_id} が見つかりません"))?;
    if task.executor != Executor::Desktop {
        bail!("#{task_id} は Claude Desktop 担当のチケットではありません。指示書に書かれた task_id を確かめてください");
    }
    report(core, task_id, a)
}

fn report(core: &SharedCore, task_id: i64, a: ReportArgs) -> Result<Value> {
    let state = match a.state.as_str() {
        s @ ("running" | "needs_you" | "blocked" | "done") => TaskStatus::parse(s).expect("checked"),
        s => bail!("state は running / needs_you / blocked / done のどれかです（受け取った値: {s}）"),
    };
    let before = core.store.get_task(task_id)?.ok_or_else(|| anyhow!("タスク #{task_id} が見つかりません"))?;
    if before.status.is_closed() {
        bail!("#{task_id} はすでに{}です。報告は不要です", if before.status == TaskStatus::Done { "完了" } else { "取り下げ" });
    }
    let rules = before.stages().to_vec();
    let governed = crate::phases::governed(&before);
    // 踏む段階は実行役には変えられない（自分の受け入れ要件を自分で書き換えさせない）。段階を外す phase="" も受け取らない
    if governed && a.phase.as_deref().is_some_and(|p| p.trim().is_empty()) {
        bail!("このチケットが踏む段階は実行役には変えられません（phase=\"\" は使えない）。作らないと決まった・段階が仕事に合わない時は、state=needs_you で、理由と、どう変えたいかを needs に書いて人に回してください");
    }
    let mut phase = match non_empty(a.phase) {
        Some(p) if rules.is_empty() => bail!(
            "このチケットは{}ので、phase は付けられません（受け取った値: {p}）。段階を踏むべき仕事だと分かったら、state=needs_you で、どんな段階が要るかを needs に書いて人に回してください（踏む段階は実行役には決められません）",
            if before.plan.is_some() { "段階を踏まない仕事な" } else { "踏む段階がまだ決まっていない" }
        ),
        Some(p) => Some(parse_phase(&rules, &p)?),
        None => None,
    };
    let reviewer_at = |p: Option<DevPhase>| p.filter(|p| governed && crate::phases::index_of(&rules, *p).is_some() && !crate::phases::is_worker_stage(&rules, *p));
    // 別の確認役の段階に入る・居る報告は、Belph がレビュー待ちで止める（実行役の言い回しに頼らない）
    let mut state = state;
    let entering = reviewer_at(phase).filter(|p| before.phase != Some(*p) && matches!(state, TaskStatus::Running | TaskStatus::Blocked));
    let staying = reviewer_at(before.phase).filter(|p| phase.is_none_or(|to| to == *p) && matches!(state, TaskStatus::Running | TaskStatus::Blocked));
    let mut review_wait = None;
    if let Some(stage) = entering.or(staying) {
        let label = crate::phases::label_of(&rules, stage);
        let url = match non_empty(a.pr_url.clone()) {
            Some(u) => {
                let u = u.trim().to_string();
                if crate::gate::parse_pr_url(&u).is_none() {
                    bail!("pr_url は GitHub の PR の URL（https://github.com/<owner>/<repo>/pull/<番号>）です（受け取った値: {u}）");
                }
                u
            }
            None => match core.store.get_task_pr(task_id)? {
                Some(u) => u,
                None => bail!("「{label}」は別の確認役が PR を確かめる段階です。確かめてもらう PR の URL を pr_url に付けて出し直してください（PR をまだ出していなければ、出してから）"),
            },
        };
        review_wait = Some(url);
        if entering.is_some() {
            state = TaskStatus::Running; // 通る段階の受け入れ要件を確かめてから、下で止める
        }
    }
    // 人に回す・止まる報告では工程を先へ進めない（受け入れ要件を満たしていないから人に回している）
    if matches!(state, TaskStatus::NeedsYou | TaskStatus::Blocked) && crate::phases::is_forward(&rules, before.phase, phase) {
        phase = None;
    }
    // 受け入れ要件を付けたのに工程が進まない報告は、根拠を黙って捨てずに断る（phase に今の工程を書いた・付け忘れた）
    if state == TaskStatus::Running && !a.acceptance.is_empty() && governed && !crate::phases::is_forward(&rules, before.phase, phase) {
        let now = before.phase.map_or("", DevPhase::as_str);
        bail!("acceptance は段階を先へ進める時の根拠です。phase に進む先の段階（今は {now}。並びは {}）を付けて出し直してください。段階の途中なら acceptance は付けない", plan_line(&rules));
    }
    // 別の確認役の段階より先へは、そのチケットの PR のレビューが通るまで進めない
    if governed
        && let Some(from) = before.phase
        && let Some(stage) = match (state, phase) {
            (TaskStatus::Done, _) => crate::phases::phases_to_pass(&rules, from, None),
            (TaskStatus::Running, Some(to)) => crate::phases::phases_to_pass(&rules, from, Some(to)),
            _ => vec![],
        }
        .into_iter()
        .find(|p| !crate::phases::is_worker_stage(&rules, *p))
        && !crate::gate::review_passed(core, &before)?
    {
        let label = crate::phases::label_of(&rules, stage);
        bail!(
            "「{label}」（phase={}）は別の確認役が PR を確かめる段階で、まだ通っていません。その先へは進めません。\
             手前の段階の受け入れ要件を満たしたら、phase={}・pr_url に PR の URL・acceptance に手前の段階の結果を付けて report してください。\
             Belph がチケットを「レビュー待ち」で止め、レビューが通ったら次の段階へ進めて再開させます",
            stage.as_str(),
            stage.as_str()
        );
    }
    // 手戻りなら、戻り先とそれより後の段階の結果は確かめ直すので消す。この報告で出し直した結果を消さないよう、残すより先に消す
    if let Some(p) = phase.filter(|p| before.phase != Some(*p)) {
        core.store.clear_task_checks(task_id, &crate::phases::checks_to_clear(&rules, before.phase, p))?;
    }
    let accepted = match check_acceptance(core, &before, state, phase, a.acceptance)? {
        Some(examined) => {
            // 項目ごとの結果は、受け取らない時も残す（画面で、どの項目が満たせていないかを根拠つきで見せる）
            for (stage, results) in &examined.results {
                core.store.save_task_checks(task_id, *stage, results)?;
            }
            if !examined.problems.is_empty() {
                core.emit_tasks();
            }
            examined.accepted()?
        }
        None => vec![],
    };
    // 最後の工程まで受け入れ要件を満たして終えたなら、工程は実行役が進める最後の工程まで済んだことにする
    if state == TaskStatus::Done && !accepted.is_empty() {
        phase = crate::phases::last_worker_stage(&rules).map(|r| r.phase).or(phase);
    }
    // 根拠はチケットの更新（画面への通知）より先に書く。開いている詳細パネルが、工程の移り変わりと一緒に根拠を読めるように
    if !accepted.is_empty() {
        core.store.add_event(task_id, "phase", &format!("受け入れ要件を満たした\n{}", crate::phases::results_text(&rules, &accepted)))?;
    }
    // 待つ相手を見張るかは、止まった知らせ（推進役への回送）より先に決める。ブロック以外では見張らない
    let watch = crate::automaton::parse_watch(a.watch_url.as_deref(), a.watch_until.as_deref())?;
    if watch.is_some() && state != TaskStatus::Blocked {
        bail!("watch_url / watch_until は state=blocked の時だけ付けられます");
    }
    core.store.set_watch(task_id, watch.as_ref())?;
    // レビュー待ちは、Belph が決めた止め方（blocker と PR の見張り）で止める
    let mut blocker = non_empty(a.blocker);
    if let Some(url) = &review_wait {
        state = TaskStatus::Blocked;
        blocker = Some(crate::gate::wait_for_review(core, task_id, url)?);
    }
    let report = WorkerReport {
        state,
        status_line: a.status_line,
        needs: non_empty(a.needs),
        blocker,
        result: non_empty(a.result),
        phase,
        phase_note: non_empty(a.phase_note),
    };
    let task = orchestrator::apply_report(core, task_id, report)?;
    let mut out = json!(task);
    // 工程が変わったら、その工程からの決まりを返す（工程を初めて付けた実行役もここで決まりを知る）
    if let Some(phase) = task.phase.filter(|p| before.phase != Some(*p) && task.status == TaskStatus::Running && crate::phases::governed(&task)) {
        out["phaseGuide"] = json!(phase_guide_for(core, phase, &task)?);
    }
    if review_wait.is_some() {
        out["next"] = json!("別の確認役が PR を確かめる段階に入りました。Belph がチケットをレビュー待ちで止めたので、ここで作業を終えてください。レビューが通ったら Belph が次の段階へ進めて再開させます");
    }
    Ok(out)
}

/// 計画役が、チケットが踏む段階を決める。まだ決まっていないチケットだけ（決まった後は、人・アシスタント・推進役が変える）
fn plan_task(core: &SharedCore, a: PlanArgs) -> Result<Value> {
    let task = core.store.get_task(a.id)?.ok_or_else(|| anyhow!("タスク #{} が見つかりません", a.id))?;
    if task.plan.is_some() {
        bail!("#{} が踏む段階は、すでに決まっています（{}）", a.id, if task.stages().is_empty() { "段階を踏まない仕事".to_string() } else { plan_line(task.stages()) });
    }
    let stages = match (a.stages, non_empty(a.question)) {
        (Some(s), None) => s,
        (None, Some(q)) => {
            crate::automaton::ask_human_to_plan(core, &task, &crate::prompts::plan_failed(q.trim()))?;
            return Ok(json!(core.store.get_task(a.id)?));
        }
        _ => bail!("stages（踏む段階）か question（決められない時に人に聞くこと）の、どちらか1つを書いてください"),
    };
    let plan = crate::phases::resolve_plan(&core.store.get_settings()?.phase_rules, &[], stages)?;
    let phase = non_empty(a.phase).as_deref().map(|p| parse_phase(&plan, p)).transpose()?;
    let detail = with_outcome(&task.detail, a.outcome, &plan)?;
    let planned = crate::phases::set_plan(core, a.id, plan, phase, "計画役")?;
    if detail == planned.detail {
        return Ok(json!(planned));
    }
    let planned = core.store.update_task(a.id, TaskPatch { detail: Some(detail), ..Default::default() })?;
    core.emit_tasks();
    Ok(json!(planned))
}

/// チケットの内容の先頭に置くアウトカムの見出し。実行役の依頼文とレビュアーへの指示に、内容ごと渡る
const OUTCOME_HEADING: &str = "## アウトカム";
/// アウトカムの後に、元の依頼文を分けて置く見出し
const REQUEST_HEADING: &str = "## 元の依頼";

/// 内容の先頭にアウトカムを置く。段階を踏む仕事は、アウトカムを決めずに始めさせない
fn with_outcome(detail: &str, outcome: Option<String>, plan: &[PhaseRule]) -> Result<String> {
    match non_empty(outcome) {
        Some(o) => {
            let request = if detail.trim().is_empty() { String::new() } else { format!("\n\n{REQUEST_HEADING}\n{detail}") };
            Ok(format!("{OUTCOME_HEADING}\n{}{request}", o.trim()))
        },
        None if plan.is_empty() || detail.lines().any(|l| l.trim() == OUTCOME_HEADING) => Ok(detail.to_string()),
        None => bail!("outcome に、この仕事のアウトカムを書いてください。{OUTCOME_DESC}"),
    }
}

/// 段階を先へ進める（done で終える）報告なら、通る段階の受け入れ要件を提出と突き合わせる。確かめる段階が無ければ None。
/// 段階を踏まないチケット・戻す報告・人に回す報告・検品と修正のタスク（確認役が PR の項目で確かめる）は確かめない。
/// 通る段階のうち別の確認役の段階は、項目ではなく PR のレビューで通す（report が先に確かめている）
fn check_acceptance(
    core: &SharedCore,
    task: &Task,
    state: TaskStatus,
    to: Option<DevPhase>,
    submitted: Vec<crate::checklist::Submitted>,
) -> Result<Option<crate::phases::Examined>> {
    let rules = task.stages();
    let Some(from) = task.phase.filter(|_| crate::phases::governed(task)) else { return Ok(None) };
    // 今の段階は必ず並びの中にある（並びを決める時にそろえる）。崩れていたら、確かめずに通さない
    if crate::phases::index_of(rules, from).is_none() && matches!(state, TaskStatus::Done | TaskStatus::Running) && (state == TaskStatus::Done || to.is_some()) {
        bail!("今の段階 {} が、このチケットの段階の並び（{}）にありません。state=needs_you で、段階を決め直してほしいと needs に書いて人に回してください", from.as_str(), plan_line(rules));
    }
    let passing = match (state, to) {
        (TaskStatus::Done, _) => crate::phases::phases_to_pass(rules, from, None),
        (TaskStatus::Running, Some(to)) if to != from => crate::phases::phases_to_pass(rules, from, Some(to)),
        _ => return Ok(None),
    };
    if !passing.iter().any(|p| crate::phases::is_worker_stage(rules, *p)) {
        return Ok(None);
    }
    let repo = repo_of_task(core, task);
    Ok(Some(crate::phases::examine(rules, &passing, repo.as_ref().map(|(f, n)| (f.as_str(), n.as_str())), submitted)))
}

/// タスクの作業ディレクトリ（実行役と同じ規則で解決）のリポジトリ。分からなければ None
fn repo_of_task(core: &SharedCore, task: &Task) -> Option<(String, String)> {
    orchestrator::task_cwd(core, task).ok().as_deref().and_then(crate::phases::repo_of)
}

/// get_task の結果に、工程の決まりに従うタスクなら今の工程からの決まり（phaseGuide）を足す
fn with_phase_guide(core: &SharedCore, mut v: Value) -> Result<Value> {
    let task: Task = serde_json::from_value(v["task"].clone())?;
    if let Some(phase) = task.phase.filter(|_| crate::phases::governed(&task)) {
        v["phaseGuide"] = json!(phase_guide_for(core, phase, &task)?);
    }
    Ok(v)
}

fn phase_guide_for(core: &SharedCore, phase: DevPhase, task: &Task) -> Result<String> {
    let repo = repo_of_task(core, task);
    Ok(crate::prompts::phase_guide(phase, task.stages(), repo.as_ref().map(|(f, n)| (f.as_str(), n.as_str()))))
}

#[derive(Deserialize)]
struct PrCheckArgs {
    head: String,
    summary: String,
    items: Vec<crate::checklist::Submitted>,
}

/// 検品の確認役が、チェックリストの項目ごとの結果を出す。足りなければ理由を返して出し直させる
fn submit_pr_check(core: &SharedCore, task_id: i64, a: PrCheckArgs) -> Result<Value> {
    let task = core.store.get_task(task_id)?.ok_or_else(|| anyhow!("タスク #{task_id} が見つかりません"))?;
    if task.source != crate::gate::SOURCE_GATE {
        bail!("submit_pr_check は検品（PR のマージ前確認）のチケットだけが使えます");
    }
    let pr_url = task.source_url.clone().unwrap_or_default();
    let (repo, name, _) = crate::gate::parse_pr_url(&pr_url).ok_or_else(|| anyhow!("PR の URL を読めません: {pr_url}"))?;
    let head = a.head.trim();
    if head.len() < 7 || !head.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("head には確認した commit の SHA（7桁以上）を入れてください");
    }
    if a.summary.trim().is_empty() {
        bail!("summary に、何をどこまで確かめたかを1〜2文で書いてください");
    }
    // 確かめる項目は、レビューのチケットが持つ段階（PR を出したチケットの段階から写したもの）
    let Some(stage) = crate::phases::review_stage(task.stages()) else {
        bail!("このチケットには、別の確認役が確かめる段階がありません。結果は受け取れないので、そのまま終えてください");
    };
    let items = crate::checklist::applicable(&stage.acceptance, &repo, &name);
    let accepted = crate::checklist::accept(&items, a.items)?;
    let result = crate::checklist::result_text(head, &a.summary, &accepted);
    core.store.add_pr_check(task_id, &pr_url, head, a.summary.trim(), &accepted)?;
    core.store.add_event(task_id, "progress", result.lines().next().unwrap_or(""))?;
    Ok(json!({
        "accepted": true,
        "result": result,
        "next": "mcp__belph__report を state=done、result にこの result をそのまま入れて呼んでください",
    }))
}

async fn approve(core: &SharedCore, scope: &McpScope, a: ApproveArgs) -> Result<Value> {
    let task_id = match scope {
        McpScope::Task(id) => Some(*id),
        _ => None,
    };
    let decision = core.approvals.request(core, scope.requester(), task_id, &a.tool_name, a.input.clone()).await;
    Ok(match decision {
        Ok(d) if d.allow => json!({ "behavior": "allow", "updatedInput": a.input }),
        Ok(d) => json!({
            "behavior": "deny",
            "message": d.message.unwrap_or_else(|| "ユーザーが却下しました".into()),
        }),
        Err(e) => {
            log::error!("approval request failed: {e:#}");
            json!({ "behavior": "deny", "message": format!("承認を受け付けられませんでした: {e:#}") })
        }
    })
}

// ---- ツール定義（tools/list） ----

/// ツールの説明は呼ばれるたびに作る（stages に出す段階の型は設定で、実行役の phase に付けられる値はそのチケットの段階の並びで決まる）
fn tool_list(core: &Core, scope: &McpScope) -> Vec<Value> {
    let types = core.store.get_settings().map(|s| s.phase_rules).unwrap_or_default();
    // 実行役の report には、そのチケットが踏む段階を出す。段階の決まりに従わないチケット（段階なし・未決定・PR のレビューと修正）には出さない
    let plan: Option<Vec<PhaseRule>> = match scope {
        McpScope::Task(id) => Some(core.store.get_task(*id).ok().flatten().filter(crate::phases::governed).map(|t| t.stages().to_vec()).unwrap_or_default()),
        _ => None,
    };
    scope.tool_names(core).iter().map(|name| tool_def(name, scope, &types, plan.as_deref())).collect()
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
    })
}

/// save_profile の項目。Windows では Desktop の会話で進める設定を出さない
fn profile_props(mut props: Value) -> Value {
    if !crate::desktop::CAN_SEND && let Some(p) = props.as_object_mut() {
        p.remove("desktop_sessions");
    }
    props
}

fn id_prop() -> Value {
    json!({ "type": "integer", "description": "タスクの id（#3 なら 3）" })
}

/// create_task / update_task 共通の項目
fn task_props() -> serde_json::Map<String, Value> {
    let v = json!({
        "title": { "type": "string", "description": "チケットに書く短い題。20字以内が目安。何をするか一目で分かるように" },
        "detail": { "type": "string", "description": "依頼内容・背景・完了条件（markdown）。実行する人が読んで迷わない程度に" },
        "executor": {
            "type": "string", "enum": ["background", "desktop", "human"],
            "description": "誰が進めるか。background=Belph が裏で自動実行 / desktop=人と対話しながら Claude Desktop で進める（設定 desktop_sessions が OFF なら background になる） / human=人が自分でやる",
        },
        "blocker": { "type": "string", "description": "着手できない理由（status=blocked の時）" },
        "needs": { "type": "string", "description": "人に求めていること（status=needs_you の時）。何に答えれば進むかを1文で" },
        "priority": { "type": "integer", "enum": [0, 1, 2], "description": "0=低 1=普通 2=高" },
        "due": { "type": "string", "description": "期限 YYYY-MM-DD" },
        "cwd": { "type": "string", "description": "作業ディレクトリ（絶対パス）" },
    });
    match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

const OUTCOME_DESC: &str = "仕事が終わった時に、誰の何が良くなっているか。どうなっていれば成功で、どうなっていたら失敗かも書く。すでに迷惑を受けた人がいれば、その人たちへの対応も書く";

fn outcome_prop() -> Value {
    json!({ "type": "string", "description": format!("この仕事のアウトカム（段階を踏む仕事では必須）。{OUTCOME_DESC}") })
}

fn create_def(scope: &McpScope, types: &[PhaseRule]) -> Value {
    let mut p = task_props();
    if matches!(scope, McpScope::Secretary | McpScope::Agent(_)) {
        p.insert("stages".into(), stages_prop(types, "この仕事が踏む段階の並び。チケットを作る時に必ず考えて決める。"));
        p.insert("outcome".into(), outcome_prop());
        p.insert("phase".into(), json!({ "type": "string", "description": "始める段階の id（stages の中から。省くと最初の段階）。すでに済んでいる段階を並びに入れた時だけ付ける" }));
    }
    p.insert(
        "status".into(),
        json!({ "type": "string", "enum": ["todo", "blocked", "needs_you"], "description": "最初の状態。省略時 todo" }),
    );
    p.insert("source".into(), json!({ "type": "string", "description": "どこから来たか: chat / github / slack / notion / routine など" }));
    p.insert(
        "source_url".into(),
        json!({ "type": "string", "description": "出どころの URL（PR・Issue・Slack のメッセージなど）。同じ URL のタスクがあれば作らずに既存を返す" }),
    );
    let desc = match scope {
        McpScope::Secretary => {
            p.insert(
                "start_now".into(),
                json!({ "type": "boolean", "description": "true で作成後すぐ着手させる（executor=background は裏で実行、desktop は Claude Desktop に依頼）" }),
            );
            "チケット（タスク）を1件作る。ユーザーに頼まれた仕事を登録する時に使う。title は20字以内が目安。作る前に list_tasks で重複がないか確かめる"
        }
        McpScope::Agent(_) => {
            "仕事をチケット（タスク）にする。出どころがあれば source と source_url を付ける（同じ URL は重複しない）。止まったチケットの原因を取り除く作業なら source_url に対象の PR・Issue を付ける。title は20字以内が目安"
        }
        McpScope::Task(_) | McpScope::Desktop => {
            "今の作業から派生した、別に進めるべき後続タスクを作る。作業ディレクトリは引き継がれる。title は20字以内が目安"
        }
        McpScope::StartupCheck => unreachable!("応答確認のスコープに create_task はない"),
    };
    tool("create_task", desc, Value::Object(p), &["title"])
}

const WATCH_URL_DESC: &str = "status=blocked の時、待っている GitHub の PR か Issue の URL。Belph がトークンを使わずに5分ごとに見張り、watch_until の状態になったら自動で再開させる。watch_until とそろえて付ける";
const WATCH_UNTIL_DESC: &str = "待っている状態: merged=PR がマージされた / closed=PR がマージかクローズされた・Issue がクローズされた / checks_passed=PR の CI が通った";

fn update_def(types: &[PhaseRule]) -> Value {
    let mut p = task_props();
    p.insert("id".into(), id_prop());
    p.insert(
        "stages".into(),
        stages_prop(types, "この仕事が踏む段階の並びを決める・決め直す（段階が未決定のチケット、調査のつもりが開発になったチケット、並びが仕事に合わなくなったチケット）。今の並びにある段階は id で書けばそのまま残り、結果も残る。並びから外した段階の結果は消える。"),
    );
    p.insert("phase".into(), json!({ "type": "string", "description": "今の段階を、そのチケットの段階の並びの中で動かす（段階の id。get_task の plan で見られる）。手戻りさせる時・人が段階を済ませた時に使う" }));
    p.insert(
        "status".into(),
        json!({ "type": "string", "enum": ["todo", "running", "needs_you", "blocked", "done", "dropped"], "description": "状態" }),
    );
    p.insert("status_line".into(), json!({ "type": "string", "description": "今どうなっているかの一言。30字以内が目安" }));
    p.insert("result".into(), json!({ "type": "string", "description": "完了時の成果の要約" }));
    p.insert("watch_url".into(), json!({ "type": "string", "description": WATCH_URL_DESC }));
    p.insert("watch_until".into(), json!({ "type": "string", "enum": ["merged", "closed", "checks_passed"], "description": WATCH_UNTIL_DESC }));
    tool(
        "update_task",
        "タスクの項目を書き換える（題・詳細・状態・担当・期限など）。ユーザーが自分で終えた・やめる時などに使う。priority（急ぎの印）を変えても並び順は変わらないので、順番は move_task で変える。文字列に \"\" を渡すとその項目を消す。実行の開始・停止は start_task / stop_task を使う",
        Value::Object(p),
        &["id"],
    )
}

/// types は設定の段階の型。plan は、実行役（チケットの会話）ならそのチケットが踏む段階（段階の決まりに従わないチケットは空）、ほかは None
fn tool_def(name: &str, scope: &McpScope, types: &[PhaseRule], plan: Option<&[PhaseRule]>) -> Value {
    match name {
        "move_task" => tool(
            "move_task",
            "チケットの順番を変える（並び順がユーザーの優先順位で、着手もこの順）。同じ列（状態）の中で動かす。「#7 を一番上に」は to=top、「#7 を #3 の前に」は before_id=3、「後回しに」は to=bottom",
            json!({
                "id": id_prop(),
                "before_id": { "type": "integer", "description": "このチケットの直前に置く（同じ列のチケットを指定）" },
                "to": { "type": "string", "enum": ["top", "bottom"], "description": "列の先頭か末尾へ" },
            }),
            &["id"],
        ),
        "list_tasks" => tool(
            "list_tasks",
            "チケット（タスク）の一覧を見る。既定は未完了だけ。並び順（上が先）で返す。この並びがユーザーの決めた優先順位で、着手もこの順に行う。状況を聞かれた時や、タスクを作る前に重複がないか確かめる時に使う",
            json!({
                "status": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["todo", "running", "needs_you", "blocked", "done", "dropped"] },
                    "description": "この状態だけに絞る",
                },
                "include_closed": { "type": "boolean", "description": "true で完了・取り下げも含める" },
            }),
            &[],
        ),
        "get_task" => match scope {
            McpScope::Task(_) => tool(
                "get_task",
                "タスクの全項目と直近30件の履歴を見る。id を省略すると今取り組んでいるタスク",
                json!({ "id": id_prop() }),
                &[],
            ),
            McpScope::Secretary => tool(
                "get_task",
                "タスク1件の全項目と直近30件の履歴を見る。詳しい状況や経緯を答える時に使う。会話（Claude Desktop・裏の実行役）があれば、その末尾を conversation に付ける（発言・操作・[エラー] で失敗した操作と拒否の理由）。止まった理由はここで確かめる",
                json!({ "id": id_prop() }),
                &["id"],
            ),
            _ => tool(
                "get_task",
                "タスク1件の全項目と直近30件の履歴を見る。詳しい状況や経緯を答える時に使う",
                json!({ "id": id_prop() }),
                &["id"],
            ),
        },
        "create_task" => create_def(scope, types),
        "update_task" => update_def(types),
        "plan_task" => tool(
            "plan_task",
            "踏む段階がまだ決まっていないチケットに、段階の並びを決める。依頼文・出どころ・リポジトリを見て、その仕事に要る段階だけを並べる。決めると Belph が着手させる",
            json!({
                "id": id_prop(),
                "stages": stages_prop(types, "この仕事が踏む段階の並び。"),
                "outcome": outcome_prop(),
                "question": { "type": "string", "description": "人に聞かないと段階を決められない時に、stages の代わりに書く。分からないことと、決めてほしいこと。Belph が利用者に聞く" },
                "phase": { "type": "string", "description": "始める段階の id（省くと最初の段階）。すでに済んでいる段階を並びに入れた時だけ付ける" },
            }),
            &["id"],
        ),
        "start_task" => tool(
            "start_task",
            "AI 担当のタスクに着手させる（途中まで進んでいれば続きから）。background は Belph が裏で実行する。desktop は Claude Desktop に会話を開いて指示書を届け、会話の記録からチケットを自動で更新する。instructions で追加の指示を渡せる（desktop で「ultracode」と書くとマルチエージェントで進める。利用者の了承を得てから）",
            json!({ "id": id_prop(), "instructions": { "type": "string", "description": "追加の指示（任意）" } }),
            &["id"],
        ),
        "reply_to_task" => tool(
            "reply_to_task",
            "「あなたの出番」（needs_you）のタスクに、ユーザーの返事・判断を渡して実行を再開する。desktop のタスクには、作業中でも Claude Desktop の会話に追加の指示として届く",
            json!({ "id": id_prop(), "message": { "type": "string", "description": "ユーザーの返事。要点を落とさずに" } }),
            &["id", "message"],
        ),
        "stop_task" => tool(
            "stop_task",
            "実行中のタスクを止める。承認待ちは取り消され、状態は blocked（手動で停止）になり自動運転では再開されない。再開は start_task",
            json!({ "id": id_prop(), "reason": { "type": "string", "description": "止める理由（チケットに残る。30字以内が目安）" } }),
            &["id"],
        ),
        "open_in_desktop" => tool(
            "open_in_desktop",
            "タスクの会話を Claude Desktop で開き、ユーザーが直接やりとりできるようにする。人との対話が必要になった時や、ユーザーが自分で続きを見たい時に使う。会話がまだ無いチケット（一度も着手していない）は開けないので、先に start_task で準備させる。worker が作業中のチケットも開けない（止めない）。止めてよいかを利用者に確かめてから stop_task で止めて開く。開けなかった時はエラーに利用者が自分のターミナルで実行するコマンドが入っているので、そのまま伝える。開いた後は会話の記録からチケットが自動で更新される",
            json!({ "id": id_prop() }),
            &["id"],
        ),
        "list_claude_sessions" => tool(
            "list_claude_sessions",
            "この Mac で動いている Claude Code / Claude Desktop の全セッション（busy/idle、紐づくタスク id）を見る",
            json!({}),
            &[],
        ),
        "collect_tasks_now" => tool(
            "collect_tasks_now",
            "GitHub・Slack などからのタスク収集を裏で始めて、すぐ返る。数分かけて、見つかった仕事がチケットとして後から増える（終わるのを待つ必要はない）",
            json!({}),
            &[],
        ),
        "get_profile" => tool(
            "get_profile",
            "ユーザーの仕事のプロフィール（work_profile）と Belph の設定、今の日時（now）を見る",
            json!({}),
            &[],
        ),
        "save_profile" => tool(
            "save_profile",
            "インタビューで分かった仕事の全体像や設定を保存する。work_profile はタスク収集の指示書になるので、どこを見て何を拾うかを具体的に書く",
            profile_props(json!({
                "work_profile": { "type": "string", "description": "仕事の全体像（markdown）。全体を置き換える" },
                "default_cwd": { "type": "string", "description": "作業ディレクトリが決まらないタスクの既定（絶対パス）。\"\" で消す" },
                "autopilot": { "type": "boolean", "description": "true で AI 担当のタスクを自動で着手し、Automaton Engine が5分ごとに GitHub（自分の PR・持っている Issue・アサイン）を見て、変化があった時と1時間 AI が起きなかった時だけ収集役を起こす。自分の open PR のレビューと、要修正なら修正・再レビューも、オートメーションの図のとおりにこのスイッチで回る" },
                "max_parallel": { "type": "integer", "description": "同時に裏で動かす数（1〜10）" },
                "pstack": { "type": "boolean", "description": "true で、実行役（background・Claude Desktop。検品の確認役は除く）が pstack の poteto-mode の手順（根本原因の特定・検証つき）で進める。下請けのエージェントを立てるのでタスクごとのトークンが大きく増える。pstack プラグインが必要" },
                "desktop_sessions": { "type": "boolean", "description": "true で、executor=desktop のチケットと PR の修正を Claude Desktop の会話で進める（利用者が Desktop で見守れる）。false ではすべて Belph が裏（background）で進め、desktop を指定しても background になる。open_in_desktop で利用者が自分で開くのは設定に関わらずできる" },
                "autonomy": { "type": "string", "description": "自走方針の全文（実行役に共通の、どこまで自分で進めて、どこで人に聞くかの方針）。全体を置き換えるので、先に get_personalization の part=autonomy で今の全文を読み、変える所だけ変えた全文を渡す。\"\" で既定に戻す" },
            })),
            &[],
        ),
        "get_personalization" => tool(
            "get_personalization",
            "パーソナライズ設定の今の中身を、part で選んだ部分だけ読む。変える前に読む。autonomy=自走方針の全文（autonomy）と、既定のままか（isDefault）。変えるのは save_profile の autonomy / stages=段階の型の全部（id・名前・作業フロー・注意点・受け入れ要件の項目）。変えるのは update_stage_type / automation=オートメーションの図。parent を省くと見取り図（全部のノードの id・名前・種類 kind・入っているファンクション parent・有効か）。parent を渡すと、その階層のすぐ中にあるノードの設定値（config）、線（edges: from のノードの出口 port から、to のノードの入口 toPort へ）、足せる部品の決まり（kinds: 部品の種類ごとの説明 summary・入口 inputs・出口 ports・設定欄 fields と選べる値。ruleFields と ruleOps: 条件のルールに書ける項目と比べ方）。変えるのは update_node（今あるノード）と edit_automation（ノードと線を足す・消す）",
            json!({
                "part": { "type": "string", "enum": ["autonomy", "stages", "automation"], "description": "読む部分" },
                "parent": { "type": "string", "description": "part=automation の時だけ使う。読む階層: 種類が function のノードの id（その中を読む）か、\"\"（最上位を読む）。省くと見取り図" },
            }),
            &["part"],
        ),
        "show_settings" => tool(
            "show_settings",
            "パーソナライズ設定の対話の画面に、今話している設定の画面を出す。設定は変えない。利用者は出た画面を見て、自分の手でも直せる。原因の場所を説明する時、直す前に確かめたい時、どこを直せばよいかを聞かれた時に呼ぶ。道具で設定を変えた時は、変えた所が自動で出るので呼ばない",
            json!({
                "part": { "type": "string", "enum": ["profile", "autonomy", "stages", "automation"], "description": "出す画面。profile=業務の説明 / autonomy=自走方針 / stages=段階と受け入れ要件 / automation=オートメーションの図" },
                "phase": { "type": "string", "description": "part=stages の時に開く段階の型の id（get_personalization の stages にある id）" },
                "node": { "type": "string", "description": "part=automation の時に選ぶノードの id（get_personalization の automation にある id）。そのノードがある階層が開く" },
            }),
            &["part"],
        ),
        "update_stage_type" => {
            let known: Vec<String> = types.iter().map(|r| format!("{}={}", r.phase.as_str(), r.label)).collect();
            tool(
                "update_stage_type",
                "段階の型（仕事が踏む段階の部品。設定に置く）を1つだけ直す。渡さなかった欄と項目は変わらない。先に get_personalization の part=stages で今の中身を読む。変えても、踏む段階が決まっているチケットは変わらない（これから段階を決めるチケットに効く）",
                json!({
                    "phase": { "type": "string", "description": format!("直す型の id（{}）。省くと新しい型を足す（label が要る。id は Belph が振る）", known.join(" / ")) },
                    "label": { "type": "string", "description": "型の名前" },
                    "workflow": { "type": "string", "description": "作業フローの基本（markdown）。全文を置き換える" },
                    "cautions": { "type": "string", "description": "注意点（markdown）。全文を置き換える。1行足す時も、今の文に足した全文を渡す" },
                    "add_acceptance": {
                        "type": "array",
                        "description": "足す受け入れ要件（id は Belph が振る）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string", "description": "満たすべきこと" },
                                "how": { "type": "string", "description": "どう確かめるか" },
                            },
                            "required": ["title"],
                        },
                    },
                    "update_acceptance": {
                        "type": "array",
                        "description": "今ある受け入れ要件の書き換え。渡した欄だけ変わる",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "項目の id" },
                                "title": { "type": "string", "description": "満たすべきこと" },
                                "how": { "type": "string", "description": "どう確かめるか" },
                                "enabled": { "type": "boolean", "description": "false で、消さずに求めなくする" },
                            },
                            "required": ["id"],
                        },
                    },
                    "remove_acceptance": { "type": "array", "items": { "type": "string" }, "description": "消す受け入れ要件の id" },
                    "remove": { "type": "boolean", "description": "true で型そのものを消す（phase が要る）。レビューの型（review）は消せない" },
                }),
                &[],
            )
        }
        "update_node" => tool(
            "update_node",
            "オートメーションの図に今あるノードを1つだけ直す（有効・無効と設定値）。ほかのノードと線は変わらない。先に get_personalization の part=automation でノードの id を読み、設定値を変えるなら、そのノードが入っている階層（parent）も読む。ファンクションを無効にすると、その中のノードも全部止まる。ノードと線を足す・消すのは edit_automation",
            json!({
                "id": { "type": "string", "description": "ノードの id" },
                "enabled": { "type": "boolean", "description": "false で止める / true で動かす" },
                "config": { "type": "object", "description": "変える設定値。渡したキーだけ上書きする（キーは get_personalization の config にあるもの）" },
            }),
            &["id"],
        ),
        "edit_automation" => {
            let link = |what: &str| {
                json!({
                    "type": "array",
                    "description": what,
                    "items": {
                        "type": "object",
                        "properties": {
                            "from": { "type": "string", "description": "線が出るノードの id（足すノードなら ref）" },
                            "port": { "type": "string", "description": "from のノードの出口の id（kinds の ports。例: 条件は yes / no）。from がファンクションなら、その中にある種類 fn_output のノードの id" },
                            "to": { "type": "string", "description": "線が入るノードの id（足すノードなら ref）" },
                            "to_port": { "type": "string", "description": "to のノードの入口の id。省くと in。to がファンクションなら、その中にある種類 fn_input のノードの id" },
                        },
                        "required": ["from", "port", "to"],
                    },
                })
            };
            tool(
                "edit_automation",
                "オートメーションの図に、ノード（ステップ）と線を足す・消す。1回の呼び出しに書いた物を全部当ててから保存する。1つでも通らなければ（無い種類・無い出口や入口・項目の種類が合わない線・輪になる線）、何も保存せずにエラーを返すので、直して呼び直す。書かなかったノードと線は変わらない。先に get_personalization の part=automation で、足す階層（parent）のノード・線・部品の決まり（kinds）を読む。線は同じ階層のノードどうしをつなぐ。足すノードの id と位置は Belph が決め、結果の added で返す。ファンクション（種類 function）を足す時は、同じ呼び出しで、その中に入口（種類 fn_input）と出口（種類 fn_output）のノードを parent にファンクションの ref を書いて足す。外からファンクションへの線は、to にファンクション、to_port にその入口のノードを書く。今あるノードの設定値と有効・無効を変えるのは update_node",
                json!({
                    "add_nodes": {
                        "type": "array",
                        "description": "足すノード",
                        "items": {
                            "type": "object",
                            "properties": {
                                "ref": { "type": "string", "description": "この呼び出しの中だけの仮の名前（例: a）。add_edges の from / to と、ほかの足すノードの parent に書ける。今あるノードの id と同じ名前は使えない" },
                                "kind": { "type": "string", "enum": crate::workflow::ALL_KINDS, "description": "部品の種類（get_personalization の kinds）" },
                                "title": { "type": "string", "description": "図に出す名前（40字まで）。何をするステップかを書く" },
                                "parent": { "type": "string", "description": "入れるファンクションの id（足すファンクションなら ref）。省くと最上位" },
                                "config": { "type": "object", "description": "設定値（キーは kinds の fields の key）。書かなかった設定は既定の値" },
                            },
                            "required": ["kind"],
                        },
                    },
                    "add_edges": link("足す線"),
                    "remove_nodes": { "type": "array", "items": { "type": "string" }, "description": "消すノードの id。つながっている線も消える。ファンクションを消すと、中のノードも全部消える" },
                    "remove_edges": link("消す線（get_personalization の edges にある線）"),
                }),
                &[],
            )
        }
        "analyze_claude_history" => tool(
            "analyze_claude_history",
            "ユーザーが普段 Claude Code に何を頼んでいるかを集計する（プロジェクト別の件数・最終利用・最近の発言の冒頭・よく使うスラッシュコマンド）。初回インタビューの下調べに使う",
            json!({ "days": { "type": "integer", "description": "さかのぼる日数（既定30）" } }),
            &[],
        ),
        "report" => {
            let mut p = json!({
                "state": { "type": "string", "enum": ["running", "needs_you", "blocked", "done"], "description": "今の状態" },
                "status_line": { "type": "string", "description": "今どうなっているかの一言。30字以内が目安" },
                "needs": { "type": "string", "description": "人に求めていること（needs_you の時）。何に答えれば進むかを1文で" },
                "blocker": { "type": "string", "description": "進めない理由（blocked の時）" },
                "result": { "type": "string", "description": "成果の要約（done の時）。PR の URL など確認先も書く" },
                "watch_url": { "type": "string", "description": WATCH_URL_DESC },
                "watch_until": { "type": "string", "enum": ["merged", "closed", "checks_passed"], "description": WATCH_UNTIL_DESC },
            });
            // 段階の項目は、段階を踏むチケットの実行役にだけ出す（Claude Desktop の会話はどのチケットか分からないので、値を絞らずに出す）
            if plan.is_none_or(|p| !p.is_empty()) {
                let order = plan.map(plan_line);
                let last = plan.and_then(crate::phases::last_worker_stage).map_or("実行役が進める最後の段階", |r| r.label.as_str());
                let reviewer = plan.and_then(crate::phases::review_stage);
                let mut phase_desc = match &order {
                    Some(o) => format!("段階が変わる時だけ付ける。このチケットが踏む段階: {o}（この順に進む）。"),
                    None => "段階が変わる時だけ付ける。チケットが踏む段階の id（get_task の plan と phaseGuide で見られる）。".to_string(),
                };
                phase_desc.push_str("段階を終えて次へ進む時は次の段階、手戻りで戻す時は戻り先の段階。段階が変わらない時は付けない。踏む段階そのものは実行役には変えられない（合わない時は needs_you で人に回す）");
                if let Some(r) = reviewer {
                    phase_desc.push_str(&format!("。「{}」は別の確認役が PR を確かめる段階: 入る時は pr_url を付ける（Belph がレビュー待ちで止め、通ったら次へ進めて再開させる）", r.label));
                }
                p["phase"] = match plan {
                    Some(plan) => json!({ "type": "string", "enum": plan.iter().map(|r| r.phase.as_str()).collect::<Vec<_>>(), "description": phase_desc }),
                    None => json!({ "type": "string", "description": phase_desc }),
                };
                p["phase_note"] = json!({ "type": "string", "description": "phase を変えた時、終えた段階で決めたことの要約と、その置き場所（Issue・Notion・Figma・PR の URL やファイルのパス）" });
                p["pr_url"] = json!({ "type": "string", "description": "別の確認役が PR を確かめる段階に入る時に必須。確かめてもらう PR の URL" });
                p["acceptance"] = json!({
                    "type": "array",
                    "description": format!("段階を先へ進める時（飛ばす段階を含む）と、段階を踏むチケットを done にする時（今の段階から{last}まで）に必須。通る段階の受け入れ要件の結果を項目ごとに。全て ok でないと受け取られない"),
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "「段階の id:項目の id」（例 requirements:outcome。phaseGuide に書いてある）" },
                            "status": { "type": "string", "enum": ["ok", "ng", "human"], "description": "ok=満たす / ng=満たさない（直してから出し直す）/ human=人にしか確かめられない（needs_you で人に回す）" },
                            "checked": { "type": "string", "description": "何をどう確かめたか（読んだ Issue・ファイル・実行したコマンド）" },
                            "evidence": { "type": "string", "description": "結果と根拠" },
                            "fix": { "type": "string", "description": "ng の時は直すこと、human の時は人に確かめてほしいこと" },
                        },
                        "required": ["id", "status", "checked", "evidence"],
                    },
                });
            }
            let base = "進捗を Belph に報告する。始めた時・節目・状態が変わる時に必ず呼ぶ。status_line は30字以内が目安。人の判断や回答が要る時は state=needs_you と needs、外部要因で進めない時は blocked と blocker、終わったら done と result";
            if *scope == McpScope::Desktop {
                p["task_id"] = json!({ "type": "integer", "description": "Belph の指示書に書かれたタスク番号（#3 なら 3）" });
                let desc = format!("Belph から Claude Desktop に任されたタスクの会話だけが使う。{base}");
                tool("report", &desc, p, &["task_id", "state", "status_line"])
            } else {
                tool("report", base, p, &["state", "status_line"])
            }
        }
        "push_task" => tool(
            "push_task",
            "止まったチケット（要対応・ブロック・AI でない担当の新着）を、instructions に書いた指示で実行役に同じ会話で続けさせる。同時に動かせる数の空きができ次第 Belph が動かす（Claude Desktop の会話にはすぐ促す）。instructions は実行役がそのまま読む指示なので、止まった理由・次の一手・終わりの条件を具体的に書く",
            json!({
                "id": id_prop(),
                "instructions": { "type": "string", "description": "止まった理由と、何を確かめ・何をすればそれが解けるか。実行役がそのまま読んで動けるように具体的に" },
                "executor": { "type": "string", "enum": ["background", "desktop"], "description": "担当を変える時だけ。人の担当でも AI でできる仕事なら background" },
            }),
            &["id", "instructions"],
        ),
        "hand_off_task" => tool(
            "hand_off_task",
            "人にしかできないことだけを人に回す（チケットを要対応にする）。人に頼むことを、人にしかできない部分（仕様の意図・approve・マージ・本番の操作など）に絞って書く",
            json!({
                "id": id_prop(),
                "needs": { "type": "string", "description": "人にしてほしいこと。何に答えれば・何をすれば進むかを具体的に。選択肢があれば「A: 〜 / B: 〜」" },
            }),
            &["id", "needs"],
        ),
        "submit_pr_check" => tool(
            "submit_pr_check",
            "検品（PR のマージ前確認）のチケットだけが使う。チェックリストの全項目の結果を出す。マージ可否は Belph が項目から決める（ng が1つでもあれば要修正）。足りない項目・書いていない根拠があれば受け取らずに理由を返すので、直して出し直す",
            json!({
                "head": { "type": "string", "description": "確認した head の commit SHA" },
                "summary": { "type": "string", "description": "何をどこまで確かめたかの要約（1〜2文。見たリポジトリを含める）" },
                "items": {
                    "type": "array",
                    "description": "チェックリストの項目ごとの結果。全項目を1つずつ",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "チェックリストの id" },
                            "status": { "type": "string", "enum": ["ok", "ng", "human"], "description": "ok=満たす / ng=満たさない（修正役が直せる）/ human=人が確かめる必要がある" },
                            "checked": { "type": "string", "description": "何をどう確かめたか（見たリポジトリ・ファイル・検索語・実行したコマンド）" },
                            "evidence": { "type": "string", "description": "結果と根拠（ファイル:行、コマンドの出力の要点）" },
                            "fix": { "type": "string", "description": "ng の時、どのファイルの何をどう直すか。human の時、人が何をどこで確かめる・決めるか、どうなれば良いか、なぜ修正役にも確認役にもできないか" },
                        },
                        "required": ["id", "status", "checked", "evidence"],
                    },
                },
            }),
            &["head", "summary", "items"],
        ),
        "approve" => tool(
            "approve",
            "内部用（権限確認）。呼ばないでください",
            json!({
                "tool_name": { "type": "string" },
                "input": { "type": "object" },
                "tool_use_id": { "type": "string" },
            }),
            &["tool_name", "input"],
        ),
        other => tool(other, "", json!({}), &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ApprovalStatus, TaskPatch};
    use crate::state::testing::core_with_sink;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn rpc(core: &SharedCore, scope: McpScope, method: &str, params: Value) -> Value {
        let req = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        handle_rpc(core, scope, req).await.expect("response")
    }

    /// (isError, text を JSON として読んだもの。読めなければ文字列)
    async fn call(core: &SharedCore, scope: McpScope, name: &str, args: Value) -> (bool, Value) {
        let res = rpc(core, scope, "tools/call", json!({ "name": name, "arguments": args })).await;
        let result = &res["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        let body = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
        (result["isError"].as_bool().unwrap(), body)
    }

    fn tool_names(list: &Value) -> Vec<String> {
        list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    fn toasts(sink: &crate::events::RecordingSink) -> Vec<Value> {
        sink.events.lock().unwrap().iter().filter(|(n, _)| n == "toast").map(|(_, p)| p.clone()).collect()
    }

    #[test]
    fn endpoint_url_and_config() {
        let ep = McpEndpoint { port: 4321 };
        assert_eq!(ep.url(&McpScope::Secretary), "http://127.0.0.1:4321/mcp/secretary");
        assert_eq!(ep.url(&McpScope::Agent("collector".into())), "http://127.0.0.1:4321/mcp/agent/collector");
        assert_eq!(ep.url(&McpScope::Task(12)), "http://127.0.0.1:4321/mcp/task/12");
        assert_eq!(ep.url(&McpScope::Desktop), "http://127.0.0.1:4321/mcp/desktop");
        let cfg: Value = serde_json::from_str(&ep.config_json(&McpScope::Task(3))).unwrap();
        assert_eq!(cfg, json!({"mcpServers": {"belph": {"type": "http", "url": "http://127.0.0.1:4321/mcp/task/3"}}}));
    }

    #[tokio::test]
    async fn the_port_survives_a_restart_so_open_desktop_sessions_keep_reaching_belph() {
        let dir = std::env::temp_dir().join(format!("belph-port-{}", uuid::Uuid::new_v4()));
        let first = bind_saved_port(&dir).await.unwrap();
        let port = first.local_addr().unwrap().port();
        drop(first);
        assert_eq!(bind_saved_port(&dir).await.unwrap().local_addr().unwrap().port(), port, "再起動しても同じポート");

        // 前回のポートを他が使っていたら、空いているポートに移って保存し直す
        let _taken = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let moved = bind_saved_port(&dir).await.unwrap().local_addr().unwrap().port();
        assert_ne!(moved, port);
        assert_eq!(std::fs::read_to_string(dir.join(PORT_FILE)).unwrap(), moved.to_string());
    }

    #[tokio::test]
    async fn desktop_reports_name_the_task_and_only_reach_desktop_tasks() {
        let (core, _) = core_with_sink();
        let mk = |executor| NewTask { title: "t".into(), executor: Some(executor), ..Default::default() };
        let desk = core.store.create_task(mk(Executor::Desktop)).unwrap();
        let bg = core.store.create_task(mk(Executor::Background)).unwrap();

        let list = handle_rpc(&core, McpScope::Desktop, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await.unwrap();
        assert_eq!(tool_names(&list), vec!["report", "get_task"]);
        let required = &list["result"]["tools"][0]["inputSchema"]["required"];
        assert!(required.as_array().unwrap().contains(&json!("task_id")));

        let args = |id: i64| json!({"task_id": id, "state": "running", "status_line": "テストを直している"});
        let (err, _) = call(&core, McpScope::Desktop, "report", args(desk.id)).await;
        assert!(!err);
        let t = core.store.get_task(desk.id).unwrap().unwrap();
        assert_eq!((t.status, t.status_line.as_str()), (TaskStatus::Running, "テストを直している"));

        let (err, msg) = call(&core, McpScope::Desktop, "report", args(bg.id)).await;
        assert!(err, "Desktop 担当でないチケットは書き換えない: {msg}");
        assert_eq!(core.store.get_task(bg.id).unwrap().unwrap().status_line, "");
        let (err, _) = call(&core, McpScope::Desktop, "report", json!({"state": "running", "status_line": "x"})).await;
        assert!(err, "task_id が無ければ受け取らない");
    }

    #[tokio::test]
    async fn initialize_echoes_protocol_and_unknown_methods_are_32601() {
        let (core, _) = core_with_sink();
        let res = rpc(&core, McpScope::Secretary, "initialize", json!({"protocolVersion": "2025-03-26"})).await;
        assert_eq!(res["id"], 7);
        assert_eq!(res["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(res["result"]["serverInfo"]["name"], "belph");
        assert!(res["result"]["capabilities"]["tools"].is_object());
        let res = rpc(&core, McpScope::Secretary, "initialize", json!({})).await;
        assert_eq!(res["result"]["protocolVersion"], DEFAULT_PROTOCOL_VERSION);

        let res = rpc(&core, McpScope::Secretary, "server/discover", json!({})).await;
        assert_eq!(res["error"]["code"], -32601);
        assert_eq!(rpc(&core, McpScope::Secretary, "ping", json!({})).await["result"], json!({}));
        // 通知には返さない
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(handle_rpc(&core, McpScope::Secretary, note).await.is_none());
    }

    #[tokio::test]
    async fn tools_list_differs_by_scope() {
        let (core, _) = core_with_sink();
        let sec = tool_names(&rpc(&core, McpScope::Secretary, "tools/list", json!({})).await);
        let col = tool_names(&rpc(&core, McpScope::Agent("collector".into()), "tools/list", json!({})).await);
        let task = tool_names(&rpc(&core, McpScope::Task(1), "tools/list", json!({})).await);
        assert!(sec.contains(&"start_task".into()) && sec.contains(&"analyze_claude_history".into()));
        assert!(!sec.contains(&"report".into()));
        assert_eq!(col, vec!["list_tasks", "get_task", "create_task", "update_task", "get_profile", "approve"]);
        assert_eq!(task, vec!["report", "submit_pr_check", "create_task", "get_task", "approve"]);
        let pusher = tool_names(&rpc(&core, McpScope::Agent("pusher".into()), "tools/list", json!({})).await);
        assert_eq!(pusher, vec!["list_tasks", "get_task", "create_task", "update_task", "push_task", "hand_off_task", "get_profile", "approve"]);
        assert!(!sec.contains(&"push_task".into()) && !col.contains(&"push_task".into()), "推進役だけが使う");
        // スコープ外のツールは呼べない
        let (err, body) = call(&core, McpScope::Agent("collector".into()), "start_task", json!({"id": 1})).await;
        assert!(err);
        assert!(body.as_str().unwrap().starts_with("エラー: "));
    }

    /// Windows では Desktop の会話に指示を送れないので、設定を道具に出さず、頼まれても ON にしない
    #[cfg(windows)]
    #[tokio::test]
    async fn on_windows_the_desktop_sessions_setting_is_not_offered_and_stays_off() {
        let (core, _sink) = core_with_sink();
        let save = tool_def("save_profile", &McpScope::Secretary, &[], None);
        let props = save["inputSchema"]["properties"].as_object().unwrap();
        assert!(props.contains_key("pstack") && !props.contains_key("desktop_sessions"));
        let (_, profile) = call(&core, McpScope::Secretary, "save_profile", json!({"desktop_sessions": true, "pstack": true})).await;
        assert_eq!((profile["desktopSessions"].as_bool(), profile["pstack"].as_bool()), (Some(false), Some(true)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn desktop_executor_follows_the_desktop_sessions_setting() {
        let (core, _sink) = core_with_sink();
        let create = |title: &str| json!({"title": title, "executor": "desktop"});
        let (_, off) = call(&core, McpScope::Agent("collector".into()), "create_task", create("OFF の時")).await;
        assert_eq!(off["task"]["executor"], "background");
        let (_, upd) = call(&core, McpScope::Secretary, "update_task", json!({"id": off["id"], "executor": "desktop"})).await;
        assert_eq!(upd["executor"], "background");

        let (_, profile) = call(&core, McpScope::Secretary, "save_profile", json!({"desktop_sessions": true})).await;
        assert_eq!(profile["desktopSessions"], true);
        let (_, on) = call(&core, McpScope::Agent("collector".into()), "create_task", create("ON の時")).await;
        assert_eq!(on["task"]["executor"], "desktop");

        // OFF に戻しても、Desktop で動いているチケットの executor は書き換えない
        call(&core, McpScope::Secretary, "save_profile", json!({"desktop_sessions": false})).await;
        let (_, kept) = call(&core, McpScope::Secretary, "update_task", json!({"id": on["id"], "executor": "desktop", "status_line": "x"})).await;
        assert_eq!(kept["executor"], "desktop");
    }

    #[tokio::test]
    async fn create_task_dedups_by_source_url_and_toasts_only_for_collector() {
        let (core, sink) = core_with_sink();
        let args = json!({"title": "PR #12 のレビュー", "source": "github", "source_url": "https://gh/pull/12", "priority": 2});
        let (err, first) = call(&core, McpScope::Agent("collector".into()), "create_task", args.clone()).await;
        assert!(!err, "{first}");
        assert_eq!(first["created"], true);
        assert_eq!(first["task"]["priority"], 2);
        let id = first["id"].as_i64().unwrap();
        let (_, again) = call(&core, McpScope::Agent("collector".into()), "create_task", args).await;
        assert_eq!(again["created"], false);
        assert_eq!(again["id"], id);
        assert_eq!(core.store.list_tasks(None, true).unwrap().len(), 1);
        assert_eq!(toasts(&sink).len(), 1);
        assert_eq!(toasts(&sink)[0]["text"], format!("新しいタスク: #{id} PR #12 のレビュー"));
        assert_eq!(core.store.list_events(id, 10).unwrap()[0].text, "github から: PR #12 のレビュー");

        let (_, by_chat) = call(&core, McpScope::Secretary, "create_task", json!({"title": "経費精算", "executor": "human"})).await;
        assert_eq!(by_chat["task"]["source"], "chat");
        assert_eq!(by_chat["task"]["executor"], "human");
        assert_eq!(toasts(&sink).len(), 1, "秘書が作った時は toast を出さない");
    }

    #[tokio::test]
    async fn followup_from_worker_inherits_cwd_and_source() {
        let (core, sink) = core_with_sink();
        let parent = core.store.create_task(NewTask { title: "親".into(), cwd: Some("/w/app".into()), ..Default::default() }).unwrap();
        let (_, res) = call(&core, McpScope::Task(parent.id), "create_task", json!({"title": "後続"})).await;
        assert_eq!(res["task"]["source"], "followup");
        assert_eq!(res["task"]["cwd"], "/w/app");
        assert_eq!(toasts(&sink).len(), 1);
    }

    #[tokio::test]
    async fn stages_are_decided_on_create_moved_by_the_worker_and_changed_by_the_secretary() {
        let (core, _) = core_with_sink();
        // 型を id で並べる。始める段階は、省けば最初
        let (err, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "通知", "outcome": "利用者が迷わない", "stages": ["spec", "design", "implementation", "qa", "review"]})).await;
        assert!(!err, "{res}");
        assert_eq!(res["task"]["phase"], "spec");
        assert_eq!(res["task"]["plan"].as_array().unwrap().iter().map(|r| r["phase"].as_str().unwrap()).collect::<Vec<_>>(), ["spec", "design", "implementation", "qa", "review"]);
        let id = res["id"].as_i64().unwrap();

        let (err, res) = call(
            &core,
            McpScope::Task(id),
            "report",
            json!({"state": "running", "status_line": "設計中", "phase": "design", "phase_note": "Figma を正本にする", "acceptance": spec_ok()}),
        )
        .await;
        assert!(!err, "{res}");
        assert_eq!(res["phase"], "design");
        // 進んだ段階からの決まりが返る
        assert!(res["phaseGuide"].as_str().unwrap().contains("今の段階は「UI/UX」です"));
        // 並びに無い段階（型にはあっても）へは進めない
        for gone in ["deploy", "requirements"] {
            let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "running", "status_line": "x", "phase": gone})).await;
            assert!(err && res.as_str().unwrap().contains("spec / design / implementation / qa / review"), "{res}");
        }

        // 段階を踏むチケットの phase は外せない。段階を踏まない仕事にするなら、並びを空にする
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": id, "phase": ""})).await;
        assert!(err && res.as_str().unwrap().contains("stages=[]"), "{res}");
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": id, "stages": []})).await;
        assert!(!err, "{res}");
        assert_eq!((&res["phase"], &res["plan"]), (&Value::Null, &json!([])));
        let texts: Vec<String> = core.store.list_events(id, 20).unwrap().into_iter().filter(|e| e.kind == "phase").map(|e| e.text).collect();
        // 根拠が先、段階の移り変わりが後（開いている詳細パネルが移り変わりと一緒に根拠を読めるように）
        assert!(texts[0].starts_with("受け入れ要件を満たした\n✓ 詳細要件 振る舞いと境界条件が列挙されている"), "{}", texts[0]);
        assert_eq!(texts[1], "詳細要件 → UI/UX: Figma を正本にする");
        assert_eq!(texts[2], "アシスタントが段階を決めた: 段階を踏まない仕事");
        assert!(checks(&core, id).is_empty(), "無くなった段階の結果は消す");
        let (_, list) = call(&core, McpScope::Secretary, "list_tasks", json!({})).await;
        assert!(list[0].get("phase").is_some());
    }

    #[tokio::test]
    async fn create_task_leaves_stages_undecided_unless_given_and_workers_cannot_decide_them() {
        let (core, _) = core_with_sink();
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "何か"})).await;
        assert_eq!((&res["task"]["plan"], &res["task"]["phase"]), (&Value::Null, &Value::Null), "省けば未決定（計画役が決める）");
        let (_, res) = call(&core, McpScope::Agent("collector".into()), "create_task", json!({"title": "返信", "stages": []})).await;
        assert_eq!(res["task"]["plan"], json!([]), "段階を踏まないと決めた");
        // 始める段階は、並びの中から
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "PR 済み", "outcome": "利用者が迷わない", "stages": ["implementation", "qa"], "phase": "qa"})).await;
        assert_eq!(res["task"]["phase"], "qa");
        for (args, want) in [
            (json!({"title": "a", "phase": "qa"}), "stages（踏む段階の並び）と一緒に"),
            (json!({"title": "a", "outcome": "利用者が迷わない", "stages": ["implementation"], "phase": "qa"}), "このチケットの段階 implementation のどれか"),
            (json!({"title": "a", "stages": [], "phase": "qa"}), "踏む段階が決まっていない"),
            (json!({"title": "a", "outcome": "利用者が迷わない", "stages": ["deploy"]}), "deploy は段階の型にありません"),
            (json!({"title": "a", "start_now": true}), "踏む段階を stages で決めてください"),
        ] {
            let (err, res) = call(&core, McpScope::Secretary, "create_task", args).await;
            assert!(err && res.as_str().unwrap().contains(want), "{want}: {res}");
        }
        // 実行役が作る後続のチケットは未決定で生まれる（実行役は段階を決めない）
        let parent = core.store.create_task(NewTask { title: "親".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        let (err, res) = call(&core, McpScope::Task(parent.id), "create_task", json!({"title": "後続", "stages": []})).await;
        assert!(err && res.as_str().unwrap().contains("ここでは決められません"), "{res}");
        let (_, res) = call(&core, McpScope::Task(parent.id), "create_task", json!({"title": "後続"})).await;
        assert_eq!(res["task"]["plan"], Value::Null);
        // 未決定の新着を、秘書が段階を決めずに着手させることはできない
        let (err, res) = call(&core, McpScope::Secretary, "start_task", json!({"id": res["id"]})).await;
        assert!(err && res.as_str().unwrap().contains("踏む段階がまだ決まっていません"), "{res}");
    }

    /// その仕事のために決めた段階の並び: 計画（goal）→ 作る（tests・pr）→ 点検（別の確認役）
    fn custom_plan() -> Vec<crate::models::PhaseRule> {
        use crate::models::{ChecklistItem, PhaseRule};
        let stage = |id: &str, label: &str, verifier, items: &[&str]| PhaseRule {
            phase: DevPhase::parse(id).unwrap(),
            label: label.into(),
            verifier,
            workflow: String::new(),
            cautions: String::new(),
            acceptance: items.iter().map(|i| ChecklistItem { id: i.to_string(), title: format!("{i} の項目"), how: "確かめる".into(), repos: vec![], enabled: true }).collect(),
        };
        vec![stage("plan", "計画", Verifier::Worker, &["goal"]), stage("build", "作る", Verifier::Worker, &["tests", "pr"]), stage("check", "点検", Verifier::Reviewer, &["outcome"])]
    }

    /// 利用者が全く別のものに変えた段階の型（レビューの型は消せないので残る）
    fn custom_types() -> Vec<crate::models::PhaseRule> {
        let mut types = custom_plan();
        types.extend(crate::phases::review_type(&crate::phases::default_rules()).cloned());
        types
    }

    /// custom_plan を踏むチケット（最初の段階から）
    fn planned_task(core: &SharedCore, title: &str) -> Task {
        let plan = custom_plan();
        core.store.create_task(NewTask { title: title.into(), phase: Some(plan[0].phase), plan: Some(plan), ..Default::default() }).unwrap()
    }

    fn acc(id: &str, status: &str) -> Value {
        json!({"id": id, "status": status, "checked": "テストを実行した", "evidence": "全て通った", "fix": "直すこと"})
    }

    /// 画面に出す結果（段階:項目 → 状態）
    fn checks(core: &SharedCore, task_id: i64) -> Vec<(String, crate::models::CheckStatus)> {
        let view = crate::gate::checks_view(core).unwrap();
        view.checks.iter().filter(|c| c.task_id == task_id).map(|c| (format!("{}:{}", c.phase.as_str(), c.id), c.status)).collect()
    }

    #[tokio::test]
    async fn a_custom_pipeline_drives_report_and_keeps_each_items_result() {
        use crate::models::CheckStatus::{Human, Ng, Ok as Good};
        let (core, _) = core_with_sink();
        let plan = DevPhase::parse("plan").unwrap();
        let build = DevPhase::parse("build").unwrap();
        let t = planned_task(&core, "通知");
        let phase = || core.store.get_task(t.id).unwrap().unwrap().phase;
        let report = |args: Value| call(&core, McpScope::Task(t.id), "report", args);

        // このチケットの並びに無い段階（設定の型にはある spec）には進められない
        let (err, res) = report(json!({"state": "running", "status_line": "x", "phase": "spec"})).await;
        assert!(err && res.as_str().unwrap().contains("plan / build / check"), "{res}");

        // 先へ進むには、終える段階の全項目が ok。断った提出の結果も残す
        let (err, res) = report(json!({"state": "running", "status_line": "x", "phase": "build", "acceptance": [acc("plan:goal", "ng")]})).await;
        assert!(err && res.as_str().unwrap().contains("plan:goal（goal の項目）を満たしていない"), "{res}");
        assert_eq!((phase(), checks(&core, t.id)), (Some(plan), vec![("plan:goal".to_string(), Ng)]));
        let (err, _) = report(json!({"state": "running", "status_line": "x", "phase": "build", "acceptance": [acc("plan:goal", "ok")]})).await;
        assert!(!err);
        assert_eq!((phase(), checks(&core, t.id)), (Some(build), vec![("plan:goal".to_string(), Good)]), "同じ項目は新しい結果で置き換える");

        // done は、実行役が進める最後の段階までの全項目。human・ng は残して断る
        let (err, res) = report(json!({"state": "done", "status_line": "x", "result": "PR", "acceptance": [acc("build:tests", "ok"), acc("build:pr", "human")]})).await;
        assert!(err && res.as_str().unwrap().contains("人の確認が要る"), "{res}");
        assert_eq!(checks(&core, t.id)[1..], [("build:tests".to_string(), Good), ("build:pr".to_string(), Human)]);
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Running, "受け取らなければ終わらない");

        // 戻すと、戻り先とそれより後の結果は消える（確かめ直す）
        let (err, _) = report(json!({"state": "running", "status_line": "計画からやり直す", "phase": "plan"})).await;
        assert!(!err);
        assert_eq!((phase(), checks(&core, t.id)), (Some(plan), vec![]));

        // 最初の段階から done: 計画と作るの全項目（確認役の段階の項目は求めない）
        let all = json!([acc("plan:goal", "ok"), acc("build:tests", "ok"), acc("build:pr", "ok")]);
        let (err, res) = report(json!({"state": "done", "status_line": "x", "result": "PR", "acceptance": all})).await;
        assert!(!err, "{res}");
        let done = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((done.status, done.phase), (TaskStatus::Done, Some(build)), "実行役が進める最後の段階で終わる");
        assert_eq!(checks(&core, t.id).len(), 3);
        let texts: Vec<String> = core.store.list_events(t.id, 50).unwrap().into_iter().filter(|e| e.kind == "phase").map(|e| e.text).collect();
        assert!(texts.iter().any(|x| x == "計画 → 作る") && texts.iter().any(|x| x.contains("✓ 作る tests の項目")), "{texts:?}");
    }

    #[tokio::test]
    async fn changing_the_stage_types_does_not_change_a_task_in_progress() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Qa), plan: Some(crate::phases::default_rules()), ..Default::default() }).unwrap();
        // 進行中に、利用者が段階の型を全く別のものに変えた
        core.store.update_settings(SettingsPatch { phase_rules: Some(custom_types()), ..Default::default() }).unwrap();
        let (_, got) = call(&core, McpScope::Task(t.id), "get_task", json!({})).await;
        let guide = got["phaseGuide"].as_str().unwrap();
        assert!(guide.contains("要求整理 → 詳細要件 → UI/UX → 実装 → QA → レビュー の順に進めます。今の段階は「QA」です") && guide.contains("qa:exercised"), "{guide}");
        assert_eq!(got["task"]["plan"].as_array().unwrap().len(), 6);
        let tools = tool_list(&core, &McpScope::Task(t.id));
        let report_def = tools.iter().find(|x| x["name"] == "report").unwrap();
        assert_eq!(report_def["inputSchema"]["properties"]["phase"]["enum"], json!(["requirements", "spec", "design", "implementation", "qa", "review"]));
        // 受け入れ要件も、チケットが持つ QA のもの（設定の型には、もう QA は無い）
        let report = |args: Value| call(&core, McpScope::Task(t.id), "report", args);
        let (err, res) = report(json!({"state": "done", "status_line": "x", "result": "r"})).await;
        assert!(err && res.as_str().unwrap().contains("qa:exercised"), "{res}");
        let qa: Vec<Value> = ["exercised", "verified", "report"].iter().map(|id| acc(&format!("qa:{id}"), "ok")).collect();
        let (err, res) = report(json!({"state": "done", "status_line": "x", "result": "r", "acceptance": qa})).await;
        assert!(!err, "{res}");
        // これから決めるチケットは、新しい型から写す
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "次の仕事", "outcome": "利用者が迷わない", "stages": ["plan", "build"]})).await;
        assert_eq!(res["task"]["plan"][1]["label"], "作る");
    }

    #[tokio::test]
    async fn the_tools_offer_the_tasks_own_stages_and_the_stage_types() {
        let (core, _) = core_with_sink();
        let props = |scope: McpScope, name: &str| tool_list(&core, &scope).into_iter().find(|t| t["name"] == name).unwrap()["inputSchema"]["properties"].clone();
        // 実行役: そのチケットが踏む段階だけ。確認役の段階に入る時の pr_url も
        let t = planned_task(&core, "通知");
        let report = props(McpScope::Task(t.id), "report");
        assert_eq!(report["phase"]["enum"], json!(["plan", "build", "check"]));
        let desc = report["phase"]["description"].as_str().unwrap();
        assert!(desc.contains("plan=計画 → build=作る → check=点検") && desc.contains("実行役には変えられない") && desc.contains("「点検」は別の確認役"), "{desc}");
        assert!(report.get("pr_url").is_some() && report.get("acceptance").is_some());
        // 段階を踏まない・未決定・PR のレビューのチケットの実行役には、段階の項目を出さない
        let none = core.store.create_task(NewTask { title: "返信".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        let undecided = core.store.create_task(new_task_titled("未決定")).unwrap();
        let gate = core.store.create_task(NewTask { title: "レビュー".into(), source: Some(crate::gate::SOURCE_GATE.into()), phase: Some(DevPhase::Review), ..Default::default() }).unwrap();
        for id in [none.id, undecided.id, gate.id] {
            let report = props(McpScope::Task(id), "report");
            assert!(report.get("phase").is_none() && report.get("acceptance").is_none() && report.get("state").is_some(), "{report}");
        }
        // 実行役の create_task には、段階を決める項目が無い
        assert!(props(McpScope::Task(t.id), "create_task").get("stages").is_none());
        // Claude Desktop の会話はどのチケットか分からないので、値を絞らずに出す
        let desktop = props(McpScope::Desktop, "report");
        assert!(desktop["phase"].get("enum").is_none() && desktop.get("acceptance").is_some());

        // 段階を決める役: 型の一覧（id・名前・受け入れ要件の題）と、決め方
        for (scope, name) in [(McpScope::Secretary, "create_task"), (McpScope::Secretary, "update_task"), (McpScope::Agent("collector".into()), "create_task"), (McpScope::Agent("planner".into()), "plan_task")] {
            let stages = props(scope, name)["stages"].clone();
            let desc = stages["description"].as_str().unwrap();
            assert!(desc.contains(crate::prompts::STAGES_RULE), "{name}: {desc}");
            assert!(desc.contains("- implementation: 実装（受け入れ要件: ") && desc.contains("- review: レビュー（") && desc.contains("別の確認役が PR を確かめる"), "{name}: {desc}");
            assert!(desc.contains("段階を踏まない仕事（調査・返信・連絡など）は []"), "{desc}");
            assert_eq!(stages["items"]["anyOf"][1]["required"], json!(["label"]));
        }
        // 型を変えると、説明の一覧も変わる
        core.store.update_settings(SettingsPatch { phase_rules: Some(custom_types()), ..Default::default() }).unwrap();
        let desc = props(McpScope::Secretary, "create_task")["stages"]["description"].as_str().unwrap().to_string();
        assert!(desc.contains("- build: 作る（受け入れ要件: tests の項目 / pr の項目）") && !desc.contains("implementation"), "{desc}");
    }

    /// 既定の詳細要件の受け入れ要件を全て ok で出す
    fn spec_ok() -> Value {
        json!(["behavior", "done_criteria", "compat"]
            .iter()
            .map(|id| json!({"id": format!("spec:{id}"), "status": "ok", "checked": "Issue #3 を読んだ", "evidence": "本文に記載"}))
            .collect::<Vec<_>>())
    }

    #[tokio::test]
    async fn moving_a_phase_forward_needs_every_acceptance_item_ok_but_going_back_and_first_set_do_not() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Spec), ..Default::default() }).unwrap();
        let go = |extra: Value| {
            let mut a = json!({"state": "running", "status_line": "次へ", "phase": "design"});
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            a
        };
        let (err, res) = call(&core, McpScope::Task(t.id), "report", go(json!({}))).await;
        assert!(err);
        assert!(res.as_str().unwrap().contains("spec:behavior") || res.to_string().contains("behavior"), "{res}");
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().phase, Some(DevPhase::Spec), "受け取らなければ工程は進まない");

        let mut items = spec_ok();
        items[0]["status"] = json!("ng");
        items[0]["fix"] = json!("権限なしの時を決める");
        let (err, res) = call(&core, McpScope::Task(t.id), "report", go(json!({"acceptance": items}))).await;
        assert!(err && res.to_string().contains("直してから進める"), "{res}");

        // 工程を飛ばす時は飛ばす工程の分も要る
        let (err, res) =
            call(&core, McpScope::Task(t.id), "report", json!({"state": "running", "status_line": "実装へ", "phase": "implementation", "acceptance": spec_ok()})).await;
        assert!(err && res.to_string().contains("screens"), "{res}");

        // 戻すのは確かめない
        let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "running", "status_line": "戻す", "phase": "requirements"})).await;
        assert!(!err, "{res}");
        // 段階を踏まない・未決定のチケットに、実行役が段階を付けることはできない（踏む段階は実行役には決められない）
        let none = core.store.create_task(NewTask { title: "返信".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        let undecided = core.store.create_task(new_task_titled("未決定")).unwrap();
        for (u, why) in [(none, "段階を踏まない仕事なので"), (undecided, "踏む段階がまだ決まっていないので")] {
            let (err, res) = call(&core, McpScope::Task(u.id), "report", json!({"state": "running", "status_line": "実装中", "phase": "implementation"})).await;
            assert!(err && res.as_str().unwrap().contains(why) && res.as_str().unwrap().contains("state=needs_you"), "{res}");
            let after = core.store.get_task(u.id).unwrap().unwrap();
            assert_eq!((after.phase, after.plan), (None, u.plan));
        }
    }

    fn new_task_titled(title: &str) -> NewTask {
        NewTask { title: title.into(), ..Default::default() }
    }

    // ---- 仕事ごとに踏む段階が違う ----

    const PR: &str = "https://github.com/o/api/pull/7";

    /// 自動実行が ON の Core
    fn pr_core() -> SharedCore {
        let (core, _) = core_with_sink();
        core.store.update_settings(SettingsPatch { onboarding_done: Some(true), autopilot: Some(true), desktop_sessions: Some(false), ..Default::default() }).unwrap();
        core
    }

    fn open_pr(head: &str) -> crate::gate::OpenPr {
        crate::gate::OpenPr { url: PR.into(), title: "feat: 通知".into(), number: 7, repo: "o/api".into(), name: "api".into(), head_sha: head.into() }
    }

    /// 型の受け入れ要件（有効なもの）を全て ok で出す
    fn all_ok(stage: &str) -> Vec<Value> {
        let rules = crate::phases::default_rules();
        let rule = rules.iter().find(|r| r.phase.as_str() == stage).unwrap();
        rule.acceptance.iter().filter(|a| a.enabled).map(|a| acc(&format!("{stage}:{}", a.id), "ok")).collect()
    }

    /// 確認役が出す、レビューの全項目の結果（id は項目の id だけ）
    fn review_ok() -> Vec<Value> {
        crate::phases::default_rules()[5].acceptance.iter().map(|a| acc(&a.id, "ok")).collect()
    }

    fn stage_ids(t: &Task) -> Vec<&'static str> {
        t.stages().iter().map(|r| r.phase.as_str()).collect()
    }

    fn task_of(core: &SharedCore, id: i64) -> Task {
        core.store.get_task(id).unwrap().unwrap()
    }

    /// (a) 誤字の修正: 直す → レビュー。大きな並びを当てない
    #[tokio::test]
    async fn a_typo_fix_takes_two_stages_and_its_pr_is_reviewed_with_the_items_it_was_given() {
        let core = pr_core();
        let stages = json!([{ "label": "直す", "workflow": "誤字を直して PR を出す", "acceptance": [{ "title": "誤字が直っている", "how": "差分を読む" }] }, "review"]);
        let (err, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "README の誤字", "outcome": "利用者が迷わない", "stages": stages})).await;
        assert!(!err, "{res}");
        let id = res["id"].as_i64().unwrap();
        let t = task_of(&core, id);
        assert_eq!((stage_ids(&t), t.phase.map(|p| p.as_str())), (vec!["s1", "review"], Some("s1")));
        // 実行役が見る決まりは、この2段階だけ
        let (_, got) = call(&core, McpScope::Task(id), "get_task", json!({})).await;
        let guide = got["phaseGuide"].as_str().unwrap();
        assert!(guide.contains("直す → レビュー の順に進めます。今の段階は「直す」です") && guide.contains("s1:a1 誤字が直っている: 差分を読む") && !guide.contains("requirements:"), "{guide}");
        // 進行中に、利用者がレビューの型の受け入れ要件を書き換えても、このチケットのレビューは変わらない
        let mut types = core.store.get_settings().unwrap().phase_rules;
        types.iter_mut().find(|r| r.phase == DevPhase::Review).unwrap().acceptance.truncate(1);
        core.store.update_settings(SettingsPatch { phase_rules: Some(types), ..Default::default() }).unwrap();
        // 直す の要件だけで終えられる（最後のレビューは、終えた後に別の確認役が確かめる）
        let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "done", "status_line": "直した", "result": format!("PR {PR}")})).await;
        assert!(err && res.as_str().unwrap().contains("s1:a1"), "{res}");
        let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "done", "status_line": "直した", "result": format!("PR {PR}"), "acceptance": [acc("s1:a1", "ok")]})).await;
        assert!(!err, "{res}");
        assert_eq!((res["status"].as_str(), res["phase"].as_str()), (Some("done"), Some("s1")));

        // PR のレビューは、PR を出したチケットのレビューの段階の項目で確かめる（設定の型の今の項目ではない）
        let gate_id = crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap().expect("レビューを始める");
        let gate = task_of(&core, gate_id);
        assert_eq!((stage_ids(&gate), gate.phase.map(|p| p.as_str()), gate.source.as_str()), (vec!["review"], Some("review"), crate::gate::SOURCE_GATE));
        assert_eq!(gate.stages()[0], t.stages()[1], "レビューのチケットは、使う段階を自分で持つ");
        let items = review_ok();
        assert!(gate.detail.contains("id: outcome"), "{}", gate.detail);
        let (err, res) = call(&core, McpScope::Task(gate_id), "submit_pr_check", json!({"head": "aaaaaaa1", "summary": "api を確認", "items": [items[0]]})).await;
        assert!(err, "全項目が要る: {res}");
        let (err, res) = call(&core, McpScope::Task(gate_id), "submit_pr_check", json!({"head": "aaaaaaa1", "summary": "api を確認", "items": items})).await;
        assert!(!err, "{res}");
        // 画面には、レビューの結果がそのチケットのレビューの段階の下に、PR を出したチケットと結んで出る
        let view = crate::gate::checks_view(&core).unwrap();
        assert_eq!(view.links, vec![crate::models::PrLink { task_id: id, gate_task_id: gate_id }]);
        assert!(view.checks.iter().any(|c| c.task_id == gate_id && c.phase.as_str() == "review" && c.id == "outcome"));
        assert_eq!(checks(&core, id), vec![("s1:a1".to_string(), crate::models::CheckStatus::Ok)]);
    }

    /// レビューを踏まないと決めた仕事の PR は、レビューしない
    #[tokio::test]
    async fn a_pr_of_a_task_planned_without_a_review_is_not_reviewed() {
        let core = pr_core();
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "依存の更新", "outcome": "利用者が迷わない", "stages": ["implementation"]})).await;
        let id = res["id"].as_i64().unwrap();
        let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "done", "status_line": "x", "result": format!("PR {PR}"), "acceptance": all_ok("implementation")})).await;
        assert!(!err, "{res}");
        assert_eq!(crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap(), None);
        assert!(core.store.list_pr_gates().unwrap().is_empty());
        // 段階がまだ決まっていないチケットの PR と、チケットの無い PR は、設定の最初の確認役の型で確かめる
        let other = crate::gate::OpenPr { url: "https://github.com/o/api/pull/8".into(), number: 8, ..open_pr("bbbbbbb1") };
        let gate_id = crate::gate::review(&core, &other).unwrap().unwrap();
        assert_eq!(stage_ids(&task_of(&core, gate_id)), vec!["review"]);
    }

    /// (b) 大きな機能: 要求 → 仕様 → 設計 → 作る → レビュー → QA。レビュー待ちで止まり、通ったら QA へ進む
    #[tokio::test]
    async fn a_big_feature_waits_for_its_review_in_the_middle_then_goes_on_to_qa() {
        let core = pr_core();
        let stages = json!(["requirements", "spec", "design", "implementation", "review", "qa"]);
        let (err, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "通知の配信", "outcome": "利用者が迷わない", "stages": stages})).await;
        assert!(!err, "{res}");
        let id = res["id"].as_i64().unwrap();
        assert_eq!(stage_ids(&task_of(&core, id)), ["requirements", "spec", "design", "implementation", "review", "qa"]);
        let report = |args: Value| call(&core, McpScope::Task(id), "report", args);
        let (_, got) = call(&core, McpScope::Task(id), "get_task", json!({})).await;
        assert!(got["phaseGuide"].as_str().unwrap().contains("「レビュー」（別の確認役が PR を確かめる段階）の手前まで進めてください"), "{got}");
        // 要求 → 仕様 → 設計 → 作る（1段ずつ、その段階の要件を満たして進む）
        for (from, to) in [("requirements", "spec"), ("spec", "design"), ("design", "implementation")] {
            let (err, res) = report(json!({"state": "running", "status_line": to, "phase": to, "acceptance": all_ok(from)})).await;
            assert!(!err, "{from} → {to}: {res}");
        }
        let built = all_ok("implementation");
        let mut through: Vec<Value> = built.clone();
        through.extend(all_ok("qa"));

        // レビューを通さずに、その先（QA・完了）へは進めない。受け入れ要件を全部そろえても
        for args in [
            json!({"state": "running", "status_line": "QA へ", "phase": "qa", "acceptance": built}),
            json!({"state": "done", "status_line": "完了", "result": format!("PR {PR}"), "acceptance": through}),
        ] {
            let (err, res) = report(args).await;
            let text = res.as_str().unwrap_or_default().to_string();
            assert!(err && text.contains("「レビュー」（phase=review）は別の確認役が PR を確かめる段階で、まだ通っていません") && text.contains("pr_url"), "{res}");
        }
        assert_eq!(task_of(&core, id).phase.map(|p| p.as_str()), Some("implementation"));
        // レビューの段階に入るには、PR と、手前の段階の要件が要る
        let (err, res) = report(json!({"state": "running", "status_line": "レビューへ", "phase": "review", "acceptance": built})).await;
        assert!(err && res.as_str().unwrap().contains("pr_url に付けて"), "{res}");
        let (err, res) = report(json!({"state": "running", "status_line": "レビューへ", "phase": "review", "pr_url": PR})).await;
        assert!(err && res.as_str().unwrap().contains("implementation:tests"), "{res}");
        let (err, res) = report(json!({"state": "running", "status_line": "レビューへ", "phase": "review", "pr_url": PR, "acceptance": built})).await;
        assert!(!err, "{res}");
        // Belph が「レビュー待ち」で止める（実行役の言い回しに頼らない）
        assert_eq!((res["status"].as_str(), res["phase"].as_str()), (Some("blocked"), Some("review")));
        assert!(res["blocker"].as_str().unwrap().starts_with(crate::gate::REVIEW_WAIT_PREFIX) && res["next"].as_str().unwrap().contains("作業を終えて"), "{res}");
        assert_eq!(core.store.get_watch(id).unwrap().map(|w| w.url), Some(PR.to_string()));
        // 待っている間は、推進役も動かせない・Belph も進めない
        assert!(crate::automaton::push_task(&core, id, "QA を進めて", None).await.is_err());
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty());

        // PR のレビューは、まだ終わっていないチケット（result が無い）でも、出したチケットの段階で始まる
        let gate_id = crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap().expect("レビューを始める");
        assert_eq!(crate::gate::checks_view(&core).unwrap().links, vec![crate::models::PrLink { task_id: id, gate_task_id: gate_id }]);
        let verdict = |status: &str| {
            let mut items = review_ok();
            items[0]["status"] = json!(status);
            json!({"head": "aaaaaaa1", "summary": "api を確認", "items": items})
        };
        let finish = |core: &SharedCore| core.store.update_task(gate_id, TaskPatch { status: Some(TaskStatus::Done), result: Some("r".into()), ..Default::default() }).unwrap();
        // 要修正・人の確認が残る結論では進まない
        for status in ["ng", "human"] {
            let (err, res) = call(&core, McpScope::Task(gate_id), "submit_pr_check", verdict(status)).await;
            assert!(!err, "{res}");
            finish(&core);
            assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty(), "{status}");
            let (err, _) = report(json!({"state": "running", "status_line": "QA へ", "phase": "qa"})).await;
            assert!(err, "{status} では先へ進めない");
        }
        // 実行役が何か報告しても、レビュー待ちのまま（PR は覚えているので付け直さなくてよい）
        let (err, res) = report(json!({"state": "running", "status_line": "待っている"})).await;
        assert!(!err && res["status"] == "blocked", "{res}");

        // 全項目 ok で通ったら、Belph が QA へ進めて、実行役を再開させる
        let (err, res) = call(&core, McpScope::Task(gate_id), "submit_pr_check", verdict("ok")).await;
        assert!(!err, "{res}");
        finish(&core);
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![id]);
        let t = task_of(&core, id);
        assert_eq!(t.phase.map(|p| p.as_str()), Some("qa"));
        let queued = core.store.queued_work().unwrap();
        assert_eq!(queued.iter().map(|w| w.task_id).collect::<Vec<_>>(), vec![id]);
        assert!(queued[0].instructions.contains("「レビュー」のレビューが通った") && queued[0].instructions.contains("phase=qa"), "{}", queued[0].instructions);
        assert_eq!(core.store.get_watch(id).unwrap(), None);
        assert!(core.store.list_events(id, 50).unwrap().iter().any(|e| e.kind == "phase" && e.text == "レビュー → QA: レビューが通った"));
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty(), "1度だけ進める");
        // QA の要件を満たして終える
        let (err, res) = report(json!({"state": "done", "status_line": "完了", "result": "確かめた", "acceptance": all_ok("qa")})).await;
        assert!(!err, "{res}");
        assert_eq!((res["status"].as_str(), res["phase"].as_str()), (Some("done"), Some("qa")));
    }

    /// レビュー待ちは、レビューの仕組みが動かない時も、PR が閉じれば抜ける。人が手で完了にしたレビューでも抜ける
    #[tokio::test]
    async fn a_review_wait_also_ends_when_the_pr_is_merged_or_the_human_passes_the_review() {
        let core = pr_core();
        let stages = json!(["implementation", "review", "qa"]);
        let wait = |title: &'static str, pr: String| {
            let core = core.clone();
            let stages = stages.clone();
            async move {
                let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": title, "outcome": "利用者が迷わない", "stages": stages})).await;
                let id = res["id"].as_i64().unwrap();
                let args = json!({"state": "blocked", "status_line": "レビューへ", "blocker": "レビュー待ち", "phase": "review", "pr_url": pr, "acceptance": all_ok("implementation")});
                let (err, res) = call(&core, McpScope::Task(id), "report", args).await;
                assert!(!err && res["phase"] == "review" && res["status"] == "blocked", "blocked で出しても、要件を確かめてレビュー待ちにする: {res}");
                id
            }
        };
        // 自動実行が OFF: Belph の外でマージされたら進む
        core.store.update_settings(SettingsPatch { autopilot: Some(false), ..Default::default() }).unwrap();
        let merged = wait("外でマージ", "https://github.com/o/api/pull/8".into()).await;
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty());
        core.store
            .update_automaton(|st| {
                st.watched.insert("https://github.com/o/api/pull/8".into(), crate::models::WatchedState { state: "MERGED".into(), checks: "SUCCESS".into() });
            })
            .unwrap();
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![merged]);
        assert_eq!(task_of(&core, merged).phase.map(|p| p.as_str()), Some("qa"));
        assert!(core.store.queued_work().unwrap()[0].instructions.contains("PR がマージされた"));

        // 人がレビューのチケットを手で完了にした（マージ可と判断した）
        core.store.update_settings(SettingsPatch { autopilot: Some(true), ..Default::default() }).unwrap();
        let manual = wait("人が通す", PR.into()).await;
        let gate_id = crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap().unwrap();
        core.store.update_task(gate_id, TaskPatch { status: Some(TaskStatus::Done), result: Some(crate::gate::MANUAL_OK.into()), ..Default::default() }).unwrap();
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![manual]);

        // レビューが最後の段階のチケットが、レビューの段階に入って待っていたら、通った時に完了になる
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "最後がレビュー", "outcome": "利用者が迷わない", "stages": ["implementation", "review"]})).await;
        let last = res["id"].as_i64().unwrap();
        let pr9 = "https://github.com/o/api/pull/9";
        let (err, res) = call(&core, McpScope::Task(last), "report", json!({"state": "running", "status_line": "x", "phase": "review", "pr_url": pr9, "acceptance": all_ok("implementation")})).await;
        assert!(!err, "{res}");
        let gate9 = crate::gate::review(&core, &crate::gate::OpenPr { url: pr9.into(), number: 9, ..open_pr("ccccccc1") }).unwrap().unwrap();
        core.store.update_task(gate9, TaskPatch { status: Some(TaskStatus::Done), result: Some(crate::gate::MANUAL_OK.into()), ..Default::default() }).unwrap();
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![last]);
        assert_eq!(task_of(&core, last).status, TaskStatus::Done);
    }

    fn known(prs: &[crate::gate::OpenPr]) -> std::collections::BTreeMap<String, crate::gate::OpenPr> {
        prs.iter().map(|p| (p.url.clone(), p.clone())).collect()
    }

    /// PR が GitHub に見えるのは、チケットがその PR を報告するより先のことが多い。どちらが先でも、レビューはチケットの段階の項目で確かめる
    #[tokio::test]
    async fn a_review_started_before_the_task_reported_its_pr_is_redone_with_the_tasks_own_items() {
        let core = pr_core();
        let own_review = json!({ "label": "見てもらう", "verifier": "reviewer", "acceptance": [{ "title": "誤字が無い", "how": "差分を読む" }] });
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "文言の修正", "outcome": "利用者が迷わない", "stages": ["implementation", own_review, "qa"]})).await;
        let id = res["id"].as_i64().unwrap();
        assert_eq!(stage_ids(&task_of(&core, id)), ["implementation", "s1", "qa"]);
        // チケットが報告する前に PR が見えた: 出したチケットが分からないので、設定の型で始まる
        let gate_id = crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap().unwrap();
        assert_eq!(stage_ids(&task_of(&core, gate_id)), ["review"]);
        assert!(crate::gate::reconcile_reviews(&core, &known(&[open_pr("aaaaaaa1")])).unwrap().is_empty(), "チケットが分かるまでは、そのまま");
        // チケットが確認役の段階に入って PR を報告した: そのチケットの段階の項目で確認し直す（同じ head でも）
        let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "running", "status_line": "x", "phase": "s1", "pr_url": PR, "acceptance": all_ok("implementation")})).await;
        assert!(!err, "{res}");
        assert_eq!(crate::gate::reconcile_reviews(&core, &known(&[open_pr("aaaaaaa1")])).unwrap(), vec![gate_id]);
        let gate = task_of(&core, gate_id);
        assert_eq!((stage_ids(&gate), gate.status), (vec!["s1"], TaskStatus::Todo));
        assert!(gate.detail.contains("誤字が無い") && !gate.detail.contains("id: system"), "{}", gate.detail);
        assert!(crate::gate::reconcile_reviews(&core, &known(&[open_pr("aaaaaaa1")])).unwrap().is_empty(), "そろった後は何もしない");
        // 設定の型の項目で出した結果は受け取らない。チケットの段階の項目で通ると、次の段階へ進む
        let (err, _) = call(&core, McpScope::Task(gate_id), "submit_pr_check", json!({"head": "aaaaaaa1", "summary": "見た", "items": review_ok()})).await;
        assert!(err);
        let (err, res) = call(&core, McpScope::Task(gate_id), "submit_pr_check", json!({"head": "aaaaaaa1", "summary": "見た", "items": [acc("a1", "ok")]})).await;
        assert!(!err, "{res}");
        core.store.update_task(gate_id, TaskPatch { status: Some(TaskStatus::Done), result: Some("r".into()), ..Default::default() }).unwrap();
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![id]);
        assert_eq!(task_of(&core, id).phase.map(|p| p.as_str()), Some("qa"));
    }

    #[tokio::test]
    async fn a_pr_of_a_task_without_stages_is_still_reviewed_with_the_reviewer_type() {
        let core = pr_core();
        // 段階を踏まないチケット（移行した前からのチケットも）の PR は、設定の確認役の型で確かめる
        core.store.create_task(NewTask { title: "CI を直す".into(), source_url: Some(PR.into()), plan: Some(vec![]), ..Default::default() }).unwrap();
        let gate_id = crate::gate::review(&core, &open_pr("aaaaaaa1")).unwrap().unwrap();
        assert_eq!(stage_ids(&task_of(&core, gate_id)), ["review"]);
        assert!(crate::gate::reconcile_reviews(&core, &known(&[open_pr("aaaaaaa1")])).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_review_wait_ends_for_the_human_when_the_pr_is_closed_unmerged_and_for_the_worker_when_the_stages_change() {
        let core = pr_core();
        let waiting = |title: &'static str, pr: &'static str| {
            let core = core.clone();
            async move {
                let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": title, "outcome": "利用者が迷わない", "stages": ["implementation", "review", "qa"]})).await;
                let id = res["id"].as_i64().unwrap();
                let (err, res) = call(&core, McpScope::Task(id), "report", json!({"state": "running", "status_line": "x", "phase": "review", "pr_url": pr, "acceptance": all_ok("implementation")})).await;
                assert!(!err, "{res}");
                id
            }
        };
        // マージされずにクローズ: 通ったことにせず、人に回す
        let closed = waiting("クローズ", "https://github.com/o/api/pull/8").await;
        core.store
            .update_automaton(|st| {
                st.watched.insert("https://github.com/o/api/pull/8".into(), crate::models::WatchedState { state: "CLOSED".into(), checks: String::new() });
            })
            .unwrap();
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![closed]);
        let t = task_of(&core, closed);
        assert_eq!((t.status, t.phase.map(|p| p.as_str())), (TaskStatus::NeedsYou, Some("review")));
        assert!(t.needs.unwrap().contains("マージされずにクローズ") && core.store.get_watch(closed).unwrap().is_none());
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty());

        // 待っている間に、秘書が今の段階を先へ動かした（人が自分でレビューした、など）: 待つのをやめて再開させる
        let moved = waiting("動かした", PR).await;
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": moved, "phase": "qa"})).await;
        assert!(!err, "{res}");
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![moved]);
        let t = task_of(&core, moved);
        assert!(!t.blocker.unwrap().starts_with(crate::gate::REVIEW_WAIT_PREFIX) && core.store.get_watch(moved).unwrap().is_none());
        assert!(core.store.queued_work().unwrap().iter().any(|w| w.task_id == moved && w.instructions.contains("踏む段階（か今の段階）が変わった")));
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty());
        // 段階を決め直して、レビューの段階が無くなった時も同じ
        let replanned = waiting("決め直した", "https://github.com/o/api/pull/9").await;
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": replanned, "stages": ["implementation", "qa"]})).await;
        assert!(!err, "{res}");
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![replanned]);
        // 報告したばかりの実行役がまだ動いているチケットは、止まってから動かす（順番待ちに入れても、動いているチケットの分は捨てられる）
        let busy = waiting("まだ動いている", "https://github.com/o/api/pull/10").await;
        core.store
            .update_automaton(|st| {
                st.watched.insert("https://github.com/o/api/pull/10".into(), crate::models::WatchedState { state: "MERGED".into(), checks: String::new() });
            })
            .unwrap();
        let run = core.runs.try_register_task(busy, crate::runner::RunControl::new()).unwrap();
        assert!(crate::gate::advance_reviewed(&core).unwrap().is_empty());
        core.runs.unregister_task(busy, run);
        assert_eq!(crate::gate::advance_reviewed(&core).unwrap(), vec![busy]);
    }

    /// (c) 調査（段階なし）が途中で開発になる: 段階を足せるのは秘書・推進役。実行役の report では足せない
    #[tokio::test]
    async fn an_investigation_becomes_development_when_the_secretary_or_pusher_gives_it_stages() {
        let (core, _) = core_with_sink();
        let (_, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "配信が遅い原因を調べる", "stages": []})).await;
        let id = res["id"].as_i64().unwrap();
        assert_eq!((task_of(&core, id).plan, task_of(&core, id).phase), (Some(vec![]), None));
        let report = |args: Value| call(&core, McpScope::Task(id), "report", args);
        let (err, res) = report(json!({"state": "running", "status_line": "調べている"})).await;
        assert!(!err, "{res}");
        assert!(res.get("phaseGuide").is_none());

        // 調べたら直す必要があると分かった。実行役は段階を足せない（report でも、ほかの道具でも）
        let (err, res) = report(json!({"state": "running", "status_line": "直す", "phase": "implementation", "acceptance": all_ok("implementation")})).await;
        assert!(err && res.as_str().unwrap().contains("踏む段階は実行役には決められません"), "{res}");
        for tool in ["update_task", "plan_task"] {
            let (err, res) = call(&core, McpScope::Task(id), tool, json!({"id": id, "stages": ["implementation"]})).await;
            assert!(err && res.as_str().unwrap().contains("ここでは使えません"), "{tool}: {res}");
        }
        assert_eq!(task_of(&core, id).plan, Some(vec![]));
        // 人に回す。段階を決め直すのは推進役（か秘書・人）
        let (err, _) = report(json!({"state": "needs_you", "status_line": "直す必要がある", "needs": "原因はインデックス不足。直すなら実装とレビューの段階が要る"})).await;
        assert!(!err);
        let stages = json!([{ "label": "インデックスを足す", "acceptance": [{ "title": "遅いクエリが速くなった", "how": "EXPLAIN を見る" }] }, "review"]);
        let (err, res) = call(&core, McpScope::Agent("pusher".into()), "update_task", json!({"id": id, "stages": stages})).await;
        assert!(!err, "{res}");
        let t = task_of(&core, id);
        assert_eq!((stage_ids(&t), t.phase.map(|p| p.as_str())), (vec!["s1", "review"], Some("s1")));
        assert!(core.store.list_events(id, 50).unwrap().iter().any(|e| e.kind == "phase" && e.text == "AI エージェントが段階を決めた: インデックスを足す → レビュー（今はインデックスを足す）"));
        // ここからは段階の決まりに従う: 要件を満たさずには終えられない
        let (_, got) = call(&core, McpScope::Task(id), "get_task", json!({})).await;
        assert!(got["phaseGuide"].as_str().unwrap().contains("s1:a1 遅いクエリが速くなった"), "{got}");
        let (err, res) = report(json!({"state": "done", "status_line": "直した", "result": "PR"})).await;
        assert!(err && res.as_str().unwrap().contains("s1:a1"), "{res}");
        let (err, res) = report(json!({"state": "done", "status_line": "直した", "result": "PR", "acceptance": [acc("s1:a1", "ok")]})).await;
        assert!(!err, "{res}");

        // 秘書が並びを決め直す時: 残る段階の結果は残り、外した段階の結果は消える。今の段階が外れたら最初の段階へ
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Todo), ..Default::default() }).unwrap();
        let again = json!(["s1", { "label": "負荷を確かめる", "acceptance": [{ "title": "本番相当の負荷で確かめた" }] }, "review"]);
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": id, "stages": again, "phase": "s2"})).await;
        assert!(!err, "{res}");
        assert_eq!((stage_ids(&task_of(&core, id)), res["phase"].as_str()), (vec!["s1", "s2", "review"], Some("s2")));
        assert_eq!(checks(&core, id), vec![("s1:a1".to_string(), crate::models::CheckStatus::Ok)]);
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": id, "stages": ["implementation", "review"]})).await;
        assert!(!err, "{res}");
        assert_eq!((res["phase"].as_str(), checks(&core, id).len()), (Some("implementation"), 0));
        // PR のレビュー・修正のチケットが踏む段階は変えられない
        let gate = core.store.create_task(NewTask { title: "レビュー".into(), source: Some(crate::gate::SOURCE_GATE.into()), phase: Some(DevPhase::Review), ..Default::default() }).unwrap();
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": gate.id, "stages": []})).await;
        assert!(err && res.as_str().unwrap().contains("変えられません"), "{res}");
    }

    /// 段階を踏む仕事は、アウトカムを決めずに始められない。決めたアウトカムは、チケットの内容の先頭に残る
    #[tokio::test]
    async fn work_with_stages_needs_an_outcome_and_keeps_it_at_the_top_of_the_ticket() {
        let (core, _) = core_with_sink();
        let planner = || McpScope::Agent("planner".into());
        let t = core.store.create_task(NewTask { title: "送料の初期値を直す".into(), detail: "初期値を直す".into(), ..Default::default() }).unwrap();
        for outcome in [json!(null), json!(" ")] {
            let (err, res) = call(&core, planner(), "plan_task", json!({"id": t.id, "stages": ["implementation"], "outcome": outcome})).await;
            assert!(err && res.as_str().unwrap().contains("outcome に"), "{res}");
        }
        assert!(core.store.get_task(t.id).unwrap().unwrap().plan.is_none(), "断った時は段階も決めない");
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": t.id, "stages": ["implementation"], "outcome": "学生に送料を請求しない"})).await;
        assert!(!err, "{res}");
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().detail, "## アウトカム\n学生に送料を請求しない\n\n## 元の依頼\n初期値を直す");

        let (err, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "直す", "stages": ["implementation"]})).await;
        assert!(err && res.as_str().unwrap().contains("outcome に"), "{res}");
        let (err, _) = call(&core, McpScope::Secretary, "create_task", json!({"title": "返信する", "stages": []})).await;
        assert!(!err, "段階を踏まない仕事には求めない");
    }

    /// 計画役が決められない時は、聞きたいことがそのまま人に届く
    #[tokio::test]
    async fn the_planner_hands_its_question_to_the_human() {
        let (core, _) = core_with_sink();
        let planner = || McpScope::Agent("planner".into());
        let t = core.store.create_task(new_task_titled("画面を直す")).unwrap();
        for args in [json!({"id": t.id}), json!({"id": t.id, "stages": [], "question": "どの画面ですか"})] {
            let (err, res) = call(&core, planner(), "plan_task", args).await;
            assert!(err && res.as_str().unwrap().contains("どちらか1つ"), "{res}");
        }
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": t.id, "question": "どの画面ですか"})).await;
        assert!(!err, "{res}");
        let asked = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((asked.status, asked.plan.is_none()), (TaskStatus::NeedsYou, true));
        let needs = asked.needs.unwrap();
        assert!(needs.starts_with(crate::prompts::PLAN_NEEDS_PREFIX) && needs.contains("どの画面ですか"), "{needs}");
    }

    /// 実行役に渡すと決まった後に止めたチケットは、空きができても動き出さない
    #[tokio::test]
    async fn a_ticket_stopped_while_queued_leaves_the_queue() {
        let (core, _) = core_with_sink();
        let queued = |title: &str| {
            let t = core.store.create_task(new_task_titled(title)).unwrap();
            core.store.queue_work(t.id, "push", "続ける").unwrap();
            t.id
        };
        let (blocked, stopped, handed, kept) = (queued("ブロック"), queued("停止"), queued("人に回す"), queued("そのまま"));
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": blocked, "status": "blocked", "blocker": "着手しない"})).await;
        assert!(!err, "{res}");
        orchestrator::stop_task(&core, stopped, None).await.unwrap();
        crate::automaton::hand_off_task(&core, handed, "決めてください").unwrap();
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": kept, "priority": 2})).await;
        assert!(!err, "{res}");
        assert_eq!(core.store.queued_work().unwrap().iter().map(|w| w.task_id).collect::<Vec<_>>(), vec![kept]);
    }

    /// 計画役の道具: 未決定のチケットにだけ、段階を決める
    #[tokio::test]
    async fn the_planner_decides_stages_only_for_undecided_tasks() {
        let (core, _) = core_with_sink();
        let planner = || McpScope::Agent("planner".into());
        let names = tool_names(&rpc(&core, planner(), "tools/list", json!({})).await);
        assert_eq!(names, ["get_task", "plan_task", "get_profile", "approve"], "計画役は段階を決めるだけ");
        let t = core.store.create_task(new_task_titled("ログの文言を直す")).unwrap();
        let stages = json!([{ "label": "直す", "acceptance": [{ "title": "文言が直っている" }] }]);
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": t.id, "outcome": "利用者が迷わない", "stages": stages})).await;
        assert!(!err, "{res}");
        assert_eq!((res["plan"][0]["phase"].as_str(), res["phase"].as_str()), (Some("s1"), Some("s1")));
        assert!(core.store.list_events(t.id, 20).unwrap().iter().any(|e| e.text == "計画役が段階を決めた: 直す（今は直す）"));
        // 決まった後は、計画役は変えられない
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": t.id, "stages": []})).await;
        assert!(err && res.as_str().unwrap().contains("すでに決まっています（s1=直す）"), "{res}");
        // 段階を踏まない仕事と決めるのも、決めたうち
        let u = core.store.create_task(new_task_titled("返信する")).unwrap();
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": u.id, "stages": []})).await;
        assert!(!err && res["plan"] == json!([]), "{res}");
        let (err, res) = call(&core, planner(), "plan_task", json!({"id": u.id, "outcome": "利用者が迷わない", "stages": ["qa"]})).await;
        assert!(err && res.as_str().unwrap().contains("段階を踏まない仕事"), "{res}");
        // 推進役など、道具に plan_task を持たない AI エージェントは使えない
        let (err, _) = call(&core, McpScope::Agent("pusher".into()), "plan_task", json!({"id": u.id, "stages": []})).await;
        assert!(err);
    }

    #[tokio::test]
    async fn done_on_a_dev_task_needs_acceptance_up_to_qa_except_for_pr_review_tasks() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Qa), ..Default::default() }).unwrap();
        let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "done", "status_line": "完了", "result": "PR"})).await;
        assert!(err && res.to_string().contains("qa:exercised"), "{res}");
        let qa: Vec<Value> = ["exercised", "verified", "report"]
            .iter()
            .map(|id| json!({"id": format!("qa:{id}"), "status": "ok", "checked": "gh pr checks 3", "evidence": "全て pass"}))
            .collect();
        let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "done", "status_line": "完了", "result": "PR", "acceptance": qa.clone()})).await;
        assert!(!err, "{res}");

        // 実装の途中から QA まで満たして終えたら、工程は QA まで済んだことになる
        let i = core.store.create_task(NewTask { title: "画面".into(), phase: Some(DevPhase::Implementation), ..Default::default() }).unwrap();
        let mut all = qa;
        all.extend(["tests", "pr"].iter().map(|id| json!({"id": format!("implementation:{id}"), "status": "ok", "checked": "go test", "evidence": "pass"})));
        let (err, res) = call(&core, McpScope::Task(i.id), "report", json!({"state": "done", "status_line": "完了", "result": "PR", "acceptance": all})).await;
        assert!(!err, "{res}");
        assert_eq!((res["status"].as_str(), res["phase"].as_str()), (Some("done"), Some("qa")));

        let g = core
            .store
            .create_task(NewTask { title: "レビュー".into(), source: Some(crate::gate::SOURCE_GATE.into()), phase: Some(DevPhase::Qa), ..Default::default() })
            .unwrap();
        let (err, res) = call(&core, McpScope::Task(g.id), "report", json!({"state": "done", "status_line": "完了", "result": "マージ可"})).await;
        assert!(!err, "検品は PR レビューの項目で確かめる: {res}");
    }

    #[tokio::test]
    async fn a_human_item_goes_to_the_human_as_needs_you_without_advancing_the_phase() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "画面".into(), phase: Some(DevPhase::Design), ..Default::default() }).unwrap();
        let human = json!([{"id": "design:screens", "status": "human", "checked": "Figma を見た", "evidence": "空の時の案が2つ", "fix": "どちらにするか"}]);
        // 断られた理由どおりに state だけ needs_you にして出し直しても通る（phase・acceptance が付いたままでも）
        let (err, res) = call(
            &core,
            McpScope::Task(t.id),
            "report",
            json!({"state": "needs_you", "status_line": "確認待ち", "needs": "空の時の表示を A か B か", "phase": "implementation", "acceptance": human}),
        )
        .await;
        assert!(!err, "{res}");
        assert_eq!((res["status"].as_str(), res["phase"].as_str()), (Some("needs_you"), Some("design")), "工程は進めない");
    }

    #[tokio::test]
    async fn a_worker_cannot_drop_its_stages_and_hands_the_decision_to_the_human() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "機能".into(), phase: Some(DevPhase::Requirements), ..Default::default() }).unwrap();
        // 段階を外して終えると受け入れ要件を飛ばせるので、実行役には外させない
        for state in ["running", "done"] {
            let args = json!({"state": state, "status_line": "x", "result": "作らない", "phase": "", "phase_note": "既存の画面で足りる"});
            let (err, res) = call(&core, McpScope::Task(t.id), "report", args).await;
            assert!(err && res.as_str().unwrap().contains("実行役には変えられません") && res.as_str().unwrap().contains("state=needs_you"), "{res}");
        }
        let after = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!((after.phase, after.plan.map(|p| p.len())), (Some(DevPhase::Requirements), Some(6)));
        // 人に回すのは受け取る
        let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "needs_you", "status_line": "x", "needs": "既存の画面で足りる。作らないでよいか"})).await;
        assert!(!err, "{res}");
        // 段階を踏まないチケットの phase="" は、何もせずに通す
        let u = core.store.create_task(NewTask { title: "返信".into(), plan: Some(vec![]), ..Default::default() }).unwrap();
        let (err, res) = call(&core, McpScope::Task(u.id), "report", json!({"state": "done", "status_line": "x", "result": "返した", "phase": ""})).await;
        assert!(!err, "{res}");
    }

    #[tokio::test]
    async fn closed_tasks_say_so() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "機能".into(), phase: Some(DevPhase::Spec), status: Some(TaskStatus::Todo), ..Default::default() }).unwrap();
        core.store.update_task(t.id, crate::models::TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "running", "status_line": "x", "phase": "design"})).await;
        assert!(err && res.to_string().contains("すでに完了"), "{res}");
    }

    #[tokio::test]
    async fn acceptance_without_moving_the_phase_forward_is_refused_instead_of_dropped() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "仕様".into(), phase: Some(DevPhase::Spec), ..Default::default() }).unwrap();
        for phase in [json!("spec"), Value::Null] {
            let (err, res) = call(&core, McpScope::Task(t.id), "report", json!({"state": "running", "status_line": "x", "phase": phase, "acceptance": spec_ok()})).await;
            assert!(err && res.to_string().contains("進む先の段階（今は spec。"), "{res}");
        }
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().phase, Some(DevPhase::Spec));
    }

    #[tokio::test]
    async fn pr_review_tasks_get_no_phase_guide() {
        let (core, _) = core_with_sink();
        let g = core
            .store
            .create_task(NewTask { title: "レビュー".into(), source: Some(crate::gate::SOURCE_GATE.into()), phase: Some(DevPhase::Qa), ..Default::default() })
            .unwrap();
        let (_, res) = call(&core, McpScope::Task(g.id), "get_task", json!({})).await;
        assert!(res.get("phaseGuide").is_none(), "{res}");
    }

    #[tokio::test]
    async fn workers_see_the_phase_guide_in_get_task() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "通知".into(), phase: Some(DevPhase::Implementation), ..Default::default() }).unwrap();
        let (_, res) = call(&core, McpScope::Task(t.id), "get_task", json!({})).await;
        assert!(res["phaseGuide"].as_str().unwrap().contains("今の段階は「実装」です"));
        let (_, res) = call(&core, McpScope::Secretary, "get_task", json!({"id": t.id})).await;
        assert!(res.get("phaseGuide").is_none(), "秘書には要らない");
        let (_, res) = call(&core, McpScope::Agent("dev_pusher".into()), "get_task", json!({"id": t.id})).await;
        assert!(res["phaseGuide"].as_str().unwrap().contains("今の段階は「実装」です"), "推進役は受け入れ要件から次の一手を決める");
    }

    #[tokio::test]
    async fn create_task_rejects_invalid_values_in_japanese() {
        let (core, _) = core_with_sink();
        for args in [
            json!({"title": "a", "executor": "robot"}),
            json!({"title": "a", "status": "running"}),
            json!({"title": "a", "priority": 5}),
            json!({"title": "a", "due": "来週"}),
            json!({"title": "a", "phase": "deploy"}),
            json!({"title": "   "}),
        ] {
            let (err, body) = call(&core, McpScope::Secretary, "create_task", args.clone()).await;
            assert!(err, "{args}");
            assert!(body.as_str().unwrap().starts_with("エラー: "), "{body}");
        }
        assert!(core.store.list_tasks(None, true).unwrap().is_empty());
    }

    #[tokio::test]
    async fn move_task_reorders_within_the_column() {
        let (core, sink) = core_with_sink();
        let ids: Vec<i64> = ["a", "b", "c"]
            .iter()
            .map(|t| core.store.create_task(NewTask { title: (*t).into(), ..Default::default() }).unwrap().id)
            .collect();
        // 別の列（ブロック中）の先頭は「一番上に」の基準にしない
        let blocked = core.store.create_task(NewTask { title: "x".into(), status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        core.store.move_task(blocked.id, Some(ids[0])).unwrap();
        let titles = |core: &SharedCore| -> Vec<String> {
            core.store.list_tasks(Some(&[TaskStatus::Todo]), false).unwrap().into_iter().map(|t| t.title).collect()
        };

        let (err, res) = call(&core, McpScope::Secretary, "move_task", json!({"id": ids[2], "to": "top"})).await;
        assert!(!err, "{res}");
        assert_eq!(titles(&core), ["c", "a", "b"]);
        call(&core, McpScope::Secretary, "move_task", json!({"id": ids[2], "to": "bottom"})).await;
        assert_eq!(titles(&core), ["a", "b", "c"]);
        call(&core, McpScope::Secretary, "move_task", json!({"id": ids[2], "before_id": ids[1]})).await;
        assert_eq!(titles(&core), ["a", "c", "b"]);
        assert!(sink.names().contains(&"tasks-changed".to_string()));
        // list_tasks も並び順で返す
        let (_, list) = call(&core, McpScope::Secretary, "list_tasks", json!({"status": ["todo"]})).await;
        let listed: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap()).collect();
        assert_eq!(listed, ["a", "c", "b"]);

        let (err, msg) = call(&core, McpScope::Secretary, "move_task", json!({"id": ids[0]})).await;
        assert!(err, "{msg}");
        let (err, _) = call(&core, McpScope::Secretary, "move_task", json!({"id": ids[0], "to": "middle"})).await;
        assert!(err);
        // 収集役・worker には並べ替えさせない
        let (err, _) = call(&core, McpScope::Agent("collector".into()), "move_task", json!({"id": ids[0], "to": "top"})).await;
        assert!(err);
    }

    #[tokio::test]
    async fn update_task_away_from_running_stops_the_worker_first() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "走っている".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let control = crate::runner::RunControl::new();
        core.runs.try_register_task(t.id, control.clone()).unwrap();
        // 本物のプロセスの代わり: kill されたら終了したことにする
        let c = control.clone();
        tokio::spawn(async move {
            while !c.is_killed() {
                tokio::task::yield_now().await;
            }
            c.mark_exited();
        });
        let (err, res) = call(&core, McpScope::Secretary, "update_task", json!({"id": t.id, "status": "dropped"})).await;
        assert!(!err, "{res}");
        assert_eq!(res["status"], "dropped");
        assert!(control.is_killed());
        assert!(!core.runs.is_task_running(t.id));
        // 遅れて届いた worker の報告で生き返らない
        let late = crate::orchestrator::WorkerReport {
            state: TaskStatus::Done,
            status_line: "完了".into(),
            needs: None,
            blocker: None,
            result: None,
            phase: None,
            phase_note: None,
        };
        assert!(crate::orchestrator::apply_report(&core, t.id, late).is_err());
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Dropped);
    }

    #[tokio::test]
    async fn update_task_records_status_change_and_clears_with_empty_string() {
        let (core, sink) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "a".into(), blocker: Some("権限待ち".into()), ..Default::default() }).unwrap();
        let (err, res) = call(
            &core,
            McpScope::Secretary,
            "update_task",
            json!({"id": t.id, "status": "done", "result": "自分でやった", "blocker": ""}),
        )
        .await;
        assert!(!err, "{res}");
        assert_eq!(res["status"], "done");
        assert_eq!(res["blocker"], Value::Null);
        let events = core.store.list_events(t.id, 10).unwrap();
        assert_eq!(events.last().unwrap().kind, "status");
        assert_eq!(events.last().unwrap().text, "新着 → 完了");
        assert!(sink.names().contains(&"tasks-changed".to_string()));

        // 状態が変わらなければ履歴は増えない
        call(&core, McpScope::Secretary, "update_task", json!({"id": t.id, "title": "b"})).await;
        assert_eq!(core.store.list_events(t.id, 10).unwrap().len(), 1);
        let (err, _) = call(&core, McpScope::Secretary, "update_task", json!({"id": 999, "title": "x"})).await;
        assert!(err);
    }

    #[tokio::test]
    async fn list_tasks_is_brief_and_filters() {
        let (core, _) = core_with_sink();
        let a = core.store.create_task(NewTask { title: "a".into(), ..Default::default() }).unwrap();
        let b = core.store.create_task(NewTask { title: "b".into(), ..Default::default() }).unwrap();
        core.store.update_task(b.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();

        let (_, open) = call(&core, McpScope::Agent("collector".into()), "list_tasks", json!({})).await;
        let open = open.as_array().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["id"], a.id);
        assert_eq!(open[0]["hasSession"], false);
        assert!(open[0].get("detail").is_none(), "一覧は簡潔な形");
        let (_, all) = call(&core, McpScope::Secretary, "list_tasks", json!({"include_closed": true})).await;
        assert_eq!(all.as_array().unwrap().len(), 2);
        let (_, done) = call(&core, McpScope::Secretary, "list_tasks", json!({"status": ["done"]})).await;
        assert_eq!(done[0]["id"], b.id);
        let (err, _) = call(&core, McpScope::Secretary, "list_tasks", json!({"status": ["doing"]})).await;
        assert!(err);
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn the_secretary_sees_why_a_task_stopped_in_its_conversation() {
        let dir = std::env::temp_dir().join(format!("belph-conv-{}", uuid::Uuid::new_v4()));
        let proj = dir.join(".claude/projects/-repo");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("sid-9.jsonl"),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"git push -u origin fix/x"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"Permission for this action was denied by the Claude Code auto mode classifier. Reason: [Destructive or Unwanted Actions]."}]}}"#,
        )
        .unwrap();
        let core = crate::state::testing::core_with_fake_claude(&dir, "exit 0");
        let t = core.store.create_task(NewTask { title: "push".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { session_id: Some("sid-9".into()), ..Default::default() }).unwrap();
        let bare = core.store.create_task(NewTask { title: "未着手".into(), ..Default::default() }).unwrap();

        let (_, res) = call(&core, McpScope::Secretary, "get_task", json!({"id": t.id})).await;
        let conv = res["conversation"].as_str().unwrap();
        assert!(conv.contains("[エラー] Permission for this action was denied by the Claude Code auto mode classifier"), "{conv}");
        assert!(conv.contains("git push -u origin fix/x"), "{conv}");
        let (_, res) = call(&core, McpScope::Secretary, "get_task", json!({"id": bare.id})).await;
        assert!(res.get("conversation").is_none(), "会話の無いチケットには付けない");
    }

    #[tokio::test]
    async fn get_task_defaults_to_own_task_in_task_scope() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "mine".into(), ..Default::default() }).unwrap();
        core.store.add_event(t.id, "note", "メモ").unwrap();
        let (_, res) = call(&core, McpScope::Task(t.id), "get_task", json!({})).await;
        assert_eq!(res["task"]["title"], "mine");
        assert_eq!(res["events"][0]["text"], "メモ");
        let (err, _) = call(&core, McpScope::Secretary, "get_task", json!({})).await;
        assert!(err, "秘書は id 必須");
    }

    #[tokio::test]
    async fn save_profile_saves_what_was_given_but_cannot_finish_the_onboarding() {
        let (core, sink) = core_with_sink();
        let (_, p) = call(&core, McpScope::Secretary, "get_profile", json!({})).await;
        assert_eq!(p["onboardingDone"], false);
        assert_eq!(p["lastWakeAt"], Value::Null);

        // 初期設定を終えるのは画面。アシスタントが途中で終わりにすると、決める前に AI エージェントが起き始める
        let args = json!({"work_profile": "# 仕事\nAPI 開発", "onboarding_done": true, "max_parallel": 2});
        let (err, saved) = call(&core, McpScope::Secretary, "save_profile", args).await;
        assert!(!err, "{saved}");
        assert_eq!(saved["workProfile"], "# 仕事\nAPI 開発");
        assert_eq!(saved["maxParallel"], 2);
        assert!(sink.names().contains(&"settings-changed".to_string()));
        assert_eq!(saved["onboardingDone"], false);
        assert!(!core.store.get_settings().unwrap().onboarding_done);
        assert!(toasts(&sink).is_empty());
    }

    fn emitted(sink: &crate::events::RecordingSink, name: &str) -> Vec<Value> {
        sink.events.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, p)| p.clone()).collect()
    }

    #[tokio::test]
    async fn show_settings_tells_the_screen_what_to_open_and_changes_nothing() {
        let (core, sink) = core_with_sink();
        let before = core.store.get_settings().unwrap();
        let (err, _) = call(&core, McpScope::Secretary, "show_settings", json!({"part": "stages", "phase": "review"})).await;
        assert!(!err);
        let (err, _) = call(&core, McpScope::Secretary, "show_settings", json!({"part": "automation", "node": "pr_loop"})).await;
        assert!(!err);
        let (err, _) = call(&core, McpScope::Secretary, "show_settings", json!({"part": "autonomy"})).await;
        assert!(!err);
        assert_eq!(
            emitted(&sink, "personalize-show"),
            vec![json!({"part": "stages", "phase": "review"}), json!({"part": "automation", "node": "pr_loop"}), json!({"part": "autonomy"})]
        );
        // 無い段階・無いノード・無い画面は、画面を出さずに断る
        for args in [json!({"part": "stages", "phase": "nope"}), json!({"part": "automation", "node": "nope"}), json!({"part": "everything"})] {
            let (err, msg) = call(&core, McpScope::Secretary, "show_settings", args.clone()).await;
            assert!(err, "{args}: {msg}");
        }
        assert_eq!(emitted(&sink, "personalize-show").len(), 3);
        assert_eq!(serde_json::to_value(core.store.get_settings().unwrap()).unwrap(), serde_json::to_value(before).unwrap());
        // 実行役には無い
        let (err, _) = call(&core, McpScope::Task(1), "show_settings", json!({"part": "autonomy"})).await;
        assert!(err);
    }

    #[tokio::test]
    async fn only_the_secretary_can_read_and_change_the_personalization() {
        let (core, sink) = core_with_sink();
        let sec = rpc(&core, McpScope::Secretary, "tools/list", json!({})).await;
        for name in ["get_personalization", "update_stage_type", "update_node", "edit_automation", "show_settings"] {
            let def = sec["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name} が秘書の道具に無い"));
            assert!(!def["description"].as_str().unwrap().is_empty() && !def["inputSchema"]["properties"].as_object().unwrap().is_empty(), "{name} の定義がある");
        }
        let calls = [
            ("get_personalization", json!({"part": "stages"})),
            ("save_profile", json!({"autonomy": "何でも自分で決める"})),
            ("update_stage_type", json!({"phase": "qa", "cautions": "x"})),
            ("update_node", json!({"id": "pr_loop", "enabled": false})),
            ("edit_automation", json!({"remove_nodes": ["pr_loop"]})),
        ];
        for scope in [McpScope::Agent("collector".into()), McpScope::Agent("pusher".into()), McpScope::Task(1), McpScope::Desktop] {
            let offered = tool_names(&rpc(&core, scope.clone(), "tools/list", json!({})).await);
            for (name, args) in &calls {
                assert!(!offered.contains(&name.to_string()), "{scope:?} に {name} を出さない");
                let (err, body) = call(&core, scope.clone(), name, args.clone()).await;
                assert!(err && body.as_str().unwrap().contains("ここでは使えません"), "{scope:?} {name}: {body}");
            }
        }
        assert_eq!(core.store.get_settings().unwrap(), crate::models::Settings::default());
        assert_eq!(core.store.get_workflow().unwrap(), None);
        assert!(sink.names().is_empty(), "断った時は何も知らせない");
    }

    #[tokio::test]
    async fn the_secretary_saves_the_autonomy_policy_and_reads_it_back() {
        let (core, sink) = core_with_sink();
        let default = crate::prompts::default_auto_prompts().autonomy;
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "autonomy"})).await;
        assert_eq!(read, json!({"autonomy": default, "isDefault": true}), "保存が無ければ既定の全文");

        call(&core, McpScope::Secretary, "save_profile", json!({"work_profile": "## 役割\nネット書店の注文 API の開発"})).await;
        let policy = format!("{default}\n- 返金の金額は自分で決めず、人に聞く。");
        let (err, saved) = call(&core, McpScope::Secretary, "save_profile", json!({"autonomy": policy})).await;
        assert!(!err, "{saved}");
        let s = core.store.get_settings().unwrap();
        assert_eq!(s.auto_prompts.autonomy, policy);
        assert_eq!((s.work_profile.as_str(), s.onboarding_done, s.autopilot), ("## 役割\nネット書店の注文 API の開発", false, true), "渡さなかった設定は残る");
        assert_eq!(emitted(&sink, "settings-changed").last().unwrap()["autoPrompts"]["autonomy"], json!(policy));
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "autonomy"})).await;
        assert_eq!(read, json!({"autonomy": policy, "isDefault": false}));

        // autonomy を渡さない保存は、自走方針を変えない
        call(&core, McpScope::Secretary, "save_profile", json!({"max_parallel": 2})).await;
        assert_eq!(core.store.get_settings().unwrap().auto_prompts.autonomy, policy);
        // 空は既定に戻す
        call(&core, McpScope::Secretary, "save_profile", json!({"autonomy": ""})).await;
        assert_eq!(core.store.get_settings().unwrap().auto_prompts.autonomy, "");
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "autonomy"})).await;
        assert_eq!(read, json!({"autonomy": default, "isDefault": true}));

        let (err, msg) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "everything"})).await;
        assert!(err && msg.as_str().unwrap().contains("autonomy / stages / automation"), "{msg}");
        let def = tool_def("save_profile", &McpScope::Secretary, &[], None).to_string();
        assert!(!def.contains("onboarding_done"), "初回の設定を終える役は画面なので、道具には終わりにする引数が無い");
    }

    #[tokio::test]
    async fn the_secretary_edits_one_stage_type_and_the_rest_stays() {
        let (core, sink) = core_with_sink();
        let before = core.store.get_settings().unwrap().phase_rules;
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "stages"})).await;
        let qa = read["stages"].as_array().unwrap().iter().find(|s| s["phase"] == "qa").unwrap();
        assert_eq!((&qa["label"], &qa["workflow"], &qa["cautions"]), (&json!("QA"), &json!(before[4].workflow), &json!(before[4].cautions)));
        assert_eq!(qa["acceptance"][0], json!({"id": "exercised", "title": before[4].acceptance[0].title, "how": before[4].acceptance[0].how, "enabled": true}));
        assert_eq!(read["stages"].as_array().unwrap().len(), before.len());

        let args = json!({
            "phase": "qa",
            "cautions": "注文の確定メールを本物の宛先に送らない。",
            "add_acceptance": [{"title": "返金の金額が注文と合う", "how": "テスト注文を1件キャンセルして確かめる"}],
            "update_acceptance": [{"id": "report", "enabled": false}],
        });
        let (err, edited) = call(&core, McpScope::Secretary, "update_stage_type", args).await;
        assert!(!err, "{edited}");
        let after = core.store.get_settings().unwrap().phase_rules;
        let qa = &after[4];
        assert_eq!((qa.cautions.as_str(), &qa.label, &qa.workflow), ("注文の確定メールを本物の宛先に送らない。", &before[4].label, &before[4].workflow));
        assert_eq!(qa.acceptance[..2], before[4].acceptance[..2], "渡さなかった項目は残る");
        assert_eq!((qa.acceptance[2].enabled, &qa.acceptance[2].how), (false, &before[4].acceptance[2].how));
        assert_eq!((qa.acceptance[3].id.as_str(), qa.acceptance[3].title.as_str()), ("item_1", "返金の金額が注文と合う"));
        assert_eq!((&after[..4], &after[5..]), (&before[..4], &before[5..]), "ほかの型は変わらない");
        assert_eq!(edited["acceptance"].as_array().unwrap().len(), 4, "直した後の型を返す");
        let events = emitted(&sink, "settings-changed");
        assert_eq!((events.len(), &events[0]["phaseRules"]), (1, &json!(after)));

        // 新しい型は Belph が id を振る
        let (err, added) = call(&core, McpScope::Secretary, "update_stage_type", json!({"label": "発送", "workflow": "送り状を作って出荷する。"})).await;
        assert!(!err, "{added}");
        assert_eq!((&added["phase"], &added["label"]), (&json!("stage_1"), &json!("発送")));
        let (_, removed) = call(&core, McpScope::Secretary, "update_stage_type", json!({"phase": "stage_1", "remove": true})).await;
        assert_eq!(removed, json!({"removed": "stage_1"}));
        assert_eq!(core.store.get_settings().unwrap().phase_rules, after);
        assert_eq!(emitted(&sink, "settings-changed").len(), 3);

        // 断られた変更は保存も知らせもしない
        for (args, why) in [
            (json!({"phase": "review", "remove": true}), "レビューの型は消せません"),
            (json!({"phase": "shipping", "cautions": "x"}), "段階の型 shipping はありません"),
            (json!({"phase": "qa", "remove_acceptance": ["nope"]}), "nope はありません"),
        ] {
            let (err, msg) = call(&core, McpScope::Secretary, "update_stage_type", args).await;
            assert!(err && msg.as_str().unwrap().contains(why), "{msg}");
        }
        assert_eq!(core.store.get_settings().unwrap().phase_rules, after);
        assert_eq!(emitted(&sink, "settings-changed").len(), 3);
        let def = tool_def("update_stage_type", &McpScope::Secretary, &after, None);
        assert!(def["inputSchema"]["properties"]["phase"]["description"].as_str().unwrap().contains("qa=QA"), "今ある型の id を説明に出す");
    }

    #[tokio::test]
    async fn the_secretary_edits_one_node_of_the_automation_and_the_rest_stays() {
        let (core, sink) = core_with_sink();
        let before = crate::workflow::default_workflow();
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation"})).await;
        let nodes = read["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), before.nodes.len());
        let pr_loop = nodes.iter().find(|n| n["id"] == "pr_loop").unwrap();
        assert_eq!((&pr_loop["name"], &pr_loop["parent"], &pr_loop["enabled"]), (&json!("PR レビューを回す"), &json!("organize"), &json!(true)));

        let (err, node) = call(&core, McpScope::Secretary, "update_node", json!({"id": "pr_loop", "enabled": false})).await;
        assert!(!err, "{node}");
        assert_eq!((&node["id"], &node["enabled"]), (&json!("pr_loop"), &json!(false)), "保存した後のノードを返す");
        let saved = core.store.get_workflow().unwrap().unwrap();
        assert!(!saved.node("pr_loop").unwrap().enabled);
        let rest = |wf: &crate::workflow::Workflow| wf.nodes.iter().filter(|n| n.id != "pr_loop").cloned().collect::<Vec<_>>();
        assert_eq!((rest(&saved), &saved.edges), (rest(&before), &before.edges), "ほかのノードと線は変わらない");
        let events = emitted(&sink, "workflow-changed");
        assert_eq!((events.len(), &events[0]), (1, &json!(saved)));
        assert!(!crate::automaton::engine_workflow(&core).unwrap().node("review").unwrap().enabled, "中のレビューも止まる");

        // 設定値は渡したキーだけ変わり、前の変更（無効）も残る
        let (err, node) = call(&core, McpScope::Secretary, "update_node", json!({"id": "every_5min", "config": {"every": 10}})).await;
        assert!(!err, "{node}");
        assert_eq!(node["config"]["every"], json!(10.0));
        let saved = core.store.get_workflow().unwrap().unwrap();
        let tick = saved.node("every_5min").unwrap();
        assert_eq!((tick.num("every"), tick.select("unit"), tick.enabled), (10.0, before.node("every_5min").unwrap().select("unit"), true));
        assert!(!saved.node("pr_loop").unwrap().enabled);
        let listed = |read: &Value, id: &str| read["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap().clone();
        let (_, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation"})).await;
        assert_eq!(listed(&read, "pr_loop")["enabled"], json!(false));
        let (_, top) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation", "parent": ""})).await;
        assert_eq!(listed(&top, "every_5min")["config"]["every"], json!(10.0));

        // 断られた変更は保存も知らせもしない
        for (args, why) in [
            (json!({"id": "nowhere", "enabled": false}), "ノード nowhere は図にありません"),
            (json!({"id": "every_5min", "config": {"interval": 1}}), "設定「interval」はありません"),
            (json!({"id": "every_5min", "config": {"unit": "week"}}), "選べる値ではありません"),
        ] {
            let (err, msg) = call(&core, McpScope::Secretary, "update_node", args).await;
            assert!(err && msg.as_str().unwrap().contains(why), "{msg}");
        }
        assert_eq!(core.store.get_workflow().unwrap().unwrap(), saved);
        assert_eq!(emitted(&sink, "workflow-changed").len(), 2);
    }

    #[tokio::test]
    async fn the_secretary_reads_what_it_needs_to_add_a_step() {
        let (core, _) = core_with_sink();
        let wf = crate::workflow::default_workflow();
        // 見取り図は全部のノードを短く。設定値・線・部品の決まりは、階層を選んだ時だけ
        let (_, map) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation"})).await;
        assert_eq!(map.as_object().unwrap().keys().collect::<Vec<_>>(), vec!["nodes"]);
        assert_eq!(map["nodes"].as_array().unwrap().len(), wf.nodes.len());
        assert!(map["nodes"].as_array().unwrap().iter().all(|n| n.get("config").is_none()));

        let (err, level) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation", "parent": "stopped"})).await;
        assert!(!err, "{level}");
        let ids: Vec<&str> = level["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["settled", "st_in", "pushable", "push_cap", "st_push", "hand_off"]);
        assert_eq!(level["nodes"][3]["config"]["rules"], json!([{"field": "pushes", "op": "lt", "value": 2}]));
        assert_eq!(level["edges"].as_array().unwrap().len(), 5);
        assert!(level["edges"].as_array().unwrap().contains(&json!({"from": "push_cap", "port": "no", "to": "hand_off", "toPort": "in"})));
        // 部品の決まり: 種類ごとの説明・入口・出口・設定欄と選べる値
        let kinds = level["kinds"].as_array().unwrap();
        assert_eq!(kinds.len(), crate::workflow::ALL_KINDS.len());
        let kind = |id: &str| kinds.iter().find(|k| k["kind"] == id).unwrap();
        let ids = |list: &Value| list.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!((ids(&kind("filter")["inputs"]), ids(&kind("filter")["ports"])), (vec!["in".to_string()], vec!["yes".to_string(), "no".to_string()]));
        assert_eq!(ids(&kind("counter")["inputs"]), vec!["in", "reset"]);
        assert!(!kind("task_action")["summary"].as_str().unwrap().is_empty());
        let op = kind("task_action")["fields"].as_array().unwrap().iter().find(|f| f["key"] == "op").unwrap();
        assert!(op["kind"]["options"].as_array().unwrap().contains(&json!(["hand_off", "人に回す"])));
        assert!(level["ruleFields"].as_array().unwrap().iter().any(|f| f["key"] == "idle_min" && f["flow"] == "tasks"));
        assert!(level["ruleOps"].as_array().unwrap().iter().any(|o| o[0] == "gt"));

        let (_, top) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation", "parent": ""})).await;
        assert_eq!(top["nodes"].as_array().unwrap().len(), 4);
        let (err, msg) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation", "parent": "nowhere"})).await;
        assert!(err && msg.as_str().unwrap().contains("ファンクション nowhere は図にありません"), "{msg}");
        // ほかの部分は、parent が付いていても変わらない
        let (err, read) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "stages", "parent": "stopped"})).await;
        assert!(!err && read["stages"].is_array(), "{read}");
    }

    #[tokio::test]
    async fn the_secretary_adds_wires_and_removes_steps_of_the_automation() {
        let (core, sink) = core_with_sink();
        let before = crate::workflow::default_workflow();
        // 止まった仕事の中に「3日動いていないブロックのチケットを人に回す」流れを足し、今ある「人に回す」につなぐ
        let args = json!({
            "add_nodes": [
                {"ref": "tick", "kind": "schedule", "title": "1時間ごと", "parent": "stopped", "config": {"every": 60}},
                {"ref": "find", "kind": "find_tasks", "title": "ブロックのチケットを見る", "parent": "stopped", "config": {"statuses": ["blocked"]}},
                {"ref": "old", "kind": "filter", "title": "3日動いていない？", "parent": "stopped", "config": {"rules": [{"field": "idle_min", "op": "gt", "value": 4320}]}},
            ],
            "add_edges": [
                {"from": "tick", "port": "out", "to": "find"},
                {"from": "find", "port": "out", "to": "old", "to_port": "in"},
                {"from": "old", "port": "yes", "to": "hand_off", "toPort": "in"},
            ],
        });
        let (err, done) = call(&core, McpScope::Secretary, "edit_automation", args).await;
        assert!(!err, "{done}");
        let added: Vec<(&str, &str)> = done["added"].as_array().unwrap().iter().map(|n| (n["ref"].as_str().unwrap(), n["id"].as_str().unwrap())).collect();
        assert_eq!(added, vec![("tick", "schedule_1"), ("find", "find_tasks_1"), ("old", "filter_1")], "振った id を返す");
        assert_eq!((&done["added"][2]["name"], &done["added"][2]["parent"], &done["added"][0]["config"]["every"]), (&json!("3日動いていない？"), &json!("stopped"), &json!(60.0)));
        assert_eq!(done["removed"], json!([]));

        let saved = core.store.get_workflow().unwrap().unwrap();
        assert_eq!((&saved.nodes[..before.nodes.len()], &saved.edges[..before.edges.len()]), (&before.nodes[..], &before.edges[..]), "今あるノードと線は変わらない");
        assert_eq!((saved.nodes.len(), saved.edges.len()), (before.nodes.len() + 3, before.edges.len() + 3));
        let wired: Vec<(&str, &str, &str, &str)> = saved.edges[before.edges.len()..].iter().map(|e| (e.from.as_str(), e.port.as_str(), e.to.as_str(), e.to_port.as_str())).collect();
        assert_eq!(wired, vec![("schedule_1", "out", "find_tasks_1", "in"), ("find_tasks_1", "out", "filter_1", "in"), ("filter_1", "yes", "hand_off", "in")]);
        let events = emitted(&sink, "workflow-changed");
        assert_eq!((events.len(), &events[0]), (1, &json!(saved)));
        // エンジンがたどる図でも、足した条件から「人に回す」へ流れる
        let engine = crate::automaton::engine_workflow(&core).unwrap();
        assert_eq!(engine.next("filter_1", "yes").map(|(n, _)| n.id.as_str()).collect::<Vec<_>>(), vec!["hand_off"]);
        // 足したノードは、同じ階層のどのノードとも別の位置
        let here: Vec<&crate::workflow::Node> = saved.nodes.iter().filter(|n| n.parent == "stopped").collect();
        for (i, a) in here.iter().enumerate() {
            for b in &here[i + 1..] {
                assert!((a.x - b.x).abs() >= 208.0 || (a.y - b.y).abs() >= 96.0, "{} と {} が重なっている", a.id, b.id);
            }
        }
        // 読み直すと、足したノードと線が見える
        let (_, level) = call(&core, McpScope::Secretary, "get_personalization", json!({"part": "automation", "parent": "stopped"})).await;
        assert!(level["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "filter_1" && n["name"] == "3日動いていない？"));
        assert!(level["edges"].as_array().unwrap().contains(&json!({"from": "filter_1", "port": "yes", "to": "hand_off", "toPort": "in"})));

        // 通らない図は、途中まで当てた分も含めて、保存も知らせもしない
        let node = |kind: &str| json!({"ref": "a", "kind": kind, "parent": "stopped"});
        for (args, why) in [
            (json!({"add_nodes": [node("mailer")]}), "部品の種類 mailer はありません"),
            (json!({"add_nodes": [node("filter")], "add_edges": [{"from": "push_cap", "port": "maybe", "to": "a"}]}), "出口「maybe」はありません"),
            (json!({"add_nodes": [node("filter")], "add_edges": [{"from": "push_cap", "port": "no", "to": "a", "to_port": "reset"}]}), "入口「reset」はありません"),
            (json!({"add_nodes": [node("filter")], "add_edges": [{"from": "nowhere", "port": "out", "to": "a"}]}), "線の端のノードがありません"),
            (json!({"add_nodes": [node("task_action")], "add_edges": [{"from": "schedule_1", "port": "out", "to": "a"}]}), "合図がつながっています"),
            (json!({"remove_nodes": ["filter_1", "nowhere"]}), "ノード nowhere は図にありません"),
            (json!({"remove_edges": [{"from": "filter_1", "port": "no", "to": "hand_off"}]}), "消す線がありません"),
            (json!({"add_nodes": [{"title": "名前だけ"}]}), "引数が正しくありません"),
            (json!({}), "足す物も消す物もありません"),
        ] {
            let (err, msg) = call(&core, McpScope::Secretary, "edit_automation", args).await;
            assert!(err && msg.as_str().unwrap().contains(why), "{msg}");
        }
        assert_eq!(core.store.get_workflow().unwrap().unwrap(), saved);
        assert_eq!(emitted(&sink, "workflow-changed").len(), 1);

        // 消す: ノードを消すと、つながる線も消える。ほかは残る
        let (err, done) = call(&core, McpScope::Secretary, "edit_automation", json!({"remove_nodes": ["filter_1"], "remove_edges": [{"from": "schedule_1", "port": "out", "to": "find_tasks_1"}]})).await;
        assert!(!err, "{done}");
        assert_eq!(done, json!({"added": [], "removed": ["filter_1"]}));
        let after = core.store.get_workflow().unwrap().unwrap();
        assert!(after.node("filter_1").is_none() && after.node("find_tasks_1").is_some());
        assert_eq!((&after.nodes[..before.nodes.len()], &after.edges), (&before.nodes[..], &before.edges), "足した線は全部消え、元の線は残る");
        assert_eq!(emitted(&sink, "workflow-changed").last().unwrap(), &json!(after));
    }

    #[tokio::test]
    async fn analyze_claude_history_reads_home_history() {
        let (core, _) = core_with_sink();
        // テスト用の ClaudeEnv は home = temp_dir。ファイルが無い前提で note を返す形だけ確かめる
        let (err, res) = call(&core, McpScope::Secretary, "analyze_claude_history", json!({"days": 7})).await;
        assert!(!err, "{res}");
        assert_eq!(res["days"], 7);
    }

    #[tokio::test]
    async fn report_rejects_unknown_state() {
        let (core, _) = core_with_sink();
        let (err, body) = call(&core, McpScope::Task(1), "report", json!({"state": "todo", "status_line": "x"})).await;
        assert!(err);
        assert!(body.as_str().unwrap().contains("state は"));
    }

    #[tokio::test]
    async fn submit_pr_check_takes_only_a_complete_checklist_from_a_gate_task() {
        let (core, _) = core_with_sink();
        let plain = core.store.create_task(NewTask { title: "x".into(), ..Default::default() }).unwrap();
        let args = |items: Value| json!({"head": "abcdef0", "summary": "api と web を確認", "items": items});
        let (err, body) = call(&core, McpScope::Task(plain.id), "submit_pr_check", args(json!([]))).await;
        assert!(err && body.as_str().unwrap().contains("検品"));

        // 確かめる項目は、レビューのチケットが持つ段階のもの（設定の型ではない）
        let mut stage = crate::phases::default_rules().pop().unwrap();
        stage.acceptance.truncate(2); // outcome, system
        let gate = core
            .store
            .create_task(NewTask {
                title: "検品 api#7".into(),
                source: Some("pr_gate".into()),
                source_url: Some("https://github.com/o/api/pull/7".into()),
                phase: Some(stage.phase),
                plan: Some(vec![stage]),
                ..Default::default()
            })
            .unwrap();
        let item = |id: &str, status: &str| json!({"id": id, "status": status, "checked": "rg ListItems ~/project/web", "evidence": "呼び出し2箇所", "fix": "web の呼び出しを直す"});
        let (err, body) = call(&core, McpScope::Task(gate.id), "submit_pr_check", args(json!([item("outcome", "ok")]))).await;
        assert!(err && body.as_str().unwrap().contains("system"), "足りない項目を返す: {body}");
        assert!(core.store.latest_pr_check(gate.id).unwrap().is_none());

        let (err, body) = call(&core, McpScope::Task(gate.id), "submit_pr_check", args(json!([item("outcome", "ok"), item("system", "ng")]))).await;
        assert!(!err, "{body}");
        assert!(body["result"].as_str().unwrap().starts_with("要修正（head abcdef0）"));
        let c = core.store.latest_pr_check(gate.id).unwrap().unwrap();
        assert_eq!((c.head.as_str(), c.items.len()), ("abcdef0", 2));
    }

    async fn wait_pending(core: &SharedCore) -> String {
        for _ in 0..200 {
            if let Some(a) = core.store.pending_approvals().unwrap().into_iter().next() {
                return a.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("承認依頼が来ません");
    }

    #[tokio::test]
    async fn approve_waits_for_human_and_returns_behavior() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "push".into(), ..Default::default() }).unwrap();
        let input = json!({"command": "git push origin main"});

        let c = core.clone();
        let args = json!({"tool_name": "Bash", "input": input, "tool_use_id": "tu1"});
        let h = tokio::spawn(async move { call(&c, McpScope::Task(t.id), "approve", args).await });
        let id = wait_pending(&core).await;
        let a = core.store.get_approval(&id).unwrap().unwrap();
        assert_eq!((a.requester.as_str(), a.task_id), ("worker", Some(t.id)));
        core.approvals.decide(&core, &id, true, None).unwrap();
        let (err, body) = h.await.unwrap();
        assert!(!err);
        assert_eq!(body, json!({"behavior": "allow", "updatedInput": input}));

        let c = core.clone();
        let h = tokio::spawn(async move {
            call(&c, McpScope::Secretary, "approve", json!({"tool_name": "Bash", "input": {"command": "rm x"}})).await
        });
        let id = wait_pending(&core).await;
        assert_eq!(core.store.get_approval(&id).unwrap().unwrap().requester, "secretary");
        core.approvals.decide(&core, &id, false, None).unwrap();
        let (_, body) = h.await.unwrap();
        assert_eq!(body, json!({"behavior": "deny", "message": "ユーザーが却下しました"}));
        assert_eq!(core.store.get_approval(&id).unwrap().unwrap().status, ApprovalStatus::Denied);
    }

    /// 生の HTTP/1.1 を1往復する。(status, ヘッダ部（小文字）, 本文)
    /// extra は追加のヘッダー（"Origin: …\r\n" など）。host は Host ヘッダーの値
    async fn http_as(port: u16, method: &str, path: &str, host: &str, extra: &str, body: &str) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await.unwrap();
        let raw = String::from_utf8(raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, head.to_lowercase(), body.to_string())
    }

    /// claude と同じ形（Origin なし・Host は 127.0.0.1:<port>）の通信
    async fn http(port: u16, method: &str, path: &str, body: &str) -> (u16, String, String) {
        http_as(port, method, path, &format!("127.0.0.1:{port}"), "", body).await
    }

    #[tokio::test]
    async fn http_refuses_browsers_and_handles_methods_notifications_and_batch() {
        let (core, _) = core_with_sink();
        let ep = serve(core.clone()).await.unwrap();
        assert_eq!(core.mcp.get().unwrap().port, ep.port);

        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
        // Web ページからの通信（Origin 付き）と、DNS rebinding（Host が別のドメイン）は断る
        let local = format!("127.0.0.1:{}", ep.port);
        assert_eq!(http_as(ep.port, "POST", "/mcp/secretary", &local, "Origin: https://evil.example\r\n", init).await.0, 403);
        assert_eq!(http_as(ep.port, "POST", "/mcp/secretary", &local, "Origin: null\r\n", init).await.0, 403);
        assert_eq!(http_as(ep.port, "POST", "/mcp/secretary", &format!("evil.example:{}", ep.port), "", init).await.0, 403);
        assert_eq!(http_as(ep.port, "POST", "/mcp/desktop", "127.0.0.1.evil.example", "", init).await.0, 403);
        assert_eq!(http_as(ep.port, "POST", "/mcp/secretary", &format!("localhost:{}", ep.port), "", init).await.0, 200);

        let (status, head, body) = http(ep.port, "POST", "/mcp/secretary", init).await;
        assert_eq!(status, 200);
        assert!(head.contains("mcp-session-id:"));
        assert!(head.contains("content-type: application/json"));
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["result"]["serverInfo"]["name"], "belph");

        let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let (status, _, body) = http(ep.port, "POST", "/mcp/secretary", note).await;
        assert_eq!((status, body.as_str()), (202, ""));
        assert_eq!(http(ep.port, "GET", "/mcp/secretary", "").await.0, 405);
        assert_eq!(http(ep.port, "DELETE", "/mcp/secretary", "").await.0, 200);

        let batch = r#"[{"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","id":2,"method":"tools/list"},{"jsonrpc":"2.0","id":3,"method":"ping"}]"#;
        let (status, _, body) = http(ep.port, "POST", "/mcp/task/5", batch).await;
        assert_eq!(status, 200);
        let replies: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(replies.as_array().unwrap().len(), 2);
        assert_eq!(replies[0]["id"], 2);
        assert_eq!(replies[0]["result"]["tools"][0]["name"], "report");
        assert_eq!(replies[1]["id"], 3);

        assert_eq!(http(ep.port, "POST", "/mcp/task/abc", init).await.0, 404);
        assert_eq!(http(ep.port, "POST", "/mcp/agent/collector", "{oops").await.0, 400);
    }

    /// 偽の claude: 秘書（--tools ToolSearch）なら受け取った入力を secretary_in に書き、worker なら調べ終えて終わる
    const SECRETARY_RECORDS_WORKER_FINISHES: &str = r#"case "$*" in
  *ToolSearch*) cat >> "$(dirname "$0")/secretary_in" ;;
  *) printf '%s\n' '{"type":"system","subtype":"post_turn_summary","status_category":"completed","status_detail":"突き合わせ完了","needs_action":""}' '{"type":"result","subtype":"success","is_error":false,"result":"チケットが無い Issue は 45 件","total_cost_usd":0,"num_turns":1,"permission_denials":[]}' ;;
esac"#;

    async fn wait_file(path: &std::path::Path) -> String {
        for _ in 0..250 {
            if let Ok(s) = std::fs::read_to_string(path).map(|s| s.trim().to_string())
                && !s.is_empty()
            {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{} に何も届かなかった", path.display());
    }

    #[cfg_attr(windows, ignore = "偽の claude がシェルスクリプトなので Windows では動かせない")]
    #[tokio::test]
    async fn secretary_is_woken_to_answer_when_a_task_it_started_settles() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::state::testing::core_with_fake_claude(dir.path(), SECRETARY_RECORDS_WORKER_FINISHES);
        serve(core.clone()).await.unwrap();

        let (err, res) = call(&core, McpScope::Secretary, "create_task", json!({"title": "Issue とチケットの突合", "stages": [], "start_now": true})).await;
        assert!(!err, "{res}");
        let id = res["id"].as_i64().unwrap();

        let got = wait_file(&dir.path().join("secretary_in")).await;
        assert!(got.contains(&format!("#{id} が「完了」になりました")), "{got}");
        assert!(got.contains("mcp__belph__get_task"), "{got}");
        assert_eq!(core.store.get_task(id).unwrap().unwrap().status, TaskStatus::Done);
        assert!(core.store.list_chat(10).unwrap().is_empty(), "知らせはチャットに出さない");
    }

    #[tokio::test]
    async fn only_tasks_the_secretary_moved_wake_it_and_only_once() {
        let (core, _) = core_with_sink();
        let quiet = core.store.create_task(NewTask { title: "自動運転が着手".into(), ..Default::default() }).unwrap();
        core.toast("done", "x", Some(quiet.id));
        assert!(core.store.list_chat(10).unwrap().is_empty(), "秘書が待たせていないチケットでは起こさない");

        // claude が無いので着手は失敗する → 秘書はその場でエラーを受け取るので待たない
        let t = core.store.create_task(NewTask { title: "調べもの".into(), ..Default::default() }).unwrap();
        let (err, _) = call(&core, McpScope::Secretary, "start_task", json!({"id": t.id})).await;
        assert!(err);
        core.toast("needs_you", "x", Some(t.id));
        assert!(core.store.list_chat(10).unwrap().is_empty(), "着手に失敗したチケットは待たない");

        // 待っているチケットは、区切りの知らせで1回だけ秘書に送る（ここでは起動に失敗したことがチャットに出る）
        core.secretary.await_result(t.id);
        core.toast("found", "x", Some(t.id));
        assert!(core.store.list_chat(10).unwrap().is_empty(), "区切りでない知らせでは起こさない");
        core.toast("needs_you", "x", Some(t.id));
        core.toast("done", "x", Some(t.id));
        let chat = core.store.list_chat(10).unwrap();
        assert_eq!(chat.len(), 1, "{chat:?}");
        assert!(chat[0].text.starts_with("アシスタントの起動に失敗しました"), "{chat:?}");
    }

    #[tokio::test]
    async fn a_blocked_report_can_name_what_to_watch_and_only_blocked_tasks_are_watched() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "待つ".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let pr = "https://github.com/o/api/pull/7";
        let (err, body) = call(&core, McpScope::Task(t.id), "report", json!({"state": "running", "status_line": "x", "watch_url": pr, "watch_until": "merged"})).await;
        assert!(err && body.as_str().unwrap().contains("state=blocked の時だけ"), "{body}");
        let (err, _) = call(&core, McpScope::Task(t.id), "report", json!({"state": "blocked", "status_line": "マージ待ち", "blocker": "api#7 のマージ待ち", "watch_url": format!("{pr}#issuecomment-1"), "watch_until": "merged"})).await;
        assert!(!err);
        assert_eq!(core.store.get_watch(t.id).unwrap().unwrap().url, pr, "URL を揃えて持つ");
        // ブロックでなくなったら見張りを外す
        let (err, _) = call(&core, McpScope::Agent("pusher".into()), "update_task", json!({"id": t.id, "status": "todo"})).await;
        assert!(!err);
        assert_eq!(core.store.get_watch(t.id).unwrap(), None);
        let (err, body) = call(&core, McpScope::Agent("pusher".into()), "update_task", json!({"id": t.id, "status": "blocked", "blocker": "x", "watch_url": "https://example.com/x", "watch_until": "merged"})).await;
        assert!(err && body.as_str().unwrap().contains("GitHub の PR か Issue"), "{body}");
    }

    #[tokio::test]
    async fn the_pusher_resumes_or_hands_off_through_its_own_tools() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "止まった".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some("結果を確認してください".into()), ..Default::default() }).unwrap();
        let (err, body) = call(&core, McpScope::Agent("pusher".into()), "push_task", json!({"id": t.id, "instructions": "CI のログを読んで直す"})).await;
        assert!(!err, "{body}");
        assert_eq!(core.store.queued_work().unwrap()[0].worker, "push", "推進役の指示で実行役に渡す");
        let (err, _) = call(&core, McpScope::Secretary, "push_task", json!({"id": t.id, "instructions": "x"})).await;
        assert!(err, "推進役のほかは使えない");
        let (err, body) = call(&core, McpScope::Agent("pusher".into()), "hand_off_task", json!({"id": t.id, "needs": "PR #1 を approve してください"})).await;
        assert!(!err, "{body}");
        assert_eq!((body["status"].as_str(), body["needs"].as_str()), (Some("needs_you"), Some("PR #1 を approve してください")));
    }
}

//! 実際の OpenCode ACP とループバックの模擬モデルで実行中の受信を確認する。
//! BELPH_TEST_OPENCODE に実行ファイルの絶対パスを指定する。外部モデル・認証は不要。
use super::*;
use crate::{
    mcp::McpScope,
    models::{NewTask, TaskPatch, TaskStatus},
    orchestrator,
    state::testing::core_with_fake_claude,
};
use axum::{Json, Router, http::header, routing::post};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

mod improvement;
mod interactive;
mod source_read;

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_selects_an_improvement_after_a_direct_answer_and_interruption() -> Result<()> {
    improvement::exercise().await
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_receives_instruction_during_an_active_prompt() {
    exercise_opencode(None).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_fetches_pstack_guide_from_task_mcp() {
    exercise_opencode(Some("belph_pstack_guide")).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_receives_missing_guide_in_progress_response() {
    exercise_opencode(Some("belph_report")).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_recovers_answer_after_history_rollover() {
    exercise_opencode(Some("belph_get_task")).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_read_permission_is_scoped_to_one_file() {
    exercise_opencode(Some("read")).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_late_report_reconciles_uncertain_delivery() {
    exercise_with_receipt(Some("belph_report"), true).await;
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_follows_up_after_reply_before_prompt_completion() {
    exercise_opencode(Some("follow_up")).await;
}

async fn exercise_opencode(tool: Option<&'static str>) {
    exercise_with_receipt(tool, false).await;
}

fn isolated_opencode(home: &std::path::Path, port: u16, tool: Option<&str>, allow_report: bool) -> Command {
    let mut tools: Vec<_> = tool.into_iter().collect();
    if allow_report { tools.push("belph_report"); }
    isolated_with_tools(home, port, &tools)
}

fn isolated_with_tools(home: &std::path::Path, port: u16, tools: &[&str]) -> Command {
    let exe = std::path::PathBuf::from(std::env::var_os("BELPH_TEST_OPENCODE").unwrap());
    assert!(exe.is_absolute() && exe.is_file());
    let url = format!("http://127.0.0.1:{port}/v1");
    let mut config = json!({"model":"local/book","small_model":"local/book","enabled_providers":["local"],
        "provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"local","options":{"baseURL":url,"apiKey":"unused"},
            "models":{"book":{"name":"book"}}}},"permission":{"*":"deny"},"autoupdate":false,"share":"disabled"});
    for &name in tools {
        config["permission"][name] = json!("allow");
    }
    if tools.contains(&"read") || tools.contains(&"edit") {
        // どちらの操作でも対象ファイルへのアクセスは external_directory の個別確認を通す。
        config["permission"]["read"] = json!("allow");
        config["permission"]["external_directory"] = json!("ask");
    }
    let mut cmd = Command::new(exe);
    cmd.arg("acp").env_clear();
    for key in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "SYSTEMDRIVE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "TEMP",
        "TMP",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "OPENCODE_TEST_HOME",
    ] {
        cmd.env(key, home);
    }
    for key in [
        "OPENCODE_DISABLE_MODELS_FETCH",
        "OPENCODE_DISABLE_DEFAULT_PLUGINS",
        "OPENCODE_DISABLE_AUTOUPDATE",
        "OPENCODE_DISABLE_CLAUDE_CODE",
        "OPENCODE_DISABLE_EXTERNAL_SKILLS",
        "OPENCODE_DISABLE_PROJECT_CONFIG",
    ] {
        cmd.env(key, "1");
    }
    cmd.env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("OPENCODE_CONFIG_CONTENT", config.to_string());
    cmd
}

fn model_response(delta: Value, finish: &str) -> impl axum::response::IntoResponse {
    let mut sse = String::new();
    for (delta, finish) in [(delta, Value::Null),(json!({}),json!(finish))] {
        let data = json!({"id":"example","object":"chat.completion.chunk","created":0,"model":"book",
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        sse.push_str(&format!("data: {data}\n\n"));
    }
    sse.push_str("data: [DONE]\n\n");
    ([(header::CONTENT_TYPE,"text/event-stream")], sse)
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_parallel_read_waits_for_the_other_file() -> Result<()> {
    parallel_reads(true).await?;
    parallel_reads(false).await
}

async fn parallel_reads(allow_other: bool) -> Result<()> {
    use super::parallel_read_test::pending;
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let books = home.path().join("books.txt");
    std::fs::create_dir(home.path().join("orders"))?;
    let orders = home.path().join("orders").join("orders.txt");
    std::fs::write(&books, "book-receipt")?;
    std::fs::write(&orders, "order-receipt")?;
    let completed = Arc::new(AtomicBool::new(false));
    let done = completed.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let (books, orders, done) = (books.clone(), orders.clone(), done.clone());
        async move {
            let messages = body["messages"].as_array().unwrap();
            if !messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains("check-inventory"))
                || !body["tools"].as_array().is_some_and(|list| list.iter().any(|t| t["function"]["name"] == "read")) {
                return model_response(json!({"role":"assistant","content":"ok"}), "stop");
            }
            let responses: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
            let read = |index: usize, id: i64, file: &std::path::Path| json!({
                "index":index, "id":format!("books_{id}"), "type":"function",
                "function":{"name":"read","arguments":json!({"filePath":file}).to_string()}
            });
            // 1回目は本だけを読み、2回目は注文の初読と本の再読を同じ応答で並行依頼する。
            let calls = match responses.len() {
                0 => vec![read(0,1,&books)],
                1 => vec![read(0,2,&orders),read(1,3,&books)],
                _ => {
                    let received = |id:i64, expected:&str| responses.iter().any(|m|
                        m["tool_call_id"] == format!("books_{id}") && m["content"].to_string().contains(expected));
                    done.store(received(1,"book-receipt") && received(2,"order-receipt")
                        && received(3,"book-receipt"), Ordering::SeqCst);
                    return model_response(json!({"role":"assistant","content":"done"}),"stop");
                }
            };
            model_response(json!({"role":"assistant","tool_calls":calls}),"tool_calls")
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(), "");
    let id = core.store.create_task(NewTask { title: "注文と蔵書を照合".into(), ..Default::default() })?.id;
    let spec = RunSpec {
        kind: RunKind::Worker(id), cwd, scope: McpScope::Task(id),
        session: SessionMode::Ephemeral, model: Some("local/book".into()), name: None,
        append_system_prompt: None, prompt: None, stream_input: false, include_partial: false, can_ask: true,
    };
    let control = RunControl::new();
    let run = core.runs.try_register_task(id, control.clone()).unwrap();
    let url = crate::mcp::serve(core.clone()).await?.run_url(&spec.scope, &control);
    let cmd = isolated_opencode(home.path(), port, Some("read"), false);
    let (mut rpc, _events) = start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
    let work = async {
        let (sid, _) = rpc.open(&spec, &url).await?;
        core.store.update_task(id, TaskPatch {
            status: Some(TaskStatus::Running), session_id: Some(format!("opencode:{sid}")), ..Default::default()
        })?;
        rpc.prompting = true;
        rpc.turn.session.clone_from(&sid);
        rpc.next_id += 1;
        let prompt = rpc.next_id;
        rpc.send(json!({"id":prompt,"method":"session/prompt",
            "params":{"sessionId":sid,"prompt":[{"type":"text","text":"check-inventory"}]}})).await?;
        let mut order_seen = false;
        let mut reread_seen = false;
        let mut finished = HashSet::new();
        loop {
            let m = rpc.next().await?;
            if m.get("method").is_none() && m["id"] == prompt {
                anyhow::ensure!(m["result"]["stopReason"] == "end_turn","応答が終了しませんでした");
                break;
            }
            // 2件とも却下した場合はモデルを再度呼ばず終了する。ACP 側の各処理の結果を照合する。
            let update = &m["params"]["update"];
            if let Some(tool @ ("books_2" | "books_3")) = update["toolCallId"].as_str()
                && matches!(update["status"].as_str(),Some("completed" | "failed")) {
                assert_eq!(update["status"],if allow_other { "completed" } else { "failed" });
                finished.insert(tool.to_string());
            }
            if m["method"] != "session/request_permission" { continue; }
            match m["params"]["toolCall"]["toolCallId"].as_str() {
                Some("books_1") => core.approvals.decide_scoped(&core,&pending(&core,1).await?,true,None,true)?,
                Some("books_2") => {
                    // OpenCode は2件の開始を知らせた後、権限申請を順に送る。
                    assert!(rpc.turn.acp_pending.contains_key("books_3"));
                    order_seen = true;
                    let approval = pending(&core,2).await?;
                    assert_eq!(core.store.pending_approvals()?.len(),1);
                    assert_eq!(core.board_cards()?[0].read_grants[0].uses,0);
                    core.approvals.decide(&core,&approval,allow_other,None)?;
                }
                Some("books_3") => {
                    assert!(order_seen);
                    reread_seen = true;
                    if allow_other {
                        assert_eq!(core.board_cards()?[0].read_grants[0].uses,1);
                    } else {
                        assert_eq!(core.store.task_effort()?[0].repeat_reads,0);
                        core.approvals.decide(&core,&pending(&core,3).await?,false,None)?;
                    }
                }
                _ => bail!("予期しないツール呼び出し"),
            }
        }
        anyhow::ensure!(order_seen && reread_seen,"2件の読み取りがありません");
        anyhow::ensure!(finished.len() == 2,"読み取りの成否を取得できませんでした");
        Ok::<_,anyhow::Error>(())
    };
    let result = tokio::time::timeout(Duration::from_secs(35), work).await;
    control.shutdown();
    server.abort();
    assert!(control.wait_exited(Duration::from_secs(10)).await);
    core.runs.unregister_task(id,run);
    result??;
    assert_eq!(completed.load(Ordering::SeqCst),allow_other);
    let effort = &core.store.task_effort()?[0];
    assert_eq!((effort.decisions, effort.repeat_reads), if allow_other { (2,1) } else { (3,0) });
    Ok(())
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_read_permission_never_allows_edit_of_the_same_file() -> Result<()> {
    #[derive(Clone, Copy, Debug)]
    enum Step { GrantRead, AutoRead, Report, Edit, AutoReadAndRevoke, ReadOnce }
    use Step::*;
    const SCRIPT: [Step; 6] = [GrantRead, AutoRead, Report, Edit, AutoReadAndRevoke, ReadOnce];
    const PROGRESS: &str = "書籍欄の誤記を照合中";
    const REASON: &str = "書籍の登録内容と照合した誤記を直すため";
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let file = home.path().join("books.txt");
    std::fs::write(&file, "books-receipt")?;

    // 前のツールの結果がモデルに届くごとに進む。編集後の自動再読を確認し、
    // 明示的に解除し終わるまで最後の要求を発行しない。
    let (sent, mut results) = mpsc::unbounded_channel();
    let revoked = Arc::new(Notify::new());
    let wait = revoked.clone();
    let report_schema = Arc::new(std::sync::OnceLock::new());
    let advertised = report_schema.clone();
    let target = file.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let file = target.clone();
        let sent = sent.clone();
        let wait = wait.clone();
        let advertised = advertised.clone();
        async move {
            let messages = body["messages"].as_array().unwrap();
            let tools = body["tools"].as_array();
            if !messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains("verify-books"))
                || !tools.is_some_and(|list| list.iter().any(|t| t["function"]["name"] == "edit")) {
                return model_response(json!({"role":"assistant","content":"ok"}), "stop");
            }
            let responses: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
            let step = responses.len();
            if let Some(last) = responses.last() {
                sent.send((step, last["content"].to_string())).unwrap();
            }
            let (name, args) = match SCRIPT.get(step) {
                Some(Report) => {
                    let report = tools.unwrap().iter().find(|t| t["function"]["name"] == "belph_report");
                    advertised.set(report.map(|t| t["function"]["parameters"]["properties"]["planned_access"].clone())).unwrap();
                    ("belph_report", json!({
                        "state":"running","status_line":PROGRESS,
                        "planned_access":{"path":file,"operation":"edit","reason":REASON}
                    }))
                }
                Some(Edit) => ("edit", json!({"filePath":file,"oldString":"books-receipt","newString":"edited-books"})),
                Some(read) => {
                    if matches!(read, ReadOnce) { wait.notified().await; }
                    ("read", json!({"filePath":file}))
                }
                None => return model_response(json!({"role":"assistant","content":"done"}), "stop"),
            };
            model_response(json!({"role":"assistant","tool_calls":[{
                "index":0,"id":format!("books_{step}"),"type":"function",
                "function":{"name":name,"arguments":args.to_string()}
            }]}), "tool_calls")
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(), "");
    let id = core.store.create_task(NewTask { title: "書籍の照合".into(), ..Default::default() })?.id;
    let spec = RunSpec {
        kind: RunKind::Worker(id), cwd, scope: McpScope::Task(id),
        session: SessionMode::Ephemeral, model: Some("local/book".into()), name: None,
        append_system_prompt: None, prompt: None, stream_input: false, include_partial: false, can_ask: true,
    };
    let control = RunControl::new();
    let run = core.runs.try_register_task(id, control.clone()).unwrap();
    let url = crate::mcp::serve(core.clone()).await?.run_url(&spec.scope, &control);
    let cmd = isolated_opencode(home.path(), port, Some("edit"), true);
    let (mut rpc, _events) = start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
    let work = async {
        let (sid, _) = rpc.open(&spec, &url).await?;
        core.store.update_task(id, TaskPatch {
            status: Some(TaskStatus::Running), session_id: Some(format!("opencode:{sid}")), ..Default::default()
        })?;
        rpc.prompting = true;
        rpc.turn.session.clone_from(&sid);
        let judge = async {
            for (index, step) in SCRIPT.into_iter().enumerate() {
                let edit = matches!(step, Edit);
                if matches!(step, GrantRead | Edit | ReadOnce) {
                    let request = loop {
                        if let Some(a) = core.approvals.pending(&core)?.into_iter().next() { break a; }
                        anyhow::ensure!(results.try_recv().is_err(), "{step:?} が確認なしで実行された");
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    };
                    assert_eq!(request.task_id, Some(id));
                    let input = &request.input;
                    let meta = &input["belphApproval"];
                    assert_eq!(input["kind"], "other");
                    assert_eq!(input["toolCallId"], format!("books_{index}"));
                    assert_eq!(input["rawInput"]["filepath"], json!(file));
                    assert_eq!(meta["target"], json!(file));
                    assert_eq!(meta["intent"], if edit { "edit" } else { "read" });
                    assert_eq!(meta["action"], if edit { "file" } else { "read" });
                    match step {
                        GrantRead => assert!(meta.get("previous").is_none()),
                        Edit => assert_eq!(meta["previous"], json!({"action":"read","intent":"read","decision":"allow"})),
                        ReadOnce => assert_eq!(meta["previous"], json!({
                            "action":"file","intent":"edit","decision":"allow","plannedReason":REASON
                        })),
                        _ => unreachable!(),
                    }
                    assert!(core.store.get_approval(&request.id)?.unwrap().input["belphApproval"].get("previous").is_none());
                    if !matches!(step, GrantRead) {
                        // 同じパスの判断には編集も数えるが、自動再読の回数は含めない。
                        let allowed = if edit { 1 } else { 2 };
                        assert_eq!(meta["prior"], json!({"allowed":allowed,"denied":0}));
                    }
                    if edit {
                        assert_eq!(meta["plannedReason"], REASON);
                        assert_eq!(std::fs::read_to_string(&file)?, "books-receipt");
                        assert!(input.get("belphRepeatRead").is_none());
                        assert_eq!(core.board_cards()?[0].read_grants[0].uses, 1);
                        assert!(core.approvals.decide_scoped(&core, &request.id, true, None, true).is_err());
                        core.approvals.decide(&core, &request.id, true, None)?;
                    } else {
                        assert!(meta.get("plannedReason").is_none());
                        assert_eq!(input["belphRepeatRead"], json!(file));
                        assert!(core.board_cards()?[0].read_grants.is_empty());
                        core.approvals.decide_scoped(&core, &request.id, true, None, matches!(step, GrantRead))?;
                    }
                }
                let (number, output) = tokio::time::timeout(Duration::from_secs(10), results.recv())
                    .await.with_context(|| format!("{step:?} の結果が届かない"))?
                    .context("模擬モデルの受信が途切れた")?;
                assert_eq!(number, index + 1);
                let expected = match step {
                    GrantRead | AutoRead | Report => "books-receipt",
                    Edit | AutoReadAndRevoke | ReadOnce => "edited-books",
                };
                if matches!(step, Report) {
                    assert_eq!(core.store.get_task(id)?.unwrap().status_line, PROGRESS, "{output}");
                } else if !edit {
                    assert!(output.contains(expected), "{step:?}: {output}");
                }
                assert_eq!(std::fs::read_to_string(&file)?.trim(), expected);
                if matches!(step, AutoReadAndRevoke) {
                    let cards = core.board_cards()?;
                    let grant = &cards[0].read_grants[0];
                    assert_eq!(grant.uses, 2);
                    assert_eq!(grant.path, file.to_string_lossy());
                    core.revoke_read(id, &grant.id)?;
                    assert!(core.board_cards()?[0].read_grants.is_empty());
                    revoked.notify_one();
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let (answer, _) = tokio::try_join!(rpc.acp_prompt(&sid, "verify-books"), judge)?;
        Ok::<_, anyhow::Error>(answer)
    };
    let result = tokio::time::timeout(Duration::from_secs(45), work).await;
    control.shutdown();
    server.abort();
    assert!(control.wait_exited(Duration::from_secs(10)).await);
    core.runs.unregister_task(id, run);
    assert_eq!(result??["stopReason"], "end_turn");
    let schema = report_schema.get().and_then(Option::as_ref).context("モデルに report が提示されなかった")?;
    for key in ["path", "operation", "reason"] {
        assert!(schema["properties"].get(key).is_some(), "planned_access に {key} がない: {schema}");
    }
    assert!(core.store.pending_approvals()?.is_empty());
    let effort = &core.store.task_effort()?[0];
    assert_eq!((effort.decisions, effort.repeat_reads, effort.revoked_reads), (3, 2, 1));
    assert_eq!(effort.repeated_paths, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_resume_reconnects_to_the_new_task_mcp_url() -> Result<()> {
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let model_port = listener.local_addr()?.port();
    let carried_history = Arc::new(AtomicBool::new(false));
    let seen = carried_history.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let messages = body["messages"].as_array().unwrap();
            let has_prompt = |s: &str| messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains(s));
            let resumed = has_prompt("resume-inventory");
            let has_report = body["tools"].as_array().is_some_and(|tools|
                tools.iter().any(|t| t["function"]["name"] == "belph_report"));
            if has_report && (resumed || has_prompt("start-orders"))
                && messages.last().is_some_and(|m| m["role"] == "user")
            {
                if resumed && has_prompt("start-orders") {
                    seen.store(true, Ordering::SeqCst);
                }
                let marker = if resumed { "inventory-ok" } else { "orders-ok" };
                let args = json!({"state":"running", "status_line":marker});
                return model_response(json!({"role":"assistant","tool_calls":[{
                    "index":0,"id":marker,"type":"function",
                    "function":{"name":"belph_report","arguments":args.to_string()}
                }]}), "tool_calls");
            }
            model_response(json!({"role":"assistant","content":"ok"}), "stop")
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(), "");
    let endpoint = crate::mcp::serve(core.clone()).await?;
    let id = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() })?.id;
    let mut spec = RunSpec {
        kind: RunKind::Worker(id), cwd, scope: McpScope::Task(id),
        session: SessionMode::New(uuid::Uuid::new_v4().to_string()),
        model: Some("local/book".into()), name: None, append_system_prompt: None,
        prompt: None, stream_input: false, include_partial: false, can_ask: false,
    };
    let mut previous_url = None;
    for (prompt, expected) in [("start-orders", "orders-ok"), ("resume-inventory", "inventory-ok")] {
        let control = RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        let url = endpoint.run_url(&spec.scope, &control);
        assert!(previous_url.as_ref() != Some(&url), "再開時の MCP URL が変わっていない");
        let cmd = isolated_opencode(home.path(), model_port, Some("belph_report"), false);
        let (mut rpc, _events) = start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
        let result = tokio::time::timeout(Duration::from_secs(45), async {
            // 本体と同じセッション作成・再開処理を通す。2回目は別プロセス。
            let (sid, _) = rpc.open(&spec, &url).await?;
            core.store.update_task(id, TaskPatch {
                status: Some(TaskStatus::Running), session_id: Some(format!("opencode:{sid}")), ..Default::default()
            })?;
            rpc.prompt(&sid, prompt, None).await?;
            Ok::<_, anyhow::Error>(sid)
        }).await;
        control.shutdown();
        assert!(control.wait_exited(Duration::from_secs(10)).await);
        core.runs.unregister_task(id, run);
        let sid = result??;
        if let SessionMode::Resume(previous) = &spec.session {
            assert_eq!(previous, &sid);
        }
        assert_eq!(core.store.get_task(id)?.unwrap().status_line, expected);
        spec.session = SessionMode::Resume(sid);
        previous_url = Some(url);
    }
    server.abort();
    assert!(carried_history.load(Ordering::SeqCst), "再開時に最初の依頼が見つからない");
    Ok(())
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_recovers_direct_decision_from_mcp_after_http_429() -> Result<()> {
    use axum::response::IntoResponse;
    const ASK: &str = "注文の入荷状況を確認";
    const ANSWER: &str = "回答は2番";
    const RESUME: &str = "発送の確認を再開";
    const QUESTION: &str = "どの方法で発送しますか？";
    const LINE: &str = "発送方法の判断待ち";
    const CONFIRMED: &str = "まとめて発送する判断を確認";
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let throttled = Arc::new(AtomicBool::new(false));
    let limited = throttled.clone();
    let retrieved = Arc::new(std::sync::OnceLock::new());
    let observed = retrieved.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let limited = limited.clone();
        let observed = observed.clone();
        async move {
            let messages = body["messages"].as_array().unwrap();
            let last = messages.last().unwrap();
            let prompt = messages.iter().rev().find(|m|m["role"]=="user").map(|m|m["content"].to_string()).unwrap_or_default();
            let report = body["tools"].as_array().into_iter().flatten()
                .find(|t| t["function"]["name"]=="belph_report");
            let stop = || model_response(json!({"role":"assistant","content":"確認"}),"stop").into_response();
            let call = |id:&str,name:&str,args:Value| model_response(json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}
            }]}),"tool_calls").into_response();
            let Some(report) = report else { return stop() };
            if last["role"]=="user" {
                if prompt.contains(RESUME) {
                    return call("fetch_decision","belph_get_task",json!({}));
                }
                if prompt.contains(ANSWER) {
                    limited.store(true,Ordering::SeqCst);
                    return (axum::http::StatusCode::TOO_MANY_REQUESTS,[(header::RETRY_AFTER,"1")],
                        Json(json!({"error":{"message":"temporarily rate-limited upstream. HTTP 429 Too Many Requests"}}))).into_response();
                }
                if prompt.contains(ASK) {
                    return call("ask_shipping","belph_report",json!({"state":"needs_you","status_line":LINE,
                        "needs":QUESTION,"evidence":"1冊が入荷待ち","choices":[
                            {"label":"分けて発送","consequence":"2回届く"},
                            {"label":"まとめて発送","consequence":"全冊入荷後に届く"}]}));
                }
            }
            if last["role"]=="tool" && last["tool_call_id"]=="fetch_decision"
                && report["function"]["parameters"]["properties"]["received_answer_id"]["type"]=="integer" {
                // 回答番号は実際の get_task の結果からしか取得できない。模擬モデルには DB を渡さない。
                let text = last["content"].as_str().or_else(|| last["content"][0]["text"].as_str()).unwrap_or_default();
                if let Some(Ok(task)) = serde_json::Deserializer::from_str(text).into_iter::<Value>().next()
                    && let Some(id) = task["pendingDecision"]["answerId"].as_i64() {
                    let _ = observed.set(task);
                    return call("confirm_shipping","belph_report",json!({
                        "state":"running","status_line":CONFIRMED,"received_answer_id":id
                    }));
                }
            }
            stop()
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(),"");
    let endpoint = crate::mcp::serve(core.clone()).await?;
    let id = core.store.create_task(NewTask {title:"書籍の発送".into(),plan:Some(vec![]),..Default::default()})?.id;
    let mut spec = RunSpec {
        kind:RunKind::Worker(id),cwd,scope:McpScope::Task(id),
        session:SessionMode::New(uuid::Uuid::new_v4().to_string()),model:Some("local/book".into()),
        name:None,append_system_prompt:None,prompt:None,stream_input:false,include_partial:false,can_ask:false,
    };
    for prompt in [ASK,ANSWER,RESUME] {
        let control = RunControl::new();
        let run = core.runs.try_register_task(id,control.clone()).unwrap();
        let url = endpoint.run_url(&spec.scope,&control);
        let mut cmd = isolated_opencode(home.path(),port,Some("belph_get_task"),true);
        cmd.args(["--print-logs","--log-level","ERROR"]);
        let (mut rpc,_events) = start_rpc(&core,cmd,AgentProvider::OpenCode,&spec,control.clone())?;
        let result = tokio::time::timeout(Duration::from_secs(45),async {
            let (sid,_) = rpc.open(&spec,&url).await?;
            if let SessionMode::Resume(previous) = &spec.session { assert_eq!(previous,&sid); }
            let direct_answer = if prompt==ANSWER {
                let question = core.store.get_task(id)?.unwrap();
                assert_eq!(question.needs.as_deref(),Some(QUESTION));
                Some((QUESTION.into(),"2番".into(),Some(question.brief.unwrap().answer_context().to_string())))
            } else { None };
            core.store.update_task(id,TaskPatch {status:Some(TaskStatus::Running),
                session_id:Some(format!("opencode:{sid}")),reset_worker_steps:true,needs:Some(String::new()),
                direct_answer,..Default::default()})?;
            let outcome = rpc.prompt(&sid,prompt,None).await;
            Ok::<_,anyhow::Error>((sid,outcome))
        }).await;
        control.shutdown();
        assert!(control.wait_exited(Duration::from_secs(10)).await);
        core.runs.unregister_task(id,run);
        let (sid,outcome) = result??;
        spec.session = SessionMode::Resume(sid);
        if prompt==ANSWER {
            assert!(throttled.load(Ordering::SeqCst));
            let error = outcome.expect_err("利用制限で実行が停止する");
            orchestrator::finalize_worker(&core,id,orchestrator::Outcome::Error {message:format!("{error:#}")})?;
            assert!(orchestrator::paused_by_provider(&core.store.get_task(id)?.unwrap()),"{error:#}");
            let decision = core.store.latest_decision(id)?.unwrap();
            assert!(decision.first_report_at.is_none() && decision.received_at.is_none());
        } else { outcome?; }
    }
    server.abort();
    let task = retrieved.get().context("再開後の get_task から本人の回答番号が取得できない")?;
    let answer = &task["pendingDecision"];
    assert_eq!(task["resumeReport"]["line"],LINE);
    assert_eq!(answer["question"],QUESTION);
    assert_eq!(answer["answer"],"2番");
    assert_eq!(answer["previousReport"]["choices"][1]["label"],"まとめて発送");
    assert_eq!(answer["previousReport"]["choices"][1]["consequence"],"全冊入荷後に届く");
    let card = core.board_cards()?.remove(0);
    assert_eq!(card.task.status_line,CONFIRMED);
    let receipt = card.latest_decision.unwrap();
    assert_eq!(answer["answerId"],receipt.answer_id);
    assert!(receipt.first_report_at.is_some() && receipt.received_at.is_some());
    assert_eq!(card.awaiting_replies,0);
    Ok(())
}

async fn exercise_with_receipt(tool: Option<&'static str>, late: bool) {
    let history = tool == Some("belph_get_task");
    let read = tool == Some("read");
    let follow = tool == Some("follow_up");
    let guide = tool.is_some() && !history && !read && !late && !follow;
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("books.txt");
    let cwd = if read {
        std::fs::write(&file, "books-receipt").unwrap();
        std::fs::write(file.with_file_name("orders.txt"), "orders-receipt").unwrap();
        let cwd = home.path().join("shop");
        std::fs::create_dir_all(&cwd).unwrap();
        cwd
    } else {home.path().to_owned()};
    let first = Arc::new(Notify::new());
    let saw_both = Arc::new(AtomicBool::new(false));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_port = listener.local_addr().unwrap().port();
    let start = first.clone();
    let received = saw_both.clone();
    let target = Arc::new(std::sync::OnceLock::<(SharedCore, i64)>::new());
    let delivery = target.clone();
    let guide_reports = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reports = guide_reports.clone();
    let app = Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
        let file = file.clone();
        let start = start.clone();
        let received = received.clone();
        let delivery = delivery.clone();
        let reports = reports.clone();
        async move {
            let messages: Vec<_> = body["messages"].as_array().unwrap().iter()
                .filter(|m| m["role"]=="user").map(|m| m["content"].to_string()).collect();
            if messages.iter().any(|m|m.contains("primary-books")) {
                if messages.iter().any(|m|m.contains("extra-orders") && m.contains("received_instruction_id")) {
                    received.store(true,Ordering::SeqCst);
                } else {
                    start.notify_one();
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            let mut delta = json!({"role":"assistant","content":"ok"});
            let mut finish = "stop";
            if follow {
                let replies = body["messages"].as_array().unwrap().iter().filter(|m| m["role"]=="tool").count();
                let ids: Vec<i64> = messages.iter().filter_map(|m| {
                    m.split_once("received_instruction_id に ")?.1.split_whitespace().next()?.parse().ok()
                }).collect();
                if let Some(&event) = ids.get(replies) {
                    let reply = if replies == 0 { "注文を確認しました" } else { "在庫も確認しました" };
                    let args = json!({"state":"running","status_line":"照合中",
                        "received_instruction_id":event,"reply":reply});
                    finish = "tool_calls";
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":format!("reply_{event}"),"type":"function",
                        "function":{"name":"belph_report","arguments":args.to_string()}}]});
                } else if replies == 1 && ids.len() == 1 {
                    // 1通目の返信が確定した後も、元の prompt は処理中。
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            if late && let Some(event) = messages.iter().find_map(|m| {
                m.split_once("received_instruction_id に ")?.1.split_whitespace().next()?.parse::<i64>().ok()
            }) && !body["messages"].as_array().unwrap().iter().any(|m| m["role"]=="tool") {
                // ACP には届いたが、Belph 側で応答を確定できない状態を作る。
                let (core, id) = delivery.get().unwrap();
                core.store.finish_steer(*id, event, None).unwrap();
                assert_eq!(core.board_cards().unwrap()[0].uncertain_instructions, [event]);
                let args = json!({"state":"running","status_line":"在庫を確認中",
                    "received_instruction_id":event,"reply_to_ids":[event],"reply_progress":"注文も確認します"});
                finish = "tool_calls";
                delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"receipt_call","type":"function",
                    "function":{"name":"belph_report","arguments":args.to_string()}}]});
            }
            if late {
                let responses: Vec<_> = body["messages"].as_array().unwrap().iter()
                    .filter(|m|m["role"]=="tool").collect();
                reports.fetch_max(responses.len(),Ordering::SeqCst);
                if responses.len()==1 && responses[0]["content"].to_string().contains("replyReminder") {
                    let (core,id) = delivery.get().unwrap();
                    let board = core.board_cards().unwrap();
                    assert_eq!(board[0].pending_progress.len(),1);
                    assert!(board[0].unread_replies.is_none());
                    assert_eq!(core.store.awaiting_replies(*id).unwrap(),1);
                    // 指定手順が途中経過の応答に添えられた場合は、最初から手順に沿って答える。
                    let content = &responses[0]["content"];
                    let text = content.as_str().or_else(||content[0]["text"].as_str()).unwrap();
                    let reply = serde_json::Deserializer::from_str(text).into_iter::<Value>().next().unwrap().unwrap();
                    let guided = reply["questionGuides"][0]["instructions"] == "question-proof-books"
                        && reply["awaitingInstructions"][0]["requestedGuide"] == "why";
                    let answer = if guided { "手順に沿って注文3件を照合しました" } else { "注文は3件です" };
                    let args = json!({"state":"running","status_line":"注文を照合","reply":answer});
                    finish = "tool_calls";
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"initial_answer","type":"function",
                        "function":{"name":"belph_report","arguments":args.to_string()}}]});
                }
                if responses.len()==2 && responses[1]["content"].to_string().contains("question-proof-books") {
                    let args = json!({"state":"running","status_line":"判断理由を確認","reply":"手順に沿って注文3件を照合しました"});
                    finish = "tool_calls";
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"reviewed_answer","type":"function",
                        "function":{"name":"belph_report","arguments":args.to_string()}}]});
                }
            }
            if let Some(name) = tool && messages.iter().any(|m|m.contains("guide-books")) {
                let results = body["messages"].as_array().unwrap().iter().filter(|m|m["role"]=="tool").count();
                if name == "belph_pstack_guide" && results == 1 {
                    finish = "tool_calls";
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"feature_call","type":"function",
                        "function":{"name":name,"arguments":json!({"name":"playbook-feature"}).to_string()}}]});
                } else if history && (1..=2).contains(&results) {
                    let args = if results == 1 {
                        json!({"state":"needs_you","status_line":"確認中","needs":"old-question"})
                    } else {
                        let response = body["messages"].as_array().unwrap().iter()
                            .filter(|m| m["role"]=="tool").nth(1).unwrap()["content"].to_string();
                        let id = response.split_once("answerId").unwrap().1
                            .split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty()).unwrap().parse::<i64>().unwrap();
                        json!({"state":"running","status_line":"過去の回答を照合して続行",
                            "reviewed_answer_id":id,"evidence":"前提に変更なし"})
                    };
                    finish = "tool_calls";
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":format!("history_{results}"),"type":"function",
                        "function":{"name":"belph_report","arguments":args.to_string()}}]});
                } else if read && (1..=4).contains(&results) {
                    finish = "tool_calls";
                    let next = if results==3 {file.with_file_name("orders.txt")} else {file.clone()};
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":format!("read_again_{results}"),"type":"function",
                        "function":{"name":name,"arguments":json!({"filePath":next}).to_string()}}]});
                } else if let Some(result) = body["messages"].as_array().unwrap().iter().find(|m| m["role"]=="tool") {
                    let reconsidered = history && body["messages"].as_array().unwrap().iter()
                        .filter(|m| m["role"]=="tool").nth(1).is_some_and(|m| {
                            let response = m["content"].to_string();
                            response.contains("matchingAnswer") && response.contains("old-decision")
                                && response.contains("reportAccepted") && response.contains("false")
                        });
                    let playbook = name != "belph_pstack_guide" || (results == 2 &&
                        body["messages"].as_array().unwrap().iter().filter(|m|m["role"]=="tool")
                            .nth(1).is_some_and(|m|m["content"].to_string().contains("feature-orders-checklist")));
                    let body = result["content"].to_string();
                    let found = if read { results==5 && body.contains("books-receipt") } else if history {
                        reconsidered && !body.contains("old-decision") && body.contains("priorAnswers") && body.contains("warehouse-question") && body.contains("west-books")
                            && body.contains("shelf-39") && body.contains("previousReport") && body.contains("warehouse-proof")
                            && body.contains("laterAnswerId")
                    } else {
                        playbook && (name != "belph_pstack_guide" || (body.contains("previous-orders-step")
                            && body.contains("resume-orders-checklist"))) && body.contains("playbook-feature")
                            && if name == "belph_report" { body.contains("stagePlaybook") && body.contains("feature-orders-checklist") }
                               else { !body.contains("feature-orders-checklist") }
                            && body.contains("guide-receipt-books") && body.contains("worker-books") && body.contains("principle-minimize-reader-load") && !body.contains("private-leaf-body")
                    };
                    received.store(found, Ordering::SeqCst);
                } else if body["tools"].as_array().is_some_and(|tools| tools.iter().any(|t| t["function"]["name"]==name)) {
                    finish = "tool_calls";
                    let args = if read { json!({"filePath":file}) } else if history { json!({}) } else if name == "belph_report" {
                        json!({"state":"running","status_line":"在庫を確認中"})
                    } else {
                        json!({"name":"poteto-mode"})
                    };
                    delta = json!({"role":"assistant","tool_calls":[{"index":0,"id":"guide_call","type":"function",
                        "function":{"name":name,"arguments":args.to_string()}}]});
                }
            }
            model_response(delta, finish)
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cmd = isolated_opencode(home.path(), model_port, tool, history || follow);
    let core = core_with_fake_claude(home.path(), "");
    if guide || late {
        let root = home.path().join("pstack");
        let plugins = home.path().join(".claude/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(root.join("skills/poteto-mode")).unwrap();
        std::fs::write(root.join("skills/poteto-mode/SKILL.md"), "guide-receipt-books").unwrap();
        std::fs::create_dir_all(root.join("skills/poteto-mode/playbooks")).unwrap();
        std::fs::write(root.join("skills/poteto-mode/playbooks/feature.md"), "feature-orders-checklist").unwrap();
        std::fs::write(root.join("skills/poteto-mode/playbooks/session-pickup.md"), "resume-orders-checklist").unwrap();
        std::fs::write(root.join("skills/poteto-mode/worker.md"), "worker-books").unwrap();
        std::fs::create_dir_all(root.join("skills/why")).unwrap();
        std::fs::write(root.join("skills/why/SKILL.md"), "question-proof-books").unwrap();
        let leaf = root.join("skills/principle-minimize-reader-load");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::write(leaf.join("SKILL.md"), "private-leaf-body").unwrap();
        std::fs::write(plugins.join("installed_plugins.json"),
            json!({"plugins":{"pstack@cursor-plugins":[{"installPath":root}]}}).to_string()).unwrap();
        core.store.update_settings(crate::models::SettingsPatch { pstack: Some(true), ..Default::default() }).unwrap();
    }
    let id = core
        .store
        .create_task(NewTask {
            title: "注文".into(),
            ..Default::default()
        })
        .unwrap()
        .id;
    if late { assert!(target.set((core.clone(), id)).is_ok()); }
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd: cwd.clone(),
        session: SessionMode::Ephemeral,
        scope: McpScope::Task(id),
        name: None,
        append_system_prompt: None,
        prompt: None,
        model: None,
        stream_input: false,
        include_partial: false,
        can_ask: true,
    };
    let control = RunControl::new();
    let run = core.runs.try_register_task(id, control.clone()).unwrap();
    let (mut rpc, _events) =
        start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone()).unwrap();
    let work = async {
        rpc.call(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        )
        .await?;
        let servers = if tool.is_some() {
            let url = crate::mcp::serve(core.clone()).await?.run_url(&McpScope::Task(id), &control);
            json!([{"name":"belph","type":"http","url":url,"headers":[]}])
        } else {
            json!([])
        };
        let session = rpc
            .call("session/new", json!({"cwd":cwd,"mcpServers":servers}))
            .await?;
        let sid = session["sessionId"].as_str().unwrap();
        if tool == Some("belph_pstack_guide") {
            core.store.update_task(id, TaskPatch {worker_report:true,status:Some(TaskStatus::Running),
                status_line:Some("previous-orders-step".into()),..Default::default()})?;
        }
        if guide && tool == Some("belph_report") {
            let mut stage = crate::phases::default_rules().remove(0);
            stage.pstack_playbook = Some("playbook-feature".into());
            core.store.update_task(id, TaskPatch {phase:Some(Some(stage.phase)),plan:Some(vec![stage]),..Default::default()})?;
        }
        core.store.update_task(
            id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                reset_worker_steps:true,
                pstack_active: Some(guide || late),
                pstack_via_mcp: guide || late,
                session_id: Some(format!("opencode:{sid}")),
                ..Default::default()
            },
        )?;
        rpc.prompting = true;
        rpc.turn.session = sid.into();
        if history {
            let old = crate::models::ReportBrief { evidence:Some("old-proof".into()), ..Default::default() };
            core.store.record_answer_with_context(id,"old-question","old-decision",Some(&old))?;
            // 直近の回答5件と対話16件の両方から外す。
            for n in 0..40 { core.store.record_answer(id,&format!("shelf-{n}"),"checked")?; }
            for _ in 0..6 { core.store.record_answer(id,"warehouse-question","east-books")?; }
            let brief = crate::models::ReportBrief { evidence:Some("warehouse-proof".into()), ..Default::default() };
            core.store.record_answer_with_context(id,"warehouse-question","west-books",Some(&brief))?;
            for _ in 0..40 { core.store.add_event(id,"progress","確認")?; }
        }
        if read {
            let approve = async {
                // 1回目は単発。2回目に再読を許可し、3回目だけを自動で通す。
                for (name, repeat) in [("books.txt",false),("books.txt",true),("orders.txt",false),("books.txt",false)] {
                    loop {
                        if let Some(a) = core.store.pending_approvals()?.into_iter().next() {
                            assert_eq!(a.input["belphRepeatRead"],json!(home.path().join(name)));
                            if name == "orders.txt" {
                                let cards = core.board_cards()?;
                                let grant = &cards[0].read_grants[0];
                                assert_eq!(grant.uses,1);
                                assert_eq!(grant.path, home.path().join("books.txt").to_string_lossy());
                                assert!(core.revoke_read(id,"earlier").is_err());
                                core.revoke_read(id,&grant.id)?;
                                assert!(core.board_cards()?[0].read_grants.is_empty());
                            }
                            core.approvals.decide_scoped(&core, &a.id, true, None, repeat)?;
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
                Ok::<_,anyhow::Error>(())
            };
            let (answer, _) = tokio::try_join!(rpc.acp_prompt(sid,"guide-books"),approve)?;
            return Ok(answer);
        }
        if tool.is_some() && !late && !follow {
            return rpc.acp_prompt(sid, "guide-books").await;
        }
        let inject = async {
            first.notified().await;
            orchestrator::message_task(&core, id, "extra-orders".into(), TaskStatus::Running, None, late.then_some("why"))
                .await?;
            if follow {
                while !core.store.list_events(id, 20)?.iter().any(|e| e.kind=="worker_reply") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                orchestrator::message_task(&core, id, "extra-stock".into(), TaskStatus::Running, None, None).await?;
            }
            Ok::<_,anyhow::Error>(())
        };
        let (answer, _) = tokio::try_join!(rpc.acp_prompt(sid, "primary-books"), inject)?;
        Ok::<_, anyhow::Error>(answer)
    };
    let result = tokio::time::timeout(Duration::from_secs(45), work).await;
    control.shutdown();
    server.abort();
    core.runs.unregister_task(id, run);
    assert_eq!(result.unwrap().unwrap()["stopReason"], "end_turn");
    if read {
        assert_eq!(core.store.list_events(id,30).unwrap().iter().filter(|e|e.kind=="repeat_read").count(),1);
        let effort = &core.store.task_effort().unwrap()[0];
        assert_eq!((effort.decisions,effort.repeat_reads,effort.revoked_reads),(4,1,1));
        assert!(saw_both.load(Ordering::SeqCst));
        return;
    }
    if history {
        assert!(saw_both.load(Ordering::SeqCst), "以前の質問と回答を取得できなかった");
        let task = core.store.get_task(id).unwrap().unwrap();
        assert_eq!(task.status,TaskStatus::Running);
        assert_eq!(task.status_line,"過去の回答を照合して続行");
        assert_eq!(core.store.task_effort().unwrap()[0].answer_continuations,1);
        let used = core.store.events_with_replies(id,1,true).unwrap().into_iter()
            .find_map(|e| e.reviewed_answer).unwrap();
        assert_eq!(used.question,"old-question");
        assert_eq!(used.answer,"old-decision");
        assert_eq!(used.report.unwrap()["evidence"],"old-proof");
        assert_eq!(used.reason,"前提に変更なし");
        assert!(core.board_cards().unwrap()[0].status_changes.iter().all(|s| s.current != TaskStatus::NeedsYou));
        return;
    }
    if guide {
        assert!(core.store.list_events(id, 10).unwrap().iter()
            .any(|event| event.kind == "pstack_guide" && event.text == "poteto-mode"), "手順を取得できなかった");
        assert!(saw_both.load(Ordering::SeqCst), "手順がモデルに渡らなかった");
        if tool == Some("belph_pstack_guide") {
            assert!(core.store.pstack_run(id).unwrap().1.contains("playbook-feature"));
        }
        if tool == Some("belph_report") {
            assert_eq!(core.store.get_task(id).unwrap().unwrap().status_line, "在庫を確認中");
        }
        return;
    }
    assert!(saw_both.load(Ordering::SeqCst));
    if follow {
        let events = core.store.list_events(id, 30).unwrap();
        assert_eq!(events.iter().filter(|e| e.kind=="instruction").count(),2);
        assert_eq!(events.iter().filter(|e| e.kind=="worker_reply").count(),2);
        for (question, answer) in [("extra-orders","注文を確認しました"),("extra-stock","在庫も確認しました")] {
            let reply = events.iter().find(|e| e.kind=="worker_reply" && e.text==answer).unwrap();
            assert!(events.iter().any(|e| e.text==question && e.reply_event_id==Some(reply.id)));
        }
        assert_eq!(core.store.awaiting_replies(id).unwrap(),0);
        return;
    }
    if late {
        let events = core.store.list_events(id, 20).unwrap();
        assert_eq!(guide_reports.load(Ordering::SeqCst),2,"途中経過と最終回答の間に手順を受け取れず、再報告が発生");
        assert!(events.iter().any(|e| e.kind=="pstack_guide" && e.text=="why"));
        assert_eq!(events.iter().filter(|e| e.kind=="worker_reply").count(),1);
        let reply = events.iter().find(|e| e.kind=="worker_reply" && e.text=="手順に沿って注文3件を照合しました").unwrap();
        let question = events.iter().find(|e| e.text=="extra-orders" && e.reply_event_id==Some(reply.id)).unwrap();
        assert_eq!(question.reply_progress.as_ref().unwrap()["text"],"注文も確認します");
        assert!(core.board_cards().unwrap()[0].pending_progress.is_empty());
        assert_eq!(question.requested_guide.as_deref(),Some("why"));
        let supplied = events.iter().find(|e| e.kind=="pstack_guide" && Some(e.id)==question.guide_event_id).unwrap();
        assert!(question.id < supplied.id && supplied.id < reply.id);
        assert_eq!(question.guide_at.as_ref(),Some(&supplied.at));
        assert!(core.board_cards().unwrap()[0].uncertain_instructions.is_empty());
        assert_eq!(core.store.awaiting_replies(id).unwrap(), 0);
    }
    assert!(core.store.take_instructions(id).unwrap().is_empty());
    assert_eq!(
        core.store
            .list_events(id, 20)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "instruction")
            .count(),
        1
    );
}

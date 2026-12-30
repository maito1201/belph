//! 実際の Claude Code とループバックの模擬 API で、別プロセスからの会話再開を確認する。
use super::*;
use crate::models::{NewTask, TaskPatch, TaskStatus};
use axum::{http::header, routing::post, Json, Router};
use serde_json::{json, Value};
use std::path::Path;

fn isolated_cli(home: &Path, port: u16) -> Command {
    let exe = PathBuf::from(std::env::var_os("BELPH_TEST_CLAUDE").unwrap());
    assert!(exe.is_absolute() && exe.is_file());
    let mut cmd = Command::new(exe);
    cmd.env_clear();
    #[cfg(windows)]
    {
        for key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let root = PathBuf::from(std::env::var_os("SYSTEMROOT").unwrap());
        let bash = std::env::var_os("BELPH_TEST_GIT_BASH").map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"));
        assert!(bash.is_absolute() && bash.is_file());
        cmd.env("PATH", std::env::join_paths([root.join("System32"), root, bash.parent().unwrap().to_owned()]).unwrap());
        cmd.env("CLAUDE_CODE_GIT_BASH_PATH", bash);
        cmd.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    for key in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "TMPDIR",
                "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
        cmd.env(key, home);
    }
    cmd.env("CLAUDE_CONFIG_DIR", home.join("claude"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("empty.gitconfig"))
        .env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{port}"))
        .env("ANTHROPIC_API_KEY", "sk-ant-local-test-only")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("DISABLE_TELEMETRY", "1")
        .env("DISABLE_ERROR_REPORTING", "1")
        .env("ENABLE_TOOL_SEARCH", "false")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .args(["--bare", "--strict-mcp-config", "--setting-sources", "", "--tools", ""]);
    cmd
}

// 1往復目は Belph の report を呼ばせ、ツール結果の受信後にターンを終える。
fn response(model: &Value, marker: Option<&str>) -> ([(header::HeaderName, &'static str); 1], String) {
    let (block, delta, stop) = match marker {
        Some(line) => (
            json!({"type":"tool_use","id":format!("toolu_{line}"),"name":"mcp__belph__report","input":{}}),
            json!({"type":"input_json_delta","partial_json":json!({"state":"running","status_line":line}).to_string()}),
            "tool_use",
        ),
        None => (json!({"type":"text","text":""}), json!({"type":"text_delta","text":"ok"}), "end_turn"),
    };
    let mut data = String::new();
    for event in [
        json!({"type":"message_start","message":{"type":"message","role":"assistant","id":format!("msg_{}", uuid::Uuid::new_v4()),
            "model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ] {
        data.push_str(&format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap()));
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], data)
}

#[tokio::test]
#[ignore = "BELPH_TEST_CLAUDE に Claude Code 実行ファイルを指定する"]
async fn real_claude_resume_reconnects_to_the_new_task_mcp_url() -> Result<()> {
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("work");
    std::fs::create_dir(&cwd)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let carried = Arc::new(AtomicBool::new(false));
    let seen = carried.clone();
    let app = Router::new().route("/v1/messages", post(move |Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let messages = body["messages"].as_array().unwrap();
            let has = |s: &str| messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains(s));
            let has_report = body["tools"].as_array().is_some_and(|tools|
                tools.iter().any(|tool| tool["name"] == "mcp__belph__report"));
            let resumed = has("resume-inventory");
            if resumed && has("start-orders") {
                seen.store(true, Ordering::SeqCst);
            }
            let marker = if resumed { "inventory-ok" } else { "orders-ok" };
            // システムの説明文や別ターンの tool_result を、この報告の応答と取り違えない。
            let tool_id = format!("toolu_{marker}");
            let answered = messages.iter().filter_map(|msg| msg["content"].as_array()).flatten()
                .any(|block| block["type"] == "tool_result" && block["tool_use_id"] == tool_id);
            response(&body["model"], (has_report && !answered && (resumed || has("start-orders"))).then_some(marker))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let env = crate::env::ClaudeEnv { home: home.path().into(), ..crate::env::ClaudeEnv::for_tests() };
    let core = Core::new(crate::store::Store::open_in_memory()?, Arc::new(crate::events::RecordingSink::default()), env, home.path().into());
    let endpoint = mcp::serve(core.clone()).await?;
    let id = core.store.create_task(NewTask { title: "注文".into(), plan: Some(vec![]), ..Default::default() })?.id;
    let sid = uuid::Uuid::new_v4().to_string();
    let mut spec = RunSpec {
        kind: RunKind::Worker(id), cwd, scope: McpScope::Task(id), session: SessionMode::New(sid.clone()),
        model: Some("sonnet".into()), name: None, append_system_prompt: None, prompt: None,
        stream_input: false, include_partial: false, can_ask: true,
    };
    let mut previous_url = None;
    for (prompt, expected) in [("start-orders", "orders-ok"), ("resume-inventory", "inventory-ok")] {
        spec.prompt = Some(prompt.into());
        let control = RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        let url = endpoint.run_url(&spec.scope, &control);
        assert_ne!(previous_url.as_ref(), Some(&url));
        let config = write_mcp_config(&home.path().join("mcp"), &spec.scope, &endpoint.config_json(&spec.scope, &control))?;
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Running), session_id: Some(sid.clone()), ..Default::default() })?;
        let mut process = spawn_claude(isolated_cli(home.path(), port), &spec, config, control.clone())?;
        let result = tokio::time::timeout(Duration::from_secs(45), async {
            let mut session = None;
            let mut received = false;
            let mut completed = false;
            while let Some(msg) = process.rx.recv().await {
                match msg {
                    RunMsg::Event(StreamEvent::Init { session_id, .. }) => session = Some(session_id),
                    RunMsg::Event(StreamEvent::ToolResult { tool_use_id, is_error, .. })
                        if tool_use_id == format!("toolu_{expected}") => received = !is_error,
                    RunMsg::Event(StreamEvent::Result { ok, permission_denials, .. }) => completed = ok && permission_denials == 0,
                    RunMsg::Exited { code: Some(0), killed: false, .. } => {
                        anyhow::ensure!(received, "{prompt}: report の成功応答なし");
                        anyhow::ensure!(completed, "{prompt}: ターンが正常に完了しなかった");
                        return Ok(session);
                    }
                    RunMsg::Exited { code, stderr_tail, .. } => anyhow::bail!("CLI exit {code:?}: {stderr_tail}"),
                    _ => {}
                }
            }
            anyhow::bail!("Claude Code 終了通知なし")
        }).await;
        if result.is_err() {
            control.kill();
            control.wait_exited(Duration::from_secs(10)).await;
        }
        core.runs.unregister_task(id, run);
        assert_eq!(result??.as_deref(), Some(sid.as_str()));
        assert_eq!(core.store.get_task(id)?.unwrap().status_line, expected);
        previous_url = Some(url);
        spec.session = SessionMode::Resume(sid.clone());
    }
    server.abort();
    assert!(carried.load(Ordering::SeqCst), "再開時に最初の依頼が見つからない");
    Ok(())
}

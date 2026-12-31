//! スタブの通知と、明示的に指定された隔離 Codex からローカル MCP への接続を調べる。モデルへの送信はしない。
use super::*;
use crate::mcp::McpScope;
use crate::models::{NewTask, TaskPatch, TaskStatus};
use std::path::Path;

const WORKTREE_ADD: &str = "git worktree add -b book-orders ../orders";

// 1本の接続に別の会話・直前のターン・現在のターンが混ざる状況を標準入出力で再現する。
#[test]
fn mixed_turn_peer() {
    let Ok(case) = std::env::var("BELPH_TEST_MIXED_TURN") else {
        return;
    };
    let read = || {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let req = read();
    assert_eq!(req["method"], "turn/start");
    assert_eq!(req["params"]["threadId"], "orders");
    println!();
    let start = || {
        println!(
            "{}",
            json!({"id":req["id"],"result":{"turn":{"id":"active","status":"inProgress"}}})
        )
    };
    let event =
        |method: &str, params: Value| println!("{}", json!({"method":method,"params":params}));
    let completed = |thread: &str, id: &str, status: &str| {
        event(
            "turn/completed",
            json!({
                "threadId":thread,"turn":{"id":id,"status":status,"error":{"message":"別の集計です"}}
            }),
        )
    };
    if !case.starts_with("early") {
        start();
    }
    for (thread, turn) in [("stock", "active"), ("orders", "old")] {
        event(
            "item/agentMessage/delta",
            json!({"threadId":thread,"turnId":turn,"itemId":"text","delta":"在庫"}),
        );
        event(
            "item/completed",
            json!({"threadId":thread,"turnId":turn,
            "item":{"id":"text","type":"agentMessage","text":"在庫です"}}),
        );
        event(
            "turn/plan/updated",
            json!({"threadId":thread,"turnId":turn,
            "plan":[{"step":"在庫","status":"inProgress"}]}),
        );
        event(
            "item/completed",
            json!({"threadId":thread,"turnId":turn,
            "item":{"id":"changes","type":"fileChange","status":"completed","changes":[{"path":"stock.txt"}]}}),
        );
    }
    match case.as_str() {
        "foreign" => completed("stock", "active", "failed"),
        "old" | "early" => completed("orders", "old", "failed"),
        "incomplete" => {
            event(
                "turn/completed",
                json!({"turn":{"id":"active","status":"failed"}}),
            );
            event(
                "turn/completed",
                json!({"threadId":"orders","turn":{"status":"failed"}}),
            );
        }
        _ => (),
    }
    event(
        "turn/plan/updated",
        json!({"threadId":"orders","turnId":"active",
        "plan":[{"step":"注文","status":"inProgress"}]}),
    );
    if case == "worktree-approval" {
        assert_eq!(
            req["params"]["input"][0]["text"],
            crate::prompts::WORKTREE_CHECK
        );
        // JSON 通知だけを送る。正常終了後にも同じコマンドを申請する相手を想定する。
        for (number, id, decision, status, code) in [
            (61, "first", "accept", "completed", Some(0)),
            (62, "again", "decline", "declined", None),
        ] {
            let mut item = json!({"id":id,"type":"commandExecution","command":WORKTREE_ADD,
                "cwd":"/shop","status":"inProgress"});
            event(
                "item/started",
                json!({"threadId":"orders","turnId":"active","item":item}),
            );
            println!(
                "{}",
                json!({"id":number,"method":"item/commandExecution/requestApproval",
                "params":{"threadId":"orders","turnId":"active","itemId":id,
                    "command":WORKTREE_ADD,"cwd":"/shop"}})
            );
            let answer = read();
            assert_eq!(answer["id"], number);
            assert_eq!(answer["result"], json!({"decision":decision}));
            item["status"] = json!(status);
            item["exitCode"] = json!(code);
            event(
                "item/completed",
                json!({"threadId":"orders","turnId":"active","item":item}),
            );
        }
        for (turn, status, code) in [
            ("old", "completed", Some(0)),
            ("active", "completed", None),
            ("active", "failed", Some(1)),
        ] {
            event(
                "item/completed",
                json!({"threadId":"orders","turnId":turn,
                "item":{"id":status,"type":"commandExecution","command":WORKTREE_ADD,
                    "cwd":"/shop","status":status,"exitCode":code}}),
            );
        }
    } else if case.ends_with("approval") {
        for id in ["book", "order"] {
            event(
                "item/started",
                json!({"threadId":"orders","turnId":"active","item":{
                "type":"mcpToolCall","id":id,"server":"belph","tool":"get_task","arguments":{}}}),
            );
        }
        event(
            "item/started",
            json!({"threadId":"orders","turnId":"active","item":{
            "type":"fileChange","id":"changes","changes":[{"path":"orders.txt"}]}}),
        );
        event(
            "item/started",
            json!({"threadId":"orders","turnId":"old","item":{
            "type":"fileChange","id":"changes","changes":[{"path":"stock.txt"}]}}),
        );
        println!(
            "{}",
            json!({"id":43,"method":"item/fileChange/requestApproval",
            "params":{"threadId":"orders","turnId":"active","itemId":"changes"}})
        );
        let answer = read();
        assert_eq!(answer["id"], 43);
        assert_eq!(answer["result"]["decision"], "accept");
        if case == "early-approval" {
            // 承認応答を返すまで開始応答がなくても表示・操作で行き詰まらない。
            start();
        }
        for (thread, turn, id) in [
            ("orders", "old", "book"),
            ("stock", "active", "order"),
            ("orders", "active", "order"),
            ("orders", "active", "book"),
        ] {
            event(
                "item/completed",
                json!({"threadId":thread,"turnId":turn,"item":{
                "type":"mcpToolCall","id":id,"status":"completed"}}),
            );
        }
        event(
            "item/completed",
            json!({"threadId":"orders","turnId":"active","item":{
            "type":"fileChange","id":"changes","status":"completed","changes":[{"path":"orders.txt"}]}}),
        );
    }
    event(
        "item/agentMessage/delta",
        json!({"threadId":"orders","turnId":"active","itemId":"text","delta":"注文"}),
    );
    event(
        "item/completed",
        json!({"threadId":"orders","turnId":"active",
        "item":{"id":"text","type":"agentMessage","text":"注文です"}}),
    );
    completed("orders", "active", "completed");
    if case == "early" {
        completed("stock", "active", "failed");
        start();
    }
}

async fn mixed_turn(case: &str) -> Result<Vec<StreamEvent>> {
    let home = tempfile::tempdir()?;
    let core = crate::state::testing::core_with_fake_claude(home.path(), "");
    let task = core
        .store
        .create_task(NewTask {
            title: "注文".into(),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        task,
        TaskPatch {
            status: Some(TaskStatus::Running),
            session_id: Some("codex:orders".into()),
            ..Default::default()
        },
    )?;
    let worker = case.ends_with("approval");
    let spec = RunSpec {
        kind: if worker {
            RunKind::Worker(task)
        } else {
            RunKind::Secretary
        },
        cwd: home.path().into(),
        scope: McpScope::Task(task),
        session: SessionMode::Ephemeral,
        name: None,
        prompt: None,
        append_system_prompt: None,
        model: None,
        stream_input: false,
        include_partial: true,
        can_ask: worker,
    };
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args([
        "--exact",
        "agent_rpc::codex_test::mixed_turn_peer",
        "--nocapture",
    ])
    .env("BELPH_TEST_MIXED_TURN", case);
    let control = RunControl::new();
    let run = core.runs.try_register_task(task, control.clone()).unwrap();
    let (mut rpc, mut events) =
        start_rpc(&core, cmd, AgentProvider::Codex, &spec, control.clone())?;
    let decision = async {
        if case == "worktree-approval" {
            for allow in [true, false] {
                loop {
                    if let Some(a) = core.store.pending_approvals()?.first() {
                        assert_eq!(a.task_id, Some(task));
                        assert_eq!(a.input["command"], WORKTREE_ADD);
                        core.approvals.decide(&core, &a.id, allow, None)?;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        } else if worker {
            loop {
                if let Some(a) = core.store.pending_approvals()?.first() {
                    assert_eq!(a.input["file_path"], "orders.txt");
                    core.approvals.decide(&core, &a.id, true, None)?;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let text = if case == "worktree-approval" {
        crate::prompts::WORKTREE_CHECK
    } else {
        "注文"
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::try_join!(rpc.prompt("orders", text, None), decision)
    })
    .await??;
    control.shutdown();
    core.runs.unregister_task(task, run);
    let mut output = vec![];
    while let Ok(RunMsg::Event(e)) = events.try_recv() {
        output.push(e);
    }
    Ok(output)
}

#[tokio::test]
async fn codex_worktree_prompt_preserves_single_use_approval_and_exact_exit_status() -> Result<()> {
    let output = mixed_turn("worktree-approval").await?;
    let commands: Vec<_> = output
        .iter()
        .filter_map(|event| match event {
            StreamEvent::CommandEnd {
                command,
                exit_code,
                failed,
                ..
            } if command == WORKTREE_ADD => Some((*exit_code, *failed)),
            _ => None,
        })
        .collect();
    assert_eq!(commands, [(Some(0), false), (None, false), (Some(1), true)]);
    assert!(output.iter().any(|event| matches!(event,
        StreamEvent::ToolFinished {id, outcome: crate::stream::ToolOutcome::Cancelled} if id == "again"
    )));
    Ok(())
}

#[tokio::test]
async fn codex_ignores_other_thread_completion_and_output() -> Result<()> {
    let output = mixed_turn("foreign").await?;
    assert!(
        matches!(output.last(), Some(StreamEvent::Result {ok:true,text,..}) if text=="注文です"),
        "{output:?}"
    );
    Ok(())
}

#[tokio::test]
async fn codex_ignores_other_turn_in_same_thread_even_before_start_response() -> Result<()> {
    for case in ["old", "early", "incomplete"] {
        let output = mixed_turn(case).await?;
        assert!(
            matches!(output.as_slice(),[StreamEvent::MessageStart,
            StreamEvent::WorkerPlan(steps),StreamEvent::TextDelta{text:delta},
            StreamEvent::AssistantText{text},StreamEvent::Result{ok:true,text:answer,..}
        ] if steps[0].text=="注文" && delta=="注文" && text=="注文です" && answer==text),
            "{case} {output:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn codex_approval_and_parallel_mcp_events_belong_to_the_active_turn() -> Result<()> {
    for case in ["approval", "early-approval"] {
        let events = mixed_turn(case).await?;
        let starts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ToolUse { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let ends: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ToolFinished { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, ["book", "order", "changes"]);
        assert_eq!(ends, ["order", "book", "changes"]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, StreamEvent::FilesChanged))
                .count(),
            1
        );
        assert!(
            matches!(events.last(),Some(StreamEvent::Result{ok:true,text,..}) if text=="注文です")
        );
    }
    Ok(())
}

fn isolated_codex(home: &Path, url: &str) -> Command {
    let exe = std::path::PathBuf::from(std::env::var_os("BELPH_TEST_CODEX").unwrap());
    assert!(exe.is_absolute() && exe.is_file());
    assert!(url.starts_with("http://127.0.0.1:"));
    let mut cmd = Command::new(exe);
    cmd.arg("app-server").env_clear();
    for key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TMP",
        "TEMP",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
    ] {
        cmd.env(key, home);
    }
    cmd.env("CODEX_HOME", home.join(".codex"));
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "OPENAI_BASE_URL"] {
        cmd.env(key, "http://127.0.0.1:1");
    }
    cmd.env("NO_PROXY", "127.0.0.1,localhost");
    for setting in [
        r#"cli_auth_credentials_store="file""#,
        r#"mcp_oauth_credentials_store="file""#,
        r#"model_provider="belph_local""#,
        r#"model_providers.belph_local.name="Local""#,
        r#"model_providers.belph_local.base_url="http://127.0.0.1:1/v1""#,
        r#"model_providers.belph_local.wire_api="responses""#,
        "analytics.enabled=false",
        "check_for_update_on_startup=false",
        "mcp_servers.belph.required=true",
        r#"mcp_servers.belph.default_tools_approval_mode="approve""#,
        &format!("mcp_servers.belph.url={}", json!(url)),
    ] {
        cmd.args(["-c", setting]);
    }
    cmd
}

async fn open_thread(rpc: &mut Rpc, cwd: &Path, previous: Option<&str>) -> Result<String> {
    rpc.call(
        "initialize",
        json!({
            "clientInfo":{"name":"belph","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }),
    )
    .await?;
    rpc.send(json!({"method":"initialized"})).await?;
    let mut params = json!({"cwd":cwd,"sandbox":"read-only","approvalPolicy":"never"});
    let method = if let Some(id) = previous {
        params["threadId"] = json!(id);
        "thread/resume"
    } else {
        "thread/start"
    };
    let result = rpc.call(method, params).await?;
    let sid = result["thread"]["id"]
        .as_str()
        .context("会話 ID がありません")?;
    Ok(sid.to_owned())
}

async fn report(rpc: &mut Rpc, thread: &str, text: &str) -> Result<Value> {
    rpc.call(
        "mcpServer/tool/call",
        json!({
            "threadId":thread, "server":"belph", "tool":"report",
            "arguments":{"state":"running","status_line":text}
        }),
    )
    .await
}

#[tokio::test]
#[ignore = "BELPH_TEST_CODEX に Codex CLI 実行ファイルの絶対パスを指定する"]
async fn real_codex_rejects_previous_worker_after_task_resume() -> Result<()> {
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    std::fs::create_dir(home.path().join(".codex"))?;
    let core = crate::state::testing::core_with_fake_claude(home.path(), "");
    let endpoint = crate::mcp::serve(core.clone()).await?;
    let id = core
        .store
        .create_task(NewTask {
            title: "注文".into(),
            ..Default::default()
        })?
        .id;
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd,
        scope: McpScope::Task(id),
        session: SessionMode::New(uuid::Uuid::new_v4().to_string()),
        name: None,
        prompt: None,
        append_system_prompt: None,
        model: None,
        stream_input: false,
        include_partial: false,
        can_ask: false,
    };
    let launch = |control: &Arc<RunControl>| {
        let url = endpoint.run_url(&spec.scope, control);
        let cmd = isolated_codex(home.path(), &url);
        start_rpc(&core, cmd, AgentProvider::Codex, &spec, control.clone())
    };
    let original = RunControl::new();
    let current = RunControl::new();
    let result = tokio::time::timeout(Duration::from_secs(60), async {
        let old_run = core.runs.try_register_task(id, original.clone()).unwrap();
        let (mut first, _events) = launch(&original)?;
        let sid = open_thread(&mut first, &spec.cwd, None).await?;
        first.call("thread/inject_items", json!({"threadId":sid, "items":[
            {"type":"message","role":"user","content":[{"type":"input_text","text":"注文を確認"}]}
        ]})).await?;
        core.store.update_task(
            id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                session_id: Some(format!("codex:{sid}")),
                ..Default::default()
            },
        )?;
        report(&mut first, &sid, "注文を確認中").await?;
        assert_eq!(
            core.store.get_task(id)?.unwrap().status_line,
            "注文を確認中"
        );

        // 実行を切り替えた直後、古いプロセスがまだ生きていても報告は通らない。
        core.runs.unregister_task(id, old_run);
        let new_run = core.runs.try_register_task(id, current.clone()).unwrap();
        assert!(!original.has_exited());
        let late = report(&mut first, &sid, "古い報告")
            .await
            .expect_err("古い接続で報告できた");
        assert!(
            late.to_string().contains("404"),
            "旧接続が 404 で拒否されなかった"
        );
        assert_eq!(
            core.store.get_task(id)?.unwrap().status_line,
            "注文を確認中"
        );

        // Codex の会話は書き込みプロセスが一つに限られるため、再開前に元のプロセスを終了する。
        original.shutdown();
        assert!(original.wait_exited(Duration::from_secs(5)).await);
        let (mut second, _events) = launch(&current)?;
        let resumed = open_thread(&mut second, &spec.cwd, Some(&sid)).await?;
        assert_eq!(sid, resumed);
        report(&mut second, &resumed, "在庫を確認中").await?;
        assert_eq!(
            core.store.get_task(id)?.unwrap().status_line,
            "在庫を確認中"
        );
        core.runs.unregister_task(id, new_run);
        Ok::<_, anyhow::Error>(())
    })
    .await;
    original.shutdown();
    current.shutdown();
    let stopped = tokio::join!(
        original.wait_exited(Duration::from_secs(5)),
        current.wait_exited(Duration::from_secs(5))
    );
    result??;
    assert_eq!(stopped, (true, true));
    Ok(())
}

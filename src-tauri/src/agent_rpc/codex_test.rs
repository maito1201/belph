//! 実際の Codex app-server からローカルの Belph MCP を直接呼ぶ。モデルへの送信はしない。
use super::*;
use crate::mcp::McpScope;
use crate::models::{NewTask, TaskPatch, TaskStatus};
use std::path::Path;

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

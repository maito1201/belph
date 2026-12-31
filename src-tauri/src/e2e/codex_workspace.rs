//! 実 Codex CLI とローカル MCP。モデルはループバックの固定応答だけを使う。
use super::*;
use anyhow::{Context, Result, ensure};
use axum::{Router, http::header, routing::post};
use serde_json::{Value, json};
use std::{env, fs, path::Path, process::Command};

const TEST: &str =
    "e2e::codex_workspace::real_codex_empty_start_and_resume_keep_the_ticket_checkout";
const ISOLATED: &str = "BELPH_TEST_TICKET_HOME";

// runner の起動経路を置き換えずに環境を隔離する。並列中のほかの試験の環境は変更しない。
fn isolated(home: &Path, cli: &Path) -> Result<()> {
    ensure!(
        cli.is_absolute() && cli.is_file(),
        "Codex CLI の絶対パスを指定してください"
    );
    let git = crate::taskdiff::GitConfig::from_env(&ClaudeEnv::for_tests()).program;
    let mut paths = vec![
        cli.parent().unwrap().to_owned(),
        git.parent().context("Git が必要です")?.to_owned(),
    ];
    if let Some(system) = env::var_os("SYSTEMROOT") {
        paths.push(PathBuf::from(system).join("System32"));
    }
    #[cfg(unix)]
    paths.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    let mut child = Command::new(env::current_exe()?);
    child
        .args([
            "--exact",
            TEST,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(home)
        .env_clear()
        .env("PATH", env::join_paths(paths)?)
        .env("BELPH_TEST_CODEX", cli)
        .env(ISOLATED, home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE"] {
        if let Some(value) = env::var_os(key) {
            child.env(key, value);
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
        child.env(key, home);
    }
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "OPENAI_BASE_URL"] {
        child.env(key, "http://127.0.0.1:1");
    }
    child.env("NO_PROXY", "127.0.0.1,localhost");
    ensure!(
        child.status()?.success(),
        "隔離した Codex の試験に失敗しました"
    );
    ensure!(
        home.join("checked").is_file(),
        "隔離した試験が実行されませんでした"
    );
    Ok(())
}

fn shop(source: &Path) -> Result<()> {
    fs::create_dir(source)?;
    fs::write(source.join("catalog"), "book A\n")?;
    for args in [
        &["init", "-q", "-b", "shelves"][..],
        &["config", "user.name", "Bookshop"],
        &["config", "user.email", "shop@example.com"],
        &["add", "catalog"],
        &["commit", "-qm", "add book A"],
    ] {
        ensure!(
            Command::new("git")
                .current_dir(source)
                .args(args)
                .status()?
                .success(),
            "テスト用の書店の準備に失敗しました"
        );
    }
    Ok(())
}

// Belph が送ったパスや実行役の自己申告で代用せず、CLI が今回記録した各ターンを読む。
fn turn_directories(dir: &Path, thread: &str, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            turn_directories(&entry.path(), thread, found)?;
        } else if entry
            .file_name()
            .to_string_lossy()
            .ends_with(&format!("-{thread}.jsonl"))
        {
            for line in fs::read_to_string(entry.path())?.lines() {
                let row: Value = serde_json::from_str(line)?;
                if row["type"] == "turn_context" {
                    let cwd = row["payload"]["cwd"]
                        .as_str()
                        .context("ターンの cwd がありません")?;
                    found.push(Path::new(cwd).canonicalize()?);
                }
            }
        }
    }
    Ok(())
}

async fn settled(core: &Core, id: i64) -> Result<String> {
    let task = wait_for(Duration::from_secs(60), || {
        if core.runs.is_task_running(id) {
            return None;
        }
        wait_task_status(core, id, &[TaskStatus::NeedsYou])
    })
    .await
    .context("Codex が終わりませんでした")?;
    // 固定応答はテキストだけで完了報告をしない。エラーによる停止は成功に数えない。
    assert_eq!(task.needs.as_deref(), Some("結果を確認してください"));
    let sid = task.session_id.context("会話がありません")?;
    Ok(AgentProvider::Codex
        .native_session_id(&sid)
        .context("Codex の会話がありません")?
        .to_owned())
}

#[tokio::test]
#[ignore = "BELPH_TEST_CODEX に Codex CLI 実行ファイルの絶対パスを指定する"]
async fn real_codex_empty_start_and_resume_keep_the_ticket_checkout() -> Result<()> {
    let cli =
        PathBuf::from(env::var_os("BELPH_TEST_CODEX").context("BELPH_TEST_CODEX が必要です")?);
    let Some(home) = env::var_os(ISOLATED).map(PathBuf::from) else {
        let temp = tempfile::tempdir()?;
        return isolated(temp.path(), &cli);
    };
    assert_eq!(env::current_dir()?.canonicalize()?, home.canonicalize()?);
    let codex = home.join(".codex");
    assert_eq!(
        env::var_os("CODEX_HOME").map(PathBuf::from).as_ref(),
        Some(&codex)
    );
    fs::create_dir(&codex)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    fs::write(
        codex.join("config.toml"),
        format!(
            r#"
cli_auth_credentials_store = "file"
mcp_oauth_credentials_store = "file"
check_for_update_on_startup = false
analytics.enabled = false
model_provider = "belph_local"
[model_providers.belph_local]
name = "Local"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
"#
        ),
    )?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new().route("/v1/responses", post(move || {
        let tx = tx.clone();
        async move {
            let id = format!("resp_{}", uuid::Uuid::new_v4().simple());
            let _ = tx.send(());
            let item = json!({"type":"message","role":"assistant","id":"msg_books","status":"completed",
                "content":[{"type":"output_text","text":"書籍を確認しました。","annotations":[]}]});
            let events = [
                json!({"type":"response.created","response":{"id":id,"status":"in_progress"}}),
                json!({"type":"response.output_item.done","output_index":0,"item":item}),
                json!({"type":"response.completed","response":{"id":id,"status":"completed","output":[item]}}),
            ];
            let body = events.iter().map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap())).collect::<String>();
            ([(header::CONTENT_TYPE, "text/event-stream")], body)
        }
    }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let source = home.join("shop");
    shop(&source)?;
    let env = ClaudeEnv {
        home: home.clone(),
        claude_path: None,
        path_var: env::var("PATH")?,
    };
    let cmd = env.agent_command(AgentProvider::Codex)?;
    assert_eq!(
        Path::new(cmd.as_std().get_program()).canonicalize()?,
        cli.canonicalize()?
    );
    let core = Core::new(
        Store::open_in_memory()?,
        Arc::new(RecordingSink::default()),
        env,
        home.clone(),
    );
    core.store.update_settings(SettingsPatch {
        agent_provider: Some(AgentProvider::Codex),
        autopilot: Some(false),
        onboarding_done: Some(true),
        default_cwd: Some(source.to_string_lossy().into_owned()),
        ..Default::default()
    })?;
    mcp::serve(core.clone()).await?;
    let t = core.store.create_task(NewTask {
        title: "書籍の注文を確認".into(),
        plan: Some(vec![]),
        ..Default::default()
    })?;
    let plan = crate::ticket_workspace::view(&core, t.id)?.context("専用の作業場所を選べません")?;
    orchestrator::start_ticket(&core, t.id, &t.updated_at, "", Some(&plan))?;
    let thread = settled(&core, t.id).await?;
    rx.try_recv()?;
    let checkout = core
        .store
        .ticket_checkout(t.id)?
        .context("作業場所が未登録です")?;
    assert_ne!(source.canonicalize()?, checkout.root.canonicalize()?);
    let mut first = Vec::new();
    turn_directories(&codex.join("sessions"), &thread, &mut first)?;
    assert_eq!(first, [checkout.root.canonicalize()?]);
    fs::write(checkout.root.join("catalog"), "book A\nbook B\n")?;
    // 画面の「同じ場所で再開」と同じ宛先・停止条件の照合を通す。
    let stopped = orchestrator::stop_task(&core, t.id, None).await?;
    assert_eq!(stopped.status, crate::models::TaskStatus::Blocked);
    orchestrator::message_task(
        &core,
        t.id,
        "続きから再開".into(),
        stopped.status,
        None,
        None,
    )
    .await?;
    assert_eq!(settled(&core, t.id).await?, thread);
    rx.try_recv()?;
    assert!(rx.try_recv().is_err());
    let mut turns = Vec::new();
    turn_directories(&codex.join("sessions"), &thread, &mut turns)?;
    assert_eq!(
        turns,
        [checkout.root.canonicalize()?, checkout.root.canonicalize()?]
    );
    assert_eq!(fs::read_to_string(source.join("catalog"))?, "book A\n");
    let diff = crate::taskdiff::get_task_diff(&core.store, t.id)?;
    assert_eq!((diff.live, diff.additions, diff.files.len()), (false, 1, 1));
    assert_eq!(diff.files[0].path, "catalog");
    fs::write(home.join("checked"), b"ok")?;
    Ok(())
}

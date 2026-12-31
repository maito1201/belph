use super::*;
use crate::models::{ReportBrief, TaskPatch};
use tokio::time::{pause, resume, sleep, timeout};

// 実際の標準入出力を通す。追加指示の実行中に最初の依頼だけの応答が返る。
#[test]
fn peer() {
    let Ok(mode) = std::env::var("BELPH_TEST_ACP_FOLLOWUP") else {
        return;
    };
    let read = || -> Value {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let end = |msg: &Value| {
        println!(
            "\n{}",
            json!({"id":msg["id"],"result":{"stopReason":"end_turn"}})
        )
    };
    let primary = read();
    let first = read();
    assert!(
        first["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("入荷数は？")
    );
    end(&primary);
    println!(
        "{}",
        json!({"id":41,"method":"session/request_permission","params":{
        "sessionId":"books","toolCall":{"toolCallId":"41","title":"Bash","rawInput":{"command":"git status"}},
        "options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}})
    );
    let decision = read();
    assert_eq!(decision["id"], 41);
    assert_eq!(decision["result"]["outcome"]["optionId"], "no");
    if mode == "follow" {
        let next = read();
        assert!(
            next["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("差だけ教えて")
        );
        end(&next);
        end(&first);
    }
    let _ = read();
}

async fn elapse() {
    // 別プロセスのI/Oを待つ間も、スケジューラーの自動送りに依存しない。
    pause();
    tokio::time::advance(Duration::from_secs(65)).await;
    resume();
}

async fn exercise(mode: &str) -> Result<()> {
    let (core, _) = crate::state::testing::core_with_sink();
    let id = core
        .store
        .create_task(NewTask {
            title: "在庫".into(),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            session_id: Some("opencode:books".into()),
            ..Default::default()
        },
    )?;
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd: std::env::current_dir()?,
        session: SessionMode::Ephemeral,
        scope: mcp::McpScope::Task(id),
        name: None,
        append_system_prompt: None,
        prompt: None,
        model: None,
        stream_input: false,
        include_partial: false,
        can_ask: true,
    };
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args([
        "--exact",
        "agent_rpc::tests::acp_followup::peer",
        "--nocapture",
    ])
    .env("BELPH_TEST_ACP_FOLLOWUP", mode);
    let control = RunControl::new();
    core.runs.try_register_task(id, control.clone()).unwrap();
    let (mut rpc, _events) =
        start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
    rpc.prompting = true;
    rpc.turn.session = "books".into();
    core.store.queue_instruction(id, "入荷数は？")?;
    control.instruction.notify_one();
    let mut run = Box::pin(rpc.acp_prompt("books", "照合して"));
    let waiting = async {
        loop {
            if let Some(a) = core.store.pending_approvals()?.pop() {
                return Ok::<_, anyhow::Error>(a);
            }
            sleep(Duration::from_millis(5)).await;
        }
    };
    let approval = tokio::select! {
        result = &mut run => bail!("判断を待たず終了 {result:?}"),
        a = timeout(Duration::from_secs(10),waiting) => a??,
    };
    // 実時間での短い模擬応答では、旧実装の30秒打ち切りを検知できない。
    elapse().await;
    assert!(
        timeout(Duration::from_millis(100), &mut run).await.is_err(),
        "承認中に追加の依頼を打ち切った"
    );

    core.approvals.decide(&core, &approval.id, false, None)?;
    let first = core
        .store
        .list_events(id, 20)?
        .into_iter()
        .find(|e| e.kind == "steering_instruction")
        .unwrap();
    assert!(
        core.store
            .confirm_steer_receipt(id, first.id, "opencode:books", false)?
    );
    core.store.update_task(
        id,
        TaskPatch {
            status: Some(TaskStatus::Running),
            worker_report: true,
            brief: Some(ReportBrief {
                reply: Some("3冊".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )?;
    match mode {
        "follow" => {
            core.store.queue_instruction(id, "差だけ教えて")?;
            control.instruction.notify_one();
            assert_eq!(
                timeout(Duration::from_secs(10), &mut run).await??["stopReason"],
                "end_turn"
            );
            assert_eq!(
                core.store
                    .list_events(id, 20)?
                    .iter()
                    .filter(|e| e.kind == "instruction")
                    .count(),
                2
            );
            assert!(core.store.take_instructions(id)?.is_empty());
        }
        "kill" => {
            control.kill();
            assert!(timeout(Duration::from_secs(10), &mut run).await?.is_err());
        }
        _ => {
            elapse().await;
            assert!(
                timeout(Duration::from_millis(100), &mut run).await.is_err(),
                "報告準備中の処理を打ち切った"
            );
            core.store.update_task(
                id,
                TaskPatch {
                    status: Some(TaskStatus::Done),
                    result: Some("3冊".into()),
                    ..Default::default()
                },
            )?;
            elapse().await;
            timeout(Duration::from_secs(3), &mut run).await??;
        }
    }
    drop(run);
    control.shutdown();
    assert!(control.wait_exited(Duration::from_secs(10)).await);
    Ok(())
}

#[tokio::test]
async fn approval_and_followup_after_primary() -> Result<()> {
    exercise("follow").await
}

#[tokio::test]
async fn stop_during_followup() -> Result<()> {
    exercise("kill").await
}

#[tokio::test]
async fn missing_response_after_final_report() -> Result<()> {
    exercise("missing").await
}

//! 本人が編集を止めた後、担当の読取から報告までの間に別の入荷があった場合。
use super::*;
use std::path::Path;
use tokio::sync::oneshot;

const ASK: &str = "地図帳の在庫を台帳と照合";
const INSTRUCTION: &str = "台帳は変えずに、注文5冊との差だけ報告して";
const ORIGINAL: &str = "title,stock\natlas,7\n";
const UPDATED: &str = "title,stock\natlas,8\n";

// 実際にモデルへ届いた会話を見て次のツールを呼ぶ。テストから読取番号を注入しない。
struct TurnRequest {
    messages: Vec<Value>,
    source_schema: Value,
    response: oneshot::Sender<Value>,
}

impl TurnRequest {
    fn call(self, id: &str, name: &str, args: Value) -> Result<()> {
        self.response
            .send(json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function",
                "function":{"name":name,"arguments":args.to_string()}
            }]}))
            .map_err(|_| anyhow!("{name} の呼び出し前に会話が終了"))
    }

    fn instruction(&self) -> Option<i64> {
        self.messages.iter().find_map(|message| {
            let text = message["content"].to_string();
            if message["role"] != "user" || !text.contains(INSTRUCTION) {
                return None;
            }
            assert!(text.contains("sourceRead") && text.contains("source_read"));
            text.split_once("received_instruction_id に ")?
                .1
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    }

    fn output(&self, id: &str) -> Result<&str> {
        let content = &self
            .messages
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
            .with_context(|| format!("{id} の結果がない"))?["content"];
        content
            .as_str()
            .or_else(|| content[0]["text"].as_str())
            .context("ツールの出力形式が不明")
    }

    fn mcp(&self, id: &str) -> Result<Value> {
        let text = self.output(id)?;
        serde_json::Deserializer::from_str(text)
            .into_iter::<Value>()
            .next()
            .context("MCP 応答が空")?
            .with_context(|| format!("{id}: {text}"))
    }
}

async fn next(
    model: &mut mpsc::UnboundedReceiver<TurnRequest>,
    after: &str,
) -> Result<TurnRequest> {
    tokio::time::timeout(Duration::from_secs(10), model.recv())
        .await
        .with_context(|| format!("{after} の後にモデルの呼び出しがない"))?
        .context("モデルとの接続が終了")
}

async fn approve(core: &SharedCore, id: i64, file: &Path, edit: bool) -> Result<()> {
    let request = loop {
        if let Some(a) = core.approvals.pending(core)?.into_iter().next() {
            break a;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(request.task_id, Some(id));
    let meta = &request.input["belphApproval"];
    assert_eq!(meta["target"], json!(file));
    if edit {
        assert_eq!(meta["intent"], "edit");
        let grant = &core.board_cards()?[0].read_grants[0];
        assert_eq!(grant.uses, 0);
        core.approvals.decide_with_comparison(
            core,
            &request.id,
            false,
            Some(INSTRUCTION.into()),
            false,
            Some(&grant.id),
        )?;
    } else {
        assert_eq!(meta["intent"], "read");
        core.approvals
            .decide_scoped(core, &request.id, true, None, true)?;
    }
    Ok(())
}

async fn exercise(
    core: &SharedCore,
    id: i64,
    file: &Path,
    mut model: mpsc::UnboundedReceiver<TurnRequest>,
) -> Result<i64> {
    next(&mut model, "開始")
        .await?
        .call("original", "read", json!({"filePath":file}))?;
    approve(core, id, file, false).await?;
    let read = next(&mut model, "original").await?;
    assert!(read.output("original")?.contains("atlas,7"));
    read.call(
        "correction",
        "edit",
        json!({"filePath":file,"oldString":"atlas,7","newString":"atlas,5"}),
    )?;
    approve(core, id, file, true).await?;
    let mut turn = next(&mut model, "correction").await?;
    // 却下応答と追加指示は別々の ACP メッセージ。初回の応答だけが先に届くこともある。
    if turn.instruction().is_none() {
        drop(turn);
        turn = next(&mut model, "却下理由").await?;
    }
    let event = turn
        .instruction()
        .context("本人の伝言と受領番号が届かない")?;
    for key in ["instruction_id", "read_id", "line"] {
        assert!(
            turn.source_schema["properties"].get(key).is_some(),
            "report の source_read に {key} がない"
        );
    }
    let mut previous = None;
    for (index, read, task, report) in [
        (0, "before", "first", "stale"),
        (1, "after", "second", "corrected"),
    ] {
        turn.call(read, "read", json!({"filePath":file}))?;
        turn = next(&mut model, read).await?;
        let row = turn
            .output(read)?
            .lines()
            .find_map(|line| line.strip_prefix("2: atlas,"))
            .context("台帳の2行目がない")?;
        let stock = row.parse::<i32>()?;
        assert_eq!(stock, 7 + index);
        turn.call(task, "belph_get_task", json!({}))?;
        turn = next(&mut model, task).await?;
        let current = turn.mcp(task)?;
        assert_eq!(current["task"]["status"], "running");
        let source = &current["sourceRead"];
        assert!(source.get("instructionId").is_none());
        let read_id = source["readId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("読取番号がない")?;
        assert_eq!(source, &json!({"readId": read_id}));
        assert_ne!(previous.as_deref(), Some(read_id));
        previous = Some(read_id.to_owned());
        if index == 0 {
            // 外部更新は読取番号がモデルに届いた後、完了報告を送る前に限定する。
            assert_eq!(std::fs::read_to_string(file)?, ORIGINAL);
            std::fs::write(file, UPDATED)?;
        }
        let result = format!("在庫は注文より{}冊多い", stock - 5);
        turn.call(
            report,
            "belph_report",
            json!({
                "state":"done","status_line":result,"result":result,"received_instruction_id":event,
                "source_read":{"instruction_id":event,"read_id":read_id,"line":2}
            }),
        )?;
        turn = next(&mut model, report).await?;
        let reply = turn.mcp(report)?;
        if index == 0 {
            assert_eq!(reply["reportAccepted"], false, "{reply}");
            let instruction = reply["next"].as_str().context("古い報告を直す指示がない")?;
            assert!(instruction.contains("get_task") && instruction.contains("source_read"));
            let card = &core.board_cards()?[0];
            assert_eq!(card.task.status, TaskStatus::Running);
            assert!(card.completed_feedback.is_none() && card.task.result.is_none());
        } else {
            assert_eq!(reply["status"], "done", "{reply}");
        }
        let events = serde_json::to_string(&core.store.display_events(id, 100)?)?;
        assert!(!events.contains(read_id) && !events.contains("在庫は注文より2冊多い"));
    }
    Ok(event)
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE に OpenCode 実行ファイルを指定する"]
async fn real_opencode_rechecks_stale_source_read() -> Result<()> {
    // Windows の隔離された TEMP は比較に必要な親ディレクトリの属性を調べられない。
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let file = home.path().join("stock.csv");
    std::fs::write(&file, ORIGINAL)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (calls, model) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let calls = calls.clone();
            async move {
                let messages = body["messages"].as_array().unwrap();
                if let Some(report) = body["tools"].as_array().and_then(|tools| {
                    tools
                        .iter()
                        .find(|tool| tool["function"]["name"] == "belph_report")
                }) && messages.iter().any(|m| {
                    let text = m["content"].to_string();
                    m["role"] == "user" && (text.contains(ASK) || text.contains(INSTRUCTION))
                }) {
                    let (response, output) = oneshot::channel();
                    let source_schema =
                        report["function"]["parameters"]["properties"]["source_read"].clone();
                    let _ = calls.send(TurnRequest {
                        messages: messages.clone(),
                        source_schema,
                        response,
                    });
                    if let Ok(delta) = output.await {
                        return model_response(delta, "tool_calls");
                    }
                }
                model_response(json!({"role":"assistant","content":"確認済み"}), "stop")
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(), "");
    let id = core
        .store
        .create_task(NewTask {
            title: ASK.into(),
            plan: Some(vec![]),
            ..Default::default()
        })?
        .id;
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd,
        scope: McpScope::Task(id),
        session: SessionMode::Ephemeral,
        model: Some("local/book".into()),
        name: None,
        append_system_prompt: None,
        prompt: None,
        stream_input: false,
        include_partial: false,
        can_ask: true,
    };
    let control = RunControl::new();
    let run = core.runs.try_register_task(id, control.clone()).unwrap();
    let url = crate::mcp::serve(core.clone())
        .await?
        .run_url(&spec.scope, &control);
    let cmd = isolated_with_tools(
        home.path(),
        port,
        &["edit", "belph_get_task", "belph_report"],
    );
    let (mut rpc, _events) =
        start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
    let work = async {
        let (sid, _) = rpc.open(&spec, &url).await?;
        core.store.update_task(
            id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                session_id: Some(format!("opencode:{sid}")),
                ..Default::default()
            },
        )?;
        rpc.prompting = true;
        rpc.turn.session.clone_from(&sid);
        tokio::try_join!(rpc.acp_prompt(&sid, ASK), exercise(&core, id, &file, model))
    };
    let result = tokio::time::timeout(Duration::from_secs(45), work).await;
    control.shutdown();
    server.abort();
    assert!(control.wait_exited(Duration::from_secs(10)).await);
    core.runs.unregister_task(id, run);
    let (answer, event) = result??;
    assert_eq!(answer["stopReason"], "end_turn");
    assert_eq!(std::fs::read_to_string(file)?, UPDATED);
    let card = &core.board_cards()?[0];
    assert_eq!(card.task.status, TaskStatus::Done);
    assert_eq!(card.task.result.as_deref(), Some("在庫は注文より3冊多い"));
    let outcome = &json!(card)["completedFeedback"];
    assert_eq!(outcome["id"], event);
    assert_eq!(outcome["firstDifference"], 2);
    assert_eq!(
        outcome["basis"],
        json!({"line":2,"version":"report","rechecked":true})
    );
    assert!(core.store.pending_approvals()?.is_empty());
    let effort = &core.store.task_effort()?[0];
    assert_eq!(
        (effort.decisions, effort.repeat_reads, effort.manual_resumes),
        (2, 2, 0)
    );
    Ok(())
}

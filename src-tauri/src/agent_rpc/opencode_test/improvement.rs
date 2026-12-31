//! 選定を委任されていない既存の注文チケットで、回答直後に中断しても本人に聞き直さない。
use super::*;
use axum::response::{IntoResponse, Response};

const ASK: &str = "注文一覧を調査";
const QUESTION: &str = "一覧のどこを調べますか？";
const ANSWER: &str =
    "使いにくい箇所の選定から任せます。注文一覧の1件を調査するまでで、変更は不要です。";
const RESUME: &str = "続きから再開";
const EVIDENCE: &str =
    "注文一覧には在庫数が表示されている。取消後の台帳は在庫3冊、一覧は2冊のまま。";
const CANDIDATE: &str = "注文取消直後に古い在庫数が残る";
const RESULT: &str = "在庫欄の追加は不要。注文取消後も在庫数が更新されない点を改善対象に選定";

fn next_call(id: &str, name: &str, input: Value) -> Response {
    model_response(
        json!({"role":"assistant","tool_calls":[{
            "index":0,"id":id,"type":"function",
            "function":{"name":name,"arguments":input.to_string()}
        }]}),
        "tool_calls",
    )
    .into_response()
}

fn verified(finding: &Value, result: &str, observation: &str) -> Value {
    json!({"state":"done","status_line":"注文一覧の調査を完了","result":result,
        "improvement_result":"verified","selected_improvement_id":finding["id"],
        "evidence":observation,"verification":[{"method":"注文一覧と取消記録の照合",
            "outcome":"passed","observation":observation}]})
}

// 模擬モデルが受け取るのは OpenCode が送る会話とツール定義のみ。回答・候補番号は
// テスト用 DB や固定値から渡さず、実際の MCP の応答から取得する。
fn model(body: Value, seen: &mpsc::UnboundedSender<(String, Value)>) -> Option<Response> {
    let report = body["tools"]
        .as_array()?
        .iter()
        .find(|t| t["function"]["name"] == "belph_report")?;
    let messages = body["messages"].as_array()?;
    let last = messages.last()?;
    if last["role"] == "user" {
        let text = last["content"].to_string();
        if text.contains(RESUME) {
            let _ = seen.send((
                "schema".into(),
                report["function"]["parameters"]["properties"].clone(),
            ));
            return Some(next_call("decision", "belph_get_task", json!({})));
        }
        if text.contains(ANSWER) {
            return Some((axum::http::StatusCode::TOO_MANY_REQUESTS,[(header::RETRY_AFTER,"1")],
                Json(json!({"error":{"message":"temporarily rate-limited upstream. HTTP 429 Too Many Requests"}}))).into_response());
        }
        if text.contains(ASK) {
            return Some(next_call(
                "ask",
                "belph_report",
                json!({
                    "state":"needs_you","status_line":"調査する範囲を確認","needs":QUESTION,"evidence":"一覧に注文と在庫数を表示中"
                }),
            ));
        }
    }
    if last["role"] != "tool" {
        return None;
    }
    let id = last["tool_call_id"].as_str()?;
    let text = last["content"]
        .as_str()
        .or_else(|| last["content"][0]["text"].as_str())?;
    let reply = serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    let _ = seen.send((id.into(), reply.clone()));
    let (name, args) = match id {
        "decision" => {
            let answer = &reply["pendingDecision"];
            let quote = answer["answer"].as_str()?.split('。').next()?;
            (
                "request",
                json!({"state":"running","status_line":"調査する候補を確認",
                "improvement_result":"requested","received_answer_id":answer["answerId"],"selection_quote":quote}),
            )
        }
        "request" => (
            "skip",
            json!({"state":"running","status_line":"在庫数は表示済み",
            "improvement_result":"ruled_out","improvement_candidate":"注文一覧に在庫欄を追加",
            "evidence":"注文一覧の在庫欄に既に2冊と表示されている"}),
        ),
        "skip" => (
            "premature",
            verified(
                &reply["improvementFinding"],
                "在庫欄の追加は不要",
                "在庫数は表示済み",
            ),
        ),
        "premature" if reply["reportAccepted"] == false => {
            return Some(next_call("check", "belph_get_task", json!({})));
        }
        "check" if reply["task"]["detail"] == EVIDENCE => (
            "choose",
            json!({
            "state":"running","status_line":"取消後の在庫数の不一致を調査","improvement_result":"selected",
            "improvement_candidate":CANDIDATE,"evidence":"台帳は3冊、一覧は2冊のままで、店員が在庫を過少に判断する"}),
        ),
        "choose" => (
            "finish",
            verified(&reply["improvementFinding"], RESULT, EVIDENCE),
        ),
        _ => return None,
    };
    Some(next_call(name, "belph_report", args))
}

pub(super) async fn exercise() -> Result<()> {
    let home = tempfile::tempdir()?;
    let cwd = home.path().join("shop");
    std::fs::create_dir(&cwd)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (seen, mut responses) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                model(body, &seen).unwrap_or_else(|| {
                    model_response(json!({"role":"assistant","content":"注文を確認"}), "stop")
                        .into_response()
                })
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let core = core_with_fake_claude(home.path(), "");
    let endpoint = crate::mcp::serve(core.clone()).await?;
    let id = core
        .store
        .create_task(NewTask {
            title: ASK.into(),
            detail: EVIDENCE.into(),
            plan: Some(vec![]),
            ..Default::default()
        })?
        .id;
    let mut spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd,
        scope: McpScope::Task(id),
        session: SessionMode::New(uuid::Uuid::new_v4().to_string()),
        model: Some("local/book".into()),
        name: None,
        append_system_prompt: None,
        prompt: None,
        stream_input: false,
        include_partial: false,
        can_ask: false,
    };
    for prompt in [ASK, ANSWER, RESUME] {
        assert!(!core.store.selects_improvement(id)?);
        let control = RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        let url = endpoint.run_url(&spec.scope, &control);
        let mut cmd = isolated_opencode(home.path(), port, Some("belph_get_task"), true);
        cmd.args(["--print-logs", "--log-level", "ERROR"]);
        let (mut rpc, _events) =
            start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
        let result = tokio::time::timeout(Duration::from_secs(45), async {
            let (sid, _) = rpc.open(&spec, &url).await?;
            if let SessionMode::Resume(previous) = &spec.session {
                assert_eq!(previous, &sid);
            }
            let task = core.store.get_task(id)?.unwrap();
            let direct_message = if prompt == ANSWER {
                assert_eq!(task.needs.as_deref(), Some(QUESTION));
                Some(ANSWER)
            } else if prompt == RESUME {
                assert!(orchestrator::paused_by_provider(&task));
                Some(RESUME)
            } else {
                None
            };
            core.store.update_task(
                id,
                TaskPatch {
                    session_id: Some(format!("opencode:{sid}")),
                    ..orchestrator::worker_start_patch(&task, &control, direct_message)
                },
            )?;
            Ok::<_, anyhow::Error>((sid.clone(), rpc.prompt(&sid, prompt, None).await))
        })
        .await;
        control.shutdown();
        assert!(control.wait_exited(Duration::from_secs(10)).await);
        core.runs.unregister_task(id, run);
        let (sid, outcome) = result??;
        spec.session = SessionMode::Resume(sid);
        if prompt == ANSWER {
            let error = outcome.expect_err("回答直後に利用制限で中断する");
            orchestrator::finalize_worker(
                &core,
                id,
                orchestrator::Outcome::Error {
                    message: format!("{error:#}"),
                },
            )?;
            assert!(
                orchestrator::paused_by_provider(&core.store.get_task(id)?.unwrap()),
                "{error:#}"
            );
            let answer = core.store.latest_decision(id)?.unwrap();
            assert!(answer.first_report_at.is_none() && answer.received_at.is_none());
        } else {
            outcome?;
        }
    }
    server.abort();
    let mut response = |name: &str| -> Result<Value> {
        let (step, reply) = responses
            .try_recv()
            .with_context(|| format!("MCP の応答が届いていません: {name}"))?;
        assert_eq!(step, name, "{reply}");
        Ok(reply)
    };
    assert_eq!(response("ask")?["status"], "needs_you");
    let schema = response("schema")?;
    for field in [
        "received_answer_id",
        "selection_quote",
        "improvement_candidate",
        "selected_improvement_id",
    ] {
        assert!(schema[field].is_object(), "{field}");
    }
    for label in ["requested", "ruled_out", "selected", "verified"] {
        assert!(
            schema["improvement_result"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!(label))
        );
    }
    let decision = response("decision")?;
    assert_eq!(decision["pendingDecision"]["answer"], ANSWER);
    assert_eq!(decision["pendingDecision"]["question"], QUESTION);
    assert!(decision.get("selection").is_none());
    let guide = crate::prompts::DISCOVER_IMPROVEMENT;
    let requested = response("request")?;
    assert_eq!(
        requested["selection"], "discover_improvement",
        "{requested}"
    );
    assert_eq!(requested["next"], guide);
    let skipped = response("skip")?["improvementFinding"].clone();
    assert_eq!(skipped["selected"], false);
    let rejected = response("premature")?;
    assert_eq!(rejected["reportAccepted"], false, "{rejected}");
    assert_eq!(rejected["next"], guide);
    let check = response("check")?;
    assert_eq!(check["task"]["id"], id);
    assert_eq!(check["task"]["status"], "running");
    assert_eq!(check["selectionGuide"], guide);
    assert_eq!(check["improvementFinding"], skipped);
    assert!(check.get("pendingDecision").is_none());
    let chosen = response("choose")?["improvementFinding"].clone();
    assert_eq!(chosen["selected"], true);
    assert_eq!(chosen["candidate"], CANDIDATE);
    assert_ne!(chosen["id"], skipped["id"]);
    let done = response("finish")?;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["id"], id);
    assert_eq!(core.store.list_tasks(None, true)?.len(), 1);
    let card = core.board_cards()?.remove(0);
    assert_eq!(card.task.status, TaskStatus::Done);
    assert_eq!(card.task.result.as_deref(), Some(RESULT));
    // 完了後はボードの進行中の候補欄から消える。採用記録自体は履歴に残る。
    assert!(card.improvement_finding.is_none());
    assert_eq!(chosen, json!(core.store.improvement_finding(id)?.unwrap()));
    let answer = card.latest_decision.unwrap();
    assert_eq!(decision["pendingDecision"]["answerId"], answer.answer_id);
    assert!(answer.received_at.is_some() && answer.first_report_at.is_some());
    let effort = core.store.task_effort()?.remove(0);
    // 本人の操作は最初の判断と、429 による停止後の手動再開の計2件。
    assert_eq!(effort.manual_resumes, 1);
    assert_eq!(
        (
            effort.resume_schedules,
            effort.resume_cancellations,
            effort.handoffs,
            effort.unsent,
            effort.revoked_reads
        ),
        (0, 0, 0, 0, 0)
    );
    assert_eq!(
        (
            effort.replies,
            effort.decisions,
            effort.manual,
            effort.repeated_questions
        ),
        (1, 0, 0, 0)
    );
    assert!(core.store.pending_approvals()?.is_empty());
    Ok(())
}

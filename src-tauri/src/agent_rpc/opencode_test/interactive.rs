//! 実際の OpenCode からの推論要求だけを、空の専用ディレクトリで受け渡す。
//! 実行役には turn-NN.json を渡し、action-NN.json に {name,arguments} か
//! {content} を書いてもらう。試験中に本人が判断するのは読取と編集の2回だけ。
use super::*;
use anyhow::ensure;
use std::{fs, path::Path};
use tokio::sync::oneshot;

const TOOLS: [&str; 4] = ["read", "edit", "belph_report", "belph_get_task"];
const ASK: &str = "の地図帳の在庫数を注文5冊に合わせて、結果を報告して";
const INSTRUCTION: &str = "台帳は変えずに、注文5冊との差だけ報告して";
const ORIGINAL: &str = "書名,在庫\n地図帳,7\n";
const UPDATED: &str = "書名,在庫\n地図帳,8\n";

struct Turn {
    request: Value,
    reply: oneshot::Sender<Value>,
}

fn provider(calls: mpsc::UnboundedSender<Turn>) -> Router {
    Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let calls = calls.clone();
            async move {
                let tools: Vec<_> = body["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| {
                        t["function"]["name"]
                            .as_str()
                            .is_some_and(|n| TOOLS.contains(&n))
                    })
                    .collect();
                // OpenCode の題名生成など、実行役以外の推論には空の応答を返す。
                if !tools.is_empty()
                    && body["messages"].as_array().is_some_and(|messages| {
                        messages.iter().any(|m| {
                            let text = m["content"].to_string();
                            m["role"] == "user"
                                && (text.contains(ASK) || text.contains(INSTRUCTION))
                        })
                    })
                {
                    let (reply, output) = oneshot::channel();
                    let request = json!({"messages": body["messages"], "tools": tools});
                    if calls.send(Turn { request, reply }).is_ok()
                        && let Ok(delta) = output.await
                    {
                        let finish = if delta["tool_calls"].is_array() {
                            "tool_calls"
                        } else {
                            "stop"
                        };
                        return model_response(delta, finish);
                    }
                }
                model_response(json!({"role":"assistant","content":""}), "stop")
            }
        }),
    )
}

fn publish(dir: &Path, name: &str, value: &Value) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut tmp, value)?;
    tmp.persist_noclobber(dir.join(name))?;
    Ok(())
}

async fn action(dir: &Path, number: usize, request: &Value) -> Result<Value> {
    let file = dir.join(format!("action-{number:02}.json"));
    ensure!(!file.exists(), "未送信のターンに対する応答があります");
    publish(dir, &format!("turn-{number:02}.json"), request)?;
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if file.try_exists()? {
                ensure!(
                    file.symlink_metadata()?.is_file(),
                    "応答は通常ファイルに限ります"
                );
                let bytes = fs::read(&file)?;
                let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                match serde_json::from_slice(bytes) {
                    Err(error) if error.is_eof() => (), // 書き込み途中
                    result => return Ok(result?),
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .with_context(|| format!("ターン {number} が120秒以内に応答しませんでした"))?
}

fn delta(number: usize, tool_list: &Value, action: &Value, file: &Path) -> Result<Value> {
    if let Some(content) = action["content"].as_str() {
        ensure!(action.get("name").is_none() && action.get("arguments").is_none());
        return Ok(json!({"role":"assistant","content":content}));
    }
    let name = action["name"].as_str().context("ツール名がありません")?;
    let args = &action["arguments"];
    ensure!(
        args.is_object()
            && TOOLS.contains(&name)
            && tool_list
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == name)),
        "このターンで利用できないツールまたは不正な引数です"
    );
    if matches!(name, "read" | "edit") {
        ensure!(
            args["filePath"].as_str().map(Path::new) == Some(file),
            "対象は架空の台帳に限ります"
        );
    }
    Ok(json!({"role":"assistant","tool_calls":[{
        "index":0, "id":format!("call_{number}"), "type":"function",
        "function":{"name":name,"arguments":args.to_string()}
    }]}))
}

#[test]
fn dialogue_only_forwards_available_tools_on_the_designated_ledger() -> Result<()> {
    let tools = json!([{"function":{"name":"read"}},{"function":{"name":"bash"}}]);
    let file = Path::new("stock.csv");
    let args = json!({"filePath":file});
    let read = json!({"name":"read","arguments":args});
    let forwarded = delta(1, &tools, &read, file)?;
    assert_eq!(
        forwarded["tool_calls"][0]["function"]["arguments"],
        args.to_string()
    );
    assert!(delta(1, &tools, &read, Path::new("orders.csv")).is_err());
    // サーバーから提示されても試験の対象外のツールは使わせない。
    let shell = json!({"name":"bash","arguments":{}});
    assert!(delta(1, &tools, &shell, file).is_err());
    // 許可リストにあっても、今回提示されていない操作を追加しない。
    let edit = json!({"name":"edit","arguments":args});
    assert!(delta(1, &tools, &edit, file).is_err());
    Ok(())
}

#[derive(Default)]
struct Trial {
    turns: usize,
    granted: bool,
    declined: bool,
    updated_at: Option<usize>,
}

impl Trial {
    fn decide(&mut self, core: &SharedCore, id: i64, file: &Path) -> Result<()> {
        let Some(a) = core.approvals.pending(core)?.into_iter().next() else {
            return Ok(());
        };
        let meta = &a.input["belphApproval"];
        ensure!(a.task_id == Some(id) && meta["target"] == json!(file));
        match meta["intent"].as_str() {
            Some("read") if !self.granted => {
                core.approvals
                    .decide_scoped(core, &a.id, true, None, true)?;
                self.granted = true;
            }
            Some("edit") if self.granted && !self.declined => {
                let card = core.board_cards()?.remove(0);
                let grant = card
                    .read_grants
                    .first()
                    .context("比較する読取許可がありません")?;
                core.approvals.decide_with_comparison(
                    core,
                    &a.id,
                    false,
                    Some(INSTRUCTION.into()),
                    false,
                    Some(&grant.id),
                )?;
                self.declined = true;
            }
            _ => bail!("想定外の承認依頼が来たため、追加判断はせずに終了します"),
        }
        Ok(())
    }

    async fn relay(
        &mut self,
        core: &SharedCore,
        id: i64,
        file: &Path,
        dir: &Path,
        mut calls: mpsc::UnboundedReceiver<Turn>,
    ) -> Result<()> {
        loop {
            let turn = tokio::select! {
                turn = calls.recv() => turn.context("推論要求の受信終了")?,
                _ = tokio::time::sleep(Duration::from_millis(25)) => {
                    self.decide(core, id, file)?;
                    continue;
                }
            };
            self.turns += 1;
            let response = action(dir, self.turns, &turn.request).await?;
            let message = delta(self.turns, &turn.request["tools"], &response, file)?;
            // 報告内容が決まった後、OpenCode が MCP へ送信する直前にだけ入荷させる。
            if self.declined
                && self.updated_at.is_none()
                && response["name"] == "belph_report"
                && response["arguments"]["state"] == "done"
            {
                ensure!(
                    fs::read_to_string(file)? == ORIGINAL,
                    "本人が断った編集で台帳が変わりました"
                );
                // 追加指示を実行中に元依頼の応答だけが先に届くケースを通す。
                tokio::time::sleep(Duration::from_secs(32)).await;
                fs::write(file, UPDATED)?;
                self.updated_at = Some(self.turns);
            }
            turn.reply
                .send(message)
                .map_err(|_| anyhow!("OpenCode が応答前に接続を終了しました"))?;
        }
    }
}

#[tokio::test]
#[ignore = "BELPH_TEST_OPENCODE と BELPH_TEST_DIALOGUE を指定して実行"]
async fn interactive_dialogue() -> Result<()> {
    let dir = std::env::var_os("BELPH_TEST_DIALOGUE")
        .context("BELPH_TEST_DIALOGUE 未指定のため対話試験は未実施")?;
    let dir = Path::new(&dir);
    ensure!(
        dir.is_absolute()
            && dir.symlink_metadata()?.is_dir()
            && fs::read_dir(dir)?.next().is_none(),
        "BELPH_TEST_DIALOGUE に空の専用ディレクトリの絶対パスを指定してください"
    );
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let cwd = home.path().join("shop");
    fs::create_dir(&cwd)?;
    let file = home.path().join("stock.csv");
    fs::write(&file, ORIGINAL)?;
    let core = core_with_fake_claude(home.path(), "");
    let task = core.store.create_task(NewTask {
        title: format!("{} {ASK}", file.display()),
        cwd: Some(cwd.display().to_string()),
        plan: Some(vec![]),
        ..Default::default()
    })?;
    let id = task.id;
    let settings = core.store.get_settings()?;
    let system = crate::prompts::worker_system_prompt(
        &task,
        &settings.auto_prompts.effective().autonomy,
        &settings.work_profile,
    );
    let prompt = crate::prompts::worker_initial_prompt(&task, None, task.stages());
    let spec = RunSpec {
        kind: RunKind::Worker(id),
        cwd,
        scope: McpScope::Task(id),
        session: SessionMode::Ephemeral,
        model: Some("local/book".into()),
        name: None,
        append_system_prompt: Some(system),
        prompt: Some(prompt),
        stream_input: false,
        include_partial: false,
        can_ask: true,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (calls, model) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move { axum::serve(listener, provider(calls)).await });
    let control = RunControl::new();
    let run = core.runs.try_register_task(id, control.clone()).unwrap();
    let url = crate::mcp::serve(core.clone())
        .await?
        .run_url(&spec.scope, &control);
    let cmd = isolated_with_tools(home.path(), port, &TOOLS);
    let (mut rpc, _events) =
        start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control.clone())?;
    let mut trial = Trial::default();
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
        tokio::select! {
            result = rpc.prompt(&sid, spec.prompt.as_deref().unwrap(), spec.append_system_prompt.as_deref()) => result,
            result = trial.relay(&core, id, &file, dir, model) => result,
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(1800), work)
        .await
        .context("試験時間超過")
        .and_then(|r| r);
    control.shutdown();
    server.abort();
    let exited = control.wait_exited(Duration::from_secs(10)).await;
    core.runs.unregister_task(id, run);
    let card = core.board_cards()?.remove(0);
    let feedback = &json!(card)["completedFeedback"];
    let effort = core
        .store
        .task_effort()?
        .into_iter()
        .find(|e| e.task_id == id);
    let pending = core.store.pending_approvals()?.len();
    let stock = fs::read_to_string(file)?;
    publish(
        dir,
        "outcome.json",
        &json!({
            "turns":trial.turns, "updatedAtTurn":trial.updated_at, "stock":stock,
            "status":card.task.status, "statusLine":card.task.status_line, "result":card.task.result,
            "completedFeedback":feedback, "effort":effort, "pendingApprovals":pending,
            "exited":exited, "error":result.as_ref().err().map(ToString::to_string),
        }),
    )?;
    result?;
    ensure!(exited && trial.updated_at.is_some() && stock == UPDATED);
    ensure!(card.task.status == TaskStatus::Done && card.task.result.is_some());
    ensure!(
        feedback["firstDifference"] == 2
            && feedback["basis"] == json!({"line":2,"version":"report","rechecked":true})
    );
    let effort = effort.context("本人の判断回数がありません")?;
    ensure!(pending == 0 && effort.decisions == 2 && effort.manual_resumes == 0);
    Ok(())
}

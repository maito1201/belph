use super::*;
use crate::{
    approvals::{OpenCodeIntent, Source},
    models::{FileComparison, TaskPatch},
    state::SharedCore,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SESSION: &str = "opencode:books";

struct Worker {
    id: i64,
    control: Arc<RunControl>,
    grants: Arc<runner::ReadGrants>,
    path: std::path::PathBuf,
    grant_id: String,
}

impl Worker {
    fn new(core: &Core, path: std::path::PathBuf) -> Result<Self> {
        let id = core
            .store
            .create_task(NewTask {
                title: "入荷数を照合".into(),
                plan: Some(vec![]),
                ..Default::default()
            })?
            .id;
        core.store.update_task(
            id,
            TaskPatch {
                status: Some(TaskStatus::Running),
                session_id: Some(SESSION.into()),
                ..Default::default()
            },
        )?;
        let control = RunControl::new();
        core.runs.try_register_task(id, control.clone()).unwrap();
        std::fs::write(&path, "入荷数,7")?;
        let grants = Arc::new(runner::ReadGrants::default());
        grants.set_for_session(
            path.to_str().unwrap().into(),
            path.canonicalize()?,
            SESSION.into(),
        );
        *control.reads.lock().unwrap() = Arc::downgrade(&grants);
        let grant_id = core.runs.read_grants(id).pop().unwrap().id;
        Ok(Self {
            id,
            control,
            grants,
            path,
            grant_id,
        })
    }

    async fn deny(&self, core: &Core, grant: Option<&str>, edit: bool) -> Result<i64> {
        let mut turn = Turn {
            session: "books".into(),
            ..Turn::default()
        };
        let request = acp_external_request(&self.path, false);
        if edit {
            turn.observe_acp_tool(&acp_start("edit", "edit"));
        }
        let intent = turn.take_acp_intent(&request);
        assert_eq!(intent, edit.then_some(OpenCodeIntent::Edit));
        let mut input = acp_input(&request["toolCall"], &self.path.with_file_name("work"));
        // 偽の予約欄は照合した操作の代わりにならない。
        input["belphApproval"] =
            json!({"action":"file","source":"opencode","intent":"edit","target":self.path});
        let (decision, ()) = tokio::join!(biased;
            core.approvals.request_rpc(core,"worker",Some(self.id),"照合",
                (Source::OpenCode(intent),input,None),Some(self.control.generation())),
            async {
                let approval = core.store.pending_approvals().unwrap().into_iter().find(|a|a.task_id==Some(self.id)).unwrap();
                core.approvals.decide_with_comparison(core,&approval.id,false,Some("差だけ報告".into()),false,grant).unwrap();
            }
        );
        assert!(!decision?.allow);
        let (id, instruction) = core
            .claim_steer(self.id, SESSION, self.control.generation())?
            .unwrap();
        assert!(instruction.is_approval_feedback && instruction.text.ends_with("差だけ報告"));
        Ok(id)
    }

    // 実行世代のある接続を通す。テスト用のローカル MCP 以外には接続しない。
    async fn report(
        &self,
        endpoint: &mcp::McpEndpoint,
        event: Option<i64>,
        state: &str,
    ) -> Result<()> {
        let mut args = json!({"state":state,"status_line":"入荷数の差は2冊"});
        if state == "done" {
            args["result"] = json!("入荷数の差は2冊");
        }
        if let Some(event) = event {
            args["received_instruction_id"] = json!(event);
        }
        let task = self.call(endpoint, "report", args).await?;
        assert_eq!(task["status"], state, "{task}");
        assert!(task.get("completedFeedback").is_none());
        Ok(())
    }

    async fn call(&self, endpoint: &mcp::McpEndpoint, name: &str, args: Value) -> Result<Value> {
        let url = endpoint.run_url(&mcp::McpScope::Task(self.id), &self.control);
        let host = format!("127.0.0.1:{}", endpoint.port);
        let route = url.strip_prefix(&format!("http://{host}")).unwrap();
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", endpoint.port)).await?;
        stream.write_all(format!("POST {route} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await?;
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await?;
        let (_, payload) = raw.split_once("\r\n\r\n").unwrap();
        let result: Value = serde_json::from_str(payload)?;
        assert_eq!(result["result"]["isError"], false, "{result}");
        let task: Value =
            serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap())?;
        Ok(task)
    }

    fn reading(&self) -> runner::EvidenceRead {
        self.grants
            .begin_evidence_read(self.path.to_str().unwrap(), &self.grant_id, SESSION)
            .unwrap()
    }

    async fn citation(&self, ep: &mcp::McpEndpoint, event: i64, text: &str) -> Result<Value> {
        self.reading().finish(text);
        let task = self.call(ep, "get_task", json!({})).await?;
        let source = &task["sourceRead"];
        assert!(source.get("instructionId").is_none());
        assert!(source["readId"].is_string());
        assert_eq!(source.as_object().unwrap().len(), 1);
        Ok(json!({"instruction_id":event,"read_id":source["readId"],"line":1}))
    }

    async fn done(&self, ep: &mcp::McpEndpoint, event: i64, source: Value) -> Result<Value> {
        self.call(
            ep,
            "report",
            json!({"state":"done","received_instruction_id":event,
            "status_line":"入荷数の差は2冊","result":"入荷数の差は2冊","source_read":source}),
        )
        .await
    }

    fn verify(
        &self,
        core: &Core,
        event: i64,
        comparison: FileComparison,
        identified: bool,
    ) -> Result<()> {
        let card = core
            .board_cards()?
            .into_iter()
            .find(|c| c.task.id == self.id)
            .unwrap();
        let proof = card.completed_feedback.unwrap();
        assert_eq!(proof.id, event);
        assert_eq!(proof.comparison, comparison);
        assert_eq!(
            proof.first_difference,
            (comparison == FileComparison::Changed).then_some(1)
        );
        assert_eq!(
            proof.file_name.as_deref(),
            identified.then(|| self.path.file_name().unwrap().to_str().unwrap())
        );
        assert!(card.sent_feedback_id.is_none() && card.previous_feedback_id.is_none());
        assert!(
            !serde_json::to_string(&core.store.display_events(self.id, 100)?)?
                .contains(&self.grant_id)
        );
        Ok(())
    }
}

async fn fixture() -> Result<(tempfile::TempDir, SharedCore, mcp::McpEndpoint)> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let core = Core::new(
        Store::open_in_memory()?,
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        dir.path().to_owned(),
    );
    let endpoint = mcp::serve(core.clone()).await?;
    Ok((dir, core, endpoint))
}

#[tokio::test]
async fn completed_feedback_compares_only_the_denied_file_on_its_own_worker() -> Result<()> {
    let (dir, core, ep) = fixture().await?;
    let a = Worker::new(&core, dir.path().join("入荷.csv"))?;
    let b = Worker::new(&core, dir.path().join("返品.csv"))?;
    let (first, second) = tokio::try_join!(
        a.deny(&core, Some(&a.grant_id), true),
        b.deny(&core, Some(&b.grant_id), true)
    )?;
    a.report(&ep, Some(first), "running").await?;
    std::fs::write(&a.path, "入荷数,8")?;
    tokio::try_join!(
        b.report(&ep, Some(second), "done"),
        a.report(&ep, None, "done")
    )?;
    a.verify(&core, first, FileComparison::Changed, true)?;
    b.verify(&core, second, FileComparison::Same, true)?;
    Ok(())
}

#[tokio::test]
async fn completed_feedback_fails_closed_without_the_same_grant_target_and_consent() -> Result<()> {
    let (dir, core, ep) = fixture().await?;
    for case in ["unset", "other", "revoke", "renew", "replace", "forged"] {
        let worker = Worker::new(&core, dir.path().join(format!("{case}.csv")))?;
        let grant = match case {
            "unset" => None,
            "other" => Some("another-grant"),
            _ => Some(worker.grant_id.as_str()),
        };
        let event = worker.deny(&core, grant, case != "forged").await?;
        match case {
            "revoke" => core.revoke_read(worker.id, &worker.grant_id)?,
            "renew" => worker.grants.set_for_session(
                worker.path.to_str().unwrap().into(),
                worker.path.canonicalize()?,
                SESSION.into(),
            ),
            "replace" => {
                std::fs::rename(&worker.path, dir.path().join("original.csv"))?;
                std::fs::write(&worker.path, "入荷数,7")?;
            }
            _ => {}
        }
        worker.report(&ep, Some(event), "done").await?;
        worker.verify(&core, event, FileComparison::Unknown, case != "forged")?;
    }
    Ok(())
}

#[tokio::test]
async fn completed_feedback_rechecks_once_without_replaying_writes_or_accepting_the_old_read()
-> Result<()> {
    let (dir, core, ep) = fixture().await?;
    for case in [
        "corrected",
        "unchanged",
        "stale",
        "missing",
        "revoked",
        "again",
    ] {
        let w = Worker::new(&core, dir.path().join(format!("{case}.csv")))?;
        let event = w.deny(&core, Some(&w.grant_id), true).await?;
        let cited = w.citation(&ep, event, "入荷数,7").await?;
        std::fs::write(&w.path, "入荷数,9")?;
        let reply = w.done(&ep, event, cited.clone()).await?;
        assert_eq!(reply["reportAccepted"], false);
        assert!(reply["next"].as_str().unwrap().contains("読み直し"));
        let task = core.store.get_task(w.id)?.unwrap();
        assert_eq!(task.status, TaskStatus::Running);
        assert!(task.result.is_none());
        assert_eq!(core.store.latest_sent_feedback(w.id)?, Some(event));
        assert!(
            w.call(&ep, "get_task", json!({}))
                .await?
                .get("sourceRead")
                .is_none()
        );
        assert_eq!(std::fs::read_to_string(&w.path)?, "入荷数,9");
        let second = match case {
            "corrected" => w.citation(&ep, event, "入荷数,9").await?,
            "unchanged" => {
                std::fs::write(&w.path, "入荷数,7")?;
                w.citation(&ep, event, "入荷数,7").await?
            }
            "stale" => w.citation(&ep, event, "入荷数,7").await?,
            "again" => cited.clone(),
            "revoked" => {
                w.grants.forget(w.path.to_str().unwrap());
                Value::Null
            }
            _ => Value::Null,
        };
        let result = w.done(&ep, event, second).await?;
        assert_eq!(result["status"], "done", "{case} {result}");
        let card = core
            .board_cards()?
            .into_iter()
            .find(|c| c.task.id == w.id)
            .unwrap();
        let proof = json!(card.completed_feedback.unwrap());
        let ok = matches!(case, "corrected" | "unchanged");
        assert_eq!(proof["unresolvedRead"] == true, !ok, "{case}");
        match case {
            "corrected" => assert_eq!(
                proof["basis"],
                json!({"line":1,"version":"report","rechecked":true})
            ),
            "unchanged" => assert_eq!(
                proof["basis"],
                json!({"line":1,"version":"both","rechecked":true})
            ),
            "stale" => assert_eq!(proof["basis"], json!({"line":1,"version":"denial"})),
            _ => assert!(proof.get("basis").is_none(), "{case}"),
        }
        assert!(
            !proof
                .to_string()
                .contains(cited["read_id"].as_str().unwrap())
        );
        assert!(!proof.to_string().contains("入荷数"));
    }
    Ok(())
}

#[tokio::test]
async fn completed_feedback_never_guesses_the_citation_or_carries_a_read_between_grants()
-> Result<()> {
    let (dir, core, ep) = fixture().await?;
    for case in [
        "old",
        "partial",
        "wrong",
        "other",
        "outside",
        "zero",
        "revoked",
        "duplicate",
        "returned",
    ] {
        let w = Worker::new(&core, dir.path().join(format!("{case}.csv")))?;
        let path = w.path.to_str().unwrap();
        assert!(
            w.grants
                .begin_evidence_read(path, &w.grant_id, SESSION)
                .is_none()
        );
        let event = w.deny(&core, Some(&w.grant_id), true).await?;
        assert!(
            w.grants
                .begin_evidence_read(path, &w.grant_id, "opencode:other")
                .is_none()
        );
        assert!(
            w.grants
                .begin_evidence_read(path, "other", SESSION)
                .is_none()
        );
        let old = w.reading();
        let mut source = w.citation(&ep, event, "入荷数,8").await?;
        old.finish("入荷数,7");
        match case {
            "old" => {
                w.reading().finish("入荷数,8");
            }
            "partial" => {
                w.reading().invalidate();
            }
            "wrong" => source["read_id"] = json!("not-issued"),
            "other" => source["instruction_id"] = json!(event + 1),
            "outside" => source["line"] = json!(2),
            "zero" => source["line"] = json!(0),
            "revoked" => w.grants.forget(path),
            "duplicate" => {
                let ticket = w.reading();
                ticket.finish("入荷数,8");
                source["read_id"] =
                    w.call(&ep, "get_task", json!({})).await?["sourceRead"]["readId"].clone();
                ticket.invalidate();
            }
            _ => {}
        }
        let result = w.done(&ep, event, source).await?;
        if case == "returned" {
            assert_eq!(result["reportAccepted"], false);
            w.report(&ep, None, "done").await?;
        } else {
            assert_eq!(result["status"], "done", "{case} {result}");
        }
        let proof = core
            .board_cards()?
            .into_iter()
            .find(|c| c.task.id == w.id)
            .unwrap()
            .completed_feedback
            .unwrap();
        assert!(proof.basis.is_none(), "{case}");
        assert_eq!(proof.unresolved_read, case == "returned");
        assert_eq!(proof.needs_review(), case == "returned");
        assert_eq!(
            proof.comparison,
            if case == "revoked" {
                FileComparison::Unknown
            } else {
                FileComparison::Same
            }
        );
    }
    Ok(())
}

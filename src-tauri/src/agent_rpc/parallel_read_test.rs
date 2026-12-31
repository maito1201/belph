//! 申請が重なっても、本人が選んだ再読み込みの対象を変えない。
use super::*;
use crate::{
    env::ClaudeEnv,
    events::RecordingSink,
    mcp::McpScope,
    models::{NewTask, TaskPatch, TaskStatus},
    state::Core,
    store::Store,
};
use std::path::Path;

// RPC の送信先。親の stdin への書き込みを応答の順番と内容ごと確認する。
#[test]
fn echo_peer() {
    if std::env::var_os("BELPH_TEST_PARALLEL_READ_PEER").is_none() {
        return;
    }
    println!();
    for line in std::io::stdin().lines() {
        println!("{}", line.unwrap());
    }
}

async fn request(rpc: &mut Rpc, file: &Path, id: i64) -> Result<()> {
    start_read(rpc, file, id);
    ask_read(rpc, file, id).await
}

fn start_read(rpc: &mut Rpc, file: &Path, id: i64) {
    let call = format!("books_{id}");
    rpc.notification("session/update", &json!({"sessionId":"shop","update":{
        "sessionUpdate":"tool_call","kind":"read","title":"read","status":"pending","toolCallId":call,
        "rawInput":{"filePath":file},"locations":[{"path":file}]
    }}));
}

async fn ask_read(rpc: &mut Rpc, file: &Path, id: i64) -> Result<()> {
    let call = format!("books_{id}");
    let parent = file.parent().unwrap();
    rpc.server_request("session/request_permission",&json!(id), &json!({
        "sessionId":"shop",
        "toolCall":{"kind":"other","title":parent,"status":"pending","toolCallId":call,
            "rawInput":{"filepath":file,"parentDir":parent},"locations":[{"path":file},{"path":parent}]},
        "options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]
    })).await
}

pub(super) async fn pending(core: &SharedCore, id: i64) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(a) = core
                .store
                .pending_approvals()?
                .into_iter()
                .find(|a| a.input["toolCallId"] == format!("books_{id}"))
            {
                assert_eq!(a.input["belphApproval"]["intent"], "read");
                return Ok(a.id);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .with_context(|| format!("読み取り {id} の申請がありません"))?
}

async fn response(rpc: &mut Rpc, id: i64, expected: &str) -> Result<()> {
    let reply = tokio::time::timeout(Duration::from_secs(4), rpc.next())
        .await
        .with_context(|| format!("読み取り {id} の応答がありません"))??;
    assert_eq!(reply["id"], id);
    assert_eq!(reply["result"]["outcome"]["optionId"], expected);
    Ok(())
}

enum Case {
    Permit,
    Deny,
    Revoke,
    ReplaceFile,
    Stop,
    AlreadyPending,
    Concurrent,
    ReplaceGrant,
    StartedBeforeDenial,
    ChangedTool,
}

#[tokio::test]
async fn repeat_read_waits_for_a_parallel_approval_without_forgetting_the_grant() -> Result<()> {
    exercise(Case::Permit).await?;
    exercise(Case::Concurrent).await
}

#[tokio::test]
async fn denied_approval_or_retired_worker_cannot_release_a_waiting_read() -> Result<()> {
    exercise(Case::Deny).await?;
    exercise(Case::StartedBeforeDenial).await?;
    exercise(Case::Stop).await
}

#[tokio::test]
async fn changed_target_or_replaced_grant_requires_a_new_decision() -> Result<()> {
    exercise(Case::Revoke).await?;
    exercise(Case::ReplaceFile).await?;
    exercise(Case::ChangedTool).await?;
    exercise(Case::ReplaceGrant).await
}

#[tokio::test]
async fn requests_already_pending_at_the_first_grant_still_need_a_decision() -> Result<()> {
    exercise(Case::AlreadyPending).await
}

async fn exercise(case: Case) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let a = home.join("books.txt");
    let b = home.join("orders.txt");
    std::fs::write(&a, "books")?;
    std::fs::write(&b, "orders")?;
    let core = Core::new(
        Store::open(&home.join("bookshop.sqlite"))?,
        Arc::new(RecordingSink::default()),
        ClaudeEnv::for_tests(),
        home.into(),
    );
    let task = core
        .store
        .create_task(NewTask {
            title: "書籍と注文の照合".into(),
            ..Default::default()
        })?
        .id;
    core.store.update_task(
        task,
        TaskPatch {
            status: Some(TaskStatus::Running),
            session_id: Some("opencode:shop".into()),
            ..Default::default()
        },
    )?;
    let spec = RunSpec {
        kind: RunKind::Worker(task),
        cwd: home.into(),
        session: SessionMode::Ephemeral,
        scope: McpScope::Task(task),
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
        "agent_rpc::parallel_read_test::echo_peer",
        "--nocapture",
    ])
    .env("BELPH_TEST_PARALLEL_READ_PEER", "1");
    let control = RunControl::new();
    let run = core.runs.try_register_task(task, control.clone()).unwrap();
    let (mut rpc, _events) = start_rpc(&core, cmd, AgentProvider::OpenCode, &spec, control)?;
    rpc.prompting = true;
    rpc.turn.session = "shop".into();
    request(&mut rpc, &a, 1).await?;
    let books = pending(&core, 1).await?;
    if matches!(case, Case::AlreadyPending) {
        request(&mut rpc, &a, 2).await?;
        let other = pending(&core, 2).await?;
        core.approvals
            .decide_scoped(&core, &books, true, None, true)?;
        response(&mut rpc, 1, "yes").await?;
        assert_eq!(core.store.pending_approvals()?[0].id, other);
        assert_eq!(core.board_cards()?[0].read_grants[0].uses, 0);
        core.approvals.decide(&core, &other, false, None)?;
        response(&mut rpc, 2, "no").await?;
        core.runs.unregister_task(task, run);
        return Ok(());
    }
    core.approvals
        .decide_scoped(&core, &books, true, None, true)?;
    response(&mut rpc, 1, "yes").await?;
    let grant = core.board_cards()?[0].read_grants[0].clone();
    request(&mut rpc, &b, 2).await?;
    if matches!(case, Case::Concurrent) {
        // 先行する申請がまだDBに現れていない場合にも待つ。
        request(&mut rpc, &a, 3).await?;
    }
    let orders = pending(&core, 2).await?;
    assert_eq!(
        core.store.get_task(task)?.unwrap().status,
        TaskStatus::NeedsYou
    );
    if matches!(case, Case::StartedBeforeDenial) {
        start_read(&mut rpc, &a, 3);
    } else if !matches!(case, Case::Concurrent) {
        request(&mut rpc, &a, 3).await?;
    }
    let cards = core.board_cards()?;
    assert_eq!(
        cards[0].read_grants.len(),
        1,
        "別ファイルの確認中に許可が消えた"
    );
    assert_eq!(cards[0].read_grants[0].id, grant.id);
    assert_eq!(cards[0].read_grants[0].uses, 0);
    assert_eq!(core.store.pending_approvals()?.len(), 1);
    match case {
        Case::Revoke => core.revoke_read(task, &grant.id)?,
        Case::ChangedTool => {
            rpc.notification("session/update",&json!({"sessionId":"shop","update":{
                "sessionUpdate":"tool_call_update","toolCallId":"books_3","kind":"edit","title":"edit",
                "status":"in_progress","rawInput":{"filePath":a}
            }}));
            core.approvals.decide(&core, &orders, true, None)?;
            response(&mut rpc, 2, "yes").await?;
            response(&mut rpc, 3, "no").await?;
            assert_eq!(core.store.task_effort()?[0].repeat_reads, 0);
            core.runs.unregister_task(task, run);
            return Ok(());
        }
        Case::ReplaceFile => {
            // 同じパスがディレクトリに変わった。
            std::fs::rename(&a, home.join("old.txt"))?;
            std::fs::create_dir(&a)?;
        }
        Case::ReplaceGrant => {
            core.revoke_read(task, &grant.id)?;
            rpc.turn
                .read_grants
                .set(grant.path.clone(), a.canonicalize()?);
        }
        Case::Stop => {
            core.runs.unregister_task(task, run);
            let next = core
                .runs
                .try_register_task(task, RunControl::new())
                .unwrap();
            assert!(core.approvals.decide(&core, &orders, true, None).is_err());
            response(&mut rpc, 2, "no").await?;
            response(&mut rpc, 3, "no").await?;
            assert!(core.store.pending_approvals()?.is_empty());
            assert_eq!(core.store.task_effort()?[0].repeat_reads, 0);
            core.runs.unregister_task(task, next);
            return Ok(());
        }
        _ => (),
    }
    let allow = !matches!(case, Case::Deny | Case::StartedBeforeDenial);
    core.approvals.decide(&core, &orders, allow, None)?;
    response(&mut rpc, 2, if allow { "yes" } else { "no" }).await?;
    if matches!(case, Case::StartedBeforeDenial) {
        ask_read(&mut rpc, &a, 3).await?;
    }
    let auto = matches!(case, Case::Permit | Case::Concurrent);
    if auto {
        response(&mut rpc, 3, "yes").await?;
        assert_eq!(core.board_cards()?[0].read_grants[0].uses, 1);
    } else {
        let read = pending(&core, 3).await?;
        core.approvals.decide(&core, &read, false, None)?;
        response(&mut rpc, 3, "no").await?;
    }
    assert!(core.store.pending_approvals()?.is_empty());
    let effort = core.store.task_effort()?.remove(0);
    assert_eq!(
        (effort.decisions, effort.repeat_reads),
        if auto { (2, 1) } else { (3, 0) }
    );
    core.runs.unregister_task(task, run);
    Ok(())
}

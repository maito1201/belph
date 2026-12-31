use super::*;
use crate::{
    orchestrator::{MessageTarget, message_with_review},
    runner::RunControl,
    state::{SharedCore, testing::core_with_sink},
};
use serde_json::{Value, json};
use std::sync::Arc;

const MESSAGE: &str =
    "1. 注文の削除行は必要ですか？\n2. 追加行の単位を教えてください。\n3. 書籍も照合してください。";

struct Shop {
    _tmp: TempDir,
    repo: PathBuf,
    core: SharedCore,
    id: i64,
    control: Arc<RunControl>,
    run: u64,
    review: Value,
}

impl Shop {
    fn new() -> Self {
        let tmp = TempDir::new();
        let repo = tmp.path().join("shop");
        init_repo(&repo);
        write_file(
            &repo,
            "orders",
            b"orders\nold quantity\nbook A\nbook B\nbook C\nbook D\nbook E\n",
        );
        commit_all(&repo, "orders");
        let (core, _) = core_with_sink();
        let id = start_task(&core.store, "注文の照合", Some(&repo)).id;
        let control = RunControl::new();
        let run = core.runs.try_register_task(id, control.clone()).unwrap();
        core.store
            .update_task(
                id,
                TaskPatch {
                    session_id: Some("codex:books".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        std::fs::rename(repo.join("orders"), repo.join("shipments")).unwrap();
        write_file(
            &repo,
            "shipments",
            b"orders\nnew quantity\nbook A\nbook B\nbook C\nbook D\nbook E\n",
        );
        write_file(&repo, "catalog", b"book A\n");
        let diff = get_task_diff(&core.store, id).unwrap();
        let review = json!({
            "version":serde_json::to_value(&diff).unwrap()["reviewVersion"].as_str().unwrap(),
            "lines":[
                {"path":"shipments","oldPath":"orders","kind":"del","line":2},
                {"path":"shipments","oldPath":"orders","kind":"add","line":2},
                {"path":"catalog","oldPath":null,"kind":"add","line":1}
            ]
        });
        Self {
            _tmp: tmp,
            repo,
            core,
            id,
            control,
            run,
            review,
        }
    }

    fn target(&self, run: Option<u64>) -> MessageTarget {
        serde_json::from_value(json!({
            "status":"running","executor":"background","activeRun":run,"sessionId":"codex:books"
        }))
        .unwrap()
    }

    async fn send(&self, run: Option<u64>, review: &Value) -> Result<()> {
        message_with_review(
            &self.core,
            self.id,
            MESSAGE.into(),
            self.target(run),
            None,
            None,
            Some(serde_json::from_value(review.clone())?),
        )
        .await
    }

    fn pending(&self) -> Vec<TaskEvent> {
        self.core
            .store
            .list_events(self.id, 100)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "pending_instruction")
            .collect()
    }
}

#[test]
fn delayed_live_read_cannot_replace_the_final_snapshot() -> Result<()> {
    let shop = Shop::new();
    let store = &shop.core.store;
    // A の Git 取得が終わり、DB に保存する直前で止まった順序を再現する。
    let before = store.get_task_diff_row(shop.id)?.unwrap();
    let tree = snapshot_tree(&store.git_config(), &shop.repo, false)?;
    let a = compute_diff(
        store,
        shop.id,
        &shop.repo,
        before.base_tree.as_deref().unwrap(),
        &tree,
        true,
        before.captured_at.clone(),
    )?;
    write_file(&shop.repo, "catalog", b"book A\nbook B\n");
    store.update_task(
        shop.id,
        TaskPatch {
            status: Some(TaskStatus::Done),
            ..Default::default()
        },
    )?;
    let b = get_task_diff(store, shop.id)?;
    assert!(!b.live);
    assert_eq!(b.additions, a.additions + 1);
    assert!(!save_live(store, before, &tree, &a)?);
    let latest = store.get_task_diff_row(shop.id)?.unwrap();
    assert!(
        !save_live(store, latest, &tree, &a)?,
        "終了後は記録の版が一致しても保存不可"
    );
    assert_eq!(get_task_diff(store, shop.id)?, b);
    Ok(())
}

#[test]
fn delayed_live_read_cannot_replace_another_live_snapshot() -> Result<()> {
    let shop = Shop::new();
    let store = &shop.core.store;
    let a = get_task_diff(store, shop.id)?;
    let mut old = store.get_task_diff_row(shop.id)?.unwrap();
    let old_head = old.head_tree.clone().unwrap();
    write_file(&shop.repo, "catalog", b"book A\nbook B\n");
    let b = get_task_diff(store, shop.id)?;
    assert_eq!(b.additions, a.additions + 1);
    let later = store.get_task_diff_row(shop.id)?.unwrap();
    assert_ne!(later.head_tree, old.head_tree);
    old.updated_at = later.updated_at;
    assert!(
        !save_live(store, old, &old_head, &a)?,
        "同一時刻でもツリーが異なれば保存不可"
    );
    assert_eq!(
        store.get_task_diff_row(shop.id)?.unwrap().head_tree,
        later.head_tree
    );
    Ok(())
}

#[tokio::test]
async fn multiple_files_and_both_sides_are_delivered_as_one_instruction() -> Result<()> {
    let shop = Shop::new();
    let store = &shop.core.store;
    store.update_task(
        shop.id,
        TaskPatch {
            status_line: Some("注文数を確認中".into()),
            ..Default::default()
        },
    )?;
    let diff = get_task_diff(store, shop.id)?;
    assert_eq!(
        diff.review_version.as_deref(),
        shop.review["version"].as_str()
    );
    shop.send(Some(shop.run), &shop.review).await?;
    let queued = shop.pending();
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0].text, MESSAGE,
        "コード本文や版の識別子を追加しない"
    );
    let (event, message) = store.claim_steer(shop.id, "codex:books")?.unwrap();
    assert_eq!(event, queued[0].id);
    assert_eq!(message.text, MESSAGE);
    store.finish_steer(shop.id, event, Some(true))?;
    assert_eq!(store.pending_reply_ids(shop.id)?, [event]);
    assert!(store.take_instructions(shop.id)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_unannounced_edit_even_outside_the_reviewed_lines_requires_a_fresh_version() -> Result<()>
{
    let shop = Shop::new();
    let store = &shop.core.store;
    let old = store.get_task(shop.id)?.unwrap().updated_at;
    write_file(&shop.repo, "stock", b"stock changed\n");
    assert_eq!(store.get_task(shop.id)?.unwrap().updated_at, old);
    let error = shop.send(Some(shop.run), &shop.review).await.unwrap_err();
    assert!(error.to_string().contains("再読み込み"));
    assert!(shop.pending().is_empty());
    let fresh = get_task_diff(store, shop.id)?.review_version.unwrap();
    assert_ne!(Some(fresh.as_str()), shop.review["version"].as_str());
    let mut revised = shop.review.clone();
    revised["version"] = json!(fresh);
    shop.send(Some(shop.run), &revised).await?;
    assert_eq!(shop.pending().len(), 1);
    Ok(())
}

#[tokio::test]
async fn one_invalid_line_or_overlap_rejects_the_whole_review() -> Result<()> {
    let shop = Shop::new();
    let mut wrong = shop.review.clone();
    for (field, value) in [
        ("line", json!(1)), // 前後の文脈の行
        ("path", json!("orders")),
        ("oldPath", Value::Null),
        ("kind", json!("add")), // 同じ行を二重に指定
    ] {
        wrong["lines"] = shop.review["lines"].clone();
        wrong["lines"][0][field] = value;
        assert!(shop.send(Some(shop.run), &wrong).await.is_err());
    }
    wrong["lines"] = json!([]);
    assert!(shop.send(Some(shop.run), &wrong).await.is_err());
    start_task(&shop.core.store, "別の注文", Some(&shop.repo));
    let shared = get_task_diff(&shop.core.store, shop.id)?;
    assert!(shared.shared_worktree && shared.review_version.is_none());
    assert!(shop.send(Some(shop.run), &shop.review).await.is_err());
    assert!(shop.pending().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_missing_exited_or_replaced_worker_cannot_receive_the_review() -> Result<()> {
    let shop = Shop::new();
    shop.control.mark_exited();
    assert!(shop.send(Some(shop.run), &shop.review).await.is_err());
    shop.core.runs.unregister_task(shop.id, shop.run);
    assert!(shop.send(None, &shop.review).await.is_err());
    let next = shop
        .core
        .runs
        .try_register_task(shop.id, RunControl::new())
        .unwrap();
    assert!(shop.send(Some(shop.run), &shop.review).await.is_err());
    shop.core.store.update_task(
        shop.id,
        TaskPatch {
            status: Some(TaskStatus::Done),
            ..Default::default()
        },
    )?;
    assert!(shop.send(Some(next), &shop.review).await.is_err());
    let saved = get_task_diff(&shop.core.store, shop.id)?;
    assert!(!saved.live && saved.review_version.is_none());
    assert!(shop.pending().is_empty());
    Ok(())
}

#[tokio::test]
async fn approval_during_git_preflight_prevents_queueing_without_hiding_the_request() -> Result<()>
{
    let shop = Shop::new();
    let send = shop.send(Some(shop.run), &shop.review);
    tokio::pin!(send);
    tokio::select! {
        biased;
        done = &mut send => panic!("Git の再照合を待たずに終了しました {done:?}"),
        _ = std::future::ready(()) => {}
    }
    let store = &shop.core.store;
    store.insert_approval(&Approval {
        id: "books".into(),
        task_id: Some(shop.id),
        requester: "worker".into(),
        tool_name: "Read".into(),
        input: json!({}),
        summary: "本の台帳".into(),
        status: ApprovalStatus::Pending,
        created_at: now_rfc3339(),
        decided_at: None,
    })?;
    assert!(send.await.unwrap_err().to_string().contains("承認待ち"));
    assert!(store.has_pending_approval(shop.id)? && store.waiting_for_approval(shop.id)?);
    let previous = store.get_task_diff_row(shop.id)?.unwrap();
    write_file(&shop.repo, "catalog", b"book A\nbook B\n");
    assert!(get_task_diff(store, shop.id)?.review_version.is_none());
    assert_ne!(
        store.get_task_diff_row(shop.id)?.unwrap().head_tree,
        previous.head_tree
    );
    assert!(shop.pending().is_empty());
    Ok(())
}

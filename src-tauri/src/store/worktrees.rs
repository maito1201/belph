//! 専用の作業ツリーと差分の起点を同時に記録する。本人が指定した tasks.cwd は残す。
use super::{
    Connection, DiffState, Executor, OptionalExtension, Path, Result, Store, Task, TaskDiffRow, TaskStatus,
    now_rfc3339, params,
};
use crate::ticket_git::Checkout;
use anyhow::{Context, ensure};
use serde_json::Value;

pub(super) const SCHEMA: &str = r#"
CREATE TABLE ticket_checkouts (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    root TEXT NOT NULL,
    root_key TEXT NOT NULL UNIQUE,
    branch TEXT NOT NULL,
    base TEXT NOT NULL,
    commit_id TEXT NOT NULL,
    -- Git による作成を確認するまでは、本人が選んだ予定だけを残す。
    admin TEXT CHECK(admin IS NULL OR length(admin)>0),
    uses_parent INTEGER NOT NULL CHECK(uses_parent IN (0,1))
);
CREATE TRIGGER protect_ticket_checkout BEFORE UPDATE OF cwd,executor ON tasks
WHEN (NEW.cwd IS NOT OLD.cwd OR NEW.executor<>OLD.executor)
 AND EXISTS(SELECT 1 FROM ticket_checkouts WHERE task_id=OLD.id)
BEGIN
    SELECT RAISE(ABORT,'専用の作業ツリーを使うチケットは作業ディレクトリと担当を変更できません');
END;
"#;

fn path_text(path: &Path) -> Result<&str> {
    path.to_str().filter(|s| !s.is_empty()).context("作業ツリーのパスを記録できません")
}

// 呼出元で実際のパスを確かめてから渡す。Git の出力と Windows の区切り文字を揃える。
fn root_key(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/").to_lowercase() } else { path.to_owned() }
}

// 文字列の前方一致だと orders と orders-old が混ざるので、親を順に照合する。
pub(super) fn root_keys(root: Option<&str>) -> Result<String> {
    let keys = root
        .into_iter()
        .flat_map(|root| Path::new(root).ancestors())
        .filter_map(Path::to_str)
        .map(root_key)
        .collect::<Vec<_>>();
    Ok(serde_json::to_string(&keys)?)
}

impl Store {
    pub(crate) fn ticket_checkout(&self, id: i64) -> Result<Option<Checkout>> {
        self.read_checkout(id, false)
    }

    pub(crate) fn pending_checkout_creation(&self, id: i64) -> Result<Option<Checkout>> {
        self.read_checkout(id, true)
    }

    fn read_checkout(&self, id: i64, pending: bool) -> Result<Option<Checkout>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT source,root,branch,base,commit_id,COALESCE(admin,'') FROM ticket_checkouts
                 WHERE task_id=?1 AND (admin IS NULL)=?2",
                params![id, pending],
                |r| {
                    Ok(Checkout {
                        source: r.get::<_, String>(0)?.into(),
                        root: r.get::<_, String>(1)?.into(),
                        branch: r.get(2)?,
                        base: r.get(3)?,
                        commit: r.get(4)?,
                        admin: r.get::<_, String>(5)?.into(),
                    })
                },
            )
            .optional()?)
    }

    pub(crate) fn checkout_owner(&self, root: &Path) -> Result<Option<i64>> {
        let keys = root_keys(Some(path_text(root)?))?;
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT task_id FROM ticket_checkouts WHERE root_key IN (SELECT value FROM json_each(?1))",
                [keys],
                |r| r.get(0),
            )
            .optional()?)
    }

    // 旧版の作業ツリーを表示する時も、確定時と同じ条件で他チケットとの混在を防ぐ。
    pub(crate) fn check_checkout_available(&self, id: i64, root: &Path) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::check_checkout_available_in(&tx, id, path_text(root)?)?;
        tx.commit()?;
        Ok(())
    }

    fn check_checkout_available_in(conn: &Connection, id: i64, root: &str) -> Result<()> {
        let key = root_key(root);
        let occupied: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM ticket_checkouts WHERE task_id<>?1 AND
                (root_key IN (SELECT value FROM json_each(?2)) OR instr(root_key,?3||'/')=1))",
            params![id, root_keys(Some(root))?, key],
            |r| r.get(0),
        )?;
        ensure!(!occupied, "この作業ツリーは別のチケットが使用中です");
        // 専用化する前に別のチケットが着手していた場合も、その差分を引き継がない。
        let mut stmt =
            conn.prepare("SELECT DISTINCT repo_root FROM task_diffs WHERE task_id<>?1 AND repo_root IS NOT NULL")?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            ensure!(root_key(row.get_ref(0)?.as_str()?) != key, "この作業ツリーは別のチケットの差分記録先です");
        }
        Ok(())
    }

    // 実行役の作業中に作られたツリーは差分の記録先。元の会話を開く場所は動かさない。
    pub(crate) fn checkout_uses_parent(&self, id: i64) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM ticket_checkouts WHERE task_id=?1 AND uses_parent=1)",
            [id],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn bind_ticket_checkout(&self, task: &Task, checkout: &Checkout, base_tree: &str) -> Result<()> {
        ensure!(!base_tree.trim().is_empty(), "作業ツリーの差分の起点がありません");
        self.save_checkout(task, checkout, Some(base_tree))
    }

    pub(crate) fn begin_checkout_creation(&self, task: &Task, plan: &Checkout) -> Result<()> {
        ensure!(task.status == TaskStatus::Todo && task.session_id.is_none(), "すでに着手したチケットです");
        ensure!(plan.admin.as_os_str().is_empty(), "作成前の作業ツリーを指定してください");
        self.save_checkout(task, plan, None)
    }

    pub(crate) fn cancel_checkout_creation(&self, id: i64) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM ticket_checkouts WHERE task_id=?1 AND admin IS NULL", [id])?;
        Ok(())
    }

    fn save_checkout(&self, task: &Task, checkout: &Checkout, base_tree: Option<&str>) -> Result<()> {
        ensure!(
            task.executor == Executor::Background && !task.status.is_closed(),
            "専用の作業ツリーを使えるのは未完了のバックグラウンドのチケットです"
        );
        let source = path_text(&checkout.source)?;
        let root = path_text(&checkout.root)?;
        let admin = base_tree.map(|_| path_text(&checkout.admin)).transpose()?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks
              WHERE id=?1 AND cwd IS ?2 AND session_id IS ?3 AND status=?4 AND updated_at=?5
                AND executor='background' AND approval_wait_id IS NULL
                AND NOT EXISTS(SELECT 1 FROM approvals WHERE task_id=?1 AND status='pending'))",
            params![task.id, task.cwd, task.session_id, task.status.as_str(), task.updated_at],
            |r| r.get(0),
        )?;
        ensure!(current, "チケットが変更されたか、操作の承認を待っています");
        // 予定がある場合はその作業ツリーだけを確定する。保存に失敗したら予定も元に戻す。
        if admin.is_some() {
            tx.execute(
                "DELETE FROM ticket_checkouts WHERE task_id=?1 AND admin IS NULL
                  AND source=?2 AND root=?3 AND branch=?4 AND base=?5 AND commit_id=?6",
                params![task.id, source, root, checkout.branch, checkout.base, checkout.commit],
            )?;
        }
        let conflict: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_diffs WHERE task_id=?1 AND base_tree IS NOT NULL)
                 OR EXISTS(SELECT 1 FROM ticket_checkouts WHERE task_id=?1)",
            [task.id],
            |r| r.get(0),
        )?;
        ensure!(!conflict, "専用の作業ツリーまたは差分の起点はすでに記録されています");
        Self::check_checkout_available_in(&tx, task.id, root)?;
        tx.execute(
            "INSERT INTO ticket_checkouts(task_id,source,root,root_key,branch,base,commit_id,admin,uses_parent)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                task.id,
                source,
                root,
                root_key(root),
                checkout.branch,
                checkout.base,
                checkout.commit,
                admin,
                task.session_id.is_some() || task.status != TaskStatus::Todo
            ],
        )?;
        let Some(base_tree) = base_tree else {
            tx.commit()?;
            return Ok(());
        };
        let at = now_rfc3339();
        Self::save_task_diff_in(
            &tx,
            &TaskDiffRow {
                task_id: task.id,
                repo_root: Some(root.to_owned()),
                base_tree: Some(base_tree.to_owned()),
                head_tree: Some(base_tree.to_owned()),
                state: DiffState::Empty,
                message: None,
                diff_json: None,
                captured_at: Some(at.clone()),
                updated_at: at,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    // 旧版には belphApproval がない。許可済みの申請原文だけを返し、実行結果の確認は呼出元で行う。
    pub(crate) fn worktree_add_inputs(&self, id: i64) -> Result<Vec<Value>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT input FROM approvals
              WHERE task_id=?1 AND status='allowed' AND requester='worker' AND tool_name='Bash'
                AND length(CAST(input AS BLOB))<=65536
              ORDER BY julianday(decided_at) DESC,rowid DESC",
        )?;
        let mut rows = stmt.query([id])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            if let Ok(input) = serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?)
                && input["command"].as_str().is_some_and(|cmd| cmd.contains("worktree add"))
            {
                found.push(input);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Approval, ApprovalStatus, NewTask, TaskPatch};
    use serde_json::json;

    fn checkout(name: &str) -> Checkout {
        let folder = if cfg!(windows) { Path::new("D:/books") } else { Path::new("/books") };
        let source = folder.join("shop");
        Checkout {
            admin: source.join(".git/worktrees").join(name),
            source,
            root: folder.join(name),
            branch: name.into(),
            base: "main".into(),
            commit: "a".repeat(40),
        }
    }

    fn ticket(s: &Store, status: TaskStatus) -> Result<Task> {
        s.create_task(NewTask {
            title: "注文の照合".into(),
            status: Some(status),
            cwd: Some(path_text(&checkout("orders").source)?.into()),
            ..Default::default()
        })
    }

    fn baseline(id: i64, location: Option<&Checkout>) -> TaskDiffRow {
        TaskDiffRow {
            task_id: id,
            repo_root: location.map(|c| c.root.to_str().unwrap().to_owned()),
            base_tree: location.map(|_| "old".into()),
            head_tree: location.map(|_| "old".into()),
            state: if location.is_some() { DiffState::Empty } else { DiffState::NotGit },
            message: None,
            diff_json: None,
            captured_at: location.map(|_| now_rfc3339()),
            updated_at: now_rfc3339(),
        }
    }

    fn request(task: i64, id: &str) -> Approval {
        Approval {
            id: id.into(),
            task_id: Some(task),
            requester: "worker".into(),
            tool_name: "Bash".into(),
            input: json!({"command":"git worktree add -b orders ../orders main"}),
            summary: "作業ツリーを作成".into(),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        }
    }

    #[test]
    fn preparation_persists_until_the_matching_checkout_and_baseline_are_committed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("orders.db");
        let s = Store::open(&db)?;
        let task = ticket(&s, TaskStatus::Todo)?;
        let work = checkout("orders");
        let plan = Checkout { admin: Default::default(), ..work.clone() };
        s.begin_checkout_creation(&task, &plan)?;
        assert!(s.ticket_checkout(task.id)?.is_none());
        assert!(s.get_task_diff_row(task.id)?.is_none());
        drop(s);

        let s = Store::open(&db)?;
        assert_eq!(s.pending_checkout_creation(task.id)?.as_ref(), Some(&plan));
        for mismatch in [
            Checkout { root: checkout("other").root, ..work.clone() },
            Checkout { source: checkout("other").root, ..work.clone() },
            Checkout { branch: "stock".into(), ..work.clone() },
            Checkout { base: "stock".into(), ..work.clone() },
            Checkout { commit: "b".repeat(40), ..work.clone() },
            plan.clone(),
        ] {
            assert!(s.bind_ticket_checkout(&task, &mismatch, "start").is_err());
            assert_eq!(s.pending_checkout_creation(task.id)?.as_ref(), Some(&plan));
        }
        s.conn.lock().unwrap().execute_batch(
            "CREATE TRIGGER fail_capture BEFORE INSERT ON task_diffs BEGIN SELECT RAISE(ABORT,'write failed'); END;",
        )?;
        assert!(s.bind_ticket_checkout(&task, &work, "start").is_err());
        assert_eq!(s.pending_checkout_creation(task.id)?.as_ref(), Some(&plan));
        assert!(s.ticket_checkout(task.id)?.is_none());
        s.conn.lock().unwrap().execute_batch("DROP TRIGGER fail_capture;")?;
        s.bind_ticket_checkout(&task, &work, "start")?;
        assert!(s.pending_checkout_creation(task.id)?.is_none());
        s.cancel_checkout_creation(task.id)?;
        assert_eq!(s.ticket_checkout(task.id)?, Some(work));
        assert_eq!(s.get_task_diff_row(task.id)?.unwrap().base_tree.as_deref(), Some("start"));
        Ok(())
    }

    #[test]
    fn preparation_only_for_unstarted_tickets_reserves_the_root_and_blocks_late_writes() -> Result<()> {
        let s = Store::open_in_memory()?;
        let work = checkout("orders");
        let plan = Checkout { admin: Default::default(), ..work.clone() };
        let task = ticket(&s, TaskStatus::Todo)?;
        let other = ticket(&s, TaskStatus::Todo)?;
        let resumed = s.update_task(
            ticket(&s, TaskStatus::Todo)?.id,
            TaskPatch { session_id: Some("codex:stock".into()), ..Default::default() },
        )?;
        assert!(s.begin_checkout_creation(&resumed, &plan).is_err());
        assert!(s.begin_checkout_creation(&ticket(&s, TaskStatus::Running)?, &plan).is_err());
        assert!(s.begin_checkout_creation(&task, &work).is_err());
        s.begin_checkout_creation(&task, &plan)?;
        assert!(s.begin_checkout_creation(&task, &plan).is_err());
        assert!(s.begin_checkout_creation(&other, &plan).is_err());
        assert!(s.bind_ticket_checkout(&other, &work, "start").is_err());
        assert!(s.save_task_diff_row(&baseline(other.id, Some(&work))).is_err());
        assert!(s.save_task_diff_row(&baseline(task.id, Some(&checkout("shop")))).is_err());
        assert_eq!(s.checkout_owner(&work.root.join("src"))?, Some(task.id));
        assert!(s.update_task(task.id, TaskPatch { cwd: Some("other".into()), ..Default::default() }).is_err());
        assert!(s.update_task(task.id, TaskPatch { executor: Some(Executor::Human), ..Default::default() }).is_err());
        s.cancel_checkout_creation(task.id)?;
        assert!(s.pending_checkout_creation(task.id)?.is_none());
        assert_eq!(s.checkout_owner(&work.root)?, None);
        s.update_task(task.id, TaskPatch { executor: Some(Executor::Human), ..Default::default() })?;
        s.begin_checkout_creation(&other, &plan)?;
        Ok(())
    }

    #[test]
    fn restart_keeps_original_cwd_and_bound_tree_with_its_first_baseline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("shop.db");
        let s = Store::open(&db)?;
        let work = checkout("orders");
        let task = ticket(&s, TaskStatus::Todo)?;
        s.save_task_diff_row(&baseline(task.id, None))?;
        s.bind_ticket_checkout(&task, &work, "start")?;
        assert_eq!(s.get_task(task.id)?.as_ref(), Some(&task));
        s.update_task(task.id, TaskPatch { session_id: Some("codex:orders".into()), ..Default::default() })?;
        let running = ticket(&s, TaskStatus::Running)?;
        s.bind_ticket_checkout(&running, &checkout("stock"), "stock")?;
        drop(s);

        let s = Store::open(&db)?;
        assert_eq!(s.ticket_checkout(task.id)?.as_ref(), Some(&work));
        assert_eq!(s.get_task(task.id)?.unwrap().cwd, task.cwd);
        assert!(!s.checkout_uses_parent(task.id)?);
        assert!(s.checkout_uses_parent(running.id)?);
        let row = s.get_task_diff_row(task.id)?.unwrap();
        assert_eq!(row.repo_root.as_deref(), work.root.to_str());
        assert_eq!(row.base_tree.as_deref(), Some("start"));
        assert_eq!(row.head_tree, row.base_tree);
        assert_eq!(row.state, DiffState::Empty);
        assert_eq!(row.captured_at.as_deref(), Some(row.updated_at.as_str()));
        assert!(row.diff_json.is_none() && row.message.is_none());
        Ok(())
    }

    #[test]
    fn reopening_a_session_or_already_started_ticket_uses_parent() -> Result<()> {
        let s = Store::open_in_memory()?;
        for (name, status) in
            [("stock", TaskStatus::NeedsYou), ("orders", TaskStatus::Blocked), ("sales", TaskStatus::Todo)]
        {
            let mut task = ticket(&s, status)?;
            if status == TaskStatus::Todo {
                task =
                    s.update_task(task.id, TaskPatch { session_id: Some("codex:sales".into()), ..Default::default() })?;
            }
            assert!(!s.checkout_uses_parent(task.id)?);
            s.bind_ticket_checkout(&task, &checkout(name), "start")?;
            assert!(s.checkout_uses_parent(task.id)?);
        }
        Ok(())
    }

    #[test]
    fn only_the_current_open_background_ticket_without_approvals_can_bind() -> Result<()> {
        let s = Store::open_in_memory()?;
        let work = checkout("orders");
        let task = ticket(&s, TaskStatus::Todo)?;
        for stale in [
            Task { cwd: None, ..task.clone() },
            Task { session_id: Some("codex:stock".into()), ..task.clone() },
            Task { status: TaskStatus::Running, ..task.clone() },
            Task { updated_at: "previous".into(), ..task.clone() },
            Task { executor: Executor::Human, ..task.clone() },
            ticket(&s, TaskStatus::Dropped)?,
            ticket(&s, TaskStatus::Done)?,
        ] {
            assert!(s.bind_ticket_checkout(&stale, &work, "start").is_err());
            assert!(s.ticket_checkout(stale.id)?.is_none());
            assert!(s.get_task_diff_row(stale.id)?.is_none());
        }
        let desktop =
            s.create_task(NewTask { title: "注文".into(), executor: Some(Executor::Desktop), ..Default::default() })?;
        assert!(s.bind_ticket_checkout(&Task { executor: Executor::Background, ..desktop }, &work, "start").is_err());
        s.insert_approval(&request(task.id, "stock"))?;
        assert!(!s.waiting_for_approval(task.id)?);
        assert!(s.bind_ticket_checkout(&task, &work, "start").is_err());
        let running = ticket(&s, TaskStatus::Running)?;
        s.insert_approval(&request(running.id, "orders"))?;
        assert!(s.waiting_for_approval(running.id)?);
        assert!(s.bind_ticket_checkout(&s.get_task(running.id)?.unwrap(), &work, "start").is_err());
        s.decide_approval("orders", ApprovalStatus::Allowed, None)?;
        s.bind_ticket_checkout(&s.get_task(running.id)?.unwrap(), &work, "start")?;
        Ok(())
    }

    #[test]
    fn rollback_preserves_original_task_and_existing_baseline() -> Result<()> {
        let s = Store::open_in_memory()?;
        let task = ticket(&s, TaskStatus::Todo)?;
        let work = checkout("orders");
        s.conn.lock().unwrap().execute_batch(
            "CREATE TRIGGER fail_baseline BEFORE INSERT ON task_diffs BEGIN SELECT RAISE(ABORT,'write failed'); END;",
        )?;
        assert!(s.bind_ticket_checkout(&task, &work, "start").is_err());
        assert!(s.ticket_checkout(task.id)?.is_none());
        assert!(s.get_task_diff_row(task.id)?.is_none());
        s.conn.lock().unwrap().execute_batch("DROP TRIGGER fail_baseline;")?;
        s.save_task_diff_row(&baseline(task.id, Some(&work)))?;
        assert!(s.bind_ticket_checkout(&task, &checkout("stock"), "start").is_err());
        let other = ticket(&s, TaskStatus::Todo)?;
        assert!(s.bind_ticket_checkout(&other, &work, "start").is_err());
        assert_eq!(s.get_task_diff_row(task.id)?.unwrap().base_tree.as_deref(), Some("old"));
        assert!(s.ticket_checkout(task.id)?.is_none());
        assert!(s.ticket_checkout(other.id)?.is_none());
        Ok(())
    }

    #[test]
    fn preview_rechecks_a_legacy_baseline_even_when_no_checkout_is_registered() -> Result<()> {
        let s = Store::open_in_memory()?;
        let task = ticket(&s, TaskStatus::Running)?;
        let other = ticket(&s, TaskStatus::Blocked)?;
        let work = checkout("orders");
        s.save_task_diff_row(&baseline(task.id, None))?;
        s.check_checkout_available(task.id, &work.root)?;
        s.save_task_diff_row(&baseline(other.id, Some(&work)))?;
        assert!(s.checkout_owner(&work.root)?.is_none());
        assert!(s.check_checkout_available(task.id, &work.root).is_err());
        assert!(s.bind_ticket_checkout(&task, &work, "start").is_err());
        s.check_checkout_available(other.id, &work.root)?;
        s.check_checkout_available(task.id, &checkout("orders-old").root)?;
        #[cfg(windows)]
        assert!(s.check_checkout_available(task.id, Path::new("d:/BOOKS/Orders")).is_err());
        assert!(s.get_task_diff_row(task.id)?.unwrap().base_tree.is_none());
        Ok(())
    }

    #[test]
    fn preview_and_binding_share_the_same_exclusion_for_pending_and_ready_checkouts() -> Result<()> {
        let s = Store::open_in_memory()?;
        let task = ticket(&s, TaskStatus::Todo)?;
        let other = ticket(&s, TaskStatus::Todo)?;
        let work = checkout("orders");
        s.begin_checkout_creation(&task, &Checkout { admin: Default::default(), ..work.clone() })?;
        for pending in [true, false] {
            if !pending {
                s.bind_ticket_checkout(&task, &work, "start")?;
            }
            s.check_checkout_available(task.id, &work.root)?;
            s.check_checkout_available(other.id, &checkout("orders-old").root)?;
            let parent = Checkout { root: work.root.parent().unwrap().to_owned(), ..work.clone() };
            for location in [work.clone(), checkout("orders/src"), parent] {
                assert!(s.check_checkout_available(other.id, &location.root).is_err());
                assert!(s.bind_ticket_checkout(&other, &location, "start").is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn protected_root_and_children_cannot_be_claimed_by_late_baselines() -> Result<()> {
        let s = Store::open_in_memory()?;
        let task = ticket(&s, TaskStatus::Todo)?;
        let other = ticket(&s, TaskStatus::Todo)?;
        let work = checkout("orders");
        s.bind_ticket_checkout(&task, &work, "start")?;
        assert!(s.bind_ticket_checkout(&task, &checkout("stock"), "start").is_err());
        assert!(s.bind_ticket_checkout(&other, &work, "stock").is_err());
        assert_eq!(s.checkout_owner(&work.root)?, Some(task.id));
        assert_eq!(s.checkout_owner(&work.root.join("src/catalog"))?, Some(task.id));
        assert_eq!(s.checkout_owner(&checkout("orders-old").root)?, None);
        assert_eq!(s.checkout_owner(&checkout("Orders").root)?, cfg!(windows).then_some(task.id));
        #[cfg(windows)]
        assert_eq!(s.checkout_owner(Path::new("d:/BOOKS/Orders/src"))?, Some(task.id));
        for late in [
            baseline(task.id, None),
            baseline(task.id, Some(&checkout("shop"))),
            baseline(task.id, Some(&work)),
            baseline(other.id, Some(&work)),
            baseline(other.id, Some(&checkout("orders/src"))),
        ] {
            assert!(s.save_task_diff_row(&late).is_err());
        }
        assert!(s.get_task_diff_row(other.id)?.is_none());
        let mut row = s.get_task_diff_row(task.id)?.unwrap();
        assert_eq!(row.base_tree.as_deref(), Some("start"));
        row.head_tree = Some("next".into());
        s.save_task_diff_row(&row)?;
        assert_eq!(s.get_task_diff_row(task.id)?.unwrap().head_tree.as_deref(), Some("next"));
        Ok(())
    }

    #[test]
    fn binding_locks_both_executor_and_original_cwd_including_an_unset_cwd() -> Result<()> {
        let s = Store::open_in_memory()?;
        let unset = s.create_task(NewTask { title: "在庫".into(), ..Default::default() })?;
        for (task, name) in [(ticket(&s, TaskStatus::Todo)?, "orders"), (unset, "stock")] {
            s.bind_ticket_checkout(&task, &checkout(name), "start")?;
            for patch in [
                TaskPatch { cwd: Some("books".into()), ..Default::default() },
                TaskPatch { executor: Some(Executor::Desktop), ..Default::default() },
                TaskPatch { executor: Some(Executor::Human), ..Default::default() },
            ] {
                assert!(s.update_task(task.id, patch).is_err());
            }
            if task.cwd.is_some() {
                assert!(s.update_task(task.id, TaskPatch { cwd: Some(String::new()), ..Default::default() }).is_err());
            }
            let current = s.update_task(
                task.id,
                TaskPatch { executor: Some(Executor::Background), cwd: task.cwd.clone(), ..Default::default() },
            )?;
            assert_eq!((current.cwd, current.executor), (task.cwd, task.executor));
        }
        Ok(())
    }

    #[test]
    fn approval_history_uses_only_allowed_worker_commands_including_legacy_input() -> Result<()> {
        let s = Store::open_in_memory()?;
        let id = ticket(&s, TaskStatus::Todo)?.id;
        let old = request(id, "old").input;
        let mut input = old.clone();
        input["belphApproval"] = json!({"source":"codex","action":"command"});
        let mut large = old.clone();
        large["reason"] = json!("本".repeat(22_000));
        for (key, data) in [
            ("old", old.clone()),
            ("modern", input.clone()),
            ("other", old.clone()),
            ("secretary", old.clone()),
            ("tool", old.clone()),
            ("denied", old.clone()),
            ("pending", old.clone()),
            ("oversize", large),
            ("reason", json!({"command":"git worktree list","reason":"git worktree add"})),
        ] {
            let mut a = request(id, key);
            a.status = ApprovalStatus::Allowed;
            a.input = data;
            match key {
                "other" => a.task_id = Some(ticket(&s, TaskStatus::Todo)?.id),
                "secretary" => a.requester = "secretary".into(),
                "tool" => a.tool_name = "Read".into(),
                "denied" => a.status = ApprovalStatus::Denied,
                "pending" => a.status = ApprovalStatus::Pending,
                _ => {}
            }
            s.insert_approval(&a)?;
        }
        assert_eq!(s.worktree_add_inputs(id)?, vec![input, old]);
        Ok(())
    }
}

//! 承認ブローカー。担当: Agent C（mcp & approvals）
//! Claude Code の設定で許可されていない操作が出ると、claude は --permission-prompt-tool
//! （mcp__belph__approve）を呼ぶ。ここで Approval を保存・通知し、人が決めるまで待つ。

use crate::models::{Approval, ApprovalStatus};
use crate::state::Core;
use crate::store::now_rfc3339;
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub allow: bool,
    pub repeat_read: bool,
    /// 却下理由など。claude に返す
    pub message: Option<String>,
}

struct RequestOrigin<'a> {
    requester: &'a str,
    task_id: Option<i64>,
    generation: Option<uuid::Uuid>,
}

struct Waiter {
    tx: oneshot::Sender<Decision>,
    relay_reason: bool,
    generation: Option<uuid::Uuid>,
}

pub struct ApprovalBroker {
    /// approval id → 待ち手
    waiters: Mutex<HashMap<String, Waiter>>,
}

impl ApprovalBroker {
    pub fn new() -> Self {
        ApprovalBroker { waiters: Mutex::new(HashMap::new()) }
    }

    /// 承認依頼を保存・通知し、人が決めるまで待つ。
    /// task_id があればタスクの履歴にも残す。
    pub async fn request(
        &self,
        core: &Core,
        requester: &str,
        task_id: Option<i64>,
        tool_name: &str,
        input: Value,
        generation: Option<uuid::Uuid>,
    ) -> Result<Decision> {
        self.wait_for_decision(core, RequestOrigin { requester, task_id, generation }, tool_name, input, false).await
    }

    pub(crate) async fn request_rpc(
        &self, core: &Core, requester: &str, task_id: Option<i64>, tool_name: &str, input: Value, generation: Option<uuid::Uuid>,
    ) -> Result<Decision> {
        self.wait_for_decision(core, RequestOrigin { requester, task_id, generation }, tool_name, input, task_id.is_some()).await
    }

    async fn wait_for_decision(
        &self, core: &Core, origin: RequestOrigin<'_>, tool_name: &str, mut input: Value, relay_reason: bool,
    ) -> Result<Decision> {
        let RequestOrigin { requester, task_id, generation } = origin;
        if (!relay_reason || requester != "worker") && let Some(object) = input.as_object_mut() {
            object.remove("belphRepeatRead");
        }
        let mut summary = summarize(tool_name, &input);
        if relay_reason && let Some(relation) = input.pointer("/belphWorkspace/relation").and_then(Value::as_str) {
            let label = match relation {
                "inside" => "記載パスは作業フォルダー内",
                "outside" => "作業フォルダー外のパスあり",
                _ => "記載パスの位置は未確認",
            };
            summary = format!("{label} · {summary}");
        }
        if let (Some(id), Some(path)) = (task_id, input.pointer("/rawInput/filepath").and_then(Value::as_str))
            && !path.is_empty()
            && let Ok((count, denied)) = core.store.prior_path_decisions(id, path)
            && count > 0
        {
            summary = format!("{summary}（同じパスで許可{}回・却下{denied}回）", count - denied);
        }
        let approval = Approval {
            id: uuid::Uuid::new_v4().to_string(),
            task_id,
            requester: requester.to_string(),
            tool_name: tool_name.to_string(),
            input,
            summary,
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        };
        let (tx, rx) = oneshot::channel();
        let register = || -> Result<()> {
            let mut waiters = self.waiters.lock().unwrap();
            core.store.insert_approval(&approval)?;
            waiters.insert(approval.id.clone(), Waiter { tx, relay_reason, generation });
            Ok(())
        };
        match task_id {
            Some(id) => core.runs.with_worker_request(id, generation, register)?,
            None => register()?,
        }
        let mut guard = WaitGuard { core, id: approval.id.clone(), finished: false };

        // 承認カード自体が知らせになる（toast も出すと、許可した後に古い「承認待ち」が吹き出しに出る）
        core.emit_approvals();
        if task_id.is_some() {
            core.emit_tasks();
        }

        let outcome = rx.await;
        guard.finished = true;
        match outcome {
            Ok(d) => Ok(d),
            Err(_) => Ok(Decision { repeat_read: false, allow: false, message: Some("承認の待ち受けが終了しました".into()) }),
        }
    }

    /// 人の判断を反映して待ち手を起こす。存在しない・決定済みの id はエラー
    pub fn decide(&self, core: &Core, id: &str, allow: bool, message: Option<String>) -> Result<()> {
        self.decide_scoped(core, id, allow, message, false)
    }

    pub fn decide_scoped(&self, core: &Core, id: &str, allow: bool, message: Option<String>, repeat_read: bool) -> Result<()> {
        let approval = core.store.get_approval(id)?.ok_or_else(|| anyhow!("この承認依頼は見つかりません"))?;
        if approval.status != ApprovalStatus::Pending {
            return Err(anyhow!("この承認はすでに処理済みです"));
        }
        // 承認を表示している間の停止と再開も登録時と同じ順序で照合する。
        let lock = approval.task_id.map(|task| core.runs.report_lock(task));
        let _guard = lock.as_ref().map(|lock| lock.lock().unwrap());
        let mut waiters = self.waiters.lock().unwrap();
        let Some(waiter) = waiters.get(id) else {
            drop(waiters);
            core.store.decide_approval(id, ApprovalStatus::Expired, None)?;
            core.emit_tasks();
            core.emit_approvals();
            return Err(anyhow!("この承認は期限切れです"));
        };
        if let (Some(task), Some(generation)) = (approval.task_id, waiter.generation)
            && !core.runs.accepts_worker(task, generation) {
            core.store.decide_approval(id, ApprovalStatus::Expired, None)?;
            waiters.remove(id);
            drop(waiters);
            core.emit_tasks();
            core.emit_approvals();
            return Err(anyhow!("依頼した実行役は終了しました。この承認は期限切れです"));
        }
        if repeat_read && (!allow || !waiter.relay_reason || !approval.input["belphRepeatRead"].is_string()) {
            return Err(anyhow!("この操作では再読み込みを許可できません"));
        }
        let status = if allow { ApprovalStatus::Allowed } else { ApprovalStatus::Denied };
        let message = message.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        let feedback = message.as_ref().filter(|_| !allow && waiter.relay_reason).map(|reason| {
            format!("却下した操作を再実行しないでください。対象の要約（データ）={}。本人からの却下理由・指示：{reason}", serde_json::json!(approval.summary))
        });
        core.store.decide_approval(id, status, feedback.as_deref())?;
        let Waiter { tx, .. } = waiters.remove(id).unwrap();
        drop(waiters);
        if tx.send(Decision { repeat_read, allow, message: message.clone() }).is_err() {
            log::warn!("approval {id}: 待ち手がすでにいません");
        }
        if let Some(tid) = approval.task_id {
            let text = match (allow, &message) {
                (true, _) if repeat_read => "許可 · 今回の実行中は同じファイルの再読み込みも許可".to_string(),
                (true, _) => "許可".to_string(),
                (false, Some(m)) => format!("却下: {m}"),
                (false, None) => "却下".to_string(),
            };
            log_err(core.store.add_event(tid, "approval", &text).map(|_| ()));
            core.emit_tasks();
        }
        core.emit_approvals();
        Ok(())
    }

    /// 実行役が先に終了した場合は待ち手を閉じ、状態の確定を通常の終了処理に戻す。
    pub fn worker_exited(&self, core: &Core, task_id: i64) -> Result<bool> {
        let mut expired = false;
        {
            let mut waiters = self.waiters.lock().unwrap();
            for a in core.store.pending_approvals()?.into_iter().filter(|a| a.task_id == Some(task_id)) {
                core.store.decide_approval(&a.id, ApprovalStatus::Expired, None)?;
                if let Some(waiter) = waiters.remove(&a.id) {
                    let _ = waiter.tx.send(Decision { repeat_read: false, allow: false, message: Some("実行役が終了しました".into()) });
                }
                expired = true;
            }
        }
        if expired {
            core.emit_tasks();
            core.emit_approvals();
        }
        Ok(expired)
    }

    /// タスクの実行を止めた時、そのタスクの pending を expired にして待ち手を deny で起こす
    pub fn expire_for_task(&self, core: &Core, task_id: i64) {
        let mut waiters = self.waiters.lock().unwrap();
        let pending = match core.store.pending_approvals() {
            Ok(list) => list,
            Err(e) => {
                log::error!("pending_approvals: {e:#}");
                return;
            }
        };
        let mut expired = 0;
        for a in pending.into_iter().filter(|a| a.task_id == Some(task_id)) {
            log_err(core.store.set_approval_status(&a.id, ApprovalStatus::Expired).map(|_| ()));
            if let Some(Waiter { tx, .. }) = waiters.remove(&a.id) {
                let d = Decision { repeat_read: false, allow: false, message: Some("タスクが停止されました".into()) };
                let _ = tx.send(d);
            }
            expired += 1;
        }
        drop(waiters);
        if expired > 0 {
            core.emit_approvals();
        }
    }
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new()
    }
}

/// request の待機中に呼び出し元（HTTP 接続）が消えたら、承認依頼を期限切れにする
struct WaitGuard<'a> {
    core: &'a Core,
    id: String,
    finished: bool,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut waiters = self.core.approvals.waiters.lock().unwrap();
        if waiters.remove(&self.id).is_some() {
            log_err(self.core.store.decide_approval(&self.id, ApprovalStatus::Expired, None));
            drop(waiters);
            self.core.emit_tasks();
            self.core.emit_approvals();
        }
    }
}

fn log_err(r: Result<()>) {
    if let Err(e) = r {
        log::error!("approvals: {e:#}");
    }
}

/// 先頭 max 文字に切る。切った時は "…" を付ける
pub fn truncate_chars(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

/// 人が一目で判断できる日本語の要約。例: "Bash: git push origin main" / "Slackに投稿: #general"
pub fn summarize(tool_name: &str, input: &Value) -> String {
    // OpenCode の title だけではコマンドや実際の対象が見えない場合がある。
    if input["toolCallId"].is_string() && let Some(raw) = input.get("rawInput") {
        if raw["command"].is_string() {
            let command = summarize("Bash", &serde_json::json!({ "command": raw["command"] }));
            return format!("OpenCode · {} · {}", truncate_chars(&one_line(tool_name), 100), command.replacen("Bash:", "コマンド:", 1));
        }
        if let Some(path) = raw["filepath"].as_str().filter(|p| !p.is_empty()) {
            let action = match input["kind"].as_str() {
                Some("read") => "読み取り",
                Some("edit") => "編集",
                Some("delete") => "削除",
                _ => "ファイル操作（種類不明）",
            };
            let title = if tool_name == path { String::new() } else { format!(" · {}", truncate_chars(&one_line(tool_name), 100)) };
            return format!("OpenCode · {action} · {}{title}", truncate_chars(path, 200));
        }
    }
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    match tool_name {
        "Bash" => {
            let command = field("command");
            let mut lines = command.lines();
            let first = truncate_chars(lines.next().unwrap_or(""), 120);
            match lines.filter(|l| !l.trim().is_empty()).count() {
                0 => format!("Bash: {first}"),
                n => format!("Bash: {first}（ほか{n}行）"),
            }
        }
        "Write" | "Edit" | "MultiEdit" => format!("ファイル編集: {}", field("file_path")),
        "NotebookEdit" => {
            let path = input.get("notebook_path").and_then(Value::as_str).unwrap_or(field("file_path"));
            format!("ファイル編集: {path}")
        }
        "WebFetch" => format!("Web取得: {}", field("url")),
        "WebSearch" => format!("Web検索: {}", field("query")),
        _ => match mcp_parts(tool_name) {
            Some((server, tool)) => {
                const KEYS: [&str; 7] = ["channel", "channel_id", "to", "title", "text", "body", "query"];
                let arg = KEYS.iter().find_map(|k| input.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()));
                match arg {
                    Some(a) => format!("{server}: {tool}（{}）", truncate_chars(&one_line(a), 40)),
                    None => format!("{server}: {tool}"),
                }
            }
            None => format!("{tool_name}: {}", truncate_chars(&input.to_string(), 80)),
        },
    }
}

/// "mcp__{server}__{tool}" を分ける
fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.split_once("__")
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::APPROVALS_CHANGED;
    use crate::models::{NewTask, TaskPatch, TaskStatus};
    use crate::state::testing::core_with_sink;
    use crate::state::SharedCore;
    use serde_json::json;
    use std::time::Duration;

    fn spawn_request(core: &SharedCore, task_id: Option<i64>, cmd: &str) -> tokio::task::JoinHandle<Result<Decision>> {
        let c = core.clone();
        let input = json!({ "command": cmd });
        tokio::spawn(async move { c.approvals.request(&c, "worker", task_id, "Bash", input, None).await })
    }

    async fn wait_pending(core: &SharedCore, n: usize) -> Vec<Approval> {
        for _ in 0..200 {
            let list = core.store.pending_approvals().unwrap();
            if list.len() == n {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("pending が {n} 件になりません");
    }

    #[tokio::test]
    async fn request_then_allow_returns_decision_and_notifies() {
        let (core, sink) = core_with_sink();
        let h = spawn_request(&core, None, "git push origin main");
        let pending = wait_pending(&core, 1).await;
        assert_eq!(pending[0].summary, "Bash: git push origin main");
        assert_eq!(pending[0].requester, "worker");
        let names = sink.names();
        assert!(names.contains(&APPROVALS_CHANGED.to_string()));
        assert!(!sink.events.lock().unwrap().iter().any(|(n, _)| n == "toast"));

        core.approvals.decide(&core, &pending[0].id, true, None).unwrap();
        let d = h.await.unwrap().unwrap();
        assert_eq!(d, Decision { repeat_read: false, allow: true, message: None });
        assert_eq!(core.store.get_approval(&pending[0].id).unwrap().unwrap().status, ApprovalStatus::Allowed);
        assert!(core.store.pending_approvals().unwrap().is_empty());
    }

    #[tokio::test]
    async fn repeated_opencode_paths_explain_the_repeat_but_each_needs_a_fresh_decision() {
        let (core, _) = core_with_sink();
        let task = core.store.create_task(NewTask { title: "在庫".into(), ..Default::default() }).unwrap();
        for round in 0..3 {
            let c = core.clone();
            let input = json!({"toolCallId": format!("call{round}"), "kind": "other", "rawInput": {"filepath": "books.csv"}});
            let h = tokio::spawn(async move { c.approvals.request(&c, "worker", Some(task.id), "確認", input, None).await });
            let pending = wait_pending(&core, 1).await;
            assert!(pending[0].summary.contains("ファイル操作（種類不明） · books.csv"));
            assert_eq!(pending[0].summary.contains("同じパスで許可1回"), round > 0);
            assert_eq!(pending[0].summary.contains("却下1回"), round == 2);
            assert!(!h.is_finished());
            core.approvals.decide(&core, &pending[0].id, round == 0, None).unwrap();
            assert_eq!(h.await.unwrap().unwrap().allow, round == 0);
        }
        assert_eq!(core.store.prior_path_decisions(task.id + 1, "books.csv").unwrap(), (0, 0));
        assert_eq!(core.store.prior_path_decisions(task.id, "other.csv").unwrap(), (0, 0));
        let row = core.store.task_effort().unwrap().remove(0);
        assert_eq!((row.decisions, row.repeated_paths), (3, 2));
        let cmd = json!({"toolCallId": "command", "rawInput": {"command": "git status\ngit diff"}});
        assert_eq!(summarize("確認", &cmd), "OpenCode · 確認 · コマンド: git status（ほか1行）");
    }

    #[tokio::test]
    async fn deny_passes_message_and_second_decide_fails() {
        let (core, _) = core_with_sink();
        let h = spawn_request(&core, None, "rm -rf build");
        let id = wait_pending(&core, 1).await[0].id.clone();
        core.approvals.decide(&core, &id, false, Some("それは消さないで".into())).unwrap();
        let d = h.await.unwrap().unwrap();
        assert!(!d.allow);
        assert_eq!(d.message.as_deref(), Some("それは消さないで"));

        let err = core.approvals.decide(&core, &id, true, None).unwrap_err();
        assert!(err.to_string().contains("処理済み"));
        assert!(core.approvals.decide(&core, "nope", true, None).is_err());
    }

    #[tokio::test]
    async fn task_goes_needs_you_while_waiting_then_back_to_running() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "PR を出す".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();

        let h = spawn_request(&core, Some(t.id), "git push");
        let id = wait_pending(&core, 1).await[0].id.clone();
        let waiting = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(waiting.status, TaskStatus::NeedsYou);
        assert_eq!(waiting.needs.as_deref(), Some("承認待ち: Bash: git push"));

        core.approvals.decide(&core, &id, false, Some("まだ早い".into())).unwrap();
        h.await.unwrap().unwrap();
        let after = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(after.status, TaskStatus::Running);
        assert_eq!(after.needs, None);
        let texts: Vec<String> = core.store.list_events(t.id, 10).unwrap().into_iter().map(|e| e.text).collect();
        assert_eq!(texts, vec!["承認待ち: Bash: git push", "却下: まだ早い"]);
        let changes = core.board_cards().unwrap().remove(0).status_changes;
        assert_eq!(changes[0].reason.as_deref(),Some("操作の却下後に再開"));
        assert_eq!(changes[1].reason.as_deref(),Some("承認待ち: Bash: git push"));
    }

    #[tokio::test]
    async fn approval_preserves_instructions_and_blocks_normal_replies_until_decided() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        core.store.queue_instruction(t.id, "件数も確認").unwrap();
        let h = spawn_request(&core, Some(t.id), "git push");
        let id = wait_pending(&core, 1).await[0].id.clone();
        let err = crate::orchestrator::message_task(&core, t.id, "回答".into(), TaskStatus::NeedsYou, None, None).await.unwrap_err();
        assert!(err.to_string().contains("承認待ち"));
        core.approvals.decide(&core, &id, false, None).unwrap();
        h.await.unwrap().unwrap();
        assert_eq!(core.store.take_instructions(t.id).unwrap(), ["件数も確認"]);
    }

    #[tokio::test]
    async fn approval_must_belong_to_the_current_worker_even_after_the_same_task_restarts() {
        for allow in [true, false] {
            let (core, _) = core_with_sink();
            let id = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() }).unwrap().id;
            core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
            let control = crate::runner::RunControl::new();
            let run = core.runs.try_register_task(id, control.clone()).unwrap();
            let c = core.clone();
            let response = tokio::spawn(async move {
                c.approvals.request_rpc(&c, "worker", Some(id), "Bash", json!({"command":"pwd"}), Some(control.generation())).await
            });
            let old = wait_pending(&core, 1).await.remove(0);
            // 通常の期限切れ処理の前に実行枠だけ切り替わっても、許可や却下指示を渡さない。
            core.runs.release_task(id, run);
            core.runs.try_register_task(id, crate::runner::RunControl::new()).unwrap();
            let err = core.approvals.decide(&core, &old.id, allow, Some("中止".into())).unwrap_err();
            assert!(err.to_string().contains("期限切れ"));
            assert!(!response.await.unwrap().unwrap().allow);
            assert_eq!(core.store.get_approval(&old.id).unwrap().unwrap().status, ApprovalStatus::Expired);
            assert!(core.store.take_instructions(id).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn rpc_denial_is_delivered_once_even_with_parallel_approvals_and_counts_as_one_action() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "注文".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let other = spawn_request(&core, Some(t.id), "git status");
        let first = wait_pending(&core, 1).await[0].id.clone();
        let c = core.clone();
        let h = tokio::spawn(async move {
            c.approvals.request_rpc(&c, "worker", Some(t.id), "Bash", serde_json::json!({"command":"git push"}), None).await
        });
        let id = wait_pending(&core, 2).await.into_iter().find(|a| a.id != first).unwrap().id;
        assert!(core.approvals.decide_scoped(&core,&id,true,None,true).is_err());
        core.approvals.decide(&core, &id, false, Some("差分だけ見せて".into())).unwrap();
        assert!(!h.await.unwrap().unwrap().allow);
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::NeedsYou);
        let effort = core.store.task_effort().unwrap().remove(0);
        assert_eq!((effort.decisions, effort.unsent), (1, 0));
        core.approvals.decide(&core, &first, true, None).unwrap();
        other.await.unwrap().unwrap();
        let messages = core.store.take_instructions(t.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("git push") && messages[0].ends_with("差分だけ見せて"));
        assert!(core.store.take_instructions(t.id).unwrap().is_empty());
        assert_eq!(core.store.task_effort().unwrap()[0].replies, 0);
    }

    #[tokio::test]
    async fn task_stays_needs_you_while_another_approval_is_pending() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "a".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let h1 = spawn_request(&core, Some(t.id), "first");
        wait_pending(&core, 1).await;
        let _h2 = spawn_request(&core, Some(t.id), "second");
        let pending = wait_pending(&core, 2).await;
        let first = pending.iter().find(|a| a.summary == "Bash: first").unwrap();
        core.approvals.decide(&core, &first.id, true, None).unwrap();
        h1.await.unwrap().unwrap();
        let task = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(task.status, TaskStatus::NeedsYou);
        assert_eq!(task.needs.as_deref(), Some("承認待ち: Bash: second"));
    }

    #[tokio::test]
    async fn expire_for_task_denies_waiter_and_leaves_task_state_alone() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "a".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let other = spawn_request(&core, None, "other");
        let h = spawn_request(&core, Some(t.id), "git push");
        let pending = wait_pending(&core, 2).await;
        let mine = pending.iter().find(|a| a.task_id == Some(t.id)).unwrap().id.clone();

        core.approvals.expire_for_task(&core, t.id);
        let d = h.await.unwrap().unwrap();
        assert!(!d.allow);
        assert_eq!(d.message.as_deref(), Some("タスクが停止されました"));
        assert_eq!(core.store.get_approval(&mine).unwrap().unwrap().status, ApprovalStatus::Expired);
        // 停止側（orchestrator）が状態を決めるので running には戻さない
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::NeedsYou);
        // 他の承認待ちは残る
        assert_eq!(core.store.pending_approvals().unwrap().len(), 1);
        other.abort();
    }

    #[tokio::test]
    async fn worker_exit_closes_only_its_own_requests_before_settlement() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "在庫".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let other = spawn_request(&core, None, "other");
        let request = spawn_request(&core, Some(t.id), "first");
        wait_pending(&core, 2).await;
        assert!(core.approvals.worker_exited(&core, t.id).unwrap());
        assert!(!core.approvals.worker_exited(&core, t.id).unwrap());
        assert!(!request.await.unwrap().unwrap().allow);
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().status, TaskStatus::Running);
        assert_eq!(core.store.pending_approvals().unwrap().len(), 1);
        other.abort();
    }

    #[tokio::test]
    async fn disconnect_restores_the_worker_without_overwriting_new_questions() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "在庫".into(), ..Default::default() }).unwrap();
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let first = spawn_request(&core, Some(t.id), "first");
        wait_pending(&core, 1).await;
        let second = spawn_request(&core, Some(t.id), "second");
        wait_pending(&core, 2).await;
        second.abort();
        let _ = second.await;
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().needs.as_deref(), Some("承認待ち: Bash: first"));
        first.abort();
        let _ = first.await;
        let running = core.store.get_task(t.id).unwrap().unwrap();
        assert_eq!(running.status, TaskStatus::Running);
        assert!(running.needs.is_none());
        let third = spawn_request(&core, Some(t.id), "third");
        let id = wait_pending(&core, 1).await[0].id.clone();
        let question = "承認待ち: 発送条件を確認してください";
        core.store.update_task(t.id, TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(question.into()), ..Default::default() }).unwrap();
        core.approvals.decide(&core, &id, false, None).unwrap();
        third.await.unwrap().unwrap();
        crate::orchestrator::recover_on_startup(&core).unwrap();
        assert_eq!(core.store.get_task(t.id).unwrap().unwrap().needs.as_deref(), Some(question));
    }

    #[tokio::test]
    async fn dropped_request_expires_its_approval() {
        let (core, _) = core_with_sink();
        let h = spawn_request(&core, None, "x");
        let id = wait_pending(&core, 1).await[0].id.clone();
        // HTTP 接続が切れて待っている future が捨てられた状況
        h.abort();
        let _ = h.await;
        assert_eq!(core.store.get_approval(&id).unwrap().unwrap().status, ApprovalStatus::Expired);
        assert!(core.approvals.decide(&core, &id, true, None).is_err());
    }

    #[test]
    fn decide_without_waiter_marks_expired() {
        // 再起動後など、DB に pending が残っていても待ち手がいない
        let (core, _) = core_with_sink();
        let a = Approval {
            id: "old".into(),
            task_id: None,
            requester: "worker".into(),
            tool_name: "Bash".into(),
            input: json!({}),
            summary: "Bash: ".into(),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        };
        core.store.insert_approval(&a).unwrap();
        let err = core.approvals.decide(&core, "old", true, None).unwrap_err();
        assert_eq!(err.to_string(), "この承認は期限切れです");
        assert_eq!(core.store.get_approval("old").unwrap().unwrap().status, ApprovalStatus::Expired);
    }

    #[test]
    fn summarize_known_tools() {
        assert_eq!(summarize("Bash", &json!({"command": "git push\necho done"})), "Bash: git push（ほか1行）");
        let long = "a".repeat(130);
        assert_eq!(summarize("Bash", &json!({ "command": long })), format!("Bash: {}…", "a".repeat(120)));
        assert_eq!(summarize("Edit", &json!({"file_path": "/x/a.rs"})), "ファイル編集: /x/a.rs");
        assert_eq!(summarize("Write", &json!({"file_path": "/x/b.md"})), "ファイル編集: /x/b.md");
        assert_eq!(summarize("WebFetch", &json!({"url": "https://example.com"})), "Web取得: https://example.com");
        assert_eq!(summarize("WebSearch", &json!({"query": "tauri"})), "Web検索: tauri");
    }

    #[test]
    fn summarize_mcp_and_unknown_tools() {
        assert_eq!(
            summarize("mcp__slack__send_message", &json!({"channel_id": "C123", "text": "hi"})),
            "slack: send_message（C123）"
        );
        assert_eq!(summarize("mcp__github__create_pr", &json!({"title": "修正\n詳細"})), "github: create_pr（修正 詳細）");
        assert_eq!(summarize("mcp__notion__search", &json!({})), "notion: search");
        let s = summarize("Task", &json!({"description": "x".repeat(100)}));
        assert!(s.starts_with("Task: {\"description\":"));
        assert!(s.ends_with('…'));
    }
}

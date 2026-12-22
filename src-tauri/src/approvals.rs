//! 承認ブローカー。担当: Agent C（mcp & approvals）
//! Claude Code の設定で許可されていない操作が出ると、claude は --permission-prompt-tool
//! （mcp__belph__approve）を呼ぶ。ここで Approval を保存・通知し、人が決めるまで待つ。

use crate::models::{Approval, ApprovalStatus, TaskPatch, TaskStatus};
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
    /// 却下理由など。claude に返す
    pub message: Option<String>,
}

/// 待ち手に届く結果。人が決めたのか、タスク停止で打ち切られたのかを区別する
enum Outcome {
    Decided(Decision),
    Expired(Decision),
}

pub struct ApprovalBroker {
    /// approval id → 待ち手
    waiters: Mutex<HashMap<String, oneshot::Sender<Outcome>>>,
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
    ) -> Result<Decision> {
        let summary = summarize(tool_name, &input);
        let approval = Approval {
            id: uuid::Uuid::new_v4().to_string(),
            task_id,
            requester: requester.to_string(),
            tool_name: tool_name.to_string(),
            input,
            summary: summary.clone(),
            status: ApprovalStatus::Pending,
            created_at: now_rfc3339(),
            decided_at: None,
        };
        core.store.insert_approval(&approval)?;
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().unwrap().insert(approval.id.clone(), tx);
        let mut guard = WaitGuard { core, id: approval.id.clone(), finished: false };

        // 承認カード自体が知らせになる（toast も出すと、許可した後に古い「承認待ち」が吹き出しに出る）
        core.emit_approvals();
        if let Some(tid) = task_id {
            mark_task_waiting(core, tid, &summary);
        }

        let outcome = rx.await;
        guard.finished = true;
        match outcome {
            Ok(Outcome::Decided(d)) => {
                if let Some(tid) = task_id {
                    resume_task_after_decision(core, tid);
                }
                Ok(d)
            }
            Ok(Outcome::Expired(d)) => Ok(d),
            Err(_) => Ok(Decision { allow: false, message: Some("承認の待ち受けが終了しました".into()) }),
        }
    }

    /// 人の判断を反映して待ち手を起こす。存在しない・決定済みの id はエラー
    pub fn decide(&self, core: &Core, id: &str, allow: bool, message: Option<String>) -> Result<()> {
        let approval = core.store.get_approval(id)?.ok_or_else(|| anyhow!("この承認依頼は見つかりません"))?;
        if approval.status != ApprovalStatus::Pending {
            return Err(anyhow!("この承認はすでに処理済みです"));
        }
        let Some(tx) = self.waiters.lock().unwrap().remove(id) else {
            core.store.set_approval_status(id, ApprovalStatus::Expired)?;
            core.emit_approvals();
            return Err(anyhow!("この承認は期限切れです"));
        };
        let status = if allow { ApprovalStatus::Allowed } else { ApprovalStatus::Denied };
        core.store.set_approval_status(id, status)?;
        let message = message.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        if tx.send(Outcome::Decided(Decision { allow, message: message.clone() })).is_err() {
            log::warn!("approval {id}: 待ち手がすでにいません");
        }
        core.emit_approvals();
        if let Some(tid) = approval.task_id {
            let text = match (allow, &message) {
                (true, _) => "許可".to_string(),
                (false, Some(m)) => format!("却下: {m}"),
                (false, None) => "却下".to_string(),
            };
            log_err(core.store.add_event(tid, "approval", &text).map(|_| ()));
        }
        Ok(())
    }

    /// タスクの実行を止めた時、そのタスクの pending を expired にして待ち手を deny で起こす
    pub fn expire_for_task(&self, core: &Core, task_id: i64) {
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
            if let Some(tx) = self.waiters.lock().unwrap().remove(&a.id) {
                let d = Decision { allow: false, message: Some("タスクが停止されました".into()) };
                let _ = tx.send(Outcome::Expired(d));
            }
            expired += 1;
        }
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
        self.core.approvals.waiters.lock().unwrap().remove(&self.id);
        if let Ok(Some(a)) = self.core.store.get_approval(&self.id)
            && a.status == ApprovalStatus::Pending
        {
            log_err(self.core.store.set_approval_status(&self.id, ApprovalStatus::Expired).map(|_| ()));
            self.core.emit_approvals();
        }
    }
}

fn log_err(r: Result<()>) {
    if let Err(e) = r {
        log::error!("approvals: {e:#}");
    }
}

fn mark_task_waiting(core: &Core, task_id: i64, summary: &str) {
    let needs = format!("承認待ち: {summary}");
    log_err(core.store.add_event(task_id, "approval", &needs).map(|_| ()));
    let patch = TaskPatch { status: Some(TaskStatus::NeedsYou), needs: Some(needs), ..Default::default() };
    log_err(core.store.update_task(task_id, patch).map(|_| ()));
    core.emit_tasks();
}

/// 決定後、承認待ちで needs_you にしていたタスクを running に戻す。
/// 同じタスクの承認待ちが他にも残っていれば、needs をそちらに差し替えて needs_you のままにする。
fn resume_task_after_decision(core: &Core, task_id: i64) {
    let task = match core.store.get_task(task_id) {
        Ok(Some(t)) if t.status == TaskStatus::NeedsYou => t,
        Ok(_) => return,
        Err(e) => return log::error!("get_task #{task_id}: {e:#}"),
    };
    let next = core
        .store
        .pending_approvals()
        .unwrap_or_default()
        .into_iter()
        .find(|a| a.task_id == Some(task.id));
    let patch = match next {
        Some(a) => TaskPatch { needs: Some(format!("承認待ち: {}", a.summary)), ..Default::default() },
        None => TaskPatch { status: Some(TaskStatus::Running), needs: Some(String::new()), ..Default::default() },
    };
    log_err(core.store.update_task(task_id, patch).map(|_| ()));
    core.emit_tasks();
}

/// 先頭 max 文字に切る。切った時は "…" を付ける
pub fn truncate_chars(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

/// 人が一目で判断できる日本語の要約。例: "Bash: git push origin main" / "Slackに投稿: #general"
pub fn summarize(tool_name: &str, input: &Value) -> String {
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
    use crate::models::NewTask;
    use crate::state::testing::core_with_sink;
    use crate::state::SharedCore;
    use serde_json::json;
    use std::time::Duration;

    fn spawn_request(core: &SharedCore, task_id: Option<i64>, cmd: &str) -> tokio::task::JoinHandle<Result<Decision>> {
        let c = core.clone();
        let input = json!({ "command": cmd });
        tokio::spawn(async move { c.approvals.request(&c, "worker", task_id, "Bash", input).await })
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
        assert_eq!(d, Decision { allow: true, message: None });
        assert_eq!(core.store.get_approval(&pending[0].id).unwrap().unwrap().status, ApprovalStatus::Allowed);
        assert!(core.store.pending_approvals().unwrap().is_empty());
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
    }

    #[tokio::test]
    async fn task_stays_needs_you_while_another_approval_is_pending() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title: "a".into(), ..Default::default() }).unwrap();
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

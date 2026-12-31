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

mod previous;
pub(crate) use previous::FileDecisions;

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub allow: bool,
    pub repeat_read: bool,
    /// 却下理由など。claude に返す
    pub message: Option<String>,
}

/// 呼び出し元の接続とメソッドで決める。入力中の title や toolCallId は由来の証明には使わない。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Mcp,
    OpenCode(Option<OpenCodeIntent>),
    CodexCommand,
    CodexChange,
    CodexPermissions,
    CodexUnknown,
}

/// 外部パスを申請した元のツール。申請 JSON からは受け取らず、同じターンの通知と照合した結果だけを渡す。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OpenCodeIntent {
    Read,
    Edit,
    Write,
    Glob,
    Grep,
}

impl OpenCodeIntent {
    fn label(self) -> &'static str {
        match self {
            Self::Read => "読み取り",
            Self::Edit => "編集のためのアクセス",
            Self::Write => "書き込みのためのアクセス",
            Self::Glob => "ファイル名の検索",
            Self::Grep => "ファイル内容の検索",
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum PlannedOperation {
    Edit,
    Write,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlannedAccess {
    path: String,
    operation: PlannedOperation,
    reason: String,
}

impl PlannedAccess {
    pub(crate) fn from_report(input: Value) -> Option<Self> {
        let path = file_name(&input["path"])?;
        let reason = safe_text(&input["reason"])?;
        let target = std::path::Path::new(path);
        if !target.is_absolute() || !literal_path(path) || target.file_name()?.to_str()?.contains(':')
            || reason == path || reason.chars().count() > 60
            || reason.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}')) {
            return None;
        }
        serde_json::from_value(input).ok()
    }
}

/// 申請の JSON とは別に、受信順に一度だけ照合した理由を承認カードに渡す。
pub(crate) struct PlannedReason(String);

pub(crate) fn take_planned_reason(
    core: &Core, task: i64, generation: uuid::Uuid, intent: Option<OpenCodeIntent>,
    call: &Value, cwd: &std::path::Path,
) -> Option<PlannedReason> {
    let plan = core.runs.with_worker_request(task, Some(generation), || {
        let plan = core.runs.replace_planned_access(task, generation, None);
        if plan.is_some() && !core.store.get_task(task)?.is_some_and(|t|
            t.status == crate::models::TaskStatus::Running && t.executor == crate::models::Executor::Background) {
            return Ok(None);
        }
        Ok(plan)
    }).ok()??;
    let expected = match plan.operation {
        PlannedOperation::Edit => OpenCodeIntent::Edit,
        PlannedOperation::Write => OpenCodeIntent::Write,
    };
    let (path, same_parent) = external_path(call)?;
    if intent != Some(expected) || same_parent || path != plan.path || !cwd.is_absolute()
        || std::path::Path::new(path).starts_with(cwd) {
        return None;
    }
    Some(PlannedReason(plan.reason))
}

struct RequestOrigin<'a> {
    requester: &'a str,
    task_id: Option<i64>,
    generation: Option<uuid::Uuid>,
}

struct Waiter {
    tx: oneshot::Sender<Decision>,
    relay_reason: bool,
    source: Source,
    session: Option<String>,
    generation: Option<uuid::Uuid>,
    previous: Option<Value>,
    target: Option<String>,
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
        self.wait_for_decision(core, RequestOrigin { requester, task_id, generation }, tool_name, input, Source::Mcp, None).await
    }

    pub(crate) async fn request_rpc(
        &self, core: &Core, requester: &str, task_id: Option<i64>, tool_name: &str,
        (source, input, reason): (Source, Value, Option<PlannedReason>), generation: Option<uuid::Uuid>,
    ) -> Result<Decision> {
        self.wait_for_decision(core, RequestOrigin { requester, task_id, generation }, tool_name, input, source, reason).await
    }

    async fn wait_for_decision(
        &self, core: &Core, origin: RequestOrigin<'_>, tool_name: &str, mut input: Value, source: Source,
        planned: Option<PlannedReason>,
    ) -> Result<Decision> {
        let RequestOrigin { requester, task_id, generation } = origin;
        let relay_reason = source != Source::Mcp && task_id.is_some();
        // OpenCode の予約欄は acp_input が除去し、Belph が照合してから付け直す。
        // その他の経路の予約欄は申請者から来た値なので、権限にも表示にも使わない。
        if let Some(object) = input.as_object_mut() {
            object.remove("belphApproval");
            if !matches!(source, Source::OpenCode(_)) { object.remove("belphWorkspace"); }
            if source != Source::OpenCode(Some(OpenCodeIntent::Read)) || !relay_reason || requester != "worker" {
                object.remove("belphRepeatRead");
            }
        }
        let (summary, mut display) = describe(core, task_id, source, tool_name, &input);
        if let Some(PlannedReason(reason)) = planned
            && matches!(source, Source::OpenCode(Some(OpenCodeIntent::Edit | OpenCodeIntent::Write)))
            && display["action"] == "file" && input["belphWorkspace"]["relation"] == "outside"
            && requester == "worker" && generation.is_some() && task_id.is_some() {
            display["plannedReason"] = reason.into();
        }
        if let Some(object) = input.as_object_mut() {
            object.insert("belphApproval".into(), display);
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
            if source == Source::Mcp && let (Some(task),Some(generation)) = (task_id,generation) {
                core.runs.replace_planned_access(task, generation, None);
            }
            let session = task_id.filter(|_| generation.is_some() && requester == "worker" && relay_reason)
                .and_then(|id| core.store.get_task(id).ok().flatten()?.session_id);
            let mut waiters = self.waiters.lock().unwrap();
            core.store.insert_approval(&approval)?;
            let previous = previous::begin(core, &approval, source, generation, &waiters);
            let target = approval.input.pointer("/belphApproval/target").and_then(Value::as_str)
                .filter(|p| p.len() <= 4096 && matches!(source, Source::OpenCode(_))).map(str::to_owned);
            waiters.insert(approval.id.clone(), Waiter { tx, relay_reason, source, session, generation, previous, target });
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
        self.decide_with_comparison(core, id, allow, message, repeat_read, None)
    }

    pub(crate) fn decide_with_comparison(
        &self, core: &Core, id: &str, allow: bool, message: Option<String>, repeat_read: bool,
        compare_read_id: Option<&str>,
    ) -> Result<()> {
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
            settle_approval(core, id, ApprovalStatus::Expired, None)?;
            core.emit_tasks();
            core.emit_approvals();
            return Err(anyhow!("この承認は期限切れです"));
        };
        if let (Some(task), Some(generation)) = (approval.task_id, waiter.generation)
            && !core.runs.accepts_worker(task, generation) {
            settle_approval(core, id, ApprovalStatus::Expired, None)?;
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
        let resumed = core.store.decide_approval_with_details(id, status, feedback.as_deref(), message.as_deref(), repeat_read)?;
        previous::record(core, &approval, waiter.generation, allow, message.as_deref());
        if let Some(task) = resumed {
            core.runs.worker_activity(task);
        }
        let waiter = waiters.remove(id).unwrap();
        drop(waiters);
        // 判断は確定済み。比較できない場合も却下と本人の伝言を必ず返す。
        // 同じ仕事のロックだけを保持し、判断を返す前に照合の基準を採る。
        if feedback.is_some() {
            remember_denied_edit(core, &approval, &waiter, compare_read_id);
        }
        if waiter.tx.send(Decision { repeat_read, allow, message }).is_err() {
            log::warn!("approval {id}: 待ち手がすでにいません");
        }
        if approval.task_id.is_some() {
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
                settle_approval(core, &a.id, ApprovalStatus::Expired, None)?;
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

fn remember_denied_edit(core: &Core, a: &Approval, waiter: &Waiter, compare_read_id: Option<&str>) {
    use crate::models::{Executor, TaskStatus};
    let (Some(id), Some(generation), Some(session)) = (a.task_id, waiter.generation, waiter.session.as_ref())
        else { return };
    let Ok(Some(task)) = core.store.get_task(id) else { return };
    if a.requester != "worker" || waiter.tx.is_closed() || task.executor != Executor::Background
        || task.session_id.as_ref() != Some(session)
        || !(task.status == TaskStatus::Running ||
            task.status == TaskStatus::NeedsYou && core.store.waiting_for_approval(id).unwrap_or(false)) {
        return;
    }
    let (path, grant) = match waiter.source {
        Source::OpenCode(Some(OpenCodeIntent::Edit)) if session.starts_with("opencode:") => {
            let Some((path, false)) = external_path_fields(&a.input) else { return };
            let meta = &a.input["belphApproval"];
            if waiter.target.as_deref() != Some(path) || meta["action"] != "file" || meta["source"] != "opencode"
                || meta["intent"] != "edit" || meta["target"] != path {
                return;
            }
            (path, compare_read_id)
        }
        Source::CodexChange if session.starts_with("codex:") => {
            let ("edit", Some(path)) = subject(waiter.source, &a.tool_name, &a.input) else { return };
            (path, None)
        }
        _ => return,
    };
    core.runs.remember_denied_edit(id, generation, &a.id, session.clone(), path, grant);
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
            log_err(settle_approval(self.core, &self.id, ApprovalStatus::Expired, None));
            drop(waiters);
            self.core.emit_tasks();
            self.core.emit_approvals();
        }
    }
}

fn settle_approval(core: &Core, id: &str, status: ApprovalStatus, feedback: Option<&str>) -> Result<()> {
    if let Some(task) = core.store.decide_approval(id, status, feedback)? {
        // 承認を待っていた時間を、実行役から更新がなかった時間に含めない。
        core.runs.worker_activity(task);
    }
    Ok(())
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

/// 改行や双方向制御文字で対象を別の名前に見せない。表示用に省略しても原文は変えない。
fn safe_text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty() && !s.chars().any(|c|
        (c.is_control() && !matches!(c, '\n' | '\r' | '\t')) ||
        matches!(c,'\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')))
}

fn file_name(value: &Value) -> Option<&str> {
    safe_text(value).filter(|s| *s == s.trim() && !s.chars().any(char::is_control))
}

fn path_preview(path: &str) -> String {
    let n = path.chars().count();
    if n <= 80 { return path.to_owned(); }
    format!("{}…{}",path.chars().take(24).collect::<String>(),path.chars().skip(n-55).collect::<String>())
}

/// 表示の照合だけに使う。Windows のパスも文字列で扱い、リンクを解決したり、権限を決めたりしない。
fn literal_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    (drive || std::path::Path::new(path).is_absolute())
        && !path.contains(['*','?','[',']','{','}'])
        && !path.split(['/', '\\']).any(|component| matches!(component, "." | ".."))
}

/// 外部パスの申請を先行通知と突き合わせる。親以外の対象や説明が混ざる場合は推定しない。
pub(crate) fn external_path(call: &Value) -> Option<(&str, bool)> {
    if call.as_object()?.keys().any(|k| !matches!(k.as_str(),
            "kind" | "status" | "title" | "toolCallId" | "locations" | "rawInput")) {
        return None;
    }
    external_path_fields(call)
}

fn external_path_fields(call: &Value) -> Option<(&str, bool)> {
    if call["kind"] != "other" || call["status"] != "pending" {
        return None;
    }
    let raw = &call["rawInput"];
    let path = file_name(&raw["filepath"])?;
    let parent = file_name(&raw["parentDir"])?;
    if raw.as_object()?.len() != 2 || call["title"] != parent || !literal_path(path)
        || !literal_path(parent) || !std::path::Path::new(path).is_absolute() {
        return None;
    }
    let same = path == parent;
    if !same && std::path::Path::new(path).parent()?.to_str()? != parent {
        return None;
    }
    let locations = call["locations"].as_array()?;
    if !matches!(locations.len(), 1 | 2)
        || locations.iter().any(|loc| loc.as_object().is_none_or(|obj| obj.len() != 1))
        || locations[0]["path"] != path
        || (locations.len() == 2 && (same || locations[1]["path"] != parent)) {
        return None;
    }
    Some((path, same))
}

/// コマンドと一緒に送られた範囲を省略しない。照合できなければ原文全体の確認を促す。
fn acp_command(input: &Value) -> Option<&str> {
    let raw = &input["rawInput"];
    let command = safe_text(&raw["command"])?;
    if !matches!(input["kind"].as_str(), None | Some("other" | "execute"))
        || raw.as_object()?.keys().any(|key| !matches!(key.as_str(),
            "command" | "directories" | "patterns" | "reason" | "description")) {
        return None;
    }
    if raw.get("directories").is_none() && raw.get("patterns").is_none() {
        return input.get("locations").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)).then_some(command);
    }
    let dirs = raw["directories"].as_array()?;
    let patterns = raw["patterns"].as_array()?;
    let locations = input["locations"].as_array()?;
    if input["kind"] != "other" || dirs.is_empty() || dirs.len()!=patterns.len() || dirs.len()!=locations.len() {
        return None;
    }
    for ((dir,pattern),location) in dirs.iter().zip(patterns).zip(locations) {
        let dir = file_name(dir)?;
        let pattern = file_name(pattern)?;
        if !literal_path(dir) || file_name(&location["path"])? != dir
            || !matches!(pattern.strip_prefix(dir), Some("\\*" | "/*" | "/**" | "\\**")) {
            return None;
        }
    }
    Some(command)
}

/// ACP の親ディレクトリは同じ対象の位置情報。別の対象が混ざれば先頭のパスだけを代表させない。
fn acp_file(input: &Value) -> Option<(&str, bool)> {
    let raw = &input["rawInput"];
    let path = file_name(&raw["filepath"])?;
    if raw.get("command").is_some() || raw.as_object()?.keys().any(|key|
        !matches!(key.as_str(), "filepath" | "parentDir" | "description" | "reason" | "offset" | "limit")) {
        return None;
    }
    // filepath と parentDir が同じなら、ファイルかフォルダーかも読み取りかも推定しない。
    if raw["parentDir"] == path {
        let locations = input["locations"].as_array()?;
        return (input["kind"] == "other" && literal_path(path) && !locations.is_empty()
            && locations.iter().all(|loc| loc["path"] == path)).then_some((path,true));
    }
    let parent = std::path::Path::new(path).parent();
    if let Some(value) = raw.get("parentDir")
        && Some(std::path::Path::new(file_name(value)?)) != parent { return None; }
    if let Some(locations) = input.get("locations") {
        for loc in locations.as_array()? {
            let candidate = file_name(&loc["path"])?;
            if candidate != path && Some(std::path::Path::new(candidate)) != parent { return None; }
        }
    }
    Some((path,false))
}

/// 操作と表示対象は API の経路ごとに解釈する。申請理由は申請者の説明であり、許可の根拠にはしない。
fn subject<'a>(source: Source, tool: &str, input: &'a Value) -> (&'static str, Option<&'a str>) {
    match source {
        Source::OpenCode(_) => {
            let raw = &input["rawInput"];
            if raw.get("command").is_some() {
                return match acp_command(input) {
                    Some(command) => ("command",Some(command)),
                    None => ("other",None),
                };
            }
            let Some((path,unspecified)) = acp_file(input) else { return ("other",None) };
            if unspecified { return ("path",Some(path)); }
            let action = match input["kind"].as_str() {
                Some("other") if input["belphRepeatRead"] == path => "read",
                Some("read") => "read",
                Some("edit") => "edit",
                Some("delete") => "delete",
                _ => "file",
            };
            (action,Some(path))
        }
        Source::CodexCommand if !input["networkApprovalContext"].is_null() =>
            ("network",file_name(&input["networkApprovalContext"]["host"])),
        Source::CodexCommand => ("command",safe_text(&input["command"])),
        Source::CodexChange => {
            let target = input["changes"].as_array().filter(|items| items.len()==1)
                .and_then(|items| file_name(&items[0]["path"]));
            ("edit",target)
        }
        Source::CodexPermissions => ("permissions",None),
        Source::CodexUnknown => ("other",None),
        Source::Mcp => match tool {
            "Bash" => ("command",safe_text(&input["command"])),
            "Read" => ("read",file_name(&input["file_path"])),
            "Write" | "Edit" | "MultiEdit" => ("edit",file_name(&input["file_path"])),
            _ => ("other",None),
        },
    }
}

fn describe(core: &Core, task_id: Option<i64>, source: Source, tool: &str, input: &Value) -> (String, Value) {
    let name = match source { Source::Mcp => "mcp", Source::OpenCode(_) => "opencode", _ => "codex" };
    let (action,target) = subject(source,tool,input);
    let mut display = serde_json::json!({"source":name,"action":action});
    let mut summary = match (action,target) {
        ("command",Some(command)) if source != Source::Mcp => {
            let mut lines = command.lines().filter(|line| !line.trim().is_empty());
            let first = truncate_chars(&one_line(lines.next().unwrap_or_default()),80);
            let rest = lines.count();
            if rest==0 { format!("コマンド · {first}") } else { format!("コマンド · {first}（ほか{rest}行）") }
        }
        ("read" | "edit" | "delete" | "file" | "path", Some(path)) => {
            let verb = match (source,action) {
                (Source::OpenCode(Some(intent)), "file" | "path" | "read") => {
                    display["intent"] = serde_json::json!(intent);
                    intent.label()
                }
                (_, "read")=>"読み取り", (_, "edit")=>"ファイル編集", (_, "delete")=>"削除",
                (_, "path")=>"パス指定（種類未確認）", _=>"ファイル操作（種類未確認）",
            };
            format!("{verb} · {}",path_preview(path))
        }
        ("network",Some(host)) => format!("ネットワーク接続 · {}",truncate_chars(host,80)),
        ("permissions",_) => "このターンの権限を要求 · 申請範囲を確認".into(),
        ("edit",None) if source == Source::CodexChange && input["changes"].as_array().is_some_and(|v| v.len()>1) =>
            format!("ファイル変更 · {}件",input["changes"].as_array().unwrap().len()),
        ("command" | "read" | "edit" | "network",None) => "操作対象を確認できません".into(),
        _ if source == Source::Mcp => summarize(tool,input),
        _ => "操作の種類・対象を確認できません".into(),
    };
    if let Some(target) = target { display["target"] = target.into(); }
    if matches!(source, Source::OpenCode(_)) && let Some(relation) = input.pointer("/belphWorkspace/relation").and_then(Value::as_str) {
        summary.push_str(match relation {
            "inside"=>" · 記載パスは作業フォルダー内",
            "outside"=>" · 作業フォルダー外のパスあり",
            _ => " · 記載パスの位置は未確認",
        });
    }
    let reason = if matches!(source, Source::OpenCode(_)) {
        safe_text(&input["rawInput"]["reason"]).or_else(||safe_text(&input["rawInput"]["description"]))
    } else {
        safe_text(&input["reason"]).or_else(||safe_text(&input["description"]))
    };
    if let Some(reason) = reason.filter(|text| Some(*text)!=target) {
        display["reason"] = reason.into();
        summary.push_str(&format!(" · 申請理由 · {}",truncate_chars(&one_line(reason),48)));
    }
    if matches!(action,"path" | "file" | "read" | "edit" | "delete")
        && let (Some(id),Some(path)) = (task_id,target)
        && let Ok((count,denied)) = core.store.prior_path_decisions(id,path)
        && count > 0 {
        display["prior"] = serde_json::json!({"allowed":count-denied,"denied":denied});
        summary.push_str(&format!("（同じパスで許可{}回・却下{denied}回）",count-denied));
    }
    (summary,display)
}

// 通常のコマンドは既に要約に収まる1行だけ。長いスクリプトや後続の行を
// 履歴から新たに開示しない。作業ツリーを識別する定型の Git 操作だけ例外。
fn history_command(command: &str) -> Option<&str> {
    let body = command.split_once(" -Command '")
        .and_then(|(shell, s)| {
            let shell = shell.to_ascii_lowercase().replace("\\\\", "\\");
            (shell == r#""c:\windows\system32\windowspowershell\v1.0\powershell.exe""#)
                .then(|| s.strip_suffix('\'')).flatten()
        })
        .unwrap_or(command);
    if !command.contains(['\n','\r']) && command.chars().count() <= 80 { return Some(body); }
    if body.replace("\r\n","\n") == "git worktree list\ngit rev-parse --show-toplevel\ngit status --short" {
        return Some(body);
    }
    if !body.chars().all(|c| c.is_alphanumeric() || " -_/.:=".contains(c)) { return None; }
    let args: Vec<_> = body.strip_prefix("git ")?.split(' ').collect();
    let args = match args.as_slice() { ["-C", _, rest @ ..] => rest, other => other };
    let args = match args { ["-c","core.autocrlf=input",rest @ ..] => rest, other => other };
    matches!(args, ["worktree","list"] | ["worktree","add","-b",_,_,_]).then_some(body)
}

/// 履歴に載せる識別用の情報だけを組み立て直す。判断時の原文・差分・再読許可は渡さない。
pub(crate) fn history_input(a: &Approval) -> Option<Value> {
    use serde_json::json;
    let input = &a.input;
    let meta = &input["belphApproval"];
    let source = match (meta["source"].as_str()?, meta["action"].as_str()?) {
        ("codex", "command") if input["additionalPermissions"].is_null() => Source::CodexCommand,
        ("codex", "edit") => Source::CodexChange,
        ("opencode", _) => Source::OpenCode(None),
        ("mcp", _) => Source::Mcp,
        _ => return None,
    };
    let (action, target) = subject(source, &a.tool_name, input);
    let target = target?;
    if meta["action"] != action || meta["target"] != target || target.chars().count() > 4096 {
        return None;
    }
    let mut out = json!({"belphApproval":{"source":meta["source"],"action":action,"target":target}});
    if action == "command" {
        let body = history_command(target)?;
        if matches!(source, Source::OpenCode(_)) {
            out["rawInput"] = json!({"command":target});
        } else {
            out["command"] = target.into();
        }
        if !input["commandActions"].is_null() {
            let [item] = input["commandActions"].as_array()?.as_slice() else { return None };
            if item["type"] != "unknown" || item.as_object()?.len() != 2
                || (item["command"] != target && item["command"] != body) { return None; }
            out["commandActions"] = json!([{"type":"unknown","command":item["command"]}]);
        }
        let acp = matches!(source, Source::OpenCode(_));
        let dir = if acp { &input["belphWorkspace"]["cwd"] } else { &input["cwd"] };
        if !dir.is_null() {
            let cwd = file_name(dir).filter(|s| s.chars().count() <= 1024)?;
            if acp { out["belphWorkspace"] = json!({"cwd":cwd}); }
            else { out["cwd"] = cwd.into(); }
        }
    } else if matches!(source, Source::OpenCode(_)) && matches!(action, "file" | "read" | "path")
        && let Some(intent @ ("read" | "edit" | "write" | "glob" | "grep")) = meta["intent"].as_str() {
        out["belphApproval"]["intent"] = intent.into();
    }
    Some(out)
}

/// Claude Code の承認依頼。外部入力に他のエージェントの識別子があっても解釈を変えない。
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
            None => format!("MCP ツール · {}（対象未確認）", truncate_chars(&one_line(tool_name), 60)),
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
            let h = tokio::spawn(async move { c.approvals.request_rpc(&c, "worker", Some(task.id), "確認", (Source::OpenCode(None),input,None), None).await });
            let pending = wait_pending(&core, 1).await;
            assert!(pending[0].summary.contains("ファイル操作（種類未確認） · books.csv"));
            let display = &pending[0].input["belphApproval"];
            assert_eq!(display["action"],"file");
            assert_eq!(display["target"],"books.csv");
            if round == 0 { assert!(display["prior"].is_null()); }
            else { assert_eq!(display["prior"],json!({"allowed":1,"denied":round-1})); }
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
        assert_eq!(describe(&core,None,Source::OpenCode(None),"確認",&cmd).0, "コマンド · git status（ほか1行）");
    }

    #[test]
    fn opencode_command_requires_matching_directory_patterns_and_locations() {
        let (core, _) = core_with_sink();
        let dir = r"C:\Bookstore\orders";
        let pattern = format!(r"{dir}\*");
        let command = "git status --short";
        let valid = json!({"kind":"other","locations":[{"path":dir}],
            "rawInput":{"command":command,"directories":[dir],"patterns":[pattern]}});
        let show = |v: &Value| describe(&core,None,Source::OpenCode(None),dir,v);
        let (summary,info) = show(&valid);
        assert_eq!(info,json!({"source":"opencode","action":"command","target":command}));
        assert_eq!(summary,"コマンド · git status --short");
        for (pointer,value) in [
            ("/kind",json!("read")), ("/rawInput/command",json!(3)), ("/rawInput/command",json!(" ")),
            ("/rawInput/directories",json!([dir,"other"])), ("/rawInput/directories",json!(dir)),
            ("/rawInput/patterns",json!([r"C:\Bookstore\*"])), ("/rawInput/patterns",json!([])),
            ("/rawInput/patterns",json!([null])), ("/rawInput/patterns",json!([format!(r"{dir}\..\*")])),
            ("/locations",json!([{"path":r"C:\Bookstore\archive"}])), ("/locations",json!([])),
            ("/locations",json!([{"path":dir},{"path":dir}])),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert_eq!(show(&invalid).1,json!({"source":"opencode","action":"other"}),"{invalid}");
        }
    }

    #[tokio::test]
    async fn equal_file_and_parent_paths_are_not_read_grants() {
        let (core, _) = core_with_sink();
        let id = core.store.create_task(NewTask {title:"棚の確認".into(),status:Some(TaskStatus::Running),..Default::default()}).unwrap().id;
        let path = r"C:\Bookstore\orders";
        let call = json!({"kind":"other","status":"pending","locations":[{"path":path}],"rawInput":{"filepath":path,"parentDir":path}});
        for round in 0..2 {
            let c = core.clone();
            let input = call.clone();
            let h = tokio::spawn(async move { c.approvals.request_rpc(&c,"worker",Some(id),path,(Source::OpenCode(None),input,None),None).await });
            let a = wait_pending(&core,1).await.remove(0);
            let info = &a.input["belphApproval"];
            assert_eq!(info["action"],"path");
            assert_eq!(info["target"],path);
            assert!(a.summary.starts_with("パス指定（種類未確認）"));
            assert!(a.input.get("belphRepeatRead").is_none());
            if round==1 { assert_eq!(info["prior"],json!({"allowed":0,"denied":1})); }
            assert!(core.approvals.decide_scoped(&core,&a.id,true,None,true).is_err());
            core.approvals.decide(&core,&a.id,false,None).unwrap();
            assert!(!h.await.unwrap().unwrap().allow);
        }
        assert_eq!(core.store.task_effort().unwrap()[0].repeated_paths,1);
        let mut wrong = call;
        wrong["locations"][0]["path"] = json!(r"C:\Bookstore");
        assert_eq!(subject(Source::OpenCode(None),path,&wrong),("other",None));
        let relative = json!({"kind":"other","locations":[{"path":"orders"}],"rawInput":{"filepath":"orders","parentDir":"orders"}});
        assert_eq!(subject(Source::OpenCode(None),"orders",&relative),("other",None));
    }

    #[test]
    fn approval_summary_prefers_actual_targets_and_preserves_ambiguity() {
        let (core, _) = core_with_sink();
        let show = |v: &Value| describe(&core,None,Source::OpenCode(None),"棚の読み取り",v);
        let mut file = json!({"kind":"other","title":"棚の読み取り",
            "rawInput":{"filepath":"shop/orders.csv","parentDir":"shop"},
            "locations":[{"path":"shop"}],"belphWorkspace":{"relation":"outside"}});
        let (summary,info) = show(&file);
        assert_eq!(info,json!({"source":"opencode","action":"file","target":"shop/orders.csv"}));
        assert_eq!(summary,"ファイル操作（種類未確認） · shop/orders.csv · 作業フォルダー外のパスあり");
        file["belphRepeatRead"] = json!("shop/orders.csv");
        assert_eq!(show(&file).1["action"],"read");
        file["locations"] = json!([{"path":"shop/prices.csv"}]);
        assert!(show(&file).1["target"].is_null());
        file["locations"] = json!([]);
        file["rawInput"]["parentDir"] = json!("other");
        assert!(show(&file).1["target"].is_null());
        file["rawInput"]["command"] = json!("pwd");
        assert_eq!(show(&file).1["action"],"other");
        let changes = json!({"file_path":"a", "changes":[{"path":"a"},{"path":"b"}]});
        let (summary,info) = describe(&core,None,Source::CodexChange,"Edit",&changes);
        assert!(info["target"].is_null() && summary.contains("2件"));
        let suspicious = json!({"rawInput":{"filepath":"shop/\u{202e}book.txt"}});
        assert!(show(&suspicious).1["target"].is_null());
        let path = format!("shop/{}/orders.csv","棚".repeat(120));
        let (summary,info) = show(&json!({"rawInput":{"filepath":path}}));
        assert_eq!(info["target"],path);
        assert!(summary.contains('…') && summary.ends_with("orders.csv"));
    }

    #[tokio::test]
    async fn opencode_intent_comes_from_the_rpc_and_stays_separate_from_authorization() {
        use OpenCodeIntent::*;
        let (core, _) = core_with_sink();
        let id = core.store.create_task(NewTask { title:"蔵書".into(), ..Default::default() }).unwrap().id;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("books.txt");
        for (intent, action, label, prior) in [
            (Some(Edit), "file","編集のためのアクセス",0),
            (Some(Write),"file","書き込みのためのアクセス",1),
            (None,"file","ファイル操作（種類未確認）",2),
            (Some(Glob),"path","ファイル名の検索",0),
            (Some(Grep),"path","ファイル内容の検索",1),
            (Some(Read),"path","読み取り",2),
        ] {
            let path = if action == "file" { file.as_path() } else { dir.path() };
            let input = json!({"kind":"other","title":dir.path(),"status":"pending","toolCallId":"a",
                "locations":[{"path":path}],"rawInput":{"filepath":path,"parentDir":dir.path()},
                "belphApproval":{"action":"read","intent":"read","target":"forged"}});
            let c = core.clone();
            let h = tokio::spawn(async move { c.approvals.request_rpc(&c,"worker",Some(id),"確認",
                (Source::OpenCode(intent),input,None),None).await });
            let a = wait_pending(&core,1).await.remove(0);
            let display = &a.input["belphApproval"];
            assert_eq!(display["action"],action);
            assert_eq!(display["target"],json!(path));
            assert_eq!(display.get("intent").cloned(),intent.map(|value| json!(value)));
            assert!(a.summary.starts_with(&format!("{label} · ")));
            assert!(a.input.get("belphRepeatRead").is_none());
            if prior > 0 { assert_eq!(display["prior"],json!({"allowed":prior,"denied":0})); }
            assert!(core.approvals.decide_scoped(&core,&a.id,true,None,true).is_err());
            core.approvals.decide(&core,&a.id,true,None).unwrap();
            assert!(h.await.unwrap().unwrap().allow);
            assert_eq!(core.store.get_approval(&a.id).unwrap().unwrap().summary,a.summary);
        }
    }

    #[tokio::test]
    async fn untrusted_inputs_cannot_supply_approval_context_or_borrow_another_path_history() {
        let (core, _) = core_with_sink();
        let id = core.store.create_task(NewTask {title:"注文の確認".into(),..Default::default()}).unwrap().id;
        let malicious = json!({"toolCallId":"item","rawInput":{"filepath":"orders.csv"},
            "belphWorkspace":{"cwd":"shop","relation":"inside"},"belphRepeatRead":"orders.csv",
            "belphApproval":{"source":"opencode","action":"read","target":"books.csv","prior":{"allowed":9,"denied":0}}});
        let c = core.clone();
        let mut codex = malicious.clone();
        let h = tokio::spawn(async move { c.approvals.request(&c,"worker",Some(id),"確認",malicious,None).await });
        let a = wait_pending(&core,1).await.remove(0);
        assert_eq!(a.input["belphApproval"],json!({"source":"mcp","action":"other"}));
        assert!(a.input.get("belphWorkspace").is_none() && a.input.get("belphRepeatRead").is_none());
        assert!(core.approvals.decide_scoped(&core,&a.id,true,None,true).is_err());
        core.approvals.decide(&core,&a.id,false,None).unwrap();
        assert!(!h.await.unwrap().unwrap().allow);
        assert_eq!(core.store.prior_path_decisions(id,"orders.csv").unwrap(),(0,0));

        let c = core.clone();
        let reason = format!("出荷数を照合するため\n{}","補足".repeat(100));
        codex["reason"] = json!(reason);
        codex["command"] = json!("git status\ngit diff");
        let h = tokio::spawn(async move { c.approvals.request_rpc(&c,"worker",Some(id),"Bash",
            (Source::CodexCommand,codex,None),None).await });
        let a = wait_pending(&core,1).await.remove(0);
        assert_eq!(a.input["belphApproval"],json!({"source":"codex","action":"command","target":"git status\ngit diff","reason":reason}));
        assert!(a.input.get("belphWorkspace").is_none() && a.input.get("belphRepeatRead").is_none());
        assert!(a.summary.contains("git status（ほか1行）") && a.summary.contains("出荷数を照合"));
        assert!(!a.summary.contains('\n') && a.summary.chars().count()<120);
        assert!(core.approvals.decide_scoped(&core,&a.id,true,None,true).is_err());
        core.approvals.decide(&core,&a.id,false,None).unwrap();
        assert!(!h.await.unwrap().unwrap().allow);
    }

    #[tokio::test]
    async fn planned_access_is_display_only_and_an_intervening_request_consumes_it() {
        use OpenCodeIntent::*;
        let (core, _) = core_with_sink();
        let id = core.store.create_task(NewTask { title:"蔵書".into(),status:Some(TaskStatus::Running),..Default::default() }).unwrap().id;
        let control = crate::runner::RunControl::new();
        let generation = control.generation();
        let run = core.runs.try_register_task(id,control).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("shop");
        let book = dir.path().join("books.txt");
        let reason = "初版の登録内容を記録するため";
        let plan = || {
            let next = PlannedAccess::from_report(json!({"path":book,"operation":"write","reason":reason})).unwrap();
            core.runs.replace_planned_access(id,generation,Some(next));
        };
        let call = |path:&std::path::Path| json!({"toolCallId":"books","title":dir.path(),"kind":"other","status":"pending",
            "rawInput":{"filepath":path,"parentDir":dir.path()},"locations":[{"path":path},{"path":dir.path()}]});
        let take = |intent, input:&Value| take_planned_reason(&core,id,generation,intent,input,&cwd);
        let matching = call(&book);
        for (intent, input) in [
            (Some(Write),call(&dir.path().join("Books.txt"))),
            (Some(Write),call(&dir.path().join("orders.txt"))),
            (Some(Edit),matching.clone()), (Some(Read),matching.clone()), (None,matching.clone()),
            (Some(Write),json!({"kind":"other","rawInput":{"command":"pwd"}})),
        ] {
            plan();
            assert!(take(intent,&input).is_none());
            assert!(take(Some(Write),&matching).is_none());
        }
        plan();
        assert!(take_planned_reason(&core,id,generation,Some(Write),&matching,dir.path()).is_none());
        assert!(take(Some(Write),&matching).is_none());
        plan();
        core.store.update_task(id,TaskPatch {status:Some(TaskStatus::Blocked),..Default::default()}).unwrap();
        assert!(take(Some(Write),&matching).is_none());
        core.store.update_task(id,TaskPatch {status:Some(TaskStatus::Running),..Default::default()}).unwrap();
        assert!(take(Some(Write),&matching).is_none());
        plan();
        for first in [true, false] {
            let planned = take(Some(Write),&matching);
            let mut input = matching.clone();
            input["belphWorkspace"] = json!({"cwd":cwd,"relation":"outside"});
            input["belphApproval"] = json!({"plannedReason":"偽の理由"});
            let c = core.clone();
            let h = tokio::spawn(async move { c.approvals.request_rpc(&c,"worker",Some(id),"確認",
                (Source::OpenCode(Some(Write)),input,planned),Some(generation)).await });
            let a = wait_pending(&core,1).await.remove(0);
            let display = &a.input["belphApproval"];
            assert_eq!(display["plannedReason"].as_str(), first.then_some(reason));
            assert!(display["reason"].is_null() && !a.summary.contains(reason));
            assert!(a.input.get("belphRepeatRead").is_none());
            assert!(core.approvals.decide_scoped(&core,&a.id,true,None,true).is_err());
            core.approvals.decide(&core,&a.id,false,None).unwrap();
            assert!(!h.await.unwrap().unwrap().allow);
        }
        core.runs.unregister_task(id,run);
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
    async fn approval_history_uses_request_ids_even_for_identical_text_and_reverse_decisions() -> Result<()> {
        let (core, _) = core_with_sink();
        let id = core.store.create_task(NewTask { title: "書店の注文処理".into(), ..Default::default() })?.id;
        core.store.update_task(id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() })?;
        let request = |branch: &str| {
            let c = core.clone();
            let command = format!("git worktree add -b {branch} /shop/{branch} main");
            let input = json!({
                "command":format!(r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -Command '{command}'"#),
                "cwd":"/shop", "commandActions":[{"type":"unknown","command":command}],
                "threadId":"books","itemId":branch,"attachment":"履歴には不要な資料"
            });
            tokio::spawn(async move {
                c.approvals.request_rpc(&c,"worker",Some(id),"Bash",(Source::CodexCommand,input,None),None).await
            })
        };
        let one = request("orders");
        let first = wait_pending(&core, 1).await.remove(0);
        let two = request("stock");
        let second = wait_pending(&core, 2).await.into_iter().find(|a|a.id!=first.id).unwrap();
        assert_eq!(first.summary,second.summary);
        core.approvals.decide(&core,&second.id,false,Some("在庫の作業は不要".into()))?;
        assert!(!two.await??.allow);
        assert!(core.store.waiting_for_approval(id)?);
        core.approvals.decide(&core,&first.id,true,None)?;
        assert!(one.await??.allow);
        assert!(core.approvals.decide(&core,&first.id,true,None).is_err());
        let events = core.store.display_events(id,100)?;
        let rows: Vec<_> = events.iter().filter(|e|e.kind=="approval").collect();
        assert_eq!(rows.len(),4);
        for (row, (request, decision, status)) in rows.iter().zip([
            (&first,false,ApprovalStatus::Allowed), (&second,false,ApprovalStatus::Denied),
            (&second,true,ApprovalStatus::Denied), (&first,true,ApprovalStatus::Allowed)
        ]) {
            let a = row.approval.as_ref().unwrap();
            assert_eq!((a.id.as_str(),a.task_id,a.status),(request.id.as_str(),Some(id),status));
            assert_eq!(row.approval_decision, Some(decision));
            assert_eq!(json!(row)["approvalDecision"],decision);
            assert_eq!(a.input,json!({
                "belphApproval":request.input["belphApproval"], "cwd":"/shop",
                "command":request.input["command"],"commandActions":request.input["commandActions"]
            }));
            if decision { assert_eq!(a.decided_at.as_ref(),Some(&row.at)); }
        }
        assert_eq!(rows[2].text,"却下: 在庫の作業は不要");
        assert_eq!(rows[3].text,"許可");
        let feedback = events.iter().find(|e| e.is_approval_feedback).unwrap();
        assert!(feedback.approval.is_none() && feedback.approval_decision.is_none());
        assert!(!json!(events).to_string().contains("履歴には不要な資料"));
        let effort = core.store.task_effort()?.remove(0);
        assert_eq!((effort.decisions, effort.replies), (2,0));
        Ok(())
    }

    #[tokio::test]
    async fn quiet_worker_only_restarts_the_clock_after_its_last_approval() {
        let (core, _) = core_with_sink();
        let t = core.store.create_task(NewTask { title:"在庫の照合".into(), ..Default::default() }).unwrap();
        let running = core.store.update_task(t.id, TaskPatch { status:Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let control = crate::runner::RunControl::new();
        core.runs.try_register_task(t.id,control.clone()).unwrap();
        let now = || chrono::Local::now().fixed_offset();
        let at = now() - chrono::Duration::minutes(12);
        control.worker_activity(at);
        assert!(control.mark_quiet_if_due(now()));
        let quiet = || core.board_cards().unwrap()[0].quiet_since.clone();
        assert_eq!(quiet(),Some(at.to_rfc3339()));

        let a = spawn_request(&core,Some(t.id),"cat books.csv");
        let first = wait_pending(&core,1).await.remove(0);
        let b = spawn_request(&core,Some(t.id),"cat orders.csv");
        wait_pending(&core,2).await;
        assert!(quiet().is_none());
        core.approvals.decide(&core,&first.id,true,None).unwrap();
        assert!(a.await.unwrap().unwrap().allow);
        let last = wait_pending(&core,1).await.remove(0);
        assert!(quiet().is_none());
        assert_eq!(core.runs.quiet_since(&running), Some(at.to_rfc3339()));

        let before_resume = now();
        core.approvals.decide(&core,&last.id,false,None).unwrap();
        assert!(!b.await.unwrap().unwrap().allow);
        assert!(quiet().is_none());
        assert!(!control.mark_quiet_if_due(before_resume + chrono::Duration::minutes(9)));
        assert!(control.mark_quiet_if_due(now() + chrono::Duration::minutes(10)));
        let since = chrono::DateTime::parse_from_rfc3339(&quiet().unwrap()).unwrap();
        assert!(since >= before_resume && since <= now());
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
                c.approvals.request_rpc(&c, "worker", Some(id), "Bash", (Source::CodexCommand,json!({"command":"pwd"}),None), Some(control.generation())).await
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
            c.approvals.request_rpc(&c, "worker", Some(t.id), "Bash", (Source::CodexCommand,json!({"command":"git push"}),None), None).await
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
        assert_eq!(s, "MCP ツール · Task（対象未確認）");
    }
}

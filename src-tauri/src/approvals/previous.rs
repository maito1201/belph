//! 直前の本人判断だけを、次に同じ記載パスを確認する画面に添える。
//! 申請時のメモリだけで照合し、許可判定やツールの成功判定には使わない。
use super::{ApprovalBroker, OpenCodeIntent, Source, Waiter, external_path_fields, file_name, literal_path, safe_text};
use crate::models::Approval;
use crate::state::Core;
use anyhow::Result;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct FileDecisions {
    files: HashMap<String, Entry>,
}

struct Entry {
    id: String,
    cwd: String,
    display: Value,
}

/// 申請自体の title や rawInput は操作の証明にならない。先行通知と照合した
/// 種別、Belph が付けた実行場所、構造化表示の単一の対象が一致した時だけ扱う。
fn target(a: &Approval, source: Source) -> Option<(&str, &str, Value)> {
    use OpenCodeIntent::{Edit, Read, Write};
    let Source::OpenCode(Some(intent @ (Read | Edit | Write))) = source else {
        return None;
    };
    let input = &a.input;
    let meta = &input["belphApproval"];
    let workspace = &input["belphWorkspace"];
    let cwd = file_name(&workspace["cwd"])?;
    let (path, false) = external_path_fields(input)? else {
        return None;
    };
    let relation = if Path::new(path).starts_with(cwd) { "inside" } else { "outside" };
    if !literal_path(cwd) || !Path::new(cwd).is_absolute() || cwd.len() > 4096 || path.len() > 4096
        || workspace["relation"] != relation
        || meta["source"] != "opencode" || meta["target"] != path || meta["intent"] != json!(intent)
        || !(meta["action"] == "file" || intent == Read && meta["action"] == "read")
    {
        return None;
    }
    let mut display = json!({"action":meta["action"], "intent":intent});
    if matches!(intent, Edit | Write) && workspace["relation"] == "outside"
        && let Some(reason) = safe_text(&meta["plannedReason"]) {
        display["plannedReason"] = reason.into();
    }
    Some((path, cwd, display))
}

pub(super) fn begin(core: &Core, a: &Approval, source: Source, generation: Option<Uuid>, waiters: &HashMap<String, Waiter>) -> Option<Value> {
    if a.requester != "worker" {
        return None;
    }
    let decisions = core.runs.file_decisions(a.task_id?, generation?)?;
    let mut state = decisions.lock().unwrap();
    let Some((path, cwd, display)) = target(a, source) else {
        // 不確かな対象を飛ばして古い説明を直前の判断として表示しない。
        state.files.clear();
        return None;
    };
    let prior = state.files.remove(path);
    // 未判断の同じ対象がある場合、どちらの結果も比較用には採用しない。
    if waiters.values().any(|item| item.generation == generation && item.target.as_deref() == Some(path)) {
        return None;
    }
    if state.files.len() >= 256 {
        state.files.clear();
    }
    state.files.insert(path.into(), Entry { id: a.id.clone(), cwd: cwd.into(), display });
    prior.filter(|item| item.cwd == cwd && item.display.get("decision").is_some())
        .map(|item| item.display)
}

/// 本人判断の保存に成功した後、別の申請に入れ替わる前に呼ぶ。
pub(super) fn record(core: &Core, a: &Approval, generation: Option<Uuid>, allow: bool, message: Option<&str>) {
    let (Some(task), Some(generation), Some(path)) =
        (a.task_id, generation, a.input.pointer("/belphApproval/target").and_then(Value::as_str))
    else { return };
    let Some(decisions) = core.runs.file_decisions(task, generation) else { return };
    let mut state = decisions.lock().unwrap();
    let Some(entry) = state.files.get_mut(path) else { return };
    if entry.id != a.id {
        // 同じ対象の複数の確認が重なり、申請順と判断順が入れ替わり得る。
        state.files.remove(path);
        return;
    }
    entry.display["decision"] = if allow { "allow" } else { "deny" }.into();
    if !allow && let Some(text) = message.filter(|s| s.chars().count() <= 4000)
        && safe_text(&json!(text)).is_some()
    {
        entry.display["feedback"] = text.into();
    }
}

#[cfg(test)]
mod tests;

impl ApprovalBroker {
    /// 初回取得と更新通知の共通経路。前回の申告・本人の指示を新しい申請の
    /// 永続データや履歴に複製せず、承認を待っている間だけ表示する。
    pub(crate) fn pending(&self, core: &Core) -> Result<Vec<Approval>> {
        let waiters = self.waiters.lock().unwrap();
        let mut pending = core.store.pending_approvals()?;
        for a in &mut pending {
            let Some(meta) = a.input.get_mut("belphApproval").and_then(Value::as_object_mut) else {
                continue;
            };
            meta.remove("previous");
            if let Some(waiter) = waiters.get(&a.id)
                && let (Some(task), Some(generation), Some(previous)) =
                    (a.task_id, waiter.generation, &waiter.previous)
                && core.runs.accepts_worker(task, generation)
            {
                meta.insert("previous".into(), previous.clone());
            }
        }
        Ok(pending)
    }
}

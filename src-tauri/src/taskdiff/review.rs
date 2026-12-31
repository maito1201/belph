//! 行コメントは原文を保存・転送せず、同じチケットの同じ差分にある位置だけを検証する。
use super::{compute_diff, snapshot_tree};
use crate::{
    models::{DiffState, TaskDiff},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiffReview {
    version: String,
    lines: Vec<ReviewLine>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReviewLine {
    path: String,
    old_path: Option<String>,
    kind: Side,
    line: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Add,
    Del,
}

const CHANGED: &str =
    "差分が変わったため送信していません。差分を再読み込みし、対象行を確認してください";
const UNAVAILABLE: &str = "差分を確認できないため送信していません。差分を再読み込みしてください";

// 読み直し時刻や実行役の進捗が変わっても、作業場所と比較した二つのツリーが同じなら同じ版。
pub(super) fn version(diff: &TaskDiff, base: &str, after: &str) -> Option<String> {
    if !diff.live
        || diff.shared_worktree
        || diff.truncated
        || diff.state != DiffState::Ready
        || diff.captured_at.is_none()
        || !diff.files.iter().any(|file| !file.hunks.is_empty())
    {
        return None;
    }
    let root = diff.repo_root.as_deref()?;
    let hash = Sha256::digest(format!("{}\0{root}\0{base}\0{after}", diff.task_id));
    Some(format!("{hash:x}"))
}

impl DiffReview {
    pub(crate) fn verify(&self, store: &Store, id: i64) -> Result<()> {
        ensure!(
            self.version.len() == 64 && (1..=4000).contains(&self.lines.len()),
            CHANGED
        );
        // 再照合中に実行が終了しても、保存済みの終了スナップショットを上書きしない。
        let row = store.get_task_diff_row(id)?.context(UNAVAILABLE)?;
        let root = Path::new(row.repo_root.as_deref().context(UNAVAILABLE)?);
        let base = row.base_tree.as_deref().context(UNAVAILABLE)?;
        let dedicated = store.ticket_checkout(id)?.is_some();
        crate::ticket_workspace::validate_diff(store, id, root).context(UNAVAILABLE)?;
        let after = snapshot_tree(&store.git_config(), root, dedicated).context(UNAVAILABLE)?;
        let diff = compute_diff(store, id, root, base, &after, true, row.captured_at)
            .context(UNAVAILABLE)?;
        ensure!(
            version(&diff, base, &after).as_ref() == Some(&self.version),
            CHANGED
        );

        let mut requested = HashSet::new();
        for item in &self.lines {
            ensure!(
                item.line > 0
                    && requested.insert((
                        item.path.as_str(),
                        item.old_path.as_deref(),
                        item.kind,
                        item.line
                    )),
                CHANGED
            );
        }
        for file in diff.files.iter().filter(|file| !file.binary) {
            for line in file.hunks.iter().flat_map(|h| &h.lines) {
                let (side, n) = match (line.kind.as_str(), line.old_line, line.new_line) {
                    ("add", _, Some(n)) => (Side::Add, n),
                    ("del", Some(n), _) => (Side::Del, n),
                    _ => continue,
                };
                requested.remove(&(file.path.as_str(), file.old_path.as_deref(), side, n));
            }
        }
        ensure!(requested.is_empty(), CHANGED);
        Ok(())
    }
}

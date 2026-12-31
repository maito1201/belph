//! 仕事（タスク）ごとのコード差分。
//! 着手時の作業ツリーを git のツリーとして控え、実行中の今の作業ツリー（または実行終了時のツリー）との差を返す。
//! 出来上がった差分は SQLite に保存するので、ブランチを切り替えた後やアプリ再起動後も確認できる。

use crate::env::{ClaudeEnv, Quiet};
use crate::models::*;
use crate::state::Core;
use crate::store::{now_rfc3339, Store, TaskDiffRow};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod review;
pub(crate) use review::DiffReview;

/// 差分をそのまま表示するファイル数の上限。超えたらファイル一覧と行数だけにする
const MAX_DIFF_FILES: usize = 200;
/// 差分をそのまま表示する行数（追加＋削除）の上限
const MAX_DIFF_LINES: u64 = 20_000;
/// 差分の本文の大きさの上限（バイト）
const MAX_PATCH_BYTES: usize = 1_500_000;

/// git の実行ファイルと子に渡す PATH
#[derive(Debug, Clone)]
pub struct GitConfig {
    pub program: PathBuf,
    pub path_env: Option<String>,
    pub home: Option<PathBuf>,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self { program: PathBuf::from("git"), path_env: None, home: None }
    }
}

impl GitConfig {
    /// claude と同じく、ログインシェルから取った PATH から git を探す。
    /// 見つからなければ、アプリを起動した時の PATH も見る（テストではこちらの PATH に git がある）
    pub fn from_env(env: &ClaudeEnv) -> Self {
        let name = format!("git{}", std::env::consts::EXE_SUFFIX);
        let system_path = std::env::var("PATH").ok().filter(|p| !p.is_empty());
        for path in [Some(env.path_var.clone()), system_path.clone()].into_iter().flatten() {
            if let Some(program) = find_in_path(&path, &name) {
                return Self { program, path_env: Some(path), home: Some(env.home.clone()) };
            }
        }
        Self { program: PathBuf::from(name), path_env: system_path, home: Some(env.home.clone()) }
    }
}

fn find_in_path(path: &str, name: &str) -> Option<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    path.split(sep).filter(|d| !d.is_empty()).map(|d| Path::new(d).join(name)).find(|p| p.is_file())
}

/// 一時インデックス。リポジトリのインデックスには触らない。終わったら片付ける
struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("belph-diff-{}.index", uuid::Uuid::new_v4()));
        Self { path }
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut lock = OsString::from(self.path.as_os_str());
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

enum GitSpawnError {
    Missing,
    Other(String),
}

fn run_git(cfg: &GitConfig, dir: &Path, args: &[&str], index: Option<&Path>) -> std::result::Result<Output, GitSpawnError> {
    let mut cmd = Command::new(&cfg.program);
    cmd.arg("-C").arg(dir);
    for arg in args {
        cmd.arg(arg);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 外から git の向き先を変える環境変数を持ち込まない
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .quiet();
    if let Some(path) = &cfg.path_env {
        cmd.env("PATH", path);
    }
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            GitSpawnError::Missing
        } else {
            GitSpawnError::Other(e.to_string())
        }
    })
}

fn clip_for_message(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 300 {
        format!("{}…", s.chars().take(300).collect::<String>())
    } else {
        s.to_string()
    }
}

fn git_stdout(cfg: &GitConfig, dir: &Path, args: &[&str], index: Option<&Path>) -> Result<Vec<u8>> {
    match run_git(cfg, dir, args, index) {
        Err(GitSpawnError::Missing) => Err(anyhow!("git コマンドが見つかりません。Git をインストールしてください")),
        Err(GitSpawnError::Other(e)) => Err(anyhow!("git を起動できませんでした: {e}")),
        Ok(out) if !out.status.success() => {
            let err = clip_for_message(&String::from_utf8_lossy(&out.stderr));
            Err(anyhow!(if err.is_empty() { "git の実行に失敗しました".to_string() } else { format!("git の実行に失敗しました: {err}") }))
        }
        Ok(out) => Ok(out.stdout),
    }
}

enum RepoRoot {
    Found(PathBuf),
    NotGit,
    Error(String),
}

fn repo_root(cfg: &GitConfig, cwd: &Path) -> RepoRoot {
    match run_git(cfg, cwd, &["rev-parse", "--show-toplevel"], None) {
        Err(GitSpawnError::Missing) => RepoRoot::Error("git コマンドが見つかりません。Git をインストールしてください。".into()),
        Err(GitSpawnError::Other(e)) => RepoRoot::Error(format!("git を起動できませんでした: {e}")),
        Ok(out) if !out.status.success() => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() || err.to_ascii_lowercase().contains("not a git repository") {
                RepoRoot::NotGit
            } else {
                RepoRoot::Error(format!("Git のリポジトリを確認できませんでした: {}", clip_for_message(&err)))
            }
        }
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            let line = text.lines().next().unwrap_or("").trim();
            if line.is_empty() {
                RepoRoot::NotGit
            } else {
                RepoRoot::Found(PathBuf::from(line))
            }
        }
    }
}

/// 作業ツリー全体を、リポジトリのインデックスに触らず git のツリーにする
fn snapshot_tree(cfg: &GitConfig, root: &Path, dedicated: bool) -> Result<String> {
    let index = TempIndex::new();
    let options = if dedicated { crate::ticket_git::snapshot_options(cfg, root)? } else { Vec::new() };
    let cmd = |args: &[&str]| {
        let mut command: Vec<_> = options.iter().flat_map(|v| ["-c", v.as_str()]).collect();
        command.extend_from_slice(args);
        git_stdout(cfg, root, &command, Some(&index.path))
    };
    if dedicated || cmd(&["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok() {
        cmd(&["read-tree", "HEAD"])?;
    } else {
        cmd(&["read-tree", "--empty"])?;
    }
    cmd(&["add", "-A"])?;
    let out = cmd(&["write-tree"])?;
    let tree = String::from_utf8_lossy(&out).trim().to_string();
    if tree.is_empty() {
        return Err(anyhow!("作業ツリーの記録（write-tree）が空でした"));
    }
    Ok(tree)
}

struct RawEntry {
    old_path: String,
    new_path: String,
    status: DiffStatus,
}

struct Stat {
    additions: Option<u64>,
    deletions: Option<u64>,
}

fn parse_raw(bytes: &[u8]) -> Vec<RawEntry> {
    let mut out = Vec::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(header) = parts.next() {
        if header.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(header);
        let code = text.rsplit(' ').next().unwrap_or("");
        let letter = code.chars().next().unwrap_or('?');
        let Some(first) = parts.next() else { break };
        let first = String::from_utf8_lossy(first).into_owned();
        match letter {
            'R' | 'C' => {
                let Some(second) = parts.next() else { break };
                let second = String::from_utf8_lossy(second).into_owned();
                let status = if letter == 'R' { DiffStatus::Renamed } else { DiffStatus::Copied };
                out.push(RawEntry { old_path: first, new_path: second, status });
            }
            _ => {
                let status = match letter {
                    'A' => DiffStatus::Added,
                    'D' => DiffStatus::Deleted,
                    'M' => DiffStatus::Modified,
                    'T' => DiffStatus::TypeChanged,
                    _ => DiffStatus::Unknown,
                };
                out.push(RawEntry { old_path: first.clone(), new_path: first, status });
            }
        }
    }
    out
}

fn parse_numstat(bytes: &[u8]) -> HashMap<(String, String), Stat> {
    let parse_num = |v: &[u8]| {
        if v == b"-" {
            None
        } else {
            std::str::from_utf8(v).ok().and_then(|s| s.parse::<u64>().ok())
        }
    };
    let mut map = HashMap::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(token) = parts.next() {
        if token.is_empty() {
            continue;
        }
        let mut cols = token.splitn(3, |b| *b == b'\t');
        let add = cols.next().unwrap_or_default();
        let del = cols.next().unwrap_or_default();
        let third = cols.next().unwrap_or_default();
        let stat = Stat { additions: parse_num(add), deletions: parse_num(del) };
        if third.is_empty() {
            let Some(old) = parts.next() else { break };
            let Some(new) = parts.next() else { break };
            map.insert((String::from_utf8_lossy(old).into_owned(), String::from_utf8_lossy(new).into_owned()), stat);
        } else {
            let path = String::from_utf8_lossy(third).into_owned();
            map.insert((path.clone(), path), stat);
        }
    }
    map
}

fn parse_range(s: &str) -> Option<(u32, u32)> {
    match s.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}

fn parse_hunk_header(line: &str) -> Option<(DiffHunk, u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let ranges = &rest[..end];
    let mut parts = ranges.split(' ');
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let (old_start, old_lines) = parse_range(old)?;
    let (new_start, new_lines) = parse_range(new)?;
    Some((
        DiffHunk { header: String::new(), old_start, old_lines, new_start, new_lines, lines: Vec::new() },
        old_start,
        new_start,
    ))
}

fn parse_patch(text: &str) -> Vec<Vec<DiffHunk>> {
    let mut sections: Vec<Vec<DiffHunk>> = Vec::new();
    let mut current: Option<Vec<DiffHunk>> = None;
    let mut open: Option<(DiffHunk, u32, u32)> = None;
    let flush_hunk = |open: &mut Option<(DiffHunk, u32, u32)>, current: &mut Option<Vec<DiffHunk>>| {
        if let Some((hunk, _, _)) = open.take()
            && let Some(list) = current.as_mut()
        {
            list.push(hunk);
        }
    };
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("diff --git ") {
            flush_hunk(&mut open, &mut current);
            if let Some(list) = current.take() {
                sections.push(list);
            }
            current = Some(Vec::new());
            continue;
        }
        if line.starts_with("@@ ") {
            flush_hunk(&mut open, &mut current);
            if let Some((mut hunk, old_start, new_start)) = parse_hunk_header(line) {
                hunk.header = line.to_string();
                open = Some((hunk, old_start, new_start));
            }
            continue;
        }
        let Some((hunk, next_old, next_new)) = open.as_mut() else { continue };
        if line.is_empty() {
            continue;
        }
        let mut chars = line.chars();
        let prefix = chars.next().unwrap_or(' ');
        let rest = chars.as_str();
        match prefix {
            '+' => {
                hunk.lines.push(DiffLine { kind: "add".into(), old_line: None, new_line: Some(*next_new), text: rest.to_string() });
                *next_new = next_new.saturating_add(1);
            }
            '-' => {
                hunk.lines.push(DiffLine { kind: "del".into(), old_line: Some(*next_old), new_line: None, text: rest.to_string() });
                *next_old = next_old.saturating_add(1);
            }
            ' ' => {
                hunk.lines.push(DiffLine {
                    kind: "context".into(),
                    old_line: Some(*next_old),
                    new_line: Some(*next_new),
                    text: rest.to_string(),
                });
                *next_old = next_old.saturating_add(1);
                *next_new = next_new.saturating_add(1);
            }
            '\\' => {
                hunk.lines.push(DiffLine { kind: "meta".into(), old_line: None, new_line: None, text: "末尾に改行がありません".into() });
            }
            _ => {}
        }
    }
    flush_hunk(&mut open, &mut current);
    if let Some(list) = current.take() {
        sections.push(list);
    }
    sections
}

fn compute_diff(store: &Store, task_id: i64, root: &Path, base: &str, after: &str, live: bool, captured_at: Option<String>) -> Result<TaskDiff> {
    // ここから先は記録済みのツリー同士の比較。比較中に着手した別の仕事は含めない。
    let updated_at = now_rfc3339();
    let cfg = store.git_config();
    let mut raw_args = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--find-renames",
        "--ignore-submodules=none",
        "--raw",
        "-z",
        base,
        after,
    ];
    let raw = git_stdout(&cfg, root, &raw_args, None)?;
    raw_args.retain(|a| !matches!(*a, "--raw" | "-z"));
    raw_args.splice(raw_args.len() - 2..raw_args.len() - 2, ["--numstat", "-z"]);
    let numstat = git_stdout(&cfg, root, &raw_args, None)?;

    let entries = parse_raw(&raw);
    let stats = parse_numstat(&numstat);
    let mut files: Vec<DiffFile> = entries
        .iter()
        .map(|entry| {
            let stat = stats.get(&(entry.old_path.clone(), entry.new_path.clone()));
            let (additions, deletions, binary) = match stat {
                Some(s) => (s.additions.unwrap_or(0), s.deletions.unwrap_or(0), s.additions.is_none() || s.deletions.is_none()),
                None => (0, 0, false),
            };
            DiffFile {
                path: entry.new_path.clone(),
                old_path: matches!(entry.status, DiffStatus::Renamed | DiffStatus::Copied).then(|| entry.old_path.clone()),
                status: entry.status,
                binary,
                additions,
                deletions,
                hunks: Vec::new(),
            }
        })
        .collect();

    let changed_lines: u64 = files.iter().map(|f| f.additions + f.deletions).sum();
    let mut truncated = files.len() > MAX_DIFF_FILES || changed_lines > MAX_DIFF_LINES;
    if !truncated && !files.is_empty() {
        let mut patch_args = raw_args.clone();
        patch_args.retain(|a| !matches!(*a, "--numstat" | "-z"));
        patch_args.splice(patch_args.len() - 2..patch_args.len() - 2, ["--unified=3"]);
        let patch = git_stdout(&cfg, root, &patch_args, None)?;
        if patch.len() > MAX_PATCH_BYTES {
            truncated = true;
        } else {
            let text = String::from_utf8_lossy(&patch);
            let sections = parse_patch(&text);
            if sections.len() == files.len() {
                for (file, hunks) in files.iter_mut().zip(sections) {
                    if !file.binary {
                        file.hunks = hunks;
                    }
                }
            } else {
                log::warn!("#{task_id}: 変更ファイル {} 件と差分のまとまり {} 件が一致しません", files.len(), sections.len());
            }
            for file in &mut files {
                let key = (file.old_path.clone().unwrap_or_else(|| file.path.clone()), file.path.clone());
                if !file.binary && !stats.contains_key(&key) {
                    file.additions = file.hunks.iter().flat_map(|h| h.lines.iter()).filter(|l| l.kind == "add").count() as u64;
                    file.deletions = file.hunks.iter().flat_map(|h| h.lines.iter()).filter(|l| l.kind == "del").count() as u64;
                }
            }
        }
    }

    let additions: u64 = files.iter().map(|f| f.additions).sum();
    let deletions: u64 = files.iter().map(|f| f.deletions).sum();
    let (state, message) = if files.is_empty() {
        let message = if live { "まだ変更はありません。" } else { "変更されたファイルはありません。" };
        (DiffState::Empty, Some(message.to_string()))
    } else {
        (DiffState::Ready, None)
    };
    let mut diff = TaskDiff {
        task_id,
        state,
        message,
        repo_root: Some(root.to_string_lossy().into_owned()),
        review_version: None,
        live,
        shared_worktree: false,
        truncated,
        files,
        additions,
        deletions,
        captured_at,
        updated_at: Some(updated_at),
    };
    diff.shared_worktree = store.has_worktree_overlap(&diff)?;
    Ok(diff)
}

fn status_row(task_id: i64, existing: Option<&TaskDiffRow>, state: DiffState, message: impl Into<String>, now: &str) -> TaskDiffRow {
    let mut row = existing.cloned().unwrap_or(TaskDiffRow {
        task_id,
        repo_root: None,
        base_tree: None,
        head_tree: None,
        state,
        message: None,
        diff_json: None,
        captured_at: None,
        updated_at: now.to_string(),
    });
    row.task_id = task_id;
    row.state = state;
    row.message = Some(message.into());
    row.updated_at = now.to_string();
    row
}

fn expand_home(path: &str, cfg: &GitConfig) -> PathBuf {
    if let Some(home) = &cfg.home {
        if let Some(rest) = path.strip_prefix("~/") {
            return home.join(rest);
        }
        if path == "~" {
            return home.clone();
        }
    }
    PathBuf::from(path)
}

fn resolve_task_cwd(store: &Store, task: &Task, cfg: &GitConfig) -> Option<PathBuf> {
    let settings = store.get_settings().ok();
    let candidate = [task.cwd.as_deref(), settings.as_ref().and_then(|s| s.default_cwd.as_deref())]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty());
    match candidate {
        Some(path) => Some(expand_home(path, cfg)),
        None => store.data_dir().map(|d| d.join("workspace")),
    }
}

/// 着手時の作業ツリーを、まだ記録していなければ記録する
pub fn ensure_baseline(store: &Store, task_id: i64, cwd_override: Option<&Path>) -> Result<()> {
    let existing = store.get_task_diff_row(task_id)?;
    if let Some(row) = &existing {
        if row.base_tree.is_some() {
            return Ok(());
        }
        if cwd_override.is_none() && matches!(row.state, DiffState::NotGit | DiffState::MissingDir) {
            return Ok(());
        }
    }
    let Some(task) = store.get_task(task_id)? else { return Ok(()) };
    let now = now_rfc3339();
    let cfg = store.git_config();
    let cwd = match cwd_override.map(Path::to_path_buf).or_else(|| resolve_task_cwd(store, &task, &cfg)) {
        Some(path) => path,
        None => {
            let row = status_row(task_id, existing.as_ref(), DiffState::MissingDir, "作業ディレクトリが見つかりません。", &now);
            store.save_task_diff_row(&row)?;
            return Ok(());
        }
    };
    if !cwd.is_dir() {
        let row = status_row(
            task_id,
            existing.as_ref(),
            DiffState::MissingDir,
            format!("作業ディレクトリ {} が見つかりません。", cwd.display()),
            &now,
        );
        store.save_task_diff_row(&row)?;
        return Ok(());
    }
    let root = match repo_root(&cfg, &cwd) {
        RepoRoot::Found(root) => root,
        RepoRoot::NotGit => {
            let row = status_row(
                task_id,
                existing.as_ref(),
                DiffState::NotGit,
                "作業ディレクトリは Git のリポジトリではありません。",
                &now,
            );
            store.save_task_diff_row(&row)?;
            return Ok(());
        }
        RepoRoot::Error(message) => {
            let row = status_row(task_id, existing.as_ref(), DiffState::Error, message, &now);
            store.save_task_diff_row(&row)?;
            return Ok(());
        }
    };
    crate::ticket_workspace::validate_diff(store, task_id, &root)?;
    match snapshot_tree(&cfg, &root, store.ticket_checkout(task_id)?.is_some()) {
        Ok(base) => {
            let row = TaskDiffRow {
                task_id,
                repo_root: Some(root.to_string_lossy().into_owned()),
                base_tree: Some(base.clone()),
                head_tree: Some(base),
                state: DiffState::Empty,
                message: None,
                diff_json: None,
                captured_at: Some(now.clone()),
                updated_at: now,
            };
            store.save_task_diff_row(&row)?;
        }
        Err(e) => {
            let row = status_row(task_id, existing.as_ref(), DiffState::Error, format!("着手時の作業ツリーを記録できませんでした: {e:#}"), &now);
            store.save_task_diff_row(&row)?;
        }
    }
    Ok(())
}

/// worker を起動する直前に、着手時の作業ツリーを控える（起動と同時に書き換えられても取りこぼさない）
pub fn remember_baseline(core: &Core, task_id: i64, cwd: &Path) {
    if let Err(e) = ensure_baseline(&core.store, task_id, Some(cwd)) {
        log::warn!("#{task_id} の着手時の作業ツリーを記録できません: {e:#}");
    }
}

fn capture_final(store: &Store, task_id: i64) -> Result<()> {
    let Some(row) = store.get_task_diff_row(task_id)? else { return Ok(()) };
    let Some(base) = row.base_tree.clone() else { return Ok(()) };
    let Some(repo_root) = row.repo_root.clone() else { return Ok(()) };
    let root = PathBuf::from(&repo_root);
    crate::ticket_workspace::validate_diff(store, task_id, &root)?;
    let now = now_rfc3339();
    if !root.is_dir() {
        if row.diff_json.is_none() {
            let mut next = row.clone();
            next.state = DiffState::MissingDir;
            next.message = Some(format!("作業ディレクトリ {} が見つかりません。", root.display()));
            next.updated_at = now;
            store.save_task_diff_row(&next)?;
        }
        return Ok(());
    }
    let cfg = store.git_config();
    let after = match snapshot_tree(&cfg, &root, store.ticket_checkout(task_id)?.is_some()) {
        Ok(tree) => tree,
        Err(e) => {
            if row.diff_json.is_none() {
                let mut next = row.clone();
                next.state = DiffState::Error;
                next.message = Some(format!("変更を記録できませんでした: {e:#}"));
                next.updated_at = now;
                store.save_task_diff_row(&next)?;
            }
            return Ok(());
        }
    };
    match compute_diff(store, task_id, &root, &base, &after, false, row.captured_at.clone()) {
        Ok(diff) => {
            let mut next = row.clone();
            next.head_tree = Some(after);
            next.state = diff.state;
            next.message = diff.message.clone();
            next.diff_json = Some(serde_json::to_string(&diff)?);
            next.updated_at = diff.updated_at.clone().unwrap_or(now);
            store.save_task_diff_row(&next)?;
        }
        Err(e) => {
            if row.diff_json.is_none() {
                let mut next = row.clone();
                next.state = DiffState::Error;
                next.message = Some(format!("差分を計算できませんでした: {e:#}"));
                next.updated_at = now;
                store.save_task_diff_row(&next)?;
            }
        }
    }
    Ok(())
}

/// 状態が running に入った時・running から出た時に呼ぶ。失敗してもタスクの状態遷移は止めない
pub fn on_status_change(store: &Store, before: TaskStatus, task: &Task) {
    let result = if task.status == TaskStatus::Running && before != TaskStatus::Running {
        ensure_baseline(store, task.id, None)
    } else if before == TaskStatus::Running && task.status != TaskStatus::Running {
        capture_final(store, task.id)
    } else {
        Ok(())
    };
    if let Err(e) = result {
        log::warn!("#{} の変更の記録: {e:#}", task.id);
    }
}

fn plain_diff_with(
    task_id: i64,
    state: DiffState,
    message: impl Into<String>,
    repo_root: Option<String>,
    captured_at: Option<String>,
    live: bool,
) -> TaskDiff {
    TaskDiff {
        task_id,
        state,
        message: Some(message.into()),
        repo_root,
        review_version: None,
        live,
        shared_worktree: false,
        truncated: false,
        files: Vec::new(),
        additions: 0,
        deletions: 0,
        captured_at,
        updated_at: Some(now_rfc3339()),
    }
}

fn plain_diff(task_id: i64, state: DiffState, message: &str) -> TaskDiff {
    plain_diff_with(task_id, state, message, None, None, false)
}

fn diff_from_row(task_id: i64, row: &TaskDiffRow, live: bool) -> TaskDiff {
    TaskDiff {
        task_id,
        state: row.state,
        message: row.message.clone(),
        repo_root: row.repo_root.clone(),
        review_version: None,
        live,
        shared_worktree: false,
        truncated: false,
        files: Vec::new(),
        additions: 0,
        deletions: 0,
        captured_at: row.captured_at.clone(),
        updated_at: Some(row.updated_at.clone()),
    }
}

fn save_live(store: &Store, mut row: TaskDiffRow, after: &str, diff: &TaskDiff) -> Result<bool> {
    let previous_head = row.head_tree.replace(after.to_owned());
    let previous_at = row.updated_at;
    row.state = diff.state;
    row.message = diff.message.clone();
    row.diff_json = Some(serde_json::to_string(diff)?);
    row.updated_at = diff.updated_at.clone().unwrap_or_else(now_rfc3339);
    store.save_live_task_diff_row(&row, &previous_at, previous_head.as_deref())
}

/// チケットのコード差分を返す。実行中なら着手時から今の作業ツリーまでの差を計算して記録も更新する。
/// 実行中でなければ、実行終了時に記録した差分を返す
pub fn get_task_diff(store: &Store, task_id: i64) -> Result<TaskDiff> {
    let task = store.get_task(task_id)?.ok_or_else(|| anyhow!("タスク #{task_id} が見つかりません"))?;
    let row = store.get_task_diff_row(task_id)?;

    let live = task.status == TaskStatus::Running
        || (task.status == TaskStatus::NeedsYou && store.waiting_for_approval(task_id)?);
    // 旧版で親フォルダーを記録した仕事。許可履歴と Git の作成履歴が揃った時だけ
    // 元の起点から現状を読む。表示操作では紐付けを確定せず、停止時の記録にも書き込まない。
    if row.as_ref().is_none_or(|r| r.base_tree.is_none())
        && let Some(c) = crate::ticket_workspace::preview(store, &task)? {
        let cfg = store.git_config();
        let base = crate::ticket_git::tree(&cfg, &c)?;
        let after = snapshot_tree(&cfg, &c.root, true)?;
        return compute_diff(store, task_id, &c.root, &base, &after, live, None);
    }

    if live {
        let Some(row) = row else {
            // 着手時の状態が残っていないので、今の作業ツリーを後から差分にしない
            return Ok(plain_diff(task_id, DiffState::Unavailable, "この仕事の変更の記録がありません（着手時の状態を残せませんでした）。"));
        };
        let Some(base) = row.base_tree.clone() else {
            if matches!(row.state, DiffState::NotGit | DiffState::MissingDir | DiffState::Error | DiffState::Unavailable) {
                return Ok(diff_from_row(task_id, &row, true));
            }
            return Ok(plain_diff_with(
                task_id,
                DiffState::Unavailable,
                "この仕事の変更の記録がありません（着手時の状態を残せませんでした）。",
                row.repo_root.clone(),
                row.captured_at.clone(),
                true,
            ));
        };
        let Some(root) = row.repo_root.as_deref().map(PathBuf::from) else {
            return Ok(diff_from_row(task_id, &row, true));
        };
        if !root.is_dir() {
            let mut diff = diff_from_row(task_id, &row, true);
            diff.state = DiffState::MissingDir;
            diff.message = Some(format!("作業ディレクトリ {} が見つかりません。", root.display()));
            return Ok(diff);
        }
        let cfg = store.git_config();
        crate::ticket_workspace::validate_diff(store, task_id, &root)?;
        let after = match snapshot_tree(&cfg, &root, store.ticket_checkout(task_id)?.is_some()) {
            Ok(tree) => tree,
            Err(e) => {
                let repo = Some(root.to_string_lossy().into_owned());
                return Ok(plain_diff_with(task_id, DiffState::Error, format!("変更を取得できませんでした: {e:#}"), repo, row.captured_at.clone(), true));
            }
        };
        let mut diff = match compute_diff(store, task_id, &root, &base, &after, true, row.captured_at.clone()) {
            Ok(diff) => diff,
            Err(e) => {
                let repo = Some(root.to_string_lossy().into_owned());
                return Ok(plain_diff_with(task_id, DiffState::Error, format!("差分を計算できませんでした: {e:#}"), repo, row.captured_at.clone(), true));
            }
        };
        if let Err(e) = save_live(store, row, &after, &diff) {
            log::warn!("#{task_id} の差分の記録を更新できません: {e:#}");
        }
        if task.status == TaskStatus::Running && task.executor == Executor::Background
            && task.source != crate::gate::SOURCE_GATE && !store.has_pending_approval(task_id)? {
            diff.review_version = review::version(&diff, &base, &after);
        }
        return Ok(diff);
    }

    let Some(row) = row else {
        let (state, message) = if task.status == TaskStatus::Todo {
            (DiffState::Empty, "まだ着手していません。着手すると、この仕事で変更したファイルを確認できます。")
        } else {
            (DiffState::Unavailable, "この仕事の変更の記録がありません（変更の記録を始める前に実行された仕事です）。")
        };
        return Ok(plain_diff(task_id, state, message));
    };
    if let Some(json) = &row.diff_json {
        match serde_json::from_str::<TaskDiff>(json) {
            Ok(mut diff) => {
                diff.task_id = task_id;
                diff.live = false;
                diff.review_version = None;
                if diff.captured_at.is_none() {
                    diff.captured_at = row.captured_at.clone();
                }
                if diff.repo_root.is_none() {
                    diff.repo_root = row.repo_root.clone();
                }
                if diff.updated_at.is_none() {
                    diff.updated_at = Some(row.updated_at.clone());
                }
                // 旧版で保存した差分も、ファイルや保存値を変更せずに確認する。
                diff.shared_worktree = diff.shared_worktree || store.has_worktree_overlap(&diff)?;
                return Ok(diff);
            }
            Err(e) => log::warn!("#{task_id} の差分の記録が読めません: {e:#}"),
        }
    }
    if task.status == TaskStatus::Todo {
        return Ok(plain_diff(task_id, DiffState::Empty, "まだ着手していません。着手すると、この仕事で変更したファイルを確認できます。"));
    }
    if let (Some(base), Some(root)) = (row.base_tree.clone(), row.repo_root.as_deref().map(PathBuf::from))
        && root.is_dir()
    {
        let cfg = store.git_config();
        let captured = row.captured_at.clone();
        crate::ticket_workspace::validate_diff(store, task_id, &root)?;
        let computed = snapshot_tree(&cfg, &root, store.ticket_checkout(task_id)?.is_some()).and_then(|after| {
            compute_diff(store, task_id, &root, &base, &after, false, captured.clone()).map(|diff| (after, diff))
        });
        match computed {
            Ok((after, diff)) => {
                let mut next = row.clone();
                next.head_tree = Some(after);
                next.state = diff.state;
                next.message = diff.message.clone();
                next.diff_json = Some(serde_json::to_string(&diff)?);
                next.updated_at = diff.updated_at.clone().unwrap_or_else(now_rfc3339);
                if let Err(e) = store.save_task_diff_row(&next) {
                    log::warn!("#{task_id} の差分の記録を保存できません: {e:#}");
                }
                return Ok(diff);
            }
            Err(e) => {
                let repo = Some(root.to_string_lossy().into_owned());
                return Ok(plain_diff_with(task_id, DiffState::Error, format!("変更を取得できませんでした: {e:#}"), repo, row.captured_at.clone(), false));
            }
        }
    }
    if matches!(row.state, DiffState::Empty | DiffState::Ready) {
        let mut diff = diff_from_row(task_id, &row, false);
        diff.state = DiffState::Unavailable;
        diff.message = Some("この仕事の変更の記録がありません。".into());
        Ok(diff)
    } else {
        Ok(diff_from_row(task_id, &row, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod review_send;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("belph-taskdiff-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Windows では git が置いた読み取り専用のファイル（.git/objects など）を消すために属性を外す
            #[allow(clippy::permissions_set_readonly_false)]
            fn force_remove(path: &Path) {
                if let Ok(meta) = std::fs::symlink_metadata(path) {
                    if meta.is_dir() {
                        if let Ok(entries) = std::fs::read_dir(path) {
                            for entry in entries.flatten() {
                                force_remove(&entry.path());
                            }
                        }
                    } else if meta.permissions().readonly() {
                        let mut perms = meta.permissions();
                        perms.set_readonly(false);
                        let _ = std::fs::set_permissions(path, perms);
                    }
                }
                let _ = std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path));
            }
            force_remove(&self.0);
        }
    }

    fn test_git(dir: &Path, args: &[&str]) -> Output {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir);
        for arg in args {
            cmd.arg(arg);
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .quiet();
        cmd.output().unwrap()
    }

    fn git_ok(dir: &Path, args: &[&str]) -> Vec<u8> {
        let out = test_git(dir, args);
        assert!(out.status.success(), "git {args:?} に失敗: {}", String::from_utf8_lossy(&out.stderr));
        out.stdout
    }

    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git_ok(dir, &["init", "-q"]);
        git_ok(dir, &["config", "user.email", "test@example.com"]);
        git_ok(dir, &["config", "user.name", "Test"]);
        git_ok(dir, &["config", "commit.gpgsign", "false"]);
    }

    fn commit_all(dir: &Path, message: &str) {
        git_ok(dir, &["add", "-A"]);
        git_ok(dir, &["commit", "-q", "-m", message]);
    }

    fn write_file(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn test_store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store.set_git_config(GitConfig::from_env(&ClaudeEnv::for_tests()));
        store
    }

    fn start_task(store: &Store, title: &str, cwd: Option<&Path>) -> Task {
        let task = store
            .create_task(NewTask {
                title: title.into(),
                cwd: cwd.map(|p| p.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        task
    }

    #[test]
    fn records_changes_since_task_start_and_keeps_final_snapshot() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        write_file(&repo, "src/a.txt", b"one\ntwo\nthree\n");
        write_file(&repo, "del.txt", b"delete me\n");
        write_file(&repo, "old.txt", b"same\ncontent\n");
        write_file(&repo, "img.bin", &[0, 1, 2, 3, 4]);
        write_file(&repo, "docs/日本語 メモ.txt", "最初\n".as_bytes());
        write_file(&repo, ".gitignore", b"ignored.txt\n");
        commit_all(&repo, "init");

        let store = test_store();
        let task = start_task(&store, "テストの仕事", Some(&repo));
        let row = store.get_task_diff_row(task.id).unwrap().unwrap();
        assert!(row.base_tree.is_some());
        assert_eq!(row.state, DiffState::Empty);

        write_file(&repo, "src/a.txt", b"one\nTWO\nthree\nfour\n");
        std::fs::remove_file(repo.join("del.txt")).unwrap();
        std::fs::rename(repo.join("old.txt"), repo.join("renamed.txt")).unwrap();
        write_file(&repo, "new.txt", b"hello\nworld\n");
        write_file(&repo, "img.bin", &[0, 9, 8, 7]);
        write_file(&repo, "docs/日本語 メモ.txt", "最初\n次\n".as_bytes());
        write_file(&repo, "ignored.txt", b"ignored\n");

        let diff = get_task_diff(&store, task.id).unwrap();
        assert_eq!(diff.state, DiffState::Ready);
        assert!(diff.live);
        assert!(!diff.shared_worktree);
        assert!(!diff.truncated);
        assert!(diff.repo_root.as_deref().is_some_and(|p| Path::new(p).ends_with("repo")));
        assert!(diff.captured_at.is_some());
        let by_path: HashMap<&str, &DiffFile> = diff.files.iter().map(|f| (f.path.as_str(), f)).collect();
        assert_eq!(by_path.len(), 6, "変更されたファイル: {:?}", diff.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert!(!by_path.contains_key("ignored.txt"));

        let a = by_path["src/a.txt"];
        assert_eq!(a.status, DiffStatus::Modified);
        assert_eq!((a.additions, a.deletions), (2, 1));
        assert!(!a.binary);
        let lines: Vec<&DiffLine> = a.hunks.iter().flat_map(|h| h.lines.iter()).collect();
        let del_two = lines.iter().find(|l| l.text == "two").unwrap();
        assert_eq!((del_two.kind.as_str(), del_two.old_line, del_two.new_line), ("del", Some(2), None));
        let add_two = lines.iter().find(|l| l.text == "TWO").unwrap();
        assert_eq!((add_two.kind.as_str(), add_two.old_line, add_two.new_line), ("add", None, Some(2)));
        let add_four = lines.iter().find(|l| l.text == "four").unwrap();
        assert_eq!(add_four.new_line, Some(4));

        let del = by_path["del.txt"];
        assert_eq!(del.status, DiffStatus::Deleted);
        assert_eq!((del.additions, del.deletions), (0, 1));
        assert!(del.hunks.iter().flat_map(|h| h.lines.iter()).any(|l| l.kind == "del" && l.text == "delete me"));

        let renamed_file = by_path["renamed.txt"];
        assert_eq!(renamed_file.status, DiffStatus::Renamed);
        assert_eq!(renamed_file.old_path.as_deref(), Some("old.txt"));
        assert_eq!((renamed_file.additions, renamed_file.deletions), (0, 0));
        assert!(renamed_file.hunks.is_empty());

        let new = by_path["new.txt"];
        assert_eq!(new.status, DiffStatus::Added);
        assert_eq!((new.additions, new.deletions), (2, 0));
        let new_lines: Vec<&DiffLine> = new.hunks.iter().flat_map(|h| h.lines.iter()).collect();
        assert!(new_lines.iter().any(|l| l.kind == "add" && l.text == "hello" && l.new_line == Some(1)));

        let binary = by_path["img.bin"];
        assert_eq!(binary.status, DiffStatus::Modified);
        assert!(binary.binary);
        assert_eq!((binary.additions, binary.deletions), (0, 0));
        assert!(binary.hunks.is_empty());

        let unicode = by_path["docs/日本語 メモ.txt"];
        assert_eq!(unicode.status, DiffStatus::Modified);
        assert_eq!((unicode.additions, unicode.deletions), (1, 0));
        assert!(unicode.hunks.iter().flat_map(|h| h.lines.iter()).any(|l| l.kind == "add" && l.text == "次"));

        assert_eq!((diff.additions, diff.deletions), (5, 2));

        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let saved = get_task_diff(&store, task.id).unwrap();
        assert!(!saved.live);
        assert!(!saved.shared_worktree);
        assert_eq!(saved.state, DiffState::Ready);
        assert_eq!(saved.files.len(), 6);
        assert_eq!((saved.additions, saved.deletions), (5, 2));

        // 終了後に作業ツリーを変えても、終了時の差分のまま
        write_file(&repo, "src/a.txt", b"changed later\n");
        write_file(&repo, "later.txt", b"later\n");
        let again = get_task_diff(&store, task.id).unwrap();
        assert_eq!(again, saved);
    }

    #[test]
    fn overlapping_worktree_is_marked_in_live_saved_and_legacy_diffs() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        let sub = repo.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let store = test_store();
        let first = start_task(&store, "先に着手", Some(&repo));
        let second = start_task(&store, "同じツリーの別の階層", Some(&sub));
        write_file(&sub, "change.txt", b"shared\n");
        // 先に走り始めた側は、まだ一度も差分を開いていない。
        let live = get_task_diff(&store, second.id).unwrap();
        assert!(live.live && live.shared_worktree);
        assert_eq!(live.files.len(), 1);

        // 承認中も記録は続く。後から始めた側を先に終了して、双方の記録を確認する。
        store.insert_approval(&Approval {
            id: "wait".into(), task_id: Some(first.id), requester: "worker".into(), tool_name: "Bash".into(),
            input: serde_json::json!({}), summary: "確認".into(), status: ApprovalStatus::Pending,
            created_at: now_rfc3339(), decided_at: None,
        }).unwrap();
        assert!(store.waiting_for_approval(first.id).unwrap());
        store.update_task(second.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        store.update_task(first.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        for task in [first, second] {
            let mut row = store.get_task_diff_row(task.id).unwrap().unwrap();
            let mut json: serde_json::Value = serde_json::from_str(row.diff_json.as_ref().unwrap()).unwrap();
            assert_eq!(json["sharedWorktree"], true);
            json.as_object_mut().unwrap().remove("sharedWorktree");
            row.diff_json = Some(json.to_string());
            store.save_task_diff_row(&row).unwrap();
            let saved = get_task_diff(&store, task.id).unwrap();
            assert!(!saved.live && saved.shared_worktree);
            assert_eq!(saved.files, live.files);
            assert_eq!(store.get_task_diff_row(task.id).unwrap().unwrap().diff_json, row.diff_json);
        }
    }

    #[test]
    fn separate_worktrees_and_sequential_captures_do_not_overlap() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        let other = tmp.path().join("other");
        init_repo(&repo);
        init_repo(&other);
        let store = test_store();
        let first = start_task(&store, "先の仕事", Some(&repo));
        let separate = start_task(&store, "別の作業ツリー", Some(&other));
        write_file(&repo, "first.txt", b"first\n");
        write_file(&other, "other.txt", b"other\n");
        store.update_task(first.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
        let later = start_task(&store, "終了後に同じ場所で着手", Some(&repo));
        write_file(&repo, "later.txt", b"later\n");
        for task in [first, separate, later] {
            let diff = get_task_diff(&store, task.id).unwrap();
            assert_eq!(diff.state, DiffState::Ready);
            assert!(!diff.shared_worktree, "{}", task.title);
        }
    }

    #[test]
    fn linked_worktree_keeps_its_own_head_index_and_task_diff() {
        let tmp = TempDir::new();
        let shop = tmp.path().join("shop");
        let orders = tmp.path().join("orders");
        init_repo(&shop);
        write_file(&shop, "catalog/books.txt", b"book A\n");
        commit_all(&shop, "books");
        let store = test_store();
        let original = start_task(&store, "書店の書籍確認", Some(&shop));
        let branch = git_ok(&shop, &["symbolic-ref", "HEAD"]);
        git_ok(&shop, &["worktree", "add", "-b", "book-orders", "../orders"]);
        assert!(orders.join(".git").is_file());
        assert_eq!(git_ok(&orders, &["symbolic-ref", "HEAD"]), b"refs/heads/book-orders\n");
        assert_eq!(git_ok(&shop, &["symbolic-ref", "HEAD"]), branch);
        // -b は既存ブランチや既に使っているディレクトリを上書きしない。
        for (name, path) in [("book-orders", "../other"), ("stock", "../orders")] {
            let collision = test_git(&shop, &["worktree", "add", "-b", name, path]);
            assert!(!collision.status.success());
        }
        assert!(!tmp.path().join("other").exists());

        let linked = start_task(&store, "注文書籍の追加", Some(&orders.join("catalog")));
        write_file(&orders, "catalog/books.txt", b"book A\nbook B\n");
        git_ok(&orders, &["add", "catalog/books.txt"]);
        assert_eq!(git_ok(&orders, &["show", ":catalog/books.txt"]), b"book A\nbook B\n");
        assert_eq!(git_ok(&shop, &["show", ":catalog/books.txt"]), b"book A\n");

        // 着手後に別の作業ツリーを作っても元のチケットの観測先は切り替わらない。
        ensure_baseline(&store, original.id, Some(&orders)).unwrap();
        for live in [true, false] {
            if !live {
                for id in [original.id, linked.id] {
                    store.update_task(id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() }).unwrap();
                }
            }
            let main = get_task_diff(&store, original.id).unwrap();
            assert_eq!((main.state, main.live), (DiffState::Empty, live));
            assert!(main.files.is_empty());
            let delta = get_task_diff(&store, linked.id).unwrap();
            assert_eq!((delta.state, delta.live), (DiffState::Ready, live));
            assert!(!delta.shared_worktree);
            assert_eq!(delta.files.len(), 1);
            assert_eq!(delta.files[0].path, "catalog/books.txt");
            assert_eq!((delta.files[0].additions, delta.files[0].deletions), (1, 0));
        }
    }

    #[test]
    fn codex_worktree_check_is_limited_to_the_recorded_git_workspace() {
        let tmp = TempDir::new();
        let shop = tmp.path().join("shop");
        init_repo(&shop);
        let store = test_store();
        let books = start_task(&store, "書店の注文処理", Some(&shop));
        let other = start_task(&store, "書籍のお知らせ", Some(tmp.path()));
        let root = PathBuf::from(store.get_task_diff_row(books.id).unwrap().unwrap().repo_root.unwrap());
        let prompt = |id, provider, cwd: &Path| {
            let mut text = "注文の確認".to_string();
            crate::orchestrator::append_worktree_check(&store, provider, id, cwd, &mut text);
            text
        };
        let advice = prompt(books.id, AgentProvider::Codex, &root);
        assert!(advice.contains("単独の git worktree add -b"));
        assert!(advice.contains("終了コード0") && advice.contains("必要な承認"));
        assert_eq!(prompt(other.id, AgentProvider::Codex, &root), "注文の確認");
        assert_eq!(prompt(books.id, AgentProvider::Codex, tmp.path()), "注文の確認");
        for provider in [AgentProvider::OpenCode, AgentProvider::ClaudeCode] {
            assert_eq!(prompt(books.id, provider, &root), "注文の確認");
        }
    }

    #[test]
    fn handles_empty_repo_and_subdirectory_cwd() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        let sub = repo.join("nested");
        init_repo(&repo);
        std::fs::create_dir_all(&sub).unwrap();

        let store = test_store();
        let task = start_task(&store, "空のリポジトリ", Some(&sub));
        let diff = get_task_diff(&store, task.id).unwrap();
        assert_eq!(diff.state, DiffState::Empty);
        assert!(diff.live);
        assert!(diff.repo_root.as_deref().is_some_and(|p| Path::new(p).ends_with("repo")));

        write_file(&repo, "first.txt", b"hello\n");
        let diff = get_task_diff(&store, task.id).unwrap();
        assert_eq!(diff.state, DiffState::Ready);
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "first.txt");
        assert_eq!(diff.files[0].status, DiffStatus::Added);
        assert_eq!(diff.files[0].additions, 1);
    }

    #[test]
    fn reports_not_git_missing_directory_and_missing_baseline() {
        let tmp = TempDir::new();
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let store = test_store();

        let not_git = start_task(&store, "git でない", Some(&plain));
        let diff = get_task_diff(&store, not_git.id).unwrap();
        assert_eq!(diff.state, DiffState::NotGit);
        assert!(diff.live);
        assert!(diff.message.unwrap().contains("Git"));

        let missing = tmp.path().join("does-not-exist");
        let missing_task = start_task(&store, "ない場所", Some(&missing));
        let diff = get_task_diff(&store, missing_task.id).unwrap();
        assert_eq!(diff.state, DiffState::MissingDir);
        assert!(diff.message.unwrap().contains("見つかりません"));

        // 着手時の記録がない実行中の仕事は、今の状態を差分として扱わない
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        let legacy = store
            .create_task(NewTask {
                title: "記録なし".into(),
                status: Some(TaskStatus::Running),
                cwd: Some(repo.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        write_file(&repo, "later.txt", b"later\n");
        let diff = get_task_diff(&store, legacy.id).unwrap();
        assert_eq!(diff.state, DiffState::Unavailable);
        assert!(diff.files.is_empty());
    }

    #[test]
    fn todo_without_start_is_empty_and_old_done_task_is_unavailable() {
        let store = test_store();
        let todo = store.create_task(NewTask { title: "まだ".into(), ..Default::default() }).unwrap();
        let diff = get_task_diff(&store, todo.id).unwrap();
        assert_eq!(diff.state, DiffState::Empty);
        assert!(!diff.live);
        assert!(diff.message.unwrap().contains("まだ着手"));

        let old = store
            .create_task(NewTask { title: "前からある".into(), status: Some(TaskStatus::Done), ..Default::default() })
            .unwrap();
        let diff = get_task_diff(&store, old.id).unwrap();
        assert_eq!(diff.state, DiffState::Unavailable);
        assert!(diff.message.unwrap().contains("記録がありません"));
    }

    #[test]
    fn truncates_large_diffs_to_file_list() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        write_file(&repo, "base.txt", b"base\n");
        commit_all(&repo, "init");

        let store = test_store();
        let task = start_task(&store, "大きな変更", Some(&repo));
        let count = MAX_DIFF_FILES + 2;
        for i in 0..count {
            write_file(&repo, &format!("many/f{i:03}.txt"), b"x\n");
        }
        let diff = get_task_diff(&store, task.id).unwrap();
        assert_eq!(diff.state, DiffState::Ready);
        assert!(diff.truncated);
        assert_eq!(diff.files.len(), count);
        assert!(diff.files.iter().all(|f| f.hunks.is_empty()));
        assert_eq!(diff.additions, count as u64);
        assert_eq!(diff.deletions, 0);
    }

    #[test]
    fn marks_missing_trailing_newline() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        write_file(&repo, "eol.txt", b"a\nb");
        commit_all(&repo, "init");

        let store = test_store();
        let task = start_task(&store, "末尾の改行なし", Some(&repo));
        write_file(&repo, "eol.txt", b"a\nc");
        let diff = get_task_diff(&store, task.id).unwrap();
        let file = &diff.files[0];
        assert_eq!((file.additions, file.deletions), (1, 1));
        let lines: Vec<&DiffLine> = file.hunks.iter().flat_map(|h| h.lines.iter()).collect();
        assert!(lines.iter().any(|l| l.kind == "del" && l.text == "b" && l.old_line == Some(2)));
        assert!(lines.iter().any(|l| l.kind == "add" && l.text == "c" && l.new_line == Some(2)));
        assert!(lines.iter().any(|l| l.kind == "meta" && l.text == "末尾に改行がありません"));
    }

    #[test]
    fn uses_default_cwd_when_task_has_none_and_keeps_baseline_across_resume() {
        let tmp = TempDir::new();
        let repo = tmp.path().join("repo");
        init_repo(&repo);
        write_file(&repo, "a.txt", b"one\n");
        commit_all(&repo, "init");

        let store = test_store();
        store
            .update_settings(SettingsPatch {
                default_cwd: Some(repo.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        let task = store.create_task(NewTask { title: "既定の場所".into(), ..Default::default() }).unwrap();
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        let base = store.get_task_diff_row(task.id).unwrap().unwrap().base_tree;
        assert!(base.is_some());

        write_file(&repo, "a.txt", b"one\ntwo\n");
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::NeedsYou), ..Default::default() }).unwrap();
        let finished = get_task_diff(&store, task.id).unwrap();
        assert!(!finished.live);
        assert_eq!(finished.state, DiffState::Ready);
        assert_eq!(finished.additions, 1);

        // 再開しても着手時の地点は変えない
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Running), ..Default::default() }).unwrap();
        assert_eq!(store.get_task_diff_row(task.id).unwrap().unwrap().base_tree, base);
        write_file(&repo, "a.txt", b"one\ntwo\nthree\n");
        let live = get_task_diff(&store, task.id).unwrap();
        assert!(live.live);
        assert_eq!(live.additions, 2);

        // 承認中も最新の差分を確認できる。停止後はその時点の差分を固定する。
        store.insert_approval(&crate::models::Approval {
            id: "wait".into(), task_id: Some(task.id), requester: "worker".into(), tool_name: "Bash".into(),
            input: serde_json::json!({}), summary: "確認".into(), status: crate::models::ApprovalStatus::Pending,
            created_at: now_rfc3339(), decided_at: None,
        }).unwrap();
        write_file(&repo, "a.txt", b"one\ntwo\nthree\nfour\n");
        let waiting = get_task_diff(&store, task.id).unwrap();
        assert!(waiting.live);
        assert_eq!(waiting.additions, 3);
        write_file(&repo, "a.txt", b"one\ntwo\nthree\nfour\nfive\n");
        store.update_task(task.id, TaskPatch { status: Some(TaskStatus::Blocked), ..Default::default() }).unwrap();
        write_file(&repo, "a.txt", b"one\n");
        let stopped = get_task_diff(&store, task.id).unwrap();
        assert!(!stopped.live);
        assert_eq!(stopped.additions, 4);
    }
}

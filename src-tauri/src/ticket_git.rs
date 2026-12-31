//! チケット専用の linked worktree。作成は承認済みの計画を再照合したときのみ。
//! 既存の作業場所は、パスだけでなく登録先・ブランチ・起点の履歴を照合する。

use crate::{env::Quiet, taskdiff::GitConfig};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct Checkout {
    pub source: PathBuf,
    pub root: PathBuf,
    pub branch: String,
    pub base: String,
    pub commit: String,
    pub admin: PathBuf,
}

fn git(cfg: &GitConfig, dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new(&cfg.program);
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .quiet();
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(name);
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("LC_ALL", "C");
    if let Some(path) = &cfg.path_env {
        command.env("PATH", path);
    }
    #[cfg(test)]
    {
        command.env("GIT_CONFIG_NOSYSTEM", "1").env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
        if let Some(home) = &cfg.home {
            command.env("HOME", home);
        }
    }
    let out = command.output().context("Git を起動できませんでした")?;
    ensure!(out.status.success(), "Git の {} に失敗しました", args[0]);
    Ok(String::from_utf8(out.stdout)?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

fn text(path: &Path) -> Result<&str> {
    let value = path.to_str().context("作業場所の文字を確認できません")?;
    ensure!(
        !value.chars().any(char::is_control),
        "作業場所のパスに制御文字は使えません"
    );
    Ok(value)
}

// Git for Windows に渡すパスと DB のパスを同じ通常の絶対パスに揃える。
fn ordinary(path: &Path) -> Result<PathBuf> {
    let name = text(path)?;
    #[cfg(windows)]
    let name = name.strip_prefix(r"\\?\").unwrap_or(name);
    let path = Path::new(name);
    #[cfg(windows)]
    ensure!(
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_))),
        "ローカルドライブを指定してください"
    );
    ensure!(
        path.is_absolute() && !path.components().any(|p| p == Component::ParentDir),
        "作業場所には絶対パスを指定してください"
    );
    Ok(path.to_owned())
}

pub(crate) fn plain_meta(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    ensure!(
        std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 == 0,
        "作業場所にジャンクションやリンクは使えません"
    );
    ensure!(!meta.is_symlink(), "作業場所にリンクは使えません");
    Ok(Some(meta))
}

// 存在しない作成先も親から検査する。リンク切れを空き場所と誤認しない。
fn directory(path: &Path, new: bool) -> Result<PathBuf> {
    let path = ordinary(path)?;
    let mut existing = None;
    for part in path.ancestors().filter(|p| p.has_root()) {
        if let Some(meta) = plain_meta(part)? {
            ensure!(part != path || !new, "作業場所が既に存在します");
            ensure!(
                meta.is_dir(),
                "作業場所にディレクトリ以外が指定されています"
            );
            existing.get_or_insert(part);
        } else {
            ensure!(
                new && part == path,
                "作業場所または親フォルダーが見つかりません"
            );
        }
    }
    let parent = existing.context("作業場所の親を確認できません")?;
    let mut resolved = ordinary(&parent.canonicalize()?)?;
    if parent != path {
        resolved.push(path.strip_prefix(parent)?);
    }
    Ok(resolved)
}

fn layout(cfg: &GitConfig, dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let info = git(
        cfg,
        dir,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ],
    )
    .context("Git の作業場所を確認できません")?;
    let fields: Vec<_> = info.lines().collect();
    ensure!(
        fields.len() == 3 && directory(Path::new(fields[0]), false)? == dir,
        "リポジトリのルートを指定してください"
    );
    Ok((
        directory(Path::new(fields[1]), false)?,
        directory(Path::new(fields[2]), false)?,
    ))
}

fn repository(cfg: &GitConfig, source: &Path) -> Result<PathBuf> {
    let source = directory(source, false)?;
    let dot_git = source.join(".git");
    ensure!(
        plain_meta(&dot_git)?.is_some_and(|m| m.is_dir()),
        "元の場所は通常の Git リポジトリを指定してください"
    );
    let (admin, common) = layout(cfg, &source)?;
    ensure!(
        admin == dot_git && common == dot_git,
        "元のリポジトリの管理場所が異なります"
    );
    Ok(source)
}

pub(crate) fn current_branch(cfg: &GitConfig, source: &Path) -> Result<String> {
    let source = repository(cfg, source)?;
    let head =
        git(cfg, &source, &["symbolic-ref", "HEAD"]).context("現在のブランチを確認できません")?;
    Ok(head
        .strip_prefix("refs/heads/")
        .filter(|s| !s.is_empty())
        .context("ローカルブランチを指定してください")?
        .to_owned())
}

fn locations(cfg: &GitConfig, source: &Path, root: &Path, new: bool) -> Result<(PathBuf, PathBuf)> {
    let source = repository(cfg, source)?;
    let root = directory(root, new)?;
    ensure!(
        !root.starts_with(&source) && !source.starts_with(&root),
        "作業場所は元のリポジトリの外にしてください"
    );
    Ok((source, root))
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn names(cfg: &GitConfig, source: &Path, branch: &str, base: &str) -> Result<()> {
    for name in [branch, base] {
        ensure!(
            !name.starts_with(['-', '/'])
                && !name.starts_with("refs/")
                && !matches!(name, "HEAD" | "@"),
            "ローカルブランチ名を指定してください"
        );
        git(
            cfg,
            source,
            &["check-ref-format", &format!("refs/heads/{name}")],
        )
        .context("ブランチ名が不正です")?;
    }
    ensure!(branch != base, "専用ブランチと起点のブランチが同じです");
    Ok(())
}

// -z 非対応の Git でも使える形式。記録のない既存ディレクトリや同じ枝の二重利用を認めない。
fn registration(
    cfg: &GitConfig,
    source: &Path,
    root: &Path,
    branch: &str,
    new: bool,
) -> Result<()> {
    let listing = git(cfg, source, &["worktree", "list", "--porcelain"])?;
    let expected = format!("branch refs/heads/{branch}");
    let mut found = false;
    for row in listing.split("\n\n") {
        let mut lines = row.lines();
        let path = lines
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .context("作業場所の一覧を確認できません")?;
        let same_path = Path::new(path) == root;
        let same_branch = lines.any(|s| s == expected);
        if same_path || same_branch {
            ensure!(
                !new && !found && same_path && same_branch,
                "作業場所または専用ブランチの登録が競合しています"
            );
            found = true;
        }
    }
    ensure!(new || found, "専用ブランチと作業場所の登録が一致しません");
    Ok(())
}

pub(crate) fn plan(
    cfg: &GitConfig,
    source: &Path,
    root: &Path,
    branch: &str,
    base: &str,
) -> Result<Checkout> {
    preflight(cfg, source, root, branch, base).map(|(checkout, _)| checkout)
}

fn preflight(
    cfg: &GitConfig,
    source: &Path,
    root: &Path,
    branch: &str,
    base: &str,
) -> Result<(Checkout, Vec<String>)> {
    let (source, root) = locations(cfg, source, root, true)?;
    names(cfg, &source, branch, base)?;
    let heads = git(
        cfg,
        &source,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2) %(objectname) %(objecttype) %(symref)",
            "refs/heads",
        ],
    )?;
    let mut commit = None;
    for line in heads.lines() {
        let Some((name, rest)) = line.split_once(' ') else {
            continue;
        };
        let conflicts =
            |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|s| s.starts_with('/'));
        ensure!(
            !conflicts(name, branch)
                && !conflicts(branch, name)
                && !(cfg!(windows) && name.eq_ignore_ascii_case(branch)),
            "専用ブランチ名が既存のブランチと重なります"
        );
        if name == base
            && let Some((id, "commit")) = rest.trim_end().split_once(' ')
            && oid(id)
        {
            commit = Some(id.to_owned());
        }
    }
    let commit = commit.context("起点に指定したローカルブランチが見つかりません")?;
    registration(cfg, &source, &root, branch, true)?;
    let options = creation_options(cfg, &source)?;
    Ok((
        Checkout {
            source,
            root,
            branch: branch.into(),
            base: base.into(),
            commit,
            admin: PathBuf::new(),
        },
        options,
    ))
}

// 作業場所の作成許可で、利用者の hook や外部フィルターまで動かさない。
// 設定の値（認証情報やコマンド）は読み出さない。-c は今回の Git だけに渡す。
fn creation_options(cfg: &GitConfig, source: &Path) -> Result<Vec<String>> {
    plain_meta(&source.join(".git/worktrees"))?;
    local_options(cfg, source, &source.join(".git"), true)
}

/// 専用の作業ツリーだけで使う。各要素を Git の -c の値として渡す。
/// worktree 固有の設定と条件付きの設定を、実際に差分を読む側で取得する。
pub(crate) fn snapshot_options(cfg: &GitConfig, source: &Path) -> Result<Vec<String>> {
    let root = directory(source, false)?;
    let (admin, common) = layout(cfg, &root)?;
    ensure!(
        admin.parent() == Some(common.join("worktrees").as_path()),
        "専用の作業場所ではありません"
    );
    local_options(cfg, &root, &admin, false)
}

fn local_options(
    cfg: &GitConfig,
    source: &Path,
    admin: &Path,
    creating: bool,
) -> Result<Vec<String>> {
    let hooks = admin.join(format!("belph-no-hooks-{}", uuid::Uuid::new_v4()));
    ensure!(
        plain_meta(&hooks)?.is_none(),
        "Git のフックを停止できません"
    );
    let mut options = vec![
        format!("core.hooksPath={}", text(&hooks)?),
        "core.fsmonitor=".into(),
        "submodule.recurse=false".into(),
        "gc.auto=0".into(),
        "maintenance.auto=false".into(),
    ];
    let names = git(cfg, source, &["config", "--null", "--name-only", "--list"])?;
    let mut filters = BTreeSet::new();
    for key in names.split_terminator('\0') {
        // 新しいブランチ・管理フォルダーだけに条件付きで読み込まれる設定は列挙しきれない。
        ensure!(
            !creating || !key.starts_with("includeif."),
            "条件付きの Git 設定があり、作成先の外部フィルターを確認できません"
        );
        if let Some((driver, _)) = key.strip_prefix("filter.").and_then(|k| k.rsplit_once('.')) {
            ensure!(
                !driver.is_empty()
                    && !driver.contains('=')
                    && !driver.chars().any(char::is_control),
                "外部フィルターの名前を確認できません"
            );
            filters.insert(driver);
        }
    }
    for driver in filters {
        // required は無効にしない。対象に必須のフィルターがあれば Git に処理を止めさせる。
        for action in ["smudge", "process", "clean"] {
            options.push(format!("filter.{driver}.{action}="));
        }
    }
    Ok(options)
}

pub(crate) fn create(cfg: &GitConfig, approved: &Checkout) -> Result<Checkout> {
    let (next, options) = preflight(
        cfg,
        &approved.source,
        &approved.root,
        &approved.branch,
        &approved.base,
    )?;
    ensure!(
        &next == approved,
        "起点が変わりました。作業場所をもう一度確認してください"
    );
    let mut args: Vec<_> = options.iter().flat_map(|s| ["-c", s.as_str()]).collect();
    args.extend([
        "worktree",
        "add",
        "-b",
        &next.branch,
        text(&next.root)?,
        &next.commit,
    ]);
    // Git は空の既存ディレクトリも利用するため、直前に自分で新規確保する。
    ensure!(
        directory(&next.root, true)? == next.root,
        "作業場所の親が変わりました"
    );
    fs::create_dir(&next.root).context("新しい作業場所を確保できません")?;
    git(cfg, &next.source, &args)
        .context("作業場所を作成できませんでした。作成先と専用ブランチを確認してください")?;
    let checked = check(
        cfg,
        &next.source,
        &next.root,
        &next.branch,
        &next.base,
        Some(&next.commit),
    )?;
    ensure!(
        git(cfg, &checked.root, &["rev-parse", "--verify", "HEAD"])? == checked.commit,
        "作成直後の作業場所の起点が一致しません"
    );
    Ok(checked)
}

fn pointer(path: &Path, prefix: &str, target: &Path) -> Result<()> {
    ensure!(
        plain_meta(path)?.is_some_and(|m| m.is_file() && m.len() < 32768),
        "Git の管理ファイルを確認できません"
    );
    let contents = fs::read_to_string(path)?;
    let value = contents
        .trim_end_matches(['\n', '\r'])
        .strip_prefix(prefix)
        .context("Git の管理ファイルが不正です")?;
    let actual = path
        .parent()
        .context("Git の管理ファイルの場所が不正です")?
        .join(value);
    for part in actual.ancestors().filter(|p| p.has_root()) {
        ensure!(
            plain_meta(part)?.is_some(),
            "Git の管理ファイルが指す場所を確認できません"
        );
    }
    ensure!(
        actual.canonicalize()? == target.canonicalize()?,
        "Git の管理ファイルが別の作業場所を指しています"
    );
    Ok(())
}

fn check(
    cfg: &GitConfig,
    source: &Path,
    root: &Path,
    branch: &str,
    base: &str,
    saved: Option<&str>,
) -> Result<Checkout> {
    let (source, root) = locations(cfg, source, root, false)?;
    names(cfg, &source, branch, base)?;
    let dot_git = root.join(".git");
    ensure!(
        plain_meta(&dot_git)?.is_some_and(|m| m.is_file()),
        "チケット専用の作業場所が見つかりません"
    );
    let (admin, common) = layout(cfg, &root)?;
    ensure!(
        common == source.join(".git") && admin.parent() == Some(common.join("worktrees").as_path()),
        "別のリポジトリの作業場所です"
    );
    pointer(&dot_git, "gitdir: ", &admin)?;
    pointer(&admin.join("gitdir"), "", &dot_git)?;
    pointer(&admin.join("commondir"), "", &common)?;
    ensure!(
        plain_meta(&admin.join("HEAD"))?.is_some_and(|m| m.is_file())
            && plain_meta(&admin.join("index"))?.is_some_and(|m| m.is_file() && m.len() >= 32),
        "作業場所へのファイルの展開を確認できません"
    );
    registration(cfg, &source, &root, branch, false)?;
    let reference = format!("refs/heads/{branch}");
    ensure!(
        git(cfg, &root, &["symbolic-ref", "HEAD"])? == reference,
        "専用ブランチから切り替わっています"
    );
    // 現在の base は既に進んでいることがある。既存の場所の取り込みには作成時の記録を要求する。
    let history = git(
        cfg,
        &source,
        &["reflog", "show", "--format=%H %gs", &reference],
    )?;
    let origin = history
        .lines()
        .next_back()
        .and_then(|s| s.split_once(" branch: Created from "));
    let commit = if let Some((id, from)) = origin {
        ensure!(
            oid(id) && (from == base || from == format!("refs/heads/{base}") || from == id),
            "専用ブランチの作成元が指定した起点と異なります"
        );
        ensure!(
            saved.is_none_or(|s| s == id),
            "専用ブランチの作成時の起点が変わっています"
        );
        id
    } else {
        saved.context("専用ブランチを作成した時点の起点を確認できません")?
    };
    ensure!(oid(commit), "起点の記録が不正です");
    git(cfg, &root, &["merge-base", "--is-ancestor", commit, "HEAD"])
        .context("作業履歴が起点から続いていません")?;
    Ok(Checkout {
        source,
        root,
        branch: branch.into(),
        base: base.into(),
        commit: commit.into(),
        admin,
    })
}

pub(crate) fn inspect(
    cfg: &GitConfig,
    source: &Path,
    root: &Path,
    branch: &str,
    base: &str,
) -> Result<Checkout> {
    check(cfg, source, root, branch, base, None)
}

pub(crate) fn validate(cfg: &GitConfig, record: &Checkout) -> Result<()> {
    let actual = check(
        cfg,
        &record.source,
        &record.root,
        &record.branch,
        &record.base,
        Some(&record.commit),
    )?;
    ensure!(
        &actual == record,
        "作業場所の登録が作成時の記録と一致しません"
    );
    Ok(())
}

pub(crate) fn tree(cfg: &GitConfig, checked: &Checkout) -> Result<String> {
    ensure!(oid(&checked.commit), "起点の記録が不正です");
    let tree = git(
        cfg,
        &checked.source,
        &[
            "rev-parse",
            "--verify",
            &format!("{}^{{tree}}", checked.commit),
        ],
    )?;
    ensure!(oid(&tree), "起点のツリーを確認できません");
    Ok(tree)
}

#[cfg(test)]
mod tests;

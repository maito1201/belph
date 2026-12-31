use super::*;

const BASE: &str = "shelves";
const BRANCH: &str = "orders/books";

struct Shop {
    _tmp: tempfile::TempDir,
    cfg: GitConfig,
    source: PathBuf,
    root: PathBuf,
}

impl Shop {
    fn init() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = ordinary(&tmp.path().canonicalize()?)?;
        let source = home.join("book shop");
        let root = home.join("書籍の注文");
        let cfg = GitConfig {
            home: Some(home),
            ..Default::default()
        };
        fs::create_dir(&source)?;
        git(&cfg, &source, &["init", "-q", "-b", BASE])?;
        git(&cfg, &source, &["config", "user.name", "Bookshop"])?;
        git(&cfg, &source, &["config", "user.email", "shop@example.com"])?;
        fs::write(source.join("catalog"), "book A\n")?;
        git(&cfg, &source, &["add", "catalog"])?;
        git(&cfg, &source, &["commit", "-qm", "add book A"])?;
        Ok(Self {
            _tmp: tmp,
            cfg,
            source,
            root,
        })
    }

    fn plan(&self) -> Result<Checkout> {
        plan(&self.cfg, &self.source, &self.root, BRANCH, BASE)
    }

    fn inspect(&self) -> Result<Checkout> {
        inspect(&self.cfg, &self.source, &self.root, BRANCH, BASE)
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        git(&self.cfg, &self.source, args)
    }
}

#[test]
fn approved_checkout_pins_the_starting_tree_across_commits_and_restart() -> Result<()> {
    let shop = Shop::init()?;
    assert_eq!(current_branch(&shop.cfg, &shop.source)?, BASE);
    let expected = shop.run(&["rev-parse", "HEAD^{tree}"])?;
    fs::write(shop.source.join("catalog"), "book A\nbook B\n")?;
    shop.run(&["add", "catalog"])?;
    let index = shop.run(&["write-tree"])?;
    let approved = shop.plan()?;
    assert!(approved.admin.as_os_str().is_empty() && !shop.root.exists());
    assert_eq!(approved.commit, shop.run(&["rev-parse", "HEAD"])?);
    let recorded = create(&shop.cfg, &approved)?;
    assert_eq!(
        recorded.admin.parent(),
        Some(shop.source.join(".git/worktrees").as_path())
    );
    assert_eq!(fs::read_to_string(shop.root.join("catalog"))?, "book A\n");
    assert_eq!(shop.run(&["write-tree"])?, index);
    assert_eq!(current_branch(&shop.cfg, &shop.source)?, BASE);
    assert_eq!(
        shop.inspect()?,
        recorded,
        "作成直後の中断は既存の登録から復元できる"
    );
    assert!(create(&shop.cfg, &approved).is_err());
    shop.run(&["commit", "-qm", "add book B"])?;
    fs::write(shop.root.join("catalog"), "book A\nbook C\n")?;
    git(&shop.cfg, &shop.root, &["commit", "-qam", "order book C"])?;
    validate(&shop.cfg, &recorded)?;
    assert_eq!(shop.inspect()?, recorded);
    assert_eq!(tree(&shop.cfg, &recorded)?, expected);
    assert_eq!(
        fs::read_to_string(shop.source.join("catalog"))?,
        "book A\nbook B\n"
    );
    Ok(())
}

#[test]
fn existing_checkout_uses_creation_history_and_never_guesses_a_new_start() -> Result<()> {
    let shop = Shop::init()?;
    let start = shop.run(&["rev-parse", "HEAD"])?;
    shop.run(&["worktree", "add", "-b", BRANCH, text(&shop.root)?, BASE])?;
    shop.run(&["commit", "--allow-empty", "-qm", "refresh shelves"])?;
    let checked = shop.inspect()?;
    assert_eq!(checked.commit, start);
    assert!(inspect(&shop.cfg, &shop.source, &shop.root, BRANCH, "other").is_err());
    shop.run(&[
        "reflog",
        "expire",
        "--expire=all",
        &format!("refs/heads/{BRANCH}"),
    ])?;
    assert!(
        shop.inspect().is_err(),
        "作成時の証拠がなければ今の起点を使わない"
    );
    validate(&shop.cfg, &checked)?;
    let mut changed = checked.clone();
    changed.commit = shop.run(&["rev-parse", "HEAD"])?;
    assert!(validate(&shop.cfg, &changed).is_err());
    Ok(())
}

#[test]
fn creation_does_not_run_hooks_or_filters_and_preserves_the_repository_config() -> Result<()> {
    let shop = Shop::init()?;
    fs::write(shop.source.join(".gitattributes"), "catalog filter=books\n")?;
    shop.run(&["add", ".gitattributes"])?;
    shop.run(&["commit", "-qm", "catalog filter"])?;
    let hooks = shop.source.join(".git/book-hooks");
    fs::create_dir(&hooks)?;
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\necho called > hook-ran\nexit 1\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    }
    shop.run(&["config", "core.hooksPath", text(&hooks)?])?;
    shop.run(&[
        "config",
        "filter.books.smudge",
        "echo called > smudge-ran; cat",
    ])?;
    shop.run(&[
        "config",
        "filter.books.process",
        "echo called > process-ran; exit 1",
    ])?;
    let config = fs::read(shop.source.join(".git/config"))?;
    let checked = create(&shop.cfg, &shop.plan()?)?;
    assert_eq!(fs::read(shop.source.join(".git/config"))?, config);
    assert_eq!(
        fs::read_to_string(checked.root.join("catalog"))?,
        "book A\n"
    );
    for dir in [&checked.root, &shop.source] {
        for marker in ["hook-ran", "smudge-ran", "process-ran"] {
            assert!(!dir.join(marker).exists());
        }
    }
    // 作成後の通常の Git には、元からある hook とフィルターが効いている。
    shop.run(&["config", "--unset", "filter.books.process"])?;
    fs::remove_file(shop.source.join("catalog"))?;
    assert!(shop.run(&["checkout", "--", "catalog"]).is_err());
    assert!(shop.source.join("hook-ran").is_file());
    assert!(shop.source.join("smudge-ran").is_file());
    Ok(())
}

#[test]
fn snapshot_reads_filters_from_the_linked_checkout_only() -> Result<()> {
    let shop = Shop::init()?;
    let checked = create(&shop.cfg, &shop.plan()?)?;
    let linked = |args: &[&str]| git(&shop.cfg, &checked.root, args);
    shop.run(&["config", "extensions.worktreeConfig", "true"])?;
    linked(&[
        "config",
        "--worktree",
        "filter.stock.clean",
        "echo called > clean-ran; cat",
    ])?;
    fs::write(
        checked.root.join(".gitattributes"),
        "catalog filter=stock\n",
    )?;
    fs::write(checked.root.join("catalog"), "book B\n")?;
    assert!(snapshot_options(&shop.cfg, &shop.source).is_err());
    let options = snapshot_options(&shop.cfg, &checked.root)?;
    let hooks = options
        .iter()
        .find_map(|s| s.strip_prefix("core.hooksPath="))
        .unwrap();
    assert!(Path::new(hooks).starts_with(&checked.admin));
    assert!(!Path::new(hooks).exists());
    let mut args: Vec<_> = options.iter().flat_map(|s| ["-c", s.as_str()]).collect();
    args.extend(["add", "-A"]);
    linked(&args)?;
    assert!(!checked.root.join("clean-ran").exists());
    assert_eq!(linked(&["show", ":catalog"])?, "book B");
    fs::write(checked.root.join("catalog"), "book B\nbook C\n")?;
    linked(&["add", "catalog"])?;
    assert!(checked.root.join("clean-ran").exists());
    Ok(())
}

#[test]
fn required_filter_cannot_be_silently_skipped_to_create_the_checkout() -> Result<()> {
    let shop = Shop::init()?;
    fs::write(shop.source.join(".gitattributes"), "catalog filter=books\n")?;
    shop.run(&["add", ".gitattributes"])?;
    shop.run(&["commit", "-qm", "catalog filter"])?;
    shop.run(&["config", "filter.books.required", "true"])?;
    shop.run(&[
        "config",
        "filter.books.smudge",
        "echo called > smudge-ran; cat",
    ])?;
    assert!(create(&shop.cfg, &shop.plan()?).is_err());
    assert!(!shop.root.join("smudge-ran").exists());
    assert_eq!(shop.run(&["config", "filter.books.required"])?, "true");
    assert!(
        shop.inspect().is_err(),
        "展開失敗を次回起動で成功扱いしない"
    );
    Ok(())
}

#[test]
fn a_filter_loaded_only_on_the_new_branch_cannot_be_started() -> Result<()> {
    let shop = Shop::init()?;
    let approved = shop.plan()?;
    let extra = shop.source.join(".git/extra");
    fs::write(&extra, "[filter \"books\"]\n\tsmudge = echo called\n")?;
    shop.run(&["config", "includeIf.onbranch:orders/**.path", text(&extra)?])?;
    assert!(shop.plan().is_err());
    assert!(create(&shop.cfg, &approved).is_err());
    assert!(!shop.root.exists());
    assert!(shop.run(&["branch", "--list", BRANCH])?.is_empty());
    Ok(())
}

#[test]
fn a_registered_but_unpopulated_checkout_cannot_be_resumed() -> Result<()> {
    let shop = Shop::init()?;
    shop.run(&[
        "worktree",
        "add",
        "--no-checkout",
        "-b",
        BRANCH,
        text(&shop.root)?,
        BASE,
    ])?;
    assert!(shop.inspect().is_err());
    Ok(())
}

#[test]
fn cannot_replace_a_branch_directory_or_a_stale_approved_plan() -> Result<()> {
    let shop = Shop::init()?;
    let approved = shop.plan()?;
    for invalid in [
        "HEAD",
        "refs/heads/shelves",
        "shelves~1",
        "--detach",
        "refs/remotes/origin/shelves",
    ] {
        assert!(plan(&shop.cfg, &shop.source, &shop.root, BRANCH, invalid).is_err());
    }
    assert!(
        plan(
            &shop.cfg,
            &shop.source,
            &shop.source.join("orders"),
            BRANCH,
            BASE
        )
        .is_err()
    );
    assert!(plan(&shop.cfg, &shop.source, &shop.root, "--force", BASE).is_err());
    shop.run(&["branch", "stock"])?;
    for branch in ["stock", "stock/books", BASE] {
        assert!(plan(&shop.cfg, &shop.source, &shop.root, branch, BASE).is_err());
    }
    shop.run(&["commit", "--allow-empty", "-qm", "refresh shelves"])?;
    assert!(create(&shop.cfg, &approved).is_err());
    assert!(!shop.root.exists());
    let approved = shop.plan()?;
    fs::create_dir(&shop.root)?;
    assert!(create(&shop.cfg, &approved).is_err());
    assert!(fs::read_dir(&shop.root)?.next().is_none());
    assert!(shop.run(&["branch", "--list", BRANCH])?.is_empty());
    Ok(())
}

#[test]
fn copied_pointer_other_repository_and_switched_branch_are_not_the_checkout() -> Result<()> {
    let shop = Shop::init()?;
    let checked = create(&shop.cfg, &shop.plan()?)?;
    let other = Shop::init()?;
    assert!(inspect(&shop.cfg, &other.source, &shop.root, BRANCH, BASE).is_err());
    assert!(current_branch(&shop.cfg, &shop.root).is_err());
    fs::create_dir(&other.root)?;
    fs::copy(shop.root.join(".git"), other.root.join(".git"))?;
    assert!(inspect(&shop.cfg, &shop.source, &other.root, BRANCH, BASE).is_err());
    let mut changed = checked.clone();
    changed.admin = other.root.clone();
    assert!(validate(&shop.cfg, &changed).is_err());
    let back = checked.admin.join("gitdir");
    let original = fs::read(&back)?;
    fs::write(&back, text(&other.root.join(".git"))?)?;
    assert!(validate(&shop.cfg, &checked).is_err());
    fs::write(&back, original)?;
    git(&shop.cfg, &shop.root, &["checkout", "-qb", "other-orders"])?;
    assert!(validate(&shop.cfg, &checked).is_err());
    Ok(())
}

#[test]
fn symlink_cannot_be_used_to_redirect_an_existing_or_planned_checkout() -> Result<()> {
    let shop = Shop::init()?;
    let link = shop.root.with_file_name("shortcut");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&shop.root, &link)?;
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(&shop.root, &link) {
        // 開発者モードが無い端末でも実際のジャンクションで照合する。
        if error.raw_os_error() != Some(1314) {
            return Err(error.into());
        }
        let result = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&shop.root)
            .quiet()
            .output()?;
        assert!(result.status.success());
    }
    assert!(plan(&shop.cfg, &shop.source, &link, BRANCH, BASE).is_err());
    let checked = create(&shop.cfg, &shop.plan()?)?;
    assert!(inspect(&shop.cfg, &shop.source, &link, BRANCH, BASE).is_err());
    assert!(
        plan(
            &shop.cfg,
            &shop.source,
            &link.join("shelves"),
            "stock",
            BASE
        )
        .is_err()
    );
    validate(&shop.cfg, &checked)
}

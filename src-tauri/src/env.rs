//! claude の実行環境の解決。担当: Agent B（claude engine）
//! Finder から起動したアプリは PATH が最小限なので、ログインシェルの PATH を取り込む。

#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
use crate::models::AgentProvider;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg_attr(windows, allow(dead_code))]
const PATH_MARK_START: &str = "__BELPH_PATH__";
#[cfg_attr(windows, allow(dead_code))]
const PATH_MARK_END: &str = "__END__";
#[cfg(unix)]
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// PATH の区切り
#[cfg(unix)]
const PATH_SEP: char = ':';
#[cfg(windows)]
const PATH_SEP: char = ';';
/// claude の実行ファイルの名前
#[cfg(unix)]
const CLAUDE_BIN: &str = "claude";
#[cfg(windows)]
const CLAUDE_BIN: &str = "claude.exe";
/// Windows でコンソールの窓を開かずに子プロセスを起こす指定
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 画面を持つアプリから子プロセスを起こす時の指定。Windows では子ごとにコンソールの窓が開くので、開かせない
pub trait Quiet {
    fn quiet(&mut self) -> &mut Self;
}

impl Quiet for std::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, CREATE_NO_WINDOW);
        self
    }
}

impl Quiet for tokio::process::Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

pub const CLAUDE_NOT_FOUND: &str = "claude コマンドが見つかりません。Claude Code をインストールしてください";

#[derive(Debug, Clone)]
pub struct ClaudeEnv {
    /// claude 実行ファイル。見つからなければ None
    pub claude_path: Option<PathBuf>,
    /// 子プロセスに渡す PATH
    pub path_var: String,
    pub home: PathBuf,
}

impl ClaudeEnv {
    /// ログインシェルから PATH を得て claude を探す（同期。起動時に1回）
    pub fn resolve() -> ClaudeEnv {
        #[cfg(unix)]
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        #[cfg(windows)]
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\"));
        // Windows のアプリは、どこから起動しても利用者の PATH を受け継ぐ。よくある導入先だけ足す
        #[cfg(windows)]
        let path_var = fallback_path(&std::env::var("PATH").unwrap_or_default(), &home);
        #[cfg(unix)]
        let path_var = match login_shell_path() {
            Some(p) => p,
            None => {
                log::warn!("ログインシェルから PATH を取得できませんでした。既定の PATH を使います");
                fallback_path(&std::env::var("PATH").unwrap_or_default(), &home)
            }
        };
        let claude_path = find_claude(&path_var, &home, |p| p.is_file());
        log::info!("claude: {claude_path:?}");
        ClaudeEnv { claude_path, path_var, home }
    }

    /// テスト用: claude なし
    #[cfg(test)]
    pub fn for_tests() -> ClaudeEnv {
        ClaudeEnv {
            claude_path: None,
            // gh などを見つけさせない（テストから GitHub に書き込まない）
            path_var: "/nonexistent-belph-test-path".into(),
            home: std::env::temp_dir(),
        }
    }

    /// PATH を設定済みの claude コマンド。claude が無ければエラー（日本語で導入方法を案内する文言）
    pub fn claude_command(&self) -> anyhow::Result<tokio::process::Command> {
        let path = self.claude_path.as_ref().ok_or_else(|| anyhow::anyhow!(CLAUDE_NOT_FOUND))?;
        Ok(self.with_env(tokio::process::Command::new(path)))
    }

    pub fn agent_command(&self, provider: AgentProvider) -> anyhow::Result<tokio::process::Command> {
        if provider == AgentProvider::ClaudeCode {
            return self.claude_command();
        }
        let name = provider.command();
        let path = self.path_var.split(PATH_SEP).filter(|d| !d.is_empty())
            .map(Path::new).find_map(|dir| agent_executable(dir, provider))
            .ok_or_else(|| anyhow::anyhow!("{name} コマンドが見つかりません。{} をインストールしてください", provider.label()))?;
        let mut cmd = tokio::process::Command::new(std::path::absolute(path)?);
        cmd.env("PATH", &self.path_var).kill_on_drop(true).quiet();
        Ok(cmd)
    }

    /// 端末から起動された時と同じように、疑似端末の上で claude を動かすコマンド。
    /// claude --desktop は出力が端末でないと「非対話」として拒否するため、script(1) で端末を割り当てる
    #[cfg(unix)]
    pub fn claude_tty_command(&self) -> anyhow::Result<tokio::process::Command> {
        let path = self.claude_path.as_ref().ok_or_else(|| anyhow::anyhow!(CLAUDE_NOT_FOUND))?;
        let mut cmd = tokio::process::Command::new("/usr/bin/script");
        // -q: 開始・終了の案内を出さない。記録先は捨てる
        cmd.args(["-q", "/dev/null"]).arg(path);
        Ok(self.with_env(cmd))
    }

    /// 外部コマンド（gh など）の起動に使う名前。Unix では、子に渡す PATH（path_var）から探される
    #[cfg(unix)]
    pub fn program(&self, name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    /// Windows は名前だけで起動すると Belph 自身の PATH からも探すので、子に渡す PATH（path_var）の中の場所を先に決める。
    /// 無ければ、探索されない書き方（.\ 付き）にして起動を失敗させる
    #[cfg(windows)]
    pub fn program(&self, name: &str) -> PathBuf {
        let exe = format!("{name}.exe");
        self.path_var
            .split(PATH_SEP)
            .filter(|d| !d.is_empty())
            .map(|d| Path::new(d).join(&exe))
            .find(|p| p.is_file())
            .unwrap_or_else(|| Path::new(".").join(&exe))
    }

    fn with_env(&self, mut cmd: tokio::process::Command) -> tokio::process::Command {
        cmd.env("PATH", &self.path_var)
            .env("MCP_TOOL_TIMEOUT", "86400000")
            // -p では claude.ai コネクタとプラグインの重複除外が両側に効き、Notion・Slack などが消える（2.1.327 で確認）。
            // コネクタを読まなければプラグイン版が残る。Desktop で開く会話は Desktop が起動するので影響しない
            .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
            // Belph を Claude Code の中から起動した場合でも、子の claude を入れ子扱いさせない
            .env_remove("CLAUDECODE")
            .kill_on_drop(true)
            .quiet();
        cmd
    }
}

/// `$SHELL -ilc` でログインシェルの PATH を取る。rc の出力に混ざっても拾えるようマーカーで挟む
#[cfg(unix)]
fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    let script = format!("printf \"{PATH_MARK_START}%s{PATH_MARK_END}\" \"$PATH\"");
    let mut child = std::process::Command::new(&shell)
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| log::warn!("{shell} を起動できません: {e}"))
        .ok()?;
    let deadline = Instant::now() + SHELL_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            Ok(None) => {
                log::warn!("{shell} が {}秒以内に終わりませんでした", SHELL_TIMEOUT.as_secs());
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Err(e) => {
                log::warn!("{shell} の終了待ちに失敗: {e}");
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    parse_shell_path(&out)
}

/// シェル出力からマーカー間の PATH を取り出す。空なら None
#[cfg_attr(windows, allow(dead_code))]
pub fn parse_shell_path(output: &str) -> Option<String> {
    let start = output.rfind(PATH_MARK_START)? + PATH_MARK_START.len();
    let end = start + output[start..].find(PATH_MARK_END)?;
    let path = output[start..end].trim();
    (!path.is_empty()).then(|| path.to_string())
}

/// ログインシェルが使えない時の PATH: 現在の PATH + よくある導入先（重複は足さない）
pub fn fallback_path(current: &str, home: &Path) -> String {
    let mut dirs: Vec<String> = current.split(PATH_SEP).filter(|d| !d.is_empty()).map(String::from).collect();
    #[cfg(unix)]
    let extra = [home.join(".local/bin").to_string_lossy().into_owned(), home.join(".opencode/bin").to_string_lossy().into_owned(), "/opt/homebrew/bin".into(), "/usr/local/bin".into()];
    #[cfg(windows)]
    let extra = [home.join(".local").join("bin").to_string_lossy().into_owned()];
    for d in extra {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.join(&PATH_SEP.to_string())
}

#[cfg(unix)]
fn agent_executable(dir: &Path, provider: AgentProvider) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(provider.command());
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).then_some(path)
}

#[cfg(windows)]
fn agent_executable(dir: &Path, provider: AgentProvider) -> Option<PathBuf> {
    let native = dir.join(format!("{}.exe", provider.command()));
    if native.is_file() {
        return Some(native);
    }
    // npm の .cmd を経由せず、同梱の実行ファイルに標準入出力を直接つなぐ。
    let modules = dir.join("node_modules");
    match provider {
        AgentProvider::ClaudeCode => None,
        AgentProvider::OpenCode => {
            let path = modules.join("opencode-ai/bin/opencode.exe");
            path.is_file().then_some(path)
        }
        AgentProvider::Codex => {
            let (arch, target) = if cfg!(target_arch = "aarch64") {
                ("arm64", "aarch64-pc-windows-msvc")
            } else {
                ("x64", "x86_64-pc-windows-msvc")
            };
            let package = modules.join("@openai/codex");
            let vendor = format!("@openai/codex-win32-{arch}/vendor");
            [package.join("node_modules").join(&vendor), modules.join(vendor), package.join("vendor")]
                .into_iter().map(|dir| dir.join(target).join("bin/codex.exe")).find(|path| path.is_file())
        }
    }
}

pub const PSTACK_NOT_FOUND: &str =
    "pstack が入っていないか無効です。`claude plugin install pstack@cursor-plugins` で入れるか、pstack のスイッチを OFF にしてください";

/// pstack プラグインの poteto-mode スキル（SKILL.md）の場所。
/// Claude Code が記録するインストール先（~/.claude/plugins/installed_plugins.json）から探し、
/// ~/.claude/settings.json の enabledPlugins で無効にされていれば None
pub fn find_poteto_mode(home: &Path) -> Option<PathBuf> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let installed = read(home.join(".claude/plugins/installed_plugins.json"))?;
    let enabled = read(home.join(".claude/settings.json")).and_then(|s| s.get("enabledPlugins").cloned());
    installed
        .get("plugins")?
        .as_object()?
        .iter()
        .filter(|(key, _)| key.starts_with("pstack@"))
        .filter(|(key, _)| enabled.as_ref().and_then(|e| e.get(key.as_str())).and_then(|v| v.as_bool()) != Some(false))
        .flat_map(|(_, installs)| installs.as_array().into_iter().flatten())
        .filter_map(|i| i.get("installPath")?.as_str().map(|p| Path::new(p).join("skills/poteto-mode/SKILL.md")))
        .find(|p| p.is_file())
}

/// claude を PATH の各ディレクトリ → ~/.local/bin/claude → ~/.claude/local/claude の順で探す
pub fn find_claude(path_var: &str, home: &Path, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    path_var
        .split(PATH_SEP)
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(CLAUDE_BIN))
        .chain([home.join(".local/bin").join(CLAUDE_BIN), home.join(".claude/local").join(CLAUDE_BIN)])
        .find(|p| is_file(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_runs_without_claude_ai_connectors_so_plugin_mcp_survives() {
        let env = ClaudeEnv { claude_path: Some(PathBuf::from("/bin/echo")), ..ClaudeEnv::for_tests() };
        let cmd = env.claude_command().unwrap();
        let envs: Vec<_> = cmd.as_std().get_envs().collect();
        assert!(envs.contains(&(std::ffi::OsStr::new("ENABLE_CLAUDEAI_MCP_SERVERS"), Some(std::ffi::OsStr::new("false")))));
    }

    #[test]
    fn parse_shell_path_ignores_rc_noise_around_markers() {
        let out = "Welcome!\nnvm loaded\n__BELPH_PATH__/opt/homebrew/bin:/usr/bin__END__";
        assert_eq!(parse_shell_path(out).as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
    }

    #[test]
    fn parse_shell_path_none_without_markers_or_when_empty() {
        assert_eq!(parse_shell_path("/usr/bin"), None);
        assert_eq!(parse_shell_path("__BELPH_PATH____END__"), None);
        assert_eq!(parse_shell_path("__BELPH_PATH__/usr/bin"), None);
    }

    #[cfg(unix)]
    #[test]
    fn fallback_path_appends_common_dirs_without_duplicates() {
        let p = fallback_path("/usr/bin:/opt/homebrew/bin", Path::new("/Users/me"));
        assert_eq!(p, "/usr/bin:/opt/homebrew/bin:/Users/me/.local/bin:/Users/me/.opencode/bin:/usr/local/bin");
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_the_path_is_split_at_semicolons_and_claude_is_an_exe() {
        let home = Path::new(r"C:\Users\me");
        let p = fallback_path(r"C:\Windows;C:\Program Files\GitHub CLI", home);
        assert_eq!(p, r"C:\Windows;C:\Program Files\GitHub CLI;C:\Users\me\.local\bin", "ドライブ名の : で切らない");
        assert_eq!(fallback_path(&p, home), p, "同じ場所を2度足さない");

        let in_path = find_claude(r"C:\a;C:\b", home, |p| p == Path::new(r"C:\b\claude.exe"));
        assert_eq!(in_path, Some(PathBuf::from(r"C:\b\claude.exe")));
        let local = find_claude(r"C:\a", home, |p| p == home.join(".local/bin").join("claude.exe"));
        assert_eq!(local, Some(home.join(".local/bin").join("claude.exe")));
        assert_eq!(find_claude(r"C:\a", home, |_| false), None);
    }

    #[cfg(unix)]
    #[test]
    fn find_claude_prefers_path_then_known_install_locations() {
        let home = Path::new("/Users/me");
        let in_path = find_claude("/a:/b", home, |p| p == Path::new("/b/claude") || p.ends_with(".local/bin/claude"));
        assert_eq!(in_path, Some(PathBuf::from("/b/claude")));

        let local = find_claude("/a", home, |p| p == Path::new("/Users/me/.claude/local/claude"));
        assert_eq!(local, Some(PathBuf::from("/Users/me/.claude/local/claude")));

        assert_eq!(find_claude("/a", home, |_| false), None);
    }

    #[test]
    fn find_poteto_mode_uses_the_recorded_install_path_unless_disabled() {
        let home = tempfile::tempdir().unwrap();
        let install = home.path().join("plugins-cache/pstack/0.15.50");
        std::fs::create_dir_all(install.join("skills/poteto-mode")).unwrap();
        std::fs::create_dir_all(home.path().join(".claude/plugins")).unwrap();
        assert_eq!(find_poteto_mode(home.path()), None, "未インストール");

        let installed = serde_json::json!({ "version": 2, "plugins": {
            "other@x": [{ "installPath": "/nowhere" }],
            "pstack@cursor-plugins": [{ "scope": "user", "installPath": install }],
        }});
        std::fs::write(home.path().join(".claude/plugins/installed_plugins.json"), installed.to_string()).unwrap();
        assert_eq!(find_poteto_mode(home.path()), None, "SKILL.md が無い");

        let skill = install.join("skills/poteto-mode/SKILL.md");
        std::fs::write(&skill, "# Poteto mode").unwrap();
        assert_eq!(find_poteto_mode(home.path()), Some(skill.clone()));

        let settings = home.path().join(".claude/settings.json");
        std::fs::write(&settings, r#"{"enabledPlugins":{"pstack@cursor-plugins":false}}"#).unwrap();
        assert_eq!(find_poteto_mode(home.path()), None, "無効にされている");
        std::fs::write(&settings, r#"{"enabledPlugins":{"pstack@cursor-plugins":true}}"#).unwrap();
        assert_eq!(find_poteto_mode(home.path()), Some(skill));
    }

    #[test]
    fn claude_command_errors_with_install_guide_when_missing() {
        let err = ClaudeEnv::for_tests().claude_command().unwrap_err();
        assert!(err.to_string().contains("Claude Code をインストール"));
    }
}

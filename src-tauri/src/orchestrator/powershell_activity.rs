//! 作業履歴用。コマンドの実行・承認・検証には使わず、引数を含まない固定の名前だけを返す。
use serde_json::Value;

const SHELL: &str = r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe""#;
const ESCAPED: &str = r#""C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe""#;
const GENERIC: &str = "PowerShell で実行";

pub(super) fn label(command: &str, actions: &Value) -> Option<&'static str> {
    let (shell, body) = command.split_once(" -Command '")?;
    if !shell.eq_ignore_ascii_case(SHELL) && !shell.eq_ignore_ascii_case(ESCAPED) {
        return None;
    }
    let body = body.strip_suffix('\'')?;
    if command.len() > 4096 || body.contains('\'') {
        return Some(GENERIC);
    }
    // 同じコマンドの再掲以外に別の操作や対象が添えられているときは断定しない。
    if !actions.is_null()
        && !matches!(actions.as_array().map(Vec::as_slice), Some([entry])
        if entry["type"] == "unknown" && entry.as_object().is_some_and(|o| o.len() == 2)
        && (entry["command"] == command || entry["command"] == body))
    {
        return Some(GENERIC);
    }
    Some(operation(body).unwrap_or(GENERIC))
}

fn operation(body: &str) -> Option<&'static str> {
    if matches!(
        body,
        "git worktree list\ngit rev-parse --show-toplevel\ngit status --short"
            | "git worktree list\r\ngit rev-parse --show-toplevel\r\ngit status --short"
    ) {
        return Some("Git · 作業ツリーと変更ファイルを確認");
    }
    // 変数、引用符、複合コマンド、リダイレクト、制御文字などを解釈しない。
    if !body
        .chars()
        .all(|c| c.is_alphanumeric() || r" -_./\:=".contains(c))
    {
        return None;
    }
    let words: Vec<_> = body.split(' ').collect();
    if words.contains(&"") {
        return None;
    }
    match words.as_slice() {
        ["git", args @ ..] => git(args),
        ["pnpm" | "pnpm.cmd", "test", ..] => Some("pnpm test"),
        ["cargo", "test", ..] => Some("cargo test"),
        ["Get-Content", _, ..] => Some("PowerShell · 内容を読み取り"),
        ["Get-ChildItem", ..] => Some("PowerShell · 項目を一覧表示"),
        ["Select-String", _, ..] => Some("PowerShell · 文字列を検索"),
        ["Test-Path", _, ..] => Some("PowerShell · パスを確認"),
        _ => None,
    }
}

fn git(args: &[&str]) -> Option<&'static str> {
    let args = match args {
        ["-C", path, rest @ ..] if drive_path(path) => rest,
        _ => args,
    };
    match args {
        ["worktree", "list"] => Some("Git · 作業ツリーの一覧を確認"),
        ["worktree", "add", "-b", branch, path, start]
        | [
            "-c",
            "core.autocrlf=input",
            "worktree",
            "add",
            "-b",
            branch,
            path,
            start,
        ] if *branch != "HEAD" && simple_ref(branch) && drive_path(path) && simple_ref(start) => {
            Some("Git · 新しいブランチで作業ツリーを作成")
        }
        ["status", flags @ ..]
            if flags
                .iter()
                .all(|s| matches!(*s, "-s" | "-sb" | "--short" | "--branch" | "--porcelain")) =>
        {
            Some("Git · 変更状況を確認")
        }
        ["diff", args @ ..]
            if args.iter().copied().take_while(|s| *s != "--").all(|s| {
                matches!(
                    s,
                    "--stat"
                        | "--shortstat"
                        | "--name-only"
                        | "--name-status"
                        | "--cached"
                        | "--staged"
                        | "--check"
                )
            }) =>
        {
            Some("Git · 差分を確認")
        }
        _ => None,
    }
}

fn drive_path(path: &str) -> bool {
    let Some((drive, tail)) = path.split_once(":/") else {
        return false;
    };
    drive.len() == 1
        && drive.as_bytes()[0].is_ascii_alphabetic()
        && tail.split('/').all(|p| {
            !p.is_empty()
                && !p.ends_with('.')
                && !p.eq_ignore_ascii_case(".git")
                && !p.contains([':', '\\', '='])
        })
}

fn simple_ref(name: &str) -> bool {
    !name.contains("..")
        && name.split('/').all(|p| {
            !p.is_empty()
                && !p.starts_with(['.', '-'])
                && !p.ends_with('.')
                && !p.ends_with(".lock")
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        })
}

#[cfg(test)]
mod tests {
    use super::super::{clip, worker_activity};
    use super::{ESCAPED, GENERIC, SHELL};
    use serde_json::{Value, json};

    const LIST: &str = "git -C D:/books/shop worktree list";
    const ADD: &str =
        "git -C D:/books/shop -c core.autocrlf=input worktree add -b orders D:/books/orders main";
    const CHECK: &str = "git worktree list\ngit rev-parse --show-toplevel\ngit status --short";

    fn activity(command: &str, actions: Value) -> String {
        worker_activity("Bash", &json!({"command":command,"commandActions":actions})).unwrap()
    }

    #[test]
    fn powershell_activity_distinguishes_worktree_operations_without_recording_targets() {
        for (body, expected) in [
            (LIST, "Git · 作業ツリーの一覧を確認"),
            (ADD, "Git · 新しいブランチで作業ツリーを作成"),
            (CHECK, "Git · 作業ツリーと変更ファイルを確認"),
            (
                &CHECK.replace('\n', "\r\n"),
                "Git · 作業ツリーと変更ファイルを確認",
            ),
            ("git status --short", "Git · 変更状況を確認"),
            ("git diff --cached -- books.txt", "Git · 差分を確認"),
            ("cargo test --lib -- orders", "cargo test"),
            ("pnpm test --filter orders", "pnpm test"),
            (
                "Get-Content -Encoding UTF8 D:/books/orders.txt",
                "PowerShell · 内容を読み取り",
            ),
            (r"Get-ChildItem D:\books", "PowerShell · 項目を一覧表示"),
            (
                "Select-String -Pattern books -Path orders.txt",
                "PowerShell · 文字列を検索",
            ),
            ("Test-Path D:/books/stock", "PowerShell · パスを確認"),
        ] {
            for shell in [SHELL, ESCAPED] {
                let command = format!("{shell} -Command '{body}'");
                assert_eq!(activity(&command, Value::Null), expected);
                for same in [command.as_str(), body] {
                    assert_eq!(
                        activity(&command, json!([{"type":"unknown","command":same}])),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn powershell_activity_never_exposes_an_unknown_body_or_a_partial_operation() {
        for body in [
            "books --token never-record",
            "git status; books",
            "git diff | more",
            "git status\nbooks",
            "git status > orders",
            "git diff --output=books",
            "git -C $env:SHOP worktree list",
            "git worktree add -B orders D:/books main",
            "git worktree add -b orders D:/books --force",
            "git -C D:/books/../orders worktree list",
            "Get-Content 'books'",
            "Get-Content books\u{202e}txt",
            "cargo test && books",
            "pnpm test $(books)",
            "git worktree list\ngit rev-parse --show-toplevel",
            &format!("{CHECK}\ngit status"),
            &format!("pnpm test {}", "x".repeat(4096)),
        ] {
            assert_eq!(
                activity(&format!("{ESCAPED} -Command '{body}'"), Value::Null),
                GENERIC
            );
        }
        for actions in [
            json!([{"type":"unknown","command":ADD}]),
            json!([{"type":"unknown","command":LIST,"path":"books"}]),
            json!([{"type":"unknown","command":LIST},{"type":"unknown","command":ADD}]),
            json!([{"type":"other","command":LIST}]),
        ] {
            assert_eq!(
                activity(&format!("{ESCAPED} -Command '{LIST}'"), actions),
                GENERIC
            );
        }
    }

    #[test]
    fn powershell_activity_only_replaces_known_wrappers() {
        for command in [
            "git worktree list".to_owned(),
            format!(r#""D:\books\powershell.exe" -Command '{LIST}'"#),
            format!("{SHELL} -NoProfile -Command '{LIST}'"),
            format!("{ESCAPED} -EncodedCommand '{LIST}'"),
            format!("{SHELL} -Command '{LIST}' extra"),
            format!("{} -Command '{LIST}'", ESCAPED.replacen("\\\\", "\\", 1)),
        ] {
            assert_eq!(activity(&command, Value::Null), clip(&command, 40));
        }
    }
}

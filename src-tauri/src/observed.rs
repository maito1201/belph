//! 実行役の自己申告と分けて、検証コマンドの終了通知だけを記録する。
use crate::stream::StreamEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    pub label: String,
    pub at: String,
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub outdated: bool,
    pub failed: bool,
    #[serde(default)]
    pub failure_count: u32,
    /// ボードを作る時だけ、同じ失敗系列の調査依頼から補う。
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub diagnosis_at: Option<String>,
    pub recovered: bool,
    #[serde(default)]
    pub carried: bool,
}

impl Check {
    pub fn summary(&self) -> String {
        if self.outdated {
            return format!("{} · 検証開始後にファイル変更あり", self.label);
        }
        let status = match (self.failed, self.exit_code) {
            (true, _) => "実行失敗",
            (_, Some(0)) => "正常終了",
            _ => "終了コード不明",
        };
        let code = self
            .exit_code
            .map_or(String::new(), |n| format!("（終了コード {n}）"));
        let failures = if self.failure_count >= 2 {
            format!(" · 同条件で{}回失敗", self.failure_count)
        } else { String::new() };
        format!("{} · {status}{code}{failures}", self.label)
    }
}

// 引数に認証情報が含まれても永続化しない。複合コマンドの終了値は個別の検証に帰属させない。
fn label(command: &str) -> Option<&'static str> {
    if command.len() > 4096
        || command.contains(['&', '|', ';', '>', '<', '\n', '\r', '`', '$', '(', ')'])
    {
        return None;
    }
    let command = command.trim();
    let command = command
        .split_once(" -lc ")
        .or_else(|| command.split_once(" -Command "))
        .filter(|(shell, _)| {
            matches!(
                shell.rsplit(['/', '\\']).next(),
                Some("bash" | "zsh" | "sh" | "powershell.exe" | "pwsh.exe" | "pwsh")
            )
        })
        .and_then(|(_, body)| {
            let quote = body.chars().next()?;
            if !matches!(quote, '\'' | '"') {
                return None;
            }
            let inner = body.strip_prefix(quote)?.strip_suffix(quote)?;
            (!inner.contains(quote)).then_some(inner)
        })
        .unwrap_or(command);
    [
        "cargo test",
        "cargo clippy",
        "cargo check",
        "cargo build",
        "cargo nextest run",
        "pnpm test",
        "pnpm lint",
        "pnpm build",
        "pnpm exec vitest run",
        "pnpm exec tsc",
        "pnpm.cmd test",
        "pnpm.cmd lint",
        "pnpm.cmd build",
        "pnpm.cmd exec vitest run",
        "npm test",
        "npm run test",
        "npm run build",
        "npm run lint",
        "npx vitest run",
        "npx tsc",
        "yarn test",
        "yarn build",
        "yarn lint",
        "bun test",
        "vitest run",
        "jest",
        "pytest",
        "python -m pytest",
        "python3 -m pytest",
        "go test",
        "go build",
        "dotnet test",
        "dotnet build",
        "mvn test",
        "gradle test",
        "./gradlew test",
        "make test",
    ]
    .into_iter()
    .find(|name| {
        command
            .strip_prefix(name)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
    })
}

/// SQLite だけに保存する照合値。ボードには Check のみを渡す。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredCheck {
    #[serde(flatten)]
    pub check: Check,
    #[serde(default)]
    fingerprint: Option<String>,
    #[serde(default)]
    pub failure_series: Option<String>,
    #[serde(default)]
    plain: bool,
}

impl StoredCheck {
    /// recovered は後続の正常終了にも残るため、失敗から切り替わった一度だけを数える。
    pub fn just_recovered(&self, previous: &[Self]) -> bool {
        self.check.recovered && self.check.exit_code == Some(0) && !self.check.failed
            && !self.check.outdated && !self.check.carried && self.fingerprint.is_some()
            && previous.iter().any(|old| old.check.failed && old.fingerprint == self.fingerprint)
    }

    /// 同じ条件の失敗が続く間は完了の差し戻しを繰り返さない。
    /// 正常終了を挟む、新しい条件で失敗する、検証後に編集する場合はもう一度確認する。
    pub fn new_concern(&self, previous: &[Self]) -> bool {
        let check = &self.check;
        !check.carried && (check.failed || check.outdated) && !previous.iter().any(|old|
            !old.check.carried && old.fingerprint == self.fingerprint && old.check.label == check.label
            && old.check.failed == check.failed && old.check.outdated == check.outdated)
    }
}

impl From<Check> for StoredCheck {
    fn from(check: Check) -> Self {
        Self {
            check,
            fingerprint: None,
            failure_series: None,
            plain: false,
        }
    }
}

/// 引数のないコマンドが一意に一致する時だけ自動で関連付ける。
/// 終了コードが確認できても、テストの内容や対象範囲まで保証するものではない。
pub fn link_checks(items: &mut [crate::models::Verification], slots: &[StoredCheck]) -> anyhow::Result<()> {
    use crate::models::VerificationOutcome::{Failed, Passed, Unverified};
    for item in items {
        let slot = if let Some(id) = &item.check_id {
            slots.iter().find(|s| s.check.check_id.as_ref() == Some(id) && !s.check.carried)
                .ok_or_else(|| anyhow::anyhow!("検証記録が更新されたか対象外です。get_task の observedChecks で今回の checkId を確認してください"))?
        } else {
            let mut matching = slots.iter().filter(|s| !s.check.carried
                && s.check.label.split(" #").next() == Some(item.method.as_str()));
            let Some(slot) = matching.next() else { continue };
            if !slot.plain || matching.next().is_some() || slot.check.check_id.is_none()
                || (!slot.check.failed && slot.check.exit_code.is_none()) || item.outcome == Unverified {
                continue;
            }
            slot
        };
        let check = &slot.check;
        if check.outdated {
            anyhow::bail!("{}。現在の状態で検証し直してください。影響外ならその根拠を evidence に書き、変更前の記録を今回の成功として使わないでください", check.summary());
        }
        if let Some(method) = label(&item.method)
            && check.label.split(" #").next() != Some(method) {
            anyhow::bail!("検証方法と指定した記録のコマンドが異なります。get_task で確認してください");
        }
        let agrees = match item.outcome {
            Passed => !check.failed && check.exit_code == Some(0),
            Failed => check.failed,
            Unverified => !check.failed && check.exit_code.is_none(),
        };
        if !agrees {
            anyhow::bail!("検証報告と実行記録が一致しません。{}。get_task の observedChecks を確認し、必要なら安全に再検証してください。別の確認なら方法と条件を具体的に書いてください", check.summary());
        }
        item.check_id.clone_from(&check.check_id);
    }
    Ok(())
}

#[derive(Default)]
pub struct Observer {
    scope: String,
    // 同じツールでも作業場所・引数の異なる確認で前の失敗を消さない。
    slots: Vec<StoredCheck>,
    claude: HashMap<String, (String, String, bool)>,
    edits: std::collections::HashSet<String>,
}

impl Observer {
    pub fn resume(
        task: i64,
        provider: &str,
        root: &std::path::Path,
        mut slots: Vec<StoredCheck>,
    ) -> Self {
        slots.retain(|item| item.check.failed || item.check.outdated);
        for item in &mut slots {
            item.check.carried = true;
        }
        Self {
            scope: serde_json::json!([task, provider, root.to_string_lossy()]).to_string(),
            slots,
            ..Default::default()
        }
    }

    pub fn handoff(&self) -> String {
        if self.slots.is_empty() {
            return String::new();
        }
        let failed = self
            .slots
            .iter()
            .map(|s| s.check.summary())
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "\n\n前回から未解決の検証記録 · {failed}。前回の経緯を調べ、必要な修正と安全な再検証を行ってください。別手段で確認した場合や意図した失敗なら、根拠を report の evidence に明記してください。"
        )
    }

    pub fn observe(&mut self, event: &StreamEvent) -> Option<Vec<StoredCheck>> {
        let changed = match event {
            StreamEvent::FilesChanged => true,
            StreamEvent::ToolUse { id, name, .. } if !id.is_empty()
                && matches!(name.as_str(), "Edit" | "Write" | "MultiEdit" | "NotebookEdit") => {
                if self.edits.len() < 128 {
                    self.edits.insert(id.clone());
                }
                return None;
            }
            StreamEvent::ToolResult { tool_use_id, is_error, .. } if self.edits.remove(tool_use_id) => !is_error,
            _ => false,
        };
        if changed {
            for (_, _, overlapped) in self.claude.values_mut() {
                *overlapped = true;
            }
            let mut dirty = false;
            for slot in &mut self.slots {
                if !slot.check.failed && !slot.check.outdated {
                    slot.check.outdated = true;
                    dirty = true;
                }
            }
            return dirty.then(|| {
                self.slots.sort_by_key(|slot| slot.check.outdated);
                self.slots.clone()
            });
        }
        let (command, cwd, code, failed, overlapped_edit) = match event {
            StreamEvent::CommandEnd {
                command,
                cwd,
                exit_code,
                failed, overlapped_edit,
            } => (command.clone(), cwd.clone(), *exit_code, *failed, *overlapped_edit),
            StreamEvent::ToolUse { id, name, input } if name == "Bash" && !id.is_empty() => {
                let command = input["command"].as_str()?;
                if label(command).is_some()
                    && self.claude.len() < 128
                    && input["run_in_background"] != true
                {
                    self.claude
                        .insert(id.clone(), (command.into(), directory(input), false));
                }
                return None;
            }
            StreamEvent::ToolResult {
                tool_use_id,
                is_error,
                ..
            } => {
                let (command, cwd, overlapped) = self.claude.remove(tool_use_id)?;
                (command, cwd, None, *is_error, overlapped)
            }
            _ => return None,
        };
        let base = label(&command)?;
        let plain = command.trim() == base;
        // 照合用。コマンド本体・引数・作業場所は保存しない。
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(&self.scope, command, cwd)).ok()?)
        );
        let prior = self
            .slots
            .iter()
            .position(|slot| slot.fingerprint.as_ref() == Some(&fingerprint));
        let failed = failed || code.is_some_and(|n| n != 0);
        let mut check = Check {
            check_id: Some(uuid::Uuid::new_v4().to_string()),
            outdated: overlapped_edit && !failed,
            at: crate::store::now_rfc3339(),
            failed,
            failure_count: u32::from(failed),
            diagnosis_at: None,
            exit_code: code,
            label: base.into(),
            recovered: false,
            carried: false,
        };
        let mut failure_series = None;
        if let Some(i) = prior {
            let old = &self.slots[i].check;
            check.label.clone_from(&old.label);
            // 失敗後に終了コードのない応答が来ても、成功を確認したとは言えない。
            let uncertain = code.is_none() || overlapped_edit;
            if !failed && ((old.failed && uncertain)
                || (old.outdated && old.exit_code.is_some() && code.is_none())) {
                return None;
            }
            check.recovered = !failed && !overlapped_edit && (old.failed || old.recovered);
            if old.failed || (!failed && old.recovered) {
                check.failure_count = old.failure_count.max(1).saturating_add(u32::from(failed));
                if failed {
                    failure_series.clone_from(&self.slots[i].failure_series);
                }
            }
            self.slots.remove(i);
        } else {
            if self.slots.len() >= 64 {
                return None;
            }
            // 再開時に成功分を除外すると番号が飛ぶので、未使用の名前を探す。
            let mut n = 1;
            while self.slots.iter().any(|s| s.check.label == check.label) {
                n += 1;
                check.label = format!("{base} #{n}");
            }
        }
        if failed && failure_series.is_none() {
            failure_series = Some(uuid::Uuid::new_v4().to_string());
        }
        self.slots.push(StoredCheck {
            failure_series,
            fingerprint: Some(fingerprint),
            plain,
            check,
        });
        Some(self.slots.clone())
    }
}

pub fn directory(input: &Value) -> String {
    input["cwd"]
        .as_str()
        .or_else(|| input["workdir"].as_str())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn end(command: &str, cwd: &str, code: i64) -> StreamEvent {
        StreamEvent::CommandEnd {
            overlapped_edit: false,
            command: command.into(),
            cwd: cwd.into(),
            exit_code: Some(code),
            failed: false,
        }
    }

    #[test]
    fn failure_series_match_only_identical_checks_and_reset_after_recovery() {
        let mut worker = Observer::default();
        let first = worker.observe(&end("pytest orders", "shop", 1)).unwrap();
        worker.observe(&end("pytest books", "shop", 1));
        worker.observe(&end("pytest orders", "other", 1));
        let second = worker.observe(&end("pytest orders", "shop", 2)).unwrap();
        assert_eq!(second.iter().map(|s| s.check.failure_count).collect::<Vec<_>>(), [1,1,2]);
        assert_eq!(first[0].failure_series, second[2].failure_series);
        let ok = worker.observe(&end("pytest orders", "shop", 0)).unwrap();
        assert!(ok[2].check.recovered);
        assert_eq!(ok[2].check.failure_count, 2);
        assert!(ok[2].failure_series.is_none());
        let again = worker.observe(&end("pytest orders", "shop", 1)).unwrap();
        assert_eq!(again[2].check.failure_count, 1);
        assert_ne!(again[2].failure_series, second[2].failure_series);
    }

    #[test]
    fn reruns_match_arguments_and_directory_without_storing_them() {
        let mut worker = Observer::default();
        for cmd in [
            "cargo test && echo ok",
            "npm test; exit 0",
            "cargo testing",
            "echo cargo test",
            "pytest | cat",
        ] {
            assert!(worker.observe(&end(cmd, "", 0)).is_none());
        }
        let cmd = "/bin/zsh -lc 'cargo test orders'";
        let first = worker.observe(&end(cmd, "store", 101)).unwrap();
        assert!(first[0].check.failed);
        worker
            .observe(&end("cargo test other", "store", 0))
            .unwrap();
        let next = worker.observe(&end(cmd, "warehouse", 0)).unwrap();
        assert_eq!(next.len(), 3);
        assert!(next[0].check.failed);
        let snapshot = serde_json::to_string(&next).unwrap();
        assert!(!snapshot.contains("orders") && !snapshot.contains("warehouse"));
        let fixed = worker.observe(&end(cmd, "store", 0)).unwrap();
        assert_eq!(fixed.len(), 3);
        assert!(fixed[2].check.recovered && !fixed[2].check.failed);
        assert_eq!(fixed[2].check.label, "cargo test");
        assert_ne!(first[0].check.check_id, fixed[2].check.check_id);
    }

    #[test]
    fn only_completed_edits_invalidate_checks_until_the_same_command_runs_again() {
        let mut worker = Observer::default();
        worker.observe(&end("cargo test", "", 0));
        worker.observe(&end("pytest", "", 1));
        for (id, is_error) in [("a", true), ("b", false)] {
            worker.observe(&StreamEvent::ToolUse {
                id: id.into(), name: "Write".into(), input: json!({}),
            });
            let next = worker.observe(&StreamEvent::ToolResult {
                tool_use_id: id.into(), is_error, text: String::new(),
            });
            assert_eq!(next.is_some(), !is_error);
        }
        assert!(worker.observe(&StreamEvent::FilesChanged).is_none());
        let slots = worker.observe(&end("pytest", "", 0)).unwrap();
        assert!(slots[0].check.outdated && !slots[0].check.failed);
        assert!(slots[1].check.recovered && !slots[1].check.outdated);
        let slots = worker.observe(&end("cargo test", "", 0)).unwrap();
        assert!(slots.iter().all(|slot| !slot.check.outdated));
    }

    #[test]
    fn concurrent_edit_neither_proves_success_nor_resolves_a_failure() {
        let mut worker = Observer::default();
        let mut overlap = end("cargo test", "", 0);
        if let StreamEvent::CommandEnd { overlapped_edit, .. } = &mut overlap {
            *overlapped_edit = true;
        }
        let first = worker.observe(&overlap).unwrap();
        assert!(first[0].check.outdated);
        let next = worker.observe(&end("cargo test", "", 0)).unwrap();
        assert!(!next[0].check.outdated);
        worker.observe(&end("cargo test", "", 1));
        assert!(worker.observe(&overlap).is_none());
        assert!(worker.slots[0].check.failed);
        let fixed = worker.observe(&end("cargo test", "", 0)).unwrap();
        assert!(fixed[0].check.recovered);
    }

    #[test]
    fn claude_parallel_edit_invalidates_only_checks_started_before_it() {
        let mut worker = Observer::default();
        for (id, name, command) in [("a", "Bash", "cargo test"), ("b", "Edit", ""), ("c", "Bash", "pytest")] {
            worker.observe(&StreamEvent::ToolUse {
                id: id.into(), name: name.into(), input: json!({"command":command}),
            });
            if id == "b" {
                worker.observe(&StreamEvent::ToolResult {
                    tool_use_id: id.into(), is_error: false, text: String::new(),
                });
            }
        }
        for id in ["c", "a"] {
            let slots = worker.observe(&StreamEvent::ToolResult {
                tool_use_id: id.into(), is_error: false, text: String::new(),
            }).unwrap();
            assert_eq!(slots.last().unwrap().check.outdated, id == "a");
        }
    }

    #[test]
    fn claude_correlates_tool_ids_and_never_invents_an_exit_code() {
        let mut worker = Observer::default();
        let result = |id: &str| StreamEvent::ToolResult {
            tool_use_id: id.into(),
            is_error: false,
            text: "failed 0".into(),
        };
        worker.observe(&StreamEvent::ToolUse {
            id: "a".into(),
            name: "Bash".into(),
            input: json!({"command":"pytest"}),
        });
        assert!(worker.observe(&result("b")).is_none());
        let checks = worker.observe(&result("a")).unwrap();
        assert_eq!(checks[0].check.exit_code, None);
        assert!(worker.observe(&result("a")).is_none());
    }
}

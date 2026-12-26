//! インストール済み CLI のモデル一覧と OpenCode のモデル設定。

use crate::mcp::McpScope;
use crate::models::AgentProvider;
use crate::runner::{self, ProcessMsg, RunControl, RunKind, RunMsg, RunSpec, SessionMode};
use crate::state::{Core, SharedCore};
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
pub struct AgentModel {
    pub id: String,
    pub label: String,
}

pub async fn list(core: &SharedCore, provider: AgentProvider) -> Result<Vec<AgentModel>> {
    let cwd = core.workspace_dir();
    std::fs::create_dir_all(&cwd)?;
    if provider == AgentProvider::OpenCode {
        let output = opencode_output(core, &cwd, &["models"]).await?;
        let models = output
            .lines()
            .filter_map(|line| {
                let id = line.trim();
                let (provider, model) = id.split_once('/')?;
                (!provider.is_empty() && !model.is_empty() && !id.chars().any(char::is_whitespace))
                    .then(|| AgentModel {
                        id: id.into(),
                        label: id.into(),
                    })
            })
            .collect();
        return Ok(models);
    }

    let spec = RunSpec {
        kind: RunKind::Secretary,
        cwd,
        session: SessionMode::Ephemeral,
        scope: McpScope::StartupCheck,
        name: None,
        prompt: None,
        append_system_prompt: None,
        model: None,
        stream_input: true,
        include_partial: false,
        can_ask: false,
    };
    let control = RunControl::new();
    let result = tokio::time::timeout(TIMEOUT, async {
        match provider {
            AgentProvider::ClaudeCode => claude_models(core, &spec, control.clone()).await,
            AgentProvider::Codex => {
                crate::agent_rpc::codex_model_catalog(core, &spec, control.clone()).await
            }
            AgentProvider::OpenCode => unreachable!(),
        }
    })
    .await;
    control.kill();
    result.context("モデル一覧の取得がタイムアウトしました")?
}

async fn claude_models(
    core: &Core,
    spec: &RunSpec,
    control: std::sync::Arc<RunControl>,
) -> Result<Vec<AgentModel>> {
    let mut cmd = core.env.claude_command()?;
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--tools",
        "",
    ]);
    let mut process = runner::spawn_process(cmd, AgentProvider::ClaudeCode, spec, true, control)?;
    let mut stdin = process
        .stdin
        .take()
        .context("Claude Code の stdin を取得できません")?;
    let request = json!({"type":"control_request", "request_id":"models", "request":{"subtype":"initialize"}});
    stdin.write_all(format!("{request}\n").as_bytes()).await?;
    while let Some(msg) = process.rx.recv().await {
        match msg {
            ProcessMsg::Line(line) => {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let response = &value["response"];
                if value["type"] != "control_response" || response["request_id"] != "models" {
                    continue;
                }
                if response["subtype"] == "success" {
                    return Ok(parse_models(
                        &response["response"]["models"],
                        "value",
                        "displayName",
                    ));
                }
                bail!(
                    "Claude Code のモデル一覧を取得できません（{}）",
                    response["error"].as_str().unwrap_or("初期化に失敗しました")
                );
            }
            ProcessMsg::Exited(RunMsg::Exited { stderr_tail, .. }) if !stderr_tail.is_empty() => {
                bail!("{stderr_tail}")
            }
            ProcessMsg::Exited(_) => break,
            ProcessMsg::Stderr(_) => {}
        }
    }
    bail!("Claude Code からモデル一覧が返りませんでした")
}

pub fn parse_models(value: &Value, id_key: &str, label_key: &str) -> Vec<AgentModel> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = item.get(id_key)?.as_str()?;
            let label = item[label_key].as_str().unwrap_or(id);
            Some(AgentModel {
                id: id.to_string(),
                label: label.to_string(),
            })
        })
        .collect()
}

pub async fn configured_opencode_model(core: &Core, cwd: &Path) -> Result<Option<String>> {
    let output = opencode_output(core, cwd, &["debug", "config"]).await?;
    let config: Value = serde_json::from_str(&output).context("OpenCode の設定を読み取れません")?;
    Ok(config["model"]
        .as_str()
        .filter(|model| !model.is_empty())
        .map(String::from))
}

async fn opencode_output(core: &Core, cwd: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = core.env.agent_command(AgentProvider::OpenCode)?;
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    let output = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .context("OpenCode の情報取得がタイムアウトしました")??;
    if !output.status.success() {
        bail!("OpenCode の情報を取得できません（{}）", output.status);
    }
    String::from_utf8(output.stdout).context("OpenCode の出力を読み取れません")
}

pub fn recent_opencode_models(home: &Path) -> Vec<String> {
    let state_dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    let Ok(bytes) = std::fs::read(state_dir.join("opencode/model.json")) else {
        return Vec::new();
    };
    let Ok(history) = serde_json::from_slice(&bytes) else {
        return Vec::new();
    };
    parse_opencode_recents(&history)
}

fn parse_opencode_recents(history: &Value) -> Vec<String> {
    history["recent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let provider = item["providerID"]
                .as_str()
                .filter(|value| !value.is_empty())?;
            let model = item["modelID"].as_str().filter(|value| !value.is_empty())?;
            Some(format!("{provider}/{model}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_recents_preserve_model_ids_with_slashes_and_provider_order() {
        let models = parse_opencode_recents(&json!({"recent":[
            {"providerID":"router", "modelID":"publisher/model:free"},
            {"providerID":"unknown"},
            {"providerID":"local", "modelID":"example"},
        ]}));
        assert_eq!(models, ["router/publisher/model:free", "local/example"]);
    }

    #[tokio::test]
    #[ignore = "インストール済み CLI が必要"]
    async fn installed_clis_return_model_catalogs_without_generating() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(
            crate::store::Store::open_in_memory().unwrap(),
            std::sync::Arc::new(crate::events::RecordingSink::default()),
            crate::env::ClaudeEnv::resolve(),
            dir.path().to_owned(),
        );
        for provider in [
            AgentProvider::ClaudeCode,
            AgentProvider::Codex,
            AgentProvider::OpenCode,
        ] {
            let models = list(&core, provider)
                .await
                .unwrap_or_else(|error| panic!("{}: {error:#}", provider.label()));
            assert!(!models.is_empty(), "{} の一覧が空です", provider.label());
            eprintln!("{}: {} モデル", provider.label(), models.len());
        }
    }
}

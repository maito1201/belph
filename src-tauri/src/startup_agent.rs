//! 初回起動に使うエージェントを、短い応答で確認する。

use crate::mcp::McpScope;
use crate::models::AgentProvider;
use crate::runner::{self, RunControl, RunKind, RunMsg, RunSpec, SessionMode};
use crate::state::{Core, SharedCore};
use crate::stream::StreamEvent;
use anyhow::{Context, Result, bail};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

const CANDIDATES: [AgentProvider; 3] = [
    AgentProvider::ClaudeCode,
    AgentProvider::Codex,
    AgentProvider::OpenCode,
];
const RESPONSE: &str = "BELPH_READY";
const TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const ERROR_PREFIX: &str = "初回起動で応答できる AI エージェントが見つかりませんでした";

pub fn prepare(core: &Core) -> Result<()> {
    let settings = core.store.get_settings()?;
    if settings.needs_startup_agent_check() {
        core.startup_agent_check.send_replace(true);
        core.update_engine(|engine| engine.startup_agent = Some(CANDIDATES[0]));
    } else if let Err(error) = core.env.agent_command(settings.agent_provider) {
        core.update_engine(|engine| engine.last_error = Some(format!("{error:#}")));
    }
    Ok(())
}

pub async fn wait(core: &Core) {
    let mut check = core.startup_agent_check.subscribe();
    while *check.borrow_and_update() && check.changed().await.is_ok() {}
}

pub fn finish(core: &Core, error: Option<String>) {
    core.update_engine(|engine| {
        engine.startup_agent = None;
        if error.is_some() {
            engine.last_error = error;
        }
    });
    core.startup_agent_check.send_replace(false);
}

pub async fn run(core: &SharedCore) {
    let probe_core = core.clone();
    check_candidates(core, move |provider, control| {
        let core = probe_core.clone();
        async move { probe(&core, provider, control).await.map(drop) }
    })
    .await;
}

async fn check_candidates<F: Future<Output = Result<()>>>(
    core: &SharedCore,
    mut check: impl FnMut(AgentProvider, Arc<RunControl>) -> F,
) {
    let mut active = core.startup_agent_check.subscribe();
    let mut errors = Vec::new();
    let mut saving_error = None;
    for provider in CANDIDATES {
        if !*active.borrow_and_update() {
            break;
        }
        core.update_engine(|engine| engine.startup_agent = Some(provider));
        let control = RunControl::new();
        let result = tokio::select! {
            biased;
            _ = active.changed() => None,
            result = check(provider, control.clone()) => Some(result),
        };
        control.kill();
        match result {
            None => break,
            Some(Ok(())) => {
                match core.store.select_startup_agent(provider) {
                    Ok(true) => {
                        log::info!("初回起動で {} を選択しました", provider.label());
                        core.emit_settings();
                    }
                    Ok(false) => {}
                    Err(e) => {
                        saving_error = Some(format!("AI エージェントの設定を保存できません: {e:#}"))
                    }
                }
                break;
            }
            Some(Err(error)) => {
                let reason = format!("{error:#}");
                log::info!(
                    "初回起動の確認で {} が応答できませんでした: {reason}",
                    provider.label()
                );
                errors.push(format!(
                    "{}（{}）",
                    provider.label(),
                    crate::orchestrator::clip(&reason, 120)
                ));
            }
        }
    }
    if *active.borrow() && errors.len() == CANDIDATES.len() {
        saving_error = Some(format!(
            "{ERROR_PREFIX}。{}。設定からエージェントを選べます。",
            errors.join("、")
        ));
    }
    finish(core, saving_error);
}

pub async fn check_model(core: &SharedCore, provider: AgentProvider) -> Result<String> {
    let control = RunControl::new();
    let result = probe(core, provider, control.clone()).await;
    control.kill();
    result
}

async fn probe(
    core: &SharedCore,
    provider: AgentProvider,
    control: Arc<RunControl>,
) -> Result<String> {
    let settings = core.store.get_settings()?;
    let model = settings.agent_model(provider, true);
    let spec = RunSpec {
        kind: RunKind::Secretary,
        cwd: core.workspace_dir(),
        prompt: Some(format!(
            "Reply with exactly {RESPONSE}. Do not use any tools."
        )),
        session: SessionMode::Ephemeral,
        name: None,
        append_system_prompt: None,
        scope: McpScope::StartupCheck,
        model,
        stream_input: false,
        include_partial: false,
        can_ask: false,
    };
    let mut running = runner::spawn_with_core(core, provider, &spec, control)?;
    tokio::time::timeout(TIMEOUT, async {
        let mut model = String::new();
        while let Some(msg) = running.rx.recv().await {
            match msg {
                RunMsg::Event(StreamEvent::Init { model: actual, .. }) => model = actual,
                RunMsg::Event(StreamEvent::Result { ok: true, text, .. })
                    if text.contains(RESPONSE) =>
                {
                    return Ok(model);
                }
                RunMsg::Event(StreamEvent::Result {
                    ok: false, text, ..
                }) if !text.trim().is_empty() => bail!("{text}"),
                RunMsg::Exited {
                    code, stderr_tail, ..
                } => {
                    if let Some(reason) = stderr_tail
                        .lines()
                        .rev()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                    {
                        bail!("{reason}");
                    }
                    bail!(
                        "確認用の応答を受け取れませんでした（終了コード {}）",
                        code.map_or("不明".into(), |code| code.to_string())
                    );
                }
                _ => {}
            }
        }
        bail!("確認用の応答を受け取れませんでした")
    })
    .await
    .context("応答確認がタイムアウトしました")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_start_checks_agents_in_order_and_stops_at_the_first_reply() {
        let (core, _) = crate::state::testing::core_with_sink();
        prepare(&core).unwrap();
        let mut attempted = Vec::new();
        check_candidates(&core, |provider, _| {
            attempted.push(provider);
            std::future::ready(if provider == AgentProvider::ClaudeCode {
                Err(anyhow::anyhow!("確認できませんでした"))
            } else {
                Ok(())
            })
        })
        .await;
        assert_eq!(attempted, [AgentProvider::ClaudeCode, AgentProvider::Codex]);
        assert_eq!(
            core.store.get_settings().unwrap().agent_provider,
            AgentProvider::Codex
        );
        assert!(
            !core
                .store
                .get_settings()
                .unwrap()
                .needs_startup_agent_check()
        );
        assert!(core.engine.lock().unwrap().startup_agent.is_none());
    }

    #[tokio::test]
    async fn all_failed_checks_show_an_error_and_can_be_retried_at_next_startup() {
        let (core, _) = crate::state::testing::core_with_sink();
        prepare(&core).unwrap();
        let mut attempted = Vec::new();
        check_candidates(&core, |provider, _| {
            attempted.push(provider);
            std::future::ready(Err(anyhow::anyhow!("起動できませんでした")))
        })
        .await;
        assert_eq!(attempted, CANDIDATES);
        assert!(
            core.store
                .get_settings()
                .unwrap()
                .needs_startup_agent_check()
        );
        let engine = core.engine.lock().unwrap();
        assert!(engine.startup_agent.is_none());
        assert!(
            engine
                .last_error
                .as_deref()
                .unwrap()
                .starts_with(ERROR_PREFIX)
        );
    }

    #[tokio::test]
    async fn startup_check_does_not_overwrite_a_manual_choice() {
        let (core, _) = crate::state::testing::core_with_sink();
        prepare(&core).unwrap();
        check_candidates(&core, |_, _| {
            std::future::ready(
                crate::commands::apply_settings_patch(
                    &core,
                    crate::models::SettingsPatch {
                        agent_provider: Some(AgentProvider::OpenCode),
                        ..Default::default()
                    },
                )
                .map(drop),
            )
        })
        .await;
        assert_eq!(
            core.store.get_settings().unwrap().agent_provider,
            AgentProvider::OpenCode
        );
        assert!(core.engine.lock().unwrap().startup_agent.is_none());
    }

    #[tokio::test]
    #[ignore = "認証済みの CLI とモデル使用枠が必要"]
    async fn first_start_with_installed_agents() {
        let _ = env_logger::try_init();
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(
            crate::store::Store::open_in_memory().unwrap(),
            Arc::new(crate::events::RecordingSink::default()),
            crate::env::ClaudeEnv::resolve(),
            dir.path().to_path_buf(),
        );
        std::fs::create_dir_all(core.workspace_dir()).unwrap();
        crate::mcp::serve(core.clone()).await.unwrap();
        prepare(&core).unwrap();
        run(&core).await;
        let settings = core.store.get_settings().unwrap();
        assert!(
            !settings.needs_startup_agent_check(),
            "{:?}",
            core.engine.lock().unwrap().last_error
        );
        eprintln!(
            "初回起動で選ばれたエージェント: {}",
            settings.agent_provider.label()
        );
    }
}

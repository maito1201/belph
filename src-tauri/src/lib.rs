mod approvals;
mod agent_models;
mod agent_rpc;
mod automaton;
mod checklist;
mod commands;
mod desktop;
#[cfg(test)]
mod e2e;
mod env;
mod events;
mod file_comparison;
mod gate;
mod history;
mod mcp;
mod models;
mod observed;
mod orchestrator;
mod phases;
mod prompts;
mod runlog;
mod runner;
mod assistant;
mod sessions;
mod state;
mod startup_agent;
mod selection;
mod store;
mod stream;
mod taskdiff;
mod ticket_git;
mod ticket_workspace;
mod windows;
#[cfg(windows)]
mod winproc;
mod workflow;

use state::Core;
use std::sync::Arc;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let store = store::Store::open(&data_dir.join("belph.db"))?;
            let env = env::ClaudeEnv::resolve();
            let sink = Arc::new(events::TauriSink(app.handle().clone()));
            let core = Core::new(store, sink, env, data_dir);
            std::fs::create_dir_all(core.workspace_dir())?;
            startup_agent::prepare(&core)?;
            orchestrator::recover_on_startup(&core)?;
            app.manage(core.clone());
            windows::setup(app)?;

            tauri::async_runtime::spawn(async move {
                if let Err(e) = mcp::serve(core.clone()).await {
                    log::error!("mcp serve: {e:#}");
                    startup_agent::finish(&core, Some(format!("内部サーバーを起動できません: {e}")));
                    return;
                }
                startup_agent::run(&core).await;
                // Desktop の会話からチケットに報告できるようにする（失敗しても記録を読む判定で追える）
                let c = core.clone();
                tauri::async_runtime::spawn(async move {
                    if c.env.claude_path.is_some() && let Err(e) = desktop::register_mcp_server(&c).await {
                        log::error!("register desktop mcp: {e:#}");
                        c.update_engine(|s| s.last_error = Some(format!("{e:#}（Claude Desktop の会話からはチケットに報告できません）")));
                    }
                });
                automaton::spawn(core.clone());
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::get_agent_models,
            commands::check_agent_model,
            commands::check_pstack,
            commands::send_chat,
            commands::onboarding_say,
            commands::finish_onboarding,
            commands::decide_approval,
            commands::revoke_read,
            commands::schedule_resume_once,
            commands::schedule_resumes_once,
            commands::cancel_resume_once,
            commands::get_task_effort,
            commands::get_task_events,
            commands::get_task_diff,
            commands::get_task_workspace,
            commands::start_ticket,
            commands::get_pr_check,
            commands::get_checks,
            commands::get_automation_runs,
            commands::set_task_plan,
            commands::move_task,
            commands::stop_task,
            commands::message_task,
            commands::acknowledge_delivery_issue,
            commands::acknowledge_file_difference,
            commands::acknowledge_changes,
            commands::read_replies,
            commands::edit_instruction,
            commands::withdraw_instruction,
            commands::complete_task,
            commands::open_in_desktop,
            commands::update_settings,
            commands::set_mode,
            commands::take_ticket_request,
            commands::resize_mini,
            commands::save_workflow,
            commands::reset_workflow,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Reopen は macOS 専用のイベントなので、他の OS では app を使わない
            #[cfg(not(target_os = "macos"))]
            let _ = app;
            match event {
                // macOS で Dock アイコンを押したらボードを出す
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    let _ = windows::set_mode(app, "full");
                }
                // 終了時に claude を残さない（残すと再起動後に同じセッションが二重に走る）
                tauri::RunEvent::Exit => runner::kill_all_process_groups(),
                _ => {}
            }
        });
}

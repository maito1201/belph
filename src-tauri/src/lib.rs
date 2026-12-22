mod approvals;
mod automaton;
mod checklist;
mod commands;
mod desktop;
#[cfg(test)]
mod e2e;
mod env;
mod events;
mod gate;
mod history;
mod mcp;
mod models;
mod orchestrator;
mod phases;
mod prompts;
mod runner;
mod assistant;
mod sessions;
mod state;
mod store;
mod stream;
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
            if core.env.claude_path.is_none() {
                core.update_engine(|e| {
                    e.last_error = Some("claude コマンドが見つかりません。Claude Code をインストールしてください".into())
                });
            }
            orchestrator::recover_on_startup(&core)?;
            app.manage(core.clone());
            windows::setup(app)?;

            tauri::async_runtime::spawn(async move {
                if let Err(e) = mcp::serve(core.clone()).await {
                    log::error!("mcp serve: {e:#}");
                    core.update_engine(|s| s.last_error = Some(format!("内部サーバーを起動できません: {e}")));
                    return;
                }
                // Desktop の会話からチケットに報告できるようにする（失敗しても記録を読む判定で追える）
                let c = core.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = desktop::register_mcp_server(&c).await {
                        log::error!("register desktop mcp: {e:#}");
                        c.update_engine(|s| s.last_error = Some(format!("{e:#}（Claude Desktop の会話からはチケットに報告できません）")));
                    }
                });
                automaton::spawn(core.clone());
                // 秘書から話しかけるのは本当の初回（会話が空）だけ。インタビュー途中で再起動しても催促を重ねない
                let first_launch = core.store.list_chat(1).map(|c| c.is_empty()).unwrap_or(false);
                if first_launch && let Err(e) = assistant::kickoff(&core).await {
                    log::error!("secretary kickoff: {e:#}");
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::send_chat,
            commands::decide_approval,
            commands::get_task_events,
            commands::get_pr_check,
            commands::get_checks,
            commands::set_task_plan,
            commands::move_task,
            commands::stop_task,
            commands::complete_task,
            commands::open_in_desktop,
            commands::update_settings,
            commands::set_mode,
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

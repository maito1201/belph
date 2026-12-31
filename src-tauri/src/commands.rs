//! フロントエンドから呼ぶ Tauri コマンド。担当: Agent A（data & surface）
//! JS 側の引数名は camelCase（taskId 等）。エラーは日本語の String で返す。
//! 名前と引数は src/api/tauriClient.ts と一致させること。

use crate::models::*;
use crate::state::{Core, SharedCore};
use crate::{assistant, orchestrator, startup_agent, windows};
use tauri::State;

type CmdResult<T> = Result<T, String>;

/// 履歴（チケットの裏面）に出す件数
const TASK_EVENTS_LIMIT: i64 = 100;
/// 画面の初期表示に載せるチャットの件数
const CHAT_LIMIT: i64 = 200;

fn to_msg(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// 画面の初期表示に必要な全部を集める
pub fn build_snapshot(core: &Core) -> anyhow::Result<Snapshot> {
    let settings = core.store.get_settings()?;
    Ok(Snapshot {
        tasks: core.board_cards()?,
        approvals: core.approvals.pending(core)?,
        chat: core.store.list_chat(CHAT_LIMIT)?,
        sessions: core.sessions.lock().unwrap().clone(),
        engine: EngineState { secretary_busy: core.secretary.is_busy(), ..core.engine.lock().unwrap().clone() },
        default_auto_prompts: crate::prompts::default_auto_prompts(),
        workflow: crate::automaton::current_workflow(core)?,
        default_workflow: crate::workflow::default_workflow(),
        workflow_catalog: crate::workflow::catalog(&settings.phase_rules),
        settings,
    })
}

/// UI からの設定変更を反映して通知する。秘書の会話セッションは UI から変えさせない
pub fn apply_settings_patch(core: &Core, mut patch: SettingsPatch) -> anyhow::Result<Settings> {
    patch.secretary_session_id = None;
    let provider_selected = patch.agent_provider.is_some();
    let previous = core.store.get_settings()?;
    let settings = core.store.update_settings(patch)?;
    if provider_selected || previous.agent_model(previous.agent_provider, true) != settings.agent_model(settings.agent_provider, true) {
        let error = core.env.agent_command(settings.agent_provider).err().map(|e| format!("{e:#}"));
        let old_error = core.env.agent_command(previous.agent_provider).err().map(|e| format!("{e:#}"));
        core.update_engine(|engine| {
            engine.clear_rate_limit();
            engine.worker_waits.clear();
            engine.startup_waits.clear();
            if error.is_some() || engine.last_error == old_error || engine.last_error.as_deref().is_some_and(|e| e.starts_with("アシスタント") || e.starts_with(startup_agent::ERROR_PREFIX)) {
                engine.last_error = error;
            }
        });
    }
    core.emit_settings();
    if settings.agent_provider != previous.agent_provider {
        core.emit_tasks();
    }
    if provider_selected {
        core.startup_agent_check.send_replace(false);
    }
    Ok(settings)
}

/// オートメーションの図を確かめて保存し、画面に知らせる。None で既定の図に戻す
pub fn apply_workflow(core: &Core, wf: Option<crate::workflow::Workflow>) -> anyhow::Result<crate::workflow::Workflow> {
    let saved = match wf {
        Some(wf) => {
            let wf = crate::workflow::validate(wf)?;
            core.store.set_workflow(Some(&wf))?;
            wf
        }
        None => {
            core.store.set_workflow(None)?;
            crate::workflow::default_workflow()
        }
    };
    let flat = saved.flatten()?;
    core.update_engine(|engine| engine.refresh_resume_limit(&flat));
    // 停止時に保存した使用率にも、変更後の再開条件を反映する。
    core.emit_tasks();
    // 前の図で止まっていた新着も、新しい図に流し直す
    core.store.note_all_arrivals()?;
    core.sink.emit(crate::events::WORKFLOW_CHANGED, serde_json::json!(saved));
    Ok(saved)
}

/// 空白だけの発言は秘書に送らない
fn ensure_not_blank(text: &str) -> CmdResult<()> {
    if text.trim().is_empty() {
        return Err("メッセージが空です".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn get_snapshot(core: State<'_, SharedCore>) -> CmdResult<Snapshot> {
    build_snapshot(core.inner()).map_err(to_msg)
}

#[tauri::command]
pub async fn get_agent_models(core: State<'_, SharedCore>, provider: AgentProvider) -> CmdResult<Vec<crate::agent_models::AgentModel>> {
    crate::agent_models::list(core.inner(), provider).await.map_err(to_msg)
}

#[tauri::command]
pub async fn check_agent_model(core: State<'_, SharedCore>, provider: AgentProvider) -> CmdResult<String> {
    startup_agent::check_model(core.inner(), provider).await.map_err(to_msg)
}

#[tauri::command]
pub async fn check_pstack(core: State<'_, SharedCore>) -> CmdResult<crate::prompts::PstackCatalog> {
    let path = crate::prompts::checked_poteto_mode(&core.env.home).map_err(to_msg)?;
    Ok(crate::prompts::pstack_catalog(&path))
}

/// 秘書に話しかける
#[tauri::command]
pub async fn send_chat(core: State<'_, SharedCore>, text: String) -> CmdResult<()> {
    ensure_not_blank(&text)?;
    startup_agent::wait(core.inner()).await;
    assistant::send(core.inner(), text).await.map_err(to_msg)
}

/// 初期設定・パーソナライズ設定の対話の1手を送る。step は src/api/types.ts の OnboardingStep。
/// 返すのは、この手の番号。応答の進みは EngineState.onboarding_turn で知らせる
#[tauri::command]
pub async fn onboarding_say(core: State<'_, SharedCore>, step: String, asked: Option<String>, text: Option<String>) -> CmdResult<i64> {
    startup_agent::wait(core.inner()).await;
    assistant::onboarding_say(core.inner(), &step, asked, text).map_err(to_msg)
}

/// 初期設定を終える
#[tauri::command]
pub async fn finish_onboarding(core: State<'_, SharedCore>) -> CmdResult<Settings> {
    startup_agent::wait(core.inner()).await;
    assistant::finish_onboarding(core.inner()).await.map_err(to_msg)
}

#[tauri::command]
pub async fn decide_approval(
    core: State<'_, SharedCore>,
    id: String,
    allow: bool,
    message: Option<String>,
    repeat_read: Option<bool>,
    compare_read_id: Option<String>,
) -> CmdResult<()> {
    let core = core.inner();
    if let Some(grant_id) = compare_read_id.filter(|_| !allow) {
        core.approvals.decide_with_comparison(core, &id, false, message, repeat_read == Some(true), Some(&grant_id))
    } else if repeat_read == Some(true) {
        core.approvals.decide_scoped(core, &id, allow, message, true)
    } else {
        core.approvals.decide(core, &id, allow, message)
    }.map_err(to_msg)
}

#[tauri::command]
pub async fn revoke_read(core: State<'_, SharedCore>, task_id: i64, grant_id: String) -> CmdResult<()> {
    core.revoke_read(task_id, &grant_id).map_err(to_msg)
}

#[tauri::command]
pub async fn schedule_resume_once(
    core: State<'_, SharedCore>, task_id: i64, updated_at: String, reset_at: Option<i64>, replace_at: Option<String>,
) -> CmdResult<()> {
    if let Some(old) = replace_at {
        let reset = reset_at.ok_or("利用枠の更新時刻を確認してください")?;
        crate::store::resume_once::reschedule(core.inner(), task_id, &updated_at, &old, reset).map_err(to_msg)
    } else {
        crate::store::resume_once::schedule(core.inner(), task_id, &updated_at, reset_at).map_err(to_msg)
    }
}

#[tauri::command]
pub async fn schedule_resumes_once(
    core: State<'_, SharedCore>, items: Vec<crate::store::resume_once::ResumeItem>, reset_at: i64,
) -> CmdResult<()> {
    crate::store::resume_once::schedule_many(core.inner(), items, reset_at).map_err(to_msg)
}

#[tauri::command]
pub async fn cancel_resume_once(core: State<'_, SharedCore>, task_id: i64, at: String) -> CmdResult<()> {
    crate::store::resume_once::cancel(core.inner(), task_id, &at).map_err(to_msg)
}

#[tauri::command]
pub async fn get_task_effort(core: State<'_, SharedCore>) -> CmdResult<Vec<TaskEffort>> {
    let core = core.inner().clone();
    tokio::task::spawn_blocking(move || core.store.task_effort()).await.map_err(|e| e.to_string())?.map_err(to_msg)
}

#[tauri::command]
pub async fn get_task_events(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<Vec<TaskEvent>> {
    core.store.display_events(task_id, TASK_EVENTS_LIMIT).map_err(to_msg)
}

#[tauri::command]
pub async fn get_task_workspace(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<Option<crate::ticket_workspace::TaskWorkspace>> {
    let core = core.inner().clone();
    tokio::task::spawn_blocking(move || crate::ticket_workspace::view(&core,task_id))
        .await.map_err(|e| e.to_string())?.map_err(to_msg)
}

#[tauri::command]
pub async fn start_ticket(core: State<'_, SharedCore>, task_id: i64, updated_at: String, message: String, workspace: Option<crate::ticket_workspace::TaskWorkspace>) -> CmdResult<()> {
    let core = core.inner().clone();
    tokio::task::spawn_blocking(move || orchestrator::start_ticket(&core,task_id,&updated_at,&message,workspace.as_ref()))
        .await.map_err(|e| e.to_string())?.map_err(to_msg)
}

/// チケットの仕事で加わったコード差分。git を動かすので別スレッドで計算する
#[tauri::command]
pub async fn get_task_diff(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<TaskDiff> {
    let core = core.inner().clone();
    tokio::task::spawn_blocking(move || crate::taskdiff::get_task_diff(&core.store, task_id))
        .await
        .map_err(|e| format!("差分を取得できませんでした: {e}"))?
        .map_err(to_msg)
}

/// 検品のチケットの最新のチェックリストの結果（工場の行を開いた時に見せる）
#[tauri::command]
pub async fn get_pr_check(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<Option<PrCheck>> {
    core.store.latest_pr_check(task_id).map_err(to_msg)
}

/// 受け入れ要件の項目ごとの結果（開発ビューで段階ごとに ✓ ✗ を出す）。実行役が出したものと、確認役が PR に出したもの
#[tauri::command]
pub async fn get_checks(core: State<'_, SharedCore>) -> CmdResult<ChecksView> {
    crate::gate::checks_view(core.inner()).map_err(to_msg)
}

/// オートメーションの実行の記録（新しい順。ファンクションごとに直近の分）
#[tauri::command]
pub async fn get_automation_runs(core: State<'_, SharedCore>) -> CmdResult<Vec<AutomationRun>> {
    core.store.list_runs().map_err(to_msg)
}

/// 人が詳細パネルで、チケットが踏む段階の並びを決める・決め直す。plan は段階の決まりごと渡す（型から写したものも、その仕事だけのものも）。
/// phase は今の段階（省くと、今の段階が新しい並びにあればそのまま、無ければ最初の段階）
#[tauri::command]
pub async fn set_task_plan(core: State<'_, SharedCore>, task_id: i64, plan: Vec<PhaseRule>, phase: Option<DevPhase>) -> CmdResult<Task> {
    let core = core.inner();
    let task = core.store.get_task(task_id).map_err(to_msg)?.ok_or_else(|| format!("タスク #{task_id} が見つかりません"))?;
    if crate::gate::is_gate_or_fix(&task) {
        return Err("PR のレビュー・修正のチケットが踏む段階は変えられません（PR を出したチケットの段階で決まります）".into());
    }
    crate::phases::set_plan(core, task_id, plan, phase, "利用者").map_err(to_msg)
}

/// チケットのドラッグで並べ替える。before_id の直前へ（None なら列の末尾）。並び順が着手順になる
#[tauri::command]
pub async fn move_task(core: State<'_, SharedCore>, task_id: i64, before_id: Option<i64>) -> CmdResult<Task> {
    let core = core.inner();
    let task = core.store.move_task(task_id, before_id).map_err(|e| format!("{e:#}"))?;
    core.emit_tasks();
    Ok(task)
}

#[tauri::command]
pub async fn message_task(core: State<'_, SharedCore>, task_id: i64, message: String, target: orchestrator::MessageTarget, decision: Option<String>, guide: Option<String>, review: Option<crate::taskdiff::DiffReview>) -> CmdResult<()> {
    orchestrator::message_with_review(core.inner(), task_id, message, target, decision.as_deref(), guide.as_deref(), review).await.map_err(to_msg)
}

#[tauri::command]
pub async fn acknowledge_delivery_issue(core: State<'_, SharedCore>, task_id: i64, event_id: i64) -> CmdResult<()> {
    {
        // 復元元を確認してから再開を登録するまでの間に既読にしない。
        let lock = core.runs.report_lock(task_id);
        let _guard = lock.lock().unwrap();
        core.store.acknowledge_delivery_issue(task_id, event_id).map_err(to_msg)?;
    }
    core.emit_tasks();
    Ok(())
}

#[tauri::command]
pub async fn acknowledge_file_difference(core: State<'_, SharedCore>, task_id: i64, instruction_id: i64) -> CmdResult<()> {
    core.store.acknowledge_file_difference(task_id, instruction_id).map_err(to_msg)?;
    core.emit_tasks();
    Ok(())
}

#[tauri::command]
pub async fn acknowledge_changes(core: State<'_, SharedCore>, change_ids: Vec<i64>, check_ids: Option<Vec<i64>>) -> CmdResult<()> {
    core.store.acknowledge_changes(&change_ids, check_ids.as_deref().unwrap_or_default()).map_err(to_msg)?;
    core.emit_tasks();
    Ok(())
}

#[tauri::command]
pub async fn read_replies(core: State<'_, SharedCore>, task_id: i64, through: i64) -> CmdResult<()> {
    core.store.read_replies(task_id, through).map_err(to_msg)?;
    core.emit_tasks();
    Ok(())
}

#[tauri::command]
pub async fn edit_instruction(core: State<'_, SharedCore>, task_id: i64, event_id: i64, revision: i64, kind: String, text: String) -> CmdResult<()> {
    core.store.edit_instruction(task_id,event_id,revision,&kind,&text).map_err(to_msg)?;
    core.emit_tasks();
    Ok(())
}

#[tauri::command]
pub async fn withdraw_instruction(core: State<'_, SharedCore>, task_id: i64, event_id: i64, revision: Option<i64>) -> CmdResult<()> {
    core.store.withdraw_instruction_version(task_id,event_id,revision.unwrap_or_default()).map_err(to_msg)?;
    core.emit_tasks();
    Ok(())
}

/// 緊急停止（秘書を介さない直接操作）
#[tauri::command]
pub async fn stop_task(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<Task> {
    orchestrator::stop_task(core.inner(), task_id, Some("手動で停止しました".into()))
        .await
        .map_err(to_msg)
}

/// 手で完了にする（秘書を介さない直接操作）
#[tauri::command]
pub async fn complete_task(core: State<'_, SharedCore>, task_id: i64, expected_review: Option<ExpectedReview>) -> CmdResult<Task> {
    orchestrator::complete_task(core.inner(), task_id, expected_review).await.map_err(to_msg)
}

#[tauri::command]
pub async fn open_in_desktop(core: State<'_, SharedCore>, task_id: i64) -> CmdResult<Task> {
    orchestrator::open_in_desktop(core.inner(), task_id).await.map_err(to_msg)
}

#[tauri::command]
pub async fn update_settings(core: State<'_, SharedCore>, patch: SettingsPatch) -> CmdResult<Settings> {
    apply_settings_patch(core.inner(), patch).map_err(to_msg)
}

/// "mini" | "full"
#[tauri::command]
pub fn set_mode(app: tauri::AppHandle, mode: String, task_id: Option<i64>) -> CmdResult<()> {
    windows::set_mode_for_ticket(&app, &mode, task_id).map_err(to_msg)
}

#[tauri::command]
pub fn take_ticket_request(window: tauri::WebviewWindow, request: State<'_, windows::TicketRequest>) -> Option<i64> {
    if window.label() != windows::MAIN { return None; }
    request.take()
}

/// ミニ表示の大きさを中身に合わせる（右下を基準に）
#[tauri::command]
pub fn resize_mini(app: tauri::AppHandle, width: f64, height: f64) -> CmdResult<()> {
    windows::resize_mini(&app, width, height).map_err(to_msg)
}

#[tauri::command]
pub async fn save_workflow(core: State<'_, SharedCore>, workflow: crate::workflow::Workflow) -> CmdResult<crate::workflow::Workflow> {
    apply_workflow(core.inner(), Some(workflow)).map_err(to_msg)
}

#[tauri::command]
pub async fn reset_workflow(core: State<'_, SharedCore>) -> CmdResult<crate::workflow::Workflow> {
    apply_workflow(core.inner(), None).map_err(to_msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events;
    use crate::state::testing::core_with_sink;
    use serde_json::json;

    fn session(id: &str, task_id: Option<i64>) -> ClaudeSession {
        ClaudeSession {
            session_id: id.into(),
            pid: 42,
            cwd: "/tmp".into(),
            kind: "interactive".into(),
            name: None,
            status: "busy".into(),
            started_at: 0,
            task_id,
        }
    }

    #[test]
    fn snapshot_gathers_board_approvals_chat_sessions_settings_and_engine() {
        let (core, _sink) = core_with_sink();
        let open = core.store.create_task(NewTask { title: "PRレビュー".into(), ..Default::default() }).unwrap();
        let done = core.store.create_task(NewTask { title: "議事録".into(), ..Default::default() }).unwrap();
        core.store
            .update_task(done.id, TaskPatch { status: Some(TaskStatus::Done), ..Default::default() })
            .unwrap();
        let approval = Approval {
            id: "a1".into(),
            task_id: Some(open.id),
            requester: "worker".into(),
            tool_name: "Bash".into(),
            input: json!({ "command": "git push" }),
            summary: "Bash: git push".into(),
            status: ApprovalStatus::Pending,
            created_at: crate::store::now_rfc3339(),
            decided_at: None,
        };
        core.store.insert_approval(&approval).unwrap();
        core.store.add_chat(ChatRole::User, "おはよう").unwrap();
        core.store.add_chat(ChatRole::Assistant, "おはようございます").unwrap();
        *core.sessions.lock().unwrap() = vec![session("s1", Some(open.id))];
        core.update_engine(|e| {
            e.agents.insert("collector".into(), "収集役".into());
        });
        core.store
            .update_settings(SettingsPatch { work_profile: Some("開発".into()), ..Default::default() })
            .unwrap();

        let snap = build_snapshot(&core).unwrap();

        let ids: Vec<i64> = snap.tasks.iter().map(|t| t.task.id).collect();
        assert!(ids.contains(&open.id) && ids.contains(&done.id), "直近の完了もボードに載る: {ids:?}");
        assert_eq!(snap.approvals, vec![approval]);
        let chat: Vec<&str> = snap.chat.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(chat, vec!["おはよう", "おはようございます"], "古い順");
        assert_eq!(snap.sessions, vec![session("s1", Some(open.id))]);
        assert_eq!(snap.settings.work_profile, "開発");
        assert_eq!(snap.engine.agents.get("collector").map(String::as_str), Some("収集役"));
    }

    #[test]
    fn settings_patch_cannot_change_secretary_session_and_is_notified() {
        let (core, sink) = core_with_sink();
        core.store
            .update_settings(SettingsPatch { secretary_session_id: Some("keep".into()), ..Default::default() })
            .unwrap();

        let s = apply_settings_patch(
            &core,
            SettingsPatch {
                autopilot: Some(false),
                secretary_session_id: Some("".into()),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(!s.autopilot);
        assert_eq!(s.secretary_session_id.as_deref(), Some("keep"));
        assert_eq!(core.store.get_settings().unwrap().secretary_session_id.as_deref(), Some("keep"));
        assert_eq!(sink.names(), vec![events::SETTINGS_CHANGED.to_string()]);
    }

    #[test]
    fn a_saved_workflow_is_validated_stored_and_announced() {
        let (core, sink) = core_with_sink();
        let mut wf = crate::workflow::default_workflow();
        wf.edges.retain(|e| e.from != "quiet");
        let saved = apply_workflow(&core, Some(wf.clone())).unwrap();
        assert_eq!(saved, wf);
        assert_eq!(build_snapshot(&core).unwrap().workflow, wf);
        assert!(sink.names().iter().any(|n| n == crate::events::WORKFLOW_CHANGED));
        let mut bad = wf.clone();
        bad.edges.push(crate::workflow::Edge { from: "heartbeat".into(), port: "out".into(), to: "retry".into(), to_port: "in".into() });
        assert!(apply_workflow(&core, Some(bad)).is_err());
        assert_eq!(core.store.get_workflow().unwrap(), Some(wf), "断った図は保存しない");
        assert_eq!(apply_workflow(&core, None).unwrap(), crate::workflow::default_workflow());
        assert_eq!(core.store.get_workflow().unwrap(), None);
    }

    #[test]
    fn blank_chat_is_rejected() {
        assert!(ensure_not_blank(" \n\t　").is_err());
        assert!(ensure_not_blank("PR見て").is_ok());
    }
}

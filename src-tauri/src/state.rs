//! アプリ全体で共有する状態。Tauri の State と MCP サーバー・バックグラウンドループが同じ Arc<Core> を持つ。

use crate::approvals::ApprovalBroker;
use crate::desktop::DesktopTracker;
use crate::env::ClaudeEnv;
use crate::events::{self, EventSink};
use crate::mcp::McpEndpoint;
use crate::models::{ClaudeSession, EngineState, Toast};
use crate::runner::RunRegistry;
use crate::assistant::Secretary;
use crate::store::Store;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub type SharedCore = Arc<Core>;

impl EngineState {
    pub(crate) fn clear_rate_limit(&mut self) {
        self.rate_limit_utilization = None;
        self.rate_limit_expires_at = None;
        self.rate_limit_reset_known = false;
        self.rate_limit_provider = None;
        self.resume_at_limit = None;
        self.resume_at_limit_unknown = false;
    }

    /// 予約を作る時と実際に起動する時で、同じ図の使用率上限を適用する。
    pub(crate) fn refresh_resume_limit(&mut self, wf: &crate::workflow::Workflow) {
        let limited = self.rate_limit_utilization.is_some_and(|u| u >= crate::automaton::resume_usage_ceiling(wf));
        self.resume_at_limit = self.rate_limit_expires_at.filter(|_| limited && self.rate_limit_reset_known);
        self.resume_at_limit_unknown = limited && self.resume_at_limit.is_none();
    }
}

pub struct Core {
    pub store: Store,
    pub approvals: ApprovalBroker,
    pub sink: Arc<dyn EventSink>,
    /// claude の実行環境（PATH と実行ファイルの場所）
    pub env: ClaudeEnv,
    /// MCP サーバー起動後に設定される
    pub mcp: OnceLock<McpEndpoint>,
    pub engine: Mutex<EngineState>,
    pub(crate) startup_agent_check: tokio::sync::watch::Sender<bool>,
    /// `claude agents --json` の最新結果
    pub sessions: Mutex<Vec<ClaudeSession>>,
    /// 実行中の worker / collector プロセス
    pub runs: RunRegistry,
    pub secretary: Secretary,
    /// Claude Desktop に任せたタスクの送信・判定の状態
    pub desktop: DesktopTracker,
    /// AI エージェントごとにためた項目（オートメーションのノードの id ごと）
    pub agent_queue: Mutex<std::collections::BTreeMap<String, Vec<crate::automaton::Item>>>,
    /// 動いている AI エージェントに渡したチケット（ノードの id ごと）。終わったら、そのチケットをノードの出口「判断を終えたチケット」から流す
    pub agent_given: Mutex<std::collections::BTreeMap<String, Vec<i64>>>,
    /// 今まさに着手させているチケットの、実行役のノード（id と名前）
    pub worker_of: Mutex<std::collections::HashMap<i64, (String, String)>>,
    /// アプリのデータディレクトリ（DB と作業ディレクトリを置く）
    pub data_dir: PathBuf,
    /// 自分自身（&Core しか持たない所から秘書を起こすため）
    this: Weak<Core>,
}

impl Core {
    pub fn new(store: Store, sink: Arc<dyn EventSink>, env: ClaudeEnv, data_dir: PathBuf) -> SharedCore {
        store.set_git_config(crate::taskdiff::GitConfig::from_env(&env));
        store.set_data_dir(data_dir.clone());
        Arc::new_cyclic(|this| Core {
            store,
            approvals: ApprovalBroker::new(),
            sink,
            env,
            mcp: OnceLock::new(),
            engine: Mutex::new(EngineState::default()),
            startup_agent_check: tokio::sync::watch::channel(false).0,
            sessions: Mutex::new(Vec::new()),
            runs: RunRegistry::new(),
            secretary: Secretary::new(),
            desktop: DesktopTracker::new(),
            agent_queue: Mutex::new(std::collections::BTreeMap::new()),
            agent_given: Mutex::new(std::collections::BTreeMap::new()),
            worker_of: Mutex::new(std::collections::HashMap::new()),
            data_dir,
            this: this.clone(),
        })
    }

    /// 秘書・収集・既定の作業ディレクトリ
    pub fn workspace_dir(&self) -> PathBuf {
        self.data_dir.join("workspace")
    }

    pub fn board_cards(&self) -> anyhow::Result<Vec<crate::models::BoardTask>> {
        let mut cards = self.store.board_cards()?;
        for card in &mut cards {
            if card.can_schedule_resume && self.runs.is_task_running(card.task.id) {
                card.can_schedule_resume = false;
                card.can_schedule_resumes_once = false;
                card.resume_limit_at = None;
                card.resume_limit_at_unknown = false;
            }
            if !card.task.status.is_closed() {
                if card.task.status == crate::models::TaskStatus::Running {
                    self.runs.attach_board_run(card);
                }
                card.active_operations = self.runs.active_operations(&card.task);
                card.quiet_since = self.runs.quiet_since(&card.task);
                card.read_grants = self.runs.read_grants(card.task.id);
            }
        }
        Ok(cards)
    }

    pub(crate) fn claim_steer(
        &self, task: i64, session: &str, generation: uuid::Uuid,
    ) -> anyhow::Result<Option<(i64, crate::store::SteerMessage)>> {
        self.runs.with_worker_request(task, Some(generation), || {
            let claimed = self.store.claim_steer(task, session)?;
            if let Some((event, message)) = &claimed && let Some(approval) = &message.source_approval {
                self.runs.track_feedback(task, generation, *event, session, approval);
            }
            Ok(claimed)
        })
    }

    /// 同じチケットの report と停止を直列化した中で、送信中からの遷移を一度だけ反映する。
    pub(crate) fn confirm_steer_receipt(
        &self, task: i64, event: i64, session: &str, generation: Option<uuid::Uuid>,
    ) -> anyhow::Result<bool> {
        let feedback = generation.filter(|&g| self.runs.expects_feedback(task, g, event, session));
        let changed = self.store.confirm_steer_receipt(task, event, session, feedback.is_some())?;
        if changed && let Some(generation) = feedback {
            self.runs.mark_feedback_sent(task, generation, event);
        }
        Ok(changed)
    }

    pub fn revoke_read(&self, task_id: i64, grant_id: &str) -> anyhow::Result<()> {
        let path = self.runs.revoke_read(task_id, grant_id);
        let result = match path {
            Some(path) => self.store.add_event(task_id, "revoke_read", &format!("再読み込みの許可を解除 · {path}")).map(drop),
            None => Err(anyhow::anyhow!("この許可はすでに解除されたか、実行が切り替わりました")),
        };
        self.emit_tasks();
        result
    }

    pub fn emit_tasks(&self) {
        match self.board_cards() {
            Ok(tasks) => {
                // 取消、手動再開、承認や設定変更で失効した予約に、前の待機理由を残さない。
                self.update_engine_if(|engine| {
                    let before = engine.resume_waits.len();
                    engine.resume_waits.retain(|id, wait| tasks.iter().any(|t|
                        t.task.id == *id && t.resume_once_at.as_ref() == Some(&wait.at)));
                    engine.resume_waits.len() != before
                });
                self.sink.emit(events::TASKS_CHANGED, json!(tasks));
            }
            Err(e) => log::error!("list_board_tasks: {e:#}"),
        }
    }

    pub fn emit_approvals(&self) {
        match self.approvals.pending(self) {
            Ok(list) => self.sink.emit(events::APPROVALS_CHANGED, json!(list)),
            Err(e) => log::error!("pending_approvals: {e:#}"),
        }
    }

    pub fn emit_settings(&self) {
        match self.store.get_settings() {
            Ok(s) => self.sink.emit(events::SETTINGS_CHANGED, json!(s)),
            Err(e) => log::error!("get_settings: {e:#}"),
        }
    }

    pub fn emit_sessions(&self) {
        let list = self.sessions.lock().unwrap().clone();
        self.sink.emit(events::SESSIONS_CHANGED, json!(list));
    }

    /// EngineState を書き換えて通知する
    pub fn update_engine(&self, f: impl FnOnce(&mut EngineState)) {
        self.update_engine_if(|s| { f(s); true });
    }

    pub(crate) fn update_engine_if(&self, f: impl FnOnce(&mut EngineState) -> bool) {
        let snapshot = {
            let mut e = self.engine.lock().unwrap();
            if !f(&mut e) { return; }
            e.clone()
        };
        self.sink.emit(events::ENGINE_CHANGED, json!(snapshot));
    }

    /// チケットの区切り（完了・要対応・ブロック・エラー）は、どの経路でも利用者への知らせとしてここを通る。
    /// 止まったチケットは推進役に回し、秘書がチャットで結果を待たせているチケットなら、秘書にも知らせて回答させる
    pub fn toast(&self, kind: &str, text: impl Into<String>, task_id: Option<i64>) {
        self.notify_task(kind, text, task_id, true);
    }

    /// 既に判断を終えた推進役からの通知。実行役や秘書を再び起こさない。
    pub(crate) fn show_toast(&self, kind: &str, text: impl Into<String>, task_id: Option<i64>) {
        let t = Toast { kind: kind.to_string(), text: text.into(), task_id };
        self.sink.emit(events::TOAST, json!(t));
    }

    pub(crate) fn notify_task(&self, kind: &str, text: impl Into<String>, task_id: Option<i64>, automate: bool) {
        self.show_toast(kind, text, task_id);
        if let (Some(id), Some(core)) = (task_id, self.this.upgrade()) {
            // 推進役は秘書が待っているかを見るので、秘書の待ちが外れる前に呼ぶ
            if automate {
                crate::automaton::on_settled(&core, id, kind);
            }
            crate::assistant::on_task_settled(&core, id, kind);
        }
    }
}

#[cfg(test)]
pub mod testing {
    //! 他モジュールのテストから使う Core の組み立て
    use super::*;
    use crate::events::RecordingSink;

    pub fn core_with_sink() -> (SharedCore, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let store = Store::open_in_memory().expect("store");
        let dir = std::env::temp_dir().join(format!("belph-test-{}", uuid::Uuid::new_v4()));
        let env = ClaudeEnv::for_tests();
        let core = Core::new(store, sink.clone(), env, dir);
        (core, sink)
    }

    /// dir/claude に body を実行する偽の claude を置き、home とデータディレクトリを dir にした Core。
    /// 偽の claude はシェルスクリプトなので、これを使う試験は Windows では動かせない（ignore にしてある）
    pub fn core_with_fake_claude(dir: &std::path::Path, body: &str) -> SharedCore {
        let path = dir.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let env = ClaudeEnv { claude_path: Some(path), path_var: std::env::var("PATH").unwrap_or_default(), home: dir.to_path_buf() };
        Core::new(Store::open_in_memory().unwrap(), Arc::new(RecordingSink::default()), env, dir.to_path_buf())
    }
}

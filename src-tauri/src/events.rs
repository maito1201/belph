//! バックエンド → フロントエンドの通知。イベント名は src/api/events.ts と一致させる。

use serde_json::Value;
#[cfg(test)]
use std::sync::Mutex;

/// 未完了タスク+直近の完了タスク一覧（payload: Task[]）
pub const TASKS_CHANGED: &str = "tasks-changed";
/// 承認待ち一覧（payload: Approval[]、pending のみ）
pub const APPROVALS_CHANGED: &str = "approvals-changed";
/// 確定したチャット1件（payload: ChatMessage）
pub const CHAT_MESSAGE: &str = "chat-message";
/// 秘書が書いている途中の文章（payload: { text: string }。空文字で消す）
pub const CHAT_STREAM: &str = "chat-stream";
/// Claude セッション一覧（payload: ClaudeSession[]）
pub const SESSIONS_CHANGED: &str = "sessions-changed";
/// 設定（payload: Settings）
pub const SETTINGS_CHANGED: &str = "settings-changed";
/// 秘書・収集の状態（payload: EngineState）
pub const ENGINE_CHANGED: &str = "engine-changed";
/// 節目の知らせ（payload: Toast）
pub const TOAST: &str = "toast";
/// オートメーションの図が保存された（payload: Workflow）
pub const WORKFLOW_CHANGED: &str = "workflow-changed";
/// オートメーションの実行の記録が増えた・進んだ（payload: { run: AutomationRun, removed: まとめて消えた記録の id | null }）
pub const AUTOMATION_RUN: &str = "automation-run";
/// アシスタントが、パーソナライズ設定の対話で見せたい画面（payload: { part, phase?, node? }）
pub const PERSONALIZE_SHOW: &str = "personalize-show";

/// イベントの送り先。本番は Tauri の AppHandle、テストは RecordingSink。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
}

pub struct TauriSink(pub tauri::AppHandle);

impl EventSink for TauriSink {
    fn emit(&self, event: &str, payload: Value) {
        use tauri::Emitter;
        if let Err(e) = self.0.emit(event, payload) {
            log::warn!("emit {event} failed: {e}");
        }
    }
}

/// テスト用。emit されたものを記録する。
#[cfg(test)]
#[derive(Default)]
pub struct RecordingSink {
    pub events: Mutex<Vec<(String, Value)>>,
}

#[cfg(test)]
impl RecordingSink {
    pub fn names(&self) -> Vec<String> {
        self.events.lock().unwrap().iter().map(|(n, _)| n.clone()).collect()
    }
}

#[cfg(test)]
impl EventSink for RecordingSink {
    fn emit(&self, event: &str, payload: Value) {
        self.events.lock().unwrap().push((event.to_string(), payload));
    }
}

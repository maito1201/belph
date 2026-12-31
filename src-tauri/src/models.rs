//! フロントエンドと共有するデータ型。serde で camelCase の JSON になり、src/api/types.ts と1:1で対応する。

use serde::{Deserialize, Serialize};

/// チケット（タスク）の状態。ボードの列に対応する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// まだ着手していない（AI か人が拾うのを待っている）
    Todo,
    /// AI が実行中
    Running,
    /// 人間の判断・回答・承認・作業が必要
    NeedsYou,
    /// 外部要因で着手できない（blocker に理由）
    Blocked,
    /// 完了
    Done,
    /// やらないことにした
    Dropped,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Todo => "todo",
            TaskStatus::Running => "running",
            TaskStatus::NeedsYou => "needs_you",
            TaskStatus::Blocked => "blocked",
            TaskStatus::Done => "done",
            TaskStatus::Dropped => "dropped",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "todo" => TaskStatus::Todo,
            "running" => TaskStatus::Running,
            "needs_you" => TaskStatus::NeedsYou,
            "blocked" => TaskStatus::Blocked,
            "done" => TaskStatus::Done,
            "dropped" => TaskStatus::Dropped,
            _ => return None,
        })
    }

    /// 完了・取り下げ済みか
    pub fn is_closed(self) -> bool {
        matches!(self, TaskStatus::Done | TaskStatus::Dropped)
    }
}

/// 誰がどうやってタスクを進めるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Executor {
    /// Belph が claude -p をバックグラウンドで動かして進める
    Background,
    /// Claude Desktop のセッションで人と対話しながら進める
    Desktop,
    /// 人間が自分でやる
    Human,
}

impl Executor {
    pub fn as_str(self) -> &'static str {
        match self {
            Executor::Background => "background",
            Executor::Desktop => "desktop",
            Executor::Human => "human",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "background" => Executor::Background,
            "desktop" => Executor::Desktop,
            "human" => Executor::Human,
            _ => return None,
        })
    }
}

/// 段階（工程）の id。どんな段階をどの順に踏むかは、仕事ごとに決めてチケットが持つ（Task.plan）。設定（settings.phase_rules）は段階の型の置き場。
/// 段階を踏まない仕事（調査・返信など）は持たない。状態（TaskStatus＝実行の様子）とは別の軸
///
/// id は利用者が決める文字列だが、チケットや履歴で気軽に持ち回れるよう Copy にしたいので、文字列を1度だけ確保して使い回す。
/// 確保した文字列は解放しない。id は設定画面で人が決める数個〜数十個で、長さも MAX_PHASE_ID までなので、増える量は限られる
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DevPhase(&'static str);

/// 段階の id の長さの上限
const MAX_PHASE_ID: usize = 40;

#[allow(non_upper_case_globals)]
impl DevPhase {
    // 初期の段階の id（既定の設定とテストで使う。利用者は消しても並べ替えてもよい）
    pub const Requirements: DevPhase = DevPhase("requirements");
    pub const Spec: DevPhase = DevPhase("spec");
    pub const Design: DevPhase = DevPhase("design");
    pub const Implementation: DevPhase = DevPhase("implementation");
    pub const Qa: DevPhase = DevPhase("qa");
    /// 別の確認役が PR を確かめる段階
    pub const Review: DevPhase = DevPhase("review");

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// id として使える文字列か（英小文字・数字・- _）。none は「工程なし」を表す値として図の条件で使うので id にできない
    pub fn is_valid_id(s: &str) -> bool {
        !s.is_empty() && s.len() <= MAX_PHASE_ID && s != "none" && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }

    /// id として使える文字列なら段階の id にする。そのチケットの段階かどうかは見ない（phases.rs でチケットの plan と突き合わせる）
    pub fn parse(s: &str) -> Option<Self> {
        static IDS: std::sync::Mutex<Option<std::collections::HashSet<&'static str>>> = std::sync::Mutex::new(None);
        if !Self::is_valid_id(s) {
            return None;
        }
        let mut ids = IDS.lock().unwrap_or_else(|e| e.into_inner());
        let ids = ids.get_or_insert_with(Default::default);
        if let Some(known) = ids.get(s) {
            return Some(DevPhase(known));
        }
        let leaked: &'static str = Box::leak(s.to_string().into_boxed_str());
        ids.insert(leaked);
        Some(DevPhase(leaked))
    }
}

impl Serialize for DevPhase {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for DevPhase {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        DevPhase::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("段階の ID は英小文字・数字と - _ で{MAX_PHASE_ID}字以内にしてください（none は使えません）: 「{s}」")))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    #[serde(default)]
    pub pstack_active: bool,
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<ReportBrief>,
    /// チケットに書く短い題（目安20字）
    pub title: String,
    /// 依頼内容・背景・完了条件（markdown）
    pub detail: String,
    pub status: TaskStatus,
    pub executor: Executor,
    /// 今どうなっているかの一言（目安30字）
    pub status_line: String,
    /// 実行中の直近の動き（例: "gh pr view 123"）。実行していない時は空
    pub activity: String,
    /// 着手できない理由（status=blocked の時）
    pub blocker: Option<String>,
    /// 人に求めていること（status=needs_you の時）
    pub needs: Option<String>,
    /// 完了時の成果の要約
    pub result: Option<String>,
    /// どこから来たか: "chat" | "github" | "slack" | "notion" | "routine" | 任意
    pub source: String,
    /// 出どころの URL。収集時の重複判定キー
    pub source_url: Option<String>,
    /// 作業ディレクトリ
    pub cwd: Option<String>,
    /// このタスクの Claude セッション ID
    pub session_id: Option<String>,
    /// 0=低 1=普通 2=高
    pub priority: i64,
    /// 期限（YYYY-MM-DD）
    pub due: Option<String>,
    pub cost_usd: f64,
    /// RFC3339
    pub created_at: String,
    pub updated_at: String,
    /// 並び順（小さいほど上）。ボードの並び・秘書が見る一覧・自動運転が次に選ぶ順は全部これ。
    /// 人がドラッグか秘書への依頼で決める。priority は新しいタスクを差し込む位置にだけ使う
    pub rank: f64,
    /// 今いる段階（plan の中の id）。段階を踏まない仕事・段階が未決定の仕事は None
    pub phase: Option<DevPhase>,
    /// この仕事が踏む段階の並び。仕事ごとに決め、段階の決まり（名前・作業フロー・注意点・受け入れ要件・誰が確かめるか）を写して持つ
    /// （設定の型を後で変えても、進行中の仕事は変わらない）。None はまだ決めていない、空は段階を踏まないと決めた
    pub plan: Option<Vec<PhaseRule>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verification {
    #[serde(default, rename = "checkId", alias = "check_id", skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    pub method: String,
    pub outcome: VerificationOutcome,
    pub observation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    Passed,
    Failed,
    Unverified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedFailure {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recheck_exited_at: Option<String>,
    pub id: i64,
    pub method: String,
    pub observation: String,
    pub at: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResolutionKind {
    Matched,
    Reported,
    Explained,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolutionSummary {
    pub matched: usize,
    pub reported: usize,
    pub explained: usize,
    pub latest: String,
    pub kind: ResolutionKind,
}

impl ReportedFailure {
    pub fn resolution<'a>(&self, brief: Option<&'a ReportBrief>, reviewed: &[i64]) -> Option<(ResolutionKind, &'a str)> {
        let b = brief?;
        let mut same = b.verification.iter().filter(|v| v.method == self.method
            && (self.check_id.is_none() || (self.current_check_id.is_some() && v.check_id == self.current_check_id)));
        if same.clone().any(|v| v.outcome == VerificationOutcome::Failed) {
            return None;
        }
        if let Some(v) = same.find(|v| v.outcome == VerificationOutcome::Passed) {
            let kind = if v.check_id.is_some() { ResolutionKind::Matched } else { ResolutionKind::Reported };
            return Some((kind, &v.observation));
        }
        b.evidence.as_deref().filter(|s| reviewed.contains(&self.id) && !s.trim().is_empty())
            .map(|reason| (ResolutionKind::Explained, reason))
    }
}

impl VerificationOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "成功",
            Self::Failed => "失敗",
            Self::Unverified => "未確認",
        }
    }
}

/// 報告された事実と予定。古いチケット・従来の報告では存在しない。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportBrief {
    #[serde(default)]
    pub handoff: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verification: Vec<Verification>,
    pub reply: Option<String>,
    pub reported_at: String,
    pub evidence: Option<String>,
    pub next_step: Option<String>,
    pub choices: Vec<DecisionChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionChoice {
    pub label: String,
    pub consequence: String,
    #[serde(default)]
    pub recommended: bool,
}

impl ReportBrief {
    pub fn answer_context(&self) -> serde_json::Value {
        serde_json::json!({ "evidence":self.evidence, "nextStep":self.next_step, "choices":self.choices })
    }
}

impl Task {
    /// 踏む段階の並び（未決定・段階を踏まない仕事は空）
    pub fn stages(&self) -> &[PhaseRule] {
        self.plan.as_deref().unwrap_or(&[])
    }
}

/// タスク作成の入力
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTask {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// 省略時 todo
    pub status: Option<TaskStatus>,
    /// 省略時 background
    pub executor: Option<Executor>,
    #[serde(default)]
    pub status_line: String,
    pub blocker: Option<String>,
    pub needs: Option<String>,
    /// 省略時 "chat"
    pub source: Option<String>,
    pub source_url: Option<String>,
    pub cwd: Option<String>,
    /// 省略時 1
    pub priority: Option<i64>,
    pub due: Option<String>,
    /// 始める段階（plan の中の id）
    pub phase: Option<DevPhase>,
    /// 踏む段階の並び（None は未決定）
    pub plan: Option<Vec<PhaseRule>>,
}

/// 推進役からの指示は、判断した時点の版と一緒に渡す。先着した別の指示を上書きしない。
#[derive(Debug, Clone, PartialEq)]
pub struct WorkPush {
    pub version: String,
    pub worker: &'static str,
    pub instructions: String,
}

/// 本人が入力欄に戻した指示と、返信先に選んだ返答。本文からは推測しない。
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageOrigin {
    pub restored_from: Option<i64>,
    pub quoted_reply_id: Option<i64>,
}

/// 改善点を選ぶ依頼の進行。報告の受理と同じ取引で記録・照合する。
#[derive(Debug, Clone, PartialEq)]
pub enum ImprovementReview {
    Requested(i64),
    Selected(String),
    RuledOut(String),
    Verified(i64),
}

/// 提供元からの実測。更新時刻が不明な場合も、推定の有効期限とは区別する。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProviderLimit {
    pub provider: AgentProvider,
    pub usage: f64,
    pub reset_at: Option<i64>,
}

/// タスク更新の入力。None は変更しない。
/// 文字列の Option フィールド（blocker / needs / result / sourceUrl / cwd / sessionId / due）は
/// Some("") を渡すと NULL に戻す。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPatch {
    #[serde(skip)]
    pub improvement: Option<ImprovementReview>,
    #[serde(skip)]
    pub message_origin: MessageOrigin,
    /// 人が画面で確認した検品の版。手動のマージ可判定と同じ取引で照合する。
    #[serde(skip)]
    pub expected_review: Option<ExpectedReview>,
    /// 推進役が判断した時点の版。人への引き継ぎと履歴の追加を同じ取引で確定する。
    #[serde(skip)]
    pub handoff_from: Option<String>,
    #[serde(skip)]
    pub push_work: Option<WorkPush>,
    /// 計画役が読んだ新着の版。計画の確定・本人への質問の直前に照合する。
    #[serde(skip)]
    pub planning_from: Option<String>,
    #[serde(skip)]
    pub reset_worker_steps: bool,
    /// 予約から始めた1回だけの実行。通常の進捗報告では書き換えない。
    #[serde(skip)]
    pub resume_once: bool,
    /// 差し戻された完了報告の照合中。予約からの再開とは別に扱う。
    #[serde(skip)]
    pub(crate) running_review: bool,
    /// この実行で観測した利用枠。停止の記録と同時に保存する。
    #[serde(skip)]
    pub(crate) stopped_limit: Option<ProviderLimit>,
    /// 本人が停止中の仕事を追加文なしで再開したときだけ、開始と同時に1操作を記録する。
    #[serde(skip)]
    pub manual_resume: bool,
    /// 実行中の自動再開だけ、差し戻された質問と本人の回答の対応を保持する。
    #[serde(skip)]
    pub keep_pending_answer: bool,
    #[serde(skip)]
    pub pstack_active: Option<bool>,
    #[serde(skip)]
    pub pstack_via_mcp: bool,
    #[serde(skip)]
    pub worker_report: bool,
    /// 完了報告を受け付ける実行側だけが指定する。入力や履歴からは補わない。
    #[serde(skip)]
    pub(crate) completed_feedback: Option<CompletedFeedback>,
    #[serde(skip)]
    pub brief_history: Option<(String, Option<serde_json::Value>)>,
    #[serde(skip)]
    pub continued_answer_id: Option<i64>,
    #[serde(skip)]
    pub received_answer_id: Option<i64>,
    /// 画面で確認した質問・本人の返事・その時点の判断材料を、実行再開と同時に保存する。
    #[serde(skip)]
    pub direct_answer: Option<(String, String, Option<String>)>,
    #[serde(skip)]
    pub reviewed_operation_ids: Vec<i64>,
    #[serde(skip)]
    pub reviewed_failure_ids: Vec<i64>,
    #[serde(skip)]
    pub reply_to_ids: Option<Vec<i64>>,
    #[serde(skip)]
    pub reply_progress: Option<String>,
    /// アプリ・会話が途切れ、次の実行で指示を再送する。
    pub interrupted: bool,
    pub brief: Option<ReportBrief>,
    /// 一時障害による自動再試行のときだけ、次の実行に未送信の追加指示を引き継ぐ。
    pub retry_at: Option<String>,
    pub title: Option<String>,
    pub detail: Option<String>,
    pub status: Option<TaskStatus>,
    pub executor: Option<Executor>,
    pub status_line: Option<String>,
    pub activity: Option<String>,
    pub blocker: Option<String>,
    pub needs: Option<String>,
    pub result: Option<String>,
    pub source_url: Option<String>,
    pub cwd: Option<String>,
    pub session_id: Option<String>,
    pub priority: Option<i64>,
    pub due: Option<String>,
    /// Some(None) で今の段階を外す
    pub phase: Option<Option<DevPhase>>,
    /// 踏む段階の並びを置き換える（phases::set_plan が確かめてから渡す）
    pub plan: Option<Vec<PhaseRule>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectDecision {
    pub answer_id: i64,
    pub at: String,
    pub question: String,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_report: Option<serde_json::Value>,
    /// 回答後の最初の報告と、実行役が回答番号を明示した受信確認は別の事実。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_report_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewedAnswer {
    pub id: i64,
    pub at: String,
    pub question: String,
    pub answer: String,
    pub reason: String,
    pub superseded: bool,
    pub report: Option<serde_json::Value>,
}

/// タスクの履歴1行（チケットの裏面に出す）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskEvent {
    /// チケットの履歴画面にだけ添える申請。入力は表示対象を識別する項目に絞る。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    /// false は受付、true は本人の判断（実行結果とは別）。旧版では対応が不明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_decision: Option<bool>,
    /// 却下は確定済み。実行役への伝言だけが送達確認の対象。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_approval_feedback: bool,
    /// 送信の成功応答か、同じ実行から当該番号の受領報告があった伝言だけ。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub feedback_sent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_progress: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_kind: Option<ResolutionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_record: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_answer: Option<ReviewedAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_guide: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide_event_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_start_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later_answer_id: Option<i64>,
    #[serde(default)]
    pub awaiting_reply: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_event_id: Option<i64>,
    pub id: i64,
    pub task_id: i64,
    pub at: String,
    /// "created" | "status" | "progress" | "phase" | "tool" | "approval" | "result" | "error" | "note"
    /// | "push"（推進役が再開させた）| "handoff"（推進役が人に回した）| "retry"（一時的なエラーのやり直し）| "unblock"（見張りが解除した）
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Allowed,
    Denied,
    /// アプリ再起動などで待ち手がいなくなった
    Expired,
}

impl ApprovalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Allowed => "allowed",
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Expired => "expired",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => ApprovalStatus::Pending,
            "allowed" => ApprovalStatus::Allowed,
            "denied" => ApprovalStatus::Denied,
            "expired" => ApprovalStatus::Expired,
            _ => return None,
        })
    }
}

/// Claude Code の設定で許可されていない操作の承認依頼
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    /// uuid
    pub id: String,
    /// どのタスクの実行中か（秘書・収集の場合は None）
    pub task_id: Option<i64>,
    /// "secretary" | "collector" | "worker"
    pub requester: String,
    pub tool_name: String,
    pub input: serde_json::Value,
    /// 人が一目で判断できる日本語の要約（例: "Bash: git push origin main"）
    pub summary: String,
    pub status: ApprovalStatus,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
    /// 秘書が裏でやったことの1行（例: "📌 #3 を作成"）
    Activity,
}

impl ChatRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Activity => "activity",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "user" => ChatRole::User,
            "assistant" => ChatRole::Assistant,
            "activity" => ChatRole::Activity,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: i64,
    pub role: ChatRole,
    pub text: String,
    pub at: String,
}

/// `claude agents --json` の1行。Claude Desktop・ターミナル・Belph の全セッション
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSession {
    pub session_id: String,
    pub pid: i64,
    pub cwd: String,
    /// "interactive" | "background" など
    pub kind: String,
    pub name: Option<String>,
    /// "busy" | "idle" など
    pub status: String,
    /// epoch ms
    pub started_at: i64,
    /// Belph のタスクに紐づく場合そのID
    pub task_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentProvider {
    #[default]
    ClaudeCode,
    Codex,
    OpenCode,
}

impl AgentProvider {
    pub fn command(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn session_id(self, id: &str) -> String {
        match self {
            Self::ClaudeCode => id.into(),
            _ => format!("{}:{id}", self.command()),
        }
    }

    pub fn native_session_id(self, saved: &str) -> Option<&str> {
        let native = match saved.split_once(':') {
            Some((provider, id)) if provider == self.command() && self != Self::ClaudeCode => id,
            None if self == Self::ClaudeCode => saved,
            _ => return None,
        };
        (!native.is_empty()).then_some(native)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub agent_provider: AgentProvider,
    #[serde(default)]
    pub(crate) agent_provider_selected: bool,
    #[serde(default)]
    pub claude_code_model: Option<String>,
    #[serde(default)]
    pub codex_model: Option<String>,
    #[serde(default)]
    pub open_code_model: Option<String>,
    /// 初期設定の対話が終わったか
    pub onboarding_done: bool,
    /// 初期設定の対話で、どの章まで進んだか（0〜4）。途中でやめた時に、その章の頭から再開する
    #[serde(default)]
    pub onboarding_chapter: u8,
    /// 初期設定の対話で把握した業務の全体像（markdown）。タスク収集の指示書になる
    pub work_profile: String,
    /// 作業ディレクトリが決まらないタスクの既定
    pub default_cwd: Option<String>,
    /// ON の時、Automaton Engine（automaton.rs）が AI を起こす: AI 担当の todo の自動着手と、ハートビートが変化を見つけた時・
    /// 1時間 AI が起きなかった時の収集役
    pub autopilot: bool,
    /// 同時に走らせるバックグラウンド実行の上限
    pub max_parallel: i64,
    /// 秘書のモデル（None はユーザーの Claude Code 既定）
    pub secretary_model: Option<String>,
    /// 実行・収集のモデル（None はユーザーの Claude Code 既定）
    pub worker_model: Option<String>,
    /// 秘書の会話セッション（--resume 用）
    pub secretary_session_id: Option<String>,
    /// ON の時、実行役（background・Desktop。検品の確認役は除く）を pstack の poteto-mode で進めさせる
    #[serde(default)]
    pub pstack: bool,
    /// ON の時、AI に任せる仕事（executor=desktop・PR の修正）を Claude Desktop の会話で進める。
    /// OFF の時はすべて background（claude -p）で進める。利用者が明示的に Desktop で開く操作は ON/OFF に関わらず使える
    #[serde(default)]
    pub desktop_sessions: bool,
    /// 段階を設定できるようにする前の、PR レビューのチェックリスト。古い保存を読むためだけに残す。
    /// 読んだ時に確認役の段階の受け入れ要件へ移し（phases::normalize）、書き出さない（1度保存すると消える）
    #[serde(default, skip_serializing)]
    pub pr_checklist: Option<Vec<ChecklistItem>>,
    /// 段階の型の置き場（phases.rs）。仕事ごとの段階の並び（Task.plan）を決める時に、ここから写して使う部品。並びではない。
    /// 型ごとに名前・作業フロー・注意点・受け入れ要件・誰が確かめるかを持つ。画面で編集する
    #[serde(default = "crate::phases::default_rules")]
    pub phase_rules: Vec<PhaseRule>,
    /// 自走時のプロンプトの上書き。空の項目は既定（prompts::default_auto_prompts）を使う
    #[serde(default)]
    pub auto_prompts: AutoPrompts,
}

/// 実行役のプロンプトの上書き。設定画面で編集する（AI エージェントのプロンプトはオートメーションの図のノードに持つ）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoPrompts {
    /// 実行役（background・Desktop）に共通の自走の方針
    pub autonomy: String,
}

/// 段階の受け入れ要件を誰が確かめるか
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verifier {
    /// 作業した実行役が自分で確かめて、report の acceptance で根拠を出す
    #[default]
    Worker,
    /// 作った会話とは別の、新しい会話の確認役が PR を確かめる（gate.rs）
    Reviewer,
}

/// 1段階の決まり。実行役への指示になり、受け入れ要件を全て満たすまで次の段階へ進めない。
/// 設定にあるものは段階の型、チケットの plan にあるものはその仕事の段階
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstack_playbook: Option<String>,
    pub phase: DevPhase,
    /// 画面と指示に出す名前
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub verifier: Verifier,
    /// 作業フローの基本（markdown）
    #[serde(default)]
    pub workflow: String,
    /// 注意点（markdown）
    #[serde(default)]
    pub cautions: String,
    /// 受け入れ要件。工程を終える時に実行役が項目ごとに確かめて根拠を出す
    #[serde(default)]
    pub acceptance: Vec<ChecklistItem>,
}

/// 検品のチェックリストの1項目
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistItem {
    /// 確認役が結果を返す時のキー（英数字と - _）
    pub id: String,
    /// 何を担保するか（1行）
    pub title: String,
    /// どう確かめるか・何を証跡に書くか。確認役への指示になる
    pub how: String,
    /// 対象のリポジトリ名（owner/name か name）。空なら全リポジトリ
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// 1項目の確認結果
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// 満たす（根拠あり）
    Ok,
    /// 満たさない。修正役が直せる
    Ng,
    /// 人が確かめる必要がある（本番データなど、修正役にも確認役にもできない）
    Human,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    pub id: String,
    pub title: String,
    pub status: CheckStatus,
    /// 何をどう確かめたか（見たリポジトリ・ファイル・検索語・実行したコマンド）
    pub checked: String,
    /// 結果と根拠
    pub evidence: String,
    /// ng の時、どのファイルの何をどう直すか
    #[serde(default)]
    pub fix: String,
}

/// 受け入れ要件の1項目の、チケットごとの最新の結果（画面で段階ごとに ✓ ✗ を出す）。
/// 実行役が report で出したもの（store の task_checks）と、確認役が PR に出したもの（pr_checks の最新）を同じ形で渡す
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCheck {
    pub task_id: i64,
    pub phase: DevPhase,
    /// 項目の id（段階の中で一意）
    pub id: String,
    pub title: String,
    pub status: CheckStatus,
    pub checked: String,
    pub evidence: String,
    pub fix: String,
    /// 結果が出た時刻（RFC3339）
    pub at: String,
    /// 確認役が確かめた PR の head。実行役が出した結果は None
    pub head: Option<String>,
    /// 確認役の結果が今の確認のものでない（新しい push・確認し直しの途中）。実行役が出した結果は常に false
    pub stale: bool,
}

/// PR のレビューのチケットと、その PR を作った開発のチケット
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrLink {
    pub task_id: i64,
    pub gate_task_id: i64,
}

/// 人が確認した PR の head・検品結果と、判断を待っていたチケットの版。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedReview {
    pub head: String,
    pub check_id: i64,
    pub status: TaskStatus,
    pub updated_at: String,
}

/// PR のレビューの今の様子（画面が文を読み解かずに head と回数を出せるように）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateInfo {
    /// レビューのチケット
    pub task_id: i64,
    pub pr_url: String,
    /// 最後に確認を始めた head
    pub head: Option<String>,
    /// 今回の確認で提出された結果。再確認中は前回の結果で確定できない。
    pub check_id: Option<i64>,
    /// 要修正で直しに回した回数
    pub rounds: i64,
    pub fix_task_id: Option<i64>,
    /// 最新の確認の要約
    pub summary: Option<String>,
}

/// 受け入れ要件の結果の一覧（画面の get_checks）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecksView {
    pub checks: Vec<TaskCheck>,
    pub links: Vec<PrLink>,
    pub gates: Vec<GateInfo>,
}

/// 確認役が提出した、ある head に対するチェックリストの結果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrCheck {
    pub id: i64,
    pub task_id: i64,
    pub pr_url: String,
    pub head: String,
    pub summary: String,
    pub items: Vec<CheckResult>,
    pub created_at: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            agent_provider: AgentProvider::default(),
            agent_provider_selected: false,
            claude_code_model: None,
            codex_model: None,
            open_code_model: None,
            onboarding_done: false,
            onboarding_chapter: 0,
            work_profile: String::new(),
            default_cwd: None,
            autopilot: true,
            max_parallel: 3,
            secretary_model: None,
            worker_model: None,
            secretary_session_id: None,
            pstack: false,
            desktop_sessions: false,
            pr_checklist: None,
            phase_rules: crate::phases::default_rules(),
            auto_prompts: AutoPrompts::default(),
        }
    }
}

impl Settings {
    pub(crate) fn agent_model(&self, provider: AgentProvider, secretary: bool) -> Option<String> {
        match provider {
            AgentProvider::ClaudeCode => self.claude_code_model.as_ref().or(if secretary { self.secretary_model.as_ref() } else { self.worker_model.as_ref() }),
            AgentProvider::Codex => self.codex_model.as_ref(),
            AgentProvider::OpenCode => self.open_code_model.as_ref(),
        }.cloned()
    }

    pub(crate) fn needs_startup_agent_check(&self) -> bool {
        !self.agent_provider_selected
            && !self.onboarding_done
            && self.onboarding_chapter == 0
            && self.secretary_session_id.is_none()
            && self.agent_provider == AgentProvider::default()
    }
}

/// 設定更新の入力。None は変更しない。Option<String> の項目は Some("") で NULL に戻す。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub agent_provider: Option<AgentProvider>,
    pub claude_code_model: Option<String>,
    pub codex_model: Option<String>,
    pub open_code_model: Option<String>,
    pub onboarding_done: Option<bool>,
    pub onboarding_chapter: Option<u8>,
    pub work_profile: Option<String>,
    pub default_cwd: Option<String>,
    pub autopilot: Option<bool>,
    pub max_parallel: Option<i64>,
    pub secretary_model: Option<String>,
    pub worker_model: Option<String>,
    pub secretary_session_id: Option<String>,
    pub pstack: Option<bool>,
    pub desktop_sessions: Option<bool>,
    pub phase_rules: Option<Vec<PhaseRule>>,
    pub auto_prompts: Option<AutoPrompts>,
}

/// PR のマージ前確認の状態（gate.rs）
#[derive(Debug, Clone, PartialEq)]
pub struct PrGate {
    pub pr_url: String,
    /// 確認のチケット
    pub task_id: i64,
    /// 最後に確認を始めた head の SHA
    pub checked_sha: Option<String>,
    /// 修正を頼んだチケット
    pub fix_task_id: Option<i64>,
    /// 要修正で直しに回した回数（マージ可で 0 に戻す）
    pub rounds: i64,
    /// この id 以下のチェックリストの結果は前の確認のもの。同じ head で確認し直した時に前の結果を使わない
    pub check_after: i64,
    /// 今の確認の結論を、出来事「PR のレビューが終わった」で図に流した
    pub judged: bool,
    /// 今の修正が終わったことを、出来事「PR の修正が終わった」で図に流した
    pub fix_seen: bool,
}

/// 設定の対話の1手（onboarding_say）の進み。秘書は順番待ちの手やチケットの知らせにも応答するので、
/// 画面は「応答中かどうか」ではなく、これで自分の送った手の応答を見分ける
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingTurn {
    /// onboarding_say が返した手の番号
    pub id: i64,
    /// この手を秘書に渡した時の、最後のチャット id。これより後の発言が、この手への応答
    pub since: i64,
    /// 応答が終わった（秘書に渡せずに捨てた時も true）
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupCause {
    Agent,
    Workspace,
    Pstack,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupWait {
    pub cause: StartupCause,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResumeWaitCause {
    Capacity,
    Limit,
    Setup,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeWait {
    pub at: String,
    pub cause: ResumeWaitCause,
    /// 再起動前の観測は予約単位。現在の提供元全体の使用率には復元しない。
    #[serde(default, rename = "resetAt", skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
}

/// 秘書・収集の実行状態（ミニ表示の吹き出しに使う）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineState {
    /// 初回起動で応答を確認しているエージェント
    #[serde(default)]
    pub startup_agent: Option<AgentProvider>,
    /// 秘書が応答を生成中
    pub secretary_busy: bool,
    /// 設定の対話の手のうち、最後に秘書に渡した（または渡せずに捨てた）物
    #[serde(default)]
    pub onboarding_turn: Option<OnboardingTurn>,
    /// 動いている AI エージェント（オートメーションのノードの id → 名前）
    pub agents: std::collections::BTreeMap<String, String>,
    /// 次の一手を判断中のノード → 渡したチケットとその時点の更新日時。判断後・改訂後の質問には適用しない。
    #[serde(default)]
    pub assessing: std::collections::BTreeMap<String, std::collections::BTreeMap<i64, String>>,
    /// 選択中の提供元の5時間枠の使用率 0.0-1.0（不明なら None）
    pub rate_limit_utilization: Option<f64>,
    /// 使用率の観測値の有効期限（Unix 秒）。提供元の通知がなければ観測から5時間。
    pub rate_limit_expires_at: Option<i64>,
    /// 推定した有効期限を、提供元が知らせた更新時刻と取り違えない。
    #[serde(skip)]
    pub(crate) rate_limit_reset_known: bool,
    /// 設定を切り替える直前の利用枠を、別の提供元でまとめて予約しない。
    #[serde(skip)]
    pub(crate) rate_limit_provider: Option<AgentProvider>,
    /// 再開の上限に達し、提供元から更新時刻が届いているときの再判定時刻（Unix 秒）。
    #[serde(default)]
    pub resume_at_limit: Option<i64>,
    /// 上限に達しているが更新時刻が不明のため、予約を案内できない。
    #[serde(default)]
    pub resume_at_limit_unknown: bool,
    /// 本人の予約時刻に達したが、直近の判定ではまだ起動できなかった理由。
    #[serde(default)]
    pub resume_waits: std::collections::BTreeMap<i64, ResumeWait>,
    /// 直近の実行条件の判定で、着手できなかったチケットとその理由
    #[serde(default)]
    pub worker_waits: std::collections::BTreeMap<i64, String>,
    /// 通常の順番待ちと区別する。理由の本文は worker_waits にある。
    #[serde(default)]
    pub startup_waits: std::collections::BTreeMap<i64, StartupWait>,
    /// 直近のエンジンのエラー（claude が見つからない等）。無ければ None
    pub last_error: Option<String>,
    /// Automaton Engine が最後に GitHub を見た時刻（RFC3339）
    pub last_beat_at: Option<String>,
    /// Automaton Engine が最後に AI エージェントを起こした時刻（RFC3339）
    pub last_wake_at: Option<String>,
    /// その理由（「収集役: PR o/r#1 の CI: SUCCESS → FAILURE」など）
    pub last_wake_reason: Option<String>,
    /// 直近7日の推進の記録（推進力を測る）
    pub drive: DriveStats,
    /// オートメーションのノードが最後に働いた時刻（ノードの id ごと。起動してから）
    pub nodes: std::collections::BTreeMap<String, String>,
}

/// ボードの仕事ごとの実績。本文や承認の入力は集計結果に含めない。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskEffort {
    pub task_id: i64,
    pub replies: i64,
    pub decisions: i64,
    pub repeated_paths: i64,
    pub repeated_questions: i64,
    pub answer_continuations: i64,
    pub check_recoveries: i64,
    pub operation_incidents: i64,
    pub operation_reconciliations: i64,
    pub assisted_since_issue: bool,
    pub repeat_reads: i64,
    pub revoked_reads: i64,
    pub manual: i64,
    pub manual_resumes: i64,
    pub resume_schedules: i64,
    pub resume_cancellations: i64,
    pub unsent: i64,
    pub handoffs: i64,
    pub retries: i64,
    pub resumes: i64,
    pub result_at: Option<String>,
}

/// 直近7日の推進の記録。同じ仕事のやり直しを含むイベントの回数。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveStats {
    /// 推進役が止まったチケットを AI で再開させた回数
    pub pushed: i64,
    /// 推進役が人にしかできないと判断して人に回した回数（推進の上限に達した分を含む）
    pub handed_off: i64,
    /// 一時的なエラーを AI を使わずにやり直した回数
    pub retried: i64,
    /// 見張っていた PR・Issue が条件を満たして、トークンを使わずに再開した回数
    pub unblocked: i64,
    /// 人がチケットに返事・指示をした回数
    pub human_replies: i64,
}

/// ブロックのチケットが待っている PR・Issue と、待っている状態。ハートビートがトークンを使わずに見張る
/// 実行役の順番待ち（store の task_drive）
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedWork {
    /// 監視条件の成立により作られた予約のみ。起動直前に再確認する。
    pub watch_resume: Option<Watch>,
    pub task_id: i64,
    /// 予約一覧を読んだ時のチケットの版。起動直前にも照合する。
    pub task_updated_at: String,
    /// 動かすと決めた AI エージェントのノードの id。推進役の push_task なら "push"
    pub worker: String,
    /// 実行役に渡す指示（空なら Belph の既定の指示）
    pub instructions: String,
    /// これより前には動かさない（一時的なエラーのやり直し）
    pub not_before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    /// https://github.com/<owner>/<name>/(pull|issues)/<n>
    pub url: String,
    pub until: WatchUntil,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchUntil {
    /// PR がマージされた
    Merged,
    /// PR がマージかクローズされた・Issue がクローズされた
    Closed,
    /// PR の最新コミットの CI が通った
    ChecksPassed,
}

impl WatchUntil {
    pub fn as_str(self) -> &'static str {
        match self {
            WatchUntil::Merged => "merged",
            WatchUntil::Closed => "closed",
            WatchUntil::ChecksPassed => "checks_passed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "merged" => Some(WatchUntil::Merged),
            "closed" => Some(WatchUntil::Closed),
            "checks_passed" => Some(WatchUntil::ChecksPassed),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WatchUntil::Merged => "マージ",
            WatchUntil::Closed => "クローズ",
            WatchUntil::ChecksPassed => "CI 成功",
        }
    }
}

/// 見張っている PR・Issue の今の様子（ハートビートが gh で見たもの）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedState {
    #[serde(default)]
    pub unavailable_count: u32,
    /// PR: OPEN / MERGED / CLOSED、Issue: OPEN / CLOSED。対象単位の取得不可は NOT_FOUND / FORBIDDEN
    pub state: String,
    /// PR の最新コミットの statusCheckRollup（Issue は ""）
    pub checks: String,
}

pub const WATCH_UNAVAILABLE_LIMIT: u32 = 3;

impl WatchedState {
    pub fn unavailable(&self) -> bool {
        matches!(self.state.as_str(), "NOT_FOUND" | "FORBIDDEN")
    }

    /// 監視条件を満たしていないが、同じ条件を待ち続けても進まない場合。
    pub fn setback(&self, until: WatchUntil) -> Option<&'static str> {
        if self.unavailable() && self.unavailable_count >= WATCH_UNAVAILABLE_LIMIT {
            return Some("監視先の取得不可が続いた");
        }
        match (until, self.state.as_str(), self.checks.as_str()) {
            (WatchUntil::Merged | WatchUntil::ChecksPassed, "CLOSED", _) => Some("PR が未マージで閉じられた"),
            (WatchUntil::ChecksPassed, "OPEN", "FAILURE" | "ERROR") => Some("CI が失敗した"),
            _ => None,
        }
    }

    /// 待っている状態になったか
    pub fn satisfies(&self, until: WatchUntil) -> bool {
        match until {
            WatchUntil::Merged => self.state == "MERGED",
            WatchUntil::Closed => matches!(self.state.as_str(), "MERGED" | "CLOSED"),
            WatchUntil::ChecksPassed => self.state == "MERGED" || (self.state == "OPEN" && self.checks == "SUCCESS"),
        }
    }
}

/// 画面に出す最終観測。自動再開の判定には今回の取得結果だけを使う。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchSample {
    #[serde(default)]
    pub unavailable_count: u32,
    #[serde(default)]
    pub needs_review: bool,
    pub at: String,
    pub state: String,
    pub checks: String,
}

/// Automaton Engine の保存する状態（automaton.rs）。再起動しても同じ変化で二度起こさない・定期の間隔を守る
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomatonState {
    #[serde(default)]
    pub watch_cursor: Option<String>,
    #[serde(default)]
    pub watch_history: std::collections::BTreeMap<String, WatchSample>,
    pub last_beat_at: Option<String>,
    pub last_wake_at: Option<String>,
    pub last_wake_reason: Option<String>,
    /// GitHub の変化のノードが前回見た様子（ノードの id ごと）。次はこれと比べる
    #[serde(default)]
    pub baselines: std::collections::BTreeMap<String, Observation>,
    /// 定期のノードが最後に動いた時刻（ノードの id ごと。再起動しても間隔を守る）
    #[serde(default)]
    pub fired: std::collections::BTreeMap<String, String>,
    /// AI エージェントが最後に動いた時刻（ノードの id ごと。プロンプトの {{last_run}}）
    #[serde(default)]
    pub agent_runs: std::collections::BTreeMap<String, String>,
    /// 数える部品が数えた回数（ノードの id ごと）
    #[serde(default)]
    pub counters: std::collections::BTreeMap<String, u32>,
    /// GitHub の変化のノードが最後に見た、見張っている PR・Issue の様子（URL ごと）。チケットで待つと決めたことが起きたかに使う
    #[serde(default)]
    pub watched: std::collections::BTreeMap<String, WatchedState>,
}

/// オートメーションの実行の記録の元
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunSource {
    /// 図をたどった1回分
    #[default]
    Flow,
    /// AI エージェントの1回分
    Agent,
    /// 実行役がチケットの会話で作業した1回分
    Work,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    #[default]
    Done,
    /// 見回ったが、何も起きなかった
    Quiet,
    Error,
    /// 途中で止めた・アプリの終了で途切れた
    Stopped,
}

/// 実行の中で通ったノード1つ
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStep {
    pub node: String,
    /// その時の名前（図から消えたノードも読めるように）
    pub name: String,
    /// 前のノードと、その出口。きっかけは None
    pub from: Option<String>,
    pub from_port: String,
    /// 入ってきた入口
    pub port: String,
    /// 流れてきた項目の数と、はじめの数件の名前
    pub count: usize,
    pub items: Vec<String>,
    /// どうなったか（「変化 2件」「はい 1・いいえ 2」）
    pub result: String,
    /// 見ただけでなく、何かを動かした・何かが起きた
    pub acted: bool,
}

/// AI の動き1つ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAct {
    pub at: String,
    pub text: String,
}

/// オートメーションの実行の記録1件（runlog.rs）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRun {
    pub id: i64,
    pub source: RunSource,
    pub state: RunState,
    /// まとめた記録では、最初の回の始まり
    pub started_at: String,
    /// 最後の回の始まり
    pub last_at: String,
    pub ended_at: Option<String>,
    /// まとめた回数（1 はまとめていない）
    pub repeats: u32,
    pub task_id: Option<i64>,
    /// 通ったファンクションの id（外側も含む）。最上位は空文字
    pub functions: Vec<String>,
    pub steps: Vec<RunStep>,
    /// AI の直近の動き（古い順）
    pub acts: Vec<RunAct>,
    /// AI の終わりの言葉・エラーの理由
    pub result: String,
}

impl AutomationRun {
    /// 始まりのノード
    pub fn root(&self) -> &str {
        self.steps.first().map_or("", |s| s.node.as_str())
    }

    /// 同じノードを同じ順に通ったか
    pub fn same_path(&self, other: &AutomationRun) -> bool {
        let path = |r: &AutomationRun| r.steps.iter().map(|s| (s.node.clone(), s.from.clone(), s.from_port.clone())).collect::<Vec<_>>();
        path(self) == path(other)
    }
}

/// ハートビートが1回の gh で見た GitHub の様子。キーはすべて URL
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    /// 自分が出した open PR
    pub prs: std::collections::BTreeMap<String, PrStatus>,
    /// 自分にアサインされた open Issue（先頭100件）
    pub assigned: std::collections::BTreeMap<String, IssueRef>,
    /// 自分にアサインされた open Issue の数
    pub assigned_count: i64,
    /// 未完了のチケットが出どころ（source_url）として持つ Issue
    pub held: std::collections::BTreeMap<String, IssueStatus>,
    /// ブロックのチケットが待つ PR・Issue の今の様子。比べる様子（baseline）には入れない
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub watched: std::collections::BTreeMap<String, WatchedState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrStatus {
    pub title: String,
    pub number: i64,
    /// owner/name
    pub repo: String,
    /// リポジトリ名
    pub name: String,
    pub head_sha: String,
    /// APPROVED / CHANGES_REQUESTED / REVIEW_REQUIRED / ""（GitHub の reviewDecision）
    pub review: String,
    /// SUCCESS / FAILURE / ERROR / PENDING / EXPECTED / ""（最新コミットの statusCheckRollup）
    pub checks: String,
    /// MERGEABLE / CONFLICTING / UNKNOWN
    pub mergeable: String,
    /// 自分以外が書いた最新のコメント・レビューの時刻（RFC3339。無ければ ""）
    pub others_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueRef {
    /// owner/name#n
    pub label: String,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueStatus {
    /// owner/name#n
    pub label: String,
    /// その Issue を持つチケット
    pub task_id: i64,
    /// OPEN / CLOSED / NOT_FOUND（消えた）
    pub state: String,
    /// 自分以外が書いた最新のコメントの時刻（RFC3339。無ければ ""）
    pub others_at: String,
}

/// 実行中の自己申告。受け入れ判定・段階とは独立。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerStep {
    pub text: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadReplies {
    pub ids: Vec<i64>,
    pub first_id: i64,
    pub last_id: i64,
    pub count: i64,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepMessage {
    pub index: usize,
    pub id: i64,
    pub kind: String,
    pub reply_event_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadGrant {
    pub id: String,
    pub path: String,
    pub uses: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusChange {
    pub at: String,
    pub previous: TaskStatus,
    pub current: TaskStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckDigest {
    pub through: i64,
    pub failures: i64,
    pub recoveries: i64,
    pub at: String,
    pub label: String,
    pub recovered: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusDigest {
    pub previous: TaskStatus,
    pub count: i64,
    pub through: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstructionStatus {
    pub revision: i64,
    pub id: i64,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveOperation {
    pub label: String,
    pub started_at: String,
    pub long_running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationIssue {
    pub id: i64,
    pub label: String,
    pub at: String,
    pub outcome: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImprovementFinding {
    pub id: i64,
    pub selected: bool,
    pub candidate: String,
    pub evidence: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BasisVersion {
    Denial,
    Report,
    Both,
    Neither,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportBasis {
    pub line: u32,
    pub version: BasisVersion,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rechecked: bool,
}

impl CompletedFeedback {
    pub(crate) fn needs_review(&self) -> bool {
        self.comparison == FileComparison::Changed || self.unresolved_read
    }
}

/// 却下時と完了報告時の比較。同じ内容でも途中の操作は保証しない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileComparison {
    Same,
    Changed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedFeedback {
    /// 実行役が根拠に挙げた読み取りと本文が一致した時点。数値や解釈の検証ではない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<ReportBasis>,
    /// 読み直しを返したが、再提出時の本文との一致が確認できなかった。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unresolved_read: bool,
    pub id: i64,
    pub comparison: FileComparison,
    /// 本人がこの不一致を確認した。通知の既読や修正済みとは別。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reviewed: bool,
    /// 最初に内容が異なる物理行。表計算上のレコード番号ではない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_difference: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

/// 実行役への内部プロンプトを含めず、待機の根拠だけをボードに渡す。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardTask {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub improvement_finding: Option<ImprovementFinding>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub pending_progress: std::collections::BTreeMap<i64, i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub step_messages: Vec<StepMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_summary: Option<ResolutionSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_failures: Vec<ReportedFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_report: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reviewed_operations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reconciled_operations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub operation_issues: Vec<OperationIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_digest: Option<StatusDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_digest: Option<CheckDigest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiet_since: Option<String>,
    /// 同じ会話での実行役交代を画面から判別する番号。MCP 接続先の UUID は含めない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_run: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub active_operations: Vec<ActiveOperation>,
    /// 未送信・受信未確認の追加指示。本文はチケットを開いた時だけ取得する。
    pub missed_instructions: Vec<i64>,
    pub uncertain_instructions: Vec<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub status_changes: Vec<StatusChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_grants: Vec<ReadGrant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_answered_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_decision: Option<DirectDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_context: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_replies: Option<UnreadReplies>,
    pub awaiting_replies: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instruction_queue: Vec<InstructionStatus>,
    /// 通常の指示も含めて一番新しい指示が、送信済みの却下時の伝言だった場合だけ。
    #[serde(skip)]
    pub(crate) latest_feedback: Option<i64>,
    /// 直近の却下時の伝言が現在の実行で送信済みとなり、その後の進捗がまだない場合。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_feedback_id: Option<i64>,
    /// 送信後の報告を受理した後はこちらだけを履歴への手掛かりとして返す。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_feedback_id: Option<i64>,
    /// 受理した完了報告と同じ実行で送信を確認した指示だけ。MCP の Task には含めない。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) completed_feedback: Option<CompletedFeedback>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub observed_checks: Vec<crate::observed::Check>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub previous_steps: Vec<WorkerStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worker_steps: Vec<WorkerStep>,
    #[serde(flatten)]
    pub task: Task,
    pub queued: bool,
    pub retry_at: Option<String>,
    /// 本人が指定した1回限りの再開。自走の再試行とは別に扱う。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_once_at: Option<String>,
    /// 予約前の停止時に確認した利用枠。現在の観測がない時だけ個別の判断に使う。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_limit_at: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resume_limit_at_unknown: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_schedule_resume: bool,
    /// 一括で新規予約できる案件。自動実行と提供元の最新の更新時刻は別途照合する。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_schedule_resumes_once: bool,
    /// アプリ終了で中断した1回限りの実行。再開には本人の操作が必要。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub interrupted_once: bool,
    pub watch: Option<Watch>,
    pub watch_sample: Option<WatchSample>,
}

/// 画面の初期表示に必要な全部
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// 未完了の全件 + 直近7日の完了・取り下げ
    pub tasks: Vec<BoardTask>,
    pub approvals: Vec<Approval>,
    /// 直近200件、古い順
    pub chat: Vec<ChatMessage>,
    pub sessions: Vec<ClaudeSession>,
    pub settings: Settings,
    pub engine: EngineState,
    /// 自走時のプロンプトの既定（設定画面で上書きを編集・既定に戻す時に使う）
    pub default_auto_prompts: AutoPrompts,
    /// オートメーションの図（保存が無ければ既定の図）
    pub workflow: crate::workflow::Workflow,
    /// 既定の図（今の動き。「既定に戻す」で使う）
    pub default_workflow: crate::workflow::Workflow,
    /// ノードの種類ごとの決まり
    pub workflow_catalog: crate::workflow::Catalog,
}

/// ミニ表示の吹き出しに一時的に出す節目の知らせ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Toast {
    /// "done" | "found" | "needs_you" | "blocked" | "error" | "info"
    pub kind: String,
    pub text: String,
    pub task_id: Option<i64>,
}

/// チケットのコード差分の状態
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffState {
    /// 変更されたファイルがある
    Ready,
    /// 変更されたファイルがない、またはまだ着手していない
    Empty,
    /// 作業ディレクトリが Git のリポジトリではない
    NotGit,
    /// 作業ディレクトリが見つからない
    MissingDir,
    /// 変更の記録がない（この機能より前に実行された仕事など）
    Unavailable,
    /// 取得に失敗した
    Error,
}

impl DiffState {
    pub fn as_str(self) -> &'static str {
        match self {
            DiffState::Ready => "ready",
            DiffState::Empty => "empty",
            DiffState::NotGit => "not_git",
            DiffState::MissingDir => "missing_dir",
            DiffState::Unavailable => "unavailable",
            DiffState::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ready" => DiffState::Ready,
            "empty" => DiffState::Empty,
            "not_git" => DiffState::NotGit,
            "missing_dir" => DiffState::MissingDir,
            "unavailable" => DiffState::Unavailable,
            "error" => DiffState::Error,
            _ => return None,
        })
    }
}

/// 変更の種類
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unknown,
}

/// 差分の1行
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// "add" | "del" | "context" | "meta"
    pub kind: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

/// 差分のひとかたまり
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

/// 変更されたファイル1つ分の差分
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    /// 変更後のパス（削除されたファイルは元のパス）
    pub path: String,
    /// 名前が変わった時だけ元のパス
    pub old_path: Option<String>,
    pub status: DiffStatus,
    pub binary: bool,
    pub additions: u64,
    pub deletions: u64,
    /// 差分が大きい時は省く（truncated を参照）
    pub hunks: Vec<DiffHunk>,
}

/// チケットの仕事で加わったコード差分
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDiff {
    pub task_id: i64,
    pub state: DiffState,
    pub message: Option<String>,
    pub repo_root: Option<String>,
    /// コメント送信時に着手時・現在のツリーと記録先を再照合する。保存済みの差分は対象外。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_version: Option<String>,
    /// 実行中のチケットで、今の作業ツリーとの差を返したもの
    pub live: bool,
    /// 同じ作業ツリーを別のチケットも記録していて、変更の帰属を区別できない
    #[serde(default)]
    pub shared_worktree: bool,
    /// 差分が大きいので、ファイル一覧と行数だけ
    pub truncated: bool,
    pub files: Vec<DiffFile>,
    pub additions: u64,
    pub deletions: u64,
    /// 着手時の状態を記録した時刻
    pub captured_at: Option<String>,
    /// この差分を計算・記録した時刻
    pub updated_at: Option<String>,
}

// src-tauri/src/models.rs と1:1で対応する型。Rust 側を変えたらここも変える。

export type TaskStatus = "todo" | "running" | "needs_you" | "blocked" | "done" | "dropped";
export type Executor = "background" | "desktop" | "human";
/** 開発の工程（上流から順）。開発でないタスクは持たない */
/** 開発の段階の id。並びと名前は設定（Settings.phaseRules）が持つ */
export type DevPhase = string;

export interface DecisionChoice {
  label: string;
  consequence: string;
  recommended: boolean;
}

export interface Verification {
  checkId?: string;
  guide?: string;
  method: string;
  observation: string;
  outcome: "passed" | "failed" | "unverified";
}

export interface ReportBrief {
  handoff?: boolean;
  verification?: Verification[];
  reply?: string | null;
  reportedAt: string;
  evidence: string | null;
  nextStep: string | null;
  choices: DecisionChoice[];
}

export interface WorkerStep {
  text: string;
  status: "pending" | "inProgress" | "completed" | "cancelled";
}

export interface ObservedCheck {
  failureCount?: number;
  diagnosisAt?: string;
  checkId?: string;
  carried?: boolean;
  label: string;
  at: string;
  outdated?: boolean;
  failed: boolean;
  recovered: boolean;
  exitCode: number | null;
}

export type ResolutionKind = "matched" | "reported" | "explained";

export interface MessageOrigin {
  restoredFrom?: number;
  quotedReplyId?: number;
}

/** 作成前の候補か、サーバー側でこのチケットと照合した作業場所。 */
export interface TaskWorkspace {
  state: "available" | "ready" | "detected" | "missing";
  taskId: number;
  updatedAt: string;
  source: string;
  root: string;
  branch: string;
  base: string;
  commit: string;
}

export interface Task {
  resolutionSummary?: { matched: number; reported: number; explained: number; latest: string; kind: ResolutionKind };
  readGrants?: { id: string; path: string; uses: number }[];
  checkDigest?: { through: number; failures: number; recoveries: number; at: string; label: string; recovered: boolean };
  statusDigest?: { previous: TaskStatus; count: number; through: number };
  statusChanges?: { at: string; previous: TaskStatus; current: TaskStatus; reason: string | null }[];
  openFailures?: { id: number; checkId?: string; currentCheckId?: string; recheckExitedAt?: string; method: string; observation: string; at: string }[];
  reviewedOperations?: string[];
  reconciledOperations?: string[];
  operationIssues?: { id: number; label: string; at: string; outcome: "tool_failed" | "tool_cancelled" }[];
  quietSince?: string;
  activeOperations?: { label: string; startedAt: string; longRunning: boolean }[];
  improvementFinding?: { id: number; selected: boolean; candidate: string; evidence: string };
  latestDecision?: {
    answerId: number;
    at: string;
    question: string;
    answer: string;
    previousReport?: Pick<ReportBrief, "evidence" | "nextStep" | "choices"> | null;
    firstReportAt?: string;
    receivedAt?: string;
  };
  previousAnswer?: string;
  /** 実行中の仕事について、回答より前の人待ちの判定を区別する。 */
  lastAnsweredAt?: string;
  previousContext?: {
    at: string;
    report: Pick<ReportBrief, "evidence" | "nextStep" | "choices"> | null;
  };
  missedInstructions?: number[];
  uncertainInstructions?: number[];
  awaitingReplies?: number;
  pendingProgress?: Record<number, number>;
  stepMessages?: { index: number; id: number; kind: string; replyEventId: number | null }[];
  instructionQueue?: { id: number; revision?: number; kind: "pending_instruction" | "steering_instruction" | "retry_instruction" | "launching_instruction" }[];
  /** 今回の実行中、直近の報告以降に送信を確認した却下時の指示。反映の証明には使わない。 */
  sentFeedbackId?: number;
  /** 報告後も同じ実行の最新指示に限り、送信の事実を参照できる。 */
  previousFeedbackId?: number;
  /** 本人の指示に対する二時点の比較と、実行役が明示的に挙げた読み取りの照合。 */
  completedFeedback?: {
    id: number;
    comparison: "same" | "changed" | "unknown";
    fileName?: string;
    firstDifference?: number;
    reviewed?: boolean;
    basis?: { line: number; version: "denial" | "report" | "both" | "neither"; rechecked?: boolean };
    unresolvedRead?: boolean;
  };
  unreadReplies?: { ids?: number[]; firstId: number; lastId: number; count: number; preview: string };
  observedChecks?: ObservedCheck[];
  pstackActive?: boolean;
  resumeReport?: {
    at: string;
    status: TaskStatus;
    line: string | null;
    evidence: string | null;
    nextStep: string | null;
    playbooks: string[];
  };
  previousSteps?: WorkerStep[];
  workerSteps?: WorkerStep[];
  brief?: ReportBrief | null;
  /** ボード取得時のみ。実行役の待ち行列と再試行の最早時刻 */
  activeRun?: number;
  queued?: boolean;
  retryAt?: string | null;
  resumeOnceAt?: string | null;
  /** 同じ会話・同じ停止に限り復元された提供元の更新予定（UNIX 秒）。予約そのものではない。 */
  resumeLimitAt?: number | null;
  /** 停止時に上限到達を確認済みだが、提供元が更新時刻を示していない。 */
  resumeLimitAtUnknown?: true;
  canScheduleResume?: boolean;
  /** 提供元の明示時刻に一緒に予約できる。時刻と下書きは画面側でも照合する。 */
  canScheduleResumesOnce?: boolean;
  interruptedOnce?: boolean;
  watchSample?: { at: string; state: string; checks: string; unavailableCount?: number; needsReview?: boolean } | null;
  watch?: { url: string; until: "merged" | "closed" | "checks_passed" } | null;
  id: number;
  /** チケットに書く短い題（目安20字） */
  title: string;
  /** 依頼内容・背景・完了条件（markdown） */
  detail: string;
  status: TaskStatus;
  executor: Executor;
  /** 今どうなっているかの一言（目安30字） */
  statusLine: string;
  /** 実行中の直近の動き。実行していない時は空 */
  activity: string;
  /** 着手できない理由（blocked の時） */
  blocker: string | null;
  /** 人に求めていること（needs_you の時） */
  needs: string | null;
  /** 完了時の成果の要約 */
  result: string | null;
  /** "chat" | "github" | "slack" | "notion" | "routine" | 任意 */
  source: string;
  sourceUrl: string | null;
  cwd: string | null;
  sessionId: string | null;
  /** 0=低 1=普通 2=高 */
  priority: number;
  /** YYYY-MM-DD */
  due: string | null;
  costUsd: number;
  createdAt: string;
  updatedAt: string;
  /** 並び順（小さいほど上）。ボードの並び・AI が着手する順。priority は新しいチケットの差し込み位置にだけ効く */
  rank: number;
  /** 今いる段階（plan の中の id）。実行役が段階を終えるたびに自分で次へ進める。段階を踏まない仕事は null */
  phase: DevPhase | null;
  /** この仕事が踏む段階の並び（仕事ごとに決める。段階の定義ごとチケットが持つ）。null はまだ決まっていない、[] は段階を踏まない仕事 */
  plan: PhaseRule[] | null;
}

export interface TaskEvent {
  /** 作業履歴で申請と判断を結ぶ。旧履歴や照合できない申請には付けない。 */
  approval?: Approval;
  approvalDecision?: boolean;
  resolutionKind?: ResolutionKind;
  verificationRecord?: {
    reportedAt: string;
    phase: DevPhase | null;
    label: string | null;
    movedTo: string | null;
    status: TaskStatus;
    line: string;
    checks: (Pick<Verification, "method" | "observation" | "outcome"> & {
      guide: string | null;
      matchedAtReport: boolean;
    })[];
  };
  revision?: number;
  reviewedAnswer?: {
    id: number;
    at: string;
    question: string;
    answer: string;
    reason: string;
    superseded: boolean;
    report: NonNullable<Task["previousContext"]>["report"];
  };
  requestedGuide?: string;
  guideEventId?: number;
  guideAt?: string;
  toolStartId?: number;
  toolStartedAt?: string;
  isApprovalFeedback?: boolean;
  /** 通信先がこの指示の送信に成功を返した場合のみ。at は判断時刻のまま。 */
  feedbackSent?: boolean;
  answeredQuestion?: string;
  laterAnswerId?: number;
  awaitingReply?: boolean;
  replyProgress?: { id: number; text: string; at: string };
  replyEventId?: number;
  id: number;
  taskId: number;
  at: string;
  /** "created" | "status" | "progress" | "phase" | "tool" | "approval" | "result" | "error" | "note"
   * | "push"（推進役が再開させた）| "handoff"（推進役が人に回した）| "retry"（一時的なエラーのやり直し）| "unblock"（見張りが解除した）| "drive"（推進役が見た） */
  kind: string;
  text: string;
}

/** チケットのコード差分の状態 */
export type DiffState = "ready" | "empty" | "not_git" | "missing_dir" | "unavailable" | "error";

export type DiffStatus = "added" | "modified" | "deleted" | "renamed" | "copied" | "type_changed" | "unknown";

/** 差分の1行 */
export interface DiffLine {
  /** "add" | "del" | "context" | "meta" */
  kind: string;
  oldLine: number | null;
  newLine: number | null;
  text: string;
}

/** 差分のひとかたまり */
export interface DiffHunk {
  header: string;
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
  lines: DiffLine[];
}

/** 変更されたファイル1つ分の差分 */
export interface DiffFile {
  /** 変更後のパス（削除されたファイルは元のパス） */
  path: string;
  /** 名前が変わった時だけ元のパス */
  oldPath: string | null;
  status: DiffStatus;
  binary: boolean;
  additions: number;
  deletions: number;
  /** 差分が大きい時は省く（TaskDiff.truncated を参照） */
  hunks: DiffHunk[];
}

/** レビューの対象位置。追加は変更後、削除は変更前の行番号。 */
export interface DiffAnchor {
  path: string;
  oldPath: string | null;
  kind: "add" | "del";
  line: number;
}

/** 送信時に差分と照合する。指示の本文とコードの原文は含めない。 */
export interface DiffSubmission {
  version: string;
  lines: DiffAnchor[];
}

/** チケットの仕事で加わったコード差分 */
export interface TaskDiff {
  reviewVersion?: string | null;
  /** 同じ作業ツリーで他のチケットと作業時間が重なった */
  sharedWorktree?: boolean;
  taskId: number;
  state: DiffState;
  message: string | null;
  repoRoot: string | null;
  /** 実行中のチケットで、今の作業ツリーとの差を返したもの */
  live: boolean;
  /** 差分が大きいので、ファイル一覧と行数だけ */
  truncated: boolean;
  files: DiffFile[];
  additions: number;
  deletions: number;
  /** 着手時の状態を記録した時刻 */
  capturedAt: string | null;
  /** この差分を計算・記録した時刻 */
  updatedAt: string | null;
}

export type ApprovalStatus = "pending" | "allowed" | "denied" | "expired";

export interface Approval {
  id: string;
  taskId: number | null;
  /** "secretary" | "collector" | "worker" */
  requester: string;
  toolName: string;
  input: unknown;
  /** 一目で判断できる日本語の要約 */
  summary: string;
  status: ApprovalStatus;
  createdAt: string;
  decidedAt: string | null;
}

export type ChatRole = "user" | "assistant" | "activity";

export interface ChatMessage {
  id: number;
  role: ChatRole;
  text: string;
  at: string;
}

export interface ClaudeSession {
  sessionId: string;
  pid: number;
  cwd: string;
  /** "interactive" | "background" など */
  kind: string;
  name: string | null;
  /** "busy" | "idle" など */
  status: string;
  /** epoch ms */
  startedAt: number;
  taskId: number | null;
}

export type AgentProvider = "claude_code" | "codex" | "open_code";

export interface AgentModel {
  id: string;
  label: string;
}

export const AGENT_PROVIDER_LABELS: Record<AgentProvider, string> = {
  claude_code: "Claude Code",
  codex: "Codex",
  open_code: "OpenCode",
};

export interface Settings {
  agentProvider: AgentProvider;
  claudeCodeModel: string | null;
  codexModel: string | null;
  openCodeModel: string | null;
  onboardingDone: boolean;
  /** 初期設定で到達した章（0〜4）。途中でやめた時は、この章の頭から再開する */
  onboardingChapter: number;
  workProfile: string;
  defaultCwd: string | null;
  autopilot: boolean;
  maxParallel: number;
  secretaryModel: string | null;
  workerModel: string | null;
  secretarySessionId: string | null;
  /** 実行役（検品の確認役は除く）を pstack の poteto-mode で進めさせる */
  pstack: boolean;
  /** AI に任せる仕事（desktop 担当・PR の修正）を Claude Desktop の会話で進める。オフならすべてバックグラウンド */
  desktopSessions: boolean;
  /** 開発の段階（上流から順）。並びがそのまま仕事の進む順になる */
  phaseRules: PhaseRule[];
  /** 自走時のプロンプトの上書き。空の項目は既定（Snapshot.defaultAutoPrompts）を使う */
  autoPrompts: AutoPrompts;
}

/** 自走時（Automaton Engine が起こす収集役と、実行役）のプロンプト */
/** 実行役のプロンプトの上書き（AI エージェントのプロンプトはオートメーションの図のノードに持つ） */
export interface AutoPrompts {
  /** 実行役（background・Desktop）に共通の自走の方針 */
  autonomy: string;
}

/** 開発の1工程の決まり。実行役への指示になり、受け入れ要件を全て満たすまで次の工程へ進めない */
export interface PhaseRule {
  pstackPlaybook?: string;
  phase: DevPhase;
  /** 画面に出す名前 */
  label: string;
  /** 受け入れ要件を誰が確かめるか。worker: 作業した実行役が根拠を出す / reviewer: 別の会話のレビュアーが PR を確かめる */
  verifier: Verifier;
  /** 作業フローの基本 */
  workflow: string;
  /** 注意点 */
  cautions: string;
  /** 受け入れ要件。工程を終える時に実行役が項目ごとに確かめて根拠を出す */
  acceptance: ChecklistItem[];
}

/** 検品のチェックリストの1項目 */
export interface ChecklistItem {
  /** 確認役が結果を返す時のキー（英数字と - _） */
  id: string;
  /** 何を担保するか */
  title: string;
  /** どう確かめるか・何を証跡に書くか（確認役への指示） */
  how: string;
  /** 対象のリポジトリ（owner/name か name）。空なら全リポジトリ */
  repos: string[];
  enabled: boolean;
}

export type CheckStatus = "ok" | "ng" | "human";
export type Verifier = "worker" | "reviewer";

/** チケット・段階・項目ごとの、受け入れ要件の最新の結果 */
export interface TaskCheck {
  taskId: number;
  phase: DevPhase;
  id: string;
  title: string;
  status: CheckStatus;
  checked: string;
  evidence: string;
  fix: string;
  at: string;
  /** レビューの結果なら、確かめた head */
  head: string | null;
  /** 前の push に対する結果（今の head は確かめ直している最中） */
  stale: boolean;
}

/** PR を作った開発のチケットと、その PR のレビューのチケット */
export interface PrLink {
  taskId: number;
  gateTaskId: number;
}

/** PR のレビューの今の様子 */
export interface GateInfo {
  taskId: number;
  prUrl: string;
  head: string | null;
  /** 今回の head に対して提出された最新の検品結果。再検品中は null */
  checkId?: number | null;
  /** 差し戻して直しに回した回数 */
  rounds: number;
  fixTaskId: number | null;
  summary: string | null;
}

export interface ChecksView {
  checks: TaskCheck[];
  links: PrLink[];
  gates: GateInfo[];
}

export interface CheckResult {
  id: string;
  title: string;
  status: CheckStatus;
  /** 何をどう確かめたか */
  checked: string;
  /** 結果と根拠 */
  evidence: string;
  /** ng の時に直すこと */
  fix: string;
}

/** 確認役が head ごとに出したチェックリストの結果 */
export interface PrCheck {
  id: number;
  taskId: number;
  prUrl: string;
  head: string;
  summary: string;
  items: CheckResult[];
  createdAt: string;
  /** 結果を書いた PR コメント */
}

export type SettingsPatch = Partial<Omit<Settings, "secretarySessionId">>;

/** 初期設定・パーソナライズ設定の対話の1手が、どの場面の物か。Belph はこれでアシスタントへの指示を選ぶ */
export type OnboardingStep =
  /** 裏で先に送る。履歴を調べ、推定と確認の問いを言う。保存しない */
  | "profile_guess"
  /** 役割とタスクの出どころを保存 */
  | "profile_role"
  | "profile_routine"
  /** 任せる範囲と作業ディレクトリを保存 */
  | "profile_delegate"
  /** 裏で先に送る。任せないことを自走方針に1行足す。足す物が無ければ足さない */
  | "policy_carry"
  | "policy"
  | "automation"
  | "stages_rules"
  | "stages_examples"
  | "stages_rest"
  /** 読むだけの場面での質問。答えるだけ */
  | "question"
  /** 変更の発言。原因の設定を探し、直して言う */
  | "edit"
  /** 変更の終わり。変えた物をまとめる */
  | "edit_end";

/** 設定の対話の1手（onboardingSay）の進み。アシスタントは順番待ちの手やチケットの知らせにも応答するので、
 *  自分が送った手の応答は、応答中かどうかではなく、これで見分ける */
export interface OnboardingTurn {
  /** onboardingSay が返した手の番号 */
  id: number;
  /** この手をアシスタントに渡した時の、最後のチャット id。これより後の発言が、この手への応答 */
  since: number;
  /** 応答が終わった（アシスタントに渡せずに捨てた時も true） */
  done: boolean;
}

export interface EngineState {
  /** 初回起動で応答を確認しているエージェント */
  startupAgent: AgentProvider | null;
  secretaryBusy: boolean;
  /** 設定の対話の手のうち、最後にアシスタントに渡した（または渡せずに捨てた）物。まだ1つも送っていなければ無い */
  onboardingTurn?: OnboardingTurn | null;
  /** 動いている AI エージェント（オートメーションのノードの id → 名前） */
  agents: Record<string, string>;
  /** 推進役に渡した時点のチケット更新日時。発言・依頼内容は含めない。 */
  assessing?: Record<string, Record<number, string>>;
  /** Claude の5時間枠の使用率 0-1 */
  rateLimitUtilization: number | null;
  rateLimitExpiresAt?: number | null;
  /** 実行上限以上で、提供元が更新時刻を明示した場合だけ使う UNIX 秒。 */
  resumeAtLimit?: number | null;
  resumeAtLimitUnknown?: boolean;
  resumeWaits?: Record<number, { at: string; cause: "capacity" | "limit" | "setup" | "workspace"; resetAt?: number }>;
  workerWaits?: Record<number, string>;
  startupWaits?: Record<number, { cause: "agent" | "workspace" | "pstack"; updatedAt: string }>;
  lastError: string | null;
  /** Automaton Engine が最後に GitHub を見た時刻 */
  lastBeatAt: string | null;
  /** Automaton Engine が最後に AI エージェントを起こした時刻 */
  lastWakeAt: string | null;
  /** その理由（「収集役: PR の CI が落ちた」など） */
  lastWakeReason: string | null;
  /** 直近7日の推進の記録 */
  drive: DriveStats;
  /** オートメーションのノードが最後に働いた時刻（ノードの id ごと。起動してから） */
  nodes: Record<string, string>;
}

// ---- オートメーションの図（src-tauri/src/workflow.rs と一致させる） ----

export type NodeKind =
  | "schedule"
  | "event"
  | "find_tasks"
  | "github_changes"
  | "filter"
  | "counter"
  /** 遂行の条件: 満たすまでチケットを順番待ちにする */
  | "gate"
  /** 開発の段階: 流れてきたチケットを、設定した段階の並びに沿って進める */
  | "stages"
  | "agent"
  | "task_action"
  /** 階層: 中にノードの図を持つ。中の入口・出口が、このノードの入口・出口になる */
  | "function"
  | "fn_input"
  | "fn_output";
export type NodeCategory = "trigger" | "data" | "condition" | "ai" | "action" | "structure";
/** 線を流れる項目の種類 */
export type Flow = "tick" | "tasks" | "changes";
/** 入口で受け取れるもの */
export type Input = "none" | "any" | "items";
/** 出口から出る項目の種類: 決まっている / 入口と同じ（条件）/ 出来事の種類で決まる */
export type Out = { type: "fixed"; flow: Flow } | { type: "same" } | { type: "by_event" };

export type Options = [string, string][];

export type FieldKind =
  | { type: "number"; min: number; max: number; default: number; unit: string }
  | { type: "bool"; default: boolean }
  | { type: "select"; options: Options; default: string }
  | { type: "choices"; options: Options; default: string[] }
  | { type: "text"; default: string; multiline: boolean }
  | { type: "rules" };

export interface FieldSpec {
  key: string;
  label: string;
  kind: FieldKind;
  /** key の値が values のどれかの時だけ出す */
  when?: { key: string; values: string[] };
  note?: string;
}

export interface KindSpec {
  kind: NodeKind;
  category: NodeCategory;
  label: string;
  summary: string;
  input: Input;
  /** 入口の並び（きっかけは空。数える部品は「数える」「0に戻す」の2つ） */
  inputs: { id: string; label: string }[];
  ports: { id: string; label: string; out: Out }[];
  fields: FieldSpec[];
}

export type ValueType =
  | { type: "number"; unit: string }
  | { type: "bool" }
  | { type: "text" }
  | { type: "select"; options: Options };

/** 条件で選べる項目。flow が null なら、どの項目でも使える全体の値 */
export interface ItemField {
  key: string;
  label: string;
  flow: Flow | null;
  value: ValueType;
  /** この出来事から来たチケットにだけある（エラー文・レビューの結論など） */
  event?: string;
}

/** 条件のルール1つ */
export interface Rule {
  field: string;
  op: string;
  value?: number | string | string[] | null;
}

export interface Catalog {
  kinds: KindSpec[];
  fields: ItemField[];
  /** 比べ方: [値, 表示, 使える型] */
  ops: [string, string, ValueType["type"]][];
}

export type ConfigValue = number | boolean | string | string[] | Rule[];

export interface WorkflowNode {
  id: string;
  kind: NodeKind;
  /** 画面に出す名前（空なら種類の名前） */
  title: string;
  config: Record<string, ConfigValue>;
  x: number;
  y: number;
  enabled: boolean;
  /** このノードが入っているファンクションの id（最上位には無い） */
  parent?: string;
}

export interface WorkflowEdge {
  from: string;
  port: string;
  to: string;
  /** つなぐ先の入口（ほとんどは in） */
  toPort: string;
}

export interface Workflow {
  nodes: WorkflowNode[];
  edges: WorkflowEdge[];
}

/** 実行の記録の元: 図をたどった1回分 / AI エージェントの1回分 / 実行役がチケットの会話で作業した1回分 */
export type RunSource = "flow" | "agent" | "work";
/** quiet: 見回ったが何も起きなかった / stopped: 途中で止めた・アプリの終了で途切れた */
export type RunState = "running" | "done" | "quiet" | "error" | "stopped";

/** 実行の中で通ったノード1つ（働く部品だけ。ファンクションと入口・出口は入らない） */
export interface RunStep {
  node: string;
  /** その時の名前（図から消えたノードも読めるように） */
  name: string;
  /** 前のノードと、その出口。きっかけは null */
  from: string | null;
  fromPort: string;
  /** 入ってきた入口 */
  port: string;
  /** 流れてきた項目の数と、はじめの数件の名前 */
  count: number;
  items: string[];
  /** どうなったか（「変化 2件」「はい 1・いいえ 2」） */
  result: string;
  /** 見ただけでなく、何かを動かした・何かが起きた */
  acted: boolean;
}

/** オートメーションの実行の記録1件 */
export interface AutomationRun {
  id: number;
  source: RunSource;
  state: RunState;
  /** まとめた記録では、最初の回の始まり */
  startedAt: string;
  /** 最後の回の始まり */
  lastAt: string;
  endedAt: string | null;
  /** まとめた回数（1 はまとめていない） */
  repeats: number;
  taskId: number | null;
  /** 通ったファンクションの id（外側も含む）。最上位は空文字 */
  functions: string[];
  steps: RunStep[];
  /** AI の直近の動き（古い順） */
  acts: { at: string; text: string }[];
  /** AI の終わりの言葉・エラーの理由 */
  result: string;
}

/** 記録が増えた・進んだ。removed は、まとめて消えた記録の id */
export interface RunEvent {
  run: AutomationRun;
  removed: number | null;
}

/** 直近7日の推進の記録。人が手を入れた回数が減り、AI が自分で進めた回数が増えるほど推進力が高い */
export interface TaskEffort {
  taskId: number;
  replies: number;
  decisions: number;
  repeatedPaths: number;
  repeatedQuestions: number;
  answerContinuations: number;
  checkRecoveries: number;
  operationIncidents: number;
  operationReconciliations: number;
  assistedSinceIssue: boolean;
  repeatReads: number;
  revokedReads: number;
  manualResumes: number;
  resumeSchedules: number;
  resumeCancellations: number;
  manual: number;
  unsent: number;
  handoffs: number;
  retries: number;
  resumes: number;
  resultAt: string | null;
}

export interface DriveStats {
  /** 推進役が止まったチケットを AI で再開させた回数 */
  pushed: number;
  /** 推進役が人にしかできないと判断して人に回した回数 */
  handedOff: number;
  /** 一時的なエラーを AI を使わずにやり直した回数 */
  retried: number;
  /** 見張っていた PR・Issue が条件を満たして再開した回数 */
  unblocked: number;
  /** 人がチケットに返事・指示をした回数 */
  humanReplies: number;
}

export interface Snapshot {
  tasks: Task[];
  approvals: Approval[];
  chat: ChatMessage[];
  sessions: ClaudeSession[];
  settings: Settings;
  engine: EngineState;
  /** 自走時のプロンプトの既定 */
  defaultAutoPrompts: AutoPrompts;
  /** オートメーションの図（保存が無ければ既定の図） */
  workflow: Workflow;
  /** 既定の図（今の動き） */
  defaultWorkflow: Workflow;
  /** 部品の決まり・条件で選べる項目・比べ方 */
  workflowCatalog: Catalog;
}

export type ToastKind = "done" | "found" | "needs_you" | "blocked" | "error" | "info";

export interface Toast {
  kind: ToastKind;
  text: string;
  taskId: number | null;
}

export type Mode = "mini" | "full";

/** パーソナライズ設定の対話で開く画面。phase: 開く段階の型 / node: 選ぶノード */
export interface PersonalizeShow {
  part: "profile" | "autonomy" | "stages" | "automation";
  phase?: string;
  node?: string;
}

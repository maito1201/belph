// 画面から見たバックエンド。Tauri 上では tauriClient、ブラウザ・テストでは mockClient を使う。

import type {
  AgentModel,
  AgentProvider,
  Approval,
  AutomationRun,
  PhaseRule,
  RunEvent,
  ChatMessage,
  ClaudeSession,
  EngineState,
  Mode,
  OnboardingStep,
  ChecksView,
  Settings,
  SettingsPatch,
  Snapshot,
  MessageOrigin,
  Task,
  TaskWorkspace,
  TaskDiff,
  DiffSubmission,
  TaskEvent,
  TaskEffort,
  Toast,
  Workflow, PersonalizeShow } from "./types";

export interface BackendEvents {
  "ticket-requested": null;
  "tasks-changed": Task[];
  "approvals-changed": Approval[];
  "chat-message": ChatMessage;
  /** 秘書が書いている途中の文章。空文字で消す */
  "chat-stream": { text: string };
  "sessions-changed": ClaudeSession[];
  "settings-changed": Settings;
  "engine-changed": EngineState;
  toast: Toast;
  "workflow-changed": Workflow;
  "automation-run": RunEvent;
  /** アシスタントが、パーソナライズ設定の対話で見せたい画面 */
  "personalize-show": PersonalizeShow;
}

export type EventName = keyof BackendEvents;
export type Unlisten = () => void;

export interface PstackCatalog {
  version: string | null;
  worker: boolean;
  guides: { name: string; when: string }[];
  playbooks?: { name: string; when: string }[];
}

/** 画面で人が確認した時点の PR と検品結果とチケットの版。 */
export interface ExpectedReview {
  head: string;
  checkId: number;
  status: Task["status"];
  updatedAt: string;
}

export interface BelphClient {
  getSnapshot(): Promise<Snapshot>;
  checkPstack(): Promise<PstackCatalog>;
  getAgentModels(provider: AgentProvider): Promise<AgentModel[]>;
  checkAgentModel(provider: AgentProvider): Promise<string>;
  /** 秘書に話しかける。全ての操作は基本これで行う */
  sendChat(text: string): Promise<void>;
  decideApproval(id: string, allow: boolean, message?: string, repeatRead?: boolean, compareReadId?: string): Promise<void>;
  scheduleResumeOnce(taskId: number, updatedAt: string, resetAt?: number, replaceAt?: string): Promise<void>;
  scheduleResumesOnce(items: { taskId: number; updatedAt: string }[], resetAt: number): Promise<void>;
  cancelResumeOnce(taskId: number, at: string): Promise<void>;
  revokeRead(taskId: number, grantId: string): Promise<void>;
  getTaskEffort(): Promise<TaskEffort[]>;
  getTaskEvents(taskId: number): Promise<TaskEvent[]>;
  getTaskWorkspace(taskId: number): Promise<TaskWorkspace | null>;
  startTicket(taskId: number, updatedAt: string, message: string, workspace: TaskWorkspace | null): Promise<void>;
  /** チケットの仕事で加わったコード差分（実行中なら今の作業ツリーとの差） */
  getTaskDiff(taskId: number): Promise<TaskDiff>;
  /** 受け入れ要件の結果（チケット・段階・項目ごと）と、PR のレビューとのつながり */
  getChecks(): Promise<ChecksView>;
  /** オートメーションの実行の記録（新しい順。ファンクションごとに直近の分） */
  getAutomationRuns(): Promise<AutomationRun[]>;
  /** 仕事が踏む段階の並びを決め直す（人が詳細パネルで編集）。今の段階が並びから消えれば最初の段階になる */
  setTaskPlan(taskId: number, plan: PhaseRule[]): Promise<void>;
  /** チケットの並べ替え。beforeId の直前へ（null なら列の末尾）。並び順が着手順になる */
  moveTask(taskId: number, beforeId: number | null): Promise<Task>;
  /** 緊急停止 */
  acknowledgeDeliveryIssue(taskId: number, eventId: number): Promise<void>;
  acknowledgeFileDifference(taskId: number, instructionId: number): Promise<void>;
  acknowledgeChanges(changeIds: number[], checkIds?: number[]): Promise<void>;
  readReplies(taskId: number, through: number): Promise<void>;
  editInstruction(taskId: number, eventId: number, revision: number, kind: string, text: string): Promise<void>;
  withdrawInstruction(taskId: number, eventId: number, revision?: number): Promise<void>;
  messageTask(taskId: number, message: string, target: Pick<Task, "status" | "executor" | "sessionId" | "activeRun" | "blocker"> & MessageOrigin,
    decision?: string | null, guide?: string, review?: DiffSubmission): Promise<void>;
  stopTask(taskId: number): Promise<Task>;
  /** 手動完了。PR 検品をマージ可にする場合のみ確認済みの版が必須。 */
  completeTask(taskId: number, expectedReview?: ExpectedReview): Promise<Task>;
  /** タスクのセッションを Claude Desktop で開く */
  openInDesktop(taskId: number): Promise<Task>;
  updateSettings(patch: SettingsPatch): Promise<Settings>;
  /** 対話の1手を送る。asked（画面が聞いた固定の文）を assistant、text を user としてチャットに保存し、
   *  場面の指示を付けた内部メッセージをアシスタントへ送る。アシスタントが応答中なら、順番待ちになる。
   *  戻り値は、この手の番号。どこからがこの手への応答で、いつ終わったかは、engine.onboardingTurn で届く */
  onboardingSay(step: OnboardingStep, asked: string | null, text: string | null): Promise<number>;
  /** 初期設定を終える。onboarding_done=true を保存 → settings-changed → 完了の一言をチャットに保存 →
   *  work_profile が空でなければ収集を頼む */
  finishOnboarding(): Promise<Settings>;
  /** オートメーションの図を保存する（確かめて断られたら理由のエラー） */
  saveWorkflow(workflow: Workflow): Promise<Workflow>;
  /** 既定の図に戻す */
  resetWorkflow(): Promise<Workflow>;
  setMode(mode: Mode, taskId?: number): Promise<void>;
  takeTicketRequest(): Promise<number | null>;
  /** ミニ表示の大きさを中身に合わせる */
  resizeMini(width: number, height: number): Promise<void>;
  /** 外部 URL をブラウザで開く */
  openUrl(url: string): Promise<void>;
  listen<E extends EventName>(event: E, handler: (payload: BackendEvents[E]) => void): Promise<Unlisten>;
  /** このウィンドウが mini か full か */
  windowMode(): Mode;
}

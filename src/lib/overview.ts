import { formatTime } from "./localTime";
import { scheduledResume } from "./rateLimit";
// 「今どうなっているか」の要約。ヘッダーとミニ表示が使う。

import type { Snapshot, Task } from "../api/types";
import type { MarkMood } from "../components/BelphMark";

export interface Overview {
  running: number;
  handling: number;
  needsYou: number;
  blocked: number;
  todo: number;
  /** 今日完了した数 */
  doneToday: number;
  pendingApprovals: number;
  startupWaiting: number;
  /** Belph のタスクに紐づかない Claude セッションのうち busy の数（Desktop で動いている作業） */
  externalBusy: number;
  /** 一言の要約（目安25字）。例: "2件実行中・要対応1件" */
  headline: string;
  mood: MarkMood;
}

/** エラー文は吹き出しに収まるよう1行目の先頭だけ出す */
const ERROR_MAX_CHARS = 24;

export const STOPPED_SUFFIX = "。再開するときはアシスタントに伝えてください";

/** 送信待ちや返答待ちは、届かなかった指示の確認に含めない。 */
export function needsDeliveryCheck(t: Task): boolean {
  return !!(t.missedInstructions?.length || t.uncertainInstructions?.length);
}

/** 完了報告と内容の確認は別。通知を既読にしただけでは要対応から外さない。 */
export function needsFileReview(task: Task): boolean {
  const proof = task.completedFeedback;
  return task.status === "done" && task.executor === "background" && !!proof?.fileName &&
    (proof.comparison === "changed" || !!proof.unresolvedRead) && !proof.reviewed;
}

function workerWait(s: Snapshot, t: Task) {
  const issue = s.engine.startupWaits?.[t.id];
  if (issue && issue.updatedAt !== t.updatedAt) return undefined;
  return s.engine.workerWaits?.[t.id];
}

export function startupProblems(s: Snapshot) {
  type Problem = { cause: "agent" | "workspace" | "pstack"; reason: string; tasks: Task[] };
  const groups = new Map<string, Problem>();
  if (!s.settings.autopilot || !s.settings.onboardingDone || !s.engine.startupWaits) return [];
  const pending = new Set(s.approvals.filter(a => a.status === "pending").map(a => a.taskId));
  for (const t of s.tasks) {
    const issue = s.engine.startupWaits[t.id];
    if (!issue || !t.queued || t.executor === "human" || pending.has(t.id) || needsDeliveryCheck(t) ||
        !["todo", "needs_you", "blocked"].includes(t.status) || t.blocker?.endsWith(STOPPED_SUFFIX)) continue;
    const reason = workerWait(s, t)?.replace(/^起動待ち · /, "");
    if (!reason) continue;
    const key = issue.cause + ":" + reason;
    const group = groups.get(key);
    if (group) group.tasks.push(t);
    else groups.set(key, { cause: issue.cause, reason, tasks: [t] });
  }
  return Array.from(groups.values());
}

/** 予約の猶予は1時間。利用枠が先に回復しない限り、この予約では起動できない。 */
export function lateResumeReset(s: Snapshot, t: Task): number | undefined {
  const at = scheduledResume(t);
  if (!at || s.engine.resumeAtLimitUnknown || needsDeliveryCheck(t) ||
      s.approvals.some(a => a.status === "pending" && a.taskId === t.id)) return;
  const wait = s.engine.resumeWaits?.[t.id];
  if (wait?.at === at && wait.cause !== "limit") return;
  const reset = s.engine.resumeAtLimit ?? (wait?.at === at ? wait?.resetAt : undefined);
  if (reset == null || !Number.isSafeInteger(reset) || !Number.isFinite(new Date(reset * 1000).getTime())) return;
  if (reset * 1000 >= Date.parse(at) + 3600000) return reset;
}

/** 実際に判断中か、実行の予約がある時だけ回答待ちから外す。停止・承認・新しい質問は優先する。 */
export function handlingStep(s: Snapshot, t: Task): string | null {
  if ((t.status !== "needs_you" && t.status !== "blocked") || t.executor === "human" ||
      t.blocker?.endsWith(STOPPED_SUFFIX) || t.blocker?.startsWith("レビュー待ち: ") ||
      s.approvals.some((a) => a.status === "pending" && a.taskId === t.id)) return null;
  if (scheduledResume(t)) return lateResumeReset(s, t) == null ? "再開を予約済み" : null;
  if (t.queued) {
    if (!s.settings.autopilot || !s.settings.onboardingDone) return null;
    const reason = workerWait(s, t);
    if (s.engine.startupWaits?.[t.id]?.updatedAt === t.updatedAt || reason?.startsWith("起動待ち · ")) return null;
    return reason ?? (t.retryAt ? "自動再試行待ち" : "実行役の順番待ち");
  }
  if (Object.entries(s.engine.assessing ?? {}).some(([node, tasks]) =>
    s.engine.agents[node] && tasks[t.id] === t.updatedAt)) return "推進役が次の手を検討中";
  return null;
}

/** 実行待ちの理由は、予約が取り消された後の別の質問に流用しない。 */
export function taskWaitReason(s: Snapshot, t: Task, watchGap?: string): string | undefined {
  const handling = handlingStep(s, t);
  const reservation = scheduledResume(t);
  if (reservation) {
    const late = lateResumeReset(s, t);
    if (late != null) return "利用枠の更新は " + formatTime(new Date(late * 1000).toISOString()) + " の予定です";
    const wait = s.engine.resumeWaits?.[t.id];
    if (!handling || wait?.at !== reservation) return undefined;
    if (wait.cause === "capacity") return "同時実行の空き待ち";
    if (wait.cause === "setup") return "初期設定の完了待ち";
    if (wait.cause === "workspace") return "専用の作業場所の復旧待ち";
    const reset = s.engine.resumeAtLimitUnknown ? undefined : s.engine.resumeAtLimit ?? wait.resetAt;
    if (reset == null || !Number.isFinite(new Date(reset * 1000).getTime())) return "利用枠の更新待ち · 時刻未定";
    return "利用枠の更新待ち · " + formatTime(new Date(reset * 1000).toISOString()) + " 予定";
  }
  if (t.status === "needs_you") return handling ?? (t.queued && s.settings.autopilot ? workerWait(s, t) : undefined);
  if (t.queued) return workerWait(s, t);
  return handling ?? (t.watch ? watchGap : undefined);
}

export function computeOverview(s: Snapshot, now: Date = new Date()): Overview {
  // ボードと同じくチケットごとに1件。詳細を開けない依頼は個別に数える。
  const taskIds = new Set(s.tasks.map((t) => t.id));
  const pending = new Set<number>();
  let standalone = 0;
  for (const a of s.approvals) {
    if (a.status !== "pending") continue;
    if (a.taskId == null || !taskIds.has(a.taskId)) standalone++;
    else pending.add(a.taskId);
  }
  // 同じ仕事に承認・送信の確認・質問が重なったら、最初に確認するものだけ数える。
  const unapproved = s.tasks.filter((t) => !pending.has(t.id));
  const remaining = unapproved.filter((t) => !needsDeliveryCheck(t) && !needsFileReview(t));
  const confirmations = unapproved.length - remaining.length;
  const requests = remaining.filter((t) => t.status === "needs_you");
  const handling = requests.filter((t) => handlingStep(s, t)).length;
  const blocked = remaining.filter((t) => t.status === "blocked");
  const resuming = blocked.filter((t) => handlingStep(s, t)).length;
  const counts = {
    startupWaiting: startupProblems(s).reduce((n, group) => n + group.tasks.length, 0),
    running: remaining.filter((t) => t.status === "running").length,
    handling: handling + resuming,
    needsYou: confirmations + requests.length - handling,
    blocked: blocked.length - resuming,
    todo: remaining.filter((t) => t.status === "todo").length,
    doneToday: remaining.filter((t) => t.status === "done" && isSameLocalDate(t.updatedAt, now)).length,
    pendingApprovals: pending.size + standalone,
    externalBusy: s.sessions.filter((x) => x.taskId === null && x.status === "busy").length,
  };
  return {
    ...counts,
    headline: headlineOf(s, counts),
    mood: moodOf(s, counts),
  };
}

type Counts = Omit<Overview, "headline" | "mood">;

/** 優先順: 停止 > 承認待ち > 初回 > 要対応 > 実行中 > AI エージェントが動作中 > 本日完了 > 新着 > なし */
function headlineOf(s: Snapshot, c: Counts): string {
  const { lastError } = s.engine;
  const agents = Object.values(s.engine.agents);
  if (lastError) return `停止中: ${shorten(lastError)}`;
  if (c.pendingApprovals > 0) return `承認待ち ${c.pendingApprovals}件`;
  if (!s.settings.onboardingDone) return "初期設定が未完了です";
  const parts: string[] = [];
  if (c.needsYou > 0) parts.push(`要対応 ${c.needsYou}件`);
  if (c.startupWaiting > 0) parts.push(`起動待ち ${c.startupWaiting}件`);
  if (c.running > 0) parts.push(`実行中 ${c.running}件`);
  if (c.handling > 0) parts.push(`Belph が対応中 ${c.handling}件`);
  if (c.externalBusy > 0 && c.running > 0) parts.push(`Desktop ${c.externalBusy}件`);
  if (parts.length > 0) return parts.join("・");
  if (agents.length > 0) return `${agents.join("・")}が動作中`;
  if (c.doneToday > 0) return `本日完了 ${c.doneToday}件`;
  if (c.todo > 0) return `新着 ${c.todo}件`;
  if (c.blocked > 0) return `ブロック ${c.blocked}件`;
  return "タスクはありません";
}

function moodOf(s: Snapshot, c: Counts): MarkMood {
  const { lastError, secretaryBusy } = s.engine;
  const agents = Object.keys(s.engine.agents).length;
  if (lastError || c.pendingApprovals > 0 || c.needsYou > 0 || c.startupWaiting > 0) return "alert";
  if (c.running > 0 || c.handling > 0 || agents > 0 || secretaryBusy) return "working";
  if (c.doneToday > 0) return "happy";
  return "sleeping";
}

function isSameLocalDate(iso: string, now: Date): boolean {
  const d = new Date(iso);
  return d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
}

function shorten(text: string): string {
  const firstLine = text.trim().split("\n")[0];
  const chars = Array.from(firstLine);
  return chars.length > ERROR_MAX_CHARS ? `${chars.slice(0, ERROR_MAX_CHARS).join("")}…` : firstLine;
}

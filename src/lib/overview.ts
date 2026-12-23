// 「今どうなっているか」の要約。ヘッダーとミニ表示が使う。

import type { Snapshot, Task } from "../api/types";
import type { MarkMood } from "../components/BelphMark";

export interface Overview {
  running: number;
  needsYou: number;
  blocked: number;
  todo: number;
  /** 今日完了した数 */
  doneToday: number;
  pendingApprovals: number;
  /** Belph のタスクに紐づかない Claude セッションのうち busy の数（Desktop で動いている作業） */
  externalBusy: number;
  /** 一言の要約（目安25字）。例: "2件実行中・要対応1件" */
  headline: string;
  mood: MarkMood;
}

/** エラー文は吹き出しに収まるよう1行目の先頭だけ出す */
const ERROR_MAX_CHARS = 24;

export function computeOverview(s: Snapshot, now: Date = new Date()): Overview {
  const count = (st: Task["status"]) => s.tasks.filter((t) => t.status === st).length;
  const counts = {
    running: count("running"),
    needsYou: count("needs_you"),
    blocked: count("blocked"),
    todo: count("todo"),
    doneToday: s.tasks.filter((t) => t.status === "done" && isSameLocalDate(t.updatedAt, now)).length,
    pendingApprovals: s.approvals.filter((a) => a.status === "pending").length,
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
  if (c.running > 0) parts.push(`実行中 ${c.running}件`);
  if (c.externalBusy > 0 && c.running > 0) parts.push(`Desktop ${c.externalBusy}件`);
  if (parts.length > 0) return parts.join("・");
  if (agents.length > 0) return `${agents.join("・")}が動作中`;
  if (c.doneToday > 0) return `本日完了 ${c.doneToday}件`;
  if (c.todo > 0) return `新着 ${c.todo}件`;
  return "タスクはありません";
}

function moodOf(s: Snapshot, c: Counts): MarkMood {
  const { lastError, secretaryBusy } = s.engine;
  const agents = Object.keys(s.engine.agents).length;
  if (lastError || c.pendingApprovals > 0 || c.needsYou > 0) return "alert";
  if (c.running > 0 || agents > 0 || secretaryBusy) return "working";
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

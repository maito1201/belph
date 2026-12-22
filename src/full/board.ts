// ボードの振り分け・並び・表示用の小さな変換。画面から切り離してテストする。

import {
  BookText,
  CornerDownRight,
  GitPullRequest,
  Hash,
  Monitor,
  Pin,
  Repeat,
  MessageSquare,
  Server,
  User,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import type { Approval, Executor, Task, TaskStatus } from "../api/types";
import { GithubIcon } from "../components/icons";

export interface Board {
  /** 「あなたの出番」列の先頭に出す承認待ち（待ちが長い順） */
  approvals: Approval[];
  needsYou: Task[];
  running: Task[];
  todo: Task[];
  blocked: Task[];
  /** done と dropped（新しい順）。どこまで「最近」かはバックエンドが決める（7日） */
  closed: Task[];
}

const time = (iso: string) => {
  const t = Date.parse(iso);
  return Number.isNaN(t) ? 0 : t;
};

/** 未完了の並び: 人が決めた並び順（rank）。AI もこの順に着手する */
export function compareOpen(a: Task, b: Task): number {
  return a.rank - b.rank || a.id - b.id;
}

export interface MoveResult {
  /** 動かした後の列の並び */
  order: number[];
  /** バックエンドに渡す「この直前に置く」チケット。末尾なら null */
  beforeId: number | null;
}

/** 列の中で activeId を overId の位置へ動かした結果。動かない時は null */
export function moveWithin(ids: number[], activeId: number, overId: number): MoveResult | null {
  const from = ids.indexOf(activeId);
  const to = ids.indexOf(overId);
  if (from < 0 || to < 0 || from === to) return null;
  const order = ids.filter((id) => id !== activeId);
  order.splice(to, 0, activeId);
  return { order, beforeId: order[to + 1] ?? null };
}

/** キーボード（Alt+↑/↓）で1つ上・下へ */
export function stepWithin(ids: number[], id: number, dir: -1 | 1): MoveResult | null {
  const over = ids[ids.indexOf(id) + dir];
  return over === undefined ? null : moveWithin(ids, id, over);
}

export function buildBoard(tasks: Task[], approvals: Approval[]): Board {
  const pick = (...st: TaskStatus[]) => tasks.filter((t) => st.includes(t.status));
  const pending = approvals.filter((a) => a.status === "pending").sort((a, b) => time(a.createdAt) - time(b.createdAt));
  // 承認待ちのチケットは承認カード（#id 題を出す）と二重にしない
  const awaiting = new Set(pending.map((a) => a.taskId));
  return {
    approvals: pending,
    needsYou: pick("needs_you")
      .filter((t) => !awaiting.has(t.id))
      .sort(compareOpen),
    running: pick("running").sort(compareOpen),
    todo: pick("todo").sort(compareOpen),
    blocked: pick("blocked").sort(compareOpen),
    closed: pick("done", "dropped").sort((a, b) => time(b.updatedAt) - time(a.updatedAt)),
  };
}

/** 開発の工程（上流から順）。models.rs の DevPhase と同じ並び */
export const STATUS_LABEL: Record<TaskStatus, string> = {
  needs_you: "要対応",
  running: "実行中",
  todo: "新着",
  blocked: "ブロック",
  done: "完了",
  dropped: "取りやめ",
};

type IconComponent = LucideIcon | typeof GithubIcon;

const SOURCES: Record<string, { icon: IconComponent; label: string }> = {
  github: { icon: GithubIcon, label: "GitHub" },
  slack: { icon: Hash, label: "Slack" },
  notion: { icon: BookText, label: "Notion" },
  routine: { icon: Repeat, label: "定例" },
  chat: { icon: MessageSquare, label: "チャット" },
  followup: { icon: CornerDownRight, label: "後続" },
  pr_gate: { icon: GitPullRequest, label: "PRレビュー" },
  pr_fix: { icon: Wrench, label: "PR修正" },
};

export function sourceInfo(source: string): {
  icon: IconComponent;
  label: string;
} {
  return SOURCES[source] ?? { icon: Pin, label: source || "その他" };
}

export const EXECUTOR_BADGE: Record<Executor, { icon: LucideIcon; label: string; title: string }> = {
  background: {
    icon: Server,
    label: "バックグラウンド",
    title: "Belph がバックグラウンドで実行",
  },
  desktop: {
    icon: Monitor,
    label: "Desktop",
    title: "Claude Desktop の会話で実行",
  },
  human: { icon: User, label: "自分", title: "自分で対応" },
};

const pad = (n: number) => String(n).padStart(2, "0");
const localDay = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const monthDay = (ymd: string) => {
  const [, m, d] = ymd.split("-");
  return `${Number(m)}/${Number(d)}`;
};

/** 期限の表示。urgent は今日まで・期限切れ */
export function formatDue(due: string, now: Date = new Date()): { text: string; urgent: boolean } {
  const today = localDay(now);
  if (due === today) return { text: "今日まで", urgent: true };
  if (due < today) return { text: `${monthDay(due)} 期限切れ`, urgent: true };
  return { text: `〜${monthDay(due)}`, urgent: false };
}

/** 履歴などの時刻。今日なら時刻だけ */
export function formatTime(iso: string, now: Date = new Date()): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return localDay(d) === localDay(now) ? hm : `${d.getMonth() + 1}/${d.getDate()} ${hm}`;
}

/** 経過時間の短い表示（「たった今」「5分」「3時間」「2日」）。チケットの右上に出す */
export function formatAgo(iso: string, now: Date = new Date()): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "";
  const min = Math.floor(Math.max(0, now.getTime() - t) / 60000);
  if (min < 1) return "たった今";
  if (min < 60) return `${min}分`;
  const h = Math.floor(min / 60);
  if (h < 24) return `${h}時間`;
  return `${Math.floor(h / 24)}日`;
}

export function errorText(e: unknown): string {
  if (e instanceof Error) return e.message;
  return typeof e === "string" ? e : JSON.stringify(e);
}

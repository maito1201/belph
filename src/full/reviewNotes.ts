import type { DiffAnchor, DiffFile, DiffLine, Task, TaskDiff, TaskEvent } from "../api/types";
import { reference } from "./diff";

export interface Target {
  anchor: DiffAnchor;
  label: string;
  code: string;
  scope: string;
}
export interface Note extends Target {
  body: string;
}
export interface Submitted extends Note {
  message: string;
  afterId: number;
}
export interface ReviewState {
  selected?: string;
  drafts: Note[];
  submitted: Submitted[];
  sending?: boolean;
  error?: string;
  positions?: Map<string, number>;
}

export function recipient(task: Task, diff: TaskDiff | null) {
  if (task.status !== "running" || task.executor !== "background" || task.activeRun == null ||
      !diff?.live || diff.taskId !== task.id || !diff.reviewVersion || diff.truncated ||
      diff.state !== "ready" || diff.sharedWorktree) return null;
  return JSON.stringify([task.id, task.activeRun, task.sessionId, diff.repoRoot]);
}

export function targetOf(file: DiffFile, row: DiffLine, scope: string): Target | null {
  const label = reference(file, row);
  if (!label || (row.kind !== "add" && row.kind !== "del")) return null;
  const line = row.kind === "add" ? row.newLine : row.oldLine;
  if (line == null) return null;
  return { anchor: { path: file.path, oldPath: file.oldPath, kind: row.kind, line }, label, code: row.text, scope };
}

// 送る位置には旧パスも含める。コード本文は画面内での照合にのみ使う。
export function matches(note: Target, file: DiffFile, row: DiffLine) {
  const { path, oldPath, kind, line } = note.anchor;
  return path === file.path && oldPath === file.oldPath && kind === row.kind &&
    line === (kind === "add" ? row.newLine : row.oldLine) && row.text === note.code;
}

export function attached(note: Target, diff: TaskDiff | null) {
  if (diff?.state !== "ready" || diff.sharedWorktree || diff.truncated) return false;
  const file = diff.files.find(f => f.path === note.anchor.path);
  return !!file?.hunks.some(h => h.lines.some(row => matches(note, file, row)));
}

export function reviewMessage(notes: Note[]) {
  return notes.map(n => n.label + "\n" + n.body.trim()).join("\n\n");
}

// 同文を送り直した場合も、今回の操作より前の履歴を受領の根拠にしない。
export function reviewStatus(note: Submitted, events: TaskEvent[]) {
  const entry = events.find(e => e.id > note.afterId && e.text === note.message && e.kind.includes("instruction"));
  switch (entry?.kind) {
    case "pending_instruction": return "送信待ち";
    case "steering_instruction":
    case "launching_instruction": return "送信中";
    case "retry_instruction": return "再開時に送信";
    case "missed_instruction": return "未送信";
    case "uncertain_instruction": return "受信未確認";
    case "withdrawn_instruction": return "取り消し済み";
    case "instruction": return "送信済み";
    default: return "送信時のコメント";
  }
}

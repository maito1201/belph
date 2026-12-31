import type { Task, TaskEvent } from "../api/types";

export const progressQuestion = "中断せず、直近の結果と現状や待機理由、次の予定を次回ご報告ください。";

export function duplicateQuestion(task: Task, events: TaskEvent[], text: string, editing?: number, review = false) {
  if (!text || task.status !== "running" || (!review && !task.quietSince && text !== progressQuestion)) return;
  for (const e of events) {
    if (e.id === editing || e.text.trim() !== text) continue;
    if (e.kind === "instruction" && e.awaitingReply) return "同じ内容の返答を待っています。";
    if (e.kind === "uncertain_instruction" && (task.uncertainInstructions?.includes(e.id) ?? true))
      return "同じ内容の受信が未確認です。";
    if (e.kind === "pending_instruction" || e.kind === "retry_instruction") return "同じ内容が送信待ちです。";
    if (e.kind === "steering_instruction" || e.kind === "launching_instruction") return "同じ内容を送信中です。";
  }
  // 本文は一覧より遅れて届く。その間も同じ質問を再提案しない。
  if (text === progressQuestion && (
    task.instructionQueue?.some(q => !events.some(e => e.id === q.id && q.kind === e.kind && (q.revision ?? 0) === (e.revision ?? 0))) ||
    task.uncertainInstructions?.some(id => !events.some(e => e.id === id && e.kind === "uncertain_instruction")) ||
    (task.awaitingReplies ?? 0) > events.filter(e => e.awaitingReply).length
  )) return "前の指示を確認中です。";
}

import type { Task, TaskEffort } from "../api/types";

import { verificationConcern } from "./board";

export const WEEK = 7 * 24 * 60 * 60 * 1000;

export function effortReport(tasks: Task[], records: TaskEffort[], now: number) {
  const index = new Map(records.map((r) => [r.taskId, r]));
  const rows = tasks.flatMap((task) => {
    const counts = index.get(task.id);
    if (!counts || task.executor === "human") return [];
    const created = Date.parse(task.createdAt);
    const recent = created >= now - WEEK && created <= now;
    const done = task.status === "done";
    const open = !done && task.status !== "dropped";
    const actions = counts.replies + counts.decisions + counts.manual + counts.unsent + counts.revokedReads;
    const at = counts.resultAt ? Date.parse(counts.resultAt) : NaN;
    const duration = done && at >= created && at <= now ? at - created : null;
    const independent = duration !== null && !actions && !counts.handoffs;
    const failedChecks = task.observedChecks?.filter(c => c.failed).length ?? 0;
    const recoveredIndependently = counts.checkRecoveries > 0 && independent && !verificationConcern(task);
    const selfReviewed = counts.operationIncidents > 0 && counts.operationReconciliations === counts.operationIncidents
      && duration !== null && !counts.assistedSinceIssue && !verificationConcern(task);
    return [{ task, counts, recent, done, open, actions, duration, independent, failedChecks, recoveredIndependently, selfReviewed }];
  });
  rows.sort((a, b) => b.actions - a.actions || b.counts.handoffs - a.counts.handoffs ||
    b.counts.retries - a.counts.retries || a.task.rank - b.task.rank || a.task.id - b.task.id);
  const recent = rows.filter((r) => r.recent);
  const completed = recent.filter((r) => r.done);
  const durations = completed.flatMap((r) => r.duration === null ? [] : [r.duration]).sort((a, b) => a - b);
  const n = durations.length;
  const median = n ? (durations[Math.floor((n - 1) / 2)] + durations[Math.floor(n / 2)]) / 2 : null;
  return {
    recent, completed, median, timed: n,
    independent: recent.filter((r) => r.independent),
    assisted: recent.filter((r) => r.actions > 0),
    repeated: recent.filter(r => r.counts.repeatedQuestions > 0 || r.counts.repeatedPaths > 0),
    failures: recent.filter(r => r.failedChecks || r.counts.checkRecoveries),
    recovered: recent.filter(r => r.recoveredIndependently),
    incidents: recent.filter(r => r.counts.operationIncidents > 0),
    selfReviewed: recent.filter(r => r.selfReviewed),
    assistedReviews: recent.filter(r => r.counts.operationIncidents > 0 && r.counts.assistedSinceIssue),
    continued: recent.filter(r => r.counts.answerContinuations > 0),
    answerContinuations: recent.reduce((sum, r) => sum + r.counts.answerContinuations, 0),
    repeatedQuestions: recent.reduce((sum, r) => sum + r.counts.repeatedQuestions, 0),
    open: rows.filter((r) => r.open),
    decisions: recent.reduce((sum, r) => sum + r.counts.decisions, 0),
    repeatReads: recent.reduce((sum, r) => sum + r.counts.repeatReads, 0),
    revokedReads: recent.reduce((sum, r) => sum + r.counts.revokedReads, 0),
    repeats: recent.reduce((sum, r) => sum + r.counts.repeatedPaths, 0),
    actions: recent.reduce((sum, r) => sum + r.actions, 0),
  };
}

export function elapsed(ms: number) {
  const min = Math.floor(ms / 60000);
  if (min < 1) return "1分未満";
  if (min < 60) return `${min}分`;
  if (min < 1440) return `${Math.floor(min / 60)}時間${min % 60 ? (min % 60) + "分" : ""}`;
  return `${Math.floor(min / 1440)}日${min % 1440 >= 60 ? Math.floor(min % 1440 / 60) + "時間" : ""}`;
}

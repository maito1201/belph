import type { Task, TaskEffort } from "../api/types";

import { completionFile, verificationConcern } from "./board";

export const WEEK = 7 * 24 * 60 * 60 * 1000;

// 本人の対応を仕事単位で数える。一括予約も対象ごとに記録される。
// 自動再開、再試行、決定済みの許可による再読み込みを足さない。
const actionsByTask = [
  "replies", "decisions", "manual", "unsent", "revokedReads",
  "manualResumes", "resumeSchedules", "resumeCancellations",
] as const;

export function effortReport(tasks: Task[], records: TaskEffort[], now: number) {
  const index = new Map(records.map((r) => [r.taskId, r]));
  const rows = tasks.flatMap((task) => {
    const counts = index.get(task.id);
    if (!counts || task.executor === "human") return [];
    const created = Date.parse(task.createdAt);
    const recent = created >= now - WEEK && created <= now;
    const done = task.status === "done";
    const open = !done && task.status !== "dropped";
    const actions = actionsByTask.reduce((sum, key) => sum + counts[key], 0);
    const at = counts.resultAt ? Date.parse(counts.resultAt) : NaN;
    const duration = done && at >= created && at <= now ? at - created : null;
    const independent = duration !== null && !actions && !counts.handoffs;
    const failedChecks = task.observedChecks?.filter(c => c.failed).length ?? 0;
    const clear = !verificationConcern(task) && !completionFile(task)?.conflict;
    const recoveredIndependently = counts.checkRecoveries > 0 && independent && clear;
    const selfReviewed = counts.operationIncidents > 0 && counts.operationReconciliations === counts.operationIncidents
      && duration !== null && !counts.assistedSinceIssue && clear;
    return [{ task, counts, recent, done, open, actions, duration, independent, failedChecks, recoveredIndependently, selfReviewed }];
  });
  rows.sort((a, b) => b.actions - a.actions || b.counts.handoffs - a.counts.handoffs ||
    b.counts.retries - a.counts.retries || a.task.rank - b.task.rank || a.task.id - b.task.id);
  const recent = rows.filter((r) => r.recent);
  const completed = recent.filter((r) => r.done);
  const durations = completed.flatMap((r) => r.duration === null ? [] : [r.duration]).sort((a, b) => a - b);
  const n = durations.length;
  const median = n ? (durations[Math.floor((n - 1) / 2)] + durations[Math.floor(n / 2)]) / 2 : null;
  const total = (count: (row: TaskEffort) => number) =>
    recent.reduce((sum, row) => sum + count(row.counts), 0);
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
    answerContinuations: total(c => c.answerContinuations),
    repeatedQuestions: total(c => c.repeatedQuestions),
    open: rows.filter((r) => r.open),
    replies: total(c => c.replies),
    decisions: total(c => c.decisions),
    repeatReads: total(c => c.repeatReads),
    revokedReads: total(c => c.revokedReads),
    repeats: total(c => c.repeatedPaths),
    manual: total(c => c.manual),
    unsent: total(c => c.unsent),
    manualResumes: total(c => c.manualResumes),
    resumeSchedules: total(c => c.resumeSchedules),
    resumeCancellations: total(c => c.resumeCancellations),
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

import { describe, expect, it } from "vitest";
import { demoSnapshot } from "../api/mockClient";
import type { Task, TaskEffort } from "../api/types";
import { effortReport, elapsed, WEEK } from "./effort";

const now = Date.parse("2026-10-15T00:00:00Z");
const time = (ms: number) => new Date(now - ms).toISOString();
const base = demoSnapshot().tasks[0];
const task = (id: number, status: Task["status"] = "done", age = 3600000): Task =>
  ({ ...base, id, createdAt: time(age), executor: "background", status });
const record = (taskId: number, changes: Partial<TaskEffort> = {}): TaskEffort =>
  ({ taskId, replies: 0, decisions: 0, repeatedPaths: 0, repeatedQuestions: 0, answerContinuations: 0, checkRecoveries: 0, operationIncidents: 0, operationReconciliations: 0, assistedSinceIssue: false, repeatReads: 0, revokedReads: 0, manualResumes: 0, resumeSchedules: 0, resumeCancellations: 0, handoffs: 0, retries: 0, resumes: 0, unsent: 0, manual: 0, resultAt: time(0), ...changes });

describe("仕事の実績", () => {
  it("再試行を完了数に足さず、取りやめ・未着手も分母に含める", () => {
    const tasks = [task(1), task(2, "todo", WEEK), task(3, "dropped"), task(4, "blocked", WEEK + 1),
      { ...task(5), executor: "human" as const }, task(6, "done", WEEK + 1)];
    const r = effortReport(tasks, tasks.map((t) => record(t.id, { retries: 3, resumes: 2 })), now);
    expect(r.recent).toHaveLength(3);
    expect(r.completed).toHaveLength(1);
    expect(r.independent).toHaveLength(1);
    expect(r.open.map((x) => x.task.id)).toEqual([2, 4]);
  });

  it("失敗した仕事を1件ずつ数え、再発・未確認・追加対応・期間外を自走完了から外す", () => {
    const tasks = [task(1), task(2), task(3), task(4), task(5), task(6, "done", WEEK + 1), task(7, "running")];
    const failure = { label: "pytest", at: time(0), failed: true, recovered: false, exitCode: 1 };
    tasks[1].observedChecks = [failure];
    tasks[2].observedChecks = [{ ...failure, failed: false, outdated: true, exitCode: 0 }];
    tasks[4].observedChecks = [failure];
    const r = effortReport(tasks, tasks.map(t => record(t.id, {
      checkRecoveries: t.id === 5 ? 0 : 2, decisions: t.id === 4 ? 1 : 0,
    })), now);
    expect(r.failures).toHaveLength(6);
    expect(r.recovered.map(row => row.task.id)).toEqual([1]);
    expect(r.actions).toBe(1);
  });

  it("検出前の承認と検出後の対応を分け、未解消・報告なし・期間外は再確認完了に含めない", () => {
    const tasks = [task(1), task(2), task(3), task(4), task(5), task(6, "done", WEEK + 1), task(7, "blocked")];
    tasks[4].observedChecks = [{ label: "pytest", at: time(0), failed: true, recovered: false, exitCode: 1 }];
    const r = effortReport(tasks, tasks.map(t => record(t.id, {
      operationIncidents: 2, operationReconciliations: t.id === 3 ? 1 : 2, assistedSinceIssue: t.id === 2,
      decisions: 1, resultAt: t.id === 4 ? null : time(0),
    })), now);
    expect(r.incidents).toHaveLength(6);
    expect(r.selfReviewed.map(row => row.task.id)).toEqual([1]);
    expect(r.assistedReviews.map(row => row.task.id)).toEqual([2]);
    expect(r.independent).toHaveLength(0);
  });

  it("再回答と再申請を二重加算せず、同じ仕事に両方あっても一覧には一度だけ出す", () => {
    const report = effortReport([task(1), task(2), task(3, "running", WEEK + 1)], [
      record(1, { replies: 3, repeatedQuestions: 2, decisions: 2, repeatedPaths: 1 }),
      record(2, { replies: 2, answerContinuations: 2 }), record(3, { replies: 4, repeatedQuestions: 3, answerContinuations: 4 }),
    ], now);
    expect(report.actions).toBe(7);
    expect(report.continued.map(r => r.task.id)).toEqual([2]);
    expect(report.answerContinuations).toBe(2);
    expect(report.repeated.map(r => r.task.id)).toEqual([1]);
    expect(report.repeatedQuestions).toBe(2);
    expect(report.repeats).toBe(1);
  });

  it("結果記録なし、引き継ぎ、手動操作、未送信を追加対応なしに含めない", () => {
    const r = effortReport([1, 2, 3, 4, 5, 6].map((id) => task(id)), [
      record(1, { resultAt: null }), record(2, { handoffs: 1 }), record(3, { manual: 1 }),
      record(4, { unsent: 1 }), record(5, { decisions: 2, replies: 2, repeatedPaths: 1 }), record(6, { resultAt: "invalid" }),
    ], now);
    expect(r.independent).toHaveLength(0);
    expect(r.actions).toBe(6);
    expect([r.decisions, r.repeats]).toEqual([2, 1]);
    expect(r.assisted.map((x) => x.task.id)).toEqual([5, 3, 4]);
    expect(r.timed).toBe(4);
  });

  it("再読の自動許可は追加対応に含めず、取り消しだけを人の操作として数える", () => {
    const r = effortReport([task(1), task(2, "running", WEEK + 1)], [
      record(1, { decisions: 1, repeatReads: 3, revokedReads: 1 }),
      record(2, { decisions: 2, repeatReads: 5 }),
    ], now);
    expect([r.actions, r.decisions, r.repeatReads, r.revokedReads]).toEqual([2, 1, 3, 1]);
    expect(r.open[0].counts.repeatReads).toBe(5);
  });

  it("一括予約を仕事ごとに数え、変更・取消・手動再開を自動の再試行や再開と区別する", () => {
    const report = effortReport([task(1), task(2), task(3), task(4, "running", WEEK + 1)], [
      record(1, { resumeSchedules: 2, resumeCancellations: 1, manualResumes: 1 }),
      record(2, { resumeSchedules: 1, resumes: 1 }),
      record(3, { resumes: 3, retries: 2 }),
      record(4, { resumeSchedules: 2, manualResumes: 3 }),
    ], now);
    expect(report.assisted.map(r => [r.task.id, r.actions])).toEqual([[1, 4], [2, 1]]);
    expect(report.independent.map(r => r.task.id)).toEqual([3]);
    expect([report.resumeSchedules, report.resumeCancellations, report.manualResumes]).toEqual([3, 1, 1]);
    expect(report.actions).toBe(5);
    expect(report.open[0].actions).toBe(5);
  });

  it("作成から結果報告までの中央値を計算し、完了がない場合は未計測", () => {
    const r = effortReport([task(1), task(2), task(3, "running")],
      [record(1, { resultAt: time(1800000) }), record(2), record(3)], now);
    expect(elapsed(r.median!)).toBe("45分");
    expect(effortReport([], [], now).median).toBeNull();
  });
});

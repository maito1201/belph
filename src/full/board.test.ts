import { describe, expect, it } from "vitest";
import type { Approval, Task } from "../api/types";
import { buildBoard, formatAgo, formatDue, moveWithin, stepWithin } from "./board";

const t = (p: Partial<Task> & Pick<Task, "id" | "status">): Task => ({
  title: `t${p.id}`,
  detail: "",
  executor: "background",
  statusLine: "",
  activity: "",
  blocker: null,
  needs: null,
  result: null,
  source: "chat",
  sourceUrl: null,
  cwd: null,
  sessionId: null,
  priority: 1,
  due: null,
  costUsd: 0,
  createdAt: "2026-10-13T00:00:00Z",
  updatedAt: "2026-10-13T00:00:00Z",
  phase: null,
  plan: [],
  ...p,
  rank: p.rank ?? p.id,
});

const approval = (id: string, status: Approval["status"], createdAt: string): Approval => ({
  id,
  taskId: null,
  requester: "worker",
  toolName: "Bash",
  input: {},
  summary: id,
  status,
  createdAt,
  decidedAt: null,
});

describe("buildBoard", () => {
  it("状態ごとの列に振り分け、done と dropped は完了列にまとめる", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "needs_you" }),
        t({ id: 2, status: "running" }),
        t({ id: 3, status: "todo" }),
        t({ id: 4, status: "blocked" }),
        t({ id: 5, status: "done" }),
        t({ id: 6, status: "dropped" }),
      ],
      [],
    );
    expect(b.needsYou.map((x) => x.id)).toEqual([1]);
    expect(b.running.map((x) => x.id)).toEqual([2]);
    expect(b.todo.map((x) => x.id)).toEqual([3]);
    expect(b.blocked.map((x) => x.id)).toEqual([4]);
    expect(b.closed.map((x) => x.id).sort()).toEqual([5, 6]);
  });

  it("未完了は人が決めた並び順（rank）。優先度や期限では並べ替えない", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "todo", rank: 3, priority: 2 }),
        t({ id: 2, status: "todo", rank: 1, priority: 0, due: "2026-12-01" }),
        t({ id: 3, status: "todo", rank: 2.5, due: "2026-10-01" }),
        t({ id: 4, status: "blocked", rank: 0 }),
      ],
      [],
    );
    expect(b.todo.map((x) => x.id)).toEqual([2, 3, 1]);
    expect(b.blocked.map((x) => x.id)).toEqual([4]);
  });

  it("完了列は更新が新しい順", () => {
    const b = buildBoard(
      [
        t({ id: 1, status: "done", updatedAt: "2026-10-10T00:00:00Z" }),
        t({ id: 2, status: "dropped", updatedAt: "2026-10-12T00:00:00Z" }),
        t({
          id: 3,
          status: "done",
          priority: 2,
          updatedAt: "2026-10-11T00:00:00Z",
        }),
      ],
      [],
    );
    expect(b.closed.map((x) => x.id)).toEqual([2, 3, 1]);
  });

  it("承認は pending だけを、待ちが長い順に出す", () => {
    const b = buildBoard(
      [],
      [
        approval("new", "pending", "2026-10-13T02:00:00Z"),
        approval("done", "allowed", "2026-10-13T00:00:00Z"),
        approval("old", "pending", "2026-10-13T01:00:00Z"),
      ],
    );
    expect(b.approvals.map((a) => a.id)).toEqual(["old", "new"]);
  });

  it("承認待ちで needs_you になったチケットは、承認カードと二重に出さない", () => {
    const waiting = {
      ...approval("a", "pending", "2026-10-13T01:00:00Z"),
      taskId: 1,
    };
    const b = buildBoard(
      [t({ id: 1, status: "needs_you", needs: "承認待ち: Bash" }), t({ id: 2, status: "needs_you", needs: "どちらにしますか" })],
      [waiting],
    );
    expect(b.approvals.map((a) => a.id)).toEqual(["a"]);
    expect(b.needsYou.map((x) => x.id)).toEqual([2]);
  });
});

describe("moveWithin / stepWithin", () => {
  it("下へ動かすと over の位置に入り、直後のチケットを beforeId にする（末尾なら null）", () => {
    expect(moveWithin([1, 2, 3, 4], 1, 3)).toEqual({
      order: [2, 3, 1, 4],
      beforeId: 4,
    });
    expect(moveWithin([1, 2, 3, 4], 2, 4)).toEqual({
      order: [1, 3, 4, 2],
      beforeId: null,
    });
  });

  it("上へ動かすと over の前に入る", () => {
    expect(moveWithin([1, 2, 3, 4], 4, 1)).toEqual({
      order: [4, 1, 2, 3],
      beforeId: 1,
    });
    expect(moveWithin([1, 2, 3, 4], 3, 2)).toEqual({
      order: [1, 3, 2, 4],
      beforeId: 2,
    });
  });

  it("動かない・列に無い時は null", () => {
    expect(moveWithin([1, 2], 1, 1)).toBeNull();
    expect(moveWithin([1, 2], 1, 9)).toBeNull();
  });

  it("キーボードでは1つずつ。端では動かない", () => {
    expect(stepWithin([1, 2, 3], 2, -1)).toEqual({
      order: [2, 1, 3],
      beforeId: 1,
    });
    expect(stepWithin([1, 2, 3], 2, 1)).toEqual({
      order: [1, 3, 2],
      beforeId: null,
    });
    expect(stepWithin([1, 2, 3], 1, -1)).toBeNull();
    expect(stepWithin([1, 2, 3], 3, 1)).toBeNull();
  });
});

describe("formatAgo", () => {
  const now = new Date(2026, 9, 13, 10, 0);
  it("分・時間・日の単位で短く出す", () => {
    expect(formatAgo(new Date(2026, 9, 13, 9, 59, 40).toISOString(), now)).toBe("たった今");
    expect(formatAgo(new Date(2026, 9, 13, 9, 55).toISOString(), now)).toBe("5分");
    expect(formatAgo(new Date(2026, 9, 13, 7, 0).toISOString(), now)).toBe("3時間");
    expect(formatAgo(new Date(2026, 9, 11, 9, 0).toISOString(), now)).toBe("2日");
  });
  it("読めない時刻は空", () => {
    expect(formatAgo("not a date", now)).toBe("");
  });
});

describe("formatDue", () => {
  const now = new Date(2026, 9, 13, 10, 0);
  it("今日・期限切れは急ぎとして出す", () => {
    expect(formatDue("2026-10-13", now)).toEqual({
      text: "今日まで",
      urgent: true,
    });
    expect(formatDue("2026-10-01", now)).toEqual({
      text: "10/1 期限切れ",
      urgent: true,
    });
    expect(formatDue("2026-11-02", now)).toEqual({
      text: "〜11/2",
      urgent: false,
    });
  });
});

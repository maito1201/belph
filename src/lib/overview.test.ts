import { describe, expect, it } from "vitest";
import { demoSnapshot } from "../api/mockClient";
import type { Approval, ClaudeSession, Snapshot, Task, TaskStatus } from "../api/types";
import { computeOverview, needsDeliveryCheck, startupProblems, taskWaitReason } from "./overview";

const NOW = new Date(2026, 9, 13, 10, 0); // ローカル時刻 2026-10-13 10:00

/** 何もない状態から必要な分だけ足して作る */
function snap(
  over: Partial<Omit<Snapshot, "engine" | "settings">> & {
    engine?: Partial<Snapshot["engine"]>;
    settings?: Partial<Snapshot["settings"]>;
  } = {},
): Snapshot {
  const base = demoSnapshot();
  return {
    tasks: over.tasks ?? [],
    approvals: over.approvals ?? [],
    chat: [],
    sessions: over.sessions ?? [],
    settings: { ...base.settings, onboardingDone: true, ...over.settings },
    engine: {
      startupAgent: null,
      secretaryBusy: false,
      agents: {},
      rateLimitUtilization: null,
      lastError: null,
      lastBeatAt: null,
      lastWakeAt: null,
      lastWakeReason: null,
      drive: { pushed: 0, handedOff: 0, retried: 0, unblocked: 0, humanReplies: 0 },
      nodes: {},
      ...over.engine,
    },
    defaultAutoPrompts: base.defaultAutoPrompts,
    workflow: base.workflow,
    defaultWorkflow: base.defaultWorkflow,
    workflowCatalog: base.workflowCatalog,
  };
}

let nextId = 1;
function task(status: TaskStatus, updatedAt: Date = NOW): Task {
  const t = demoSnapshot().tasks[0];
  return { ...t, id: nextId++, status, updatedAt: updatedAt.toISOString() };
}
const tasks = (status: TaskStatus, n: number) => Array.from({ length: n }, () => task(status));

function approval(status: Approval["status"] = "pending"): Approval {
  return { ...demoSnapshot().approvals[0], id: `a-${nextId++}`, status };
}

function session(taskId: number | null, status: string): ClaudeSession {
  return {
    ...demoSnapshot().sessions[0],
    sessionId: `s-${nextId++}`,
    taskId,
    status,
  };
}

describe("computeOverview: 件数", () => {
  it("ファイルの違いは本人の確認まで要対応。送信の確認や承認と重ねて数えない", () => {
    const t: Task = { ...task("done"), executor:"background",
      completedFeedback:{ id:42, comparison:"changed", fileName:"在庫.csv" } };
    const s = snap({tasks:[t]});
    expect(computeOverview(s, NOW)).toMatchObject({ needsYou:1, doneToday:0 });
    t.missedInstructions = [8];
    expect(computeOverview(s, NOW)).toMatchObject({ needsYou:1, doneToday:0 });
    s.approvals = [{ ...approval(), taskId:t.id }];
    expect(computeOverview(s, NOW)).toMatchObject({ needsYou:0, doneToday:0, pendingApprovals:1 });
    s.approvals = [];
    t.completedFeedback!.reviewed = true;
    expect(computeOverview(s, NOW)).toMatchObject({ needsYou:1, doneToday:0 });
    t.missedInstructions = [];
    expect(computeOverview(s, NOW)).toMatchObject({ needsYou:0, doneToday:1 });
    for (const comparison of ["unknown", "same"] as const) {
      t.completedFeedback = { id:46, comparison, fileName:"在庫.csv" };
      expect(computeOverview(s, NOW)).toMatchObject({ needsYou:0, doneToday:1 });
    }
  });

  it("状態ごとに数える", () => {
    const o = computeOverview(
      snap({
        tasks: [
          ...tasks("running", 2),
          ...tasks("needs_you", 1),
          ...tasks("blocked", 3),
          ...tasks("todo", 4),
          ...tasks("dropped", 1),
        ],
      }),
      NOW,
    );
    expect(o).toMatchObject({ running: 2, needsYou: 1, blocked: 3, todo: 4 });
  });

  it("自動再開待ちと推進役の検討中だけを回答待ちから外し、承認待ちを保つ", () => {
    const t = { ...task("needs_you"), executor: "background" as const, queued: true };
    const s = snap({ tasks: [t], settings: { autopilot: true } });
    expect(computeOverview(s)).toMatchObject({ needsYou: 0, handling: 1, mood: "working" });
    s.settings.autopilot = false;
    expect(computeOverview(s).needsYou).toBe(1);
    t.queued = false;
    s.engine.assessing = { pusher: { [t.id]: t.updatedAt } };
    expect(computeOverview(s).needsYou).toBe(1);
    s.engine.agents = { pusher: "推進役" };
    expect(computeOverview(s).needsYou).toBe(0);
    s.approvals = [{ ...approval(), taskId: t.id }];
    expect(computeOverview(s)).toMatchObject({ pendingApprovals: 1, handling: 0, mood: "alert" });
  });

  it("実行予約をブロックから分け、実行できない仕事を対応中に含めない", () => {
    const t = { ...task("blocked"), executor: "background" as const, queued: true };
    const s = snap({ tasks: [t], settings: { autopilot: true } });
    expect(computeOverview(s)).toMatchObject({ handling: 1, blocked: 0, mood: "working" });
    for (const patch of [
      { executor: "human" as const }, { blocker: "停止。再開するときはアシスタントに伝えてください" },
      { blocker: "レビュー待ち: 注文" }, { queued: false },
    ]) {
      expect(computeOverview({ ...s, tasks: [{ ...t, ...patch }] })).toMatchObject({ handling: 0, blocked: 1 });
    }
    s.settings.autopilot = false;
    expect(computeOverview(s)).toMatchObject({ handling: 0, blocked: 1 });
    s.settings.autopilot = true;
    s.engine.workerWaits = { [t.id]: "起動待ち · 実行役が見つかりません" };
    expect(computeOverview(s)).toMatchObject({ handling: 0, blocked: 1 });
    s.engine.workerWaits = {};
    s.approvals = [{ ...approval(), taskId: t.id }];
    expect(computeOverview(s)).toMatchObject({ handling: 0, pendingApprovals: 1 });
  });

  it("新しい版の仕事や取り消された予約に前回の起動エラーを出さない", () => {
    const job = { ...task("blocked"), executor: "background" as const, queued: true };
    const s = snap({ tasks: [job], settings: { autopilot: true }, engine: {
      workerWaits: { [job.id]: "起動待ち · 作業場所が見つかりません" },
      startupWaits: { [job.id]: { cause: "workspace", updatedAt: job.updatedAt } },
    } });
    expect(computeOverview(s)).toMatchObject({ startupWaiting: 1, headline: "起動待ち 1件", mood: "alert" });
    expect(startupProblems(s)[0].reason).toBe("作業場所が見つかりません");
    expect(startupProblems({ ...s, settings: { ...s.settings, autopilot: false } })).toHaveLength(0);
    expect(startupProblems({ ...s, approvals: [{ ...approval(), taskId: job.id }] })).toHaveLength(0);
    for (const patch of [{ queued: false }, { updatedAt: "2030-01-01T00:00:00Z" }]) {
      const revised = { ...job, ...patch };
      expect(startupProblems({ ...s, tasks: [revised] })).toHaveLength(0);
      expect(taskWaitReason(s, revised)).toBeUndefined();
    }
  });

  it("承認待ちは pending だけ数える", () => {
    const o = computeOverview(snap({ approvals: [approval(), approval("allowed"), approval()] }), NOW);
    expect(o.pendingApprovals).toBe(2);
  });

  it("全ステータスで承認待ちのチケットを他の件数に含めない", () => {
    const statuses: TaskStatus[] = ["needs_you", "running", "todo", "blocked", "done", "dropped"];
    const jobs = statuses.map((status) => task(status));
    const approvals = jobs.map(({ id }) => ({ ...approval(), taskId: id }));
    const s = snap({ tasks: jobs, approvals });
    expect(computeOverview(s, NOW)).toMatchObject({
      pendingApprovals: 6, needsYou: 0, running: 0, todo: 0, blocked: 0, doneToday: 0, handling: 0,
    });
    for (const request of approvals) request.status = "allowed";
    expect(computeOverview(s, NOW)).toMatchObject({
      pendingApprovals: 0, needsYou: 1, running: 1, todo: 1, blocked: 1, doneToday: 1,
    });
  });

  it("指示が複数あっても1件。完了や実行予約を含め全状態で承認、送信の確認、通常の状態の順に数える", () => {
    const statuses: TaskStatus[] = ["needs_you", "running", "todo", "blocked", "done", "dropped"];
    const jobs = statuses.map(status => ({
      ...task(status), missedInstructions: [1, 2], uncertainInstructions: [3],
      queued: true, executor: "background" as const,
    }));
    const first = jobs[0];
    const s = snap({ tasks: jobs, settings: { autopilot: true }, engine: {
      workerWaits: { [first.id]: "起動待ち · 作業場所が見つかりません" },
      startupWaits: { [first.id]: { cause: "workspace", updatedAt: first.updatedAt } },
    } });
    expect(computeOverview(s, NOW)).toMatchObject({
      needsYou: 6, pendingApprovals: 0, running: 0, todo: 0, blocked: 0, handling: 0,
      startupWaiting: 0, doneToday: 0, headline: "要対応 6件", mood: "alert",
    });
    s.approvals = [{ ...approval(), taskId: first.id }];
    expect(computeOverview(s, NOW)).toMatchObject({ pendingApprovals: 1, needsYou: 5 });
    s.approvals = [];
    s.tasks = jobs.map(t => ({ ...t, missedInstructions: [], uncertainInstructions: [] }));
    expect(computeOverview(s, NOW)).toMatchObject({
      startupWaiting: 1, needsYou: 1, running: 1, todo: 1, handling: 1, doneToday: 1,
    });
  });

  it("返信待ち・未読・送信中だけなら送信の確認を求めない", () => {
    const t: Task = {
      ...task("running"), awaitingReplies: 1, missedInstructions: [],
      unreadReplies: { firstId: 4, lastId: 4, count: 1, preview: "在庫を確認しました" },
      instructionQueue: [{ id: 1, kind: "steering_instruction", revision: 0 }],
    };
    expect(needsDeliveryCheck(t)).toBe(false);
    expect(needsDeliveryCheck({ ...t, missedInstructions: [2] })).toBe(true);
    expect(needsDeliveryCheck({ ...t, uncertainInstructions: [3] })).toBe(true);
  });

  it("同じチケットの複数の依頼だけを1件とし、チケットが見つからない依頼はまとめない", () => {
    const job = task("todo");
    const approvals = [job.id, job.id, null, null, -1, -1].map((taskId) => ({ ...approval(), taskId }));
    const s = snap({ tasks: [job], approvals });
    expect(computeOverview(s, NOW)).toMatchObject({ headline: "承認待ち 5件", todo: 0 });
    approvals[0].status = "allowed";
    expect(computeOverview(s, NOW)).toMatchObject({ pendingApprovals: 5, todo: 0 });
    approvals[1].status = "allowed";
    expect(computeOverview(s, NOW)).toMatchObject({ pendingApprovals: 4, todo: 1 });
  });

  it("externalBusy はタスクに紐づかない busy のセッションだけ", () => {
    const o = computeOverview(
      snap({
        sessions: [session(null, "busy"), session(null, "busy"), session(null, "idle"), session(12, "busy")],
      }),
      NOW,
    );
    expect(o.externalBusy).toBe(2);
  });
});

describe("computeOverview: doneToday（ローカル日付）", () => {
  it("今日の0時ちょうどに終わったものは今日に数える", () => {
    const o = computeOverview(snap({ tasks: [task("done", new Date(2026, 9, 13, 0, 0, 0))] }), NOW);
    expect(o.doneToday).toBe(1);
  });

  it("昨日の23:59に終わったものは数えない", () => {
    const o = computeOverview(snap({ tasks: [task("done", new Date(2026, 9, 12, 23, 59, 59))] }), NOW);
    expect(o.doneToday).toBe(0);
  });

  it("今日の23:59も今日。done 以外は今日更新されていても数えない", () => {
    const o = computeOverview(
      snap({
        tasks: [task("done", new Date(2026, 9, 13, 23, 59, 59)), task("dropped"), task("todo")],
      }),
      NOW,
    );
    expect(o.doneToday).toBe(1);
  });

  it("日付が読めないものは数えない", () => {
    const t = { ...task("done"), updatedAt: "not-a-date" };
    expect(computeOverview(snap({ tasks: [t] }), NOW).doneToday).toBe(0);
  });
});

describe("computeOverview: headline と mood の優先順", () => {
  // 全部入りの状態から上位の条件を1つずつ外して、次の分岐に落ちることを確かめる
  const everything = () =>
    snap({
      tasks: [...tasks("needs_you", 2), ...tasks("running", 3), task("done"), ...tasks("todo", 4)],
      approvals: [approval()],
      sessions: [session(null, "busy")],
      engine: {
        lastError: "claude が見つかりません",
        agents: { collector: "収集役" },
        secretaryBusy: true,
      },
    });

  it("1. 動けない時はエラーを最優先で出す", () => {
    const o = computeOverview(everything(), NOW);
    expect(o.headline).toBe("停止中: claude が見つかりません");
    expect(o.mood).toBe("alert");
  });

  it("長いエラーは1行目の先頭だけにする", () => {
    const o = computeOverview(snap({ engine: { lastError: "あ".repeat(30) + "\n詳細" } }), NOW);
    expect(o.headline).toBe(`停止中: ${"あ".repeat(24)}…`);
  });

  it("2. 承認待ち", () => {
    const s = everything();
    s.engine.lastError = null;
    s.approvals.push(approval());
    const o = computeOverview(s, NOW);
    expect(o.headline).toBe("承認待ち 2件");
    expect(o.mood).toBe("alert");
  });

  it("初回の挨拶は承認待ちより下、出番より上", () => {
    const s = everything();
    s.engine.lastError = null;
    s.settings.onboardingDone = false;
    expect(computeOverview(s, NOW).headline).toBe("承認待ち 1件");
    s.approvals = [];
    expect(computeOverview(s, NOW).headline).toBe("初期設定が未完了です");
  });

  it("3. 要対応（実行中も並べる）", () => {
    const s = everything();
    s.engine.lastError = null;
    s.approvals = [];
    const o = computeOverview(s, NOW);
    expect(o.headline).toBe("要対応 2件・実行中 3件・Desktop 1件");
    expect(o.mood).toBe("alert");
  });

  it("4. 実行中（Desktop の作業があれば添える）", () => {
    const s = everything();
    s.engine.lastError = null;
    s.approvals = [];
    s.tasks = s.tasks.filter((t) => t.status !== "needs_you");
    const o = computeOverview(s, NOW);
    expect(o.headline).toBe("実行中 3件・Desktop 1件");
    expect(o.mood).toBe("working");

    s.sessions = [];
    expect(computeOverview(s, NOW).headline).toBe("実行中 3件");
  });

  it("5. AI エージェントが動作中", () => {
    const o = computeOverview(
      snap({
        tasks: [task("done"), ...tasks("todo", 2)],
        engine: { agents: { collector: "収集役", pusher: "推進役" } },
      }),
      NOW,
    );
    expect(o.headline).toBe("収集役・推進役が動作中");
    expect(o.mood).toBe("working");
  });

  it("6. 今日の完了は happy", () => {
    const o = computeOverview(snap({ tasks: [task("done"), task("done"), ...tasks("todo", 2)] }), NOW);
    expect(o.headline).toBe("本日完了 2件");
    expect(o.mood).toBe("happy");
  });

  it("アシスタントが応答中なら mood は working（headline は変えない）", () => {
    const o = computeOverview(snap({ tasks: [task("done")], engine: { secretaryBusy: true } }), NOW);
    expect(o.headline).toBe("本日完了 1件");
    expect(o.mood).toBe("working");
  });

  it("7. 待機中だけなら sleeping", () => {
    const o = computeOverview(snap({ tasks: [...tasks("todo", 3), task("blocked")] }), NOW);
    expect(o.headline).toBe("新着 3件");
    expect(o.mood).toBe("sleeping");
  });

  it("8. 何もなければサボってよい", () => {
    const o = computeOverview(
      snap({
        tasks: [task("done", new Date(2026, 9, 1))],
        sessions: [session(null, "busy")],
      }),
      NOW,
    );
    expect(o.headline).toBe("タスクはありません");
    expect(o.mood).toBe("sleeping");
  });
});

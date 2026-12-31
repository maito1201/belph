import { invoke } from "@tauri-apps/api/core";
import { describe, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "./mockClient";
import { tauriClient } from "./tauriClient";
import type { DiffAnchor, DiffSubmission, Task, TaskDiff } from "./types";

vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(),
  invoke: vi.fn(),
}));

const removed: DiffAnchor = { path: "src/orders/refund.ts", oldPath: null, kind: "del", line: 19 };
const added: DiffAnchor = { ...removed, kind: "add" };
const testLine: DiffAnchor = { path: "tests/orders/refund.test.ts", oldPath: null, kind: "add", line: 3 };
const message = "返金期限の扱いを確認し、発送済みの注文も検証してください。";

async function setup(change?: Partial<Task>) {
  const data = demoSnapshot();
  const [approval] = data.approvals;
  data.approvals = [];
  const task = data.tasks.find(t => t.id === 12)!;
  Object.assign(task, change);
  const client = createMockClient(data);
  const diff = await client.getTaskDiff(task.id);
  const review: DiffSubmission = { version: diff.reviewVersion!, lines: [removed, added, testLine] };
  const send = (submission = review, text = message, target = task) =>
    client.messageTask(task.id, text, target, null, undefined, submission);
  const pending = async () => (await client.getTaskEvents(task.id)).filter(e => e.kind === "pending_instruction");
  return { client, task, approval, diff, review, send, pending };
}

describe("変更した行への指摘を実行役にまとめて渡す", () => {
  it("Tauri は差分への指摘の時だけ版と行の情報をメッセージとは別に渡す", async () => {
    const { task, review } = await setup();
    await tauriClient.messageTask(task.id, message, task, null, undefined, review);
    expect(invoke).toHaveBeenCalledWith("message_task", expect.objectContaining({
      taskId: task.id, message, review, target: expect.objectContaining({ activeRun: task.activeRun }),
    }));
    await tauriClient.messageTask(task.id, "進捗を教えてください", task);
    expect(vi.mocked(invoke).mock.calls[1][1]).not.toHaveProperty("review");
  });

  it("同じ行番号の追加と削除、別ファイルの指摘を一つの指示として保留する", async () => {
    const { client, task, review, send, pending } = await setup();
    expect(task.activeRun).toBeDefined();
    expect(review.version).toBeTruthy();
    expect((await client.getTaskDiff(task.id)).reviewVersion).toBe(review.version);
    client.requestApproval({ ...demoSnapshot().approvals[0], taskId: 13 });
    await send();
    expect(client.calls.filter(c => c.method === "messageTask")).toEqual([
      { method: "messageTask", args: [task.id, message, "running"] },
    ]);
    expect(await pending()).toEqual([expect.objectContaining({ text: message })]);
  });

  it("版・変更前後・パス・行が違う指摘や、重複・空の指摘は一部分も送らない", async () => {
    const { review, send, pending } = await setup();
    for (const invalid of [
      { ...review, version: "old" }, { ...review, lines: [] },
      ...[testLine, { ...added, path: "src/orders/stock.ts" }, { ...added, oldPath: "src/orders/old.ts" },
        { ...added, line: 18 }, { ...removed, line: 20 }].map(line => ({ ...review, lines: [...review.lines, line] })),
    ]) await expect(send(invalid)).rejects.toThrow();
    expect(await pending()).toHaveLength(0);
  });

  it("表示後に実行役が替わったり承認待ちに入ったら、元の指示を送信しない", async () => {
    const { client, task, approval, review, send, pending } = await setup();
    await expect(send(review, message, { ...task, activeRun: 900 })).rejects.toThrow();
    await expect(send(review, message, { ...task, sessionId: "codex:stock" })).rejects.toThrow();
    client.requestApproval(approval);
    await expect(send()).rejects.toThrow("承認待ち");
    expect(await pending()).toHaveLength(0);
  });

  it.each(["承認待ち", "停止"])("差分の再照合中の%sを見落とさない", async state => {
    const { client, diff, task, approval, send, pending } = await setup();
    client.getTaskDiff = async () => {
      if (state === "承認待ち") client.requestApproval(approval);
      else await client.stopTask(task.id);
      return diff;
    };
    await expect(send()).rejects.toThrow(state === "承認待ち" ? "承認待ち" : "実行役が切り替わった");
    expect(await pending()).toHaveLength(0);
  });

  it("停止中・会話の移動後・実行番号が未確定の時は、レビュー操作で起動しない", async () => {
    for (const patch of [{ status: "blocked" }, { executor: "desktop" }, { activeRun: undefined }] as const) {
      const { client, task, send, pending } = await setup(patch);
      await expect(send()).rejects.toThrow();
      expect((await client.getSnapshot()).tasks.find(t => t.id === task.id)).toMatchObject({ status: task.status });
      expect(await pending()).toHaveLength(0);
    }
  });

  it("送信時に共有、記録済み、別チケットの差分に変わった場合や行の消失を検出する", async () => {
    const { client, diff, send, pending } = await setup();
    const patches: Partial<TaskDiff>[] = [
      { sharedWorktree: true }, { live: false }, { taskId: 13 }, { state: "empty" }, { reviewVersion: null },
      { files: [diff.files[0]] }, { truncated: true }, { capturedAt: null }, { repoRoot: null },
    ];
    for (const patch of patches) {
      client.getTaskDiff = async () => ({ ...diff, ...patch });
      await expect(send()).rejects.toThrow("差分");
    }
    expect(await pending()).toHaveLength(0);
  });

  it("一括送信する対象は最大4000行で、超えた場合は一部も送らない", async () => {
    const { client, diff, review, send, pending } = await setup();
    const lines = Array.from({ length: 4001 }, (_, i) => ({ ...added, line: i + 1 }));
    diff.files[0].hunks[0].lines = lines.map(({ kind, line }) => ({ kind, oldLine: null, newLine: line, text: "注文" }));
    client.getTaskDiff = async () => diff;
    await expect(send({ ...review, lines })).rejects.toThrow("差分");
    expect(await pending()).toHaveLength(0);
    await send({ ...review, lines: lines.slice(0, 4000) });
    expect(await pending()).toHaveLength(1);
  });

  it("前後の空白を除き、実行役に渡す指示全体が1〜4000文字なら受け付ける", async () => {
    const { review, send, pending } = await setup();
    await expect(send(review, "  ")).rejects.toThrow("4000");
    await expect(send(review, "本".repeat(4001))).rejects.toThrow("4000");
    const limit = "📚".repeat(4000);
    await send(review, " " + limit + " ");
    expect(await pending()).toEqual([expect.objectContaining({ text: limit })]);
  });
});

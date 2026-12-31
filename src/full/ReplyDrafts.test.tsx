import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot, demoTaskDiffFor } from "../api/mockClient";
import type { Snapshot, Task } from "../api/types";
import FullApp from "./FullApp";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

async function open(id: number, prepare?: (snapshot: Snapshot) => void) {
  const data = demoSnapshot();
  prepare?.(data);
  const client = createMockClient(data, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  const card = await screen.findByRole("button", { name: new RegExp(`^#${id} `) });
  await user.click(card);
  const drawer = within(screen.getByRole("dialog", { name: new RegExp(`^#${id} `) }));
  const update = async (patch: Partial<Task>) => {
    const { tasks } = await client.getSnapshot();
    Object.assign(tasks.find(t => t.id === id)!, patch);
    await act(async () => client.emit("tasks-changed", tasks));
  };
  return { data, client, card, drawer, user, update };
}

it("受信順が異なってもボードに表示した操作を詳細の先頭に置き、その操作だけを許可する", async () => {
  const { card, drawer, client, user } = await open(12, s => {
    s.approvals.push({ ...s.approvals[0], id: "old", createdAt: "2000-01-01T00:00:00Z", summary: "書籍一覧を取得", input: { command: "books list" } });
  });
  expect(card).toHaveTextContent("books list");
  const first = drawer.getAllByRole("article", { name: /^承認待ち/ })[0];
  expect(first).toHaveTextContent("books list");
  await user.click(within(first).getByRole("button", { name: "今回だけ許可" }));
  expect(client.calls.filter(c => c.method === "decideApproval").map(c => c.args)).toEqual([["old", true, undefined]]);
});

it("同じチケットで承認が交代したら、新しい操作を先頭に戻し、却下理由を引き継がない", async () => {
  const { drawer, user, client, data } = await open(12);
  await user.click(drawer.getByRole("button", { name: "却下" }));
  await user.type(drawer.getByRole("textbox", { name: "却下の理由（任意）" }), "既に完了");
  const body = screen.getByRole("dialog").querySelector(".drawer-body")!;
  body.scrollTop = 500;
  await act(async () => client.emit("approvals-changed", [{ ...data.approvals[0], id: "other", summary: "在庫を取得", input: { command: "books stock" } }]));
  expect(drawer.getByRole("article", { name: /books stock/ })).toBeVisible();
  expect(body.scrollTop).toBe(0);
  expect(drawer.getByRole("textbox", { name: "却下の理由（任意）" })).toHaveValue("");
  const allow = drawer.getByRole("button", { name: "今回だけ許可" });
  expect(allow).toBeDisabled();
  expect(drawer.getByText("books stock")).toHaveFocus();
  await user.click(allow);
  await user.keyboard("{Enter}");
  expect(client.calls.filter(c => c.method === "decideApproval")).toHaveLength(0);
});

it("先の承認が別の場所で解決しても、入力中の却下理由を同じ操作にだけ渡す", async () => {
  const { drawer, user, client, data } = await open(12, s => {
    s.approvals.push({ ...s.approvals[0], id: "other", summary: "在庫を取得", input: { command: "books stock" } });
  });
  await user.click(drawer.getByRole("button", { name: /books stock/ }));
  const second = within(drawer.getByRole("article", { name: /books stock/ }));
  await user.click(second.getByRole("button", { name: "却下" }));
  const input = second.getByRole("textbox", { name: "却下の理由（任意）" });
  await user.type(input, "取得済み");
  await act(async () => client.emit("approvals-changed", [data.approvals[1]]));
  expect(input).toHaveFocus();
  await user.keyboard("です");
  fireEvent.keyDown(input, { key: "Enter", isComposing: true, ctrlKey: true });
  expect(client.calls.filter(c => c.method === "decideApproval")).toHaveLength(0);
  await user.keyboard("{Control>}{Enter}{/Control}");
  expect(client.calls.filter(c => c.method === "decideApproval").map(c => c.args)).toEqual([["other", false, "取得済みです"]]);
});

it("質問が更新された直後に続けて入力しても、旧回答を新しい質問に自動で引き継がない", async () => {
  const { drawer, user, client, update } = await open(9);
  const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
  await user.type(box, "変更し");
  await update({ needs: "リリースも行いますか？", brief: null });
  await user.keyboard("ます");
  expect(box).toHaveValue("変更します");
  const send = drawer.getByRole("button", { name: "回答して再開" });
  expect(send).toBeDisabled();
  fireEvent.submit(box.closest("form")!);
  expect(client.calls.filter(c => c.method === "messageTask")).toHaveLength(0);
  await user.click(drawer.getByRole("button", { name: "下書きを引き継ぐ" }));
  expect(send).toBeEnabled();
});

it("進捗更新は入力を妨げず、実行中のままセッションが変われば再確認まで送信を止める", async () => {
  const { drawer, user, update } = await open(13);
  const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
  await user.type(box, "追加の指示");
  await update({ updatedAt: new Date().toISOString(), statusLine: "調査中" });
  expect(drawer.queryByRole("button", { name: "下書きを引き継ぐ" })).toBeNull();
  await update({ sessionId: "codex:another" });
  expect(drawer.getByRole("button", { name: "追加指示を送る" })).toBeDisabled();
  expect(box).toHaveValue("追加の指示");
  await user.clear(box);
  await user.type(box, "新しい作業への指示");
  expect(drawer.getByRole("button", { name: "追加指示を送る" })).toBeEnabled();
});

it("指示先だけを選んでいた時、同名の項目があっても別セッションに選択を移さない", async () => {
  const { drawer, update, user } = await open(13, s => {
    s.tasks.find(t => t.id === 13)!.workerSteps = [{ status: "inProgress", text: "申請書を確認" }];
  });
  const step = drawer.getByLabelText("申請書を確認について指示");
  await user.click(step);
  expect(step).toHaveAttribute("aria-pressed", "true");
  await update({ sessionId: "codex:another" });
  expect(drawer.getByLabelText("申請書を確認について指示")).toHaveAttribute("aria-pressed", "false");
  expect(drawer.queryByText(/指示先 ·/)).toBeNull();
});

it("セッションの変更後、指示先を選び直してから下書きを引き継いでも選択を失わない", async () => {
  const { drawer, update, user } = await open(13, s => {
    s.tasks.find(t => t.id === 13)!.workerSteps = [{ status: "inProgress", text: "申請書を確認" }];
  });
  await user.type(drawer.getByRole("textbox", { name: "担当へのメッセージ" }), "実施前に確認してください");
  await update({ sessionId: "codex:another" });
  await user.click(drawer.getByLabelText("申請書を確認について指示"));
  expect(drawer.getByRole("button", { name: "追加指示を送る" })).toBeDisabled();
  await user.click(drawer.getByRole("button", { name: "下書きを引き継ぐ" }));
  expect(drawer.getByLabelText("申請書を確認について指示")).toHaveAttribute("aria-pressed", "true");
  expect(drawer.getByText(/指示先 · 申請書を確認/)).toBeVisible();
});

it("同じ会話の別実行には自動送信せず、進捗の変化だけなら送信を止めない", async () => {
  const { drawer, user, update, client } = await open(13, s => {
    Object.assign(s.tasks.find(t => t.id === 13)!, { sessionId: "opencode:orders", activeRun: 3 });
  });
  const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
  await user.type(box, "返品分は除外");
  await update({ statusLine: "台帳を確認中" });
  const send = drawer.getByRole("button", { name: "追加指示を送る" });
  expect(send).toBeEnabled();
  await update({ activeRun: 4 });
  expect(send).toBeDisabled();
  expect(box).toHaveValue("返品分は除外");
  expect(client.calls.filter(c => c.method === "messageTask")).toHaveLength(0);
});

// モック本体の停止状態を再開先に使う。画面だけを停止前のスナップショットから進める。
async function beforeLimit(selection: "引用" | "工程" | "差分") {
  const running = demoSnapshot();
  running.approvals = [];
  running.settings.autopilot = false;
  const task = running.tasks.find(t => t.id === 12)!;
  task.workerSteps = [{ status: "inProgress", text: "予約数を確認" }];
  const paused = structuredClone(running);
  Object.assign(paused.tasks.find(t => t.id === task.id)!, {
    status: "needs_you", statusLine: "利用制限で停止", activity: "", workerSteps: undefined, activeRun: undefined,
    needs: "エラーで止まりました: HTTP 429 Too Many Requests",
  });
  const client = createMockClient(paused, "full");
  vi.spyOn(client, "getSnapshot").mockResolvedValueOnce(running);
  if (selection === "差分") vi.spyOn(client, "getTaskDiff").mockResolvedValueOnce(demoTaskDiffFor(task));
  if (selection === "引用") vi.spyOn(client, "getTaskEvents").mockResolvedValue([
    { id: 5, taskId: task.id, at: task.updatedAt, kind: "worker_reply", text: "予約分は4件です" },
  ]);
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: /^#12 / }));
  const drawer = within(screen.getByRole("dialog"));
  if (selection === "引用") {
    await user.click(await drawer.findByRole("button", { name: /^この返答に返信/ }));
    expect(drawer.getByRole("button", { name: "引用を外す" })).toBeVisible();
  } else if (selection === "工程") {
    await user.click(drawer.getByText(/実行役の計画/));
    await user.click(drawer.getByRole("button", { name: "予約数を確認について指示" }));
    expect(drawer.getByRole("button", { name: "指定を外す" })).toBeVisible();
  } else {
    await user.click(await drawer.findByText("差分を確認"));
    await user.click(screen.getAllByRole("button", { name: /行目）について実行役に質問/ })[0]);
    expect(screen.getByRole("textbox", { name: /削除行.*へのコメント/ })).toHaveFocus();
    expect(screen.queryByRole("button", { name: /実行役に.*件を送る/ })).toBeNull();
  }
  const pause = () => act(async () => client.emit("tasks-changed", paused.tasks));
  const calls = () => client.calls.filter(c => c.method === "messageTask").map(c => c.args);
  return { user, client, drawer, pause, calls };
}

it.each(["引用", "工程", "差分"] as const)("%sだけを選択して利用制限に達しても、古い対象を送らずに再開する", async selection => {
  const { user, drawer, pause, calls } = await beforeLimit(selection);
  await pause();
  if (selection === "差分") {
    expect(screen.queryByRole("textbox", { name: /削除行.*へのコメント/ })).toBeNull();
    await user.click(screen.getByRole("button", { name: "差分を閉じる" }));
    expect(drawer.queryByText(/行コメントの下書き/)).toBeNull();
  }
  expect(drawer.queryByRole("button", { name: /を外す|下書きを引き継ぐ/ })).toBeNull();
  await user.click(drawer.getByRole("button", { name: "続きから再開" }));
  expect(calls()).toEqual([[12, "続きから再開", "needs_you"]]);
  expect(await drawer.findByText("作業を再開しました", { selector: ".drawer-focus-text" })).toBeVisible();
  expect(drawer.queryByRole("button", { name: /を外す/ })).toBeNull();
});

it("引用以外に本文があれば、停止後は一覧から再開せず確認した本文だけを渡す", async () => {
  const { user, drawer, pause, calls } = await beforeLimit("引用");
  await user.type(drawer.getByRole("textbox", { name: "担当へのメッセージ" }), "店頭分を含めてください");
  await pause();
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("button", { name: "続きから再開 · #12" })).toBeNull();
  await user.click(screen.getByRole("button", { name: /^#12 / }));
  const reopened = within(screen.getByRole("dialog"));
  expect(reopened.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("店頭分を含めてください");
  expect(reopened.getByRole("button", { name: "指示して再開" })).toBeDisabled();
  expect(calls()).toEqual([]);
  await user.click(reopened.getByRole("button", { name: "下書きを引き継ぐ" }));
  await user.click(reopened.getByRole("button", { name: "指示して再開" }));
  expect(calls()).toEqual([[12, "店頭分を含めてください", "needs_you"]]);
});

it("本文のない引用の後も一覧から再開でき、送信中は二重送信せず、失敗時は再試行できる", async () => {
  const { user, client, pause, calls } = await beforeLimit("引用");
  await pause();
  await user.keyboard("{Escape}");
  const quick = () => screen.getByRole("button", { name: "続きから再開 · #12" });
  let fail!: (error: Error) => void;
  const attempt = new Promise<void>((_, reject) => { fail = reject; });
  const send = vi.spyOn(client, "messageTask").mockReturnValueOnce(attempt);
  vi.spyOn(console, "error").mockImplementation(() => {});
  await user.click(quick());
  expect(quick()).toBeDisabled();
  await user.click(quick());
  expect(send).toHaveBeenCalledTimes(1);
  await act(async () => fail(new Error("実行役を起動できませんでした")));
  expect(await screen.findByText("実行役を起動できませんでした")).toBeVisible();
  await user.click(quick());
  expect(send).toHaveBeenCalledTimes(2);
  expect(calls()).toEqual([[12, "続きから再開", "needs_you"]]);
  expect(screen.queryByRole("button", { name: "続きから再開 · #12" })).toBeNull();
});

it("送信中に停止して失敗した場合、元の本文だけを残して新しい宛先での確認を求める", async () => {
  const { user, client, drawer, pause, calls } = await beforeLimit("引用");
  let fail!: (error: Error) => void;
  const attempt = new Promise<void>((_, reject) => { fail = reject; });
  const send = vi.spyOn(client, "messageTask").mockReturnValueOnce(attempt);
  vi.spyOn(console, "error").mockImplementation(() => {});
  const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
  await user.type(box, "店頭分も確認");
  await user.click(drawer.getByRole("button", { name: "追加指示を予約" }));
  expect(send).toHaveBeenCalledTimes(1);
  await pause();
  expect(box).toBeDisabled();
  await act(async () => fail(new Error("送信前に停止しました")));
  expect(box).toHaveValue("店頭分も確認");
  expect(drawer.queryByRole("button", { name: "引用を外す" })).toBeNull();
  const resume = drawer.getByRole("button", { name: "指示して再開" });
  expect(resume).toBeDisabled();
  await user.click(drawer.getByRole("button", { name: "下書きを引き継ぐ" }));
  await user.click(resume);
  expect(calls()).toEqual([[12, "店頭分も確認", "needs_you"]]);
});

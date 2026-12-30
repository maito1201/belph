import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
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
    s.approvals.push({ ...s.approvals[0], id: "old", createdAt: "2000-01-01T00:00:00Z", summary: "書籍一覧を取得" });
  });
  expect(card).toHaveTextContent("書籍一覧を取得");
  const first = drawer.getAllByRole("article", { name: /^承認待ち/ })[0];
  expect(first).toHaveTextContent("書籍一覧を取得");
  await user.click(within(first).getByRole("button", { name: "許可" }));
  expect(client.calls.filter(c => c.method === "decideApproval").map(c => c.args)).toEqual([["old", true, undefined]]);
});

it("同じチケットで承認が交代したら、新しい操作を先頭に戻し、却下理由を引き継がない", async () => {
  const { drawer, user, client, data } = await open(12);
  await user.click(drawer.getByRole("button", { name: "却下" }));
  await user.type(drawer.getByRole("textbox", { name: "却下の理由（任意）" }), "既に完了");
  const body = screen.getByRole("dialog").querySelector(".drawer-body")!;
  body.scrollTop = 500;
  await act(async () => client.emit("approvals-changed", [{ ...data.approvals[0], id: "other", summary: "在庫を取得" }]));
  expect(drawer.getByRole("article", { name: /在庫を取得/ })).toBeVisible();
  expect(body.scrollTop).toBe(0);
  expect(drawer.queryByRole("textbox", { name: "却下の理由（任意）" })).toBeNull();
  expect(client.calls.filter(c => c.method === "decideApproval")).toHaveLength(0);
});

it("先の承認が別の場所で解決しても、入力中の却下理由を同じ操作にだけ渡す", async () => {
  const { drawer, user, client, data } = await open(12, s => {
    s.approvals.push({ ...s.approvals[0], id: "other", summary: "在庫を取得" });
  });
  const second = within(drawer.getByRole("article", { name: /在庫を取得/ }));
  await user.click(second.getByRole("button", { name: "却下" }));
  const input = second.getByRole("textbox", { name: "却下の理由（任意）" });
  await user.type(input, "取得済み");
  await act(async () => client.emit("approvals-changed", [data.approvals[1]]));
  expect(input).toHaveFocus();
  await user.keyboard("です{Enter}");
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

import { StrictMode } from "react";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import type { Snapshot } from "../api/types";
import FullApp from "./FullApp";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const ticket = (id: number) => screen.getByRole("button", { name: new RegExp(`^#${id} `) });
const editor = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });

async function setup(s = demoSnapshot()) {
  const client = createMockClient(s, "full");
  render(<FullApp client={client} />);
  await screen.findByRole("group", { name: "表示の切り替え" });
  return { client, user: userEvent.setup(), request: (id: number) => act(() => client.setMode("full", id)) };
}

async function expectTicket(id: number) {
  const drawer = await screen.findByRole("dialog", { name: new RegExp(`^#${id} `) });
  expect(drawer.querySelector(".drawer-title")).toHaveFocus();
  expect(ticket(id)).toHaveAttribute("aria-current", "true");
  expect(document.querySelectorAll("[data-ticket][aria-current=true]")).toHaveLength(1);
}

it("購読前に選んだ仕事を StrictMode でも一度だけ取り出し、一覧の読込後に開く", async () => {
  const s = demoSnapshot();
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  const take = vi.spyOn(client, "takeTicketRequest");
  let publish!: (data: Snapshot) => void;
  const loading = new Promise<Snapshot>(resolve => { publish = resolve; });
  vi.spyOn(client, "getSnapshot").mockReturnValue(loading);
  await client.setMode("full", 9);
  render(<StrictMode><FullApp client={client} /></StrictMode>);
  await waitFor(() => expect(take).toHaveBeenCalledTimes(1));
  expect(screen.getByText("読み込み中")).toBeVisible();
  await act(async () => { publish(s); });
  await expectTicket(9);
  expect(take).toHaveBeenCalledTimes(1);
  await user.keyboard("{Escape}");
  expect(ticket(9)).toHaveFocus();
  await act(async () => { client.emit("ticket-requested", null); });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(ticket(9)).toHaveFocus();
});

it("別件に指示を書いていても、通知で開いた仕事には引き継がず元の指示を残す", async () => {
  const { client, user, request } = await setup();
  await user.click(ticket(13));
  await user.type(editor(), "週報に出荷日の内訳も追加");
  await request(9);
  await expectTicket(9);
  expect(editor()).toHaveValue("");
  await user.keyboard("{Escape}");
  expect(ticket(9)).toHaveFocus();
  await user.click(ticket(13));
  expect(editor()).toHaveValue("週報に出荷日の内訳も追加");
  expect(client.calls.some(c => c.method === "messageTask")).toBe(false);
});

it("更新一覧に含まれない仕事でも、通知で通常のボードに戻って対象の行を開く", async () => {
  const s = demoSnapshot();
  const done = s.tasks.find(t => t.id === 8)!;
  done.statusDigest = { previous: "running", count: 1, through: 8 };
  done.statusChanges = [{ at: done.updatedAt, previous: "running", current: "done", reason: done.result }];
  const { user, request } = await setup(s);
  await user.click(screen.getByText("更新のある仕事 1件"));
  expect(screen.getByText("すべての仕事に戻る")).toBeVisible();
  expect(screen.queryByRole("button", { name: /^#9 / })).toBeNull();
  await request(9);
  await expectTicket(9);
  expect(screen.queryByText("すべての仕事に戻る")).toBeNull();
  await user.keyboard("{Escape}");
  expect(ticket(9)).toHaveFocus();
});

it("設定を閉じるまでは元の詳細とフォーカスを保ち、閉じたら最後に選んだ仕事へ移る", async () => {
  const { user, request } = await setup();
  await user.click(ticket(13));
  await user.click(screen.getByRole("button", { name: "設定" }));
  const settings = screen.getByRole("dialog", { name: "設定" });
  const heading = within(settings).getByRole("heading", { name: "設定" });
  await request(9);
  await request(8);
  expect(heading).toHaveFocus();
  expect(screen.getByRole("dialog", { name: /^#13 / })).toBeVisible();
  await user.keyboard("{Escape}");
  expect(settings).not.toBeInTheDocument();
  await expectTicket(8);
  await user.keyboard("{Escape}");
  expect(ticket(8)).toHaveFocus();
});

it("段階名の編集中は切り替えず、元の仕事の段階を保存してから通知の仕事を開く", async () => {
  const { client, user, request } = await setup();
  await user.click(ticket(9));
  await user.click(screen.getByText("チケット情報と段階"));
  await user.click(screen.getByRole("button", { name: "段階を編集" }));
  const plan = within(screen.getByRole("region", { name: "この仕事の段階" }));
  const name = plan.getByRole("textbox", { name: "段階の名前" });
  await user.clear(name);
  await user.type(name, "注文の互換性確認");
  await request(13);
  expect(name).toHaveFocus();
  expect(name).toHaveValue("注文の互換性確認");
  expect(client.calls.some(c => c.method === "setTaskPlan")).toBe(false);
  await user.click(plan.getByRole("button", { name: "保存" }));
  await expectTicket(13);
  const saved = client.calls.filter(c => c.method === "setTaskPlan");
  expect(saved).toHaveLength(1);
  expect(saved[0].args[0]).toBe(9);
  expect(saved[0].args[1]).toContainEqual(expect.objectContaining({ label: "注文の互換性確認" }));
});

it("通知の仕事がなければ対象番号を示し、開いていた別件の承認も選択しない", async () => {
  const { client, user, request } = await setup();
  await user.click(ticket(12));
  await request(888);
  const notice = await screen.findByText("通知の仕事 #888 は現在のボードにありません。");
  expect(notice.closest('[role="status"]')).toBeVisible();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.querySelector("[data-ticket][aria-current=true]")).toBeNull();
  expect(document.activeElement?.closest("[data-ticket]")).toBeNull();
  await user.keyboard("{Enter}");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(client.calls.some(c => c.method === "decideApproval")).toBe(false);
  await user.click(ticket(13));
  expect(notice).not.toBeInTheDocument();
});

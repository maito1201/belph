import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot, demoWorkspaceTicket } from "../api/mockClient";
import type { Task, TaskWorkspace } from "../api/types";
import { canStartTicket } from "../lib/taskWorkspace";
import FullApp from "./FullApp";
import { runningFocus } from "./board";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const editor = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
const choose = () => screen.getByRole("checkbox", { name: /専用の作業場所/ });
const submit = () => document.querySelector<HTMLButtonElement>(".reply-actions button[type=submit]")!;
const row = (id: number) => document.querySelector<HTMLButtonElement>(`[data-ticket="${id}"]`)!;

async function setup(state: TaskWorkspace["state"] = "available") {
  const { ticket, workspace } = demoWorkspaceTicket();
  const snapshot = demoSnapshot();
  snapshot.approvals = [];
  snapshot.tasks = [ticket, snapshot.tasks.find(t => t.id === 16)!];
  snapshot.settings.autopilot = false;
  workspace.state = state;
  if (state !== "available") Object.assign(ticket, {
    status:"blocked", sessionId:"codex:bookshop", blocker:"注文の分類を確認中",
  });
  const client = createMockClient(snapshot, "full");
  client.workspaces.set(ticket.id, workspace);
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await screen.findByRole("group", { name:"表示の切り替え" });
  const calls = (method: string) => client.calls.filter(c => c.method === method).map(c => c.args);
  return { client, user, calls, workspace, ticket, snapshot };
}

it("新着だけは本文で着手でき、入力があれば従来どおりその文を送る", async () => {
  const { client, calls, user, ticket } = await setup();
  for (const change of [
    {status:"running"}, {executor:"human"}, {executor:"desktop"}, {sessionId:"codex:shop"},
    {plan:null}, {activeRun:1}, {source:"pr_gate"}, {source:"pr_fix"},
  ] as Partial<Task>[]) expect(canStartTicket({ ...ticket, ...change })).toBe(false);
  await user.click(row(16));
  expect(screen.queryByRole("checkbox", {name:/専用/})).toBeNull();
  await user.click(screen.getByRole("button", {name:"本文のまま開始"}));
  expect(calls("startTicket")).toEqual([[16,expect.any(String),"",null]]);
  expect(calls("messageTask")).toEqual([]);
  await user.click(row(45));
  expect(choose()).not.toBeChecked();
  await user.type(editor(), "返品を先に");
  await user.click(submit());
  expect(calls("messageTask")).toEqual([[45,"返品を先に","todo"]]);
  expect(await client.getTaskWorkspace(45)).toBeNull();
});

it("着手の定型文より依頼内容と実際の操作を優先し、進捗が届けば置き換える", () => {
  const {ticket} = demoWorkspaceTicket();
  for (const statusLine of ["作業を開始しました", "着手しました"]) {
    const task: Task = { ...ticket, status:"running", statusLine };
    expect(runningFocus(task)).toEqual({label:"依頼内容",text:ticket.detail});
    expect(runningFocus({ ...task, activity:"pnpm test" })).toMatchObject({label:"現在の操作",text:"pnpm test"});
    expect(runningFocus({ ...task, statusLine:"返品件数を照合中" })).toEqual({label:"進捗",text:"返品件数を照合中"});
  }
});

it("対象を行き来しても専用の選択と下書きを保持し、同じ場所を作り直さず再開する", async () => {
  const { client, calls, user, workspace, ticket } = await setup();
  await user.click(row(45));
  await user.type(editor(), "予約は除外");
  await user.click(choose());
  expect(screen.getByText(workspace.root)).toBeVisible();
  expect(screen.getByText(/未コミット/)).toBeVisible();
  await user.click(row(16));
  expect(editor()).toHaveValue("");
  await user.click(row(45));
  expect(choose()).toBeChecked();
  expect(editor()).toHaveValue("予約は除外");
  await user.click(submit());
  expect(calls("startTicket")).toEqual([[45,ticket.updatedAt,"予約は除外",workspace]]);
  expect(editor()).toHaveValue("");
  expect(document.querySelector(".drawer-diff-summary,.workspace-choice")).toBeNull();
  await user.click(screen.getByText("専用の作業場所"));
  await user.click(screen.getByRole("button", {name:"フォルダーをコピー"}));
  expect(await navigator.clipboard.readText()).toBe(workspace.root);
  await user.click(screen.getByRole("button", {name:"ブランチをコピー"}));
  expect(await navigator.clipboard.readText()).toBe(workspace.branch);
  await act(() => client.stopTask(45));
  expect(submit()).toHaveTextContent("同じ場所で再開");
  await user.type(editor(), "確認を継続");
  expect(submit()).toHaveTextContent("指示して再開");
  await user.click(submit());
  expect(calls("messageTask")).toEqual([[45,"確認を継続","blocked"]]);
  expect(calls("startTicket")).toHaveLength(1);
  expect(await client.getTaskWorkspace(45)).toMatchObject({ state:"ready", root:workspace.root });
  expect((await client.getSnapshot()).tasks[0].cwd).toBe(workspace.source);
});

it("既存の専用作業先で手動停止した時だけ、指示なしで同じ会話に戻れる", async () => {
  const { client, calls, user } = await setup("ready");
  await user.click(row(45));
  expect(submit()).toBeDisabled();
  await act(() => client.stopTask(45));
  await user.click(screen.getByRole("button", {name:"同じ場所で再開"}));
  expect(calls("startTicket")).toEqual([]);
  expect(calls("messageTask")).toEqual([[45,"続きから再開","blocked"]]);
  expect((await client.getSnapshot()).tasks[0].sessionId).toBe("codex:bookshop");
});

it("準備中の再送を防ぎ、起動失敗後に作成済みの場所を再取得して指示を残す", async () => {
  const { client, user, workspace, calls } = await setup();
  let reject!: (e: Error) => void;
  const pending = new Promise<void>((_,fail) => { reject = fail; });
  const start = vi.spyOn(client,"startTicket").mockReturnValueOnce(pending);
  await user.click(row(45));
  await user.click(choose());
  await user.type(editor(), "発送済みは除外");
  fireEvent.click(submit());
  fireEvent.submit(editor().closest("form")!);
  expect(submit()).toBeDisabled();
  expect(start).toHaveBeenCalledTimes(1);
  client.workspaces.set(45, { ...workspace, state:"ready" });
  await act(async () => { reject(new Error("実行役に接続できません")); });
  expect(await screen.findByText("実行役に接続できません")).toBeVisible();
  expect(editor()).toHaveValue("発送済みは除外");
  expect(document.querySelector(".workspace-choice")).toBeNull();
  await user.click(screen.getByRole("button", {name:"同じ作業場所で開始"}));
  expect(start).toHaveBeenCalledTimes(1);
  expect(calls("messageTask")).toEqual([[45,"発送済みは除外","todo"]]);
});

it("選択中に起点のコミットが更新されたら自動で選び替えず、別の場所でも起動しない", async () => {
  const { client, user, workspace, calls } = await setup();
  await user.click(row(45));
  await user.click(choose());
  await user.type(editor(), "書店の在庫を確認");
  client.workspaces.set(45, { ...workspace, commit:"de34b101" });
  await user.click(submit());
  expect(await screen.findByRole("button", {name:"選び直す"})).toBeEnabled();
  expect(editor()).toHaveValue("書店の在庫を確認");
  expect(submit()).toBeDisabled();
  expect(calls("messageTask")).toEqual([]);
  await user.click(screen.getByRole("button", {name:"選び直す"}));
  expect(choose()).not.toBeChecked();
  await user.click(choose());
  expect(screen.getByText("de34b101")).toBeVisible();
  expect(calls("startTicket")).toHaveLength(1);
});

it("別の実行が先に始まったら古い宛先を破棄し、進捗のたびに作業場所を問い合わせない", async () => {
  const { client, user, calls, snapshot, ticket } = await setup();
  await user.click(row(45));
  await user.click(choose());
  await user.type(editor(),"返品の確認");
  const run: Task = { ...ticket, status:"running", activeRun:8, sessionId:"codex:returns" };
  const publish = (task: Task) => act(async () => client.emit("tasks-changed", [task,snapshot.tasks[1]]));
  await publish(run);
  expect(document.querySelector(".workspace-choice")).toBeNull();
  expect(editor()).toHaveValue("返品の確認");
  expect(submit()).toBeDisabled();
  const reads = calls("getTaskWorkspace").length;
  await publish({ ...run, updatedAt:new Date().toISOString(), activity:"テスト中" });
  expect(calls("getTaskWorkspace")).toHaveLength(reads);
  expect(calls("startTicket")).toEqual([]);
  expect(calls("messageTask")).toEqual([]);
});

it("コード変更なしでも差分の起点が切り替わったら再取得し、読んでいる場所を閉じない", async () => {
  const { client, user, calls, snapshot, ticket, workspace } = await setup("detected");
  const diff = await client.getTaskDiff(45);
  const current: Task = { ...ticket, status:"running", activeRun:6, sessionId:"codex:returns" };
  const publish = (time: number) => act(async () =>
    client.emit("tasks-changed", [{ ...current, updatedAt:new Date(time).toISOString() },snapshot.tasks[1]]));
  await publish(1);
  await user.click(row(45));
  await user.click(screen.getByText("実行役が作成した作業場所"));
  const reads = calls("getTaskWorkspace").length;
  vi.spyOn(client,"getTaskDiff").mockResolvedValue({ ...diff, repoRoot:workspace.root });
  let finish!: (value:TaskWorkspace) => void;
  vi.spyOn(client,"getTaskWorkspace").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await publish(2);
  expect(client.getTaskWorkspace).toHaveBeenCalledTimes(1);
  expect(document.querySelector(".workspace-location")).toHaveAttribute("open");
  expect(screen.getByText(workspace.root)).toBeVisible();
  await act(async () => finish({ ...workspace, state:"ready" }));
  expect(screen.getByText("専用の作業場所")).toBeVisible();
  expect(screen.getByText(workspace.root)).toBeVisible();
  expect(document.querySelector(".drawer-diff-summary")).toBeNull();
  await publish(3);
  expect(client.getTaskWorkspace).toHaveBeenCalledTimes(1);
  expect(calls("getTaskWorkspace")).toHaveLength(reads);
});

it("別チケットへ移ってから届いた前の候補を表示しない", async () => {
  const { client, user, workspace } = await setup();
  let finish!: (value:TaskWorkspace) => void;
  vi.spyOn(client,"getTaskWorkspace").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await user.click(row(45));
  expect(submit()).toBeDisabled();
  await user.click(row(16));
  await act(async () => finish(workspace));
  expect(document.querySelector(".workspace-choice")).toBeNull();
  expect(submit()).toBeEnabled();
});

it("実行役が作った作業先を見失ったら別の場所で再開せず、復旧後は元の場所を再確認できる", async () => {
  const { client, user, workspace, calls } = await setup("missing");
  await user.click(row(45));
  expect(screen.getByText(workspace.root)).toBeVisible();
  expect(submit()).toBeNull();
  client.workspaces.set(45,{ ...workspace,state:"detected" });
  await user.click(screen.getByRole("button", {name:"作業場所を再確認"}));
  await waitFor(() => expect(screen.getByText("実行役が作成した作業場所")).toBeVisible());
  expect(editor()).toHaveValue("");
  expect(calls("startTicket")).toEqual([]);
  expect(calls("messageTask")).toEqual([]);
});

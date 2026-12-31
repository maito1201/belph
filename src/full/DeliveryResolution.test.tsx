import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import FullApp from "./FullApp";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const original = "予約分を除いてください";
const other = "返品数も教えてください";
const uncertain = "在庫を照合してください";
const ticket = () => screen.getByRole("button", { name: /^#13 / });
const input = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
const resume = () => screen.getByRole("button", { name: "指示して再開" });

async function setup(runningWithOthers = false) {
  const s = demoSnapshot();
  const task = s.tasks.find(t => t.id === 13)!;
  s.tasks = [task];
  s.approvals = [];
  task.sessionId = "opencode:orders";
  if (runningWithOthers) task.uncertainInstructions = [51];
  const client = createMockClient(s, "full");
  if (runningWithOthers) {
    const history = client.getTaskEvents;
    client.getTaskEvents = async taskId => [
      ...await history(taskId),
      { id: 51, taskId, at: task.updatedAt, kind: "uncertain_instruction", text: uncertain },
    ];
    await client.messageTask(task.id, other, task);
  }
  // 送信待ちのまま停止して、次の停止時にも履歴から未送信を集計できるようにする。
  await client.messageTask(task.id, original, task);
  const stopped = await client.stopTask(task.id);
  if (runningWithOthers) await client.messageTask(task.id, "集計を続けてください", stopped);
  const current = async () => (await client.getSnapshot()).tasks[0];
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: /^#13 / }));
  const issues = within(await screen.findByRole("region", { name: "指示の送信を確認" }));
  const article = issues.getByText(original).closest("article")!;
  await user.click(within(article).getByRole("button", { name: "未送信の文を使う" }));
  expect(input()).toHaveValue(original);
  expect((await current()).missedInstructions).toEqual(stopped.missedInstructions);
  return { user, client, current, issues, stopped };
}

it("復元した文を直して再開すると要対応から消え、再び停止しても元の指示は復活しない", async () => {
  const { user, client, current } = await setup();
  await user.type(input(), "。昨日分のみ");
  await user.click(resume());
  expect((await client.getTaskEvents(13)).filter(e => e.kind === "note" && e.text.startsWith("自分: ")).map(e => e.text))
    .toEqual(["自分: " + original + "。昨日分のみ"]);
  expect(await current()).toMatchObject({ status: "running", missedInstructions: [] });
  expect(screen.queryByRole("region", { name: "指示の送信を確認" })).toBeNull();
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
  expect(ticket()).not.toHaveTextContent("未送信");
  await user.click(ticket());
  expect(input()).toHaveValue("");
  expect(screen.queryByRole("button", { name: "未送信の文を使う" })).toBeNull();
  await act(async () => { await client.stopTask(13); });
  expect((await current()).missedInstructions).toEqual([]);
});

it("復元後に自分で確認済みにしても、編集した文は新しい指示として一度だけ送れる", async () => {
  const { user, client, current, issues } = await setup();
  const send = vi.spyOn(client, "messageTask");
  await user.type(input(), "。週末の注文分だけ");
  await user.click(issues.getByRole("button", { name: "確認済みにする" }));
  expect(await current()).toMatchObject({ missedInstructions: [] });
  expect(input()).toHaveValue(original + "。週末の注文分だけ");
  await user.click(resume());
  expect(send).toHaveBeenCalledTimes(1);
  expect(send.mock.calls[0][2].restoredFrom).toBeUndefined();
  expect(await current()).toMatchObject({ status: "running" });
});

it("実行中に復元した1件だけを送信待ちに移し、別の未送信と受信未確認を残す", async () => {
  const { user, client, current, stopped } = await setup(true);
  await user.type(input(), "。店頭分のみ");
  await user.click(screen.getByRole("button", { name: "追加指示を送る" }));
  const pending = (await client.getTaskEvents(13)).filter(e => e.kind === "pending_instruction");
  expect(pending.map(e => e.text)).toEqual([original + "。店頭分のみ"]);
  expect(await current()).toMatchObject({
    missedInstructions: [stopped.missedInstructions![0]],
    uncertainInstructions: [51],
    instructionQueue: [{ id: pending[0].id }],
  });
  await user.keyboard("{Escape}");
  expect(ticket()).toHaveTextContent("未送信 1件");
  expect(ticket()).toHaveTextContent("受信未確認 1件");
  await user.click(ticket());
  const issues = within(await screen.findByRole("region", { name: "指示の送信を確認" }));
  expect(issues.getByText(other)).toBeVisible();
  expect(issues.getByText(uncertain)).toBeVisible();
  expect(issues.queryByText(original)).toBeNull();
  expect(issues.getAllByRole("button", { name: "未送信の文を使う" })).toHaveLength(1);
});

it("復元した文を一度消して別の指示で再開しても、元の未送信は解決しない", async () => {
  const { user, current, stopped } = await setup();
  await user.clear(input());
  await user.type(input(), other);
  await user.click(resume());
  expect(await current()).toMatchObject({ status: "running", missedInstructions: stopped.missedInstructions });
  expect(await screen.findByRole("button", { name: "未送信の文を使う" })).toBeVisible();
  await user.keyboard("{Escape}");
  expect(screen.getByRole("region", { name: "要対応 1件" })).toContainElement(ticket());
  expect(ticket()).toHaveTextContent("未送信 1件");
});

it("再開に失敗したら編集済みの文と未送信を残し、開き直して再試行できる", async () => {
  const { user, client, current, issues, stopped } = await setup();
  await user.type(input(), "。先週分のみ");
  vi.spyOn(console, "error").mockImplementation(() => {});
  const send = vi.spyOn(client, "messageTask").mockRejectedValueOnce(new Error("実行役を起動できませんでした"));
  await user.click(resume());
  expect(await screen.findByRole("alert")).toHaveTextContent("実行役を起動できませんでした");
  expect(await current()).toMatchObject({ status: "blocked", missedInstructions: stopped.missedInstructions });
  expect(issues.getByText("元の指示")).toBeVisible();
  expect(input()).toHaveValue(original + "。先週分のみ");
  await user.keyboard("{Escape}");
  expect(ticket()).toHaveTextContent("未送信 1件");
  await user.click(ticket());
  expect(input()).toHaveValue(original + "。先週分のみ");
  await user.click(resume());
  expect(send).toHaveBeenCalledTimes(2);
  expect(await current()).toMatchObject({ status: "running", missedInstructions: [] });
  expect(screen.queryByRole("alert")).toBeNull();
});

const replies = ["出荷は38件です", "予約分を4件除きました", "返品は2件です"];
const followup = "除外した注文の内訳は？";
const sendMore = () => screen.getByRole("button", { name: "追加指示を送る" });

async function quoteMiddle() {
  const s = demoSnapshot();
  const task = s.tasks.find(t => t.id === 13)!;
  s.tasks = [task];
  s.approvals = [];
  task.sessionId = "opencode:orders";
  const unread = { firstId: 21, lastId: 27, count: 3, preview: replies[2], ids: [21, 24, 27] };
  task.unreadReplies = unread;
  const client = createMockClient(s, "full");
  const history = client.getTaskEvents;
  client.getTaskEvents = async taskId => [
    ...unread.ids.map((id, i) => ({ id, taskId, at: task.updatedAt, kind: "worker_reply", text: replies[i] })),
    ...(await history(taskId)).filter(e => e.kind === "pending_instruction"),
  ];
  const currentUnread = async () => (await client.getSnapshot()).tasks[0].unreadReplies;
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: /^#13 / }));
  const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
  await user.click(thread.getAllByRole("button", { name: /^この返答に返信/ })[1]);
  expect(screen.getByLabelText("返信先")).toHaveTextContent(replies[1]);
  await user.type(input(), followup);
  expect(await currentUnread()).toEqual(unread);
  return { client, user, currentUnread, unread, thread };
}

it("真ん中の返答に返信したら、前後の2件だけを未読として残し、開き直して既読にできる", async () => {
  const { client, user, currentUnread, thread } = await quoteMiddle();
  const send = vi.spyOn(client, "messageTask");
  await user.click(sendMore());
  expect(send.mock.calls[0][2]).toMatchObject({ quotedReplyId: 24 });
  expect(await currentUnread()).toMatchObject({ firstId: 21, lastId: 27, ids: [21, 27], count: 2, preview: replies[2] });
  expect(screen.queryByRole("alert")).toBeNull();
  expect(thread.getAllByText("実行役 · 未読")).toHaveLength(2);
  for (const text of [replies[0], replies[2]]) {
    expect(thread.getByText(text).closest("[data-instruction-id]")).toHaveTextContent("実行役 · 未読");
  }
  expect(client.calls.filter(c => c.method === "readReplies")).toHaveLength(0);
  await user.keyboard("{Escape}");
  expect(ticket()).toHaveTextContent("未読の返答 2件");
  await user.click(ticket());
  await user.click(await screen.findByRole("button", { name: "返答 2件を既読にする" }));
  expect(client.calls.filter(c => c.method === "readReplies").map(c => c.args)).toEqual([[13, 27]]);
  expect(await currentUnread()).toBeUndefined();
  expect(screen.queryByText("実行役 · 未読")).toBeNull();
});

it("引用を外して通常の指示を送ると、元の3件とも未読のまま", async () => {
  const { client, user, currentUnread, unread, thread } = await quoteMiddle();
  await user.click(screen.getByRole("button", { name: "引用を外す" }));
  await user.click(sendMore());
  const pending = (await client.getTaskEvents(13)).filter(e => e.kind === "pending_instruction");
  expect(pending.map(e => e.text)).toEqual([followup]);
  expect(await currentUnread()).toEqual(unread);
  expect(thread.getAllByText("実行役 · 未読")).toHaveLength(3);
  expect(thread.getByRole("button", { name: "返答 3件を既読にする" })).toBeEnabled();
});

it("引用した返答への送信に失敗したら、3件の未読と引用と本文を残す", async () => {
  const { client, user, currentUnread, unread, thread } = await quoteMiddle();
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.spyOn(client, "messageTask").mockRejectedValueOnce(new Error("実行役に接続できませんでした"));
  await user.click(sendMore());
  expect(await screen.findByRole("alert")).toHaveTextContent("実行役に接続できませんでした");
  expect(await currentUnread()).toEqual(unread);
  expect(thread.getAllByText("実行役 · 未読")).toHaveLength(3);
  expect(screen.getByLabelText("返信先")).toHaveTextContent(replies[1]);
  expect(input()).toHaveValue(followup);
  expect(sendMore()).toBeEnabled();
});

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoFactoryTasks, demoSnapshot } from "../api/mockClient";
import { MANUAL_OK, PR_CLOSED, reviewCompletion } from "./dev";
import FullApp from "./FullApp";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it.each([false, true])("実行中の同じ仕事から質問が届くと未読の会話より問いと回答を先に読む · 下書きあり %s", async (typing) => {
  const s = demoSnapshot();
  const task = s.tasks.find(t => t.id === 13)!;
  const question = s.tasks.find(t => t.id === 9)!;
  s.tasks = [task];
  s.approvals = [];
  task.unreadReplies = { firstId:52, lastId:52, count:1, preview:"出荷は38件です" };
  const client = createMockClient(s, "full");
  client.getTaskEvents = async taskId => [
    { id:52, taskId, kind:"worker_reply", at:task.updatedAt, text:"出荷は38件です" },
  ];
  render(<FullApp client={client} />);
  fireEvent.click(await screen.findByRole("button", { name:/^#13 / }));
  const panel = within(screen.getByRole("dialog"));
  const answer = await panel.findByRole("button", { name:/この返答に返信/ });
  const input = panel.getByRole("textbox", { name:"担当へのメッセージ" });
  const body = input.closest(".drawer-body")!;
  if (typing) {
    fireEvent.click(answer);
    fireEvent.change(input, { target:{ value:"予約分を確認してください" } });
  }
  body.scrollTop = 200;
  act(() => client.emit("tasks-changed", [{ ...task, statusLine:"進捗を記録しました" }]));
  expect(body.scrollTop).toBe(200);
  act(() => client.emit("tasks-changed", [{ ...task, status:"needs_you", needs:question.needs, brief:question.brief }]));
  expect(body.scrollTop).toBe(0);
  const form = panel.getByRole("button", { name:"回答して再開" }).closest("form")!;
  expect(form.compareDocumentPosition(panel.getByText("出荷は38件です")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  if (typing) {
    expect(input).toHaveFocus();
    expect(input).toHaveValue("予約分を確認してください");
    expect(panel.queryByLabelText("返信先")).toBeNull();
    expect(panel.getByRole("button", { name:"回答して再開" })).toBeDisabled();
    fireEvent.click(panel.getByRole("button", { name:"下書きを引き継ぐ" }));
    expect(input).toHaveFocus();
    expect(panel.getByRole("button", { name:"回答して再開" })).toBeEnabled();
  }
  expect(client.calls.filter(c => c.method === "readReplies" || c.method === "messageTask")).toHaveLength(0);
});

it("実績からレビューを開くとマージ前の確認が主題になり、開ける PR は1件だけ", async () => {
  const s = demoSnapshot();
  const gate = demoFactoryTasks().find(t => t.id === 31)!;
  s.tasks = [gate];
  s.approvals = [];
  const client = createMockClient(s, "full");
  const open = vi.spyOn(client, "openUrl").mockResolvedValue();
  render(<FullApp client={client} />);
  fireEvent.click(await screen.findByRole("button", { name:/仕事の実績を開く/ }));
  const report = within(screen.getByRole("dialog", { name:"仕事の実績" }));
  fireEvent.click(await report.findByRole("button", { name:/レビュー完了 · マージ前に人の確認あり/ }));
  const panel = within(await screen.findByRole("region", { name:"マージ前の確認" }));
  expect(panel.getByText(/本番の Remote Config/)).toBeVisible();
  expect(panel.getByText(/切り戻しは flag/)).toBeVisible();
  expect(panel.getByText(/マージ可（head/)).not.toBeVisible();
  await act(async () => { fireEvent.click(panel.getByRole("button", { name:"PR を開く" })); });
  expect(open).toHaveBeenCalledExactlyOnceWith(gate.sourceUrl);
  fireEvent.click(panel.getByText("レビュー報告の原文"));
  expect(panel.getByText(/マージ可（head/)).toBeVisible();
});

it("ボードと更新欄で同一変更の確認を示し、更新の既読後も元の仕事から該当 PR の根拠を開ける", async () => {
  const s = demoSnapshot();
  const gate = demoFactoryTasks().find(t => t.id === 31)!;
  gate.statusDigest = {previous:"running", count:1, through:43};
  gate.statusChanges = [{previous:"running", current:"done", at:gate.updatedAt, reason:gate.result!}];
  s.tasks = [gate];
  s.approvals = [];
  const client = createMockClient(s, "full");
  client.checks.gates.find(g => g.taskId === 31)!.head = "4f2a9c1".padEnd(40, "e");
  render(<FullApp client={client} />);
  const label = "レビュー完了 · マージ前に人の確認あり";
  const row = await screen.findByRole("button", { name:/^#31 / });
  expect(await within(row).findByText(label)).toBeVisible();
  expect(row).not.toHaveTextContent("マージ可");
  fireEvent.click(screen.getByText("更新のある仕事 1件"));
  const update = await screen.findByRole("button", { name:/#31 レビュー/ });
  expect(update).toHaveTextContent(label);
  expect(update).not.toHaveTextContent("マージ可");
  fireEvent.click(update);
  expect(await screen.findByRole("region", { name:"マージ前の確認" })).toHaveTextContent("本番の Remote Config");
  expect(update).not.toHaveTextContent(label);
  fireEvent.click(screen.getByRole("button", { name:"詳細を閉じる" }));
  fireEvent.click(screen.getByRole("button", { name:"変更通知 1件を既読にする" }));
  fireEvent.click(await screen.findByText(label));
  expect(await screen.findByRole("region", { name:"マージ前の確認" })).toHaveTextContent("本番の Remote Config");
});

it("変更の照合ができなければ完了報告の可否を現在の PR の判断に使わない", async () => {
  const s = demoSnapshot();
  const gate = demoFactoryTasks().find(t => t.id === 31)!;
  s.tasks = [gate];
  s.approvals = [];
  const client = createMockClient(s, "full");
  const record = client.checks.gates.find(g => g.taskId === 31)!;
  const check = client.checks.checks.find(c => c.taskId === 31 && c.status === "human")!;
  record.head = "4f2a9c1".padEnd(40, "e");
  for (const sha of ["4f2a9c", "", "4f2a9c1".padEnd(40, "d")]) {
    check.head = sha;
    expect(reviewCompletion(gate, client.checks)?.text).toBe("レビュー完了");
  }
  expect(reviewCompletion({ ...gate, result:MANUAL_OK }, client.checks)?.text).toBe("人がレビューを完了");
  expect(reviewCompletion({ ...gate, result:PR_CLOSED }, client.checks)?.text).toBe(PR_CLOSED);
  render(<FullApp client={client} />);
  fireEvent.click(await screen.findByRole("button", { name:/^#31 / }));
  const drawer = within(screen.getByRole("dialog"));
  expect(await drawer.findByText(/今回の変更に対するレビュー項目は未確認/)).toBeVisible();
  expect(drawer.queryByRole("button", { name:"PR を開く" })).toBeNull();
  expect(drawer.getByText(/マージ可（head/)).not.toBeVisible();
});

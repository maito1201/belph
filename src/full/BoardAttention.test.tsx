import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import type { Snapshot, TaskEvent } from "../api/types";
import FullApp from "./FullApp";

afterEach(cleanup);

const ticket = (id: number) => screen.getByRole("button", { name: new RegExp(`#${id} `) });

async function setup(taskId: number, arrange?: (s: Snapshot, missed: TaskEvent[]) => void) {
  const s = demoSnapshot();
  const missed: TaskEvent[] = [
    { id: 51, taskId, kind: "missed_instruction", at: new Date().toISOString(), text: "注文の集計から予約を除いてください" },
  ];
  arrange?.(s, missed);
  s.tasks.find(t => t.id === taskId)!.missedInstructions = missed.map(e => e.id);
  const client = createMockClient(s, "full");
  client.getTaskEvents = async id => id === taskId ? missed : [];
  render(<FullApp client={client} />);
  await screen.findByRole("region", { name: /^要対応 / });
  return { user: userEvent.setup(), client };
}

it("同じ仕事の承認・未送信・質問を一つの入口で順に扱う", async () => {
  const { user, client } = await setup(9, s => { s.approvals[0].taskId = 9; });
  const attention = screen.getByRole("region", { name: "要対応 1件" });
  expect(attention).toContainElement(ticket(9));
  expect(ticket(9)).toHaveAccessibleName(/承認依頼を確認/);
  expect(ticket(9)).toHaveTextContent("git push origin fix/review-482");
  await user.click(ticket(9));
  expect(screen.queryByRole("button", { name: "回答して再開" })).toBeNull();
  await user.click(screen.getByRole("button", { name: "今回だけ許可" }));
  await user.keyboard("{Escape}");
  expect(ticket(9)).toHaveFocus();
  expect(ticket(9)).toHaveTextContent("未送信 1件");
  expect(ticket(9)).toHaveTextContent("指示を確認");
  expect(ticket(9)).not.toHaveTextContent("回答する");
  await user.keyboard("{Enter}");
  await user.click(await screen.findByRole("button", { name: "確認済みにする" }));
  await user.keyboard("{Escape}");
  expect(ticket(9)).toHaveFocus();
  expect(ticket(9)).toHaveTextContent("メジャー更新を含めるか決めてください");
  expect(ticket(9)).toHaveTextContent("回答する");
  expect(ticket(9)).not.toHaveTextContent("未送信");
  expect(client.calls.filter(c => c.method === "messageTask")).toHaveLength(0);
});

it("完了済みでも未送信の間は要対応にだけ置き、確認したら完了の同じ行へ戻る", async () => {
  const { user, client } = await setup(8, s => {
    s.tasks = s.tasks.filter(t => t.id === 8);
    s.approvals = [];
  });
  expect(screen.getByRole("region", { name: "要対応 1件" })).toContainElement(ticket(8));
  expect(screen.queryByRole("region", { name: /^完了 / })).toBeNull();
  expect(ticket(8)).toHaveTextContent("未送信 1件");
  await user.click(ticket(8));
  const issue = within(await screen.findByRole("region", { name: "指示の送信を確認" }));
  expect(issue.getByText("注文の集計から予約を除いてください")).toBeVisible();
  expect(issue.queryByRole("button", { name: "未送信の文を使う" })).toBeNull();
  await user.click(issue.getByRole("button", { name: "確認済みにする" }));
  expect(client.calls.filter(c => c.method === "acknowledgeDeliveryIssue").map(c => c.args)).toEqual([[8, 51]]);
  expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
  expect(screen.getByRole("region", { name: "完了 1件" })).toContainElement(ticket(8));
  expect(ticket(8)).toHaveAttribute("aria-current", "true");
  await user.keyboard("{Escape}");
  expect(ticket(8)).toHaveFocus();
  expect(ticket(8)).not.toHaveTextContent("未送信");
});

it("却下理由は文の再利用から除外し、通常の未送信を選ぶと送信せず入力に移る", async () => {
  const { user, client } = await setup(13, (_, missed) => {
    missed.push({ ...missed[0], id: 52, isApprovalFeedback: true, text: "公開前に内容を確認します" });
  });
  await user.click(ticket(13));
  const issues = within(await screen.findByRole("region", { name: "指示の送信を確認" }));
  const reason = issues.getByText("公開前に内容を確認します").closest("article")!;
  expect(reason).toHaveTextContent("却下済み · 理由は未送信");
  expect(within(reason).queryByRole("button", { name: "未送信の文を使う" })).toBeNull();
  await user.click(issues.getByRole("button", { name: "未送信の文を使う" }));
  const input = screen.getByRole("textbox", { name: "担当へのメッセージ" });
  expect(input).toHaveFocus();
  expect(input).toHaveValue("注文の集計から予約を除いてください");
  await user.keyboard("。");
  expect(input).toHaveValue("注文の集計から予約を除いてください。");
  const original = issues.getByText("注文の集計から予約を除いてください");
  expect(original).not.toBeVisible();
  expect(reason).toBeVisible();
  await user.click(issues.getByText("元の指示"));
  expect(original).toBeVisible();
  expect(input).toHaveValue("注文の集計から予約を除いてください。");
  await user.clear(input);
  expect(issues.queryByText("元の指示")).toBeNull();
  expect(issues.getByText("注文の集計から予約を除いてください")).toBeVisible();
  expect(client.calls.filter(c => ["messageTask", "acknowledgeDeliveryIssue"].includes(c.method))).toHaveLength(0);
});

it("上下キーで承認、未送信、質問、ブロックの順に移動し、Enterで選んだ仕事に戻れる", async () => {
  const { user, client } = await setup(13);
  expect(screen.getByRole("region", { name: "要対応 3件" })).toContainElement(ticket(13));
  ticket(12).focus();
  for (const id of [13, 9, 15]) {
    await user.keyboard("{ArrowDown}");
    expect(ticket(id)).toHaveFocus();
  }
  await user.keyboard("{ArrowUp}{ArrowUp}{Enter}");
  expect(screen.getByRole("dialog", { name: /^#13 / })).toBeVisible();
  await user.keyboard("{Escape}");
  expect(ticket(13)).toHaveFocus();
  expect(client.calls.filter(c => c.method === "moveTask")).toHaveLength(0);
});

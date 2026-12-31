import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import { numberedChoice } from "./decisionChoice";
import FullApp from "./FullApp";

afterEach(cleanup);

const choices = [
  { label: "分けて発送", consequence: "入荷した本から発送", recommended: true },
  { label: "まとめて発送", consequence: "全冊入荷後に発送", recommended: false },
];
const question = "一部の書籍が未入荷です。どう発送しますか？";

it("番号を明記した回答を当時の並びに照合し、推奨や現在の候補で決めない", () => {
  expect(numberedChoice("1番", choices)).toBe(0);
  expect(numberedChoice("２番でお願いします。", choices)).toBe(1);
  expect(numberedChoice(" ２番目にしてください！ ", choices)).toBe(1);
  expect(numberedChoice("2番", [])).toBeUndefined();
  expect(numberedChoice("2番", [choices[0], { ...choices[1], label: " " }])).toBeUndefined();
});

it("数量、範囲外、複数回答、訂正や否定、独自の採番に表示順を当てはめない", () => {
  for (const text of ["2", "2冊", "0番", "3番", "12番", "02番", "1番か2番", "1番ではなく2番",
    "2番？", "２番でお願いします。\nやはり１番", "2番以外", "まとめて発送"]) {
    expect(numberedChoice(text, choices), text).toBeUndefined();
  }
  for (const label of ["２番　分けて発送", "2. 分けて発送", "②分けて発送"]) {
    expect(numberedChoice("2番", [{ ...choices[0], label }, choices[1]]), label).toBeUndefined();
  }
});

async function stopped(answer: string) {
  const state = demoSnapshot();
  const task = state.tasks.find(t => t.id === 13)!;
  state.approvals = [];
  state.settings.autopilot = false;
  task.status = "needs_you";
  task.needs = "実行役の利用制限で止まりました。時間をおいて再開してください。";
  task.latestDecision = { answerId: 35, at: task.updatedAt, answer, question,
    previousReport: { choices, evidence: "注文は2冊", nextStep: null } };
  const client = createMockClient(state, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: /^#13 / }));
  const record = await screen.findByRole("group", { name: "直近の回答と受信状況" });
  return { user, record, client };
}

it("原文の横に選択した発送方法を示し、展開中は当時の選択肢の中に一度だけ示す", async () => {
  const answer = "2番でお願いします。";
  const { user, record, client } = await stopped(answer);
  const view = within(record);
  expect(view.getByText(question)).toBeVisible();
  expect(view.getByText(answer)).toBeVisible();
  expect(view.getByText(/受信未確認/)).toBeVisible();
  expect(record.querySelector(".decision-match")).toHaveTextContent("まとめて発送");
  const summary = view.getByText("回答時の選択肢");
  await user.click(summary);
  expect(view.getByText("まとめて発送")).toBeVisible();
  expect(view.getAllByRole("listitem")[1]).toHaveAttribute("data-selected");
  expect(view.getAllByRole("listitem")[1]).toHaveTextContent("全冊入荷後に発送");
  expect(record.querySelector(".decision-match")).toBeNull();
  expect(view.getByText(answer)).toBeVisible();
  await user.click(summary);
  expect(record.querySelector(".decision-match")).toHaveTextContent("まとめて発送");
  expect(client.calls.some(c => c.method === "messageTask" || c.method === "scheduleResumeOnce")).toBe(false);
  const { tasks } = await client.getSnapshot();
  const task = tasks.find(t => t.id === 13)!;
  task.status = "running";
  task.needs = null;
  task.brief = { choices: [...choices].reverse(), reportedAt: task.updatedAt, evidence: null, nextStep: null };
  act(() => client.emit("tasks-changed", tasks));
  const resumed = await screen.findByRole("group", { name: "直近の回答と受信状況" });
  expect(resumed.querySelector(".decision-match")).toHaveTextContent("まとめて発送");
});

it("条件付きの回答には自動で選択を付けず、当時の判断材料を読める", async () => {
  const answer = "2番でお願いします。ただし週末なら1番で。";
  const { user, record } = await stopped(answer);
  expect(within(record).getByText(answer)).toBeVisible();
  expect(record.querySelector(".decision-match")).toBeNull();
  await user.click(within(record).getByText("回答時の選択肢"));
  expect(record.querySelector("li[data-selected]")).toBeNull();
  expect(within(record).getByText("注文は2冊")).toBeVisible();
});

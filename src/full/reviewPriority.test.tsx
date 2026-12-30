import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoChecks, demoFactoryTasks, demoSnapshot } from "../api/mockClient";
import PhaseView from "./PhaseView";
import PrView from "./PrView";

afterEach(cleanup);

function fixture() {
  const snapshot = demoSnapshot();
  snapshot.tasks.push(...demoFactoryTasks());
  return { snapshot, checks: demoChecks(), client: createMockClient(snapshot), onOpenTask: vi.fn(), onConsult: vi.fn() };
}

it("レビューが待つ修正担当の質問から、その修正のチケットを開く", () => {
  const props = fixture();
  const fix = props.snapshot.tasks.find((t) => t.id === 41)!;
  fix.status = "needs_you";
  fix.needs = "既存の API も残しますか？";
  render(<PrView {...props} />);
  const detail = within(screen.getByRole("region", { name: "api#118 のレビュー結果" }));
  expect(detail.getByText(fix.needs)).toBeVisible();
  expect(detail.queryByRole("button", { name: "修正 #41" })).toBeNull();
  fireEvent.click(detail.getByRole("button", { name: "修正の相談を開く" }));
  expect(props.onOpenTask).toHaveBeenCalledWith(41);
});

it("Belph が判断中の PR より承認待ちを先に出し、開発の承認を PR に流用しない", () => {
  const props = fixture();
  const { snapshot } = props;
  const gate = snapshot.tasks.find((t) => t.id === 35)!;
  snapshot.engine.agents.test = "推進役";
  snapshot.engine.assessing = { test: { [gate.id]: gate.updatedAt } };
  snapshot.approvals.push({ ...snapshot.approvals[0], id: "pr", taskId: 41, summary: "修正を送信" });
  render(<PrView {...props} />);
  expect(screen.getByText("修正を送信")).toBeVisible();
  expect(screen.getByRole("button", { name: "api#110 のレビュー結果を見る" })).toHaveTextContent("Belph が対応中");
  expect(screen.getByRole("button", { name: "app#482 のレビュー結果を見る" })).toHaveTextContent("レビュー待ち");
  fireEvent.click(screen.getByRole("button", { name: "承認内容を確認" }));
  expect(props.onOpenTask).toHaveBeenCalledWith(41);
});

it("前の push の指摘は一覧に出さず、現在の結果がない間は空のチェックリストを並べない", () => {
  const props = fixture();
  props.checks.checks.find((c) => c.taskId === 34)!.status = "ng";
  render(<PrView {...props} />);
  expect(screen.queryByRole("button", { name: /^api#122 .*要修正$/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "api#122 のレビュー結果を見る" }));
  const previous = screen.getByText("前の push の結果を見る");
  expect(previous.closest("details")).not.toHaveAttribute("open");
  fireEvent.click(previous);
  expect(previous.closest("details")).toHaveAttribute("open");
  fireEvent.click(screen.getByRole("button", { name: "app#482 のレビュー結果を見る" }));
  expect(within(screen.getByRole("region", { name: "app#482 のレビュー結果" })).queryByRole("list")).toBeNull();
});

it("開発では承認操作を先頭にし、推進役が対応中の仕事に判断を求めない", () => {
  const props = fixture();
  const { snapshot } = props;
  const task = snapshot.tasks.find((t) => t.id === 9)!;
  snapshot.engine.agents.test = "推進役";
  snapshot.engine.assessing = { test: { [task.id]: task.updatedAt } };
  render(<PhaseView {...props} />);
  expect(screen.getByRole("list", { name: "進行中の仕事" }).firstElementChild).toHaveTextContent(snapshot.approvals[0].summary);
  expect(screen.queryByRole("button", { name: "回答する #9" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "操作を確認 #12" }));
  expect(props.onOpenTask).toHaveBeenCalledWith(12);
});

it("段階未決定でも、承認依頼は古い順にまとめて表示し、回答が必要な仕事を自走中の仕事より先に出す", () => {
  const props = fixture();
  const { snapshot } = props;
  const task = snapshot.tasks.find((t) => t.id === 13)!;
  Object.assign(task, { plan: null, status: "needs_you", needs: "今回はどこまで調べますか？" });
  snapshot.approvals.push(
    { ...snapshot.approvals[0], taskId: 13, id: "second", summary: "次の操作" },
    { ...snapshot.approvals[0], taskId: 13, id: "first", summary: "先の操作", createdAt: "2020-01-01T00:00:00Z" },
  );
  render(<PhaseView {...props} />);
  const rows = screen.getByRole("list", { name: "進行中の仕事" }).children;
  const first = within(rows[0] as HTMLElement).getByRole("button", { name: /#13 .* の承認依頼を確認/ });
  expect(first).toHaveTextContent("承認待ち 2件");
  expect(first).toHaveTextContent("先の操作");
  expect(first).toHaveTextContent("操作を確認");
  expect(first).not.toHaveTextContent("今回はどこまで");
  expect(screen.queryByText("次の操作")).toBeNull();
  expect(rows[1]).toHaveTextContent("#12");
  expect(within(rows[2] as HTMLElement).getByRole("button", { name: "回答する #9" })).toHaveTextContent(/^回答する$/);
  fireEvent.click(first);
  expect(props.onOpenTask).toHaveBeenCalledWith(13);
});

it.each([
  ["計画役が決めずに終わりました。", "段階を決める", "計画役が段階を決められませんでした"],
  ["デザインを含めますか？\n\nアシスタントに答えを伝えると、計画役が再開します。", "回答する", "デザインを含めますか？"],
])("段階未決定でも必要な操作を先に示す · %s", (reason, action, question) => {
  const props = fixture();
  const { snapshot } = props;
  snapshot.approvals = [];
  const t = snapshot.tasks.find((t) => t.id === 9)!;
  Object.assign(t, { plan: null, sessionId: null, needs: "踏む段階が決まっていません: " + reason });
  render(<PhaseView {...props} />);
  const rows = screen.getByRole("list", { name: "進行中の仕事" });
  const first = within(rows.firstElementChild as HTMLElement).getByRole("button", { name: /^#9 .*（要対応）の詳細を開く/ });
  expect(first).toHaveTextContent(action);
  expect(first).toHaveTextContent(question);
  expect(first).not.toHaveTextContent("アシスタントに答え");
  expect(first).not.toHaveTextContent(action === "回答する" ? "段階を決める" : "回答する");
  fireEvent.click(first);
  expect(props.onOpenTask).toHaveBeenCalledWith(9);
});

it("計画役からの質問を推進役が処理中なら、過去の質問をユーザーに尋ね直さない", () => {
  const props = fixture();
  const { snapshot } = props;
  const t = snapshot.tasks.find((task) => task.id === 9)!;
  Object.assign(t, { plan: null, sessionId: null, needs: "踏む段階が決まっていません: デザインを含めますか？" });
  snapshot.engine.agents.test = "推進役";
  snapshot.engine.assessing = { test: { [t.id]: t.updatedAt } };
  render(<PhaseView {...props} />);
  const ongoing = screen.getByRole("button", { name: /^#9 .*（Belph が対応中）の詳細を開く/ });
  expect(ongoing).toHaveTextContent("推進役が次の手を検討中");
  expect(ongoing).not.toHaveTextContent(/デザインを含めますか|回答する|段階を決める/);
});

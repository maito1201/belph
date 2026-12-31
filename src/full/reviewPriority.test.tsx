import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoChecks, demoFactoryTasks, demoSnapshot } from "../api/mockClient";
import PhaseView from "./PhaseView";
import PrView from "./PrView";
import { PR_CLOSED } from "./dev";

afterEach(cleanup);

function fixture() {
  const snapshot = demoSnapshot();
  snapshot.tasks.push(...demoFactoryTasks());
  return { snapshot, checks: demoChecks(), client: createMockClient(snapshot), onOpenTask: vi.fn(), onConsult: vi.fn() };
}

it("PR は人が決めることと不具合を先に示し、通過項目はまとめて1回で開ける", () => {
  const props = fixture();
  render(<PrView {...props} />);
  const region = screen.getByRole("region", { name: "api#110 のレビュー結果" });
  const detail = within(region);
  const findings = region.querySelectorAll(".prv-items > .prv-item");
  expect(findings[0]).toHaveTextContent("強制アップデートの時期は人が決める");
  expect(findings[1]).toHaveTextContent("空で返すと落ちる");
  expect(detail.getByText(/3回直しても/)).not.toBeVisible();
  expect(detail.getByText("完了条件を満たす")).not.toBeVisible();
  fireEvent.click(detail.getByText("条件を満たした 3 項目"));
  expect(detail.getByText("完了条件を満たす")).toBeVisible();
  expect(detail.getByText(/CI 13件 success/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "api#120 のレビュー結果を見る" }));
  expect(screen.getByText(/本番の Remote Config/)).toBeVisible();
  expect(screen.getByText(/CI 13件 success/)).not.toBeVisible();
});

it("マージ前の確認事項から対象の PR だけを開き、判定・相談・同じリンクは増やさない", async () => {
  const props = fixture();
  render(<PrView {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "api#120 のレビュー結果を見る" }));
  const detail = within(screen.getByRole("region", { name: "api#120 のレビュー結果" }));
  expect(detail.getByText(/本番の Remote Config/)).toBeVisible();
  expect(detail.queryByRole("button", { name: "api#120" })).toBeNull();
  const external = vi.spyOn(window, "open").mockReturnValue(null);
  try {
    await act(async () => { fireEvent.click(detail.getByRole("button", { name: "PR を開く" })); });
  } finally {
    external.mockRestore();
  }
  expect(props.client.calls).toEqual([{ method: "openUrl", args: ["https://github.com/example/api/pull/120"] }]);
  expect(props.onConsult).not.toHaveBeenCalled();
  expect(props.onOpenTask).not.toHaveBeenCalled();
  fireEvent.click(detail.getByRole("button", { name: "レビュー #31" }));
  expect(props.onOpenTask).toHaveBeenCalledWith(31);
});

it("終了した PR に過去の確認を要求せず、必要なときだけ以前の根拠を読める", () => {
  const props = fixture();
  props.snapshot.tasks.find(t => t.id === 31)!.result = PR_CLOSED;
  render(<PrView {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "api#120 のレビュー結果を見る" }));
  expect(screen.queryByRole("button", { name: "PR を開く" })).toBeNull();
  expect(screen.getByText("この PR はマージまたはクローズされました")).toBeVisible();
  expect(screen.getByText(/本番の Remote Config/)).not.toBeVisible();
  fireEvent.click(screen.getByText("終了前のレビュー結果を見る"));
  expect(screen.getByText(/本番の Remote Config/)).toBeVisible();
});

it.each(["別PR", "別head", "head未記録", "結果の再取得中", "古い判定"] as const)("マージ前の確認事項を現行のものとして表示しない · %s", (cause) => {
  const props = fixture();
  const gate = props.checks.gates.find(g => g.taskId === 31)!;
  if (cause === "別PR") gate.prUrl = "https://github.com/example/api/pull/118";
  if (cause === "別head") gate.head = "aaa2222";
  if (cause === "head未記録") props.checks.checks.find(c => c.taskId === 31 && c.status === "human")!.head = null;
  if (cause === "結果の再取得中") gate.checkId = null;
  if (cause === "古い判定") props.checks.checks.find(c => c.taskId === 31 && c.status === "human")!.stale = true;
  render(<PrView {...props} />);
  const row = screen.getByRole("button", { name: "api#120 のレビュー結果を見る" });
  expect(row).toHaveTextContent("レビュー完了");
  expect(row).not.toHaveTextContent("マージ可");
  fireEvent.click(row);
  expect(screen.queryByRole("button", { name: "PR を開く" })).toBeNull();
  expect(screen.queryByRole("button", { name: /api#120 .*要確認$/ })).toBeNull();
  if (cause === "古い判定") expect(screen.getByText(/本番の Remote Config/)).not.toBeVisible();
  else expect(screen.queryByText(/本番の Remote Config/)).toBeNull();
});

it("個別の依頼は回数と指摘があっても初期表示から隠さない", () => {
  const props = fixture();
  const gate = props.snapshot.tasks.find(t => t.id === 35)!;
  gate.needs = "3回直してもレビューが通りません。旧版への提供を一旦止めてよいですか？";
  render(<PrView {...props} />);
  expect(screen.getByText(gate.needs)).toBeVisible();
});

it("開発で失敗の根拠と承認操作は展開後も同じ場所に1件だけ残る", () => {
  const props = fixture();
  render(<PhaseView {...props} />);
  const evidence = screen.getByText(/e2e \(chromium\) が 1件 fail/);
  const action = screen.getByRole("button", { name: "操作を確認 #12" });
  const qa = screen.getByRole("button", { name: /^#12 QA:/ });
  fireEvent.click(screen.getByRole("button", { name: /^#12 .*の受け入れ要件を見る/ }));
  expect(qa).toHaveAttribute("aria-expanded", "true");
  expect(screen.getByText(/e2e \(chromium\) が 1件 fail/)).toBe(evidence);
  expect(screen.getByRole("button", { name: "操作を確認 #12" })).toBe(action);
  expect(screen.queryByRole("button", { name: "タスク #12" })).toBeNull();
  fireEvent.click(action);
  expect(props.onOpenTask).toHaveBeenCalledWith(12);
  fireEvent.click(qa);
  expect(qa).toHaveAttribute("aria-expanded", "false");
  expect(screen.queryByRole("region", { name: "#12 の受け入れ要件" })).toBeNull();
});

it("詳細を開いた後の開発一覧は選択元と仕事の切り替えだけを残す", () => {
  const props = fixture();
  const { rerender } = render(<PhaseView {...props} />);
  fireEvent.click(screen.getByRole("button", { name: /^#12 QA:/ }));
  rerender(<PhaseView {...props} selectedId={12} />);
  expect(screen.getByRole("button", { current: true })).toHaveTextContent("#12");
  expect(screen.queryByRole("button", { name: "操作を確認 #12" })).toBeNull();
  expect(screen.queryByRole("region", { name: "#12 の受け入れ要件" })).toBeNull();
  expect(screen.queryByRole("list", { name: "#12 が踏む段階" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /依存ライブラリの更新/ }));
  expect(props.onOpenTask).toHaveBeenCalledWith(9);
});

it("相談中は同じ相談ボタンを隠し、レビューの詳細を開いたら左に同じ指摘を残さない", () => {
  const props = fixture();
  const { rerender } = render(<PrView {...props} consultId={35} />);
  expect(screen.queryByRole("button", { name: "対応方針を相談" })).toBeNull();
  expect(screen.getByText(/空で返すと落ちる/)).toBeVisible();
  rerender(<PrView {...props} selectedId={35} />);
  expect(screen.queryByText(/空で返すと落ちる/)).toBeNull();
  expect(screen.getByRole("button", { current: true })).toHaveTextContent("api#110");
  fireEvent.click(screen.getByRole("button", { name: /api#120/ }));
  expect(props.onOpenTask).toHaveBeenCalledWith(31);
});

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

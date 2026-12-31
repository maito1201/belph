import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import type { AutomationRun, Workflow } from "../api/types";
import AutomationView from "./AutomationView";

afterEach(cleanup);

const at = "2026-01-05T10:00:00Z";
const work: AutomationRun = {
  id: 1, taskId: 3, source: "work", state: "running", functions: ["", "execute"],
  startedAt: at, lastAt: at, endedAt: null, repeats: 1, result: "",
  steps: [{ node: "worker", name: "実行役", from: null, fromPort: "", port: "", count: 1, items: ["#3 送料の計算"], result: "", acted: true }],
  acts: [{ at, text: "送料のテストを実行" }],
};

function setup(...runs: AutomationRun[]) {
  const snapshot = demoSnapshot();
  const client = createMockClient(snapshot, "full");
  client.runs.push(...runs);
  render(<AutomationView client={client} snapshot={snapshot} checks={null} onOpenDev={() => {}} />);
  return { client, user: userEvent.setup() };
}

const log = () => within(screen.getByRole("region", { name: /の実行ログ$/ }));
const panel = () => screen.queryByRole("complementary", { name: "ノードの設定" });

describe("入口の未接続と実行記録の区別", () => {
  it("新しい条件の入口から同じ階層の出口を選び、設定を閉じずに接続を確認して保存できる", async () => {
    const { user, client } = setup();
    await user.click(screen.getByRole("button", { name: "ノードを追加" }));
    await user.click(screen.getByRole("menuitem", { name: "条件" }));
    const inspector = within(panel()!);
    await user.type(inspector.getByRole("textbox", { name: "名前" }), "予約がある注文");
    const inlet = inspector.getByRole("region", { name: "入口" });
    expect(inlet).toHaveTextContent("入口が未接続");
    const source = within(inlet).getByRole("combobox", { name: "接続元" });
    const choices = within(source).getAllByRole("option").map(o => o.textContent);
    expect(choices).toContain("収集 · GitHub の変化");
    expect(choices).toContain("収集 · 変化が無かった");
    expect(choices.join(" ")).not.toMatch(/予約がある注文|収集役/);
    await user.selectOptions(source, "収集 · GitHub の変化");
    expect(inlet).toHaveFocus();
    expect(inlet).toHaveTextContent("← 収集 · GitHub の変化");
    expect(inlet).not.toHaveTextContent("未接続");
    expect(inspector.queryByRole("combobox", { name: "接続元" })).toBeNull();
    expect(inspector.getByRole("textbox", { name: "名前" })).toHaveValue("予約がある注文");
    expect(client.calls.some(c => c.method === "saveWorkflow")).toBe(false);
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = client.calls.find(c => c.method === "saveWorkflow")!.args as [Workflow];
    expect(saved.edges.filter(e => e.to === "filter_1")).toEqual([
      { from: "collect", port: "c_changes", to: "filter_1", toPort: "in" },
    ]);
  });

  it("入口に合図を受け取れない工程では、定期の合図を接続元に出さない", async () => {
    const { user } = setup();
    await user.click(screen.getByRole("button", { name: "ノードを追加" }));
    await user.click(screen.getByRole("menuitem", { name: "遂行の条件" }));
    const source = within(panel()!).getByRole("combobox", { name: "接続元" });
    expect(within(source).queryByRole("option", { name: "5分ごと" })).toBeNull();
    expect(within(source).getByRole("option", { name: "収集 · GitHub の変化" })).toBeInTheDocument();
  });

  it("きっかけの最終実行と空のログを区別し、実行が届いたら未記録の表示を消す", async () => {
    const { user, client } = setup();
    await user.click(screen.getByRole("button", { name: "きっかけ 5分ごと" }));
    expect(panel()).toHaveTextContent(/最終実行 .*\d\d:\d\d/);
    expect(panel()).not.toHaveTextContent("未接続");
    expect(log().getByText("この階層に実行の記録はありません")).toBeVisible();
    act(() => client.emit("automation-run", { run: work, removed: null }));
    expect(log().queryByText("この階層に実行の記録はありません")).toBeNull();
    expect(log().getByRole("status")).toHaveTextContent("1件が実行中");
    expect(log().getByRole("button", { name: /#3 送料の計算/ })).toBeVisible();
  });
});

describe("図と実行ログの選択", () => {
  it("工程の仕事からその記録を開き、エラーになっても最後の操作と原因を一度ずつ示す", async () => {
    const { user, client } = setup(work);
    await user.click(await screen.findByRole("button", { name: "遂行の実行ログを開く #3 実行中" }));
    expect(log().getByRole("button", { name: /#3 送料の計算/ })).toHaveAttribute("aria-expanded", "true");
    expect(log().getAllByText("送料のテストを実行")).toHaveLength(1);
    act(() => client.emit("automation-run", { run: { ...work, state: "error", result: "送料のテストが失敗", endedAt: at }, removed: null }));
    expect(screen.getByRole("button", { name: "ファンクション 遂行" })).toHaveAttribute("data-state", "error");
    expect(log().getAllByText("送料のテストが失敗")).toHaveLength(1);
    await user.click(log().getByRole("button", { name: "中のログを見る" }));
    expect(log().getByRole("button", { name: /#3 送料の計算/ })).toHaveAttribute("aria-expanded", "true");
    expect(document.querySelector(".wf-node.on-trace[data-state=error]")).toHaveAttribute("data-node-id", "worker");
  });

  it("設定とログを同時に選ばず、別の行へのマウス移動で調査中の箇所を変えない", async () => {
    const other: AutomationRun = {
      ...work, id: 2, taskId: null, source: "agent", functions: ["", "collect"], state: "done", endedAt: at,
      steps: [{ ...work.steps[0], node: "collector", name: "収集役", items: [] }], result: "依頼を収集", acts: [],
    };
    const { user } = setup(work, other);
    const schedule = screen.getByRole("button", { name: "きっかけ 5分ごと" });
    await user.click(schedule);
    expect(panel()).toBeVisible();
    await user.click(await log().findByRole("button", { name: /#3 送料の計算/ }));
    expect(panel()).toBeNull();
    await user.hover(log().getByRole("button", { name: /依頼を収集/ }));
    expect(screen.getByRole("button", { name: "ファンクション 遂行" })).toHaveClass("on-trace");
    expect(screen.getByRole("button", { name: "ファンクション 収集" })).not.toHaveClass("on-trace");
    await user.click(schedule);
    expect(panel()).toBeVisible();
    expect(log().getByRole("button", { name: /#3 送料の計算/ })).toHaveAttribute("aria-expanded", "false");
  });
});

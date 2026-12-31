import { describe, expect, it } from "vitest";
import fixture from "../api/workflowFixture.json";
import type { AutomationRun, KindSpec, RunStep, Workflow } from "../api/types";
import { formatElapsed, lineOf, nodeAt, playbackOf, runsOf, stopsOf, wiresBetween } from "./runs";

const wf = fixture.defaultWorkflow as unknown as Workflow;
const specs = new Map((fixture.catalog.kinds as unknown as KindSpec[]).map((k) => [k.kind, k]));

const step = (node: string, from: string | null, fromPort: string, rest: Partial<RunStep> = {}): RunStep => ({
  node,
  name: wf.nodes.find((n) => n.id === node)!.title,
  from,
  fromPort,
  port: from ? "in" : "",
  count: 1,
  items: [],
  result: "",
  acted: false,
  ...rest,
});
const run = (over: Partial<AutomationRun> = {}): AutomationRun => ({
  id: 1,
  source: "flow",
  state: "done",
  startedAt: "2026-01-05T10:00:00Z",
  lastAt: "2026-01-05T10:00:00Z",
  endedAt: "2026-01-05T10:00:02Z",
  repeats: 1,
  taskId: null,
  functions: ["", "collect"],
  steps: [
    step("every_5min", null, ""),
    step("github", "every_5min", "out", { result: "変化 1件", items: ["注文の Issue"], acted: true }),
    step("new_work", "github", "out", { result: "はい" }),
    step("collector", "new_work", "yes", { result: "1件を渡した", items: ["注文の Issue"], acted: true }),
  ],
  acts: [],
  result: "",
  ...over,
});

describe("runsOf", () => {
  it("新しい記録が増えても、開いた実行の記録を通った階層に残す", () => {
    const many = Array.from({ length: 35 }, (_, i) => run({ id: i + 1 }));
    const showing = runsOf(many, "", 1);
    expect(showing).toHaveLength(30);
    expect(showing[0].id).toBe(35);
    expect(showing[29].id).toBe(1);
    expect(runsOf(many, "execute", 1)).toEqual([]);
    expect(runsOf(many, "", null).map((r) => r.id)).not.toContain(1);
  });

  it("途中で止まった実行は最後の対象と理由を保ち、成功を示す語を補わない", () => {
    const aborted = run({ state: "stopped", result: "応答待ちで中断" });
    expect(lineOf(aborted, aborted.steps)).toMatchObject({ text: "応答待ちで中断", items: ["注文の Issue"] });
    expect(lineOf({ ...aborted, source: "work", result: "" }, aborted.steps).text).toBe("中断");
    expect(lineOf({ ...aborted, source: "agent", state: "error", result: "" }, aborted.steps).text).toBe("エラー");
  });

  it("その階層を通った記録だけを、実行中を先頭に、新しい順で30件まで出す", () => {
    const many = Array.from({ length: 40 }, (_, i) => run({ id: i + 1, lastAt: new Date(Date.UTC(2026, 0, 5, 10, i)).toISOString() }));
    const list = runsOf([...many, run({ id: 100, state: "running", endedAt: null, lastAt: "2026-01-05T09:00:00Z" }), run({ id: 101, functions: ["", "execute"], lastAt: "2026-01-06T00:00:00Z" })], "collect");
    expect(list).toHaveLength(30);
    expect(list.slice(0, 3).map((r) => r.id)).toEqual([100, 40, 39]);
    expect(list.map((r) => r.id)).not.toContain(101);
  });
});

describe("階層への読み替え", () => {
  it("外の階層では、中の部品はファンクション1つにまとまる", () => {
    expect(nodeAt(wf, "github", "")?.id).toBe("collect");
    expect(nodeAt(wf, "github", "collect")?.id).toBe("github");
    expect(nodeAt(wf, "github", "execute")).toBeNull();
    expect(stopsOf(run(), wf, specs, "").map((s) => [s.id, s.steps.length])).toEqual([["every_5min", 1], ["collect", 3]]);
    expect(stopsOf(run(), wf, specs, "collect").map((s) => s.id)).toEqual(["github", "new_work", "collector"]);
  });

  it("ファンクションの入口・出口をまたぐ線を、つながりの順に返す", () => {
    expect(wiresBetween(wf, "every_5min", "out", "github", "in")?.map((e) => [e.from, e.to])).toEqual([["every_5min", "collect"], ["c_tick", "github"]]);
    expect(wiresBetween(wf, "every_5min", "out", "collector", "in")).toBeNull();
  });
});

describe("playbackOf", () => {
  it("見えている階層の線だけを、通った順に走らせる", () => {
    const top = playbackOf(run(), wf, specs, "");
    expect(top.wires.map((w) => [w.edge.from, w.edge.to])).toEqual([["every_5min", "collect"]]);
    expect(top.nodes.map((n) => n.id)).toEqual(["every_5min", "collect"]);
    const inside = playbackOf(run(), wf, specs, "collect");
    expect(inside.wires.map((w) => [w.edge.from, w.edge.to])).toEqual([["c_tick", "github"], ["github", "new_work"], ["new_work", "collector"]]);
    // 前の光が着いてから、次の光が出る
    inside.wires.slice(1).forEach((w, i) => expect(w.at).toBeGreaterThanOrEqual(inside.wires[i].at + inside.wires[i].dur));
  });

  it("もう走らせた部品までの光は、二重に走らせない", () => {
    expect(playbackOf(run(), wf, specs, "collect", 2).wires.map((w) => w.edge.to)).toEqual(["new_work", "collector"]);
    expect(playbackOf(run(), wf, specs, "", 4).nodes).toEqual([]);
  });
});

describe("ログの文", () => {
  it("何かを動かした最後の部品を結果にする。何も起きなければ「変わりなし」、AI は今していることか結果", () => {
    expect(lineOf(run(), run().steps)).toMatchObject({ title: "5分ごと", text: "収集役: 1件を渡した", items: ["注文の Issue"] });
    expect(lineOf(run({ state: "quiet" }), run().steps).text).toBe("変わりなし");
    expect(lineOf(run({ state: "error", result: "gh が見つかりません" }), run().steps).text).toBe("gh が見つかりません");
    const ai = run({ source: "work", state: "running", steps: [step("worker", null, "", { items: ["#3 送料の計算"] })] });
    expect(lineOf(ai, ai.steps)).toMatchObject({ title: "#3 送料の計算", text: "考えている" });
    expect(lineOf({ ...ai, acts: [{ at: "2026-01-05T10:00:01Z", text: "pnpm test" }] }, ai.steps).text).toBe("pnpm test");
  });

  it("長さは、読める単位にする", () => {
    expect([400, 9_000, 65_000, 3_720_000].map(formatElapsed)).toEqual(["1秒未満", "9秒", "1分05秒", "1時間02分"]);
  });
});

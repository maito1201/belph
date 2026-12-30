import { describe, expect, it } from "vitest";
import type { Catalog, Workflow } from "../api/types";
import fixture from "../api/workflowFixture.json";
import { bezierLength, childrenOf, curve, curveLength, flatten, fromEvent, heightOf, inflows, inPoint, inPorts, isStructure, linkProblem, NODE_W, outPoint, outPorts, parentOf, portY, sources, targets, watchSchedule, wireEnds, wireFlow } from "./workflowGraph";

const catalog = fixture.catalog as unknown as Catalog;
const wf = fixture.defaultWorkflow as unknown as Workflow;
const specs = new Map(catalog.kinds.map((s) => [s.kind, s]));
const node = (id: string) => wf.nodes.find((n) => n.id === id)!;
const edge = (from: string, port: string, to: string, toPort = "in") => ({ from, port, to, toPort });

it("定期実行から有効な監視経路に届かない時は監視中として扱わない", () => {
  const graph = structuredClone(wf);
  expect(watchSchedule(graph)).toBeUndefined();
  graph.nodes.find((n) => n.id === "collect")!.enabled = false;
  expect(watchSchedule(graph)).toContain("定期監視なし");
  graph.nodes.find((n) => n.id === "blocked")!.config.refresh_watches = true;
  expect(watchSchedule(graph)).toBeUndefined();
  graph.nodes.find((n) => n.id === "every_5min")!.enabled = false;
  expect(watchSchedule(graph)).toContain("定期監視なし");
});

describe("階層の図を平らに展開する（workflow.rs の flatten と同じ）", () => {
  const flat = flatten(wf);
  const next = (from: string, port: string) => flat.edges.filter((e) => e.from === from && e.port === port).map((e) => `${e.to}.${e.toPort}`);

  it("働く部品だけが残り、入口・出口を通る線は働く部品どうしの線になる", () => {
    expect(flat.nodes.some((n) => isStructure(n.kind))).toBe(false);
    expect(flat.nodes).toHaveLength(wf.nodes.filter((n) => !isStructure(n.kind)).length);
    expect(next("every_5min", "out")).toEqual(["github.in", "blocked.in"]);
    expect(next("github", "out")).toEqual(["pushed.in", "closed.in", "task_change.in", "quiet.reset", "new_work.in"]);
    expect(next("fixable", "yes")).toEqual(["fix_it.in"]);
    expect(next("ai_task", "no")).toEqual(["pushable.in"]);
    // 整理が決めたチケットは、どれも遂行の条件を通って1つの実行役へ行く
    expect(next("fix_it", "done")).toEqual(["ready.in"]);
    // 新着は、踏む段階が決まっていれば遂行へ、決まっていなければ計画役が決める
    expect(next("startable", "yes")).toEqual(["planned.in"]);
    expect(next("planned", "yes")).toEqual(["ready.in"]);
    expect(next("planned", "no")).toEqual(["planner.in"]);
    // 遂行の中は「遂行の条件 → 開発の段階 → 実行役」
    expect(next("ready", "out")).toEqual(["stages.in"]);
    expect(next("stages", "out")).toEqual(["worker.in"]);
  });

  it("線の先と元を、ファンクションの境を越えてたどる", () => {
    expect(targets(wf, "organize", "o_changes").map((t) => t.id)).toEqual(["pushed", "closed", "task_change", "quiet"]);
    expect(sources(wf, "organize", "o_run").map((s) => s.id)).toEqual(["fix_it", "review", "review_again", "fix", "recheck", "continue_work", "retry_work", "decided", "planned"]);
    expect(sources(wf, "rc_in", "out")).toEqual([{ id: "github", port: "out" }]);
  });

  it("無効なファンクションの中は止まり、そこへ入る線は切れる", () => {
    const off = flatten({ ...wf, nodes: wf.nodes.map((n) => (n.id === "organize" ? { ...n, enabled: false } : n)) });
    expect(off.nodes.find((n) => n.id === "pusher")!.enabled).toBe(false);
    expect(off.nodes.find((n) => n.id === "github")!.enabled).toBe(true);
    expect(off.edges.some((e) => e.from === "github" && e.to === "pushed")).toBe(false);
  });

  it("流れてくる項目の種類は、境を越えて決まる", () => {
    const flows = inflows(flat, specs);
    expect(flows.get("fixable")).toBe("changes");
    expect(flows.get("fix_it")).toBe("changes");
    expect(flows.get("pushable")).toBe("tasks");
    expect(wireFlow(wf, specs, flows, "collect", "c_changes")).toBe("changes");
    expect(wireFlow(wf, specs, flows, "o_patrol", "out")).toBe("tick");
    expect(fromEvent(flat, "needs_fix")).toBe("review_done");
  });
});

describe("ファンクションの入口・出口", () => {
  it("中に置いた入口・出口が、中の図で上にあるものから並ぶ", () => {
    expect(inPorts(wf, node("organize"), specs)).toEqual([
      { id: "o_changes", label: "GitHub の変化" },
      { id: "o_none", label: "変化が無かった" },
      { id: "o_patrol", label: "5分ごとの見回り" },
    ]);
    expect(outPorts(wf, node("organize"), specs).map((p) => p.label)).toEqual(["実行役に作業させるチケット"]);
    expect(inPorts(wf, node("execute"), specs).map((p) => p.label)).toEqual(["実行役に作業させるチケット"]);
    expect(outPorts(wf, node("route_changes"), specs).map((p) => p.label)).toEqual(["実行役に直させる", "推進役に判断させる"]);
  });
});

describe("つなげるか", () => {
  const problem = (...e: Parameters<typeof edge>) => linkProblem(wf, specs, edge(...e));

  it("別のファンクションの中へは直接つなげない", () => {
    expect(problem("github", "out", "pushed")).toMatch(/別のファンクションの中/);
  });

  it("合わない項目・輪は、境の先にある働く部品で確かめる", () => {
    expect(problem("every_5min", "out", "execute", "x_in")).toMatch(/チケットか GitHub の変化を受け取ります/);
    expect(problem("every_5min", "out", "organize", "o_changes")).toMatch(/同じ種類の項目だけ/);
    // 整理の出口から収集の入口へ戻すと、実行役まで行った線が… ではなく GitHub を見る所から輪になる
    expect(problem("organize", "o_run", "collect", "c_tick")).toMatch(/輪になります/);
    expect(problem("collect", "c_changes", "organize", "o_changes")).toBe("すでにつながっています");
    expect(problem("stopped", "st_push", "o_run")).toBeNull();
  });
});

describe("既定の図の配置", () => {
  const levels = [...new Set(wf.nodes.map(parentOf))];

  it.each(levels.map((l) => [l || "最上位", l]))("%s: 線は左から右へ進み、ほかのノードの上を通らない。ノードどうしは離れている", (_, level) => {
    const here = childrenOf(wf, level);
    const at = new Map(here.map((n) => [n.id, n]));
    for (const e of wf.edges) {
      const [a, b] = [at.get(e.from), at.get(e.to)];
      if (!a || !b) continue;
      const p = outPoint(wf, a, e.port, specs);
      const q = inPoint(wf, b, e.toPort, specs);
      expect(q.x - p.x, `${e.from} → ${e.to} の間隔`).toBeGreaterThanOrEqual(80);
      const [x0, y0, x1, y1, x2, y2, x3, y3] = curve(p.x, p.y, q.x, q.y).match(/-?[\d.]+/g)!.map(Number);
      const bez = (t: number, c: number[]) => (1 - t) ** 3 * c[0] + 3 * (1 - t) ** 2 * t * c[1] + 3 * (1 - t) * t * t * c[2] + t ** 3 * c[3];
      const hit = here.filter(
        (n) =>
          n !== a &&
          n !== b &&
          Array.from({ length: 201 }, (_, i) => i / 200).some((t) => {
            const [x, y] = [bez(t, [x0, x1, x2, x3]), bez(t, [y0, y1, y2, y3])];
            return x >= n.x && x <= n.x + NODE_W && y >= n.y - 8 && y <= n.y + heightOf(wf, n, specs) + 8;
          }),
      );
      expect(hit.map((n) => n.id), `${e.from} → ${e.to} が上を通るノード`).toEqual([]);
    }
    for (const a of here) {
      for (const b of here) {
        if (a === b || a.x !== b.x || a.y > b.y) continue;
        expect(b.y - a.y - heightOf(wf, a, specs), `${a.id} と ${b.id} の間`).toBeGreaterThanOrEqual(20);
      }
    }
  });
});

describe("図の座標", () => {
  it("ファンクションは入口・出口の多い方の行数だけ伸び、ほかのノードは同じ高さ", () => {
    expect(heightOf(wf, node("every_5min"), specs)).toBe(96);
    expect(heightOf(wf, node("collect"), specs)).toBe(136);
    expect(heightOf(wf, node("organize"), specs)).toBe(158);
    expect(heightOf(wf, node("execute"), specs)).toBe(114);
  });

  it("点は、ファンクションでは名前の行の高さに、ほかのノードでは等間隔に並ぶ", () => {
    expect([0, 1, 2].map((i) => portY("function", i, 3))).toEqual([95, 117, 139]);
    expect(portY("schedule", 0, 1)).toBe(48);
    expect([0, 1].map((i) => portY("filter", i, 2))).toEqual([32, 64]);
  });

  it("出口の点はノードの右の辺、入口の点は左の辺にある", () => {
    expect(outPoint(wf, node("every_5min"), "out", specs)).toEqual({ x: 224, y: 208 });
    expect(outPoint(wf, node("collect"), "c_none", specs)).toEqual({ x: 520, y: 157 });
    expect(inPoint(wf, node("organize"), "o_none", specs)).toEqual({ x: 608, y: 177 });
    expect(inPoint(wf, node("organize"), "o_patrol", specs)).toEqual({ x: 608, y: 199 });
  });

  it("無い出口・入口は、最初の点の位置になる", () => {
    expect(outPoint(wf, node("collect"), "nowhere", specs)).toEqual({ x: 520, y: 135 });
    expect(inPoint(wf, node("organize"), "nowhere", specs)).toEqual({ x: 608, y: 155 });
  });

  it("線は出口から右へ出て入口へ左から入る。近い2点でも張り出しは 40 を下回らない", () => {
    expect(curve(224, 128, 238, 175)).toBe("M224,128 C264,128 198,175 238,175");
    expect(curve(224, 128, 460, 197)).toBe("M224,128 C342,128 342,197 460,197");
  });

  it("線の長さ: まっすぐな線は両端の距離と同じで、曲がるほど長い", () => {
    expect(curveLength(0, 0, 80, 0)).toBeCloseTo(80, 3);
    expect(bezierLength({ x: 0, y: 0 }, { x: 0, y: 10 }, { x: 0, y: 20 }, { x: 0, y: 30 })).toBeCloseTo(30, 3);
    expect(curveLength(224, 128, 460, 197)).toBeGreaterThan(Math.hypot(236, 69));
    // すぐ右のノードへの線は、右へ張り出して戻るので、両端の距離より長い
    expect(curveLength(446, 175, 460, 175)).toBeGreaterThan(14 * 2);
  });

  it("2つのノードをつなぐ最初の線の両端を返す。線が無い・階層が違う・ノードが無い時は null", () => {
    expect(wireEnds(wf, specs, "every_5min", "collect")).toEqual({ out: { x: 224, y: 208 }, in: { x: 312, y: 135 } });
    expect(wireEnds(wf, specs, "collect", "organize")).toEqual({ out: { x: 520, y: 135 }, in: { x: 608, y: 155 } });
    expect(wireEnds(wf, specs, "collect", "execute")).toBeNull();
    expect(wireEnds(wf, specs, "collect", "nowhere")).toBeNull();
    const crossed = { ...wf, edges: [...wf.edges, edge("every_5min", "out", "pr_loop", "pr_in")] };
    expect(wireEnds(crossed, specs, "every_5min", "pr_loop")).toBeNull();
  });
});

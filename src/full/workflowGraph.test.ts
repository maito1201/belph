import { describe, expect, it } from "vitest";
import type { Catalog, Workflow } from "../api/types";
import fixture from "../api/workflowFixture.json";
import { flatten, fromEvent, inflows, inPorts, isStructure, linkProblem, outPorts, sources, targets, wireFlow } from "./workflowGraph";

const catalog = fixture.catalog as unknown as Catalog;
const wf = fixture.defaultWorkflow as unknown as Workflow;
const specs = new Map(catalog.kinds.map((s) => [s.kind, s]));
const node = (id: string) => wf.nodes.find((n) => n.id === id)!;
const edge = (from: string, port: string, to: string, toPort = "in") => ({ from, port, to, toPort });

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
      { id: "o_patrol", label: "5分ごとの見回り" },
      { id: "o_none", label: "変化が無かった" },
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

import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { demoSnapshot } from "../../api/mockClient";
import type { Snapshot } from "../../api/types";
import ObFlow from "./ObFlow";
import type { ObFlowProps } from "./types";

const base = (): ObFlowProps => ({ snapshot: demoSnapshot(), level: "", selected: null, changed: [], play: "none", rest: false, onToggle: vi.fn(), onRest: vi.fn() });
const show = (over: Partial<ObFlowProps> = {}) => {
  const props = { ...base(), ...over };
  return { props, ...render(<ObFlow {...props} />) };
};
/** ノード1つを書き換えた図 */
const withNode = (s: Snapshot, id: string, patch: object): Snapshot => ({ ...s, workflow: { ...s.workflow, nodes: s.workflow.nodes.map((n) => (n.id === id ? { ...n, ...patch } : n)) } });
const itemsOf = (s: Snapshot, phase: string) => s.settings.phaseRules.find((r) => r.phase === phase)!.acceptance.filter((a) => a.enabled).length;
const pulses = (c: HTMLElement) => c.querySelectorAll(".ob-pulse").length;
const meter = (c: HTMLElement) => c.querySelector(".ob-meterline")!.textContent;
const hidden = (c: HTMLElement, sel: string) => c.querySelector(sel)!.classList.contains("ob-hide");
const dimmed = (c: HTMLElement) => [...c.querySelectorAll(".ob-dim")].map((el) => (el as HTMLElement).dataset.k);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
const pass = (ms: number) => act(() => vi.advanceTimersByTime(ms));
/** 点が流れ終わる。jsdom には AnimationEvent が無く、React は接頭辞つきの名前で待つ */
const landed = (el: Element) => fireEvent(el, new Event("webkitAnimationEnd", { bubbles: true }));

describe("図を実データから描く", () => {
  it("最上位は、きっかけと3つのファンクションを、保存された位置と中身の数で出す", () => {
    const { container } = show();
    const collect = screen.getByRole("group", { name: "ファンクション 収集" });
    expect(collect).toHaveStyle({ left: "312px", top: "40px", width: "208px", height: "136px" });
    expect(within(collect).getByText(/^ノード \d+個 · きっかけ \d+つ$/)).toBeInTheDocument();
    expect(within(collect).getByText("変化が無かった")).toBeInTheDocument();
    for (const name of ["きっかけ 5分ごと", "ファンクション 整理", "ファンクション 遂行"]) expect(screen.getByRole("group", { name })).toBeInTheDocument();
    expect(container.querySelectorAll(".wf-node")).toHaveLength(4);
    expect([...container.querySelectorAll("[data-k=edges] path")].map((p) => p.getAttribute("d"))).toContain("M224,208 C268,208 268,135 312,135");
  });

  it("見るだけの図で、組み替えの操作と階層の移動は出さない", () => {
    show();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("navigation", { name: "階層" })).toBeNull();
    expect(screen.queryByRole("complementary", { name: "ノードの設定" })).toBeNull();
  });

  it("中の階層は、そのファンクションの中のノードと、そこまでの道を出す。例は出さない", () => {
    const { container } = show({ level: "organize", play: "loop" });
    expect(within(screen.getByRole("navigation", { name: "階層" })).getByText("整理")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("group", { name: "ファンクション PR レビューを回す" })).toHaveStyle({ left: "312px", top: "240px" });
    expect(screen.queryByRole("group", { name: "ファンクション 収集" })).toBeNull();
    expect(container.querySelector(".ob-under")).toBeNull();
    pass(10_000);
    expect(pulses(container)).toBe(0);
  });

  it("階層を切り替えると、その階層の図に替わる", () => {
    const { props, rerender } = show();
    rerender(<ObFlow {...props} level="organize" />);
    expect(screen.getByRole("group", { name: "ファンクション PR レビューを回す" })).toBeInTheDocument();
    rerender(<ObFlow {...props} level="" />);
    expect(screen.getByRole("group", { name: "ファンクション 収集" })).toBeInTheDocument();
  });
});

describe("選んだノードの設定欄とスイッチ", () => {
  it("選んだノードの名前と有効を出す。直接切れるノードでなければスイッチは押せない", () => {
    const { props } = show({ level: "organize", selected: "pr_loop" });
    const panel = screen.getByRole("complementary", { name: "ノードの設定" });
    expect(within(panel).getByRole("heading", { name: "PR レビューを回す" })).toBeInTheDocument();
    const sw = within(panel).getByRole("switch", { name: "有効" });
    expect(sw).toBeChecked();
    expect(sw).toBeDisabled();
    fireEvent.click(sw);
    expect(props.onToggle).not.toHaveBeenCalled();
    expect(within(panel).getByLabelText("名前")).toHaveAttribute("readonly");
  });

  it("直接切れるノードは、ノードとスイッチに番の印が付き、スイッチで無効を頼める", () => {
    const { props, container } = show({ level: "organize", selected: "pr_loop", directNode: "pr_loop" });
    expect(container.querySelectorAll(".ob-mark.is-ask")).toHaveLength(2);
    // 聞いているノードだけを明るくする
    expect(dimmed(container)).toContain("stopped");
    expect(dimmed(container)).not.toContain("pr_loop");
    fireEvent.click(screen.getByRole("switch", { name: "有効" }));
    expect(props.onToggle).toHaveBeenCalledWith("pr_loop", false);
  });

  it("止めたノードは無効の見た目になり、つながる線も無効、設定欄に変えた印が付く。番の印は消える", () => {
    const snapshot = withNode(demoSnapshot(), "pr_loop", { enabled: false });
    const { props, container } = show({ snapshot, level: "organize", selected: "pr_loop", directNode: "pr_loop", changed: [{ kind: "node", id: "pr_loop", op: "changed" }] });
    const node = screen.getByRole("group", { name: "ファンクション PR レビューを回す（無効）" });
    expect(node).toHaveClass("is-off", "is-selected");
    expect(container.querySelectorAll(".wf-edge.is-off")).toHaveLength(2);
    expect(screen.getByLabelText("変えた所")).toBeInTheDocument();
    expect(container.querySelector(".ob-mark")).toBeNull();
    expect(dimmed(container)).toEqual([]);
    const sw = screen.getByRole("switch", { name: "有効" });
    expect(sw).not.toBeChecked();
    fireEvent.click(sw);
    expect(props.onToggle).toHaveBeenCalledWith("pr_loop", true);
  });

  it("開いている階層に無いノードを選んでも、設定欄は出さない", () => {
    show({ selected: "pr_loop" });
    expect(screen.queryByRole("complementary", { name: "ノードの設定" })).toBeNull();
  });
});

describe("足されたノード", () => {
  /** PR のレビューの階層に、ステップを1つ足して入口からつないだ図 */
  const withStep = (): Snapshot => {
    const s = demoSnapshot();
    const step = { ...s.workflow.nodes.find((n) => n.id === "worker")!, id: "check_orders", title: "検査役: 注文データを検査する", parent: "pr_loop", x: 238, y: 220 };
    return { ...s, workflow: { nodes: [...s.workflow.nodes, step], edges: [...s.workflow.edges, { from: "pr_in", port: "out", to: "check_orders", toPort: "in" }] } };
  };
  const changed: ObFlowProps["changed"] = [
    { kind: "node", id: "check_orders", op: "added" },
    { kind: "edge", from: "pr_in", to: "check_orders", op: "added" },
  ];

  it("足されたノードと線だけを明るくし、ノードは図が出てから置き、線は引いて見せる", () => {
    const { container } = show({ snapshot: withStep(), level: "pr_loop", selected: "check_orders", changed });
    const step = screen.getByRole("group", { name: "AI エージェント 検査役: 注文データを検査する" });
    expect(step).not.toHaveClass("ob-dim");
    expect(dimmed(container)).toContain("pr_changes");
    expect(dimmed(container)).not.toContain("edges");
    const lines = [...container.querySelectorAll("[data-k=edges] path")];
    expect(lines.filter((p) => p.getAttribute("data-in") === "draw").length).toBe(lines.length);
    // 設定欄に、変えた印が付く
    expect(within(screen.getByRole("complementary", { name: "ノードの設定" })).getByLabelText("変えた所")).toBeInTheDocument();
  });

  it("出ている階層に後から足されたら、足されたノードだけが現れ、足された線だけを引く", () => {
    const before = demoSnapshot();
    const { props, rerender, container } = show({ snapshot: before, level: "organize" });
    rerender(<ObFlow {...props} level="pr_loop" />);
    expect(container.querySelector(".wf-node[data-in]")).toBeNull();
    rerender(<ObFlow {...props} level="pr_loop" snapshot={withStep()} changed={changed} />);
    expect([...container.querySelectorAll(".wf-node[data-in=in]")].map((n) => (n as HTMLElement).dataset.nodeId)).toEqual(["check_orders"]);
    expect(container.querySelectorAll("[data-k=edges] path[data-in=draw]")).toHaveLength(1);
  });

  it("ほかの階層に足されたノードでは、主役を変えない", () => {
    const { container } = show({ snapshot: withStep(), level: "organize", changed });
    expect(dimmed(container)).toEqual([]);
  });
});

describe("仕事1件が流れる例", () => {
  it("none: 計も行も出さず、合図が流れ続けて、通っている間だけノードが点く", () => {
    const { container, props } = show();
    expect(meter(container)).toBe("");
    expect(hidden(container, ".ob-ticket")).toBe(true);
    expect(pulses(container)).toBe(0);
    pass(1500);
    expect(pulses(container)).toBe(1);
    expect(screen.getByRole("group", { name: "きっかけ 5分ごと" })).toHaveClass("is-on");
    pass(300);
    expect(screen.getByRole("group", { name: "きっかけ 5分ごと" })).not.toHaveClass("is-on");
    expect(screen.getByRole("group", { name: "ファンクション 収集" })).toHaveClass("is-on");
    // 流し終えた点は消える
    landed(container.querySelector(".ob-pulse")!);
    expect(pulses(container)).toBe(0);
    // 1つめの合図が遂行に着いたら動きは終わりで、その後も合図は流れ続ける
    expect(props.onRest).not.toHaveBeenCalled();
    pass(4000);
    expect(props.onRest).toHaveBeenCalledTimes(1);
    pass(10_000);
    expect(pulses(container)).toBeGreaterThan(1);
    expect(dimmed(container)).toEqual([]);
  });

  it("tick: 見回りのたびに GitHub を見た回数だけが増え、トークンは 0 のまま", () => {
    const { container, props } = show({ play: "tick" });
    expect(meter(container)).toBe("GitHub を見た回数0AI が使ったトークン0");
    // 見回りを1回見せたら動きは終わりで、その後も見回りは繰り返す
    pass(1500 + 1800);
    expect(meter(container)).toBe("GitHub を見た回数1AI が使ったトークン0");
    expect(props.onRest).toHaveBeenCalledTimes(1);
    pass(700 + 2600 + 500);
    expect(meter(container)).toBe("GitHub を見た回数3AI が使ったトークン0");
    expect(hidden(container, ".ob-ticket")).toBe(true);
    expect(dimmed(container)).toEqual(expect.arrayContaining(["every_5min", "organize", "execute", "edges"]));
    expect(dimmed(container)).not.toContain("collect");
  });

  it("ticket: 変化が届くとトークンの計が動き、その後でチケットの行が現れる。項目数は段階の型から数える", () => {
    const { container, props } = show({ play: "ticket" });
    expect(meter(container)).toBe("GitHub を見た回数4AI が使ったトークン0");
    expect(hidden(container, "[data-k=change]")).toBe(true);
    pass(1500 + 700);
    expect(hidden(container, "[data-k=change]")).toBe(false);
    expect(meter(container)).toBe("GitHub を見た回数4AI が使ったトークン1,240");
    expect(screen.getByRole("meter", { name: "AI が使ったトークン" })).toHaveAttribute("aria-valuenow", "8");
    expect(hidden(container, ".ob-ticket")).toBe(true);
    pass(1500);
    expect(hidden(container, ".ob-ticket")).toBe(false);
    expect(hidden(container, "[data-link]")).toBe(false);
    expect(screen.getByText("新しい仕事。まだ手を付けていない")).toBeInTheDocument();
    const impl = itemsOf(props.snapshot, "implementation");
    const review = itemsOf(props.snapshot, "review");
    expect(screen.getByRole("listitem", { name: `#12 実装: 進行中（0/${impl}）` })).toHaveTextContent(`実装0/${impl}`);
    expect(screen.getByRole("listitem", { name: "#12 レビュー: これから" })).toHaveTextContent(`レビュー${review} 項目`);
  });

  it("organize: 合図が整理に着くと、行の一言が次にやることに変わる", () => {
    show({ play: "organize" });
    expect(screen.getByText("新しい仕事。まだ手を付けていない")).toBeInTheDocument();
    pass(4000);
    expect(screen.getByText("次にやること: 実装を始める")).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "ファンクション 整理" })).not.toHaveClass("ob-dim");
    expect(screen.getByRole("group", { name: "ファンクション 収集" })).toHaveClass("ob-dim");
  });

  it("execute: 行のマスに届くと、実装の項目を1つ満たす", () => {
    const { container, props } = show({ play: "execute" });
    const impl = itemsOf(props.snapshot, "implementation");
    expect(hidden(container, "[data-k=change]")).toBe(true);
    expect(screen.getByRole("listitem", { name: `#12 実装: 進行中（0/${impl}）` })).toBeInTheDocument();
    pass(4000);
    expect(screen.getByRole("listitem", { name: `#12 実装: 進行中（1/${impl}）` })).toBeInTheDocument();
    expect(screen.getByText(`実装の受け入れ要件を、${impl}つのうち1つ満たした`)).toBeInTheDocument();
  });

  it("loop: もう1周して実装が済み、レビューへ進む。その後も合図は流れ続ける", () => {
    const { container, props } = show({ play: "loop" });
    const impl = itemsOf(props.snapshot, "implementation");
    const review = itemsOf(props.snapshot, "review");
    pass(8000);
    expect(screen.getByRole("listitem", { name: `#12 実装: 済み（${impl}/${impl}）` })).toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: `#12 レビュー: 進行中（0/${review}）` })).toHaveTextContent(`0/${review}`);
    expect(screen.getByText("全部満たしたので、レビューへ進んだ")).toBeInTheDocument();
    expect(meter(container)).toBe("GitHub を見た回数5AI が使ったトークン1,240");
    container.querySelectorAll(".ob-pulse").forEach(landed);
    expect(pulses(container)).toBe(0);
    pass(6000);
    expect(pulses(container)).toBeGreaterThan(0);
  });

  it("end: 計を出さず、レビューへ進んだ行だけを明るく出す。合図は流れ続ける", () => {
    const { container, props } = show({ play: "end" });
    const impl = itemsOf(props.snapshot, "implementation");
    expect(meter(container)).toBe("");
    expect(screen.getByRole("listitem", { name: `#12 実装: 済み（${impl}/${impl}）` })).toBeInTheDocument();
    expect(screen.getByText("全部満たしたので、レビューへ進んだ")).toBeInTheDocument();
    expect(dimmed(container)).toEqual(expect.arrayContaining(["collect", "organize", "execute"]));
    expect(props.onRest).toHaveBeenCalledTimes(1);
    pass(6000);
    expect(pulses(container)).toBeGreaterThan(0);
  });

  it("中の階層から最上位へ戻っても、動かし終えた例をやり直さない", () => {
    const { props, rerender } = show({ play: "loop" });
    pass(8000);
    rerender(<ObFlow {...props} level="organize" />);
    rerender(<ObFlow {...props} level="" />);
    pass(8000);
    expect(screen.getByText("全部満たしたので、レビューへ進んだ")).toBeInTheDocument();
    expect(screen.getByText("5")).toBeInTheDocument();
  });

  it("play が替わると、その例の始めの様子から動かす", () => {
    const { props, rerender, container } = show({ play: "ticket" });
    pass(4000);
    rerender(<ObFlow {...props} play="organize" />);
    expect(hidden(container, ".ob-ticket")).toBe(false);
    expect(screen.getByText("新しい仕事。まだ手を付けていない")).toBeInTheDocument();
    pass(4000);
    expect(screen.getByText("次にやること: 実装を始める")).toBeInTheDocument();
  });

  it("段階の型に項目が無い時は、例の項目数で出す", () => {
    const s = demoSnapshot();
    const snapshot = { ...s, settings: { ...s.settings, phaseRules: s.settings.phaseRules.filter((r) => r.phase !== "review").map((r) => ({ ...r, acceptance: [] })) } };
    show({ snapshot, play: "organize" });
    expect(screen.getByRole("listitem", { name: "#12 実装: 進行中（0/2）" })).toBeInTheDocument();
    expect(screen.getByRole("listitem", { name: "#12 レビュー: これから" })).toHaveTextContent("6 項目");
  });

  it.each(["every_5min", "collect", "organize", "execute", "pr_loop"])("%s が図に無い時は、合図と例を出さずに図だけ出す", (id) => {
    const s = demoSnapshot();
    const snapshot = { ...s, workflow: { nodes: s.workflow.nodes.filter((n) => n.id !== id), edges: s.workflow.edges.filter((e) => e.from !== id && e.to !== id) } };
    const { container } = show({ snapshot, play: "loop" });
    pass(10_000);
    expect(container.querySelector(".ob-under")).toBeNull();
    expect(pulses(container)).toBe(0);
    expect(container.querySelectorAll(".wf-node").length).toBeGreaterThan(0);
    expect(dimmed(container)).toEqual([]);
  });

  it("収集から整理への線が無い時も、合図と例を出さない", () => {
    const s = demoSnapshot();
    const snapshot = { ...s, workflow: { ...s.workflow, edges: s.workflow.edges.filter((e) => !(e.from === "collect" && e.to === "organize")) } };
    const { container } = show({ snapshot, play: "ticket" });
    pass(10_000);
    expect(container.querySelector(".ob-under")).toBeNull();
    expect(pulses(container)).toBe(0);
  });

  it("例を動かし終えたら onRest を呼ぶ。play が替わるたびに、その例の終わりで呼ぶ", () => {
    const { props, rerender } = show({ play: "ticket" });
    pass(3000);
    expect(props.onRest).not.toHaveBeenCalled();
    pass(2000);
    expect(props.onRest).toHaveBeenCalledTimes(1);
    rerender(<ObFlow {...props} play="organize" />);
    expect(props.onRest).toHaveBeenCalledTimes(1);
    pass(4000);
    expect(props.onRest).toHaveBeenCalledTimes(2);
  });

  it("rest になったら、途中の動きをやめて、動かし終えた様子を出す", () => {
    const { props, rerender, container } = show({ play: "loop" });
    pass(1600);
    expect(pulses(container)).toBe(1);
    rerender(<ObFlow {...props} rest />);
    expect(screen.getByText("全部満たしたので、レビューへ進んだ")).toBeInTheDocument();
    expect(meter(container)).toBe("GitHub を見た回数5AI が使ったトークン1,240");
    expect(pulses(container)).toBe(0);
    expect(container.querySelector(".is-on")).toBeNull();
    expect(props.onRest).toHaveBeenCalledTimes(1);
  });

  it("rest で出した例は、最初から動かし終えた様子で、動きの終わりをすぐ知らせる", () => {
    const { props } = show({ play: "execute", rest: true });
    const impl = itemsOf(props.snapshot, "implementation");
    expect(screen.getByRole("listitem", { name: `#12 実装: 進行中（1/${impl}）` })).toBeInTheDocument();
    expect(props.onRest).toHaveBeenCalledTimes(1);
  });

  it("例を出さない図（中の階層）は、出した時に動きの終わりを知らせる", () => {
    const { props } = show({ level: "organize", play: "ticket" });
    expect(props.onRest).toHaveBeenCalledTimes(1);
  });

  it("bright の時は、例の主役を絞らずに全部を明るく出す", () => {
    const { container } = show({ play: "loop", rest: true, bright: true });
    expect(dimmed(container)).toEqual([]);
  });

  it("動きを減らす設定では、合図を出さず、動かし終えた様子を最初から出す", () => {
    vi.stubGlobal("matchMedia", (q: string) => ({ matches: q.includes("reduce") }));
    const { container } = show({ play: "loop" });
    expect(screen.getByText("全部満たしたので、レビューへ進んだ")).toBeInTheDocument();
    expect(meter(container)).toBe("GitHub を見た回数5AI が使ったトークン1,240");
    pass(10_000);
    expect(pulses(container)).toBe(0);
  });
});

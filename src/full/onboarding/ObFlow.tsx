import { ChevronRight } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import type { Workflow, WorkflowNode } from "../../api/types";
import {
  bezierLength,
  CATEGORY_LABEL,
  childrenOf,
  curve,
  curveLength,
  heightOf,
  inPoint,
  inPorts,
  nameOf,
  NODE_W,
  outPoint,
  outPorts,
  parentOf,
  portY,
  summarize,
  wireEnds,
  type Point,
  type Specs,
} from "../workflowGraph";
import ObTicket from "./ObTicket";
import type { ObFlowProps } from "./types";
import "../automation.css";
import "./ob-flow.css";

type Play = ObFlowProps["play"];

/** 仕事1件が流れる例に要るノード。どれかが図に無ければ、合図と例を出さずに図だけを出す */
const EXAMPLE_NODES = ["every_5min", "collect", "organize", "execute", "pr_loop"];
const ROOT = "オートメーション";
/** ノードの集まりの上下に取る余白（図の座標） */
const PAD_T = 26;
const PAD_B = 8;
/** 合図の速さ（図の座標の px / ms） */
const SPEED = 0.73;
/** 合図がノードを通る間、ノードを点けておく時間 */
const STAY = NODE_W / SPEED;
/** 発言を読み始めた頃に、図を動かし始める */
const GO = 1500;
/** 例を動かし終えてから、合図が流れ続けるまでの間 */
const IDLE = 1200;
/** 足されたノードは、階層の図が出てから置く */
const ADDED_AT = 300;

const T_BORN = "新しい仕事。まだ手を付けていない";
const T_START = "次にやること: 実装を始める";
const T_NEXT = "まだ満たしていない項目を、実行役にやらせる";
const TOKENS = 1240;

interface Pulse {
  key: number;
  d: string;
  dur: number;
}

/** 例の今の様子 */
interface Example {
  play: Play;
  /** 最後まで動かし終えた */
  done: boolean;
  /** チケットの行を出している */
  row: boolean;
  n: number;
  /** 行の一言（null なら n から決まる文） */
  line: string | null;
  meter: boolean;
  tokens: number;
  looks: number;
  /** 「新しい Issue」を出している */
  change: boolean;
  /** 合図が通っているノード */
  lit: string[];
  pulses: Pulse[];
}

type Shape = Pick<Example, "row" | "n" | "line" | "meter" | "tokens" | "looks" | "change">;
const SHAPE: Shape = { row: false, n: 0, line: null, meter: false, tokens: 0, looks: 0, change: false };

/** play ごとの、動かす前の様子と、動かし終えた様子 */
const STATES: Record<Play, { from: Shape; to: Shape }> = {
  none: { from: SHAPE, to: SHAPE },
  tick: { from: { ...SHAPE, meter: true }, to: { ...SHAPE, meter: true, looks: 3 } },
  ticket: {
    from: { ...SHAPE, line: T_BORN, meter: true, looks: 4 },
    to: { ...SHAPE, row: true, line: T_BORN, meter: true, tokens: TOKENS, looks: 4, change: true },
  },
  organize: {
    from: { ...SHAPE, row: true, line: T_BORN, meter: true, tokens: TOKENS, looks: 4, change: true },
    to: { ...SHAPE, row: true, line: T_START, meter: true, tokens: TOKENS, looks: 4, change: true },
  },
  execute: {
    from: { ...SHAPE, row: true, line: T_START, meter: true, tokens: TOKENS, looks: 4 },
    to: { ...SHAPE, row: true, n: 1, meter: true, tokens: TOKENS, looks: 4 },
  },
  loop: {
    from: { ...SHAPE, row: true, n: 1, meter: true, tokens: TOKENS, looks: 4 },
    to: { ...SHAPE, row: true, n: 3, meter: true, tokens: TOKENS, looks: 5 },
  },
  end: { from: { ...SHAPE, row: true, n: 3 }, to: { ...SHAPE, row: true, n: 3 } },
};

/** rest: 動かさずに、動かし終えた様子から始める */
const begin = (play: Play, rest: boolean): Example => {
  // 締めの例には、動かす物が無い
  const done = rest || play === "end";
  return { play, done, lit: [], pulses: [], ...(done ? STATES[play].to : STATES[play].from) };
};

const prefersStill = () => typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** 明るく出す物（data-k の名前）。null なら全部 */
function heroOf(ex: Example): string[] | null {
  const row = ["tmain", "tline", "tc0", "tc1", "link"];
  switch (ex.play) {
    case "none":
      return null;
    case "tick":
      return ["collect", "meter"];
    case "ticket":
      return ex.row ? [...row, "collect", "meter", "change"] : ["collect", "meter", "change"];
    case "organize":
      return ["organize", "tmain", "tline"];
    case "execute":
      return [...row, "execute"];
    case "loop":
    case "end":
      return row;
  }
}

/** 5分ごと → 収集 → 整理 → 遂行 と進む合図の道 */
interface Route {
  wires: { out: Point; in: Point }[];
  /** 収集・整理・遂行の、横の中央 */
  centers: number[];
  /** 遂行の下の辺の中央。ここからチケットの行へ線を下ろす */
  bottom: Point;
}

function routeOf(wf: Workflow, specs: Specs): Route | null {
  if (EXAMPLE_NODES.some((id) => !wf.nodes.some((n) => n.id === id))) return null;
  const [tick, collect, organize, execute] = EXAMPLE_NODES;
  const wires = [wireEnds(wf, specs, tick, collect), wireEnds(wf, specs, collect, organize), wireEnds(wf, specs, organize, execute)];
  const last = wf.nodes.find((n) => n.id === execute)!;
  if (wires.some((w) => !w) || parentOf(last)) return null;
  const centers = [collect, organize, execute].map((id) => wf.nodes.find((n) => n.id === id)!.x + NODE_W / 2);
  return { wires: wires as Route["wires"], centers, bottom: { x: centers[2], y: last.y + heightOf(wf, last, specs) } };
}

/** 点をつないで1本の道（path の d と長さ）にする */
function trail(start: Point) {
  let d = `M${start.x},${start.y}`;
  let len = 0;
  let at = start;
  const api = {
    line(p: Point) {
      d += ` L${p.x},${p.y}`;
      len += Math.hypot(p.x - at.x, p.y - at.y);
      at = p;
      return api;
    },
    /** 図の線に沿って進む */
    wire(w: { out: Point; in: Point }) {
      api.line(w.out);
      d += curve(w.out.x, w.out.y, w.in.x, w.in.y).replace(/^M\S+/, "");
      len += curveLength(w.out.x, w.out.y, w.in.x, w.in.y);
      at = w.in;
      return api;
    },
    /** 縦に下りて、行のマスの真上へ着く */
    drop(p: Point) {
      const m = (at.y + p.y) / 2;
      d += ` C${at.x},${m} ${p.x},${m} ${p.x},${p.y}`;
      len += bezierLength(at, { x: at.x, y: m }, { x: p.x, y: m }, p);
      at = p;
      return api;
    },
    get d() {
      return d;
    },
    get len() {
      return len;
    },
  };
  return api;
}

const delay = (ms: number) => ({ "--d": `${Math.round(ms)}ms` }) as CSSProperties;

/**
 * オートメーションの図（読み取り専用）。開いている階層を1つ出し、選んだノードの設定欄を右に出す。
 * 最上位では、仕事1件が流れる例を図の下に重ねる。play ごとに出す物:
 * - none: 図だけ。合図が 5分ごと → 収集 → 整理 → 遂行 と流れ続ける
 * - tick: 変化の無い見回り。合図が収集で止まり、GitHub を見た回数だけが増える。見回りは、読む時間の間も繰り返す
 * - ticket: 変化が1件届く。トークンの計が動き、チケットの行が現れる
 * - organize: 合図が整理まで進み、行の一言が次にやることに変わる
 * - execute: 整理から遂行を通って行のマスへ届き、実装の項目を1つ満たす
 * - loop: もう1周して実装を全部満たし、レビューへ進む。その後は合図が流れ続ける
 * - end: 締め。計を出さず、レビューへ進んだ行だけを出す。合図は流れ続ける
 * 例の動きが終わったら onRest を呼ぶ。rest の間は動かさずに、動かし終えた姿を出す。
 * 中の階層では play を見ない。要のノードが図に無い時は、合図と例を出さない
 */
export default function ObFlow({ snapshot, level, selected, changed, play, directNode, rest, bright, onToggle, onRest }: ObFlowProps) {
  const { workflow: wf, workflowCatalog: catalog, settings } = snapshot;
  const specs = useMemo<Specs>(() => new Map(catalog.kinds.map((s) => [s.kind, s])), [catalog]);
  const here = useMemo(() => childrenOf(wf, level), [wf, level]);
  const route = useMemo(() => routeOf(wf, specs), [wf, specs]);
  const [still] = useState(prefersStill);
  /** 例を出すのは最上位だけ */
  const active = level === "" && route !== null;

  // 初めて出す図はノードを1つずつ置き、階層を切り替えた後の図は全体を薄く出す
  const [shown, setShown] = useState({ level, build: true });
  if (shown.level !== level) setShown({ level, build: false });

  const [ex, setEx] = useState(() => begin(play, still || rest));
  if (ex.play !== play || (rest && !ex.done)) setEx(begin(play, still || rest));

  const scrollRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const underRef = useRef<HTMLDivElement>(null);
  const linkRef = useRef<SVGPathElement>(null);
  /** 行の実装のマスの真上（図の座標） */
  const cellRef = useRef<Point>({ x: 0, y: 0 });
  const pulseKey = useRef(0);

  const changedIds = changed.flatMap((c) => (c.kind === "node" ? [c.id] : []));
  /** この階層に足されたノード */
  const added = changed.flatMap((c) => (c.kind === "node" && c.op === "added" && here.some((n) => n.id === c.id) ? [c.id] : []));
  const addedEdge = (from: string, to: string) => changed.some((c) => c.kind === "edge" && c.op === "added" && c.from === from && c.to === to);
  const asking = (id: string) => directNode === id && !changedIds.includes(id);
  const width = Math.max(...here.map((n) => n.x + NODE_W), 0) + 16;
  const bottom = Math.max(...here.map((n) => n.y + heightOf(wf, n, specs)), 0);
  const y0 = Math.min(...here.map((n) => n.y), bottom) - PAD_T;
  const fitH = bottom + PAD_B - y0;
  const collectX = wf.nodes.find((n) => n.id === "collect")?.x ?? 0;
  const linkFrom = route?.bottom;

  // 図を、列に収まる大きさで、ノードの集まりが中央に来るように置く。遂行から行への線は、行のマスの位置を測って引く
  useLayoutEffect(() => {
    const fit = () => {
      const scroll = scrollRef.current;
      const box = boxRef.current;
      const canvas = canvasRef.current;
      if (!scroll || !box || !canvas) return;
      const under = underRef.current;
      const aw = scroll.clientWidth - parseFloat(getComputedStyle(scroll).paddingLeft || "0") - 32;
      const ah = scroll.clientHeight - 20 - (under ? under.offsetHeight + 6 : 0);
      const z = Math.max(0.3, Math.min(1, aw / width, ah / fitH));
      canvas.dataset.zoom = z < 0.47 ? "small" : z < 1 ? "compact" : "normal";
      canvas.style.setProperty("--inv", String(1 / z));
      box.style.width = `${width * z}px`;
      box.style.height = `${fitH * z}px`;
      canvas.style.transform = `scale(${z.toFixed(4)}) translateY(${-y0}px)`;
      if (!under || !linkFrom) return;
      // 計は、収集のノードの真下から始める
      under.style.setProperty("--mx", `${Math.max(0, (under.clientWidth - width * z) / 2 + (collectX + 3) * z)}px`);
      const cell = under.querySelector(".ck-cell");
      const table = under.querySelector(".dev-table");
      if (!cell || !table) return;
      const cr = canvas.getBoundingClientRect();
      const p = cell.getBoundingClientRect();
      cellRef.current = { x: Math.round(((p.left + p.width / 2 - cr.left) / z) * 10) / 10, y: Math.round(((table.getBoundingClientRect().top - cr.top) / z) * 10) / 10 };
      linkRef.current?.setAttribute("d", trail(linkFrom).drop(cellRef.current).d);
    };
    fit();
    if (scrollRef.current && typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(fit);
      observer.observe(scrollRef.current);
      return () => observer.disconnect();
    }
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  });

  // 例を動かす。発言を読み始めた頃に合図が流れ、着いた所で計と行が変わる
  const { done } = ex;
  useEffect(() => {
    if (!active || !route || still) return;
    const timers: number[] = [];
    const later = (ms: number, f: () => void) => void timers.push(window.setTimeout(f, Math.max(0, ms)));
    const set = (patch: Partial<Example>) => setEx((s) => ({ ...s, ...patch }));
    const light = (id: string, from: number, to: number) => {
      later(from, () => setEx((s) => (s.lit.includes(id) ? s : { ...s, lit: [...s.lit, id] })));
      later(to, () => setEx((s) => ({ ...s, lit: s.lit.filter((x) => x !== id) })));
    };
    const pulse = (path: { d: string; len: number }, t0: number) => {
      const p = { key: ++pulseKey.current, d: path.d, dur: Math.round(path.len / SPEED) };
      later(t0, () => setEx((s) => ({ ...s, pulses: [...s.pulses, p] })));
      return t0 + p.dur;
    };
    const [w0, w1, w2] = route.wires;
    const [cx, ox, xx] = route.centers;
    /** 合図を1つ、左端から流す。着く時刻を返す */
    const signal = (t0: number, to: "collect" | "organize" | "execute" | "row") => {
      const path = trail(w0.out).wire(w0);
      light("every_5min", t0 - 150, t0 + 200);
      light("collect", t0 + path.len / SPEED, t0 + path.len / SPEED + STAY);
      if (to === "collect") return pulse(path.line({ x: cx, y: w0.in.y }), t0);
      path.wire(w1);
      light("organize", t0 + path.len / SPEED, t0 + path.len / SPEED + STAY);
      if (to === "organize") return pulse(path.line({ x: ox, y: w1.in.y }), t0);
      path.wire(w2);
      light("execute", t0 + path.len / SPEED, t0 + path.len / SPEED + (to === "execute" ? STAY : 420));
      path.line({ x: xx, y: w2.in.y });
      return pulse(to === "execute" ? path : path.line(route.bottom).drop(cellRef.current), t0);
    };
    /** 読む時間の間、合図が左から右へ流れ続ける */
    const flow = (start: number) => {
      const next = () => {
        signal(0, "execute");
        later(3400, next);
      };
      later(start, next);
    };

    if (done) {
      // 読む時間の間は、合図が流れ続ける。見回りの例は、見回りを繰り返す
      if (play === "none" || play === "loop" || play === "end") flow(IDLE);
      else if (play === "tick") {
        const look = () => {
          const arrive = signal(0, "collect");
          later(arrive - 150, () => setEx((s) => ({ ...s, looks: s.looks + 1 })));
          later(2600, look);
        };
        later(700, look);
      }
    } else if (play === "none") {
      later(signal(GO, "execute") + 400, () => set({ done: true }));
    } else if (play === "tick") {
      // 変化の無い見回り。GitHub を見た回数だけが増える
      const arrive = signal(GO, "collect");
      later(arrive - 150, () => setEx((s) => ({ ...s, looks: s.looks + 1 })));
      later(GO + 1800, () => set({ done: true }));
    } else if (play === "ticket") {
      const arrive = signal(GO, "collect");
      later(arrive - 150, () => {
        set({ change: true });
        for (let i = 1; i <= 10; i++) later(i * 45, () => set({ tokens: (TOKENS / 10) * i }));
      });
      later(arrive + 700, () => set({ row: true }));
      later(arrive + 1300, () => set({ done: true }));
    } else if (play === "organize") {
      const arrive = signal(GO, "organize");
      later(arrive + 350, () => set({ line: T_START }));
      later(arrive + 900, () => set({ done: true }));
    } else if (play === "execute") {
      // 整理から遂行を通って、行のマスへ
      const path = trail({ x: ox, y: w1.in.y }).wire(w2);
      light("execute", GO + path.len / SPEED, GO + path.len / SPEED + 420);
      const arrive = pulse(path.line({ x: xx, y: w2.in.y }).line(route.bottom).drop(cellRef.current), GO);
      later(arrive, () => set({ n: 1, line: null }));
      later(arrive + 600, () => set({ done: true }));
    } else {
      const arrive = signal(GO, "row");
      later(GO + 250, () => setEx((s) => ({ ...s, looks: s.looks + 1 })));
      later(arrive - 900, () => set({ line: T_NEXT }));
      later(arrive, () => set({ n: 2, line: null }));
      later(arrive + 900, () => set({ n: 3 }));
      later(arrive + 1500, () => set({ done: true }));
    }
    return () => {
      timers.forEach((t) => window.clearTimeout(t));
      setEx((s) => (s.lit.length ? { ...s, lit: [] } : s));
    };
  }, [active, route, still, play, done]);

  // 例を動かさない図（中の階層・要のノードが無い図）は、出した時に動きが終わっている
  const resting = !active || still || done;
  useEffect(() => {
    if (resting) onRest();
  }, [resting, play, onRest]);

  const sel = here.find((n) => n.id === selected);
  const selSpec = sel && specs.get(sel.kind);
  /** カードと設定欄の左上に出す種類。ファンクションは部品の名前、ほかは分類 */
  const chipOf = (n: WorkflowNode) => (n.kind === "function" ? specs.get(n.kind)!.label : CATEGORY_LABEL[specs.get(n.kind)!.category]);
  // 足されたノードがあれば、それと線だけを明るくする
  const hero =
    added.length > 0
      ? [...added, "edges"]
      : active
        ? bright
          ? null
          : heroOf(ex)
        : directNode && here.some((n) => n.id === directNode) && asking(directNode)
          ? [directNode]
          : null;
  const dim = (k: string) => (hero && !hero.includes(k) ? " ob-dim" : "");
  const step = here.length > 6 ? 70 : 110;
  const at = new Map(here.map((n, i) => [n.id, i * step]));

  /** 開いている階層までの道（外から順） */
  const crumbs: WorkflowNode[] = [];
  for (let n = wf.nodes.find((x) => x.id === level); n && crumbs.length <= wf.nodes.length; n = wf.nodes.find((x) => x.id === parentOf(n!))) crumbs.unshift(n);

  return (
    <div className={`automation ob-flow${sel ? " has-panel" : ""}`} data-view={level || "top"}>
      <div className="wf-main">
        {crumbs.length > 0 && (
          <nav className={`wf-crumbs ob-crumbs${hero ? " is-quiet" : ""}`} aria-label="階層">
            <span className="wf-crumb">{ROOT}</span>
            {crumbs.map((n, i) => (
              <Fragment key={n.id}>
                <ChevronRight width={14} height={14} aria-hidden="true" />
                <span className={`wf-crumb${i === crumbs.length - 1 ? " is-here" : ""}`} aria-current={i === crumbs.length - 1 ? "page" : undefined}>
                  {nameOf(n, specs.get(n.kind)!)}
                </span>
              </Fragment>
            ))}
          </nav>
        )}
        <div className="wf-scroll ob-center" ref={scrollRef}>
          <div key={level} className="ob-group ob-pos" data-in={shown.build ? undefined : "fade"}>
            <div className="ob-fit" ref={boxRef}>
              <div className="wf-canvas" ref={canvasRef} style={{ width, height: bottom + 16 }}>
                <svg className={`wf-edges${dim("edges")}`} data-k="edges" width={width} height={bottom + 16} aria-hidden="true">
                  {wf.edges.map((e) => {
                    const a = here.find((n) => n.id === e.from);
                    const b = here.find((n) => n.id === e.to);
                    if (!a || !b) return null;
                    const p = outPoint(wf, a, e.port, specs);
                    const q = inPoint(wf, b, e.toPort, specs);
                    // 出口が2つ以上ある部品は、線にどの出口かを添える（ファンクションはカードの中に出口の名前を出す）
                    const outs = outPorts(wf, a, specs);
                    const off = !a.enabled || !b.enabled;
                    const drawn = shown.build ? Math.max(at.get(a.id)!, at.get(b.id)!) + 160 : addedEdge(e.from, e.to) ? ADDED_AT + 160 : null;
                    return (
                      <g key={`${e.from}:${e.port}:${e.to}:${e.toPort}`} className={`wf-edge${off ? " is-off" : ""}`}>
                        <path
                          className="wf-edge-line"
                          d={curve(p.x, p.y, q.x, q.y)}
                          // 点線の線は、長さを1にそろえると点線でなくなるので、描く動きを付けない
                          {...(off ? {} : { pathLength: 1, "data-in": drawn === null ? undefined : "draw", style: drawn === null ? undefined : delay(drawn) })}
                        />
                        {outs.length > 1 && a.kind !== "function" && (
                          <text className="wf-edge-label" x={p.x + 10} y={p.y - 6} textAnchor="start" data-in={drawn === null ? undefined : "fade"} style={drawn === null ? undefined : delay(drawn + 200)}>
                            {outs.find((x) => x.id === e.port)?.label ?? e.port}
                          </text>
                        )}
                      </g>
                    );
                  })}
                </svg>
                {active && (
                  <svg className={`wf-edges${ex.row ? "" : " ob-hide"}${dim("link")}`} data-k="link" data-link="1" width={width} height={bottom + 16} aria-hidden="true">
                    <g className="wf-edge">
                      <path className="wf-edge-line" ref={linkRef} />
                    </g>
                  </svg>
                )}
                {active &&
                  ex.pulses.map((p) => (
                    <span
                      key={p.key}
                      className="ob-pulse is-once"
                      style={{ offsetPath: `path('${p.d}')`, "--dur": `${p.dur}ms` } as CSSProperties}
                      onAnimationEnd={() => setEx((s) => ({ ...s, pulses: s.pulses.filter((x) => x.key !== p.key) }))}
                    />
                  ))}
                {active && (
                  <svg className={`ob-abs ob-note${ex.change ? "" : " ob-hide"}${dim("change")}`} data-k="change" style={{ left: collectX + 2, top: y0 + PAD_T - 20 }} width={160} height={16} aria-hidden="true">
                    <text className="wf-edge-label" x={0} y={12} textAnchor="start">
                      新しい Issue
                    </text>
                  </svg>
                )}
                {here.map((n) => {
                  const s = specs.get(n.kind)!;
                  const name = nameOf(n, s);
                  const ins = inPorts(wf, n, specs);
                  const outs = outPorts(wf, n, specs);
                  const lit = active && ex.lit.includes(n.id);
                  const stopped = !n.enabled && changedIds.includes(n.id);
                  const enter = shown.build ? at.get(n.id)! : added.includes(n.id) ? ADDED_AT : null;
                  const chip = chipOf(n);
                  return (
                    <div
                      key={n.id}
                      data-node-id={n.id}
                      data-k={n.id}
                      // 止めたノードは、通常の明るさから薄くなる所を見せる
                      data-in={stopped ? "dim" : enter !== null ? "in" : undefined}
                      className={`wf-node wf-${s.category} wf-kind-${n.kind}${sel?.id === n.id || lit ? " is-selected" : ""}${lit ? " is-on" : ""}${n.enabled ? "" : " is-off"}${dim(n.id)}`}
                      style={{ left: n.x, top: n.y, width: NODE_W, height: heightOf(wf, n, specs), ...(enter !== null && !stopped ? delay(enter) : {}) }}
                      role="group"
                      aria-label={`${chip} ${name}${n.enabled ? "" : "（無効）"}`}
                    >
                      {asking(n.id) && <span className="ob-mark is-ask" />}
                      <div className="wf-node-head">
                        <span className={`wf-chip c-${s.category}`}>{chip}</span>
                        {n.kind !== "function" && s.label !== name && catalog.kinds.filter((k) => k.category === s.category).length > 1 && <span className="wf-kind">{s.label}</span>}
                      </div>
                      <div className="wf-node-title">{name}</div>
                      <div className="wf-node-sub">
                        <span>{summarize(wf, n, s, catalog)}</span>
                      </div>
                      {ins.map((p, i) => (
                        <span key={p.id} className="wf-port wf-port-in" style={{ top: portY(n.kind, i, ins.length) }} aria-hidden="true">
                          {(ins.length > 1 || n.kind === "function") && <span className="wf-port-in-label">{p.label}</span>}
                        </span>
                      ))}
                      {outs.map((p, i) => (
                        <span key={p.id} className="wf-port wf-port-out" style={{ top: portY(n.kind, i, outs.length) }} aria-hidden="true">
                          {n.kind === "function" && <span className="wf-port-out-label">{p.label}</span>}
                        </span>
                      ))}
                    </div>
                  );
                })}
              </div>
            </div>
            {active && (
              <div className="ob-under" ref={underRef}>
                <div className={`ob-meterline${ex.meter ? "" : " is-none"}${dim("meter")}`} data-k="meter" data-in={ex.meter ? "fade" : undefined}>
                  {ex.meter && (
                    <>
                      <span className="statusbar-item">
                        GitHub を見た回数<span className="num">{ex.looks}</span>
                      </span>
                      <span className="statusbar-item" title="AI が使ったトークン">
                        AI が使ったトークン
                        <span className="usage-bar" role="meter" aria-label="AI が使ったトークン" aria-valuemin={0} aria-valuemax={100} aria-valuenow={ex.tokens ? 8 : 0}>
                          <span className="usage-fill" style={{ width: ex.tokens ? "8%" : "0%" }} />
                        </span>
                        <span className="num">{Math.round(ex.tokens).toLocaleString("en-US")}</span>
                      </span>
                    </>
                  )}
                </div>
                <ObTicket rules={settings.phaseRules} n={ex.n} line={ex.line} hidden={!ex.row} dim={dim} />
              </div>
            )}
          </div>
        </div>
      </div>
      {sel && selSpec && (
        <aside className="wf-inspector" aria-label="ノードの設定">
          <div key={sel.id} className="wf-insp" data-in="fade">
            <div className="wf-insp-head">
              <h2>{nameOf(sel, selSpec)}</h2>
              <span className="ob-askwrap">
                {asking(sel.id) && <span className="ob-mark is-ask" />}
                <button type="button" role="switch" aria-checked={sel.enabled} aria-label="有効" className="switch" disabled={directNode !== sel.id} onClick={() => onToggle(sel.id, !sel.enabled)}>
                  <span className="switch-track" aria-hidden="true">
                    <span className="switch-knob" />
                  </span>
                  有効
                </button>
                {changedIds.includes(sel.id) && (
                  <span className="settings-edited" aria-label="変えた所">
                    ●
                  </span>
                )}
              </span>
            </div>
            <p className="wf-insp-kind">
              <span className={`wf-chip c-${selSpec.category}`}>{chipOf(sel)}</span>
              {selSpec.label !== chipOf(sel) && <span className="wf-kind">{selSpec.label}</span>}
            </p>
            <p className="settings-note">{selSpec.summary}</p>
            <section className="wf-sec" aria-label="設定">
              <h3>設定</h3>
              <label className="wf-field wf-field-col">
                <span>名前</span>
                <input className="prc-input" value={nameOf(sel, selSpec)} readOnly />
              </label>
            </section>
          </div>
        </aside>
      )}
    </div>
  );
}

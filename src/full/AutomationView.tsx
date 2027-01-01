import { ChevronRight, CircleHelp, FolderOpen, Maximize, Milestone, Plus, X } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import type { BelphClient } from "../api/client";
import type { AutomationRun, ChecksView, NodeKind, Snapshot, Workflow, WorkflowEdge, WorkflowNode } from "../api/types";
import { buildPipeline } from "./dev";
import { formatTime } from "./board";
import { FIT_PAD, MIN_AUTO_ZOOM, fitRows, useCanvasView, type Rect, type View } from "./canvasView";
import { canDive, ghostOf, playDive } from "./dive";
import NodeInspector from "./NodeInspector";
import RunLight, { useRunLight } from "./RunLight";
import RunLog from "./RunLog";
import { lineOf, nodeAt, playbackOf, RUN_LABEL, runsOf, useRuns } from "./runs";
import { useAction } from "./useAction";
import {
  CATEGORIES,
  CATEGORY_LABEL,
  childrenOf,
  curve,
  descendants,
  flatten,
  fromEvent,
  heightOf as nodeHeight,
  inflows,
  inPoint,
  inPorts,
  linkProblem as findLinkProblem,
  nameOf,
  NODE_H,
  NODE_W,
  outPoint as nodeOutPoint,
  outPorts,
  parentOf,
  portY,
  sameEdge,
  summarize,
  wireFlow,
  withWatchBranch,
} from "./workflowGraph";
import "./automation.css";

const GRID = 4;
const ROOT = "オートメーション";

type Selection = { type: "node"; id: string } | { type: "edge"; edge: WorkflowEdge } | { type: "run"; id: number } | { type: "help" } | null;

/** ノードが入っているファンクションを、最上位から順に並べる */
function ancestors(wf: Workflow, id: string | undefined): string[] {
  const path: string[] = [];
  let at = wf.nodes.find((n) => n.id === id);
  while (at?.parent) {
    path.unshift(at.parent);
    const up = at.parent;
    at = wf.nodes.find((n) => n.id === up);
  }
  return path;
}

// 左右の端子が同じ行に並ぶ。図では受け渡すものを短く書き、正式名は端子と設定に残す。
function portCaption(label: string, wide: boolean) {
  if (wide) return label === "チケットのある PR・Issue の変化" ? "起票済みPR・Issueの変化" : label;
  return label.replace("5分ごとの見回り", "5分毎の見回り")
    .replace("実行役にレビュー・修正させる", "レビュー修正")
    .replace(/^実行役に(.+)させるチケット$/, "$1チケット")
    .replace("実行役に直させる", "修正を依頼")
    .replace("実行役に続きをさせる", "続きを依頼")
    .replace("実行役にレビューし直させる", "再レビュー")
    .replace(/^実行役に(.+)させる$/, "$1を依頼")
    .replace("推進役に判断させる", "推進役の判断")
    .replace("担当が人・監視条件が崩れた（次の一手を決める）", "人担当・監視外")
    .replace("チケットのある PR・Issue の変化", "既存PR・Issue")
    .replace("監視結果から進め方を見直す", "監視結果の確認")
    .replace("変化があった（数え直す）", "変化あり・再計数")
    .replace("止まったチケット", "停止中の仕事");
}

/** 定期のノードが次に動くまでの残り。間隔のうち過ぎた分を、カードの下の線の長さでも見せる */
function NextTick({ last, every }: { last: string; every: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  const left = Math.max(0, Math.ceil((Date.parse(last) + every - now) / 1000));
  return (
    <>
      <span className="wf-live num">{left > 0 ? `次まで ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}` : "まもなく"}</span>
      <span className="wf-clock" style={{ "--p": Math.min(1, 1 - (left * 1000) / every) } as CSSProperties} aria-hidden="true" />
    </>
  );
}

/** 階層を移る直前の様子。移った後の図と合わせて、潜る・戻る動きにする */
interface Leaving {
  ghost: HTMLElement;
  view: View;
  /** 潜る先のノードの枠（図の座標）。戻る時は null */
  into: Rect | null;
  /** 戻る時に、出てきたファンクションの id */
  outOf: string | null;
}

/** キーの並びに左右されない形にする（画面で組み直した図と、保存から読んだ図を比べるため） */
const canon = (v: unknown): unknown =>
  Array.isArray(v)
    ? v.map(canon)
    : v && typeof v === "object"
      ? Object.fromEntries(
          Object.entries(v)
            .filter(([, x]) => x !== undefined)
            .sort(([a], [b]) => (a < b ? -1 : 1))
            .map(([k, x]) => [k, canon(x)]),
        )
      : v;
const same = (a: Workflow, b: Workflow) => a === b || JSON.stringify(canon(a)) === JSON.stringify(canon(b));

// タブや設定との往復だけで編集を失わない。保存するまでは実行中の図に触れない。
export interface WorkflowDraft {
  draft: Workflow;
  base: Workflow;
  path: string[];
  selected: Selection;
}

export interface AutomationViewProps {
  resume?: WorkflowDraft;
  remember?(draft?: WorkflowDraft): void;
  snapshot: Snapshot;
  client: BelphClient;
  /** 受け入れ要件の結果（開発の段階のノードに、段階ごとの今の件数を出すのに使う） */
  checks: ChecksView | null;
  /** 開発ビューを開く（開発の段階のノードから、段階の設定と仕事の一覧へ行く） */
  onOpenDev(): void;
  /** 最初に選んでおくノード。そのノードがある階層を開く */
  focus?: string;
  editingOnly?: boolean;
}

/**
 * オートメーションの図: Automaton Engine が何を起点に何をするかを見て、組み替える。
 * 図は階層になっていて、1度に1つの階層だけを出す。ファンクションを開くと、その中の図に入る
 */
export default function AutomationView({ snapshot, client, checks, onOpenDev, focus, editingOnly = false, resume, remember }: AutomationViewProps) {
  // 段階を踏んでいる進行中の仕事の数（段階の並びは仕事ごとに違うので、段階ごとには数えない）
  const staged = buildPipeline(snapshot.tasks, snapshot.settings.phaseRules, checks).open.length;
  const { workflowCatalog, defaultWorkflow, engine } = snapshot;
  const specs = useMemo(() => new Map(workflowCatalog.kinds.map((s) => [s.kind, s])), [workflowCatalog]);
  const [draft, setDraft] = useState<Workflow>(resume?.draft ?? snapshot.workflow);
  const [base, setBase] = useState<Workflow>(resume?.base ?? snapshot.workflow);
  /** 今開いているファンクションまでの道（最上位は空） */
  const [path, setPath] = useState<string[]>(() => resume?.path ?? ancestors(snapshot.workflow, focus));
  const [selected, setSelected] = useState<Selection>(() => resume?.selected ?? (focus && snapshot.workflow.nodes.some((n) => n.id === focus) ? { type: "node", id: focus } : null));
  const [menuOpen, setMenuOpen] = useState(false);
  const helpOpen = selected?.type === "help";
  const panelOpen = selected !== null && selected.type !== "run";
  const [notice, setNotice] = useState<string | null>(null);
  const [linking, setLinking] = useState<{ from: string; port: string; x: number; y: number } | null>(null);
  const save = useAction();
  const canvasRef = useRef<HTMLDivElement>(null);
  const areaRef = useRef<HTMLDivElement>(null);
  const { view, fit, reveal, startPan } = useCanvasView(areaRef);
  /** 図を丸ごと入れ替えた回数。増えたら全体を出し直す */
  const [replaced, setReplaced] = useState(0);
  const dragRef = useRef<{ id: string; sx: number; sy: number; x0: number; y0: number; moved: boolean } | null>(null);
  const dirty = !same(draft, base);
  const newer = !same(snapshot.workflow, base);
  const conflict = dirty && newer && !same(draft, snapshot.workflow);
  useLayoutEffect(() => {
    remember?.(dirty ? { draft, base, path, selected } : undefined);
  }, [base, draft, dirty, path, remember, selected]);

  // 離れている間に保存が完了した場合も、同じ図なら未保存扱いを解除する。
  if (newer && !conflict) {
    setBase(snapshot.workflow);
    setDraft(snapshot.workflow);
  }

  const spec = (kind: NodeKind) => specs.get(kind)!;
  const node = (id: string) => draft.nodes.find((n) => n.id === id);
  const label = (id: string) => {
    const n = node(id);
    return n ? nameOf(n, spec(n.kind)) : id;
  };
  // 開いていたファンクションが消えたら（既定に戻す・ほかで保存された）、残っている所まで戻る
  const gone = path.findIndex((id) => node(id)?.kind !== "function");
  const open = gone < 0 ? path : path.slice(0, gone);
  const level = open[open.length - 1] ?? "";
  const positions = useMemo(() => childrenOf(draft, level), [draft, level]);
  const [{ offsets, textScale }, setLayout] = useState({ offsets: new Map<string, number>(), textScale: 1 });
  const here = positions.map(n => ({ ...n, y: n.y + (offsets.get(n.id) ?? 0) }));
  const flat = useMemo(() => {
    try {
      return flatten(draft);
    } catch {
      return { nodes: [], edges: [] };
    }
  }, [draft]);
  const inflow = useMemo(() => inflows(flat, specs), [flat, specs]);

  const heightOf = (n: WorkflowNode) => nodeHeight(draft, n, specs);
  const rectOf = (n: WorkflowNode): Rect => ({ x: n.x, y: n.y, w: NODE_W, h: heightOf(n) });

  const { runs, error: runsError, loading: loadingRuns } = useRuns(client);
  const { plays, replay, clear } = useRunLight(client, draft, specs, level);
  const [logOpen, setLogOpen] = useState(true);
  // 設定とログは同時に選ばない。選択した記録は別の行をポインタが横切っても図に残す。
  const pickedId = selected?.type === "run" ? selected.id : null;
  const [hoveredId, setHoveredId] = useState<number | null>(null);
  const list = runsOf(runs, level, pickedId);
  const traced = logOpen && !panelOpen ? runs.find((r) => r.id === (pickedId ?? hoveredId) && r.functions.includes(level)) : undefined;
  const trace = useMemo(() => {
    if (!traced) return null;
    const pb = playbackOf(traced, draft, specs, level);
    const end = nodeAt(draft, traced.steps[traced.steps.length - 1].node, level);
    return pb.nodes.length ? { nodes: new Set(pb.nodes.map((n) => n.id)), edges: new Set(pb.wires.map((w) => w.edge)), end: end?.id } : null;
  }, [traced, draft, specs, level]);
  // 実行中を優先して、その工程で最後に記録した仕事のログへ直接つなぐ。
  const latest = new Map<string, AutomationRun>();
  for (const r of list) {
    const at = nodeAt(draft, r.steps[r.steps.length - 1].node, level);
    if (at && !latest.has(at.id)) latest.set(at.id, r);
  }
  /** 今動いている AI。この階層で見えるノードごとに、今していること */
  const working = new Map<string, { id: number; title: string; action: string }[]>();
  for (const r of runs) {
    if (r.state !== "running") continue;
    const at = nodeAt(draft, r.steps[r.steps.length - 1].node, level);
    if (!at) continue;
    const line = lineOf(r, r.steps);
    const title = r.source === "flow" ? line.text : line.title;
    const action = r.source === "flow" ? line.text : `${line.title} · ${line.text}`;
    working.set(at.id, [...(working.get(at.id) ?? []), { id: r.id, title, action }]);
  }

  const leaving = useRef<Leaving | null>(null);
  const endDive = useRef<(() => void) | null>(null);

  const overviewMode = useRef(false);
  const fitAll = (explicit = false) => {
    const area = areaRef.current;
    if (!positions.length || !area) return null;
    const original = !overviewMode.current && !!level;
    const rows = positions.map(n => ({ id: n.id, ...rectOf(n) }));
    const gaps = original ? new Map<string, number>() : fitRows(rows, (area.clientHeight - FIT_PAD * 2) / MIN_AUTO_ZOOM);
    const layout = rows.map(r => ({ ...r, y: r.y + (gaps.get(r.id) ?? 0) }));
    const x = Math.min(...layout.map(r => r.x));
    const y = Math.min(...layout.map(r => r.y));
    const w = Math.max(...layout.map(r => r.x + r.w)) - x;
    const h = Math.max(...layout.map(r => r.y + r.h)) - y;
    const focusNode = selected?.type === "node" ? layout.find(r => r.id === selected.id) : undefined;
    const next = fit({ x, y, w, h }, original, focusNode, explicit);
    // 手動ズームでは文字・改行・端子の配置を再計算しない。
    if (!next) return null;
    setLayout({ offsets: gaps, textScale: 1 / Math.max(MIN_AUTO_ZOOM, next.z) });
    return { view: next, layout };
  };
  // 階層を開いた時は工程名の読める倍率で表示する。ノードを動かす間は倍率を保つ。
  // ファンクションを出入りした時は、そのノードの中へ潜る・外へ戻る動きでつなぐ
  useLayoutEffect(() => {
    if (areaRef.current) areaRef.current.scrollTop = areaRef.current.scrollLeft = 0;
    overviewMode.current = !!level && !focus;
    const fitted = fitAll();
    const from = leaving.current;
    leaving.current = null;
    clear();
    const area = areaRef.current;
    const canvas = canvasRef.current;
    if (!from || !fitted || !area || !canvas) return;
    const { view: to, layout } = fitted;
    const door = from.into ?? layout.find(n => n.id === from.outOf);
    if (!door) return;
    const outer = from.into ? from.view : to;
    const node = { x: outer.x + door.x * outer.z, y: outer.y + door.y * outer.z, w: door.w * outer.z, h: door.h * outer.z };
    endDive.current = playDive({ dir: from.into ? "in" : "out", area, canvas, ghost: from.ghost, node, outer, inner: from.into ? to : from.view });
  }, [level, replaced]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => () => endDive.current?.(), []);
  // パネル、ログ、ウィンドウのリサイズで見える領域が変わった時だけ再配置する。
  const fitRef = useRef(fitAll);
  useLayoutEffect(() => { fitRef.current = fitAll; });
  useLayoutEffect(() => {
    const area = areaRef.current;
    if (!area || typeof ResizeObserver === "undefined") return;
    let { clientWidth: w, clientHeight: h } = area;
    const observer = new ResizeObserver(() => {
      if (area.clientWidth === w && area.clientHeight === h) return;
      w = area.clientWidth;
      h = area.clientHeight;
      fitRef.current();
    });
    observer.observe(area);
    return () => observer.disconnect();
  }, []);

  // 選んだノードが、開いた設定パネルの裏や枠の外に隠れないようにする
  const selectedId = selected?.type === "node" ? selected.id : null;
  useLayoutEffect(() => {
    const n = here.find((x) => x.id === selectedId);
    if (n) reveal(rectOf(n));
  }, [selectedId]); // eslint-disable-line react-hooks/exhaustive-deps

  const update = (f: (wf: Workflow) => Workflow) => {
    setNotice(null);
    setDraft((wf) => f(wf));
  };
  const patchNode = (id: string, f: (n: WorkflowNode) => WorkflowNode) =>
    update((wf) => ({ ...wf, nodes: wf.nodes.map((n) => (n.id === id ? f(n) : n)) }));

  /** 階層を移る直前に、今の図の写しを取る */
  const leave = (into: Rect | null, outOf: string | null) => {
    endDive.current?.();
    if (canvasRef.current && canDive()) leaving.current = { ghost: ghostOf(canvasRef.current), view, into, outOf };
  };
  const enter = (id: string) => {
    const n = here.find(item => item.id === id);
    if (n) leave(rectOf(n), null);
    setHoveredId(null);
    const keepRun = pickedId !== null && traced?.functions.includes(id);
    if (!keepRun && window.innerHeight < 680) setLogOpen(false);
    setPath([...open, id]);
    if (!keepRun) setSelected(null);
    setMenuOpen(false);
  };
  const goTo = (depth: number) => {
    leave(null, open[depth]);
    setHoveredId(null);
    if (!depth) setLogOpen(true);
    setPath(open.slice(0, depth));
    if (pickedId === null) setSelected(null);
  };

  const linkProblem = (from: string, port: string, to: string, toPort = "in") => findLinkProblem(draft, specs, { from, port, to, toPort });

  const link = (from: string, port: string, to: string, toPort = "in") => {
    const problem = linkProblem(from, port, to, toPort);
    if (problem) return setNotice(problem);
    update((wf) => ({ ...wf, edges: [...wf.edges, { from, port, to, toPort }] }));
  };

  const unlink = (edge: WorkflowEdge) => {
    update((wf) => ({ ...wf, edges: wf.edges.filter((e) => !sameEdge(e, edge)) }));
    setSelected((s) => (s?.type === "edge" && sameEdge(s.edge, edge) ? null : s));
  };

  /** ノードを消す。ファンクションは中ごと、入口・出口はそれを使っていた外の線ごと消す */
  const removeNode = (id: string) => {
    update((wf) => {
      const n = wf.nodes.find((x) => x.id === id);
      const dead = new Set([id, ...descendants(wf, id).map((x) => x.id)]);
      const port = n && (n.kind === "fn_input" || n.kind === "fn_output") ? parentOf(n) : null;
      const usesPort = (e: WorkflowEdge) => port !== null && ((e.to === port && e.toPort === id) || (e.from === port && e.port === id));
      return { nodes: wf.nodes.filter((x) => !dead.has(x.id)), edges: wf.edges.filter((e) => !dead.has(e.from) && !dead.has(e.to) && !usesPort(e)) };
    });
    setSelected(null);
  };

  const addNode = (kind: NodeKind) => {
    const taken = new Set(draft.nodes.map((n) => n.id));
    let i = 1;
    while (taken.has(`${kind}_${i}`)) i++;
    // 入口のある工程は中央寄りの列に足す。左端だと接続元から戻る線が図の外にはみ出す。
    const area = areaRef.current;
    const left = (area?.scrollLeft ?? 0) - view.x;
    const center = (left + (area?.clientWidth ?? 0) / 2) / view.z;
    const column = spec(kind).inputs.length && here.map(n => n.x)
      .filter(x => x >= center && (x + NODE_W) * view.z <= left + (area?.clientWidth ?? 0) - 16)
      .sort((a, b) => a - b)[0];
    const x = column || Math.max(0, Math.round((40 + left) / view.z / GRID) * GRID);
    let y = Math.max(0, Math.round((60 + (areaRef.current?.scrollTop ?? 0) - view.y) / view.z / GRID) * GRID);
    // ほかのノードに重ならない所まで下へずらす
    const covered = () => here.some((n) => Math.abs(n.x - x) < NODE_W + 16 && y < n.y + heightOf(n) + 16 && n.y < y + NODE_H + 16);
    while (covered()) y += GRID * 6;
    const id = `${kind}_${i}`;
    const added: WorkflowNode = { id, kind, title: "", config: {}, x, y, enabled: true, ...(level ? { parent: level } : {}) };
    update((wf) => ({ ...wf, nodes: [...wf.nodes, added] }));
    setSelected({ type: "node", id });
    setMenuOpen(false);
  };

  const onSave = async () => {
    if (conflict || save.pending || !dirty) return;
    // 既定と同じなら保存を消し、既定の図の改善がそのまま届くようにする
    let saved: Workflow | null = null;
    const ok = await save.run(async () => {
      saved = await (same(draft, defaultWorkflow) ? client.resetWorkflow() : client.saveWorkflow(draft));
    });
    if (ok && saved) {
      setBase(saved);
      const result = saved;
      setDraft(current => current === draft ? result : current);
    }
  };

  // ---- 動かす・つなぐ ----

  const canvasPoint = (clientX: number, clientY: number) => {
    const r = canvasRef.current!.getBoundingClientRect();
    return { x: (clientX - r.left) / view.z, y: (clientY - r.top) / view.z };
  };

  const onNodePointerDown = (e: ReactPointerEvent, n: WorkflowNode) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest(".wf-port, button")) return;
    e.currentTarget.setPointerCapture?.(e.pointerId);
    dragRef.current = { id: n.id, sx: e.clientX, sy: e.clientY, x0: n.x, y0: node(n.id)!.y, moved: false };
  };
  const onNodePointerMove = (e: ReactPointerEvent) => {
    const d = dragRef.current;
    if (!d) return;
    const dx = e.clientX - d.sx;
    const dy = e.clientY - d.sy;
    if (!d.moved && Math.abs(dx) + Math.abs(dy) < 4) return;
    d.moved = true;
    const x = Math.max(0, Math.round((d.x0 + dx / view.z) / GRID) * GRID);
    const y = Math.max(0, Math.round((d.y0 + dy / view.z) / GRID) * GRID);
    patchNode(d.id, (n) => ({ ...n, x, y }));
  };
  const onNodePointerUp = (n: WorkflowNode) => {
    const d = dragRef.current;
    dragRef.current = null;
    if (d && !d.moved) setSelected({ type: "node", id: n.id });
  };

  const startLink = (e: ReactPointerEvent, from: string, port: string) => {
    e.stopPropagation();
    e.preventDefault();
    const p = canvasPoint(e.clientX, e.clientY);
    setLinking({ from, port, ...p });
    const move = (ev: PointerEvent) => setLinking((l) => (l ? { ...l, ...canvasPoint(ev.clientX, ev.clientY) } : l));
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      setLinking(null);
      const hit = document.elementFromPoint?.(ev.clientX, ev.clientY);
      const target = hit?.closest<HTMLElement>("[data-node-id]");
      if (!target?.dataset.nodeId) return;
      // 入口の点の上で離したらその入口へ、ノードの上なら最初の入口へ
      const b = node(target.dataset.nodeId);
      const first = b ? inPorts(draft, b, specs)[0]?.id : undefined;
      link(from, port, target.dataset.nodeId, hit?.closest<HTMLElement>("[data-in-port]")?.dataset.inPort ?? first ?? "in");
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
      const typing = (e.target as HTMLElement).closest?.("input, textarea, select");
      if (typing || (e.key !== "Delete" && e.key !== "Backspace")) return;
      if (selected?.type === "edge") unlink(selected.edge);
      if (selected?.type === "node") removeNode(selected.id);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // ---- 描く ----

  const width = Math.max(...here.map((n) => n.x + NODE_W), 600);
  const height = Math.max(...here.map((n) => n.y + heightOf(n)), 400);

  const outPoint = (n: WorkflowNode, port: string) => nodeOutPoint(draft, n, port, specs);

  /** 最後に働いた時刻と実行中。ファンクションは中のノードをまとめて出す */
  const lastWorked = (n: WorkflowNode): { text: string; running: boolean } | null => {
    const ids = n.kind === "function" ? descendants(draft, n.id).map((x) => x.id) : [n.id];
    const busy = working.get(n.id)?.length ?? 0;
    if (busy > 0 || ids.some((id) => engine.agents[id])) return { text: busy > 1 ? `${busy}件 実行中` : "実行中", running: true };
    const at = ids.map((id) => engine.nodes[id]).filter(Boolean).sort().pop();
    return at ? { text: formatTime(at), running: false } : null;
  };

  /** 定期のノードの、最後に動いた時刻と間隔（ミリ秒）。まだ動いた記録が無い・止めてある時は null */
  const clockOf = (n: WorkflowNode) => {
    if (n.kind !== "schedule" || !n.enabled || !snapshot.settings.autopilot) return null;
    const last = runs.filter((r) => r.steps[0]?.node === n.id).map((r) => r.lastAt).sort((a, b) => Date.parse(a) - Date.parse(b)).pop();
    const every = Number(n.config.every ?? 0) * (n.config.unit === "sec" ? 1000 : 60_000);
    return last && every > 0 ? { last, every } : null;
  };
  const onPick = (run: AutomationRun | null) => {
    setHoveredId(null);
    setMenuOpen(false);
    setSelected(run ? { type: "run", id: run.id } : null);
    setLogOpen(true);
    clear();
    if (run) replay(run);
  };

  /** 選んだノードの入口に流れてくる項目の種類（入口・出口・ファンクションは、つながっている線から） */
  const inflowOf = (n: WorkflowNode) => {
    if (inflow.has(n.id)) return inflow.get(n.id)!;
    const e = draft.edges.find((x) => x.to === n.id);
    return e ? wireFlow(draft, specs, inflow, e.from, e.port) : null;
  };

  const selectedNode = selected?.type === "node" ? node(selected.id) : undefined;
  const levelNode = level ? node(level) : undefined;
  const crumbs = [ROOT, ...open.map(label)];
  const watchDraft = !level && menuOpen ? withWatchBranch(draft, defaultWorkflow) : null;

  return (
    <div className={`automation${panelOpen ? " has-panel" : ""}`}>
      <div className="wf-main">
        <div className="wf-toolbar">
          <div className="wf-add">
            <button type="button" className="btn btn-s" aria-haspopup="menu" aria-expanded={menuOpen} onClick={() => { setSelected(null); setMenuOpen((o) => !o); }}>
              <Plus width={14} height={14} aria-hidden="true" />
              ノードを追加
            </button>
            {menuOpen && (
              <div className="wf-menu" role="menu" aria-label="追加するノード">
                {watchDraft && <div role="group" aria-label="監視と再開">
                  <p className="wf-menu-head">5分ごとにチケットの監視先だけを確認</p>
                  <button type="button" role="menuitem" className="wf-menu-item" onClick={() => {
                    update(() => watchDraft);
                    setPath(["organize", "waiting"]);
                    setMenuOpen(false);
                    setSelected(null);
                    setReplaced((n) => n + 1);
                  }}>PR・Issue の監視と自動再開を追加</button>
                </div>}
                {CATEGORIES.map((c) => (
                  <div key={c} role="group" aria-label={CATEGORY_LABEL[c]}>
                    <p className="wf-menu-head">{CATEGORY_LABEL[c]}</p>
                    {workflowCatalog.kinds
                      // 入口・出口は、ファンクションの中にだけ置ける
                      .filter((s) => s.category === c && (level || s.kind === "function" || s.category !== "structure"))
                      .map((s) => (
                        <button key={s.kind} type="button" role="menuitem" className="wf-menu-item" title={s.summary} onClick={() => addNode(s.kind)}>
                          {s.label}
                        </button>
                      ))}
                  </div>
                ))}
              </div>
            )}
          </div>
          <button type="button" className="btn btn-ghost btn-s" disabled={same(draft, defaultWorkflow)} onClick={() => (update(() => structuredClone(defaultWorkflow)), setReplaced((n) => n + 1))}>
            既定に戻す
          </button>
          <button type="button" className="btn btn-ghost btn-s wf-help-button" aria-label="この図について" title="この図について" aria-pressed={helpOpen} onClick={() => { setMenuOpen(false); setSelected(helpOpen ? null : { type: "help" }); }}>
            <CircleHelp width={14} height={14} aria-hidden="true" />
            <span>この図について</span>
          </button>
          <button type="button" className="btn btn-ghost btn-s" onClick={() => {
            overviewMode.current = !level || view.z >= 0.85;
            if (level && overviewMode.current && window.innerHeight < 680 && pickedId === null) setLogOpen(false);
            fitAll(true);
          }}>
            <Maximize width={14} height={14} aria-hidden="true" />
            {level && view.z < 0.85 ? "原寸で表示" : "全体を表示"}
          </button>
          <div className="wf-save">
            {dirty && <span role="status">{save.pending ? "保存中…" : "未保存"}</span>}
            <button type="button" className="btn btn-primary btn-s" aria-label="オートメーションを保存"
              disabled={!dirty || save.pending || conflict} onClick={() => void onSave()}>
              保存
            </button>
          </div>
        </div>
        {level && <nav className="wf-crumbs" aria-label="階層">
          {crumbs.map((name, depth) => (
            <Fragment key={depth}>
              {depth > 0 && <ChevronRight width={14} height={14} aria-hidden="true" />}
              {depth === crumbs.length - 1 ? (
                <span className="wf-crumb is-here" aria-current="page">
                  {name}
                </span>
              ) : (
                <button type="button" className="wf-crumb" onClick={() => goTo(depth)}>
                  {name}
                </button>
              )}
            </Fragment>
          ))}
        </nav>}
        {conflict && !save.pending && <div className="wf-conflict" role="alert">
          <strong>編集中に保存済みの図が更新されました</strong>
          <button type="button" className="link-btn" onClick={() => setBase(snapshot.workflow)}>下書きを残す（次の保存で上書き）</button>
          <button type="button" className="link-btn" onClick={() => {
            setDraft(snapshot.workflow);
            setBase(snapshot.workflow);
            setPath([]);
            setSelected(null);
            setReplaced(n => n + 1);
          }}>下書きを破棄して最新の図を開く</button>
        </div>}
        {(save.error || notice) && (
          <p className="inline-error wf-error" role="alert">
            {save.error ? `保存できませんでした: ${save.error}` : notice}
          </p>
        )}
        <div
          className={view.scrollable ? "wf-scroll wf-area is-scrollable" : "wf-scroll wf-area"}
          ref={areaRef}
          style={{ backgroundPosition: `${view.x}px ${view.y}px`, backgroundSize: `${20 * view.z}px ${20 * view.z}px` }}
          onPointerDown={(e) => e.button === 0 && !(e.target as HTMLElement).closest(".wf-node, .wf-edge") && startPan(e, () => setSelected(null))}
          onPointerDownCapture={() => { endDive.current?.(); setMenuOpen(false); }}
          onWheelCapture={() => endDive.current?.()}
        >
          <div data-level={level} className={`wf-canvas${trace ? " has-trace" : ""}`} ref={canvasRef} style={{ width, height, transform: `translate(${view.x}px, ${view.y}px) scale(${view.z})`, "--inv": 1 / view.z, "--read-scale": textScale } as CSSProperties}>
            <svg className="wf-edges" width={width} height={height} aria-hidden="true">
              {draft.edges.map((e, edgeIndex) => {
                const a = here.find((n) => n.id === e.from);
                const b = here.find((n) => n.id === e.to);
                if (!a || !b) return null;
                const p = outPoint(a, e.port);
                const q = inPoint(draft, b, e.toPort, specs);
                const d = curve(p.x, p.y, q.x, q.y);
                // 同じ出口から分岐する線には出口名を一度だけ描く。
                const outs = outPorts(draft, a, specs);
                const showLabel = outs.length > 1 && a.kind !== "function"
                  && draft.edges.findIndex(edge => edge.from === e.from && edge.port === e.port) === edgeIndex;
                const isSel = selected?.type === "edge" && sameEdge(selected.edge, e);
                const off = !a.enabled || !b.enabled;
                return (
                  <g key={`${e.from}:${e.port}:${e.to}:${e.toPort}`} data-incoming={selectedNode?.id === e.to || undefined}
                    className={`wf-edge${isSel ? " is-selected" : ""}${off ? " is-off" : ""}${trace?.edges.has(e) ? " on-trace" : ""}`}>
                    <path className="wf-edge-hit" d={d} onPointerDown={(ev) => (ev.stopPropagation(), setSelected({ type: "edge", edge: e }))} />
                    <path className="wf-edge-line" d={d} />
                    {showLabel && (
                      <text className="wf-edge-label" x={p.x + 10} y={p.y - 6} textAnchor="start">
                        {outs.find((x) => x.id === e.port)?.label ?? e.port}
                      </text>
                    )}
                  </g>
                );
              })}
              {linking &&
                (() => {
                  const a = here.find(n => n.id === linking.from);
                  if (!a) return null;
                  const p = outPoint(a, linking.port);
                  return <path className="wf-edge-line wf-edge-draft" d={curve(p.x, p.y, linking.x, linking.y)} />;
                })()}
            </svg>
            {here.map((n) => {
              const s = spec(n.kind);
              const live = lastWorked(n);
              const clock = clockOf(n);
              const isSel = selected?.type === "node" && selected.id === n.id;
              const ins = inPorts(draft, n, specs);
              const outs = outPorts(draft, n, specs);
              const h = heightOf(n);
              const wrapOutput = outs.length === 1 && ins.length >= 3;
              const name = nameOf(n, s);
              const endpoint = trace?.end === n.id ? traced : undefined;
              const recent = latest.get(n.id);
              const interrupted = recent?.state === "error" || recent?.state === "stopped";
              const active = recent?.state === "running" || (interrupted && !live?.running);
              const target = editingOnly ? undefined : endpoint ?? (!trace && active ? recent : undefined);
              const task = target && (target.taskId !== null ? `#${target.taskId}` : target.steps[target.steps.length - 1].items[0]?.match(/^#\d+/)?.[0]);
              // 過去の記録を選んだとき、その工程で今動く別件の件名や光を重ねない。
              const jobs = working.get(n.id);
              const running = target ? target.state === "running" : live?.running;
              const doing = running ? jobs : undefined;
              const selectedJob = target ? doing?.find(item => item.id === target.id) : doing?.[0];
              const activity = endpoint ? selectedJob?.action : doing?.map(item => item.action).join("\n");
              const subject = selectedJob?.title ?? (target && task ? lineOf(target, target.steps).title : undefined);
              const hint = target && target.state !== "running" ? target.result || RUN_LABEL[target.state] :
                activity ?? (n.kind === "stages" ? "段階を踏んでいる仕事 " + staged + "件" : summarize(draft, n, s, workflowCatalog));
              const category = n.kind === "function" ? s.label : CATEGORY_LABEL[s.category];
              const detail = subject ? subject.replace(/^#\d+ /, "")
                : n.kind === "stages" ? `段階を進行中 ${staged}件`
                : summarize(draft, n, s, workflowCatalog, "card");
              return (
                <div
                  key={n.id}
                  data-node-id={n.id}
                  data-state={target?.state}
                  title={name + "\n" + hint}
                  aria-description={hint}
                  className={`wf-node wf-${s.category} wf-kind-${n.kind}${isSel ? " is-selected" : ""}${n.enabled ? "" : " is-off"}${running ? " is-running" : ""}${trace?.nodes.has(n.id) ? " on-trace" : ""}`}
                  style={{ left: n.x, top: n.y, width: NODE_W, height: h }}
                  role="button"
                  tabIndex={0}
                  aria-pressed={isSel}
                  aria-label={`${n.kind === "function" ? s.label : CATEGORY_LABEL[s.category]} ${name}${n.enabled ? "" : "（無効）"}`}
                  onPointerDown={(e) => onNodePointerDown(e, n)}
                  onPointerMove={onNodePointerMove}
                  onPointerUp={() => onNodePointerUp(n)}
                  onFocus={(e) => e.currentTarget.matches(":focus-visible") && reveal(rectOf(n))}
                  onDoubleClick={(e) => !(e.target as HTMLElement).closest("button") && n.kind === "function" && enter(n.id)}
                  onKeyDown={(e) => e.target === e.currentTarget && (e.key === "Enter" || e.key === " ") && setSelected({ type: "node", id: n.id })}
                >
                  <div className="wf-node-head">
                    <span className={`wf-chip c-${s.category}`}>{category}</span>
                    {n.kind !== "function" && s.label !== category && s.label !== name && workflowCatalog.kinds.some(k => k.category === s.category && k.kind !== s.kind) &&
                      <span className="wf-kind" title={s.label}>{s.label}</span>}
                    {target ? (
                      <button
                        type="button"
                        className="wf-live wf-log-link num"
                        aria-label={`${name}の実行ログを${pickedId === target.id ? "閉じる" : "開く"}${task ? " " + task : ""} ${RUN_LABEL[target.state]}`}
                        aria-expanded={pickedId === target.id}
                        title={hint}
                        onClick={() => onPick(pickedId === target.id ? null : target)}
                      >
                        <span className={`wf-dot${target.state === "running" ? " is-running" : ""}`} aria-hidden="true" />
                        {!endpoint && target.state === "running" && doing && doing.length > 1 ? `${doing.length}件 ` :
                          task && task.length <= 7 ? task + " " : ""}{RUN_LABEL[target.state]}
                      </button>
                    ) : clock && !live?.running ? <NextTick {...clock} /> : live && (
                      <span className="wf-live num">
                        <span className={`wf-dot${live.running ? " is-running" : ""}`} aria-hidden="true" />
                        {live.text}
                      </span>
                    )}
                  </div>
                  <div className="wf-node-title">{name}</div>
                  <div className="wf-node-sub">
                    {detail && detail !== name && <span className={doing ? "wf-doing" : undefined} title={activity ?? hint}>{detail}</span>}
                    {n.kind === "stages" && (
                      <button type="button" className="wf-enter" aria-label="開発ビューで段階と仕事を見る" title="段階の並びは仕事ごとに決まります。開発ビューで仕事ごとの段階と受け入れ要件を見ます" onClick={onOpenDev}>
                        <Milestone width={12} height={12} aria-hidden="true" />
                        開発
                      </button>
                    )}
                    {n.kind === "function" && (
                      <button type="button" className="wf-enter" aria-label={`${name}の中を開く`} title="中を開く（ダブルクリックでも開く）" onClick={() => enter(n.id)}>
                        <FolderOpen width={12} height={12} aria-hidden="true" />
                        開く
                      </button>
                    )}
                  </div>
                  {ins.map((p, i) => (
                    <span key={p.id} data-in-port={p.id} className="wf-port wf-port-in" style={{ top: portY(n.kind, i, ins.length) }} title={p.label} aria-hidden="true">
                      {(ins.length > 1 || n.kind === "function") && <span className="wf-port-in-label" data-wide={i >= outs.length || undefined}>
                        {portCaption(p.label, i >= outs.length)}
                      </span>}
                    </span>
                  ))}
                  {outs.map((p, i) => (
                    <span
                      key={p.id}
                      className="wf-port wf-port-out"
                      style={{ top: portY(n.kind, i, outs.length) }}
                      title={`${p.label}（ドラッグしてつなぐ）`}
                      aria-hidden="true"
                      onPointerDown={(e) => startLink(e, n.id, p.id)}
                    >
                      {n.kind === "function" && <span className="wf-port-out-label" data-wrap={wrapOutput || undefined} data-wide={!ins.length || undefined}>
                        {portCaption(p.label, wrapOutput || !ins.length)}
                      </span>}
                    </span>
                  ))}
                </div>
              );
            })}
            <RunLight plays={plays} wf={draft} specs={specs} here={here} />
            {here.length === 0 && (
              <p className="wf-empty">
                まだ何もありません。「ノードを追加」から部品を置きます。「入口」「出口」を置くと、このファンクションを外のノードとつなげます。
              </p>
            )}
          </div>
        </div>
        {!editingOnly && <RunLog
          list={list}
          wf={draft}
          specs={specs}
          level={level}
          name={crumbs[crumbs.length - 1]}
          autopilot={snapshot.settings.autopilot}
          error={runsError}
          loading={loadingRuns}
          open={logOpen}
          onToggle={() => {
            setHoveredId(null);
            if (pickedId !== null) setSelected(null);
            setLogOpen(!logOpen);
          }}
          selected={pickedId}
          onSelect={onPick}
          onHover={(r) => setHoveredId(r?.id ?? null)}
          onEnter={(id) => { enter(id); setLogOpen(true); }}
        />}
      </div>
      <aside key={selectedNode?.id} className="wf-inspector" aria-label="ノードの設定" hidden={!panelOpen}>
        <button type="button" className="btn btn-ghost btn-icon wf-close" aria-label="パネルを閉じる" onClick={() => setSelected(null)}>
          <X width={16} height={16} aria-hidden="true" />
        </button>
        {selectedNode ? (
          <NodeInspector
            node={selectedNode}
            spec={spec(selectedNode.kind)}
            draft={draft}
            catalog={workflowCatalog}
            inflow={inflowOf(selectedNode)}
            fromEvent={fromEvent(flat, selectedNode.id)}
            label={label}
            lastWorked={lastWorked(selectedNode)}
            specs={specs}
            linkProblem={linkProblem}
            onPatch={(f) => patchNode(selectedNode.id, f)}
            onLink={link}
            onUnlink={unlink}
            onRemove={() => removeNode(selectedNode.id)}
            onOpen={() => enter(selectedNode.id)}
          />
        ) : selected?.type === "edge" ? (
          <div className="wf-insp">
            <h2>線</h2>
            <p className="settings-note">
              {label(selected.edge.from)}の「{outPorts(draft, node(selected.edge.from)!, specs).find((p) => p.id === selected.edge.port)?.label}」→{" "}
              {label(selected.edge.to)}
              {(() => {
                const ins = inPorts(draft, node(selected.edge.to)!, specs);
                return ins.length > 1 ? `の「${ins.find((x) => x.id === selected.edge.toPort)?.label}」` : "";
              })()}
            </p>
            <button type="button" className="btn btn-s" onClick={() => unlink(selected.edge)}>
              <X width={14} height={14} aria-hidden="true" />
              線を外す
            </button>
          </div>
        ) : levelNode ? (
          <div className="wf-insp">
            <h2>{label(level)}の中</h2>
            <p className="settings-note">
              ファンクション「{label(level)}」の中の図です。ここに置いた「入口」「出口」が、外から見たこのファンクションの入口・出口になります。
            </p>
            <ul className="wf-help">
              <li>上の階層の名前を押すと、外の図に戻ります</li>
              <li>中にファンクションを置いて、さらに階層にできます</li>
              <li>きっかけ（定期・出来事）は入口を通さずに、中から流れを始められます</li>
            </ul>
          </div>
        ) : (
          <div className="wf-insp">
            <h2>オートメーション</h2>
            <p className="settings-note">
              Automaton Engine が何を起点に何をするかの図です。保存するとエンジンはこの図のとおりに動きます。
            </p>
            <ul className="wf-help">
              <li>
                既定の図は「5分ごと → 収集 → 整理 → 遂行」です。収集は外で起きたことと新しい仕事を集め、整理はチケットごとに次の一手を決め、遂行は整理が回したチケットを、遂行の条件を満たしたものから実行役に作業させます
              </li>
              <li>収集・整理・遂行はファンクション（ノードの集まりを1つにまとめたノード）です。「開く」かダブルクリックで中の図に入り、中を組み替えられます</li>
              <li>チケットが止まった・エラーで終わった・レビューが終わったなどの出来事は、5分を待たずに整理の中のきっかけから流れます</li>
              <li>線には合図・チケット・GitHub の変化のどれかが流れます。条件はルールで「はい／いいえ」に分けます。トークンを使うのは AI エージェントだけです</li>
              <li>スクロールかピンチで拡大・縮小し、背景のドラッグで見る場所を動かします。「全体を表示」で全体に戻ります</li>
              <li>ノードはドラッグで動かせます。右の点から別のノードへドラッグするとつながります。線もノードも、選んで Delete で消せます</li>
              <li>「ノードを追加」のファンクションで、新しいまとまりを作れます。中に「入口」「出口」を置くと、外のノードとつなげます</li>
              <li>
                遂行の条件は、遂行の中の「遂行の条件」ノードで決めます（5時間枠の使用率と、足したルール）。満たすまでチケットは順番待ちになり、収集と整理は止まりません。次はノードに書かなくてもエンジンが守ります: 自動実行は{snapshot.settings.autopilot ? "ON" : "OFF"}・同時に動かす実行役は{snapshot.settings.maxParallel}件まで・5時間枠の使用率は
                {engine.rateLimitUtilization === null ? "まだ分からない" : `${Math.round(engine.rateLimitUtilization * 100)}%`}
                。同じ AI エージェントの二重起動の防止、実行中や完了のチケットを AI に渡さないことも、図に関わらず守ります
              </li>
            </ul>
          </div>
        )}
      </aside>
    </div>
  );
}

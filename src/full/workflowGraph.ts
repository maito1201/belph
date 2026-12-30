import type { Catalog, FieldSpec, ConfigValue, Flow, KindSpec, NodeCategory, NodeKind, Rule, Workflow, WorkflowEdge, WorkflowNode } from "../api/types";

/**
 * オートメーションの図を読むための、画面を持たない道具。
 * 図は階層になっている: ファンクションは中にノードの図を持ち、中の「入口」「出口」がそのファンクションの入口・出口になる。
 * 線を流れる項目の種類・輪は、ファンクションを平らに展開した図（エンジンがたどる図。workflow.rs の flatten と同じ）で見る
 */

export type Specs = Map<NodeKind, KindSpec>;
export interface Port {
  id: string;
  label: string;
}

export const CATEGORIES: NodeCategory[] = ["trigger", "data", "condition", "ai", "action", "structure"];
export const CATEGORY_LABEL: Record<NodeCategory, string> = { trigger: "きっかけ", data: "データ", condition: "条件", ai: "AI エージェント", action: "チケットの操作", structure: "階層" };

/** 有効な定期実行から GitHub の監視処理まで線がつながっているか。 */
export function watchSchedule(wf: Workflow): string | undefined {
  const flat = flatten(wf);
  const active = new Map(flat.nodes.filter((n) => n.enabled).map((n) => [n.id, n]));
  const reached = new Set(flat.nodes.filter((n) => n.enabled && n.kind === "schedule").map((n) => n.id));
  for (const id of reached) {
    const n = active.get(id)!;
    if (n.kind === "github_changes" || (n.kind === "find_tasks" && n.config.refresh_watches &&
        (!Array.isArray(n.config.statuses) || (n.config.statuses as string[]).includes("blocked")))) return;
    for (const edge of flat.edges) {
      if (edge.from === id && active.has(edge.to)) reached.add(edge.to);
    }
  }
  return "定期監視なし · オートメーションで設定";
}

/** 定期収集を独自に組んだ図に、監視先だけを読む経路を足す。既存の収集・実行役には触れない。 */
export function withWatchBranch(wf: Workflow, defaults: Workflow): Workflow | null {
  const existing = new Map(wf.nodes.map((n) => [n.id, n]));
  if (wf.nodes.some((n) => n.kind === "github_changes" || (n.kind === "find_tasks" && n.config.refresh_watches))) return null;
  const required = ["organize", "execute", "stopped", "pushable", "push_cap", "st_push", "hand_off", "pushing", "o_run"];
  for (const id of required) {
    const n = existing.get(id);
    const d = defaults.nodes.find((m) => m.id === id);
    if (!n?.enabled || n.kind !== d?.kind || n.parent !== d.parent) return null;
  }
  const ids = new Set(defaults.nodes.filter((n) => n.parent === "waiting" || ["waiting", "st_in"].includes(n.id)).map((n) => n.id));
  if ([...ids].some((id) => existing.has(id))) return null;
  const cap = existing.get("push_cap")!;
  const rules = cap.config.rules as Rule[] | undefined;
  if (!rules?.some((r) => r.field === "pushes" && r.op === "lt") || cap.config.match === "any") return null;
  const limited = rules.some((r) => r.field === "watch_reviews");
  const nodes = wf.nodes.map((n) => n !== cap || limited ? n : {
    ...cap, title: cap.title === "AI が再開させたのが2回未満？" ? "再開・監視結果の再判断がそれぞれ2回未満？" : cap.title,
    config: { ...cap.config, rules: [...rules, { field: "watch_reviews", op: "lt", value: 2 }] },
  });
  for (const original of defaults.nodes.filter((n) => ids.has(n.id))) {
    const n = structuredClone(original);
    if (n.id === "waiting") {
      n.title = "監視中の PR・Issue を確認して再開する";
      n.y = Math.max(...wf.nodes.filter((m) => m.parent === "organize").map((m) => m.y)) + 180;
    }
    if (n.id === "w_tick") {
      n.kind = "schedule";
      n.config = { every: 5, unit: "min" };
    }
    if (n.id === "blocked") {
      n.title = "監視中の PR・Issue を確認";
      n.config = { ...n.config, refresh_watches: true };
    }
    nodes.push(n);
  }
  const edges = [...wf.edges, ...defaults.edges.filter((e) => ids.has(e.from))];
  return { nodes, edges };
}

/** 階層を作るだけで、自分では働かない部品 */
export const isStructure = (kind: NodeKind) => kind === "function" || kind === "fn_input" || kind === "fn_output";
export const parentOf = (n: WorkflowNode) => n.parent ?? "";
export const sameEdge = (a: WorkflowEdge, b: WorkflowEdge) => a.from === b.from && a.port === b.port && a.to === b.to && a.toPort === b.toPort;

const find = (wf: Workflow, id: string) => wf.nodes.find((n) => n.id === id);

/** ファンクションの中（すぐ下）のノード */
export const childrenOf = (wf: Workflow, id: string) => wf.nodes.filter((n) => parentOf(n) === id);

/** ファンクションの中の全部のノード（中のファンクションの中も） */
export function descendants(wf: Workflow, id: string): WorkflowNode[] {
  const kids = childrenOf(wf, id);
  return kids.concat(kids.filter((k) => k.kind === "function").flatMap((k) => descendants(wf, k.id)));
}

// ---- 設定の値（無ければ既定） ----

export function value(node: WorkflowNode, f: FieldSpec): ConfigValue | undefined {
  const v = node.config[f.key];
  switch (f.kind.type) {
    case "number":
      return typeof v === "number" ? v : f.kind.default;
    case "bool":
      return typeof v === "boolean" ? v : f.kind.default;
    case "select":
      return typeof v === "string" ? v : f.kind.default;
    case "choices":
      return Array.isArray(v) ? v : f.kind.default;
    case "text":
      return typeof v === "string" ? v : f.kind.default;
    case "rules":
      return Array.isArray(v) ? v : [];
  }
}

const num = (node: WorkflowNode, spec: KindSpec, key: string) => value(node, spec.fields.find((f) => f.key === key)!) as number;
export const str = (node: WorkflowNode, spec: KindSpec, key: string) => value(node, spec.fields.find((f) => f.key === key)!) as string;
const list = (node: WorkflowNode, spec: KindSpec, key: string) => value(node, spec.fields.find((f) => f.key === key)!) as string[];

function optionLabel(spec: KindSpec, key: string, v: string): string {
  const f = spec.fields.find((x) => x.key === key)!;
  const options = f.kind.type === "select" || f.kind.type === "choices" ? f.kind.options : [];
  return options.find(([o]) => o === v)?.[1] ?? v;
}

/** 画面に出す名前。付けていなければ、出来事は選んだ出来事、それ以外は部品の名前 */
// 既定の工程の縮小表示。名前を変更した場合は既定の意味を流用せず、種類を示す。
const compactTitles = new Map([
  ["5分ごとの合図", "定期"], ["チャットで収集を頼まれた", "依頼"],
  ["GitHub で前回から変わったこと", "差分"], ["チケットの無い PR・Issue の変化？", "未登録"],
  ["GitHub の変化", "変更"], ["変化が無かった", "変化なし"],
  ["収集役: 新しい仕事を拾ってチケットにする", "起票"], ["5分ごとの見回り", "巡回"],
  ["GitHub の変化に応じる", "更新"], ["待っていたことが起きた仕事を再開させる", "再開"],
  ["新しい仕事を始める（踏む段階を決めてから）", "着手"], ["PR レビューを回す", "PR確認"],
  ["止まった仕事の次の一手を決める", "判断"], ["エラーで止まった仕事をやり直す", "再試行"],
  ["推進役に判断させる", "推進役"], ["静かな時に、進められることを探す", "探索"],
  ["実行役に作業させるチケット", "実行へ"], ["PR の修正が終わったらすぐ見る", "修正後"],
  ["遂行の条件を満たすまで待つ", "待機"], ["再開の指示に、今の段階と残りの受け入れ要件を添える", "段階"],
  ["実行役: チケットの会話で作業する", "実行役"],
]);
const compactKinds: Record<NodeCategory, string> = {
  trigger: "起点", data: "データ", condition: "条件", ai: "AI", action: "操作", structure: "工程",
};

export function compactName(name: string, spec: KindSpec): string {
  return compactTitles.get(name) ?? (name.length <= 3 && !/^\d+$/.test(name) ? name :
    spec.label.length <= 3 ? spec.label : compactKinds[spec.category]);
}

export const nameOf = (n: WorkflowNode, spec: KindSpec) =>
  n.title.trim() || (n.kind === "event" ? optionLabel(spec, "event", str(n, spec, "event")) : spec.label);

// ---- 入口と出口 ----

/** ファンクションの中に置いた入口か出口を、中の図で上にあるものから並べる（外から見た点の並びが、中の並びと同じになる） */
const boundary = (wf: Workflow, n: WorkflowNode, specs: Specs, kind: NodeKind): Port[] =>
  childrenOf(wf, n.id)
    .filter((c) => c.kind === kind)
    .sort((a, b) => a.y - b.y || a.x - b.x)
    .map((c) => ({ id: c.id, label: nameOf(c, specs.get(c.kind)!) }));

/** ノードの出口。ファンクションの出口は、中に置いた「出口」 */
export const outPorts = (wf: Workflow, n: WorkflowNode, specs: Specs): Port[] => (n.kind === "function" ? boundary(wf, n, specs, "fn_output") : specs.get(n.kind)!.ports);

/** ノードの入口。ファンクションの入口は、中に置いた「入口」 */
export const inPorts = (wf: Workflow, n: WorkflowNode, specs: Specs): Port[] => (n.kind === "function" ? boundary(wf, n, specs, "fn_input") : specs.get(n.kind)!.inputs);

// ---- 図の座標（ノードの左上が x, y。線は出口の点から入口の点へ引く） ----

export const NODE_W = 208;
export const NODE_H = 96;
/** ファンクションは、入口・出口の名前をカードの中に1行ずつ並べる（この高さから下） */
const FN_PORTS_TOP = 84;
const FN_ROW = 22;

export interface Point {
  x: number;
  y: number;
}

/** 入口・出口の点の高さ（ノードの上端から）。ファンクションは名前の行に合わせ、ほかは等間隔 */
export const portY = (kind: NodeKind, i: number, n: number) => (kind === "function" ? FN_PORTS_TOP + FN_ROW * i + FN_ROW / 2 : (NODE_H * (i + 1)) / (n + 1));

/** ノードの高さ。ファンクションは、入口・出口の多い方の行数だけ伸びる */
export const heightOf = (wf: Workflow, n: WorkflowNode, specs: Specs) =>
  n.kind === "function" ? Math.max(NODE_H, FN_PORTS_TOP + FN_ROW * Math.max(inPorts(wf, n, specs).length, outPorts(wf, n, specs).length) + 8) : NODE_H;

/** 出口の点（ノードの右の辺）。無い出口は最初の出口の位置 */
export function outPoint(wf: Workflow, n: WorkflowNode, port: string, specs: Specs): Point {
  const ports = outPorts(wf, n, specs);
  const i = Math.max(0, ports.findIndex((p) => p.id === port));
  return { x: n.x + NODE_W, y: n.y + portY(n.kind, i, ports.length) };
}

/** 入口の点（ノードの左の辺）。無い入口は最初の入口の位置 */
export function inPoint(wf: Workflow, n: WorkflowNode, port: string, specs: Specs): Point {
  const ports = inPorts(wf, n, specs);
  const i = Math.max(0, ports.findIndex((p) => p.id === port));
  return { x: n.x, y: n.y + portY(n.kind, i, ports.length) };
}

/** 2点を結ぶ線の制御点の、横の張り出し */
const bend = (x1: number, x2: number) => Math.max(40, Math.abs(x2 - x1) / 2);

/** 2点を結ぶ線（SVG の path）。出口から右へ出て、入口へ左から入る */
export function curve(x1: number, y1: number, x2: number, y2: number): string {
  const dx = bend(x1, x2);
  return `M${x1},${y1} C${x1 + dx},${y1} ${x2 - dx},${y2} ${x2},${y2}`;
}

/** 3次ベジェの長さ（細かい折れ線にして足す）。線の上を一定の速さで動かす時間を決めるのに使う */
export function bezierLength(p0: Point, c1: Point, c2: Point, p3: Point): number {
  const STEPS = 48;
  const at = (t: number, a: number, b: number, c: number, d: number) => {
    const u = 1 - t;
    return u * u * u * a + 3 * u * u * t * b + 3 * u * t * t * c + t * t * t * d;
  };
  let len = 0;
  let px = p0.x;
  let py = p0.y;
  for (let i = 1; i <= STEPS; i++) {
    const t = i / STEPS;
    const x = at(t, p0.x, c1.x, c2.x, p3.x);
    const y = at(t, p0.y, c1.y, c2.y, p3.y);
    len += Math.hypot(x - px, y - py);
    px = x;
    py = y;
  }
  return len;
}

/** curve が引く線の長さ */
export function curveLength(x1: number, y1: number, x2: number, y2: number): number {
  const dx = bend(x1, x2);
  return bezierLength({ x: x1, y: y1 }, { x: x1 + dx, y: y1 }, { x: x2 - dx, y: y2 }, { x: x2, y: y2 });
}

/** from から to へ引いた最初の線の両端（同じ階層にあり、線でつながっている時だけ） */
export function wireEnds(wf: Workflow, specs: Specs, from: string, to: string): { out: Point; in: Point } | null {
  const a = find(wf, from);
  const b = find(wf, to);
  const e = wf.edges.find((x) => x.from === from && x.to === to);
  if (!a || !b || !e || parentOf(a) !== parentOf(b)) return null;
  return { out: outPoint(wf, a, e.port, specs), in: inPoint(wf, b, e.toPort, specs) };
}

// ---- 平らに展開する ----

const MAX_DEPTH = 300;

/** 自分と、自分が入っているファンクションが全部有効か */
function alive(wf: Workflow, n: WorkflowNode): boolean {
  let at: WorkflowNode | undefined = n;
  for (let i = 0; at && i <= wf.nodes.length; i++) {
    if (!at.enabled) return false;
    if (!parentOf(at)) return true;
    at = find(wf, parentOf(at));
  }
  return false;
}

/** 入口 (to, toPort) につないだ線が最後に届く、働く部品の入口。ファンクションの入口・出口は通り抜ける。輪なら投げる */
export function targets(wf: Workflow, to: string, toPort: string, depth = 0): { id: string; port: string }[] {
  if (depth > MAX_DEPTH) throw new Error("ファンクションの入口と出口だけで線が輪になっています");
  const n = find(wf, to);
  if (!n) return [];
  let through: WorkflowEdge[] = [];
  if (n.kind === "function") {
    const inp = childrenOf(wf, n.id).find((c) => c.kind === "fn_input" && c.id === toPort);
    if (inp && alive(wf, inp)) through = wf.edges.filter((e) => e.from === inp.id);
  } else if (n.kind === "fn_output") {
    if (alive(wf, n)) through = wf.edges.filter((e) => e.from === parentOf(n) && e.port === n.id);
  } else if (n.kind !== "fn_input") {
    return [{ id: to, port: toPort }];
  }
  return through.flatMap((e) => targets(wf, e.to, e.toPort, depth + 1));
}

/** 出口 (from, port) から出る線の元になる、働く部品の出口。ファンクションの入口・出口はさかのぼる */
export function sources(wf: Workflow, from: string, port: string, depth = 0): { id: string; port: string }[] {
  if (depth > MAX_DEPTH) return [];
  const n = find(wf, from);
  if (!n) return [];
  let through: WorkflowEdge[] = [];
  if (n.kind === "function") through = wf.edges.filter((e) => e.to === port && find(wf, port)?.kind === "fn_output");
  else if (n.kind === "fn_input") through = wf.edges.filter((e) => e.to === parentOf(n) && e.toPort === n.id);
  else if (n.kind !== "fn_output") return [{ id: from, port }];
  return through.flatMap((e) => sources(wf, e.from, e.port, depth + 1));
}

/** 階層を平らに展開した図: 働く部品と、それをつなぐ線だけ（エンジンがたどる図） */
export function flatten(wf: Workflow): Workflow {
  const edges: WorkflowEdge[] = [];
  for (const e of wf.edges) {
    const a = find(wf, e.from);
    if (!a || isStructure(a.kind)) continue;
    for (const t of targets(wf, e.to, e.toPort)) {
      const edge = { from: e.from, port: e.port, to: t.id, toPort: t.port };
      if (!edges.some((x) => sameEdge(x, edge))) edges.push(edge);
    }
  }
  const nodes = wf.nodes.filter((n) => !isStructure(n.kind)).map((n) => ({ ...n, enabled: alive(wf, n) }));
  return { nodes, edges };
}

// ---- 線を流れる項目（平らな図で見る） ----

/** チケットを流す出来事（ほかの出来事は合図を流す）。workflow.rs の event_flow と同じ */
const TASK_EVENTS = ["arrived", "settled", "run_error", "review_done", "fix_done"];

/** 働く部品の出口から出る項目の種類。入口に何も来ていない条件は null */
function portFlow(specs: Specs, inflow: Map<string, Flow>, from: WorkflowNode, port: string): Flow | null {
  const p = specs.get(from.kind)!.ports.find((x) => x.id === port);
  if (!p) return null;
  if (p.out.type === "fixed") return p.out.flow;
  if (p.out.type === "same") return inflow.get(from.id) ?? null;
  const ev = (from.config.event as string | undefined) ?? "settled";
  return TASK_EVENTS.includes(ev) ? "tasks" : "tick";
}

/** 働く部品ごとに、入口に流れてくる項目の種類（線をきっかけから順にたどる） */
export function inflows(flat: Workflow, specs: Specs): Map<string, Flow> {
  const out = new Map<string, Flow>();
  for (let pass = 0; pass <= flat.nodes.length; pass++) {
    let changed = false;
    for (const e of flat.edges) {
      const a = find(flat, e.from);
      if (!a || out.has(e.to) || e.toPort !== "in") continue;
      const f = portFlow(specs, out, a, e.port);
      if (f) {
        out.set(e.to, f);
        changed = true;
      }
    }
    if (!changed) break;
  }
  return out;
}

/** 階層の図の出口 (from, port) から出る線を流れる項目の種類。まだ何も流れてこないなら null */
export function wireFlow(wf: Workflow, specs: Specs, flows: Map<string, Flow>, from: string, port: string): Flow | null {
  for (const s of sources(wf, from, port)) {
    const n = find(wf, s.id);
    const f = n && portFlow(specs, flows, n, s.port);
    if (f) return f;
  }
  return null;
}

/** 平らな図に輪があるか */
function hasCycle(flat: Workflow): boolean {
  const indeg = new Map(flat.nodes.map((n) => [n.id, 0]));
  for (const e of flat.edges) indeg.set(e.to, (indeg.get(e.to) ?? 0) + 1);
  const ready = [...indeg].filter(([, d]) => d === 0).map(([id]) => id);
  let done = 0;
  while (ready.length) {
    const id = ready.pop()!;
    done++;
    for (const e of flat.edges) {
      if (e.from !== id) continue;
      const d = indeg.get(e.to)! - 1;
      indeg.set(e.to, d);
      if (d === 0) ready.push(e.to);
    }
  }
  return done < flat.nodes.length;
}

const FLOW_LABEL: Record<Flow, string> = { tick: "合図", tasks: "チケット", changes: "GitHub の変化" };
export const flowLabel = (f: Flow) => FLOW_LABEL[f];

/** つなげるか。つなげなければ理由（保存の時に workflow.rs の validate が同じことを確かめる） */
export function linkProblem(wf: Workflow, specs: Specs, edge: WorkflowEdge): string | null {
  const { from, port, to, toPort } = edge;
  const a = find(wf, from);
  const b = find(wf, to);
  if (!a || !b || from === to) return "同じノードにはつなげません";
  const nameA = nameOf(a, specs.get(a.kind)!);
  const nameB = nameOf(b, specs.get(b.kind)!);
  if (parentOf(a) !== parentOf(b)) return `${nameA}と${nameB}は別のファンクションの中にあります（入口・出口を通してつなぎます）`;
  if (!outPorts(wf, a, specs).some((x) => x.id === port)) return "出口がありません";
  if (b.kind === "fn_input") return `${nameB}はファンクションの入口なので、中からは線を受け取れません`;
  if (specs.get(b.kind)!.input === "none") return `${nameB}はきっかけなので、線を受け取れません`;
  if (!inPorts(wf, b, specs).some((x) => x.id === toPort)) return `${nameB}に入口「${toPort}」はありません`;
  if (wf.edges.some((e) => sameEdge(e, edge))) return "すでにつながっています";
  // 項目の種類と輪は、線の先にある働く部品で確かめる
  const flows = inflows(flatten(wf), specs);
  const f = wireFlow(wf, specs, flows, from, port);
  let after: Workflow;
  try {
    after = flatten({ ...wf, edges: [...wf.edges, edge] });
    for (const t of targets(wf, to, toPort)) {
      const n = find(wf, t.id)!;
      const s = specs.get(n.kind)!;
      const name = nameOf(n, s);
      const worker = n.kind === "agent" && str(n, s, "session") === "task";
      if (f === "tick" && (s.input === "items" || worker)) return `${name}はチケットか GitHub の変化を受け取ります（${nameA}からは${FLOW_LABEL[f]}が流れます）`;
      const now = flows.get(n.id);
      if (f && now && (n.kind === "filter" || n.kind === "gate") && t.port === "in" && now !== f) return `${name}にはすでに${FLOW_LABEL[now]}が流れています。条件には同じ種類の項目だけをつなげます`;
    }
  } catch {
    return "つなぐと線が輪になります";
  }
  return hasCycle(after) ? "つなぐと線が輪になります" : null;
}

/** どの線もこの出来事から（条件を通って）届くなら、その出来事。その出来事にだけある項目（エラー文・レビューの結論など）で分けられる */
export function fromEvent(flat: Workflow, id: string): string | null {
  const ins = flat.edges.filter((e) => e.to === id);
  const events = ins.map((e) => {
    const a = find(flat, e.from);
    if (a?.kind === "event") return (a.config.event as string | undefined) ?? "settled";
    return a?.kind === "filter" || a?.kind === "gate" ? fromEvent(flat, a.id) : null;
  });
  return events.length > 0 && events.every((ev) => ev !== null && ev === events[0]) ? events[0] : null;
}

// ---- カードに出す文 ----

/** ルール1つを読める文にする（例: 前進がないまま再開させた回数 が 2回 より小さい） */
export function ruleText(r: Rule, catalog: Catalog): string {
  const f = catalog.fields.find((x) => x.key === r.field);
  const op = catalog.ops.find(([o]) => o === r.op)?.[1] ?? r.op;
  if (!f) return `${r.field} ${op}`;
  switch (f.value.type) {
    case "bool":
      return `${f.label} ${op}`;
    case "number":
      return `${f.label} が ${r.value ?? 0}${f.value.unit} ${op}`;
    case "text":
      return `${f.label} が「${r.value ?? ""}」${op}`;
    case "select": {
      const options = f.value.options;
      const picked = Array.isArray(r.value) ? r.value : [];
      return `${f.label} が ${picked.map((v) => options.find(([o]) => o === v)?.[1] ?? v).join("・") || "（なし）"} ${op}`;
    }
  }
}

/** 後ろに渡す一言の書き出し */
const noteLine = (node: WorkflowNode) => (typeof node.config.note === "string" ? node.config.note.trim().split("\n")[0] : "");

/** ノードの設定を1行に縮める（カードに出す）。名前と同じになる時は後ろに渡す一言を出す */
export function summarize(wf: Workflow, node: WorkflowNode, spec: KindSpec, catalog: Catalog): string {
  switch (node.kind) {
    case "function": {
      // 中にきっかけがあれば、外から線が来なくても中から流れが始まる
      const inside = descendants(wf, node.id).filter((n) => !isStructure(n.kind));
      const triggers = inside.filter((n) => n.kind === "schedule" || n.kind === "event").length;
      return `ノード ${inside.length}個${triggers ? ` · きっかけ ${triggers}つ` : ""}`;
    }
    case "fn_input":
      return "外からここへ流れてくる";
    case "fn_output":
      return "ここから外へ流れる";
    case "schedule": {
      const every = `${num(node, spec, "every")}${optionLabel(spec, "unit", str(node, spec, "unit"))}ごと`;
      return every === nameOf(node, spec) ? noteLine(node) : every;
    }
    case "event":
      if (str(node, spec, "event") === "settled") return list(node, spec, "statuses").map((s) => optionLabel(spec, "statuses", s)).join("・");
      return node.title.trim() ? optionLabel(spec, "event", str(node, spec, "event")) : noteLine(node);
    case "find_tasks":
      if (node.config.refresh_watches) return "チケットの監視先だけを確認";
      return list(node, spec, "statuses").map((s) => optionLabel(spec, "statuses", s)).join("・") || "状態を選んでいません";
    case "github_changes": {
      const flags = spec.fields.filter((f) => f.kind.type === "bool");
      return `見る変化 ${flags.filter((f) => value(node, f)).length}/${flags.length}`;
    }
    case "filter": {
      const rules = value(node, spec.fields.find((f) => f.key === "rules")!) as Rule[];
      if (!rules.length) return "ルールなし（すべて満たす）";
      return rules.map((r) => ruleText(r, catalog)).join(str(node, spec, "match") === "any" ? " または " : " かつ ");
    }
    case "agent": {
      const first = str(node, spec, "prompt").trim().split("\n")[0];
      if (str(node, spec, "session") === "task") return `チケットの会話で作業させる · ${first || "Belph の最初の指示"}`;
      return `道具 ${list(node, spec, "tools").length}つ · ${first || "指示なし"}`;
    }
    case "task_action":
      return optionLabel(spec, "op", str(node, spec, "op"));
    case "counter":
      return `${num(node, spec, "times")}回続いたら流す`;
    case "stages":
      // 段階の並びは設定が持つ。カードには図の側（AutomationView）が今の並びを出す
      return "設定した段階の並びに沿って進める";
    case "gate": {
      const rules = value(node, spec.fields.find((f) => f.key === "rules")!) as Rule[];
      const more = rules.map((r) => ruleText(r, catalog)).join(str(node, spec, "match") === "any" ? " または " : " かつ ");
      return `空きがある · 使用率 ${num(node, spec, "rate_ceiling")}% 未満${more ? ` · ${more}` : ""}`;
    }
  }
}

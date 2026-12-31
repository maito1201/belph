import { useEffect, useState } from "react";
import type { BelphClient } from "../api/client";
import type { AutomationRun, KindSpec, RunStep, Workflow, WorkflowEdge, WorkflowNode } from "../api/types";
import { curveLength, inPoint, nameOf, outPoint, parentOf, type Specs } from "./workflowGraph";

/**
 * オートメーションの実行の記録を、今見ている階層の図とログに出す形にする。
 * 記録は働く部品（平らな図）で残っているので、階層の図では「その部品が入っているファンクション」と「通った線」に読み替える
 */

/** 1つの階層に出す件数 */
export const RUNS_SHOWN = 30;
export const RUN_LABEL: Record<AutomationRun["state"], string> = {
  running: "実行中", done: "完了", quiet: "変わりなし", error: "エラー", stopped: "中断",
};

// ---- 読む ----

/** 記録を読み、増えた・進んだ分を受け取り続ける */
export function useRuns(client: BelphClient) {
  const [byId, setById] = useState<Map<number, AutomationRun>>(() => new Map());
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    let alive = true;
    // 一覧を読んでいる間に届いた分は、一覧より新しい
    const gone = new Set<number>();
    const off = client.listen("automation-run", ({ run, removed }) => {
      if (removed !== null) gone.add(removed);
      setById((m) => {
        const next = new Map(m).set(run.id, run);
        if (removed !== null) next.delete(removed);
        return next;
      });
    });
    off
      .then(() => client.getAutomationRuns())
      .then((list) => alive && setById((m) => new Map([...list.filter((r) => !gone.has(r.id)).map((r) => [r.id, r] as const), ...m])))
      .catch((e: unknown) => alive && setError(String(e)))
      .finally(() => { if (alive) setLoading(false); });
    return () => {
      alive = false;
      void off.then((f) => f());
    };
  }, [client]);
  return { runs: [...byId.values()], error, loading };
}

/** 階層 level の記録。動いている物を先に、あとは新しい順 */
export function runsOf(runs: AutomationRun[], level: string, selected: number | null = null): AutomationRun[] {
  const ordered = runs
    .filter((r) => r.functions.includes(level))
    .sort((a, b) => Number(b.state === "running") - Number(a.state === "running") || Date.parse(b.lastAt) - Date.parse(a.lastAt) || b.id - a.id);
  const list = ordered.slice(0, RUNS_SHOWN);
  // 階層を戻った時や新着が来た時も、読みかけの記録を図だけに残さない。
  const pinned = ordered.find((r) => r.id === selected);
  if (pinned && !list.includes(pinned)) list[list.length - 1] = pinned;
  return list;
}

// ---- 階層に読み替える ----

const find = (wf: Workflow, id: string) => wf.nodes.find((n) => n.id === id);

/** 部品 id を階層 level で見た時のノード（level の中に直に無ければ、それが入っているファンクション）。level の外なら null */
export function nodeAt(wf: Workflow, id: string, level: string): WorkflowNode | null {
  let n = find(wf, id);
  for (let i = 0; n && i <= wf.nodes.length; i++) {
    if (parentOf(n) === level) return n;
    n = find(wf, parentOf(n));
  }
  return null;
}

/** 「収集役: 新しい仕事を拾って…」のように、役の名前と説明でできた名前は、役の名前だけにする */
export const shortName = (name: string) => name.split(/[:：（]/)[0].trim() || name;

/** 階層 level で見た、通った所の並び。同じファンクションの中を続けて通った分は1つにまとめる */
export interface Stop {
  id: string;
  name: string;
  isFunction: boolean;
  steps: RunStep[];
}
export function stopsOf(run: AutomationRun, wf: Workflow, specs: Specs, level: string): Stop[] {
  const out: Stop[] = [];
  for (const s of run.steps) {
    const n = nodeAt(wf, s.node, level);
    if (!n) continue;
    const seen = out.find((x) => x.id === n.id);
    if (seen) seen.steps.push(s);
    else out.push({ id: n.id, name: nameOf(n, specs.get(n.kind) as KindSpec), isFunction: n.kind === "function", steps: [s] });
  }
  return out;
}

/** 通った部品のうち、結果を代表する物。何かを動かした最後の部品、無ければ最後に結果の出た部品 */
export function keyStep(steps: RunStep[]): RunStep | null {
  const back = [...steps].reverse();
  return back.find((s) => s.acted) ?? back.find((s) => s.result) ?? null;
}

/** 部品1つの結果の文 */
export const stepText = (s: RunStep) => {
  const name = shortName(s.name);
  return s.result ? `${name}${/[？?]$/.test(name) ? " " : ": "}${s.result}` : name;
};

export interface Line {
  /** 何が動いたか（きっかけ・AI の役・チケット） */
  title: string;
  /** どうなったか・今何をしているか */
  text: string;
  /** 流れた物の名前 */
  items: string[];
}

/** ログの1行に出す文。steps は、その階層で通った部品 */
export function lineOf(run: AutomationRun, steps: RunStep[]): Line {
  const root = run.steps[0];
  if (run.source !== "flow") {
    const work = run.source === "work" && root.items.length > 0;
    const text = run.state === "running" ? (run.acts[run.acts.length - 1]?.text ?? "考えている") : run.result || RUN_LABEL[run.state];
    return { title: work ? root.items[0] : shortName(root.name), text, items: work ? [] : root.items };
  }
  if (run.state === "quiet") return { title: root.name, text: "変わりなし", items: [] };
  if (run.state === "error" || run.state === "stopped") {
    const last = run.steps[run.steps.length - 1];
    return { title: root.name, text: run.result || last.result || RUN_LABEL[run.state], items: last.items };
  }
  const key = keyStep(steps);
  return { title: root.name, text: key && key !== root ? stepText(key) : (key?.result ?? ""), items: key?.items ?? [] };
}

/** 終わるまでの長さ（ミリ秒）。まとめた記録は最後の回の分。動いている間は今まで */
export const elapsed = (run: AutomationRun, now: number) => Math.max(0, (run.endedAt ? Date.parse(run.endedAt) : now) - Date.parse(run.lastAt));

export function formatElapsed(ms: number): string {
  const s = Math.floor(ms / 1000);
  if (s < 1) return "1秒未満";
  if (s < 60) return `${s}秒`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m}分${String(s % 60).padStart(2, "0")}秒` : `${Math.floor(m / 60)}時間${String(m % 60).padStart(2, "0")}分`;
}

// ---- 通った線 ----

const MAX_DEPTH = 60;

/** 出口 (from, port) から部品の入口 (to, toPort) まで、階層をまたいで通る線の並び。道が無ければ null */
export function wiresBetween(wf: Workflow, from: string, port: string, to: string, toPort: string, depth = 0): WorkflowEdge[] | null {
  if (depth > MAX_DEPTH) return null;
  for (const e of wf.edges) {
    if (e.from !== from || e.port !== port) continue;
    if (e.to === to && e.toPort === toPort) return [e];
    const n = find(wf, e.to);
    // ファンクションに入る線は中の「入口」から、「出口」に入る線は外のファンクションの出口から続く
    const next = n?.kind === "function" ? { from: e.toPort, port: "out" } : n?.kind === "fn_output" ? { from: parentOf(n), port: n.id } : null;
    const rest = next && wiresBetween(wf, next.from, next.port, to, toPort, depth + 1);
    if (rest) return [e, ...rest];
  }
  return null;
}

export interface Playback {
  /** 光が届くノードと、届く時刻（ミリ秒） */
  nodes: { id: string; at: number }[];
  /** 光が走る線と、走り始める時刻・長さ */
  wires: { edge: WorkflowEdge; at: number; dur: number }[];
  total: number;
}

/** 光の速さ（図の座標の px / ms） */
const SPEED = 0.62;
/** ノードに届いてから、次の線へ出るまで */
const STAY = 140;

/** 実行をたどり直す光の動き。階層 level に見えている線だけを走らせ、見えない線は待たずに通す。skip 番目までの部品は、もう走らせた物として出さない */
export function playbackOf(run: AutomationRun, wf: Workflow, specs: Specs, level: string, skip = 0): Playback {
  const arrived = new Map<string, number>();
  const nodes = new Map<string, number>();
  const wires: Playback["wires"] = [];
  const light = (id: string, at: number) => nodes.set(id, Math.min(at, nodes.get(id) ?? Infinity));
  let total = 0;
  run.steps.forEach((s, i) => {
    const shown = i >= skip;
    let at = s.from === null ? 0 : (arrived.get(s.from) ?? 0);
    const path = s.from === null ? [] : (wiresBetween(wf, s.from, s.fromPort, s.node, s.port) ?? []);
    for (const edge of path) {
      const a = find(wf, edge.from);
      const b = find(wf, edge.to);
      if (!shown || !a || !b || parentOf(a) !== level) continue;
      const same = wires.find((w) => w.edge === edge);
      if (same) {
        at = Math.max(at, same.at + same.dur);
        continue;
      }
      light(a.id, at);
      at += STAY;
      const p = outPoint(wf, a, edge.port, specs);
      const q = inPoint(wf, b, edge.toPort, specs);
      const dur = Math.min(620, Math.max(240, curveLength(p.x, p.y, q.x, q.y) / SPEED));
      wires.push({ edge, at, dur });
      at += dur;
      light(b.id, at);
    }
    arrived.set(s.node, at);
    const here = shown ? nodeAt(wf, s.node, level) : null;
    if (here) light(here.id, at);
    total = Math.max(total, at);
  });
  return { nodes: [...nodes].map(([id, at]) => ({ id, at })), wires, total };
}

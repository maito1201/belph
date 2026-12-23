// 対話で決める物の前後を比べて、変わった所を求める。画面は、これで見せる場面と印を決める。

import type { ChecklistItem, PhaseRule, WorkflowEdge, WorkflowNode } from "../../api/types";
import { sameEdge } from "../workflowGraph";
import type { Change, ObScene, Personalization } from "./types";

/** 業務の説明を「## 」見出しごとの本文に分ける。最初の見出しより前の文は、見出し "" に入れる */
function sections(doc: string): Map<string, string> {
  const out = new Map<string, string>();
  let heading = "";
  let body: string[] = [];
  const close = () => {
    const text = body.join("\n").trim();
    if (heading || text) out.set(heading, text);
  };
  for (const line of doc.split("\n")) {
    if (line.startsWith("## ")) {
      close();
      heading = line.trim();
      body = [];
    } else body.push(line);
  }
  close();
  return out;
}

function profileChanges(before: string, after: string): Change[] {
  const was = sections(before);
  const now = sections(after);
  const out: Change[] = [];
  for (const [section, body] of now) if (was.get(section) !== body) out.push({ kind: "profile", section });
  for (const section of was.keys()) if (!now.has(section)) out.push({ kind: "profile", section });
  return out;
}

const lines = (text: string) => text.split("\n").map((l) => l.trim()).filter(Boolean);

function policyChanges(before: string, after: string): Change[] {
  const was = lines(before);
  const now = lines(after);
  return [
    ...now.filter((line) => !was.includes(line)).map((line): Change => ({ kind: "policy", line, op: "added" })),
    ...was.filter((line) => !now.includes(line)).map((line): Change => ({ kind: "policy", line, op: "removed" })),
  ];
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

function nodeChanges(before: WorkflowNode[], after: WorkflowNode[]): Change[] {
  const was = new Map(before.map((n) => [n.id, n]));
  const now = new Set(after.map((n) => n.id));
  const out: Change[] = [];
  for (const n of after) {
    const old = was.get(n.id);
    if (!old) out.push({ kind: "node", id: n.id, op: "added" });
    else if (old.enabled !== n.enabled || !same(old.config, n.config)) out.push({ kind: "node", id: n.id, op: "changed" });
  }
  for (const id of was.keys()) if (!now.has(id)) out.push({ kind: "node", id, op: "removed" });
  return out;
}

function edgeChanges(before: WorkflowEdge[], after: WorkflowEdge[]): Change[] {
  const missing = (from: WorkflowEdge[], op: "added" | "removed") => (e: WorkflowEdge): Change[] =>
    from.some((other) => sameEdge(other, e)) ? [] : [{ kind: "edge", from: e.from, to: e.to, op }];
  return [...after.flatMap(missing(before, "added")), ...before.flatMap(missing(after, "removed"))];
}

const itemSame = (a: ChecklistItem, b: ChecklistItem) =>
  a.title === b.title && a.how === b.how && a.enabled === b.enabled && same(a.repos, b.repos);

function stageChanges(before: PhaseRule[], after: PhaseRule[]): Change[] {
  const was = new Map(before.map((r) => [r.phase, r]));
  const now = new Set(after.map((r) => r.phase));
  const out: Change[] = [];
  for (const rule of after) {
    const phase = rule.phase;
    const old = was.get(phase);
    if (!old) {
      out.push({ kind: "stage", phase, field: "added" });
      continue;
    }
    for (const field of ["label", "workflow", "cautions"] as const) {
      if (old[field] !== rule[field]) out.push({ kind: "stage", phase, field });
    }
    const items = new Map(old.acceptance.map((a) => [a.id, a]));
    for (const item of rule.acceptance) {
      const prev = items.get(item.id);
      if (!prev) out.push({ kind: "item", phase, id: item.id, op: "added" });
      else if (!itemSame(prev, item)) out.push({ kind: "item", phase, id: item.id, op: "changed" });
    }
    for (const id of items.keys()) {
      if (!rule.acceptance.some((a) => a.id === id)) out.push({ kind: "item", phase, id, op: "removed" });
    }
  }
  for (const phase of was.keys()) if (!now.has(phase)) out.push({ kind: "stage", phase, field: "removed" });
  return out;
}

/** 設定と図の前後で変わった所。並びは、業務の説明 → 自走方針 → 図 → 段階。
 *  自走方針は行で比べるので、空（既定を使う）の時は、呼ぶ側で既定の文に置き換えてから渡す */
export function diffPersonalization(before: Personalization, after: Personalization): Change[] {
  return [
    ...profileChanges(before.settings.workProfile, after.settings.workProfile),
    ...policyChanges(before.settings.autoPrompts.autonomy, after.settings.autoPrompts.autonomy),
    ...nodeChanges(before.workflow.nodes, after.workflow.nodes),
    ...edgeChanges(before.workflow.edges, after.workflow.edges),
    ...stageChanges(before.settings.phaseRules, after.settings.phaseRules),
  ];
}

/** 変わった所を見せる場面 */
export function sceneOf(change: Change): ObScene {
  switch (change.kind) {
    case "profile":
      return "profile";
    case "policy":
      return "policy";
    case "node":
    case "edge":
      return "wf";
    case "stage":
    case "item":
      return "stages";
  }
}

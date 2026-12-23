import { describe, expect, it } from "vitest";
import { demoSnapshot } from "../../api/mockClient";
import type { ChecklistItem, PhaseRule } from "../../api/types";
import { diffPersonalization, sceneOf } from "./diff";
import type { Change, Personalization } from "./types";

function base(): Personalization {
  const s = demoSnapshot();
  return { settings: s.settings, workflow: s.workflow };
}

/** before を書き換えた物との差分 */
function diff(edit: (p: Personalization) => void, prepare?: (p: Personalization) => void): Change[] {
  const before = base();
  prepare?.(before);
  const after = structuredClone(before);
  edit(after);
  return diffPersonalization(before, after);
}

const rule = (p: Personalization, phase: string): PhaseRule => p.settings.phaseRules.find((r) => r.phase === phase)!;
const item = (id: string, title = "題", how = "確かめ方"): ChecklistItem => ({ id, title, how, repos: [], enabled: true });
const PROFILE = "## 役割\nネット書店の注文 API の開発\n\n## ルーチン\n毎週月曜に注文エラーを集計";

describe("diffPersonalization", () => {
  it("何も変わっていなければ空", () => {
    expect(diff(() => {})).toEqual([]);
  });

  const cases: [string, (p: Personalization) => void, Change[], ((p: Personalization) => void)?][] = [
    [
      "業務の説明に節が足された",
      (p) => (p.settings.workProfile = PROFILE),
      [
        { kind: "profile", section: "## 役割" },
        { kind: "profile", section: "## ルーチン" },
      ],
    ],
    [
      "業務の説明の節の本文が変わった（ほかの節は出さない）",
      (p) => (p.settings.workProfile = PROFILE.replace("毎週月曜", "毎週金曜")),
      [{ kind: "profile", section: "## ルーチン" }],
      (p) => (p.settings.workProfile = PROFILE),
    ],
    [
      "業務の説明の節が消えた",
      (p) => (p.settings.workProfile = "## 役割\nネット書店の注文 API の開発"),
      [{ kind: "profile", section: "## ルーチン" }],
      (p) => (p.settings.workProfile = PROFILE),
    ],
    [
      "業務の説明の空行と前後の空白だけの違いは、変更にしない",
      (p) => (p.settings.workProfile = `\n${PROFILE}\n\n`),
      [],
      (p) => (p.settings.workProfile = PROFILE),
    ],
    [
      "見出しの無い業務の説明は、見出し \"\" の節として比べる",
      (p) => (p.settings.workProfile = "注文 API の開発と運用"),
      [{ kind: "profile", section: "" }],
      (p) => (p.settings.workProfile = "注文 API の開発"),
    ],
    [
      "自走方針に行が足された・行が変わった（変わった行は、変更後の文を足した行、変更前の文を消えた行として出す）",
      (p) => (p.settings.autoPrompts.autonomy = "- 自分で確かめる\n- 本番は人に回す。理由を添える\n- 返金の操作はしない"),
      [
        { kind: "policy", line: "- 本番は人に回す。理由を添える", op: "added" },
        { kind: "policy", line: "- 返金の操作はしない", op: "added" },
        { kind: "policy", line: "- 本番は人に回す", op: "removed" },
      ],
      (p) => (p.settings.autoPrompts.autonomy = "- 自分で確かめる\n- 本番は人に回す"),
    ],
    [
      "自走方針の行が消えた",
      (p) => (p.settings.autoPrompts.autonomy = "- 自分で確かめる"),
      [{ kind: "policy", line: "- 本番は人に回す", op: "removed" }],
      (p) => (p.settings.autoPrompts.autonomy = "- 自分で確かめる\n- 本番は人に回す"),
    ],
    [
      "ノードが無効になった",
      (p) => (p.workflow.nodes.find((n) => n.id === "pr_loop")!.enabled = false),
      [{ kind: "node", id: "pr_loop", op: "changed" }],
    ],
    [
      "ノードの設定値が変わった",
      (p) => (p.workflow.nodes.find((n) => n.id === "every_5min")!.config = { every: 10, unit: "min" }),
      [{ kind: "node", id: "every_5min", op: "changed" }],
    ],
    [
      "ノードが足された",
      (p) => p.workflow.nodes.push({ ...p.workflow.nodes[0], id: "added" }),
      [{ kind: "node", id: "added", op: "added" }],
    ],
    [
      "ノードが消された",
      (p) => (p.workflow.nodes = p.workflow.nodes.filter((n) => n.id !== "worker")),
      [{ kind: "node", id: "worker", op: "removed" }],
    ],
    [
      "線が足された",
      (p) => p.workflow.edges.push({ from: "pr_in", port: "out", to: "pr_run", toPort: "in" }),
      [{ kind: "edge", from: "pr_in", to: "pr_run", op: "added" }],
    ],
    [
      "線が外された",
      (p) => p.workflow.edges.splice(p.workflow.edges.findIndex((e) => e.from === "pr_in" && e.to === "pr_changes"), 1),
      [{ kind: "edge", from: "pr_in", to: "pr_changes", op: "removed" }],
    ],
    [
      "ノードの位置だけの違いは、変更にしない",
      (p) => (p.workflow.nodes[0].x += 40),
      [],
    ],
    [
      "段階の名前・作業フロー・注意点が変わった",
      (p) => Object.assign(rule(p, "implementation"), { label: "実装と PR", workflow: "PR を出す", cautions: "金額は整数の円で計算する" }),
      [
        { kind: "stage", phase: "implementation", field: "label" },
        { kind: "stage", phase: "implementation", field: "workflow" },
        { kind: "stage", phase: "implementation", field: "cautions" },
      ],
    ],
    [
      "段階が足された（中の項目は別に出さない）",
      (p) => p.settings.phaseRules.push({ ...rule(p, "qa"), phase: "release", label: "リリース" }),
      [{ kind: "stage", phase: "release", field: "added" }],
    ],
    [
      "段階が消えた",
      (p) => (p.settings.phaseRules = p.settings.phaseRules.filter((r) => r.phase !== "design")),
      [{ kind: "stage", phase: "design", field: "removed" }],
    ],
    [
      "受け入れ要件が足された",
      (p) => rule(p, "review").acceptance.push(item("integer_yen")),
      [{ kind: "item", phase: "review", id: "integer_yen", op: "added" }],
    ],
    [
      "受け入れ要件の確かめ方が変わった",
      (p) => (rule(p, "implementation").acceptance[0].how = "テストの名前を挙げる"),
      [{ kind: "item", phase: "implementation", id: "tests", op: "changed" }],
    ],
    [
      "受け入れ要件の題・有効・対象のリポジトリが変わった",
      (p) => {
        const qa = rule(p, "qa").acceptance;
        qa[0].title = "CI が通る";
        qa[1].enabled = false;
        rule(p, "requirements").acceptance[0].repos = ["acme/bookstore-api"];
      },
      [
        { kind: "item", phase: "requirements", id: "outcome", op: "changed" },
        { kind: "item", phase: "qa", id: "ci", op: "changed" },
        { kind: "item", phase: "qa", id: "verified", op: "changed" },
      ],
    ],
    [
      "受け入れ要件が消えた",
      (p) => rule(p, "qa").acceptance.pop(),
      [{ kind: "item", phase: "qa", id: "verified", op: "removed" }],
    ],
    [
      "複数の種類が変わった時は、業務の説明 → 自走方針 → 図 → 段階の順",
      (p) => {
        rule(p, "spec").cautions = "境界条件を先に書く";
        p.workflow.nodes.find((n) => n.id === "pr_loop")!.enabled = false;
        p.settings.autoPrompts.autonomy = "- 返金の操作はしない";
        p.settings.workProfile = "## 役割\n注文 API の開発";
      },
      [
        { kind: "profile", section: "## 役割" },
        { kind: "policy", line: "- 返金の操作はしない", op: "added" },
        { kind: "node", id: "pr_loop", op: "changed" },
        { kind: "stage", phase: "spec", field: "cautions" },
      ],
    ],
  ];

  it.each(cases)("%s", (_name, edit, expected, prepare) => {
    expect(diff(edit, prepare)).toEqual(expected);
  });
});

describe("sceneOf", () => {
  it.each<[Change, string]>([
    [{ kind: "profile", section: "## 役割" }, "profile"],
    [{ kind: "policy", line: "- 返金の操作はしない", op: "added" }, "policy"],
    [{ kind: "node", id: "pr_loop", op: "changed" }, "wf"],
    [{ kind: "edge", from: "pr_in", to: "pr_run", op: "added" }, "wf"],
    [{ kind: "policy", line: "- 返金の操作はしない", op: "removed" }, "policy"],
    [{ kind: "edge", from: "pr_in", to: "pr_changes", op: "removed" }, "wf"],
    [{ kind: "stage", phase: "review", field: "cautions" }, "stages"],
    [{ kind: "item", phase: "review", id: "integer_yen", op: "added" }, "stages"],
  ])("%o は %s の場面で見せる", (change, scene) => {
    expect(sceneOf(change)).toBe(scene);
  });
});

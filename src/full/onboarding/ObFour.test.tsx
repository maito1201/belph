import { render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { demoSnapshot } from "../../api/mockClient";
import ObFour, { fourSummary } from "./ObFour";
import type { Change, ObMode, Personalization } from "./types";

const snapshot = demoSnapshot();
const catalog = snapshot.workflowCatalog;
/** デモの設定と図を、テストごとに書き換えて使う */
function personalization(edit: (p: Personalization) => void = () => {}): Personalization {
  const p = structuredClone({ settings: snapshot.settings, workflow: snapshot.workflow });
  edit(p);
  return p;
}
const four = (mode: ObMode, now = personalization(), changed: Change[] = []) =>
  render(<ObFour now={now} catalog={catalog} mode={mode} changed={changed} />);
const cell = (name: string) => screen.getByRole("region", { name });

describe("決める4つ", () => {
  it("初期設定では、番号と名前と、何を決めるかの説明を並べる", () => {
    four("setup");
    const names = ["業務の説明", "自走方針", "オートメーション", "段階と受け入れ要件"];
    const notes = ["あなたの仕事がどこに来るか", "AI が確認なしで進めてよい範囲", "Belph が5分ごとにやること", "仕事の段階と、終わりの条件"];
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(names);
    names.forEach((name, i) => {
      expect(cell(name)).toHaveTextContent(`${i + 1}${name}${notes[i]}`);
    });
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("変更では今の内容を出し、変更のない項目に保存状態を重ねない", () => {
    const now = personalization((p) => {
      p.settings.workProfile = "## 役割\nネット書店の注文 API を開発するバックエンドエンジニア\n\n## ルーチン\n毎週月曜に集計する";
      p.settings.autoPrompts.autonomy = "- CI は最後まで待つ\n- force push しない";
    });
    four("edit", now);
    const items = now.settings.phaseRules.reduce((n, r) => n + r.acceptance.length, 0);
    expect(cell("業務の説明")).toHaveTextContent("ネット書店の注文 API を開発するバックエンドエンジニア");
    expect(cell("自走方針")).toHaveTextContent("CI は最後まで待つ ほか1項目");
    expect(cell("オートメーション")).toHaveTextContent("5分ごと · 全部のステップが有効");
    expect(cell("段階と受け入れ要件")).toHaveTextContent(`${now.settings.phaseRules.length}つの段階 · 受け入れ要件 ${items}項目`);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.queryByText("あなたの仕事がどこに来るか")).toBeNull();
  });

  it("この対話で変えた項目だけに「変更あり」と印を出す", () => {
    const now = personalization((p) => {
      p.workflow.nodes.find((n) => n.id === "pr_loop")!.enabled = false;
    });
    four("edit", now, [
      { kind: "node", id: "pr_loop", op: "changed" },
      { kind: "item", phase: "implementation", id: "tests", op: "changed" },
    ]);
    expect(cell("オートメーション")).toHaveTextContent("5分ごと · 止めたステップ 1つ");
    for (const name of ["オートメーション", "段階と受け入れ要件"]) {
      expect(within(cell(name)).getByRole("status")).toHaveTextContent("変更あり");
      expect(within(cell(name)).getByLabelText("変えた所")).toBeInTheDocument();
    }
    for (const name of ["業務の説明", "自走方針"]) {
      expect(within(cell(name)).queryByRole("status")).toBeNull();
      expect(within(cell(name)).queryByLabelText("変えた所")).toBeNull();
    }
  });

  it("業務の説明と自走方針と段階の変更は、それぞれの項目に印が付く", () => {
    four("edit", personalization(), [
      { kind: "profile", section: "## 役割" },
      { kind: "policy", line: "- force push しない", op: "added" },
      { kind: "stage", phase: "review", field: "cautions" },
    ]);
    expect(screen.getAllByRole("status").map((s) => s.textContent)).toEqual(["変更あり●", "変更あり●", "変更あり●"]);
  });
});

describe("今の内容のまとめ", () => {
  it("業務の説明は役割の1行め。役割の節が無ければ最初の文、何も無ければ未記入", () => {
    const of = (workProfile: string) => fourSummary(personalization((p) => void (p.settings.workProfile = workProfile)), catalog)[0];
    expect(of("## タスクの出どころ\nacme/bookstore-api の Issue\n\n## 役割\n注文 API の開発\n返金も担当")).toBe("注文 API の開発");
    expect(of("## 役割\n## タスクの出どころ\nacme/bookstore-api の Issue")).toBe("acme/bookstore-api の Issue");
    expect(of("ネット書店の注文まわりを担当")).toBe("ネット書店の注文まわりを担当");
    expect(of("")).toBe("未記入");
  });

  it("自走方針が空なら、項目を数えずに既定の内容と出す", () => {
    expect(fourSummary(personalization(), catalog)[1]).toBe("既定の内容");
  });

  it("方針の末尾にある禁止条件が途中で切れるときは、用途だけを示す", () => {
    const now = personalization((p) => {
      p.settings.autoPrompts.autonomy = "- " + "注文の確認と".repeat(12) + "返金はしない";
    });
    expect(fourSummary(now, catalog)[1]).toBe("実行役に任せる作業と、事前に確認する条件");
  });

  it("オートメーションは、きっかけの間隔を図の設定から読み、無ければ止めた数だけを出す", () => {
    const every = (edit: (p: Personalization) => void) => fourSummary(personalization(edit), catalog)[2];
    const timer = (p: Personalization) => p.workflow.nodes.find((n) => n.id === "every_5min")!;
    expect(every((p) => void (timer(p).config = { every: 30, unit: "sec" }))).toBe("30秒ごと · 全部のステップが有効");
    // 設定に値が無い時は、部品の既定の間隔
    expect(every((p) => void (timer(p).config = {}))).toBe("5分ごと · 全部のステップが有効");
    expect(every((p) => void (timer(p).enabled = false))).toBe("止めたステップ 1つ");
    expect(fourSummary(personalization(), { ...catalog, kinds: [] })[2]).toBe("全部のステップが有効");
  });

  it("受け入れ要件は、有効な項目だけを数える", () => {
    const now = personalization((p) => {
      p.settings.phaseRules = p.settings.phaseRules.slice(0, 2);
      p.settings.phaseRules[0].acceptance[0].enabled = false;
    });
    const items = now.settings.phaseRules[0].acceptance.length + now.settings.phaseRules[1].acceptance.length - 1;
    expect(fourSummary(now, catalog)[3]).toBe(`2つの段階 · 受け入れ要件 ${items}項目`);
  });
});

import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChecklistItem, PhaseRule } from "../../api/types";
import ObStages from "./ObStages";
import type { Change, ObStagesProps } from "./types";

const item = (id: string, title: string, how: string, enabled = true): ChecklistItem => ({ id, title, how, repos: [], enabled });

/** ネット書店の注文 API を作る人の、段階の型 */
const bookstore = (): PhaseRule[] => [
  {
    phase: "implementation",
    label: "実装",
    verifier: "worker",
    workflow: "注文 API のコードとテストを書き、PR を出す。",
    cautions: "範囲外の変更をしない。",
    acceptance: [item("tests", "テストと lint が通る", "コマンドと結果を書く。"), item("pr", "PR が出ている", "PR の URL を示す。", false)],
  },
  {
    phase: "review",
    label: "レビュー",
    verifier: "reviewer",
    workflow: "別の確認役が PR を確かめる。",
    cautions: "",
    acceptance: [item("outcome", "アウトカムを満たす", "要件を1つずつ挙げる。")],
  },
];

/** rules の一部を書き換えた新しい型 */
const edit = (rules: PhaseRule[], phase: string, patch: Partial<PhaseRule>) => rules.map((r) => (r.phase === phase ? { ...r, ...patch } : r));

const scroll = vi.fn();
beforeEach(() => {
  // jsdom には scrollIntoView が無い
  Element.prototype.scrollIntoView = scroll;
});
afterEach(() => {
  scroll.mockClear();
  delete (Element.prototype as Partial<Element>).scrollIntoView;
});

/** 最後に見える位置へ送った要素 */
const scrolled = () => scroll.mock.contexts[scroll.mock.contexts.length - 1];

function setup(props: Partial<ObStagesProps> = {}) {
  const onTab = vi.fn();
  const onAnswer = vi.fn();
  const base: ObStagesProps = { rules: bookstore(), tab: "implementation", changed: [], hero: null, onTab, onAnswer, ...props };
  const view = render(<ObStages {...base} />);
  return { onTab, onAnswer, base, update: (next: Partial<ObStagesProps>) => view.rerender(<ObStages {...base} {...next} />) };
}

const box = (name: string) => screen.getByRole("textbox", { name });
/** 1字ずつ書いて見せている文字 */
const typing = (el: Element) => [...el.querySelectorAll(".ob-ch")].map((c) => c.textContent).join("");
const delayOf = (el: Element) => parseInt((el as HTMLElement).style.getPropertyValue("--d"), 10);

describe("ObStages", () => {
  it("段階ごとにタブが並び、有効な受け入れ要件の数を実データから数える", () => {
    setup();
    const tabs = within(screen.getByRole("tablist", { name: "段階の型" })).getAllByRole("tab");
    expect(tabs.map((t) => t.textContent)).toEqual(["実装1", "レビュー1"]);
    expect(within(tabs[0]).getByLabelText("受け入れ要件 1件")).toBeInTheDocument();
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    expect(tabs[1]).toHaveAttribute("aria-selected", "false");
  });

  it("開いている段階の作業フロー・注意点・受け入れ要件を、左右の2列に描く", () => {
    setup();
    const [left, right] = screen.getByRole("tabpanel", { name: /^実装/ }).children;
    expect(within(left as HTMLElement).getByRole("textbox", { name: "実装の作業フローの基本" })).toHaveTextContent("注文 API のコードとテストを書き、PR を出す。");
    expect(within(left as HTMLElement).getByRole("textbox", { name: "実装の注意点" })).toHaveTextContent("範囲外の変更をしない。");
    const items = within(right as HTMLElement).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(within(items[0]).getByRole("textbox", { name: "項目1の名前" })).toHaveTextContent("テストと lint が通る");
    expect(within(items[0]).getByRole("textbox", { name: "項目1の確かめ方" })).toHaveTextContent("コマンドと結果を書く。");
    // 無効の項目は、チェックが外れている
    expect(within(items[0]).getByRole("checkbox", { name: "有効" })).toBeChecked();
    expect(within(items[1]).getByRole("checkbox", { name: "有効" })).not.toBeChecked();
  });

  it("ここでは書き換えられない（変えるのは対話）", () => {
    setup();
    expect(box("項目1の名前")).toHaveAttribute("aria-readonly", "true");
    expect(box("項目1の名前")).not.toHaveAttribute("contenteditable");
    expect(screen.getAllByRole("checkbox").every((c) => (c as HTMLInputElement).disabled)).toBe(true);
    expect(screen.getByRole("button", { name: "項目1を消す" })).toBeDisabled();
  });

  it("タブを押すと onTab に段階の id を渡し、開く段階は tab で決まる", () => {
    const { onTab, update } = setup();
    fireEvent.click(screen.getByRole("tab", { name: /レビュー/ }));
    expect(onTab).toHaveBeenCalledWith("review");
    // 親が tab を変えるまでは、開いている段階は変わらない
    expect(screen.getByRole("tabpanel", { name: /^実装/ })).toBeInTheDocument();
    update({ tab: "review" });
    expect(box("項目1の名前")).toHaveTextContent("アウトカムを満たす");
    expect(box("レビューの注意点")).toHaveTextContent("");
  });

  it("下書きを持たず、rules が変わればそのまま描き直す", () => {
    const { base, update } = setup();
    update({ rules: edit(base.rules, "implementation", { workflow: "返金の API を先に書く。" }) });
    expect(box("実装の作業フローの基本")).toHaveTextContent("返金の API を先に書く。");
  });

  it("開いている段階が消された時は先頭を開き、型が無ければ中身を出さない", () => {
    const { update } = setup({ tab: "qa" });
    expect(screen.getByRole("tabpanel", { name: /^実装/ })).toBeInTheDocument();
    update({ rules: [] });
    expect(screen.queryByRole("tabpanel")).toBeNull();
    expect(screen.queryAllByRole("tab")).toHaveLength(0);
  });

  it("受け入れ要件が無い段階は、確かめずに進むことを書く", () => {
    const rules = edit(bookstore(), "review", { acceptance: [] });
    setup({ rules, tab: "review" });
    expect(screen.getByText("なし（この段階は確かめずに次へ進みます）")).toBeInTheDocument();
  });

  describe("変わった所の印", () => {
    const caution = "金額は整数の円で計算する。小数を使わない";
    const added = (rules: PhaseRule[]) => ({
      rules: edit(
        edit(rules, "implementation", { cautions: `範囲外の変更をしない。\n${caution}` }),
        "review",
        { acceptance: [...rules[1].acceptance, item("integer_yen", "金額の計算に小数を使っていない", "整数の円で計算していることを確かめる。")] },
      ),
      changed: [
        { kind: "stage", phase: "implementation", field: "cautions" },
        { kind: "item", phase: "review", id: "integer_yen", op: "added" },
      ] satisfies Change[],
    });

    it("変えた段階のタブ、足した行、足した項目に印が付き、変えていない所には付かない", () => {
      const { base, update } = setup();
      expect(screen.queryByLabelText("変えた段階")).toBeNull();
      update(added(base.rules));
      expect(within(screen.getByRole("tab", { name: /実装/ })).getByLabelText("変えた段階")).toBeInTheDocument();
      expect(within(screen.getByRole("tab", { name: /レビュー/ })).getByLabelText("変えた段階")).toBeInTheDocument();
      const lines = [...box("実装の注意点").querySelectorAll(".ob-line")];
      expect(lines.map((l) => !!within(l as HTMLElement).queryByLabelText("足した行"))).toEqual([false, true]);
      expect(within(box("実装の作業フローの基本")).queryByLabelText("足した行")).toBeNull();
      expect(within(screen.getAllByRole("listitem")[0]).queryByLabelText("足した行")).toBeNull();
      // 項目の数は、足した後の実データ
      expect(within(screen.getByRole("tab", { name: /レビュー/ })).getByLabelText("受け入れ要件 2件")).toBeInTheDocument();

      update({ ...added(base.rules), tab: "review" });
      const items = screen.getAllByRole("listitem");
      expect(items.map((li) => !!within(li).queryByLabelText("足した行"))).toEqual([false, true]);
    });

    it("届いた変更は、足した行だけを1字ずつ書いて見せる。前からある行は書き直さない", () => {
      const { base, update } = setup();
      update(added(base.rules));
      const [kept, fresh] = [...box("実装の注意点").querySelectorAll(".ob-line")];
      expect(typing(kept)).toBe("");
      expect(typing(fresh)).toBe(caution);
      expect(fresh.querySelector(".ob-mark")).not.toBeNull();
      expect(fresh).toHaveTextContent(caution);
    });

    it("親がタブを移して見せる変更は、移った先で書いて見せる。項目は名前を書き終えてから確かめ方を書く", () => {
      const { base, update } = setup();
      update(added(base.rules));
      update({ ...added(base.rules), tab: "review" });
      const li = screen.getAllByRole("listitem")[1];
      expect(li).toHaveAttribute("data-in", "fade");
      const title = within(li).getByRole("textbox", { name: "項目2の名前" });
      const how = within(li).getByRole("textbox", { name: "項目2の確かめ方" });
      expect(typing(title)).toBe("金額の計算に小数を使っていない");
      expect(typing(how)).toBe("整数の円で計算していることを確かめる。");
      const last = [...title.querySelectorAll(".ob-ch")].pop()!;
      expect(delayOf(how.querySelector(".ob-ch")!)).toBeGreaterThan(delayOf(last));
      // 見える位置へ送る
      expect(scroll).toHaveBeenCalledWith({ block: "nearest", behavior: "smooth" });
      expect(scrolled()).toBe(li);
    });

    it("利用者がタブを選んだ後は、書き終えた姿で出す（見て回るたびに書き直さない）", () => {
      const { base, update } = setup();
      update(added(base.rules));
      fireEvent.click(screen.getByRole("tab", { name: /レビュー/ }));
      scroll.mockClear();
      update({ ...added(base.rules), tab: "review" });
      const li = screen.getAllByRole("listitem")[1];
      expect(li.querySelector(".ob-ch")).toBeNull();
      expect(li.querySelector(".ob-mark")).toBeNull();
      expect(within(li).getByLabelText("足した行")).toBeInTheDocument();
      expect(within(li).getByRole("textbox", { name: "項目2の名前" })).toHaveTextContent("金額の計算に小数を使っていない");
      expect(scroll).not.toHaveBeenCalled();
    });

    it("次の変更が届くと、前の変更は書き終えた姿になる", () => {
      const { base, update } = setup();
      const first = added(base.rules);
      update(first);
      const rules = edit(first.rules, "implementation", { acceptance: [...base.rules[0].acceptance, item("model_pr", "お手本の PR と同じ水準になっている", "acme/bookstore-api の PR と比べる。")] });
      update({ rules, changed: [...first.changed, { kind: "item", phase: "implementation", id: "model_pr", op: "added" }] });
      const fresh = [...box("実装の注意点").querySelectorAll(".ob-line")][1];
      expect(typing(fresh)).toBe("");
      expect(within(fresh as HTMLElement).getByLabelText("足した行")).toBeInTheDocument();
      expect(typing(box("項目3の名前"))).toBe("お手本の PR と同じ水準になっている");
    });

    it("書き直しは、前の文が消えてから、同じ場所に新しい文を書く", () => {
      const { base, update } = setup();
      const how = "変えた関数ごとに、それを確かめるテストの名前を挙げる。";
      const acceptance = [{ ...base.rules[0].acceptance[0], how }, base.rules[0].acceptance[1]];
      update({ rules: edit(base.rules, "implementation", { acceptance }), changed: [{ kind: "item", phase: "implementation", id: "tests", op: "changed" }] });
      const field = box("項目1の確かめ方");
      const old = field.querySelector(".ob-old")!;
      expect(old).toHaveTextContent("コマンドと結果を書く。");
      expect(typing(field)).toBe(how);
      expect(delayOf(field.querySelector(".ob-ch")!)).toBeGreaterThanOrEqual(delayOf(old) + 160);
      expect(within(screen.getAllByRole("listitem")[0]).getByLabelText("足した行")).toBeInTheDocument();
      expect(scrolled()).toBe(screen.getAllByRole("listitem")[0]);
      // 変えていない項目はそのまま
      expect(box("項目2の確かめ方").querySelector(".ob-ch")).toBeNull();
    });

    it("開いた時にすでにある変更は、どの行か分からないので欄に印を付ける。足した項目は書いて見せる", () => {
      const { rules, changed } = added(bookstore());
      setup({ rules, changed });
      expect(within(screen.getByText("注意点")).getByLabelText("変えた欄")).toBeInTheDocument();
      expect(box("実装の注意点").querySelector(".ob-ch")).toBeNull();
      expect(within(box("実装の注意点")).queryByLabelText("足した行")).toBeNull();
    });

    it("開いた時にすでにある項目の変更は、足した項目なら書いて見せ、書き直しは前の文が無いので線だけ出す", () => {
      const rules = bookstore();
      setup({
        rules,
        changed: [
          { kind: "item", phase: "implementation", id: "tests", op: "changed" },
          { kind: "item", phase: "implementation", id: "pr", op: "added" },
        ],
      });
      const [rewritten, fresh] = screen.getAllByRole("listitem");
      expect(rewritten.querySelector(".ob-mark")).not.toBeNull();
      expect(rewritten.querySelector(".ob-old")).toBeNull();
      expect(rewritten.querySelector(".ob-ch")).toBeNull();
      expect(within(rewritten).getByRole("textbox", { name: "項目1の確かめ方" })).toHaveTextContent("コマンドと結果を書く。");
      expect(typing(within(fresh).getByRole("textbox", { name: "項目2の名前" }))).toBe("PR が出ている");
    });

    it("消した段階と項目の変更は、描く物が無いので無視する", () => {
      setup({
        changed: [
          { kind: "stage", phase: "qa", field: "removed" },
          { kind: "item", phase: "implementation", id: "gone", op: "removed" },
          { kind: "node", id: "pr_loop", op: "changed" },
        ],
      });
      expect(screen.queryByLabelText("変えた段階")).toBeNull();
    });
  });

  describe("あなたの番", () => {
    it("注意点を聞いている間は、欄に印と書き足す行が出て、書いて離れると回答として送る", () => {
      const { onAnswer } = setup({ askField: "cautions" });
      const fieldEl = screen.getByText("注意点").parentElement!;
      expect(fieldEl.querySelector(".ob-mark.is-ask")).not.toBeNull();
      expect(scrolled()).toBe(fieldEl);
      expect(scroll).toHaveBeenCalledWith({ block: "nearest", behavior: "instant" });
      const slot = box("実装の注意点に足す行");
      expect(slot).toHaveAttribute("aria-placeholder", "守ってほしいこと");
      expect(slot).toHaveAttribute("contenteditable", "plaintext-only");
      // 何も書かずに離れても送らない
      fireEvent.blur(slot);
      expect(onAnswer).not.toHaveBeenCalled();

      slot.textContent = "金額は整数の円で計算する\n小数を使わない";
      fireEvent.blur(slot);
      expect(onAnswer).toHaveBeenCalledTimes(1);
      expect(onAnswer).toHaveBeenCalledWith("金額は整数の円で計算する / 小数を使わない");
      // 同じ文を2度は送らない
      fireEvent.blur(slot);
      expect(onAnswer).toHaveBeenCalledTimes(1);
    });

    it("書く場所が出直した後は、同じ文をもう1度送れる（送信に失敗して、あなたの番に戻った時）", () => {
      const { onAnswer, update } = setup({ askField: "cautions" });
      box("実装の注意点に足す行").textContent = "金額は整数の円で計算する";
      fireEvent.blur(box("実装の注意点に足す行"));
      update({ askField: undefined });
      update({ askField: "cautions" });
      box("実装の注意点に足す行").textContent = "金額は整数の円で計算する";
      fireEvent.blur(box("実装の注意点に足す行"));
      expect(onAnswer).toHaveBeenCalledTimes(2);
    });

    it("欄を押すと、書き足す行にカーソルが入る", () => {
      setup({ askField: "cautions" });
      fireEvent.click(box("実装の注意点"));
      expect(box("実装の注意点に足す行")).toHaveFocus();
    });

    it("ボタンへ移った時は送らず、⌘/Ctrl+Enter では送る。変換中の Enter では送らない", () => {
      const { onAnswer } = setup({ askField: "cautions" });
      const slot = box("実装の注意点に足す行");
      slot.textContent = "本番の DB に触らない";
      fireEvent.blur(slot, { relatedTarget: screen.getByRole("tab", { name: /レビュー/ }) });
      expect(onAnswer).not.toHaveBeenCalled();
      fireEvent.keyDown(slot, { key: "Enter" });
      fireEvent.keyDown(slot, { key: "Enter", ctrlKey: true, isComposing: true });
      expect(onAnswer).not.toHaveBeenCalled();
      fireEvent.keyDown(slot, { key: "Enter", metaKey: true });
      expect(onAnswer).toHaveBeenCalledWith("本番の DB に触らない");
    });

    it("受け入れ要件を聞いている間は、空きの項目が次の番号で出て、名前と確かめ方をまとめて送る", () => {
      const { onAnswer } = setup({ askField: "acceptance" });
      const items = screen.getAllByRole("listitem");
      expect(items).toHaveLength(3);
      const slot = items[2];
      expect(slot.querySelector(".ob-mark.is-ask")).not.toBeNull();
      expect(scrolled()).toBe(slot);
      expect(scroll).toHaveBeenCalledWith({ block: "nearest", behavior: "instant" });
      const title = within(slot).getByRole("textbox", { name: "項目3の名前" });
      const how = within(slot).getByRole("textbox", { name: "項目3の確かめ方" });
      expect(title).toHaveAttribute("aria-placeholder", "満たす条件");
      expect(how).toHaveAttribute("aria-placeholder", "確かめ方");
      title.textContent = "お手本の PR と同じ水準になっている";
      // 名前から確かめ方へ移っただけでは送らない
      fireEvent.blur(title, { relatedTarget: how });
      expect(onAnswer).not.toHaveBeenCalled();
      how.textContent = "PR『注文キャンセルの返金』と比べる";
      fireEvent.blur(how);
      expect(onAnswer).toHaveBeenCalledWith("お手本の PR と同じ水準になっている / PR『注文キャンセルの返金』と比べる");
    });

    it("質問と変更が重なっても、書き足す欄とその枠を先に見せる", () => {
      const changed: Change[] = [{ kind: "item", phase: "implementation", id: "tests", op: "added" }];
      const { update } = setup({ askField: "acceptance", changed });
      expect(scrolled()).toBe(box("項目3の確かめ方").closest("li"));
      update({ askField: "cautions" });
      expect(scrolled()).toBe(box("実装の注意点に足す行").closest(".phr-field"));
    });

    it("聞いていない時は、書ける場所も印も無い", () => {
      setup();
      expect(document.querySelector("[data-ans]")).toBeNull();
      expect(document.querySelector(".ob-mark.is-ask")).toBeNull();
    });
  });
});

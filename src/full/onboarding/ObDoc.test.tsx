import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import defaultAutonomy from "../../../src-tauri/src/autonomy.txt?raw";
import ObDoc from "./ObDoc";
import type { Change, ObDocProps } from "./types";

afterEach(() => {
  vi.restoreAllMocks();
});

const ROLE = "## 役割\nネット書店の注文 API を開発するバックエンドエンジニア";
const SOURCE = "## タスクの出どころ\nGitHub: `gh search issues --repo acme/bookstore-api --assignee=@me --state=open` で自分に割り当てられた Issue を見る";
const FULL = [
  ROLE,
  SOURCE,
  "## ルーチン\n毎週月曜 10:00 に、先週の注文エラーを集計してレポートを作る",
  "## 任せてよいこと・任せないこと\n任せる: 実装、テスト、PR の作成と指摘への対応\n任せない: 本番データを触る作業",
  "## 作業ディレクトリ\n/Users/me/project/bookstore-api",
].join("\n\n");
const DEFAULTS = { autonomy: "- 自分で見られるものは人に聞かずに見る\n- CI は最後まで待ち、落ちたら直して待ち直す" };
const ADDED = "- 本番のデータを読む・書く操作は行わず、必要になったら理由を添えて人に回す";

function doc(over: Partial<ObDocProps> = {}) {
  const props: ObDocProps = { kind: "profile", text: "", defaults: DEFAULTS, changed: [], animate: false, onAnswer: vi.fn(), ...over };
  const view = render(<ObDoc {...props} />);
  return { props, onAnswer: props.onAnswer, show: (next: Partial<ObDocProps>) => view.rerender(<ObDoc {...props} {...next} />) };
}
/** 見出しの節 */
const sec = (heading: string) => screen.getByText(heading.replace(/^## /, "")).closest(".ob-sec") as HTMLElement;
/** 聞いている場所に1行書く */
function write(field: HTMLElement, line: string) {
  const row = document.createElement("div");
  row.textContent = line;
  field.append(row);
  fireEvent.input(field);
}

describe("業務の説明の文書", () => {
  it("未記入なら、5つの節に例文を出し、保存済みとは言わない", () => {
    doc();
    const region = screen.getByRole("region", { name: "業務の説明" });
    expect(within(region).getByRole("heading", { name: "業務の説明" })).toBeInTheDocument();
    expect(within(region).getByText("記入例")).toBeInTheDocument();
    expect(region.querySelectorAll(".ob-line.is-ghost")).toHaveLength(5);
    expect(within(region).queryByText("例文")).toBeNull();
    expect(within(region).queryByRole("button")).toBeNull();
    expect(sec("## 役割")).toHaveTextContent("Web サービスを開発するエンジニア");
    expect(sec("## 作業ディレクトリ")).toHaveTextContent("/Users/me/project/app");
    expect(sec("## 役割").querySelector(".ob-line")).toHaveClass("is-ghost");
    expect(within(region).getByRole("status")).toBeEmptyDOMElement();
  });

  it("書かれた節は保存された文を出し、残りの節だけ例文のままにする", () => {
    doc({ text: `${ROLE}\n\n${SOURCE}` });
    expect(sec("## 役割")).toHaveClass("is-set");
    expect(sec("## 役割")).toHaveTextContent("ネット書店の注文 API を開発するバックエンドエンジニア");
    expect(within(sec("## 役割")).queryByText("例文")).toBeNull();
    expect(sec("## タスクの出どころ")).toHaveTextContent("acme/bookstore-api");
    expect(within(sec("## ルーチン")).getByText("例文")).toBeInTheDocument();
    expect(screen.getByRole("status")).toBeEmptyDOMElement();
  });

  it("5つの節が全部書かれていれば保存済みと出し、複数行の節は行ごとに出す", () => {
    doc({ text: FULL });
    expect(screen.queryByText("例文")).toBeNull();
    expect([...sec("## 任せてよいこと・任せないこと").querySelectorAll(".ob-line")].map((l) => l.textContent)).toEqual([
      "任せる: 実装、テスト、PR の作成と指摘への対応",
      "任せない: 本番データを触る作業",
    ]);
    expect(screen.getByRole("status")).toHaveTextContent("保存済み");
  });

  it("決まった5つ以外の見出しと、見出しの前の文も出す", () => {
    doc({ text: `注文 API の担当\n\n${ROLE}\n\n## 連絡先\nチームのチャンネルに書く` });
    expect(sec("## 連絡先")).toHaveTextContent("チームのチャンネルに書く");
    expect(screen.getByText("注文 API の担当")).toHaveClass("ob-line");
  });

  it("書かれた節に、書いている所の印を付けて1字ずつ現し、ほかの節を薄くする", () => {
    const { show } = doc({ animate: true });
    expect(document.querySelector(".ob-mark")).toBeNull();
    const changed: Change[] = [
      { kind: "profile", section: "## 役割" },
      { kind: "profile", section: "## タスクの出どころ" },
    ];
    show({ text: `${ROLE}\n\n${SOURCE}`, changed });

    const role = sec("## 役割");
    expect(role.querySelector(".ob-mark")).not.toBeNull();
    expect(role.querySelector(".ob-line")).toHaveTextContent("ネット書店の注文 API を開発するバックエンドエンジニア");
    expect(role.querySelectorAll(".ob-line .ob-ch")).toHaveLength("ネット書店の注文 API を開発するバックエンドエンジニア".length);
    // 例文は、消える動きの間だけ残す（読み上げには出さない）
    expect(role.querySelector(".ob-old")).toHaveAttribute("aria-hidden", "true");
    expect(role).not.toHaveClass("ob-dim");
    // 2つめの節は、1つめを書き終えてから書き始める
    const first = [...role.querySelectorAll<HTMLElement>(".ob-ch")].pop()!.style.getPropertyValue("--d");
    const second = sec("## タスクの出どころ").querySelector<HTMLElement>(".ob-ch")!.style.getPropertyValue("--d");
    expect(parseInt(second)).toBeGreaterThan(parseInt(first));

    expect(sec("## ルーチン").querySelector(".ob-mark")).toBeNull();
    expect(sec("## ルーチン")).toHaveClass("ob-dim");
    expect(screen.getByRole("heading", { name: "業務の説明" })).toHaveClass("ob-dim");
  });

  it("前の手番で書いた節は、次の節を書く時に書き直さない", () => {
    const { show } = doc({ animate: true });
    const role: Change = { kind: "profile", section: "## 役割" };
    show({ text: ROLE, changed: [role] });
    show({ text: `${ROLE}\n\n${SOURCE}`, changed: [role, { kind: "profile", section: "## タスクの出どころ" }] });
    expect(sec("## 役割").querySelector(".ob-mark, .ob-ch")).toBeNull();
    expect(sec("## タスクの出どころ").querySelector(".ob-ch")).not.toBeNull();
  });

  it("記入済みの節を直した時は、印だけを付けて文をそのまま出す", () => {
    const { show } = doc({ text: ROLE, animate: true });
    show({ text: "## 役割\nネット書店の決済 API を開発するエンジニア", changed: [{ kind: "profile", section: "## 役割" }] });
    expect(sec("## 役割").querySelector(".ob-mark")).not.toBeNull();
    expect(sec("## 役割").querySelector(".ob-ch, .ob-old")).toBeNull();
    expect(sec("## 役割")).toHaveTextContent("ネット書店の決済 API を開発するエンジニア");
  });

  it("動かさない時は、変わった節を主役にするだけで、動きの部品を出さない", () => {
    const { show } = doc();
    show({ text: ROLE, changed: [{ kind: "profile", section: "## 役割" }] });
    expect(document.querySelector(".is-play, [data-in], .ob-mark, .ob-ch, .ob-old")).toBeNull();
    expect(sec("## 役割")).not.toHaveClass("ob-dim");
    expect(sec("## ルーチン")).toHaveClass("ob-dim");
  });

  it("聞いている節に印を付け、そこに直接書いた行を回答として渡す", () => {
    const { onAnswer } = doc({ text: ROLE, askSection: "## ルーチン" });
    expect(sec("## ルーチン").querySelector(".ob-mark.is-ask")).not.toBeNull();
    expect(sec("## 役割").querySelector(".ob-mark")).toBeNull();
    expect(sec("## 役割")).toHaveClass("ob-dim");

    const field = screen.getByRole("textbox", { name: "ルーチンに書く" });
    // 貼り付けた書式や画像が文書に入らないよう、素の文だけを書ける欄にする
    expect(field).toHaveAttribute("contenteditable", "plaintext-only");
    // 書かずに離れても、回答にしない
    fireEvent.blur(field);
    expect(onAnswer).not.toHaveBeenCalled();

    write(field, "毎週月曜の10時に、先週の注文エラーの集計を出す");
    write(field, "月末に在庫の棚卸しをする");
    fireEvent.blur(field);
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(onAnswer).toHaveBeenCalledWith("毎週月曜の10時に、先週の注文エラーの集計を出す / 月末に在庫の棚卸しをする");
    // 送った行は文書に残さない（保存された文が届いてから出す）
    expect(screen.getByRole("textbox", { name: "ルーチンに書く" })).not.toHaveTextContent("棚卸し");
    expect(screen.getByRole("textbox", { name: "ルーチンに書く" })).toHaveTextContent("毎朝 9:00 に、前日のエラーを確認する");
  });

  it("例文をその場で書き換えた行も回答になり、Cmd/Ctrl+Enter でも送れる", () => {
    const { onAnswer } = doc({ askSection: "## 役割" });
    const field = screen.getByRole("textbox", { name: "役割に書く" });
    field.querySelector(".ob-line")!.textContent = "ネット書店の注文 API の開発";
    fireEvent.input(field);
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onAnswer).not.toHaveBeenCalled();
    fireEvent.keyDown(field, { key: "Enter", metaKey: true });
    expect(onAnswer).toHaveBeenCalledWith("ネット書店の注文 API の開発");
  });

  it("書いた後にボタンへ移った時は送らず、表示が変わったら書きかけを捨てる", () => {
    const { onAnswer, show } = doc({ askSection: "## 役割" });
    const field = screen.getByRole("textbox", { name: "役割に書く" });
    write(field, "注文 API の開発");
    fireEvent.blur(field, { relatedTarget: document.createElement("button") });
    expect(onAnswer).not.toHaveBeenCalled();

    show({ text: ROLE, askSection: undefined });
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(sec("## 役割")).not.toHaveTextContent("注文 API の開発");
    expect(sec("## 役割")).toHaveTextContent("ネット書店の注文 API を開発するバックエンドエンジニア");
  });

  it("行が足されて文書が上へ伸びる時、前からある物を滑らせ、枠は上へ開く", () => {
    let top = 100;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(() => ({ top }) as DOMRect);
    const animate = vi.fn();
    Element.prototype.animate = animate;
    try {
      const { show } = doc({ animate: true });
      expect(animate).not.toHaveBeenCalled();
      top = 80;
      show({ text: ROLE, changed: [{ kind: "profile", section: "## 役割" }] });
      expect(animate).toHaveBeenCalledWith([{ transform: "translateY(20px)" }, { transform: "none" }], expect.objectContaining({ duration: 320 }));
      expect(animate).toHaveBeenCalledWith([{ clipPath: "inset(20px 0 0 0)" }, { clipPath: "inset(0 0 0 0)" }], expect.objectContaining({ duration: 320 }));
    } finally {
      delete (Element.prototype as Partial<Element>).animate;
    }
  });
});

describe("自走方針の文書", () => {
  it("既定の要点から実行役に渡す全文を確認できる。保存済みの方針には要点を出さない", () => {
    const { show } = doc({ kind: "policy", defaults: { autonomy: defaultAutonomy } });
    expect(screen.getByText("人が判断する").nextElementSibling).toHaveTextContent("PR の承認");
    expect(screen.getByText("実行役に任せる").nextElementSibling).toHaveTextContent("PR の作成");
    expect(screen.queryByRole("textbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "方針の全文" }));
    expect([...screen.getByRole("textbox").querySelectorAll(".ob-line")].map((line) => line.textContent)).toEqual(defaultAutonomy.trim().split(/\r?\n/));
    fireEvent.click(screen.getByRole("button", { name: "要点に戻る" }));
    show({ text: "PR を作る前に必ず相談する。" });
    expect(screen.queryByText("実行役に任せる")).toBeNull();
    expect(screen.getByRole("textbox")).toHaveTextContent("PR を作る前に必ず相談する。");
  });

  it("保存された方針が空なら既定の文を行ごとに出し、聞いていない間は書けない", () => {
    doc({ kind: "policy" });
    const region = screen.getByRole("region", { name: "実行役の自走方針" });
    expect(within(region).getByRole("heading", { name: "既定の自走方針" })).toBeInTheDocument();
    expect(region).toHaveTextContent("操作ごとの承認設定は変わりません");
    expect(within(region).queryByRole("button")).toBeNull();
    const box = within(region).getByRole("textbox", { name: "実行役の自走方針のプロンプト" });
    expect([...box.querySelectorAll(".ob-line")].map((l) => l.textContent)).toEqual(DEFAULTS.autonomy.split("\n"));
    expect(box).toHaveAttribute("aria-readonly", "true");
    expect(box).not.toHaveAttribute("contenteditable");
    expect(screen.queryByLabelText("足した行")).toBeNull();
  });

  it("変わった行に「足した行」の印を付け、その行を主役にする", () => {
    doc({ kind: "policy", text: `${DEFAULTS.autonomy}\n${ADDED}`, changed: [{ kind: "policy", line: ADDED, op: "added" }] });
    const line = screen.getByText(ADDED);
    expect(within(line).getByLabelText("足した行")).toBeInTheDocument();
    expect(screen.getAllByLabelText("足した行")).toHaveLength(1);
    expect(line).not.toHaveClass("ob-dim");
    expect(screen.getByText("- CI は最後まで待ち、落ちたら直して待ち直す")).toHaveClass("ob-dim");
  });

  it("見ている間に足された行は1字ずつ現し、聞いている時は、その行に「あなたの番」の印を付ける", () => {
    const { show } = doc({ kind: "policy", animate: true });
    show({ text: `${DEFAULTS.autonomy}\n${ADDED}`, changed: [{ kind: "policy", line: ADDED, op: "added" }], askSection: "" });
    const line = document.querySelector('[data-k="p2"]') as HTMLElement;
    expect(line.querySelectorAll(".ob-ch")).toHaveLength(ADDED.length);
    expect(line).toHaveTextContent(`${ADDED}●`);
    expect(line.querySelector(".ob-mark.is-ask")).not.toBeNull();
    expect(document.querySelector('[data-k="p0"] .ob-ch')).toBeNull();
  });

  it("聞いている間は文書に直接書け、足した行だけを回答として渡す", () => {
    const { onAnswer } = doc({ kind: "policy", text: `${DEFAULTS.autonomy}\n${ADDED}`, changed: [{ kind: "policy", line: ADDED, op: "added" }], askSection: "" });
    const box = screen.getByRole("textbox", { name: "実行役の自走方針のプロンプト" });
    expect(box).toHaveAttribute("contenteditable", "plaintext-only");
    expect(box).toHaveAttribute("aria-readonly", "false");
    // 素の文だけを書ける欄では、行の区切りは改行の文字で入る
    box.append("\n- 注文の金額に関わる変更は、PR を出す前に人に見せる\n- 返金の操作はしない");
    fireEvent.input(box);
    fireEvent.blur(box);
    expect(onAnswer).toHaveBeenCalledWith("- 注文の金額に関わる変更は、PR を出す前に人に見せる / - 返金の操作はしない");
  });
});

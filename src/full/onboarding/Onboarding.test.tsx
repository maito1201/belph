import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BelphClient } from "../../api/client";
import { createMockClient, demoFirstRun, demoSnapshot, type MockClient } from "../../api/mockClient";
import type { Snapshot } from "../../api/types";
import { useBelph } from "../../state/useBelph";
import Onboarding from "./Onboarding";
import type { ObMode } from "./types";

beforeEach(() => {
  vi.useFakeTimers();
  // jsdom には scrollIntoView が無い
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  delete (Element.prototype as Partial<Element>).scrollIntoView;
  delete (window as { matchMedia?: unknown }).matchMedia;
});

/** バックエンドの状態を購読して、対話の画面を出す */
function Harness(props: { client: BelphClient; mode: ObMode; onPreview(preview: boolean): void; onFinish(): void }) {
  const { snapshot, streaming } = useBelph(props.client);
  if (!snapshot) return null;
  return <Onboarding snapshot={snapshot} streaming={streaming} {...props} />;
}

const tick = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
/** 発言の動きと、場面の動きと、アシスタントの応答が終わるまで待つ。図の合図は流れ続けるので、時間を決めて進める。
 *  場面の動きの終わりは描画の後に伝わるので、区切って進める */
async function settle() {
  for (let i = 0; i < 6; i++) await tick(2000);
}

interface Options {
  mode?: ObMode;
  /** 再開する章 */
  chapter?: number;
  edit?(s: Snapshot): void;
  prepare?(client: MockClient): void;
}

/** 対話の画面を出す。最初の拍の発言と動きは待たない */
async function begin(o: Options = {}) {
  const s: Snapshot = o.mode === "edit" ? demoSnapshot() : demoFirstRun(demoSnapshot());
  if (o.chapter !== undefined) s.settings.onboardingChapter = o.chapter;
  o.edit?.(s);
  const client = createMockClient(s, "full");
  o.prepare?.(client);
  const onFinish = vi.fn();
  const onPreview = vi.fn();
  render(<Harness client={client} mode={o.mode ?? "setup"} onPreview={onPreview} onFinish={onFinish} />);
  // 最初の snapshot が届くと、対話が始まる
  await tick();
  return { client, onFinish, onPreview };
}

/** 対話の画面を出して、最初の拍の発言と動きと、裏の応答を待つ */
async function open(o: Options = {}) {
  const opened = await begin(o);
  await settle();
  return opened;
}

const callsOf = (client: MockClient, method: string) => client.calls.filter((c) => c.method === method).map((c) => c.args);
const lastCall = (client: MockClient, method: string) => callsOf(client, method).slice(-1)[0];
const press = (name: RegExp | string) => fireEvent.click(screen.getByRole("button", { name }));
/** 次の拍へ進み、その拍の発言が出終わるまで待つ */
async function next(times = 1) {
  for (let i = 0; i < times; i++) {
    press(/^次へ/);
    await settle();
  }
}
/** 帯の入力欄に書いて Enter で送り、応答を待つ */
async function type(text: string) {
  const input = screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
  fireEvent.change(input, { target: { value: text } });
  fireEvent.keyDown(input, { key: "Enter" });
  await settle();
}
const scene = () => document.querySelector(".ob-scene")!;
const tab = (name: RegExp) => screen.getByRole("tab", { name });
const silence = () => vi.spyOn(console, "error").mockImplementation(() => {});

describe("初期設定の始まり", () => {
  it("初回は挨拶のアイコンだけを出し、ボードは出さない", async () => {
    const { client } = await open();
    expect(screen.getByRole("img", { name: "Belph" })).toBeInTheDocument();
    expect(scene()).toHaveClass("is-intro");
    expect(screen.getByRole("button", { name: /^はじめる/ })).toBeInTheDocument();
    expect(document.querySelector(".board")).toBeNull();
    expect(callsOf(client, "updateSettings")).toEqual([]);
  });

  it("「はじめる」で決める4つが出て、「次へ」で業務の説明へ進み、章の頭で到達した章を保存する", async () => {
    const { client } = await open();
    press(/^はじめる/);
    await settle();
    expect(screen.queryByRole("img", { name: "Belph" })).toBeNull();
    expect(scene()).not.toHaveClass("is-intro");
    for (const name of ["業務の説明", "自走方針", "オートメーション", "段階と受け入れ要件"]) expect(screen.getByRole("region", { name })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "自走方針" })).toHaveTextContent("AI が確認なしで進めてよい範囲");
    expect(callsOf(client, "updateSettings")).toEqual([]);

    await next();
    // 業務の説明はまだ空なので、例文が入っている
    expect(screen.getByRole("region", { name: "業務の説明" })).toHaveTextContent("Web サービスを開発するエンジニア");
    expect(screen.queryByRole("region", { name: "自走方針" })).toBeNull();
    expect(callsOf(client, "updateSettings")).toEqual([[{ onboardingChapter: 1 }]]);
  });

  it("動きを減らす設定では、場面を現れる動きなしで出す", async () => {
    (window as { matchMedia?: unknown }).matchMedia = () => ({ matches: true });
    await open();
    expect(scene()).not.toHaveClass("is-play");
  });
});

describe("業務の説明と自走方針", () => {
  it("聞いている節に直接書けて、回答で保存された内容が文書に出る", async () => {
    const { client } = await open({ chapter: 1 });
    expect(screen.queryByRole("textbox", { name: "役割に書く" })).toBeNull();
    await next();
    expect(screen.getByRole("textbox", { name: "役割に書く" })).toBeInTheDocument();

    press("合っています");
    await settle();
    expect(callsOf(client, "onboardingSay")).toContainEqual(["profile_role", null, "合っています"]);
    expect(screen.getByRole("region", { name: "業務の説明" })).toHaveTextContent("ネット書店の注文 API を開発するバックエンドエンジニア");
    // 応答を読んでいる間は、どの節も聞いていない
    expect(screen.queryByRole("textbox", { name: "役割に書く" })).toBeNull();

    await next();
    expect(screen.getByRole("textbox", { name: "ルーチンに書く" })).toBeInTheDocument();
  });

  it("裏で足された自走方針の行は、その問いの拍で、足した行として出る", async () => {
    await open({ chapter: 2 });
    const doc = () => screen.getByRole("region", { name: "実行役の自走方針" });
    expect(doc()).not.toHaveTextContent("本番のデータを読む・書く操作は行わず");
    await next();
    expect(doc()).toHaveTextContent("本番のデータを読む・書く操作は行わず");
    expect(within(doc()).getByLabelText("足した行")).toBeInTheDocument();
  });
});

describe("場面の替わり", () => {
  const scenes = () => [...document.querySelectorAll(".ob-scene")];

  it("場面が替わる時は、前の場面が薄く消えてから、次の場面が現れる", async () => {
    await open();
    press(/^はじめる/);
    await settle();
    expect(screen.getByRole("region", { name: "オートメーション" })).toBeInTheDocument();
    press(/^次へ/);
    await tick();
    // 消えていく場面だけが残り、操作は受けない
    expect(scenes()).toHaveLength(1);
    expect(scenes()[0]).toHaveAttribute("data-exit");
    expect(scenes()[0]).toHaveAttribute("inert");
    expect(screen.getByRole("region", { name: "オートメーション" })).toBeInTheDocument();
    await tick(240);
    expect(scenes()).toHaveLength(1);
    expect(scenes()[0]).not.toHaveAttribute("data-exit");
    expect(screen.queryByRole("region", { name: "オートメーション" })).toBeNull();
    expect(screen.getByRole("region", { name: "業務の説明" })).toBeInTheDocument();
  });

  it("同じ場面が続く間は、場面を出し直さない", async () => {
    await open({ chapter: 3 });
    const before = scene();
    await next();
    expect(scenes()).toHaveLength(1);
    expect(scene()).toBe(before);
  });

  it("動きを減らす設定では、待たずに次の場面を出す", async () => {
    (window as { matchMedia?: unknown }).matchMedia = () => ({ matches: true });
    await open();
    press(/^はじめる/);
    await tick();
    press(/^次へ/);
    await tick();
    expect(scenes()).toHaveLength(1);
    expect(scenes()[0]).not.toHaveAttribute("data-exit");
    expect(screen.getByRole("region", { name: "業務の説明" })).toBeInTheDocument();
  });
});

describe("オートメーション", () => {
  it("最上位の図で説明し、問いの文が出終わってから、聞いているステップの階層を開く", async () => {
    await open({ chapter: 3 });
    expect(screen.getByRole("group", { name: "ファンクション 収集" })).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "階層" })).toBeNull();
    await next(5);
    expect(screen.getByRole("listitem", { name: /^#12 レビュー: 進行中/ })).toBeInTheDocument();

    press(/^次へ/);
    await tick(300);
    expect(screen.queryByRole("navigation", { name: "階層" })).toBeNull();
    await settle();
    expect(within(screen.getByRole("navigation", { name: "階層" })).getByText("整理")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("heading", { name: "PR レビューを回す" })).toBeInTheDocument();
  });

  it("聞いているステップは図のスイッチで止められ、止めた後は最上位の図へ戻って進む", async () => {
    const { client } = await open({ chapter: 3 });
    await next(6);
    fireEvent.click(screen.getByRole("switch", { name: "有効" }));
    await settle();
    const saved = lastCall(client, "saveWorkflow")[0] as Snapshot["workflow"];
    expect(saved.nodes.find((n) => n.id === "pr_loop")?.enabled).toBe(false);
    expect(callsOf(client, "onboardingSay").some(([step]) => step === "automation")).toBe(false);
    expect(screen.getByRole("group", { name: "ファンクション PR レビューを回す（無効）" })).toBeInTheDocument();
    // 答え終えた後は、スイッチを押せない
    expect(screen.getByRole("switch", { name: "有効" })).toBeDisabled();

    await next();
    expect(screen.queryByRole("navigation", { name: "階層" })).toBeNull();
    expect(screen.getByRole("group", { name: "ファンクション 収集" })).toBeInTheDocument();
  });
});

describe("段階と受け入れ要件", () => {
  const row = () => screen.queryByRole("listitem", { name: /^#12 実装/ });
  const nextButton = () => screen.queryByRole("button", { name: /^次へ/ });
  const dimmed = (el: Element) => el.classList.contains("ob-dim");

  it("仕事1件の行を段階の型の上に出し、行のマスと同じ名前のタブを明るくしてから、項目を明るくする。終わるまで進めない", async () => {
    await begin({ chapter: 4 });
    expect(row()).toBeInTheDocument();
    expect(nextButton()).toBeNull();
    // 始めは行だけが明るい
    expect(dimmed(tab(/^実装/))).toBe(true);
    expect(dimmed(row()!)).toBe(false);
    await tick(1000);
    expect(dimmed(tab(/^実装/))).toBe(false);
    expect(dimmed(tab(/^レビュー/))).toBe(false);
    expect(dimmed(tab(/^QA/))).toBe(true);
    expect(dimmed(row()!)).toBe(false);
    expect(nextButton()).toBeNull();
    await tick(800);
    expect(dimmed(tab(/^QA/))).toBe(false);
    expect(dimmed(screen.getByRole("listitem", { name: /^#12 レビュー/ }))).toBe(true);
    await settle();
    expect(document.querySelectorAll(".prc-item.ob-dim")).toHaveLength(0);
    expect(nextButton()).toBeInTheDocument();
    expect(row()).toBeInTheDocument();
  });

  it("段階を順に開き始めると行は消えていき、開き終わるまで進めない。Enter で開き終えた姿へ飛ばせる", async () => {
    await open({ chapter: 4 });
    press(/^次へ/);
    await tick(1000);
    expect(row()!.closest("[data-in]")).toHaveAttribute("data-in", "out");
    expect(nextButton()).toBeNull();
    fireEvent.keyDown(document.body, { key: "Enter" });
    await tick();
    expect(row()).toBeNull();
    expect(tab(/^レビュー/)).toHaveAttribute("aria-selected", "true");
    expect(nextButton()).toBeInTheDocument();
  });

  it("段階の型を左から順に開いて見せ、利用者が選んだ段階はその拍の間開いておく", async () => {
    await open({ chapter: 4 });
    expect(tab(/^実装/)).toHaveAttribute("aria-selected", "true");

    press(/^次へ/);
    await tick(1700);
    expect(tab(/^要求整理/)).toHaveAttribute("aria-selected", "true");
    await tick(1000);
    expect(tab(/^詳細要件/)).toHaveAttribute("aria-selected", "true");
    await settle();
    expect(tab(/^レビュー/)).toHaveAttribute("aria-selected", "true");
    expect(scene()).not.toHaveClass("is-free");

    fireEvent.click(tab(/^QA/));
    expect(tab(/^QA/)).toHaveAttribute("aria-selected", "true");
    expect(scene()).toHaveClass("is-free");

    await next();
    expect(tab(/^実装/)).toHaveAttribute("aria-selected", "true");
    expect(scene()).not.toHaveClass("is-free");
  });

  it("動きを減らす設定では、開いて回らずに最後の段階を出す", async () => {
    (window as { matchMedia?: unknown }).matchMedia = () => ({ matches: true });
    await open({ chapter: 4 });
    press(/^次へ/);
    await tick();
    expect(tab(/^レビュー/)).toHaveAttribute("aria-selected", "true");
  });

  it("聞いている欄に書く場所を出し、回答で変わった段階を開く", async () => {
    const { client } = await open({ chapter: 4 });
    await next(2);
    expect(screen.getByRole("textbox", { name: "実装の注意点に足す行" })).toBeInTheDocument();

    await type("金額は整数の円で計算する");
    expect(lastCall(client, "onboardingSay")[0]).toBe("stages_rules");
    expect(screen.queryByRole("textbox", { name: "実装の注意点に足す行" })).toBeNull();
    expect(tab(/^実装/)).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("textbox", { name: "実装の注意点" })).toHaveTextContent("金額は整数の円で計算する。小数を使わない");
    expect(within(tab(/^レビュー/)).getByLabelText("変えた段階")).toBeInTheDocument();
  });
});

describe("初期設定の終わり", () => {
  /** 最後の拍まで、何も変えずに進む */
  async function toBoard(o: Options = {}) {
    const opened = await open({ chapter: 4, ...o });
    await next(2);
    press("特にありません");
    await settle();
    press("特にありません");
    await settle();
    press("これでいい");
    await settle();
    return opened;
  }

  it("最後の拍は実物のボードを出し、「ボードを使い始める」で完了を保存してから画面を離れる", async () => {
    const { client, onFinish, onPreview } = await toBoard();
    expect(screen.getByRole("region", { name: /^要対応/ })).toBeInTheDocument();
    // ふだんの画面の切り替えを見せるよう、親に知らせる。それまでの拍では知らせない
    expect(onPreview.mock.calls).toEqual([[true]]);
    expect(document.querySelector(".board")).toHaveAttribute("inert");
    expect(callsOf(client, "finishOnboarding")).toEqual([]);
    expect(onFinish).not.toHaveBeenCalled();

    press(/^ボードを使い始める/);
    await settle();
    expect(callsOf(client, "finishOnboarding")).toEqual([[]]);
    expect(onFinish).toHaveBeenCalledTimes(1);
  });

  it("完了の保存に失敗したら、対話の画面のまま理由を出す", async () => {
    silence();
    const { onFinish } = await toBoard({ prepare: (c) => (c.finishOnboarding = () => Promise.reject(new Error("offline"))) });
    press(/^ボードを使い始める/);
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("完了に失敗しました: offline");
    expect(onFinish).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /^ボードを使い始める/ })).toBeInTheDocument();
  });
});

describe("パーソナライズ設定の変更", () => {
  const cell = (name: string) => screen.getByRole("region", { name });

  it("決める4つに今の内容を出し、変えた所の場面を見せてから、変えた項目に印を付ける", async () => {
    const { client, onFinish } = await open({ mode: "edit" });
    expect(cell("段階と受け入れ要件")).toHaveTextContent(/つの段階 · 受け入れ要件 \d+項目/);
    for (const name of ["業務の説明", "自走方針", "オートメーション", "段階と受け入れ要件"]) expect(cell(name)).not.toHaveTextContent(/保存済み|変更あり/);

    const input = screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
    fireEvent.change(input, { target: { value: "テストを足さずに実装を終えてしまう" } });
    fireEvent.keyDown(input, { key: "Enter" });
    // 応答で設定が変わった直後は、変わる前の内容で段階を出す
    const reply = "原因は、実装の受け入れ要件にありそうです。";
    for (let i = 0; i < 400 && !screen.queryByRole("tab", { name: /^実装/ }); i++) await tick(50);
    expect(screen.getByRole("textbox", { name: "項目1の確かめ方" })).not.toHaveTextContent("変えた関数ごとに");
    await settle();
    expect(screen.getByRole("region", { name: "アシスタントとのチャット" })).toHaveTextContent(reply);
    expect(tab(/^実装/)).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("textbox", { name: "項目1の確かめ方" })).toHaveTextContent("変えた関数ごとに、それを確かめるテストの名前を挙げる。");

    await next();
    expect(cell("段階と受け入れ要件")).toHaveTextContent("変更あり");
    expect(cell("オートメーション")).not.toHaveTextContent(/保存済み|変更あり/);

    press("もう無い");
    await settle();
    expect(onFinish).toHaveBeenCalledTimes(1);
    expect(callsOf(client, "finishOnboarding")).toEqual([]);
  });

  it("足したステップは、それが入った階層の図で選んで見せる", async () => {
    await open({ mode: "edit" });
    await type("レビューの前に、注文データを検査するステップを足して");
    expect(within(screen.getByRole("navigation", { name: "階層" })).getByText("PR レビューを回す")).toHaveAttribute("aria-current", "page");
    const step = screen.getByRole("group", { name: /検査役: 注文データを検査する/ });
    expect(step).not.toHaveClass("ob-dim");
    expect(screen.getByRole("heading", { name: "検査役: 注文データを検査する" })).toBeInTheDocument();

    await next();
    expect(screen.getByRole("region", { name: "オートメーション" })).toHaveTextContent("変更あり");
  });

  it("線が外されただけの変更は、その線のあった階層の図を見せる", async () => {
    const { client } = await open({ mode: "edit" });
    const workflow = (await client.getSnapshot()).workflow;
    // アシスタントに頼んでいる間に届いた変更
    const input = screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
    fireEvent.change(input, { target: { value: "このつなぎは要らない" } });
    fireEvent.keyDown(input, { key: "Enter" });
    act(() => client.emit("workflow-changed", { ...workflow, edges: workflow.edges.filter((e) => !(e.from === "pr_in" && e.to === "pr_changes")) }));
    await settle();
    expect(within(screen.getByRole("navigation", { name: "階層" })).getByText("PR レビューを回す")).toHaveAttribute("aria-current", "page");
  });

  it("自走方針の行が消されただけの変更は、自走方針の文書を見せる", async () => {
    const { client } = await open({ mode: "edit", edit: (s) => (s.settings.autoPrompts.autonomy = "- 自分で確かめる\n- 返金の操作はしない") });
    const settings = (await client.getSnapshot()).settings;
    const input = screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
    fireEvent.change(input, { target: { value: "返金の行は要らない" } });
    fireEvent.keyDown(input, { key: "Enter" });
    act(() => client.emit("settings-changed", { ...settings, autoPrompts: { autonomy: "- 自分で確かめる" } }));
    await settle();
    expect(screen.getByRole("region", { name: "実行役の自走方針" })).toBeInTheDocument();
  });

  it("手動編集では対象の入力だけを表示し、項目一覧に戻ると対話の下書きを復元する", async () => {
    const { client } = await open({ mode: "edit" });
    const conversation = () => screen.queryByRole("textbox", { name: "アシスタントへのメッセージ" });
    fireEvent.change(conversation()!, { target: { value: "注文を探す場所を追加したい" } });
    // 4項目から: 業務の説明を自分で書いて保存する
    press("業務の説明を開く");
    await settle();
    const profile = screen.getByRole("textbox", { name: "業務の説明" });
    expect(profile).toHaveAccessibleDescription(/次回の収集と実行/);
    expect(conversation()).toBeNull();
    expect(screen.queryByRole("region", { name: "アシスタントとのチャット" })).toBeNull();
    fireEvent.change(profile, { target: { value: "## 役割\nネット書店の在庫 API を開発する" } });
    press("業務の説明を保存");
    await settle();
    expect(lastCall(client, "updateSettings")).toEqual([{ workProfile: "## 役割\nネット書店の在庫 API を開発する" }]);
    // 手で直した物は、アシスタントが変えた所として場面を替えない。入力欄は開いたまま
    expect(screen.getByRole("textbox", { name: "業務の説明" })).toHaveValue("## 役割\nネット書店の在庫 API を開発する");
    expect(conversation()).toBeNull();

    // 章の見出しから: 自走方針、オートメーションの図、段階の型
    const chapters = within(screen.getByRole("navigation", { name: "章" }));
    fireEvent.click(chapters.getByRole("button", { name: "自走方針" }));
    await settle();
    expect(screen.getByRole("textbox", { name: "実行役の自走方針のプロンプト" })).toBeInTheDocument();
    expect(conversation()).toBeNull();
    expect(screen.getByRole("region", { name: "実行役の自走方針" })).toHaveTextContent("操作の承認設定を変更しません");
    fireEvent.click(chapters.getByRole("button", { name: "オートメーション" }));
    await settle();
    expect(screen.getByRole("button", { name: /ノードを追加|追加/ })).toBeInTheDocument();
    expect(conversation()).toBeNull();
    fireEvent.click(chapters.getByRole("button", { name: "段階と受け入れ要件" }));
    await settle();
    expect(screen.getByRole("region", { name: "段階の型" })).toBeInTheDocument();
    expect(conversation()).toBeNull();

    fireEvent.click(chapters.getByRole("button", { name: "項目一覧に戻る" }));
    await settle();
    expect(screen.getByRole("region", { name: "業務の説明" })).toHaveTextContent("変更あり");
    expect(conversation()).toHaveValue("注文を探す場所を追加したい");
  });

  it("自走方針では実行役への指示だけを保存し、既定に戻す操作にも保存を必要とする", async () => {
    const { client } = await open({ mode: "edit" });
    press("自走方針を開く");
    await settle();
    const policy = () => screen.getByRole("textbox", { name: "実行役の自走方針のプロンプト" });
    const original = (policy() as HTMLTextAreaElement).value;
    const text = "調査は進めてよい。公開前に確認を求める。";
    fireEvent.change(policy(), { target: { value: text } });
    expect(screen.getByText("未保存の変更があります")).toBeVisible();
    press("プロンプトを保存");
    await settle();
    expect(lastCall(client, "updateSettings")).toEqual([{ autoPrompts: { autonomy: text } }]);
    expect(policy()).toHaveValue(text);
    expect(screen.getByRole("button", { name: "プロンプトを保存" })).toBeDisabled();
    press("既定に戻す");
    expect(policy()).toHaveValue(original);
    expect(callsOf(client, "updateSettings")).toHaveLength(1);
    press("プロンプトを保存");
    await settle();
    expect(lastCall(client, "updateSettings")).toEqual([{ autoPrompts: { autonomy: "" } }]);
  });

  it("初期設定でも、場面の欄を押すと、開いていた段階を手で直せる画面に替わる。直して保存すると場面へ戻る", async () => {
    const { client } = await open({ chapter: 4 });
    // 実装の段階が開いている。受け入れ要件の項目を押す
    fireEvent.click(document.querySelector(".ob-scene .prc-input")!);
    await settle();
    const editor = within(screen.getByRole("region", { name: "段階の型" }));
    expect(editor.getByRole("tab", { name: /実装/ })).toHaveAttribute("aria-selected", "true");
    const cautions = editor.getByRole("textbox", { name: /注意点/ });
    fireEvent.change(cautions, { target: { value: "金額は整数の円で計算する" } });
    fireEvent.click(editor.getByRole("button", { name: "保存" }));
    await settle();
    const saved = lastCall(client, "updateSettings")![0] as { phaseRules: { phase: string; cautions: string }[] };
    expect(saved.phaseRules.find((r) => r.phase === "implementation")!.cautions).toBe("金額は整数の円で計算する");
    // 保存すると場面へ戻り、直した内容が出る。対話は続いている
    expect(screen.queryByRole("button", { name: "保存" })).toBeNull();
    expect(screen.queryByRole("button", { name: "説明に戻る" })).toBeNull();
    expect(scene()).toHaveTextContent("金額は整数の円で計算する");
    // 直さずに戻ることもできる
    fireEvent.click(document.querySelector(".ob-scene .prc-input")!);
    await settle();
    expect(screen.getByRole("button", { name: "保存" })).toBeInTheDocument();
    press("説明に戻る");
    await settle();
    expect(screen.queryByRole("button", { name: "保存" })).toBeNull();
    expect(screen.queryByRole("button", { name: "説明に戻る" })).toBeNull();
  });

  it("アシスタントが出すと決めた画面を開く。段階とノードは、指された所を開く", async () => {
    const { client } = await open({ mode: "edit" });
    act(() => client.emit("personalize-show", { part: "stages", phase: "review" }));
    await settle();
    expect(within(screen.getByRole("region", { name: "段階の型" })).getByRole("tab", { name: /レビュー/ })).toHaveAttribute("aria-selected", "true");
    act(() => client.emit("personalize-show", { part: "automation", node: "pr_loop" }));
    await settle();
    expect(screen.getByRole("textbox", { name: "名前" })).toHaveValue("PR レビューを回す");
  });

  it("止めたステップは、その階層の図で選んで見せる", async () => {
    await open({ mode: "edit" });
    await type("PR のレビューは止めて");
    // 場面が替わってから、変更を見せるまでの間
    await tick(1000);
    expect(within(screen.getByRole("navigation", { name: "階層" })).getByText("整理")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("group", { name: "ファンクション PR レビューを回す（無効）" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "有効" })).toBeDisabled();

    await next();
    expect(screen.getByRole("region", { name: "オートメーション" })).toHaveTextContent("止めたステップ");
    expect(screen.getByRole("region", { name: "オートメーション" })).toHaveTextContent("変更あり");
  });
});

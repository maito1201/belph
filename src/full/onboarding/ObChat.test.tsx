import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { StrictMode, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BelphClient } from "../../api/client";
import { createMockClient, demoFirstRun, demoSnapshot, type MockClient } from "../../api/mockClient";
import type { Snapshot } from "../../api/types";
import { useBelph } from "../../state/useBelph";
import ObChat from "./ObChat";
import type { ObMode } from "./types";
import { useOnboarding, type Onboarding } from "./useOnboarding";

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  delete (window as { matchMedia?: unknown }).matchMedia;
});

interface Probe {
  ob: Onboarding;
}

/** ステージの代わりに、場面の動きが終わったと知らせるまでの時間（ms） */
const MOTION = 2000;

interface HarnessProps {
  client: BelphClient;
  mode: ObMode;
  /** 場面の動きの終わりを、テストが自分で知らせる */
  manualRest?: boolean;
  onDone(): Promise<void>;
  onState(ob: Onboarding): void;
}

function Inner(props: HarnessProps & { snapshot: Snapshot; streaming: string }) {
  const { onState, manualRest, ...options } = props;
  const ob = useOnboarding(options);
  useEffect(() => {
    onState(ob);
  });
  const { moving, rest } = ob;
  useEffect(() => {
    if (!moving || manualRest) return;
    const timer = setTimeout(rest, MOTION);
    return () => clearTimeout(timer);
  }, [moving, manualRest, rest]);
  return <ObChat ob={ob} />;
}

/** バックエンドの状態を購読して、対話の進行と下の帯を出す（ステージは出さない） */
function Harness(props: HarnessProps) {
  const { snapshot, streaming } = useBelph(props.client);
  if (!snapshot) return null;
  return <Inner snapshot={snapshot} streaming={streaming} {...props} />;
}

const tick = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
/** 発言の動きと、アシスタントの応答が全部終わるまで待つ */
const settle = () => act(() => vi.runAllTimersAsync());

interface Options {
  mode?: ObMode;
  /** 再開する章 */
  chapter?: number;
  edit?(s: Snapshot): void;
  prepare?(client: MockClient): void;
  manualRest?: boolean;
  onDone?(): Promise<void>;
}

async function open(o: Options = {}) {
  const s = o.mode === "edit" ? demoSnapshot() : demoFirstRun(demoSnapshot());
  if (o.chapter !== undefined) s.settings.onboardingChapter = o.chapter;
  o.edit?.(s);
  const client = createMockClient(s, "full");
  o.prepare?.(client);
  const onDone = vi.fn(o.onDone ?? (() => Promise.resolve()));
  const probe = {} as Probe;
  render(<Harness client={client} mode={o.mode ?? "setup"} manualRest={o.manualRest} onDone={onDone} onState={(ob) => (probe.ob = ob)} />);
  // 最初の snapshot が届いて対話が始まってから、発言と裏の応答を待つ
  await tick();
  await settle();
  return { client, onDone, probe };
}

const callsOf = (client: MockClient, method: string) => client.calls.filter((c) => c.method === method).map((c) => c.args);
const button = (name: RegExp | string) => screen.getByRole("button", { name });
const press = (name: RegExp | string) => fireEvent.click(button(name));
const input = () => screen.getByRole("textbox", { name: "アシスタントへのメッセージ" });
const log = () => screen.getByRole("region", { name: "アシスタントとのチャット" }).querySelector(".chat-log")!;
/** 次の拍へ進み、その拍の発言が出終わるまで待つ */
async function next(times = 1) {
  for (let i = 0; i < times; i++) {
    press(/^次へ/);
    await settle();
  }
}
/** 入力欄に書いて Enter で送る */
function type(text: string) {
  fireEvent.change(input(), { target: { value: text } });
  fireEvent.keyDown(input(), { key: "Enter" });
}
const silence = () => vi.spyOn(console, "error").mockImplementation(() => {});

describe("初期設定の最初の拍", () => {
  it("挨拶と「はじめる」だけを出し、履歴の分析を裏で始める", async () => {
    const { client } = await open();
    expect(log()).toHaveTextContent("はじめまして、Belph です。");
    expect(button(/^はじめる/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "質問・修正を頼む" })).toBeNull();
    expect(screen.queryByRole("button", { name: "戻る" })).toBeNull();
    expect(screen.getByRole("region", { name: "アシスタントとのチャット" })).toHaveClass("is-intro");
    expect(callsOf(client, "onboardingSay")).toEqual([["profile_guess", null, null]]);
    // 裏で取った推定は、その問いの拍に着くまで帯に出さない
    expect(log()).not.toHaveTextContent("利用履歴");
  });

  it("話している間は「応答中」で、Enter で最後まで飛ばせる", async () => {
    const s = demoFirstRun(demoSnapshot());
    const client = createMockClient(s, "full");
    render(<Harness client={client} mode="setup" onDone={() => Promise.resolve()} onState={() => {}} />);
    await tick();
    expect(screen.getByRole("status")).toHaveTextContent("応答中");
    expect(screen.getByLabelText("アシスタントが入力中")).toBeInTheDocument();
    expect(log()).not.toHaveTextContent("はじめまして");

    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(log()).toHaveTextContent("はじめまして、Belph です。");
    expect(button(/^はじめる/)).toBeInTheDocument();
    expect(screen.getByText("待機中")).toBeInTheDocument();
  });

  it("「はじめる」で、発言とボタンが消えてから次の拍が出る。章の行に今の章が出る", async () => {
    const { probe } = await open();
    press(/^はじめる/);
    expect(screen.getByRole("region", { name: "アシスタントとのチャット" })).toHaveClass("is-leaving");
    expect(probe.ob.beat.id).toBe("0");
    await settle();
    expect(probe.ob.beat.id).toBe("1");
    expect(log()).toHaveTextContent("使い始める前に、4つ決めます。");
    expect(log()).not.toHaveTextContent("はじめまして");
    const chapters = screen.getByRole("navigation", { name: "章" });
    expect(within(chapters).getByText("はじめに")).toHaveAttribute("aria-current", "step");
    expect(within(chapters).getByRole("button", { name: "段階と受け入れ要件" })).toHaveClass("is-later");
  });

  it("StrictMode で出し直されても、裏の送信は1回で、発言は最後まで出る", async () => {
    const client = createMockClient(demoFirstRun(demoSnapshot()), "full");
    render(
      <StrictMode>
        <Harness client={client} mode="setup" onDone={() => Promise.resolve()} onState={() => {}} />
      </StrictMode>,
    );
    await tick();
    await settle();
    expect(callsOf(client, "onboardingSay")).toEqual([["profile_guess", null, null]]);
    expect(log()).toHaveTextContent("はじめまして、Belph です。");
    expect(button(/^はじめる/)).toBeInTheDocument();
  });

  it("動きを減らす設定では、待たずに読む時間になり、すぐ次の拍へ移る", async () => {
    (window as { matchMedia?: unknown }).matchMedia = () => ({ matches: true });
    const client = createMockClient(demoFirstRun(demoSnapshot()), "full");
    const probe = {} as Probe;
    render(<Harness client={client} mode="setup" onDone={() => Promise.resolve()} onState={(ob) => (probe.ob = ob)} />);
    await tick();
    press(/^はじめる/);
    expect(probe.ob.beat.id).toBe("1");
    expect(button(/^次へ/)).toBeInTheDocument();
  });
});

describe("拍の移動", () => {
  it("章の頭に初めて着いたら、到達した章を保存する。戻っても保存し直さない", async () => {
    const { client, probe } = await open();
    press(/^はじめる/);
    await settle();
    expect(callsOf(client, "updateSettings")).toEqual([]);
    await next();
    expect(probe.ob.beat.id).toBe("2");
    expect(callsOf(client, "updateSettings")).toEqual([[{ onboardingChapter: 1 }]]);

    press("戻る");
    expect(probe.ob.beat.id).toBe("1");
    await next();
    expect(callsOf(client, "updateSettings")).toEqual([[{ onboardingChapter: 1 }]]);
  });

  it("到達した章の保存に失敗したら、理由を出す", async () => {
    silence();
    await open({ chapter: 0, prepare: (c) => (c.updateSettings = () => Promise.reject(new Error("disk full"))) });
    press(/^はじめる/);
    await settle();
    await next();
    expect(screen.getByRole("alert")).toHaveTextContent("進み具合の保存に失敗しました: disk full");
  });

  it("途中でやめた初期設定は、到達した章の頭から再開する", async () => {
    const { client, probe } = await open({ chapter: 3 });
    expect(probe.ob.beat.id).toBe("8");
    expect(log()).toHaveTextContent("3つめはオートメーションです。");
    expect(callsOf(client, "updateSettings")).toEqual([]);
  });

  it("→ で進み、← で戻る。戻ると、前の拍の発言が出終わった所になる", async () => {
    const { probe } = await open({ chapter: 3 });
    fireEvent.keyDown(document.body, { key: "ArrowRight" });
    await settle();
    expect(probe.ob.beat.id).toBe("9");
    // 同じ場面が続く間は、前の拍の発言を薄くして残す
    expect(log()).toHaveTextContent("3つめはオートメーションです。");
    expect(log().querySelector(".is-old")).toHaveTextContent("3つめはオートメーションです。");

    fireEvent.keyDown(document.body, { key: "ArrowLeft" });
    expect(probe.ob.beat.id).toBe("8");
    expect(probe.ob.turn).toBe("read");
    expect(log()).not.toHaveTextContent("まず収集です。");
  });

  it("書いている最中の欄と、修飾キーつきの矢印では動かない", async () => {
    const { probe } = await open({ chapter: 3 });
    const field = document.createElement("input");
    document.body.append(field);
    fireEvent.keyDown(field, { key: "ArrowRight" });
    fireEvent.keyDown(document.body, { key: "ArrowRight", metaKey: true });
    fireEvent.keyDown(button("質問・修正を頼む"), { key: "Enter" });
    expect(probe.ob.beat.id).toBe("8");
    field.remove();
  });

  it("章の名前を押すと、その章の頭へ飛ぶ", async () => {
    const { probe } = await open({ chapter: 3 });
    fireEvent.click(within(screen.getByRole("navigation", { name: "章" })).getByRole("button", { name: "自走方針" }));
    await settle();
    expect(probe.ob.beat.id).toBe("6");
    expect(log()).toHaveTextContent("2つめは自走方針です。");
    // 場面が入れ替わったら、前の場面の会話は出さない
    expect(log()).not.toHaveTextContent("3つめはオートメーションです。");
  });

  it("最後の拍の主ボタンで、対話を終える。失敗したら、その拍のまま理由を出す", async () => {
    silence();
    const onDone = vi.fn<() => Promise<void>>().mockRejectedValueOnce(new Error("offline")).mockResolvedValue();
    const { probe } = await open({ chapter: 4, onDone });
    // 今いる章の頭へ飛び直しても、発言を重ねて出さない
    act(() => probe.ob.jump(4));
    await settle();
    expect(log().querySelectorAll(".ob-line")).toHaveLength(1);
    await next(2);
    // 14・15・15.5 は、保存する物が無い候補で進む
    for (const label of ["特にありません", "特にありません", "これでいい"]) {
      press(label);
      await settle();
    }
    expect(probe.ob.beat.id).toBe("16");
    press(/^ボードを使い始める/);
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("完了に失敗しました: offline");
    expect(probe.ob.beat.id).toBe("16");

    press(/^ボードを使い始める/);
    expect(screen.getByRole("status")).toHaveTextContent("応答中");
    await settle();
    expect(onDone).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("場面の動きがある拍", () => {
  const primary = () => screen.queryByRole("button", { name: /^次へ/ });
  /** 場面が、動きが終わったと知らせる */
  async function rest(probe: Probe) {
    act(() => probe.ob.rest());
    await settle();
  }

  it("動きが終わるまで「次へ」を出さず、終わりを知らされたら読む時間になる", async () => {
    const { probe } = await open({ chapter: 3, manualRest: true });
    expect(probe.ob.beat.id).toBe("8");
    expect(log()).toHaveTextContent("3つめはオートメーションです。");
    expect(probe.ob.moving).toBe(true);
    expect(screen.getByRole("status")).toHaveTextContent("応答中");
    expect(primary()).toBeNull();
    await rest(probe);
    expect(probe.ob.moving).toBe(false);
    expect(primary()).toBeInTheDocument();
  });

  it("動きの後に言う文は、動きが終わってから出る", async () => {
    const { probe } = await open({ chapter: 3, manualRest: true });
    for (const id of ["9", "9.5", "10", "10.5", "10.7"]) {
      await rest(probe);
      press(/^次へ/);
      await settle();
      expect(probe.ob.beat.id).toBe(id);
    }
    expect(log()).toHaveTextContent("5分後、また左から回ります。");
    expect(log()).not.toHaveTextContent("これを、最後の段階が済むまで繰り返します。");
    expect(primary()).toBeNull();
    await rest(probe);
    expect(log()).toHaveTextContent("これを、最後の段階が済むまで繰り返します。");
    expect(primary()).toBeInTheDocument();
  });

  it("動きの途中で Enter を押すと、動きを最後まで飛ばして、文を全部出す。次の Enter で進む", async () => {
    const { probe } = await open({ chapter: 3, manualRest: true });
    await rest(probe);
    for (let i = 0; i < 5; i++) {
      press(/^次へ/);
      await settle();
      if (i < 4) await rest(probe);
    }
    expect(probe.ob.beat.id).toBe("10.7");
    expect(probe.ob.moving).toBe(true);
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(probe.ob.beat.id).toBe("10.7");
    expect(probe.ob.moving).toBe(false);
    expect(log()).toHaveTextContent("これを、最後の段階が済むまで繰り返します。");
    expect(primary()).toBeInTheDocument();
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(probe.ob.beat.id).toBe("11");
  });

  it("戻って着いた拍では、動きを待たない", async () => {
    const { probe } = await open({ chapter: 3, manualRest: true });
    await rest(probe);
    press(/^次へ/);
    await settle();
    fireEvent.keyDown(document.body, { key: "Enter" });
    press("戻る");
    expect(probe.ob.beat.id).toBe("8");
    expect(probe.ob.moving).toBe(false);
    expect(primary()).toBeInTheDocument();
  });

  it("動きの無い拍で届いた終わりの知らせは、無視する", async () => {
    const { probe } = await open({ chapter: 1 });
    const before = probe.ob;
    act(() => probe.ob.rest());
    expect(probe.ob).toBe(before);
  });
});

describe("最後の拍の発言", () => {
  /** 第4章の頭から、保存する物が無い候補だけで最後の拍まで進む */
  async function toEnd(edit?: (s: Snapshot) => void) {
    const opened = await open({ chapter: 4, edit });
    await next(2);
    for (const label of ["特にありません", "特にありません", "これでいい"]) {
      press(label);
      await settle();
    }
    expect(opened.probe.ob.beat.id).toBe("16");
    return opened;
  }

  it("業務の説明が空なら、仕事は集めないので、決まったことだけを言う", async () => {
    await toEnd();
    expect(log().textContent).toBe("これで決まりました。");
  });

  it("業務の説明があれば、今ある仕事を集めると言う", async () => {
    await toEnd((s) => (s.settings.workProfile = "## 役割\nネット書店の注文 API の開発"));
    expect(log().textContent).toBe("これで決まりました。今ある仕事を集めてきます。");
  });
});

describe("あなたの番", () => {
  it("裏で取った問いを出し、候補を押すとその文を送る。応答中は進めず、応答が終わると読む時間になる", async () => {
    const { client, probe } = await open({ chapter: 1 });
    expect(log()).not.toHaveTextContent("利用履歴");
    await next();
    expect(probe.ob.beat.id).toBe("3");
    expect(log()).toHaveTextContent("Claude の利用履歴を分析");
    expect(log()).toHaveTextContent("ネット書店の注文 API の開発が中心のようです。合っていますか？");
    expect(screen.getByText("あなたの番")).toBeInTheDocument();
    expect(input()).toHaveAttribute("placeholder", "合っているか、違う所を入力");
    expect(input()).toHaveFocus();

    press("合っています");
    // 問いはもうチャットに保存されているので、聞いた文は送らない
    expect(callsOf(client, "onboardingSay")).toEqual([
      ["profile_guess", null, null],
      ["profile_role", null, "合っています"],
    ]);
    await tick(60);
    expect(screen.getByRole("status")).toHaveTextContent("応答中");
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(log().querySelector(".msg-user-box")).toHaveTextContent("合っています");
    fireEvent.keyDown(document.body, { key: "Enter" });
    fireEvent.keyDown(document.body, { key: "ArrowLeft" });
    probe.ob.jump(0);
    expect(probe.ob.beat.id).toBe("3");

    await settle();
    expect(probe.ob.turn).toBe("read");
    expect(button(/^次へ/)).toBeInTheDocument();
    expect(log()).toHaveTextContent("役割とタスクの出どころを書きました。");
    expect(probe.ob.changed).toEqual([
      { kind: "profile", section: "## 役割" },
      { kind: "profile", section: "## タスクの出どころ" },
    ]);
    expect(probe.ob.saved).toBe(true);
    expect(callsOf(client, "onboardingSay")).toHaveLength(2);
  });

  it("応答の途中の文章を、帯に出す", async () => {
    const { client } = await open({ chapter: 1 });
    await next();
    press("合っています");
    await tick(60);
    act(() => client.emit("chat-stream", { text: "役割とタスクの" }));
    expect(log()).toHaveTextContent("役割とタスクの");
    expect(screen.queryByLabelText("アシスタントが入力中")).toBeNull();
  });

  it("保存する物が無い候補は、アシスタントを呼ばずに次の拍へ進む。空の Enter は1個目の候補と同じ", async () => {
    const { client, probe } = await open({ chapter: 1 });
    await next();
    press("合っています");
    await settle();
    await next();
    expect(probe.ob.beat.id).toBe("4");
    const sent = callsOf(client, "onboardingSay").length;

    fireEvent.keyDown(input(), { key: "Enter" });
    await settle();
    expect(probe.ob.beat.id).toBe("5");
    expect(callsOf(client, "onboardingSay")).toHaveLength(sent);
    expect(probe.ob.saved).toBe(false);
  });

  it("入力して Enter で送ると、画面が聞いた文と回答を送る。IME の変換中は送らない", async () => {
    const { client, probe } = await open({ chapter: 1 });
    await next();
    press("合っています");
    await settle();
    await next();
    fireEvent.change(input(), { target: { value: "毎週月曜に注文エラーを集計" } });
    fireEvent.keyDown(input(), { key: "Enter", keyCode: 229 });
    fireEvent.keyDown(input(), { key: "Enter", shiftKey: true });
    // 書きかけの間は、矢印で拍を動かさない
    fireEvent.keyDown(input(), { key: "ArrowLeft" });
    expect(probe.ob.beat.id).toBe("4");
    expect(callsOf(client, "onboardingSay")).toHaveLength(2);

    fireEvent.submit(input().closest("form")!);
    expect(callsOf(client, "onboardingSay")[2]).toEqual(["profile_routine", "決まった曜日にやる作業はありますか？", "毎週月曜に注文エラーを集計"]);
    await settle();
    expect(probe.ob.changed).toEqual([{ kind: "profile", section: "## ルーチン" }]);
  });

  it("空の入力欄では、→ で1個目の候補を送り、← で戻る", async () => {
    const { probe } = await open({ chapter: 4 });
    await next(2);
    expect(probe.ob.beat.id).toBe("14");
    fireEvent.keyDown(input(), { key: "ArrowRight" });
    await settle();
    expect(probe.ob.beat.id).toBe("15");
    fireEvent.keyDown(input(), { key: "ArrowLeft" });
    expect(probe.ob.beat.id).toBe("14");
    press("戻る");
    expect(probe.ob.beat.id).toBe("13.5");
  });

  it("送信に失敗したら、入力が戻り、理由が出て、あなたの番のまま", async () => {
    silence();
    const { client, probe } = await open({ chapter: 4 });
    await next(2);
    client.onboardingSay = vi.fn().mockRejectedValue(new Error("offline"));
    type("金額は整数の円で計算する");
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
    expect(input()).toHaveValue("金額は整数の円で計算する");
    expect(probe.ob.turn).toBe("ask");
    expect(log().querySelector(".msg-user-box")).toBeNull();
  });

  it("場面に直接書いた回答の送信に失敗したら、書いた文を入力欄に戻す", async () => {
    silence();
    const { client, probe } = await open({ chapter: 4 });
    await next(2);
    client.onboardingSay = vi.fn().mockRejectedValue(new Error("offline"));
    act(() => probe.ob.answer("金額は整数の円で計算する"));
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
    expect(probe.ob.turn).toBe("ask");
    expect(input()).toHaveValue("金額は整数の円で計算する");
  });

  it("設定が変わらない応答では、保存したことにしない", async () => {
    const { client, probe } = await open({ chapter: 2 });
    await next();
    expect(probe.ob.beat.id).toBe("7");
    type("今のままで様子を見たい");
    expect(callsOf(client, "onboardingSay")[1]).toEqual(["policy", null, "今のままで様子を見たい"]);
    await settle();
    expect(probe.ob.turn).toBe("read");
    expect(log()).toHaveTextContent("自走方針は、今の内容のままにします。");
    expect(probe.ob.changed).toEqual([]);
    expect(probe.ob.saved).toBe(false);
    expect(log()).not.toHaveTextContent("保存しました");
  });

  it("場面に直接書いた行を回答として送る。聞いた文が複数なら、改行でつないで送る", async () => {
    const { client, probe } = await open({ chapter: 3 });
    await next(6);
    expect(probe.ob.beat.id).toBe("11");
    expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(expect.arrayContaining(["このままでいい", "PR のレビューは自分でやるから止めて"]));
    act(() => probe.ob.answer("  "));
    expect(callsOf(client, "onboardingSay")).toEqual([]);

    act(() => probe.ob.answer("PR のレビューは自分でやるから止めて"));
    expect(callsOf(client, "onboardingSay")).toEqual([
      [
        "automation",
        "オートメーションの内容は、細かく設定できます。足したいステップや、変えたいステップがあれば、私に言ってください。\nたとえば、AI による PR のレビューが要らなければ、止められます。",
        "PR のレビューは自分でやるから止めて",
      ],
    ]);
    await settle();
    expect(probe.ob.changed).toEqual([{ kind: "node", id: "pr_loop", op: "changed" }]);
    expect(probe.ob.shown.workflow.nodes.find((n) => n.id === "pr_loop")!.enabled).toBe(false);
  });

  it("聞いているノードのスイッチを切るのは、言葉で頼むのと同じ。アシスタントは呼ばない", async () => {
    const { client, probe } = await open({ chapter: 3 });
    await next(6);
    act(() => probe.ob.toggleNode("collect", false));
    expect(callsOf(client, "saveWorkflow")).toEqual([]);

    act(() => probe.ob.toggleNode("pr_loop", false));
    await settle();
    const saved = callsOf(client, "saveWorkflow");
    expect(saved).toHaveLength(1);
    expect((saved[0][0] as Snapshot["workflow"]).nodes.find((n) => n.id === "pr_loop")!.enabled).toBe(false);
    expect(callsOf(client, "onboardingSay")).toEqual([]);
    expect(probe.ob.turn).toBe("read");
    expect(probe.ob.changed).toEqual([{ kind: "node", id: "pr_loop", op: "changed" }]);

    // 戻すのは、回答ではなくただの切り替え
    act(() => probe.ob.toggleNode("pr_loop", true));
    await settle();
    expect(probe.ob.changed).toEqual([]);
  });

  it("スイッチの保存に失敗したら、理由を出し、あなたの番のまま", async () => {
    silence();
    const { probe } = await open({ chapter: 3, prepare: (c) => (c.saveWorkflow = () => Promise.reject(new Error("invalid"))) });
    await next(6);
    act(() => probe.ob.toggleNode("pr_loop", false));
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("オートメーションの変更に失敗しました: invalid");
    expect(probe.ob.turn).toBe("ask");
  });
});

describe("裏で先に取る物", () => {
  it("裏で取った設定の変更は、その問いの拍に着くまで場面に出さない", async () => {
    const { client, probe } = await open({ chapter: 2 });
    expect(probe.ob.beat.id).toBe("6");
    expect(callsOf(client, "onboardingSay")).toEqual([["policy_carry", null, null]]);
    const line = "- 本番のデータを読む・書く操作は行わず、必要になったら理由を添えて人に回す";
    // 保存はもう済んでいる
    expect((await client.getSnapshot()).settings.autoPrompts.autonomy).toContain(line);
    expect(probe.ob.shown.settings.autoPrompts.autonomy).toBe("");
    expect(probe.ob.changed).toEqual([]);
    expect(log()).not.toHaveTextContent("1行足しました");

    await next();
    expect(probe.ob.beat.id).toBe("7");
    expect(probe.ob.shown.settings.autoPrompts.autonomy).toContain(line);
    expect(probe.ob.changed).toEqual([{ kind: "policy", line, op: "added" }]);
    expect(log()).toHaveTextContent("さっき聞いた、本番のデータは自分でやる、を1行足しました。ほかに変えたい所はありますか？");
    expect(probe.ob.turn).toBe("ask");
  });

  it("何も変えなかった裏の応答の後は、ほかの変更をそのまま見せる", async () => {
    const { client, probe } = await open({ chapter: 1 });
    await act(async () => {
      await client.updateSettings({ defaultCwd: "/Users/me/project/bookstore-api" });
    });
    expect(probe.ob.shown.settings.defaultCwd).toBe("/Users/me/project/bookstore-api");
  });

  it("問いの拍に着いた時に裏の応答がまだなら、応答中で待つ。その間は質問もできない", async () => {
    const client = createMockClient({ ...demoFirstRun(demoSnapshot()), settings: { ...demoSnapshot().settings, onboardingDone: false, onboardingChapter: 1 } }, "full");
    const probe = {} as Probe;
    render(<Harness client={client} mode="setup" onDone={() => Promise.resolve()} onState={(ob) => (probe.ob = ob)} />);
    await tick();
    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(probe.ob.turn).toBe("read");
    expect(button("質問・修正を頼む")).toBeDisabled();
    press(/^次へ/);
    expect(probe.ob.beat.id).toBe("3");
    expect(probe.ob.turn).toBe("talk");
    act(() => client.emit("chat-stream", { text: "Claude の利用履歴を" }));
    expect(log()).toHaveTextContent("Claude の利用履歴を");

    await settle();
    expect(probe.ob.turn).toBe("ask");
    expect(log()).toHaveTextContent("合っていますか？");
  });

  it("裏の送信に失敗したら、問いの拍で理由を出し、あなたの番にする。聞いていない問いに答える候補は出さない", async () => {
    silence();
    let real: MockClient["onboardingSay"] | undefined;
    const prepare = (c: MockClient) => {
      real = c.onboardingSay;
      c.onboardingSay = () => Promise.reject(new Error("offline"));
    };
    const { client, probe } = await open({ chapter: 1, prepare });
    await next();
    expect(probe.ob.beat.id).toBe("3");
    expect(screen.getByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
    expect(probe.ob.turn).toBe("ask");
    expect(screen.queryByRole("button", { name: "合っています" })).toBeNull();
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(probe.ob.turn).toBe("ask");

    // 送れるようになってから拍に入り直すと、取り直して、問いと候補が出る
    client.onboardingSay = real!;
    fireEvent.keyDown(input(), { key: "ArrowLeft" });
    await settle();
    expect(probe.ob.beat.id).toBe("2");
    await next();
    expect(callsOf(client, "onboardingSay")).toEqual([["profile_guess", null, null]]);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(log()).toHaveTextContent("合っていますか？");
    expect(button("合っています")).toBeInTheDocument();
  });

  it("裏の送信に失敗しても、アシスタントを呼ばずに進む候補は出す", async () => {
    silence();
    const { probe } = await open({ chapter: 2, prepare: (c) => (c.onboardingSay = () => Promise.reject(new Error("offline"))) });
    await next();
    expect(probe.ob.beat.id).toBe("7");
    press("これでいい");
    await settle();
    expect(probe.ob.beat.id).toBe("8");
  });
});

describe("読む拍の質問", () => {
  it("「質問・修正を頼む」で入力欄を出し、質問を送ると応答が帯に出る。拍は動かない", async () => {
    const { client, probe } = await open({ chapter: 3 });
    expect(screen.queryByRole("textbox")).toBeNull();
    press("質問・修正を頼む");
    expect(input()).toHaveAttribute("placeholder", "質問や、直したいことを入力");
    expect(button("送信")).toBeDisabled();

    type("あとから変えられますか");
    expect(callsOf(client, "onboardingSay")).toEqual([["question", null, "あとから変えられますか"]]);
    await settle();
    expect(probe.ob.beat.id).toBe("8");
    expect(probe.ob.turn).toBe("read");
    expect(log()).toHaveTextContent("あとから、右下の設定の「設定する」でいつでも変えられます。");
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("質問の入力欄が空のまま Enter を押すと、次の拍へ進む", async () => {
    const { client, probe } = await open({ chapter: 3 });
    press("質問・修正を頼む");
    fireEvent.keyDown(input(), { key: "Enter" });
    await settle();
    expect(probe.ob.beat.id).toBe("9");
    expect(callsOf(client, "onboardingSay")).toEqual([]);
  });

  it("質問の送信に失敗したら、入力が戻り、理由が出る", async () => {
    silence();
    const { client } = await open({ chapter: 3 });
    client.onboardingSay = vi.fn().mockRejectedValue(new Error("offline"));
    press("質問・修正を頼む");
    type("あとから変えられますか");
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
    expect(input()).toHaveValue("あとから変えられますか");
  });
});

describe("変更の対話", () => {
  it("困りごとを聞き、応答で変わった所の場面と章を出す。次の問いに戻り、「もう無い」で終える", async () => {
    const { client, probe, onDone } = await open({ mode: "edit" });
    expect(log()).toHaveTextContent("何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。");
    expect(probe.ob.turn).toBe("ask");
    expect(probe.ob.scene).toBe("four");
    const chapters = screen.getByRole("navigation", { name: "章" });
    expect(within(chapters).getByText("変更")).toHaveAttribute("aria-current", "step");
    // 変更では、章の見出しから、その設定を手で直せる画面を開ける。「変更」で戻る
    fireEvent.click(within(chapters).getByRole("button", { name: "自走方針" }));
    expect(probe.ob.hand).toEqual({ part: "autonomy" });
    expect(probe.ob.scene).toBe("policy");
    expect(probe.ob.turn).toBe("ask");
    fireEvent.click(within(chapters).getByRole("button", { name: "変更" }));
    expect(probe.ob.hand).toBeNull();
    expect(probe.ob.scene).toBe("four");
    // 候補が無い問いでは、空の Enter は何も送らない
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(callsOf(client, "onboardingSay")).toEqual([]);

    type("テストの無い変更が、レビューを通ってしまう");
    expect(callsOf(client, "onboardingSay")).toEqual([
      ["edit", "何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。\n上の項目を押すと、自分の手で直すこともできます。", "テストの無い変更が、レビューを通ってしまう"],
    ]);
    await settle();
    expect(probe.ob.turn).toBe("read");
    expect(probe.ob.changed).toEqual([{ kind: "item", phase: "implementation", id: "tests", op: "changed" }]);
    expect(probe.ob.scene).toBe("stages");
    expect(within(chapters).getByText("段階と受け入れ要件")).toHaveAttribute("aria-current", "step");
    expect(within(chapters).getByRole("button", { name: "変更" })).toBeInTheDocument();

    await next();
    expect(probe.ob.beat.id).toBe("again");
    expect(probe.ob.scene).toBe("four");
    expect(probe.ob.changed).toEqual([]);
    expect(log()).toHaveTextContent("ほかに変えたいことはありますか？");

    type("PR のレビューは自分でやるから止めて");
    expect(callsOf(client, "onboardingSay")[1]).toEqual(["edit", "ほかに変えたいことはありますか？", "PR のレビューは自分でやるから止めて"]);
    await settle();
    expect(probe.ob.scene).toBe("wf");
    await next();
    expect(probe.ob.beat.id).toBe("again");

    press("もう無い");
    await settle();
    expect(onDone).toHaveBeenCalledTimes(1);
    expect(callsOf(client, "onboardingSay")).toHaveLength(2);
    expect(callsOf(client, "updateSettings")).toEqual([]);
  });
});

describe("アシスタントがほかの応答をしている時", () => {
  it("送った手は、先の応答が終わっても待ち続け、自分への応答だけを帯に出す", async () => {
    const { client, probe } = await open({ mode: "edit" });
    // 右のチャットで頼んだことへの応答が、まだ終わっていない
    await act(() => client.sendChat("今日のタスクを進めて"));
    type("PR のレビューは自分でやるから止めて");
    await tick(300);
    expect(log()).not.toHaveTextContent("タスクに");

    // 先の応答が終わり、順番待ちだったこの手が始まった所
    await tick(400);
    expect((await client.getSnapshot()).chat.map((m) => m.text)).toContain("タスクに追加して着手します。");
    expect(probe.ob.turn).toBe("talk");
    expect(screen.queryByRole("button", { name: /^次へ/ })).toBeNull();
    expect(log()).not.toHaveTextContent("タスクに追加して着手します。");

    await settle();
    expect(probe.ob.turn).toBe("read");
    expect(log()).toHaveTextContent("AI による PR のレビューを止めました。");
    expect(log()).not.toHaveTextContent("タスクに追加して着手します。");
    expect(probe.ob.changed).toEqual([{ kind: "node", id: "pr_loop", op: "changed" }]);
  });
});

describe("アシスタントに渡せなかった手", () => {
  /** 送った手を受け付けるだけで、応答しないアシスタント */
  async function unanswered() {
    const opened = await open({ mode: "edit" });
    opened.client.onboardingSay = vi.fn().mockResolvedValue(7);
    type("PR のレビューは自分でやるから止めて");
    await tick(60);
    expect(opened.probe.ob.turn).toBe("talk");
    return opened;
  }
  const engine = async (client: MockClient) => (await client.getSnapshot()).engine;

  it("順番待ちの間に捨てられた手は、チャットに出た理由を応答として出して、待ちを解く", async () => {
    const { client, probe } = await unanswered();
    const reason = { id: 9001, role: "activity" as const, text: "アシスタントの起動に失敗しました: claude コマンドが見つかりません", at: "" };
    const now = await engine(client);
    act(() => client.emit("chat-message", reason));
    act(() => client.emit("engine-changed", { ...now, onboardingTurn: { id: 7, since: 9000, done: true } }));
    expect(probe.ob.turn).toBe("read");
    expect(log()).toHaveTextContent("アシスタントの起動に失敗しました");
  });

  it("後から送られた手が進んでいれば、この手はもう終わっている", async () => {
    const { client, probe } = await unanswered();
    const now = await engine(client);
    act(() => client.emit("engine-changed", { ...now, onboardingTurn: { id: 6, since: 0, done: true } }));
    expect(probe.ob.turn).toBe("talk");
    act(() => client.emit("engine-changed", { ...now, onboardingTurn: { id: 8, since: 0, done: false } }));
    expect(probe.ob.turn).toBe("read");
  });
});

describe("何も変えずに返ってきた応答", () => {
  it("読む番のまま、同じ問いにもう1度答えられる。聞いた文は送り直さない", async () => {
    const { client, probe } = await open({ mode: "edit" });
    type("なんとなく使いにくい");
    await settle();
    expect(log()).toHaveTextContent("分かりました。設定は、今の内容のままにします。");
    expect(probe.ob.turn).toBe("read");
    expect(button(/^次へ/)).toBeInTheDocument();
    expect(input()).toHaveAttribute("placeholder", "変えたいこと、困っていることを入力");

    type("PR のレビューは自分でやるから止めて");
    expect(callsOf(client, "onboardingSay")[1]).toEqual(["edit", null, "PR のレビューは自分でやるから止めて"]);
    await settle();
    expect(probe.ob.beat.id).toBe("E");
    expect(probe.ob.changed).toEqual([{ kind: "node", id: "pr_loop", op: "changed" }]);
    // 変わったので、もう答え直す欄は出さない
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("答え直しの送信に失敗したら、書いた文が戻り、読む番のまま", async () => {
    silence();
    const { client, probe } = await open({ mode: "edit" });
    type("なんとなく使いにくい");
    await settle();
    client.onboardingSay = vi.fn().mockRejectedValue(new Error("offline"));
    type("PR のレビューは自分でやるから止めて");
    await settle();
    expect(screen.getByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
    expect(probe.ob.turn).toBe("read");
    expect(input()).toHaveValue("PR のレビューは自分でやるから止めて");
  });
});

describe("キーボードで進める時のフォーカス", () => {
  it("フォーカスした「次へ」を押して進むと、次の拍の「次へ」にフォーカスが移る", async () => {
    await open({ chapter: 3 });
    const first = button(/^次へ/);
    first.focus();
    fireEvent.click(first);
    await settle();
    expect(first).not.toBeInTheDocument();
    expect(button(/^次へ/)).toHaveFocus();
  });

  it("ボタンにフォーカスしていなければ、フォーカスを動かさない", async () => {
    await open({ chapter: 3 });
    await next();
    expect(document.body).toHaveFocus();
  });
});

describe("発言の流れ", () => {
  it("発言が足されたら、前の発言は上へ流れる", async () => {
    const animate = vi.fn();
    const tops = new Map<string, number>();
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const key = this.dataset.key ?? "";
      // 描き直すたびに、発言は1行ぶん上へ動く
      const top = (tops.get(key) ?? 100) - 20;
      tops.set(key, top);
      return { top } as DOMRect;
    });
    (HTMLElement.prototype as { animate?: unknown }).animate = animate;
    try {
      await open({ chapter: 3 });
      expect(animate).toHaveBeenCalledWith([{ transform: "translateY(20px)" }, { transform: "none" }], { duration: 280, easing: "ease" });
    } finally {
      delete (HTMLElement.prototype as { animate?: unknown }).animate;
    }
  });
});

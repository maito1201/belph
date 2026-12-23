import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BackendEvents, EventName } from "./client";
import { createMockClient, demoFirstRun, demoSnapshot, type MockClient } from "./mockClient";
import type { OnboardingStep, Snapshot } from "./types";

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

/** 初回の起動と同じ状態のモックと、流れたイベントの記録 */
async function firstRun(edit?: (s: Snapshot) => void) {
  const s = demoFirstRun(demoSnapshot());
  edit?.(s);
  const client = createMockClient(s, "full");
  const events: { [E in EventName]?: BackendEvents[E][] } = {};
  const names: EventName[] = ["chat-message", "settings-changed", "workflow-changed", "engine-changed"];
  for (const name of names) await client.listen(name, (p) => ((events[name] ??= [] as never[]) as unknown[]).push(p));
  return { client, events };
}

/** 対話の1手を送り、アシスタントの応答が終わるまで待つ */
async function say(client: MockClient, step: OnboardingStep, asked: string | null = null, text: string | null = null) {
  const id = await client.onboardingSay(step, asked, text);
  await vi.runAllTimersAsync();
  return id;
}

const rule = (s: Snapshot, phase: string) => s.settings.phaseRules.find((r) => r.phase === phase)!;
const last = <T>(xs: T[] | undefined) => xs![xs!.length - 1];
const node = (s: Snapshot, id: string) => s.workflow.nodes.find((n) => n.id === id)!;

describe("demoFirstRun", () => {
  it("初期設定が済んでおらず、チャットが空の状態から始まる", () => {
    const s = demoFirstRun(demoSnapshot());
    expect(s.settings.onboardingDone).toBe(false);
    expect(s.settings.onboardingChapter).toBe(0);
    expect(s.chat).toEqual([]);
  });
});

describe("onboardingSay", () => {
  it("聞いた文と回答をこの順でチャットに足し、手の番号を返す。手の進みは、応答がどこからで、いつ終わったかを知らせる", async () => {
    const { client, events } = await firstRun();
    const id = await client.onboardingSay("profile_routine", "決まった曜日にやる作業はありますか？", "毎週月曜に集計");
    expect(client.calls).toEqual([{ method: "onboardingSay", args: ["profile_routine", "決まった曜日にやる作業はありますか？", "毎週月曜に集計"] }]);
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["assistant", "決まった曜日にやる作業はありますか？"],
      ["user", "毎週月曜に集計"],
    ]);
    const since = events["chat-message"]![1].id;
    // 応答の間は busy
    expect(events["engine-changed"]).toEqual([expect.objectContaining({ secretaryBusy: true, onboardingTurn: { id, since, done: false } })]);

    await vi.runAllTimersAsync();
    const after = events["chat-message"]!.slice(2);
    expect(after.map((m) => m.role)).toEqual(["activity", "assistant"]);
    expect(after.every((m) => m.id > since)).toBe(true);
    expect(events["engine-changed"]!.map((e) => e.secretaryBusy)).toEqual([true, false]);
    expect(last(events["engine-changed"]).onboardingTurn).toEqual({ id, since, done: true });
    expect((await client.getSnapshot()).chat.map((m) => m.role)).toEqual(["assistant", "user", "activity", "assistant"]);
  });

  it("裏で先に送る手は、チャットに問いも回答も足さない", async () => {
    const { client, events } = await firstRun();
    const id = await client.onboardingSay("profile_guess", null, null);
    expect(events["chat-message"]).toBeUndefined();
    expect(last(events["engine-changed"]).onboardingTurn).toEqual({ id, since: 0, done: false });
    await vi.runAllTimersAsync();
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["activity", "Claude の利用履歴を分析"],
      ["assistant", "Claude の利用履歴を見ると、ネット書店の注文 API の開発が中心のようです。合っていますか？"],
    ]);
    // 推定を言うだけで、保存しない
    expect(events["settings-changed"]).toBeUndefined();
  });

  it("応答中に送った手は順番待ちになり、先の応答が終わってから始まる。先の応答は、この手への応答に数えない", async () => {
    const { client, events } = await firstRun();
    await client.sendChat("今日のタスクを進めて");
    const id = await client.onboardingSay("edit", null, "PR のレビューを止めて");
    expect(last(events["engine-changed"]).onboardingTurn).toBeUndefined();

    await vi.runAllTimersAsync();
    const chat = events["chat-message"]!;
    const earlier = chat.find((m) => m.text === "タスクに追加して着手します。")!;
    const started = events["engine-changed"]!.find((e) => e.onboardingTurn?.id === id)!;
    expect(started).toMatchObject({ secretaryBusy: true, onboardingTurn: { since: earlier.id, done: false } });
    expect(events["engine-changed"]!.map((e) => e.secretaryBusy)).toEqual([true, false, true, false]);
    expect(last(events["engine-changed"]).onboardingTurn).toEqual({ id, since: earlier.id, done: true });
    expect(last(chat).id).toBeGreaterThan(earlier.id);
  });

  it("知らない step は失敗する", async () => {
    const { client } = await firstRun();
    await expect(client.onboardingSay("unknown" as OnboardingStep, null, "x")).rejects.toThrow("知らない step");
  });

  it("業務の説明は、手ごとに節が足され、最後に作業ディレクトリも決まる", async () => {
    const { client, events } = await firstRun();
    await say(client, "profile_role", null, "合ってる");
    expect((await client.getSnapshot()).settings.workProfile).toBe(
      "## 役割\nネット書店の注文 API を開発するバックエンドエンジニア\n\n## タスクの出どころ\nGitHub: `gh search issues --repo acme/bookstore-api --assignee=@me --state=open` で自分に割り当てられた Issue を見て、Issue ごとにチケットを1件作る",
    );
    await say(client, "profile_routine", null, "毎週月曜");
    await say(client, "profile_delegate", null, "本番は自分で");
    const { settings } = await client.getSnapshot();
    expect(settings.workProfile.split("\n").filter((l) => l.startsWith("## "))).toEqual([
      "## 役割",
      "## タスクの出どころ",
      "## ルーチン",
      "## 任せてよいこと・任せないこと",
      "## 作業ディレクトリ",
    ]);
    expect(settings.workProfile).toContain("任せない: 本番データを触る作業");
    expect(settings.defaultCwd).toBe("/Users/me/project/bookstore-api");
    expect(events["settings-changed"]).toHaveLength(3);
    expect(events["settings-changed"]![2]).toEqual(settings);
  });

  it("同じ手をやり直しても、節は増えずに書き換わる", async () => {
    const { client } = await firstRun((s) => {
      s.settings.workProfile = "## 役割\n古い役割\n\n## ルーチン\n古いルーチン";
    });
    await say(client, "profile_routine", null, "毎週月曜");
    expect((await client.getSnapshot()).settings.workProfile).toBe("## 役割\n古い役割\n\n## ルーチン\n毎週月曜 10:00 に、先週の注文エラーを集計してレポートを作る");
  });

  it("自走方針は、既定の文に1行足した全文になる。2度送っても行は増えない", async () => {
    const { client, events } = await firstRun();
    const expected = `${demoSnapshot().defaultAutoPrompts.autonomy}\n- 本番のデータを読む・書く操作は行わず、必要になったら理由を添えて人に回す`;
    await say(client, "policy_carry");
    expect((await client.getSnapshot()).settings.autoPrompts.autonomy).toBe(expected);
    await say(client, "policy_carry");
    expect((await client.getSnapshot()).settings.autoPrompts.autonomy).toBe(expected);
    expect(events["settings-changed"]).toHaveLength(1);
  });

  it.each<OnboardingStep>(["policy", "stages_rest", "question"])("%s は応答するだけで、設定も図も変えない", async (step) => {
    const { client, events } = await firstRun();
    await say(client, step, null, "これでいい");
    expect(events["chat-message"]!.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(events["settings-changed"]).toBeUndefined();
    expect(events["workflow-changed"]).toBeUndefined();
  });

  it("オートメーションは、PR のレビューのノードだけを無効にする", async () => {
    const { client, events } = await firstRun();
    const before = (await client.getSnapshot()).workflow;
    await say(client, "automation", null, "PR のレビューは自分でやるから止めて");
    const after = await client.getSnapshot();
    expect(node(after, "pr_loop").enabled).toBe(false);
    expect(after.workflow.nodes.filter((n) => !n.enabled).map((n) => n.id)).toEqual(["pr_loop"]);
    expect(after.workflow.edges).toEqual(before.edges);
    expect(events["workflow-changed"]).toEqual([after.workflow]);
    expect(last(events["chat-message"]).text).toBe("AI による PR のレビューを止めました。いつでも戻せます。");
  });

  it("オートメーションに足したいと言うと、PR のレビューの入口につないだステップが1つ増える。やり直しても重ならない", async () => {
    const { client, events } = await firstRun();
    const before = (await client.getSnapshot()).workflow;
    await say(client, "automation", null, "レビューの前に、注文データの検査を足して");
    await say(client, "automation", null, "レビューの前に、注文データの検査を足して");
    const after = (await client.getSnapshot()).workflow;
    expect(after.nodes.slice(0, before.nodes.length)).toEqual(before.nodes);
    expect(after.nodes.slice(before.nodes.length)).toEqual([expect.objectContaining({ id: "check_orders", kind: "agent", parent: "pr_loop", enabled: true })]);
    expect(after.edges).toEqual([...before.edges, { from: "pr_in", port: "out", to: "check_orders", toPort: "in" }]);
    expect(events["workflow-changed"]).toEqual([after]);
    expect(last(events["chat-message"]).text).toContain("ステップを足しました");
  });

  it("変更: 足したいと言うとステップが増え、終わりのまとめに入る。つなぐ元が図に無ければ足さない", async () => {
    const { client, events } = await firstRun();
    await say(client, "edit", null, "レビューの前に、注文データの検査を足したい");
    expect(node(await client.getSnapshot(), "check_orders").parent).toBe("pr_loop");
    await say(client, "edit_end");
    expect(last(events["chat-message"]).text).toBe("変えたのは1つです。注文データを検査するステップを足しました。");

    const bare = await firstRun((s) => {
      s.workflow.nodes = s.workflow.nodes.filter((n) => n.id !== "pr_in");
    });
    await say(bare.client, "edit", null, "検査のステップを足したい");
    expect(bare.events["workflow-changed"]).toBeUndefined();
  });

  it("変更: 足さない話（テストを足さずに終える）では、ステップを足さない", async () => {
    const { client } = await firstRun();
    await say(client, "edit", null, "テストを足さずに実装を終えてしまう");
    expect((await client.getSnapshot()).workflow.nodes.some((n) => n.id === "check_orders")).toBe(false);
  });

  it("守らせたいことは、実装の注意点と、レビューの受け入れ要件に入る。ほかの型は変わらない", async () => {
    const { client, events } = await firstRun();
    const before = await client.getSnapshot();
    await say(client, "stages_rules", null, "金額の計算は必ず整数の円で。小数は使わない");
    const after = await client.getSnapshot();
    expect(rule(after, "implementation").cautions).toBe("金額は整数の円で計算する。小数を使わない");
    expect(rule(after, "review").acceptance).toEqual([
      ...rule(before, "review").acceptance,
      { id: "integer_yen", title: "金額の計算に小数を使っていない", how: "金額を扱う変更を列挙し、整数の円で計算していることをコードとテストで確かめる。", repos: [], enabled: true },
    ]);
    for (const phase of ["requirements", "spec", "design", "qa"]) expect(rule(after, phase)).toEqual(rule(before, phase));
    expect(last(events["settings-changed"])).toEqual(after.settings);
  });

  it("既にある注意点は残し、行を足す", async () => {
    const { client } = await firstRun((s) => {
      rule(s, "implementation").cautions = "範囲外の変更をしない";
    });
    await say(client, "stages_rules", null, "金額は整数の円で");
    expect(rule(await client.getSnapshot(), "implementation").cautions).toBe("範囲外の変更をしない\n金額は整数の円で計算する。小数を使わない");
  });

  it("手本は、実装と詳細要件に1項目ずつ足される。やり直しても重ならない", async () => {
    const { client } = await firstRun();
    const before = await client.getSnapshot();
    await say(client, "stages_examples", null, "PR は『注文キャンセルの返金』が手本");
    await say(client, "stages_examples", null, "PR は『注文キャンセルの返金』が手本");
    const after = await client.getSnapshot();
    expect(rule(after, "implementation").acceptance.map((a) => a.id)).toEqual([...rule(before, "implementation").acceptance.map((a) => a.id), "model_pr"]);
    expect(rule(after, "spec").acceptance.map((a) => a.id)).toEqual([...rule(before, "spec").acceptance.map((a) => a.id), "model_design"]);
    expect(last(rule(after, "implementation").acceptance).how).toContain("acme/bookstore-api の PR『注文キャンセルの返金』");
  });

  it("変更: 困りごとから実装の1項目めの確かめ方を直し、頼まれたら PR のレビューを止め、終わりに変えた物をまとめる", async () => {
    const { client, events } = await firstRun();
    const before = await client.getSnapshot();

    await say(client, "edit", "何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。", "テストの無い変更が、レビューを通ってしまう");
    let now = await client.getSnapshot();
    const [first, ...rest] = rule(now, "implementation").acceptance;
    expect(first).toEqual({ ...rule(before, "implementation").acceptance[0], how: "変えた関数ごとに、それを確かめるテストの名前を挙げる。テストと lint を実行し、コマンドと結果を書く。" });
    expect(rest).toEqual(rule(before, "implementation").acceptance.slice(1));
    expect(events["workflow-changed"]).toBeUndefined();

    await say(client, "edit", null, "PR のレビューは自分でやるから止めて");
    now = await client.getSnapshot();
    expect(node(now, "pr_loop").enabled).toBe(false);

    await say(client, "edit_end");
    expect(last(events["chat-message"]).text).toBe("変えたのは2つです。実装の受け入れ要件を1つ直し、AI による PR のレビューを止めました。");

    // まとめは1回の変更ぶんだけ。次の変更には持ち越さない
    await say(client, "edit_end");
    expect(last(events["chat-message"]).text).toBe("変えた物はありません。");
  });

  it("変更: 直す物が無い発言と、済んでいる変更のやり直しは、何も変えず、まとめにも数えない", async () => {
    const { client, events } = await firstRun();
    await say(client, "edit", null, "それでいい");
    expect(events["settings-changed"]).toBeUndefined();
    expect(events["workflow-changed"]).toBeUndefined();

    await say(client, "edit", null, "PR のレビューを止めて");
    await say(client, "edit", null, "PR のレビューを止めて");
    expect(events["workflow-changed"]).toHaveLength(1);
    await say(client, "edit", null, "テストが無くても通る");
    await say(client, "edit", null, "テストが無くても通る");
    expect(events["settings-changed"]).toHaveLength(1);

    await say(client, "edit_end");
    expect(last(events["chat-message"]).text).toBe("変えたのは2つです。AI による PR のレビューを止め、実装の受け入れ要件を1つ直しました。");
  });

  it("変更: 図や型に直す先が無ければ、何も変えない", async () => {
    const { client, events } = await firstRun((s) => {
      s.workflow.nodes = s.workflow.nodes.filter((n) => n.id !== "pr_loop");
      s.settings.phaseRules = s.settings.phaseRules.filter((r) => r.phase !== "implementation");
    });
    await say(client, "edit", null, "PR のレビューを止めて");
    await say(client, "edit", null, "テストが無くても通る");
    await say(client, "stages_rules", null, "金額は整数の円で");
    expect(events["workflow-changed"]).toBeUndefined();
    // レビューの項目は足されるが、無い型（実装）には何も起きない
    expect(events["settings-changed"]).toHaveLength(1);
    await say(client, "edit_end");
    expect(last(events["chat-message"]).text).toBe("変えた物はありません。");
  });
});

describe("finishOnboarding", () => {
  it("初期設定を済みにして知らせ、完了の一言をチャットに足す。業務の説明があれば収集も始める", async () => {
    const { client, events } = await firstRun((s) => {
      s.settings.workProfile = "## タスクの出どころ\nGitHub";
    });
    const settings = await client.finishOnboarding();
    expect(settings.onboardingDone).toBe(true);
    expect(events["settings-changed"]).toEqual([settings]);
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["assistant", "初期設定が終わりました。今ある仕事を集めています。集まった仕事はボードに出ます。決めた内容は、右下の設定にあるパーソナライズ設定から、いつでも変えられます。"],
      ["activity", "タスクを収集"],
    ]);
    expect(client.calls).toEqual([{ method: "finishOnboarding", args: [] }]);
  });

  it("業務の説明が空なら収集せず、集めている旨も言わない", async () => {
    const { client, events } = await firstRun();
    await client.finishOnboarding();
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["assistant", "初期設定が終わりました。決めた内容は、右下の設定にあるパーソナライズ設定から、いつでも変えられます。"],
    ]);
  });
});

describe("sendChat", () => {
  it("発言をチャットに足し、応答が終わるまで busy にする", async () => {
    const { client, events } = await firstRun();
    await client.sendChat("今日のタスクを進めて");
    expect(events["engine-changed"]!.map((e) => e.secretaryBusy)).toEqual([true]);
    await vi.runAllTimersAsync();
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["user", "今日のタスクを進めて"],
      ["assistant", "タスクに追加して着手します。"],
    ]);
    expect(events["engine-changed"]!.map((e) => e.secretaryBusy)).toEqual([true, false]);
  });
});

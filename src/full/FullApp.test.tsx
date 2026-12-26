import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createMockClient, demoFactoryTasks, demoFirstRun, demoSnapshot, type MockClient } from "../api/mockClient";
import type { AutomationRun, PhaseRule, Snapshot, Workflow } from "../api/types";
import { formatTime } from "./board";
import FullApp from "./FullApp";

// vitest の globals が無効なので Testing Library の自動 cleanup が効かない
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  delete (window as { matchMedia?: unknown }).matchMedia;
  delete (document as { startViewTransition?: unknown }).startViewTransition;
});

const callsOf = (c: MockClient, method: string) => c.calls.filter((x) => x.method === method).map((x) => x.args);

async function setup(edit?: (s: Snapshot) => void) {
  const s = demoSnapshot();
  edit?.(s);
  const client = createMockClient(s, "full");
  render(<FullApp client={client} />);
  await screen.findByRole("region", { name: /^要対応/ });
  return { client, user: userEvent.setup() };
}

/** ヘッダーの表示切り替え */
const viewButton = (name: string) => within(screen.getByRole("group", { name: "表示の切り替え" })).getByRole("button", { name });

const input = () =>
  screen.getByRole("textbox", {
    name: "アシスタントへのメッセージ",
  }) as HTMLTextAreaElement;

describe("スイッチと設定", () => {
  it("スイッチは自動実行だけ。PR のレビューも自動実行で回り、PR レビュー専用のスイッチは無い", async () => {
    const { client, user } = await setup();
    expect(screen.queryByRole("switch", { name: "PRレビュー" })).not.toBeInTheDocument();
    const autopilot = screen.getByRole("switch", { name: "自動実行" });
    expect(autopilot).toHaveAttribute("title", expect.stringContaining("PR レビューだけを止めるのは図の「PR レビューを回す」"));
    expect(autopilot).toHaveAttribute("aria-checked", "true");
    await user.click(autopilot);
    expect(callsOf(client, "updateSettings")).toEqual([[{ autopilot: false }]]);
  });

  it("Windows では「Claude Desktop で進める」を設定に出さない", async () => {
    const ua = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/131.0");
    try {
      const { user } = await setup();
      await user.click(screen.getByRole("button", { name: "設定" }));
      const dialog = screen.getByRole("dialog", { name: "設定" });
      expect(within(dialog).getByRole("switch", { name: "pstack を使う" })).toBeInTheDocument();
      expect(within(dialog).queryByRole("switch", { name: "Claude Desktop で進める" })).not.toBeInTheDocument();
    } finally {
      ua.mockRestore();
    }
  });

  it("pstack と Claude Desktop はステータスバーではなく右下の設定から ON/OFF する", async () => {
    const { client, user } = await setup();
    expect(screen.queryByRole("switch", { name: "pstack を使う" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "設定" }));
    const dialog = screen.getByRole("dialog", { name: "設定" });
    const pstack = within(dialog).getByRole("switch", { name: "pstack を使う" });
    expect(pstack).toHaveAttribute("aria-checked", "false");
    await user.click(pstack);
    await user.click(within(dialog).getByRole("switch", { name: "Claude Desktop で進める" }));
    expect(callsOf(client, "updateSettings")).toEqual([[{ pstack: true }], [{ desktopSessions: true }]]);
    expect(within(dialog).getByRole("switch", { name: "pstack を使う" })).toHaveAttribute("aria-checked", "true");
  });

  it("ステータスバーに直近7日の推進（AI が再開させた数と人に回した数）と、動いている AI エージェントを出す", async () => {
    await setup((s) => {
      s.engine.agents = { pusher: "推進役" };
      s.engine.drive = { pushed: 5, handedOff: 2, retried: 1, unblocked: 3, humanReplies: 4 };
    });
    expect(screen.getByText("推進役が動作中")).toBeInTheDocument();
    const summary = screen.getByLabelText(/^直近7日: 推進役が再開 5・見張りで再開 3・エラーのやり直し 1/);
    expect(summary).toHaveTextContent("AI 9");
    expect(summary).toHaveTextContent("人へ 2");
  });

  it("設定に業務の説明と自走方針の欄は無く、オートメーションの説明と「設定する」ボタンがある。Esc で閉じる", async () => {
    const { user } = await setup();
    const gear = screen.getByRole("button", { name: "設定" });
    expect(gear).toHaveAttribute("title", "設定（AI エージェント・オートメーション）");
    await user.click(gear);
    const dialog = screen.getByRole("dialog", { name: "設定" });
    expect(within(dialog).queryByRole("textbox")).not.toBeInTheDocument();
    const section = within(dialog).getByRole("region", { name: "オートメーション" });
    expect(within(section).getByRole("heading", { name: "オートメーション" })).toBeInTheDocument();
    expect(within(section).getByText("Belphのオートメーションの振る舞いをエージェントと対話しながら変更します。")).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: "設定する" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "設定" })).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: /^要対応/ })).toBeInTheDocument();
  });
});

describe("ボード", () => {
  const card = (id: number) => screen.getByRole("button", { name: new RegExp(`^#${id} `) });

  it("タスクカードに状態ごとの見るべき一行（人への依頼・ブロック理由・実行中の動き・結果）が出る", async () => {
    const { user } = await setup();
    expect(within(card(9)).getByText("対応内容")).toBeInTheDocument();
    expect(within(card(9)).getByText("メジャー更新を含めるか決めてください")).toBeInTheDocument();
    expect(within(card(15)).getByText("ブロック理由")).toBeInTheDocument();
    expect(within(card(15)).getByText("ログ基盤の閲覧権限がまだ付与されていない")).toBeInTheDocument();
    expect(within(card(13)).getByText("bq query …")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    const done = screen.getByRole("region", { name: /^完了/ });
    const doneCard = within(done).getAllByRole("button", { name: /^#\d+ / })[0];
    expect(within(doneCard).getByText("再現手順と原因候補を Issue にまとめた")).toBeInTheDocument();
  });

  it("承認を待っている実行中のタスクは、動いているように見せず承認内容を出す", async () => {
    await setup();
    expect(within(card(12)).getByText("承認待ち")).toBeInTheDocument();
    expect(within(card(12)).getByText("Bash: git push origin fix/review-482")).toBeInTheDocument();
    expect(within(card(12)).queryByText("pnpm test")).not.toBeInTheDocument();
  });

  it("実行役は既定のバックグラウンドでは出さず、Desktop・自分の時だけ出す。期限切れは目立たせる", async () => {
    await setup((s) => {
      s.tasks.find((t) => t.id === 13)!.executor = "desktop";
    });
    expect(within(card(13)).getByText("Desktop")).toBeInTheDocument();
    expect(within(card(17)).getByText("自分")).toBeInTheDocument();
    expect(within(card(17)).getByText(/期限切れ|今日まで/)).toHaveClass("pill-danger");
    expect(within(card(9)).queryByText("バックグラウンド")).not.toBeInTheDocument();
  });

  it("取りやめたタスクは理由を出し、カードの内容が読み上げにも含まれる", async () => {
    const { user } = await setup((s) => {
      const base = s.tasks.find((t) => t.id === 8)!;
      s.tasks.push({ ...base, id: 50, title: "古い移行作業", status: "dropped", result: null, statusLine: "別の Issue に統合" });
    });
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    expect(within(card(50)).getByText("別の Issue に統合")).toBeInTheDocument();
    expect(card(9)).toHaveAccessibleDescription(/メジャー更新を含めるか決めてください/);
  });

  it("開発のタスクにはカードに今の工程を出し、開発でないタスクには出さない", async () => {
    await setup((s) => {
      // 仕事ごとに踏む段階が違う。#13 は実装とレビューだけの小さな仕事にする
      const small = s.tasks.find((t) => t.id === 13)!;
      small.plan = s.settings.phaseRules.filter((r) => r.phase === "implementation" || r.phase === "review");
      small.phase = "implementation";
    });
    expect(within(card(9)).getByTitle("開発の段階: 詳細要件（2/4）")).toHaveTextContent("詳細要件");
    expect(within(card(13)).getByTitle("開発の段階: 実装（1/2）")).toBeInTheDocument();
    expect(within(card(16)).queryByTitle(/^開発の段階/)).not.toBeInTheDocument();
  });

  it("タスクカードに最終更新からの経過時間を短く出し、時刻は title で分かる", async () => {
    await setup((s) => {
      s.tasks.find((t) => t.id === 9)!.updatedAt = new Date(Date.now() - 5 * 60_000).toISOString();
      s.tasks.find((t) => t.id === 15)!.updatedAt = new Date(Date.now() - 3 * 3_600_000).toISOString();
    });
    const ago9 = within(card(9)).getByText("5分");
    expect(ago9).toHaveAttribute("title", expect.stringMatching(/^\d{1,2}:\d{2} 更新$/));
    expect(within(card(15)).getByText("3時間")).toBeInTheDocument();
  });

  it("要対応の列に承認待ちと needs_you が並び、件数に両方が入る", async () => {
    await setup();
    const col = screen.getByRole("region", { name: "要対応 2件" });
    expect(within(col).getByText("承認待ち")).toBeInTheDocument();
    expect(within(col).getByText("依存ライブラリの更新")).toBeInTheDocument();
  });

  it("要対応が0件なら、無いと短く伝える", async () => {
    await setup((s) => {
      s.approvals = [];
      s.tasks = s.tasks.filter((t) => t.status !== "needs_you");
    });
    expect(within(screen.getByRole("region", { name: "要対応 0件" })).getByText("なし")).toBeInTheDocument();
  });

  it("完了は初め畳まれていて、開くとタスクが見える", async () => {
    const { user } = await setup();
    expect(screen.queryByText("Issue #301 の再現手順を整理")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "完了 1件を開く" }));
    expect(screen.getByText("Issue #301 の再現手順を整理")).toBeInTheDocument();
  });

  it("承認の許可は decideApproval(id, true) を呼ぶ", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: "許可" }));
    expect(callsOf(client, "decideApproval")).toEqual([["a-1", true, undefined]]);
    await waitFor(() => expect(screen.queryByText("承認待ち")).not.toBeInTheDocument());
  });

  it("承認の却下は理由を添えて decideApproval(id, false, 理由) を呼ぶ", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: "却下" }));
    await user.type(screen.getByRole("textbox", { name: "却下の理由（任意）" }), "push は自分でやる");
    await user.click(screen.getByRole("button", { name: "却下する" }));
    expect(callsOf(client, "decideApproval")).toEqual([["a-1", false, "push は自分でやる"]]);
  });
});

describe("並べ替え", () => {
  const todoNotes = () =>
    within(screen.getByRole("region", { name: /^新着/ }))
      .getAllByRole("button", { name: /^#\d+ / })
      .map((b) => Number(/^#(\d+)/.exec(b.getAttribute("aria-label") ?? "")?.[1]));
  const note = (id: number) => screen.getByRole("button", { name: new RegExp(`^#${id} `) });

  it("Alt+↓ で1つ下へ。末尾なら beforeId は null で、並びがすぐ入れ替わる", async () => {
    const { client } = await setup();
    expect(todoNotes()).toEqual([16, 17]);
    fireEvent.keyDown(note(16), { key: "ArrowDown", altKey: true });
    expect(callsOf(client, "moveTask")).toEqual([[16, null]]);
    await waitFor(() => expect(todoNotes()).toEqual([17, 16]));
  });

  it("Alt+↑ で1つ上へ。直後のタスクを beforeId にする", async () => {
    const { client } = await setup();
    fireEvent.keyDown(note(17), { key: "ArrowUp", altKey: true });
    expect(callsOf(client, "moveTask")).toEqual([[17, 16]]);
    await waitFor(() => expect(todoNotes()).toEqual([17, 16]));
  });

  it("Alt 無しの矢印や、端からさらに動かす操作では並べ替えない", async () => {
    const { client } = await setup();
    fireEvent.keyDown(note(16), { key: "ArrowDown" });
    fireEvent.keyDown(note(16), { key: "ArrowUp", altKey: true });
    expect(callsOf(client, "moveTask")).toEqual([]);
  });

  it("送れなかったら元の並びに戻して理由を出す", async () => {
    const { client } = await setup();
    vi.spyOn(console, "error").mockImplementation(() => {});
    client.moveTask = () => Promise.reject(new Error("offline"));
    fireEvent.keyDown(note(16), { key: "ArrowDown", altKey: true });
    expect(await screen.findByRole("alert")).toHaveTextContent("並べ替えに失敗しました: offline");
    expect(todoNotes()).toEqual([16, 17]);
  });
});

describe("PR ビュー", () => {
  const openPr = async () => {
    const ctx = await setup((s) => {
      s.tasks = [...s.tasks, ...demoFactoryTasks()];
    });
    await ctx.user.click(viewButton("PR"));
    return ctx;
  };

  it("PR 1本＝1行で、様子ごとの本数と項目ごとの結果が並ぶ。PR の無い仕事は並ばず、仕事が出した PR は並ぶ", async () => {
    const { user } = await openPr();
    expect(viewButton("PR")).toHaveAttribute("aria-pressed", "true");
    const flow = screen.getByRole("list", { name: "様子ごとの PR 数" });
    expect(within(flow).getByText("マージ可")).toBeInTheDocument();
    const rows = within(screen.getByRole("list", { name: "PR ごとの状態" })).getAllByRole("listitem");
    // 人が判断する PR が上。どの PR か分かるようタイトルを出し、タスクの文言（求めていること）は行に出さない
    expect(within(rows[0]).getByText("api#110")).toBeInTheDocument();
    expect(within(rows[0]).getByText("refactor: 決済の再試行をキューに移す")).toBeInTheDocument();
    expect(within(rows[0]).queryByText(/3回直しても確認が通りません/)).not.toBeInTheDocument();
    expect(screen.getByText("修正 2回")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "api#118 システム全体で壊れない（クライアント・API・バッチ）: 要修正" })).toBeInTheDocument();
    // 開発のチケット #12 が出した PR も並び、段階を踏むだけで PR の無い仕事（#9）は並ばない
    expect(screen.getByRole("button", { name: "app#482 のレビュー結果を見る" })).toBeInTheDocument();
    expect(screen.queryByText("依存ライブラリの更新")).not.toBeInTheDocument();
    // マージ済みも直近の分は並ぶ
    expect(screen.getByRole("button", { name: "api#101 のレビュー結果を見る" })).toBeInTheDocument();

    // 何も選ばなくても一番上（要判断）の内訳が出ている
    expect(screen.getByRole("region", { name: "api#110 のレビュー結果" })).toBeInTheDocument();
    // 行の印から選ぶと、その PR の内訳でその項目まで送って示す（jsdom には scrollIntoView が無い）
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    await user.click(screen.getByRole("button", { name: "api#118 システム全体で壊れない（クライアント・API・バッチ）: 要修正" }));
    const detail = screen.getByRole("region", { name: "api#118 のレビュー結果" });
    expect(within(detail).getByText(/web の20画面が ListItems を呼ぶ/).closest("li")).toHaveClass("is-focused");
    expect(scroll).toHaveBeenCalled();
    delete (Element.prototype as Partial<Element>).scrollIntoView;
    const marks = within(detail)
      .getAllByRole("listitem")
      .map((li) => li.querySelector("strong [role=img]")!.getAttribute("aria-label"));
    // 人が見る順: 要修正 → 満たす → まだ確かめていない項目
    expect([...new Set(marks)]).toEqual(["要修正", "満たす", "未確認"]);
    await user.click(within(detail).getByRole("button", { name: "修正 #41" }));
    expect(await screen.findByRole("dialog", { name: /#41/ })).toBeInTheDocument();
  });

  it("人の確認は、確かめて済んだことではなく人がすることを出す。仕事が出した PR からは仕事を開ける", async () => {
    const { user } = await openPr();
    await user.click(screen.getByRole("button", { name: "api#120 のレビュー結果を見る" }));
    const detail = screen.getByRole("region", { name: "api#120 のレビュー結果" });
    expect(within(detail).getByText("人が確認すること")).toBeInTheDocument();
    expect(within(detail).getByText(/本番の Remote Config で notify_segment の初期値/)).toBeInTheDocument();
    expect(within(detail).getByText("head 4f2a9c1")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "app#482 のレビュー結果を見る" }));
    const linked = screen.getByRole("region", { name: "app#482 のレビュー結果" });
    expect(within(linked).getByText("レビュー結果はまだありません（レビュー待ち）")).toBeInTheDocument();
    await user.click(within(linked).getByRole("button", { name: "仕事 #12" }));
    expect(await screen.findByRole("dialog", { name: /#12/ })).toBeInTheDocument();
  });

  it("前の push に対する結果は、今の head を確かめ直している最中だと示す", async () => {
    const { user } = await openPr();
    await user.click(screen.getByRole("button", { name: "api#122 のレビュー結果を見る" }));
    const detail = screen.getByRole("region", { name: "api#122 のレビュー結果" });
    expect(within(detail).getByText("前の push の結果です。今の head は確かめ直しています。")).toBeInTheDocument();
  });

  it("レビューの型をここから開いて編集できる（消すことはできない）", async () => {
    const { client, user } = await openPr();
    await user.click(screen.getByRole("button", { name: /^レビューの型（/ }));
    const editor = screen.getByRole("region", { name: "段階の型" });
    // レビューの型が開いた状態で出る
    expect(within(editor).getByRole("tab", { name: /レビュー/ })).toHaveAttribute("aria-selected", "true");
    expect(within(editor).getByRole("button", { name: "レビューを消す" })).toBeDisabled();
    const first = within(editor).getByRole("textbox", { name: "項目1の名前" });
    await user.clear(first);
    await user.type(first, "ユーザーの課題が解ける");
    await user.click(within(editor).getByRole("button", { name: "保存" }));
    const [[patch]] = callsOf(client, "updateSettings") as [[{ phaseRules: PhaseRule[] }]];
    expect(patch.phaseRules.find((r) => r.phase === "review")!.acceptance[0].title).toBe("ユーザーの課題が解ける");
    expect(patch.phaseRules).toHaveLength(6);
    expect(screen.queryByRole("region", { name: "段階の型" })).not.toBeInTheDocument();
  });

  it("PR が無ければ無いと伝える", async () => {
    const { user } = await setup();
    await user.click(viewButton("PR"));
    expect(screen.getByText("レビュー対象の PR はありません")).toBeInTheDocument();
  });
});

describe("開発ビュー", () => {
  const openDev = async (edit?: (s: Snapshot) => void) => {
    const ctx = await setup(edit);
    await ctx.user.click(viewButton("開発"));
    return ctx;
  };
  const withPrs = (s: Snapshot) => {
    s.tasks = [...s.tasks, ...demoFactoryTasks()];
  };
  const cell = (name: string) => screen.getByRole("button", { name });
  /** 仕事の行（行の中の段階の並びも list なので、直下の行だけを取る） */
  const rowsOf = (name: string) => Array.from(screen.getByRole("list", { name }).children) as HTMLElement[];
  /** その仕事が踏む段階の名前（左から順） */
  const stepsOf = (id: number) =>
    within(screen.getByRole("list", { name: `#${id} が踏む段階` }))
      .getAllByRole("listitem")
      .map((li) => li.querySelector(".dev-cell-label")?.textContent);

  it("1行＝1つの仕事。段階の並びは仕事ごとに違い、どこまで済んだかと、今の段階の受け入れ要件をいくつ満たしたかが行で分かる", async () => {
    const { user } = await openDev();
    // 仕事ごとに、踏む段階の数も並びも違う
    expect(stepsOf(9)).toEqual(["要求整理", "詳細要件", "実装", "レビュー"]);
    expect(stepsOf(12)).toEqual(["要求整理", "詳細要件", "UI/UX", "実装", "QA", "レビュー"]);
    // 済んだ段階・今の段階（人の確認待ち）・これからの段階
    expect(cell("#9 要求整理: 済み（1/1）")).toBeInTheDocument();
    expect(cell("#9 詳細要件: 要確認あり（0/1）")).toBeInTheDocument();
    expect(cell("#9 実装: これから")).toBeInTheDocument();
    // 要修正の項目がある段階は、その段階で止まっていると分かる
    expect(cell("#12 QA: 要修正あり（0/2）")).toBeInTheDocument();
    expect(cell("#12 実装: 済み（1/1）")).toBeInTheDocument();
    // 段階を踏まない仕事は出ない。人が動く行が上に来る
    expect(screen.queryByRole("button", { name: /^#16 / })).not.toBeInTheDocument();
    expect(within(rowsOf("進行中の仕事")[0]).getByText("依存ライブラリの更新")).toBeInTheDocument();

    // 行を開くと、段階ごと・項目ごとの結果と根拠が出る
    await user.click(cell("#9 依存ライブラリの更新（要対応）の受け入れ要件を見る"));
    const checks = screen.getByRole("region", { name: "#9 の受け入れ要件" });
    expect(within(checks).getByText("人の確認が要る項目が 1 項目あります")).toBeInTheDocument();
    expect(within(checks).getByText("今の段階: 詳細要件（1/4 段階が済み）")).toBeInTheDocument();
    expect(within(checks).getByText("人が確認すること")).toBeInTheDocument();
    expect(within(checks).getByText("メジャー更新を含めるかを決める")).toBeInTheDocument();
    expect(within(checks).getByRole("listitem", { name: "要求整理: 済み" })).toBeInTheDocument();
    expect(within(checks).getByRole("listitem", { name: "実装: これから" })).toBeInTheDocument();
    // まだ確かめていない項目は、確かめ方を出す
    expect(within(checks).getAllByText("まだ確かめていません").length).toBeGreaterThan(0);

    await user.click(within(checks).getByRole("button", { name: "タスク #9" }));
    expect(screen.getByRole("dialog", { name: /#9/ })).toBeInTheDocument();
  });

  it("印から段階を選ぶと、その段階の項目が開く。要修正は直すことを先に出す", async () => {
    const { user } = await openDev();
    await user.click(cell("#12 QA: 要修正あり（0/2）"));
    const checks = screen.getByRole("region", { name: "#12 の受け入れ要件" });
    expect(within(checks).getByText("要修正が 1 項目あります")).toBeInTheDocument();
    expect(within(checks).getByText("e2e の待ち時間の指定を直して push し、CI を待つ")).toBeVisible();
    expect(within(checks).getByText("gh pr checks 482 を実行")).toBeVisible();
    // 同じ印をもう一度押すと畳む
    await user.click(cell("#12 QA: 要修正あり（0/2）"));
    expect(screen.queryByRole("region", { name: "#12 の受け入れ要件" })).not.toBeInTheDocument();
  });

  it("段階がまだ決まっていない仕事は「踏む段階を決めています」と出て、詳細から人が決められる", async () => {
    const { client, user } = await openDev((s) => {
      s.tasks.find((t) => t.id === 13)!.plan = null;
    });
    await user.click(within(screen.getByRole("list", { name: "段階がまだ決まっていない仕事" })).getByRole("button", { name: /^#13 .* の段階を決める$/ }));
    const drawer = screen.getByRole("dialog", { name: /#13/ });
    expect(within(drawer).getByText(/まだ決まっていません。決まるまで実行役は着手しません/)).toBeInTheDocument();
    // 型から足し、その仕事だけの段階も書いて足す
    await user.click(within(drawer).getByRole("button", { name: "段階を決める" }));
    const editor = within(drawer).getByRole("region", { name: "この仕事の段階" });
    await user.selectOptions(within(editor).getByRole("combobox", { name: "型から段階を足す" }), "実装");
    await user.click(within(editor).getByRole("button", { name: "段階を書いて足す" }));
    const name = within(editor).getByRole("textbox", { name: "段階の名前" });
    await user.clear(name);
    await user.type(name, "数字の突き合わせ");
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.type(within(editor).getByRole("textbox", { name: "項目1の名前" }), "先週の値と一致する");
    await user.click(within(editor).getByRole("button", { name: "保存" }));

    const [taskId, plan] = callsOf(client, "setTaskPlan")[0] as [number, PhaseRule[]];
    expect(taskId).toBe(13);
    expect(plan.map((r) => [r.label, r.verifier, r.acceptance.map((a) => a.title)])).toEqual([
      ["実装", "worker", ["テストと lint が通る"]],
      ["数字の突き合わせ", "worker", ["先週の値と一致する"]],
    ]);
    // 決めた並びで、開発ビューの行になる
    expect(stepsOf(13)).toEqual(["実装", "数字の突き合わせ"]);
    expect(screen.queryByRole("list", { name: "段階がまだ決まっていない仕事" })).not.toBeInTheDocument();
  });

  it("仕事の段階は、詳細から並べ替える・消すことができる（型は変わらない）", async () => {
    const { client, user } = await openDev();
    await user.click(cell("#9 依存ライブラリの更新（要対応）の受け入れ要件を見る"));
    await user.click(screen.getByRole("button", { name: "タスク #9" }));
    const drawer = screen.getByRole("dialog", { name: /#9/ });
    await user.click(within(drawer).getByRole("button", { name: "段階を編集" }));
    const editor = within(drawer).getByRole("region", { name: "この仕事の段階" });
    await user.click(within(editor).getByRole("tab", { name: /要求整理/ }));
    await user.click(within(editor).getByRole("button", { name: "要求整理を消す" }));
    // レビューを実装の前に動かす（レビューの位置は仕事ごとに決める）
    await user.click(within(editor).getByRole("tab", { name: /レビュー/ }));
    await user.click(within(editor).getByRole("button", { name: "レビューを前へ" }));
    await user.click(within(editor).getByRole("button", { name: "保存" }));
    const [, plan] = callsOf(client, "setTaskPlan")[0] as [number, PhaseRule[]];
    expect(plan.map((r) => r.phase)).toEqual(["spec", "review", "implementation"]);
    expect(stepsOf(9)).toEqual(["詳細要件", "レビュー", "実装"]);
    expect(callsOf(client, "updateSettings")).toEqual([]);
  });

  it("開発のチケットが出した PR のレビューは、その仕事の段階として同じ行に載る。仕事の無い PR は開発ビューに出さない", async () => {
    await openDev(withPrs);
    // 開発のチケット #12 の行に、その PR（app#482）のレビューが載る
    expect(cell("#12 レビュー: 進行中（0/6）")).toHaveTextContent("レビュー待ち");
    expect(within(cell("#12 PR #482 のレビュー指摘に対応（実行中）の受け入れ要件を見る")).getByText("app#482")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^#37 / })).not.toBeInTheDocument();
    // 仕事の無い PR（レビューのチケットだけ）は PR ビューで見る
    for (const id of [31, 32, 33, 34, 35, 36]) expect(screen.queryByRole("list", { name: `#${id} が踏む段階` })).not.toBeInTheDocument();
    expect(screen.queryByText("api#110")).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "完了した仕事" })).not.toBeInTheDocument();
  });

  it("段階の型で、仕事の段階を決める時に使う型（作業フロー・注意点・受け入れ要件）を編集して保存できる", async () => {
    const { client, user } = await openDev();
    await user.click(screen.getByRole("button", { name: "段階の型（6）" }));
    const editor = screen.getByRole("region", { name: "段階の型" });
    await user.click(within(editor).getByRole("tab", { name: /UI\/UX/ }));
    const cautions = within(editor).getByRole("textbox", { name: "UI/UXの注意点" });
    await user.clear(cautions);
    await user.type(cautions, "Figma を正本にする");
    expect(within(editor).getByText(/この段階は確かめずに次へ進みます/)).toBeInTheDocument();
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.type(within(editor).getByRole("textbox", { name: "項目1の名前" }), "空の時の表示が決まっている");
    // 別の型を見ても入力は残る
    await user.click(within(editor).getByRole("tab", { name: /要求整理/ }));
    expect(within(editor).getByRole("textbox", { name: "要求整理の作業フローの基本" })).toHaveValue("出どころとコードを読み、アウトカムと範囲・範囲外を書く");
    // レビューの項目（PR のチェックリスト）も型の1つ。仕事に結べない PR をこの型で確かめるので、消せず、確かめる役も変えられない
    await user.click(within(editor).getByRole("tab", { name: /レビュー/ }));
    expect(within(editor).getByRole("combobox", { name: "受け入れ要件を確かめる役" })).toHaveValue("reviewer");
    expect(within(editor).getByRole("combobox", { name: "受け入れ要件を確かめる役" })).toBeDisabled();
    expect(within(editor).getByRole("button", { name: "レビューを消す" })).toBeDisabled();
    expect(within(editor).getByText(/レビューの型は消せません/)).toBeInTheDocument();
    expect(within(editor).getByRole("textbox", { name: "項目1の名前" })).toHaveValue("アウトカムを満たす");
    // 型を足す・消す
    await user.click(within(editor).getByRole("button", { name: "型を足す" }));
    const name = within(editor).getByRole("textbox", { name: "段階の名前" });
    await user.clear(name);
    await user.type(name, "受け入れテスト");
    await user.click(within(editor).getByRole("tab", { name: /QA/ }));
    await user.click(within(editor).getByRole("button", { name: "QAを消す" }));
    await user.click(within(editor).getByRole("button", { name: "保存" }));

    const saves = callsOf(client, "updateSettings");
    const [patch] = saves[saves.length - 1];
    const rules = (patch as { phaseRules: PhaseRule[] }).phaseRules;
    expect(rules.map((r) => r.label).sort()).toEqual(["UI/UX", "レビュー", "受け入れテスト", "実装", "要求整理", "詳細要件"].sort());
    const design = rules.find((r) => r.phase === "design")!;
    expect(design.cautions).toBe("Figma を正本にする");
    expect(design.acceptance.map((a) => a.title)).toEqual(["空の時の表示が決まっている"]);
    expect(screen.queryByRole("region", { name: "段階の型" })).not.toBeInTheDocument();
    // 型を変えても、すでに段階の決まった仕事の並びは変わらない（#12 は QA を踏む）
    expect(stepsOf(12)).toEqual(["要求整理", "詳細要件", "UI/UX", "実装", "QA", "レビュー"]);
  });

  it("受け入れ要件を消してから足しても ID が重ならない", async () => {
    const { client, user } = await openDev();
    await user.click(screen.getByRole("button", { name: "段階の型（6）" }));
    const editor = screen.getByRole("region", { name: "段階の型" });
    await user.click(within(editor).getByRole("tab", { name: /UI\/UX/ }));
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.click(within(editor).getByRole("button", { name: "項目1を消す" }));
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.click(within(editor).getByRole("button", { name: "保存" }));
    const saves = callsOf(client, "updateSettings");
    const [patch] = saves[saves.length - 1];
    const design = (patch as { phaseRules: PhaseRule[] }).phaseRules.find((r) => r.phase === "design")!;
    const ids = design.acceptance.map((a) => a.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("保存できなければ理由を出して段階の型の編集を続けられる", async () => {
    const { client, user } = await openDev();
    vi.spyOn(client, "updateSettings").mockRejectedValueOnce(new Error("段階の型「詳細要件」の受け入れ要件の ID は英数字と - _ で入力してください"));
    await user.click(screen.getByRole("button", { name: "段階の型（6）" }));
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("英数字と - _");
    expect(screen.getByRole("region", { name: "段階の型" })).toBeInTheDocument();
  });

  it("段階を踏む仕事が無ければ、どうすれば並ぶかを案内する", async () => {
    await openDev((s) => {
      s.tasks = s.tasks.map((t) => ({ ...t, phase: null, plan: [] }));
    });
    expect(screen.getByText(/段階を踏む仕事はまだありません/)).toBeInTheDocument();
  });
});

describe("詳細パネル", () => {
  it("タスクを開くと履歴を読み、Desktop で開く・アシスタントに相談ができる", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));

    const drawer = screen.getByRole("dialog", { name: /#12/ });
    expect(await within(drawer).findByText("GitHub から収集")).toBeInTheDocument();
    expect(callsOf(client, "getTaskEvents")).toContainEqual([12]);

    await user.click(within(drawer).getByRole("button", { name: "Claude Desktop で開く" }));
    expect(callsOf(client, "openInDesktop")).toEqual([[12]]);

    await user.click(within(drawer).getByRole("button", { name: "アシスタントに相談" }));
    expect(input().value).toBe("#12 について: ");
    expect(input()).toHaveFocus();
  });

  it("開発のタスクは段階の並び・今の段階・受け入れ要件の結果を出し、開発でないタスクには出さない", async () => {
    const { user } = await setup();
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const drawer = screen.getByRole("dialog", { name: /#9/ });
    const steps = within(drawer).getByRole("list", { name: "開発の段階: 詳細要件" });
    expect(within(steps).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["要求整理", "詳細要件", "実装", "レビュー"]);
    expect(within(steps).getByText("詳細要件")).toHaveAttribute("aria-current", "step");
    // 開発ビューと同じ項目ごとの結果が、詳細にも出る
    const checks = await within(drawer).findByRole("region", { name: "#9 の受け入れ要件" });
    expect(await within(checks).findByText("メジャー更新を含めるかを決める")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    // 段階を踏まない仕事は、そうと分かり、詳細から段階を決められる
    const plain = screen.getByRole("dialog", { name: /#15/ });
    expect(within(plain).queryByRole("list", { name: /^開発の段階/ })).not.toBeInTheDocument();
    expect(within(plain).getByText(/段階を踏まない仕事です/)).toBeInTheDocument();
    expect(within(plain).getByRole("button", { name: "段階を決める" })).toBeInTheDocument();
  });

  it("工程を進めた根拠（受け入れ要件の結果）を1項目1行で履歴に出し、実行役の段階を最後まで終えたタスクは全ての段階を済みにする", async () => {
    const { client, user } = await setup((s) => {
      s.tasks = s.tasks.map((t) => (t.id === 9 ? { ...t, status: "done", phase: "implementation" } : t));
    });
    const evidence = "受け入れ要件を満たした\n✓ QA CI が通っている: 全て pass（gh pr checks 3）\n✓ QA 動作を確かめた: 通知が届いた（stg で送信）";
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, at: new Date().toISOString(), kind: "phase", text: evidence },
      { id: 2, taskId, at: new Date().toISOString(), kind: "phase", text: "実装 → QA" },
    ];
    await user.click(viewButton("開発"));
    expect(within(screen.getByRole("list", { name: "完了した仕事" })).getByText("依存ライブラリの更新")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    await user.click(screen.getByRole("button", { name: "タスク #9" }));
    const drawer = screen.getByRole("dialog", { name: /#9/ });
    const row = await within(drawer).findByText(/受け入れ要件を満たした/);
    expect(row.textContent).toBe(evidence);
    expect(row.closest(".ev-phase")).not.toBeNull();
    expect(within(drawer).getByText("実装 → QA")).toBeInTheDocument();
    const steps = within(drawer).getByRole("list", { name: "開発の段階: 全て済み" });
    expect(within(steps).queryByRole("listitem", { current: "step" })).not.toBeInTheDocument();
    expect(within(steps).getAllByRole("listitem").every((li) => li.classList.contains("is-past"))).toBe(true);
  });

  it("途中の段階で手で完了にしたタスクは、全ての段階を済みとは出さない", async () => {
    const { user } = await setup((s) => {
      s.tasks = s.tasks.map((t) => (t.id === 9 ? { ...t, status: "done", phase: "spec" } : t));
    });
    await user.click(viewButton("開発"));
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    await user.click(screen.getByRole("button", { name: "タスク #9" }));
    const steps = within(screen.getByRole("dialog", { name: /#9/ })).getByRole("list", { name: "開発の段階: 詳細要件" });
    expect(within(steps).getByText("詳細要件")).toHaveAttribute("aria-current", "step");
    expect(within(steps).getByText("実装")).not.toHaveClass("is-past");
  });

  it("実行中なら停止できる。セッションが無ければ Desktop ボタンは出ない", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#12 PR/ }));
    await user.click(screen.getByRole("button", { name: "停止" }));
    expect(callsOf(client, "stopTask")).toEqual([[12]]);

    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    expect(screen.queryByRole("button", { name: "Claude Desktop で開く" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "停止" })).not.toBeInTheDocument();
  });

  it("アシスタントに頼まず手で完了にできる。閉じたタスクにはボタンを出さない", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    const drawer = screen.getByRole("dialog", { name: /#15/ });
    await user.click(within(drawer).getByRole("button", { name: "完了にする" }));
    expect(callsOf(client, "completeTask")).toEqual([[15]]);
    expect(callsOf(client, "sendChat")).toEqual([]);
    expect(await within(drawer).findByText("完了")).toBeInTheDocument();
    expect(within(drawer).queryByRole("button", { name: "完了にする" })).not.toBeInTheDocument();
  });
});

describe("アシスタントのチャット", () => {
  it("Enter で送り、入力欄を空にする", async () => {
    const { client } = await setup();
    fireEvent.change(input(), { target: { value: "請求書の件もお願い" } });
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(callsOf(client, "sendChat")).toEqual([["請求書の件もお願い"]]);
    expect(input().value).toBe("");
  });

  it("IME 変換中の Enter では送らない", async () => {
    const { client } = await setup();
    fireEvent.change(input(), { target: { value: "せいきゅうしょ" } });
    fireEvent.keyDown(input(), { key: "Enter", isComposing: true });
    fireEvent.keyDown(input(), { key: "Enter", keyCode: 229 });
    expect(callsOf(client, "sendChat")).toEqual([]);
    expect(input().value).toBe("せいきゅうしょ");
  });

  it("Shift+Enter は改行で、送らない", async () => {
    const { client, user } = await setup();
    await user.type(input(), "1行目{Shift>}{Enter}{/Shift}2行目");
    expect(input().value).toBe("1行目\n2行目");
    expect(callsOf(client, "sendChat")).toEqual([]);
  });

  it("空白だけなら送らない", async () => {
    const { client } = await setup();
    fireEvent.change(input(), { target: { value: "   " } });
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(callsOf(client, "sendChat")).toEqual([]);
  });

  it("送れなかったら書いた文を戻し、理由を出す", async () => {
    const s = demoSnapshot();
    const client = createMockClient(s, "full");
    client.sendChat = vi.fn().mockRejectedValue(new Error("アシスタントが起動していません"));
    vi.spyOn(console, "error").mockImplementation(() => {});
    render(<FullApp client={client} />);
    await screen.findByRole("region", { name: /^要対応/ });

    fireEvent.change(input(), { target: { value: "よろしく" } });
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(await screen.findByText("送信に失敗しました: アシスタントが起動していません")).toBeInTheDocument();
    expect(input().value).toBe("よろしく");
  });

  it("書きかけの返事を吹き出しで見せ、無ければ入力中表示を出す", async () => {
    const { client } = await setup();
    client.emit("engine-changed", {
      ...demoSnapshot().engine,
      secretaryBusy: true,
    });
    expect(await screen.findByLabelText("アシスタントが入力中")).toBeInTheDocument();
    client.emit("chat-stream", { text: "確認してみますね" });
    expect(await screen.findByText("確認してみますね")).toBeInTheDocument();
    expect(screen.queryByLabelText("アシスタントが入力中")).not.toBeInTheDocument();
  });
});

describe("ヘッダー・ステータスバー・初回", () => {
  it("自動実行のスイッチで設定を切り替える", async () => {
    const { client, user } = await setup();
    const sw = screen.getByRole("switch", { name: "自動実行" });
    expect(sw).toHaveAttribute("aria-checked", "true");
    await user.click(sw);
    expect(callsOf(client, "updateSettings")).toEqual([[{ autopilot: false }]]);
    await waitFor(() => expect(sw).toHaveAttribute("aria-checked", "false"));
  });

  it("ステータスバーに Claude の5時間枠の使用率を出す", async () => {
    await setup((s) => {
      s.engine.rateLimitUtilization = 0.42;
    });
    const meter = screen.getByRole("meter", {
      name: "Claude の5時間枠の使用率",
    });
    expect(meter).toHaveAttribute("aria-valuenow", "42");
    expect(screen.getByText("42%")).toBeInTheDocument();
  });

  it("ステータスバーにタスク確認時刻を出す", async () => {
    await setup((s) => {
      s.engine.lastBeatAt = "2026-12-16T10:05:00+09:00";
    });
    expect(screen.getByText(/^タスク確認時刻/)).toHaveTextContent(`タスク確認時刻 ${formatTime("2026-12-16T10:05:00+09:00")}`);
  });

  it("まだ確認していなければタスク確認時刻を出さない", async () => {
    await setup((s) => {
      s.engine.lastBeatAt = null;
    });
    expect(screen.queryByText(/^タスク確認時刻/)).not.toBeInTheDocument();
  });

  it("使用率が分からなければ出さない", async () => {
    await setup((s) => {
      s.engine.rateLimitUtilization = null;
    });
    expect(screen.queryByRole("meter")).not.toBeInTheDocument();
  });

  it("ミニ表示ボタンで setMode('mini')", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: "ミニ表示にする" }));
    expect(callsOf(client, "setMode")).toEqual([["mini"]]);
  });

  it("エンジンのエラーと動いている AI エージェントを出す", async () => {
    await setup((s) => {
      s.engine.lastError = "claude が見つかりません";
      s.engine.agents = { collector: "収集役" };
    });
    expect(screen.getByRole("alert")).toHaveTextContent("claude が見つかりません");
    expect(screen.getByText("収集役が動作中")).toBeInTheDocument();
  });
});

describe("初期設定とパーソナライズ設定の対話", () => {
  /** 設定からパーソナライズ設定の対話に入り、最初の問いが出るまで待つ */
  async function personalize(user: ReturnType<typeof userEvent.setup>) {
    await user.click(screen.getByRole("button", { name: "設定" }));
    await user.click(screen.getByRole("button", { name: "設定する" }));
    await screen.findByText(/^何を変えたいですか？/, undefined, { timeout: 3000 });
  }
  const leave = () => screen.getByRole("button", { name: "ボードに戻る" });
  const viewSwitch = () => screen.queryByRole("group", { name: "表示の切り替え" });
  const board = () => screen.queryByRole("region", { name: /^要対応/ });
  /** AI による PR のレビューを止めた図が届く（対話の中でアシスタントが変えた時と同じ） */
  const stopPrReview = (client: MockClient) => {
    const workflow = demoSnapshot().workflow;
    client.emit("workflow-changed", { ...workflow, nodes: workflow.nodes.map((n) => (n.id === "pr_loop" ? { ...n, enabled: false } : n)) });
  };

  it("設定の「設定する」で変更の対話に入り、左上の「ボードに戻る」で戻る。何も変えていなければ、まとめを頼まない", async () => {
    const { client, user } = await setup();
    await personalize(user);
    expect(screen.queryByRole("dialog", { name: "設定" })).not.toBeInTheDocument();
    expect(board()).not.toBeInTheDocument();
    expect(viewSwitch()).not.toBeInTheDocument();
    // 設定は、ふだんの画面からだけ開ける
    expect(screen.getByRole("button", { name: "設定" })).toBeDisabled();

    await user.click(leave());
    expect(board()).toBeInTheDocument();
    expect(viewSwitch()).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "ボードに戻る" })).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "設定" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "設定" })).toBeEnabled();
    expect(callsOf(client, "onboardingSay")).toEqual([]);
  });

  it("対話の間に設定が変わっていたら、戻る時にアシスタントへまとめを頼む。もう1度入って何も変えずに戻る時は頼まない", async () => {
    const { client, user } = await setup();
    await personalize(user);
    stopPrReview(client);
    await user.click(leave());
    expect(board()).toBeInTheDocument();
    expect(callsOf(client, "onboardingSay")).toEqual([["edit_end", null, null]]);

    await personalize(user);
    await user.click(leave());
    expect(callsOf(client, "onboardingSay")).toEqual([["edit_end", null, null]]);
  });

  it("線を外しただけ・自走方針の行を消しただけの変更でも、戻る時にまとめを頼む", async () => {
    const { client, user } = await setup((s) => (s.settings.autoPrompts.autonomy = "- 自分で確かめる\n- 本番は人に回す"));
    await personalize(user);
    const workflow = demoSnapshot().workflow;
    act(() => client.emit("workflow-changed", { ...workflow, edges: workflow.edges.slice(1) }));
    await user.click(leave());
    expect(callsOf(client, "onboardingSay")).toEqual([["edit_end", null, null]]);

    await personalize(user);
    const settings = (await client.getSnapshot()).settings;
    act(() => client.emit("settings-changed", { ...settings, autoPrompts: { autonomy: "- 自分で確かめる" } }));
    await user.click(leave());
    expect(callsOf(client, "onboardingSay")).toHaveLength(2);
  });

  it("対話の中の「もう無い」で終えた時も、変えた物があればまとめを頼む", async () => {
    const { client, user } = await setup();
    await personalize(user);
    // 問いの文が出終わると、あなたの番になって入力欄が出る
    await user.type(await screen.findByRole("textbox", { name: "アシスタントへのメッセージ" }, { timeout: 3000 }), "PR のレビューは自分でやるから止めて{Enter}");
    // 応答が終わると、変えた所を見せてから、次の問いへ進める
    await user.click(await screen.findByRole("button", { name: /^次へ/ }, { timeout: 10_000 }));
    await user.click(await screen.findByRole("button", { name: /^もう無い/ }, { timeout: 3000 }));
    await waitFor(() => expect(board()).toBeInTheDocument());
    expect(callsOf(client, "onboardingSay")).toEqual([
      ["edit", "何を変えたいですか？ 困っていることを、そのまま言ってもらっても構いません。\n上の項目を押すと、自分の手で直すこともできます。", "PR のレビューは自分でやるから止めて"],
      ["edit_end", null, null],
    ]);
  }, 20_000);

  it("まとめを頼むのに失敗したら、ボードへ戻った上で理由をチャットに出す", async () => {
    const { client, user } = await setup();
    await personalize(user);
    stopPrReview(client);
    client.onboardingSay = vi.fn().mockRejectedValue(new Error("offline"));
    vi.spyOn(console, "error").mockImplementation(() => {});
    await user.click(leave());
    expect(board()).toBeInTheDocument();
    expect(await screen.findByRole("alert")).toHaveTextContent("送信に失敗しました: offline");
  });

  it("画面の入れ替えは、ブラウザが前後の絵を繋げる時は View Transitions の中で行う", async () => {
    const start = vi.fn((swap: () => void) => swap());
    (document as { startViewTransition?: unknown }).startViewTransition = start;
    const { user } = await setup();
    await personalize(user);
    expect(start).toHaveBeenCalledTimes(1);
    expect(board()).not.toBeInTheDocument();
    await user.click(leave());
    expect(start).toHaveBeenCalledTimes(2);
    expect(board()).toBeInTheDocument();
  });

  /** 初回の起動。ボードではなく初期設定の対話が出るまで待つ */
  async function firstRun(chapter = 0) {
    const s = demoFirstRun(demoSnapshot());
    s.settings.onboardingChapter = chapter;
    const client = createMockClient(s, "full");
    render(<FullApp client={client} />);
    await screen.findByRole("navigation", { name: "章" });
    return { client, user: userEvent.setup() };
  }

  it("応答確認中は確認先を表示し、確認が終わってから初期設定を始める", async () => {
    const s = demoFirstRun(demoSnapshot());
    const client = createMockClient(s, "full");
    vi.spyOn(client, "getSnapshot").mockResolvedValueOnce({ ...s, engine: { ...s.engine, startupAgent: "claude_code" } });
    render(<FullApp client={client} />);
    expect(await screen.findByText("Claude Code の応答を確認しています。")).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "章" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "設定" })).toBeEnabled();
    act(() => client.emit("engine-changed", { ...s.engine, startupAgent: "codex" }));
    expect(screen.getByText("Codex の応答を確認しています。")).toBeInTheDocument();
    act(() => client.emit("engine-changed", { ...s.engine, startupAgent: null }));
    expect(await screen.findByRole("navigation", { name: "章" })).toBeInTheDocument();
  });

  it("初期設定中でも起動する AI エージェントを切り替えられる", async () => {
    const { client, user } = await firstRun();
    await user.click(screen.getByRole("button", { name: "設定" }));
    const dialog = screen.getByRole("dialog", { name: "設定" });
    const provider = within(dialog).getByRole("combobox", { name: "AI エージェント" });
    expect(provider).toHaveValue("claude_code");
    await within(dialog).findByRole("option", { name: "Sonnet" });
    await user.selectOptions(within(dialog).getByRole("combobox", { name: "Claude Code のモデル" }), "sonnet");
    await user.selectOptions(provider, "codex");
    expect(provider).toHaveValue("codex");
    expect(within(dialog).queryByRole("switch", { name: "pstack を使う" })).not.toBeInTheDocument();
    await within(dialog).findByRole("option", { name: "Codex モデル" });
    await user.selectOptions(within(dialog).getByRole("combobox", { name: "Codex のモデル" }), "sample-codex");
    await user.selectOptions(provider, "open_code");
    expect(provider).toHaveValue("open_code");
    await within(dialog).findByRole("option", { name: "sample-provider/sample-model" });
    await user.selectOptions(within(dialog).getByRole("combobox", { name: "OpenCode のモデル" }), "sample-provider/sample-model");
    const { settings } = await client.getSnapshot();
    expect(settings.claudeCodeModel).toBe("sonnet");
    expect(settings.codexModel).toBe("sample-codex");
    expect(settings.openCodeModel).toBe("sample-provider/sample-model");
    await user.click(within(dialog).getByRole("button", { name: "応答を確認" }));
    expect(await within(dialog).findByText("sample-provider/sample-model の応答を確認しました。")).toBeInTheDocument();
    expect(callsOf(client, "checkAgentModel")).toEqual([["open_code"]]);
    expect(callsOf(client, "updateSettings")).toEqual([
      [{ claudeCodeModel: "sonnet" }], [{ agentProvider: "codex" }], [{ codexModel: "sample-codex" }],
      [{ agentProvider: "open_code" }], [{ openCodeModel: "sample-provider/sample-model" }],
    ]);
  });

  it("初回はボードの代わりに初期設定の対話を出す。アシスタントが途中で完了にしても、対話の画面のまま", async () => {
    const { client } = await firstRun();
    expect(screen.getByRole("img", { name: "Belph" })).toBeInTheDocument();
    expect(board()).not.toBeInTheDocument();
    expect(viewSwitch()).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "ボードに戻る" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "設定" })).toBeEnabled();
    // ボードの見出し（承認待ちの件数など）は、対話の間は出さない
    expect(document.querySelector(".topbar .headline")).not.toBeInTheDocument();

    act(() => client.emit("settings-changed", { ...demoSnapshot().settings, onboardingDone: true }));
    expect(screen.getByRole("img", { name: "Belph" })).toBeInTheDocument();
    expect(board()).not.toBeInTheDocument();
  });

  it("初期設定を最後まで進めると、完了を保存してからボードへ替わり、右のチャットに完了の一言が残る", async () => {
    // 発言を待たずに進める
    (window as { matchMedia?: unknown }).matchMedia = () => ({ matches: true });
    Element.prototype.scrollIntoView = vi.fn();
    try {
      const { client, user } = await firstRun(4);
      const press = (name: RegExp) => user.click(screen.getByRole("button", { name }));
      await press(/^次へ/);
      await press(/^次へ/);
      await press(/^特にありません/);
      await press(/^特にありません/);
      expect(viewSwitch()).not.toBeInTheDocument();
      await press(/^これでいい/);
      // 最後の拍は、これから使う画面の切り替えを見せる。対話が終わるまでは押せない
      await waitFor(() => expect(viewSwitch()).toBeInTheDocument());
      expect(viewSwitch()).toHaveAttribute("inert");
      expect(callsOf(client, "finishOnboarding")).toEqual([]);

      await press(/^ボードを使い始める/);
      await waitFor(() => expect(viewSwitch()).not.toHaveAttribute("inert"));
      expect(callsOf(client, "finishOnboarding")).toEqual([[]]);
      expect(board()).toBeInTheDocument();
      expect(screen.queryByRole("navigation", { name: "章" })).not.toBeInTheDocument();
      expect(within(screen.getByRole("region", { name: "アシスタントとのチャット" })).getByText(/^初期設定が終わりました。/)).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "設定" })).toBeEnabled();
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });
});

describe("オートメーション", () => {
  const nodeButton = (name: string, i?: number) => (i === undefined ? screen.getByRole("button", { name }) : screen.getAllByRole("button", { name })[i]);
  const inspector = () => screen.getByRole("complementary", { name: "ノードの設定" });
  const help = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole("button", { name: "この図について" }));
  const crumbs = () => within(screen.getByRole("navigation", { name: "階層" }));

  async function open(edit?: (s: Snapshot) => void) {
    const r = await setup(edit);
    await r.user.click(viewButton("オートメーション"));
    /** ファンクションを順に開いて、その中の図に入る */
    const enter = async (...names: string[]) => {
      for (const name of names) await r.user.click(screen.getByRole("button", { name: `${name}の中を開く` }));
    };
    const top = () => r.user.click(crumbs().getByRole("button", { name: "オートメーション" }));
    return { ...r, enter, top };
  }

  it("最上位は「5分ごと → 収集 → 整理 → 遂行」だけで、ファンクションは中のノードの働いた時刻と実行中をまとめて出す", async () => {
    const { user } = await open((s) => {
      s.engine.agents = { collector: "収集役" };
      s.engine.nodes = { every_5min: "2026-12-18T10:05:00+09:00", pushable: "2026-12-18T10:07:00+09:00", hand_off: "2026-12-18T10:06:00+09:00" };
    });
    const cards = document.querySelectorAll("[data-node-id]");
    expect([...cards].map((c) => c.getAttribute("aria-label"))).toEqual(["きっかけ 5分ごと", "ファンクション 収集", "ファンクション 整理", "ファンクション 遂行"]);
    expect(nodeButton("きっかけ 5分ごと")).toHaveTextContent(formatTime("2026-12-18T10:05:00+09:00"));
    expect(nodeButton("ファンクション 収集")).toHaveTextContent("実行中");
    // 整理の中の、さらに中のファンクションのノードが最後に働いた時刻
    expect(nodeButton("ファンクション 整理")).toHaveTextContent(formatTime("2026-12-18T10:07:00+09:00"));
    // 整理の中にはきっかけがあり、5分ごとの線が来なくても中から流れが始まる
    expect(nodeButton("ファンクション 整理")).toHaveTextContent(/ノード \d+個 · きっかけ 5つ/);
    expect(nodeButton("ファンクション 遂行")).toHaveTextContent("ノード 3個");
    expect(nodeButton("ファンクション 遂行")).not.toHaveTextContent("実行中");
    // 中に置いた入口・出口が、外から見たファンクションの入口・出口になる
    expect(nodeButton("ファンクション 整理")).toHaveTextContent("GitHub の変化");
    expect(nodeButton("ファンクション 整理")).toHaveTextContent("実行役に作業させるチケット");
    expect(crumbs().getByText("オートメーション")).toHaveAttribute("aria-current", "page");
    // 何も選んでいない時はパネルを畳んで図を広く見せ、説明は開いた時だけ出す
    expect(screen.queryByRole("complementary", { name: "ノードの設定" })).not.toBeInTheDocument();
    await help(user);
    expect(within(inspector()).getByText(/遂行の条件は、遂行の中の「遂行の条件」ノードで決めます.*エンジンが守ります: 自動実行はON/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "オートメーションを保存" })).toBeDisabled();
  });

  const step = (node: string, name: string, from: string | null, fromPort: string, rest = {}) => ({ node, name, from, fromPort, port: from ? "in" : "", count: 1, items: [], result: "", acted: false, ...rest });
  const collected = (over: Partial<AutomationRun> = {}): AutomationRun => ({
    id: 1,
    source: "flow",
    state: "done",
    startedAt: "2026-01-05T10:00:00Z",
    lastAt: "2026-01-05T10:00:00Z",
    endedAt: "2026-01-05T10:00:02Z",
    repeats: 1,
    taskId: null,
    functions: ["", "collect"],
    steps: [step("every_5min", "5分ごと", null, ""), step("github", "GitHub で前回から変わったこと", "every_5min", "out", { result: "変化 1件", items: ["絞り込みの Issue"], acted: true })],
    acts: [],
    result: "",
    ...over,
  });
  const log = (name: string) => within(screen.getByRole("region", { name: `${name}の実行ログ` }));

  it("実行ログは見ている階層の分を出し、選んだ記録を開いたままファンクションの中のログへ入れる", async () => {
    const { client, user, enter, top } = await open();
    expect(log("オートメーション").getByText(/まだ動いていません/)).toBeInTheDocument();
    act(() => client.emit("automation-run", { run: collected(), removed: null }));
    const row = () => log("オートメーション").getByRole("button", { name: /5分ごと.*変化 1件.*絞り込みの Issue/ });
    await user.click(row());
    expect(row()).toHaveAttribute("aria-expanded", "true");
    // 図では、通った所だけが残る
    expect(nodeButton("ファンクション 収集").className).toContain("on-trace");
    expect(nodeButton("ファンクション 遂行").className).not.toContain("on-trace");
    await user.click(log("オートメーション").getByRole("button", { name: "中のログを見る" }));
    expect(crumbs().getByText("収集")).toHaveAttribute("aria-current", "page");
    expect(log("収集").getByRole("button", { name: /変化 1件/ })).toHaveAttribute("aria-expanded", "true");
    await top();
    await enter("遂行");
    expect(log("遂行").getByText(/まだ動いていません/)).toBeInTheDocument();
  });

  it("動いている AI は、今していることがログとノードに出て、終わると結果に替わる", async () => {
    const { client } = await open();
    const working = collected({ source: "work", state: "running", endedAt: null, functions: ["", "execute"], steps: [step("worker", "実行役", null, "", { items: ["#3 送料の計算"], acted: true })] });
    act(() => client.emit("automation-run", { run: working, removed: null }));
    act(() => client.emit("automation-run", { run: { ...working, acts: [{ at: "2026-01-05T10:00:01Z", text: "pnpm test" }] }, removed: null }));
    expect(log("オートメーション").getByRole("status")).toHaveTextContent("1件が実行中");
    expect(log("オートメーション").getByText("pnpm test")).toBeInTheDocument();
    expect(nodeButton("ファンクション 遂行")).toHaveTextContent("#3 送料の計算 · pnpm test");
    expect(nodeButton("ファンクション 遂行").className).toContain("is-running");
    act(() => client.emit("automation-run", { run: { ...working, state: "done", endedAt: "2026-01-05T10:00:09Z", result: "計算を直した" }, removed: null }));
    expect(log("オートメーション").getByRole("status")).toHaveTextContent("待機中");
    expect(log("オートメーション").getByText("計算を直した")).toBeInTheDocument();
    expect(nodeButton("ファンクション 遂行").className).not.toContain("is-running");
  });

  it("記録を読めなければ、ログにその理由を出す。自動実行が OFF なら、止まっていると出す", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const s = demoSnapshot();
    s.settings.autopilot = false;
    const client = createMockClient(s, "full");
    client.getAutomationRuns = () => Promise.reject(new Error("database is locked"));
    render(<FullApp client={client} />);
    await screen.findByRole("region", { name: /^要対応/ });
    await userEvent.setup().click(viewButton("オートメーション"));
    expect(await log("オートメーション").findByText(/実行ログを読めませんでした.*database is locked/)).toBeInTheDocument();
    expect(log("オートメーション").getByRole("status")).toHaveTextContent("自動実行が OFF なので止まっています");
  });

  it("図はスクロールとピンチで拡大・縮小し、背景のドラッグで動く。拡大していても、ノードはポインタに付いて動く", async () => {
    const { user } = await open();
    const area = document.querySelector<HTMLElement>(".wf-area")!;
    const canvas = document.querySelector<HTMLElement>(".wf-canvas")!;
    const zoom = () => Number(/scale\((.+)\)/.exec(canvas.style.transform)![1]);
    expect(zoom()).toBe(1);
    // 画面ごとの拡大やスクロールは起こさない
    expect(fireEvent.wheel(area, { deltaY: 100 })).toBe(false);
    expect(zoom()).toBeLessThan(1);
    const small = zoom();
    fireEvent.wheel(area, { deltaY: -20, ctrlKey: true });
    expect(zoom()).toBeGreaterThan(small);
    // WebKit のピンチ。始まりからの倍率が届く
    const before = zoom();
    const gesture = (type: string, scale: number) => fireEvent(area, Object.assign(new Event(type, { bubbles: true, cancelable: true }), { scale, clientX: 0, clientY: 0 }));
    gesture("gesturestart", 1);
    gesture("gesturechange", 1.2);
    gesture("gesturechange", 1.5);
    gesture("gestureend", 1.5);
    expect(zoom()).toBeCloseTo(before * 1.5);

    const collect = nodeButton("ファンクション 収集");
    const [left, z] = [parseFloat(collect.style.left), zoom()];
    fireEvent.pointerDown(collect, { button: 0, clientX: 0, clientY: 0 });
    fireEvent.pointerMove(collect, { clientX: 100 * z, clientY: 0 });
    fireEvent.pointerUp(collect);
    expect(parseFloat(collect.style.left)).toBe(left + 100);

    // 背景は、動かした時は選択を保ち、押しただけの時は選択を外す
    await user.click(collect);
    const at = canvas.style.transform;
    fireEvent.pointerDown(canvas, { button: 0, clientX: 0, clientY: 0 });
    fireEvent.pointerMove(window, { clientX: 50, clientY: 30 });
    fireEvent.pointerUp(window);
    expect(canvas.style.transform).not.toBe(at);
    expect(inspector()).toBeInTheDocument();
    fireEvent.pointerDown(canvas, { button: 0, clientX: 0, clientY: 0 });
    fireEvent.pointerUp(window);
    expect(screen.queryByRole("complementary", { name: "ノードの設定" })).not.toBeInTheDocument();
  });

  it("ファンクションを開くと中の図に入り、階層の名前で外へ戻れる。今の動き（既定の図）は中に汎用の部品で出る", async () => {
    const { user, enter, top } = await open((s) => {
      s.engine.agents = { collector: "収集役" };
    });
    await enter("収集");
    expect(crumbs().getByText("収集")).toHaveAttribute("aria-current", "page");
    expect(screen.queryByRole("button", { name: "きっかけ 5分ごと" })).not.toBeInTheDocument();
    for (const name of ["階層 5分ごとの合図", "データ GitHub で前回から変わったこと", "階層 GitHub の変化", "階層 変化が無かった", "きっかけ チャットで収集を頼まれた", "AI エージェント 収集役: 新しい仕事を拾ってチケットにする"]) {
      expect(nodeButton(name)).toBeInTheDocument();
    }
    expect(nodeButton("AI エージェント 収集役: 新しい仕事を拾ってチケットにする")).toHaveTextContent("実行中");
    await help(user);
    expect(within(inspector()).getByRole("heading", { name: "収集の中" })).toBeInTheDocument();

    await top();
    await enter("整理");
    // 整理の中は、何が起きてチケットを見ることになったかで分けたファンクションだけ（働く部品は一段下にある）
    expect([...document.querySelectorAll("[data-node-id]")].map((c) => c.getAttribute("aria-label")).filter((l) => l?.startsWith("ファンクション"))).toEqual([
      "ファンクション GitHub の変化に応じる",
      "ファンクション 待っていたことが起きた仕事を再開させる",
      "ファンクション 新しい仕事を始める（踏む段階を決めてから）",
      "ファンクション PR レビューを回す",
      "ファンクション 止まった仕事の次の一手を決める",
      "ファンクション エラーで止まった仕事をやり直す",
      "ファンクション 推進役に判断させる",
      "ファンクション 静かな時に、進められることを探す",
    ]);
    expect(screen.queryByRole("button", { name: /^(条件|AI エージェント|チケットの操作|きっかけ) / })).not.toBeInTheDocument();
    // ダブルクリックでも開く
    await user.dblClick(nodeButton("ファンクション 止まった仕事の次の一手を決める"));
    expect(crumbs().getByRole("button", { name: "整理" })).toBeInTheDocument();
    for (const name of ["きっかけ チケットが要対応・ブロックになった", "条件 AI が再開させたのが2回未満？", "チケットの操作 人に回す", "階層 推進役に判断させる"]) {
      expect(nodeButton(name)).toBeInTheDocument();
    }
    expect(nodeButton("条件 AI が再開させたのが2回未満？")).toHaveTextContent("人の書き込みや段階の進みがないまま、AI が再開させた回数 が 2回 より小さい");
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("エラーで止まった仕事をやり直す");
    expect(nodeButton("条件 一時的なエラーで、やり直しが3回未満？")).toHaveTextContent("混雑・通信・時間切れによる一時的なエラー である かつ 人の書き込みや段階の進みがないまま、エラーでやり直した回数 が 3回 より小さい");
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("待っていたことが起きた仕事を再開させる");
    expect(nodeButton("データ ブロックのチケットを全部見る")).toBeInTheDocument();
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("推進役に判断させる");
    expect(nodeButton("AI エージェント 推進役: 止まったチケットを AI が進めるか人に回す")).not.toHaveTextContent("実行中");
    // 新着は、踏む段階が決まっていなければ計画役が先に決める（計画役は同じ画面に見える）
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("新しい仕事を始める（踏む段階を決めてから）");
    for (const name of ["きっかけ チケットが新着になった", "条件 踏む段階が決まっている？", "AI エージェント 計画役: この仕事が踏む段階を決める", "条件 計画役が段階を決めた？", "階層 実行役に着手させる"]) {
      expect(nodeButton(name)).toBeInTheDocument();
    }
    // PR レビューの輪は、①②③の順に並ぶ
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("PR レビューを回す");
    expect([...document.querySelectorAll("[data-node-id]")].map((c) => c.getAttribute("aria-label")).filter((l) => l?.startsWith("ファンクション"))).toEqual([
      "ファンクション ① push されたらレビューに出す・閉じたら片付ける",
      "ファンクション ② レビューの結論を振り分ける",
      "ファンクション ③ 修正が終わったらレビューし直す",
    ]);
  });

  it("働く部品は10種類。追加した条件はその階層に入り、ルールの項目・比べ方・値をプルダウンで選んで作る", async () => {
    const { client, user, enter } = await open();
    await user.click(screen.getByRole("button", { name: "ノードを追加" }));
    // 最上位に入口・出口は置けない
    expect(screen.getAllByRole("menuitem").map((m) => m.textContent)).toEqual(["定期", "出来事", "チケットを探す", "GitHub の変化", "条件", "数える", "遂行の条件", "開発の段階", "AI エージェント", "チケットを操作", "ファンクション"]);
    await user.keyboard("{Escape}");
    await enter("整理", "止まった仕事の次の一手を決める");
    await user.click(screen.getByRole("button", { name: "ノードを追加" }));
    expect(screen.getAllByRole("menuitem").map((m) => m.textContent)).toEqual(expect.arrayContaining(["ファンクション", "入口", "出口"]));
    await user.click(screen.getByRole("menuitem", { name: "条件" }));
    const panel = inspector();
    await user.type(within(panel).getByRole("textbox", { name: "名前" }), "急ぎ");
    // チケットが流れてくる先につなぐと、チケットの項目だけが選べる
    await user.click(nodeButton("きっかけ チケットが要対応・ブロックになった"));
    await user.selectOptions(within(inspector()).getByRole("combobox", { name: "起きたのつなぐ先" }), "filter_1|in");
    await user.click(nodeButton("条件 急ぎ"));
    await user.click(within(inspector()).getByRole("button", { name: "ルールを足す" }));
    const field = within(inspector()).getByRole("combobox", { name: "ルール1の項目" });
    const fields = within(field).getAllByRole("option").map((o) => o.textContent);
    expect(fields).toContain("タイトル");
    expect(fields).toContain("Claude の5時間枠の使用率");
    expect(fields).not.toContain("変化の内容");
    expect(fields).not.toContain("エラー文");
    await user.selectOptions(field, "title");
    const op = within(inspector()).getByRole("combobox", { name: "ルール1の比べ方" });
    expect(within(op).getAllByRole("option").map((o) => o.textContent)).toEqual(["を含む", "を含まない"]);
    await user.type(within(inspector()).getByRole("textbox", { name: "ルール1の値" }), "急ぎ");
    await user.click(within(inspector()).getByRole("button", { name: "ルールを足す" }));
    await user.selectOptions(within(inspector()).getByRole("combobox", { name: "ルール2の項目" }), "status");
    await user.click(within(within(inspector()).getByRole("group", { name: "ルール2の値" })).getByRole("checkbox", { name: "要対応" }));
    expect(nodeButton("条件 急ぎ")).toHaveTextContent("タイトル が「急ぎ」を含む かつ 状態 が 要対応 のどれか");

    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = callsOf(client, "saveWorkflow")[0] as [Workflow];
    const added = saved.nodes.find((n) => n.id === "filter_1")!;
    expect(added).toMatchObject({ kind: "filter", title: "急ぎ", parent: "stopped" });
    expect(added.config.rules).toEqual([
      { field: "title", op: "contains", value: "急ぎ" },
      { field: "status", op: "in", value: ["needs_you"] },
    ]);
    expect(saved.edges).toContainEqual({ from: "settled", port: "out", to: "filter_1", toPort: "in" });
  });

  it("新しいファンクションを作り、中に入口・部品・出口を置いてつなぎ、外のノードとつないで保存できる", async () => {
    const { client, user, enter, top } = await open();
    const add = async (kind: string, name: string) => {
      await user.click(screen.getByRole("button", { name: "ノードを追加" }));
      await user.click(screen.getByRole("menuitem", { name: kind }));
      await user.type(within(inspector()).getByRole("textbox", { name: "名前" }), name);
    };
    const linkTo = (port: string, target: string) => user.selectOptions(within(inspector()).getByRole("combobox", { name: `${port}のつなぐ先` }), target);
    await add("ファンクション", "朝の見回り");
    expect(within(inspector()).getByText(/中に「入口」「出口」を置くと/)).toBeInTheDocument();
    await user.click(within(inspector()).getByRole("button", { name: "中を開く" }));
    expect(crumbs().getByText("朝の見回り")).toHaveAttribute("aria-current", "page");
    expect(screen.getByText(/まだ何もありません/)).toBeInTheDocument();
    await add("入口", "合図");
    await add("チケットを探す", "要対応を見る");
    await add("出口", "見つけたチケット");
    await user.click(nodeButton("階層 合図"));
    await linkTo("中へ", "find_tasks_1|in");
    await user.click(nodeButton("データ 要対応を見る"));
    await linkTo("チケット", "fn_output_1|in");

    // 外に戻ると、中の入口・出口がファンクションの点になり、ほかのノードとつなげる
    await top();
    expect(nodeButton("ファンクション 朝の見回り")).toHaveTextContent("ノード 1個");
    await user.click(nodeButton("きっかけ 5分ごと"));
    await linkTo("合図", "function_1|fn_input_1");
    await user.click(nodeButton("ファンクション 朝の見回り"));
    expect(within(inspector()).getByText("← 5分ごと")).toBeInTheDocument();
    // チケットが出てくるので、チケットの会話で作業させる実行役（遂行の入口）へつなげる
    await linkTo("見つけたチケット", "execute|x_in");
    expect(within(inspector()).getByText("→ 遂行")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = callsOf(client, "saveWorkflow")[0] as [Workflow];
    expect(saved.nodes.filter((n) => n.id.endsWith("_1") && !n.id.startsWith("every")).map((n) => [n.id, n.kind, n.title, n.parent])).toEqual([
      ["function_1", "function", "朝の見回り", undefined],
      ["fn_input_1", "fn_input", "合図", "function_1"],
      ["find_tasks_1", "find_tasks", "要対応を見る", "function_1"],
      ["fn_output_1", "fn_output", "見つけたチケット", "function_1"],
    ]);
    for (const e of [
      { from: "fn_input_1", port: "out", to: "find_tasks_1", toPort: "in" },
      { from: "find_tasks_1", port: "out", to: "fn_output_1", toPort: "in" },
      { from: "every_5min", port: "out", to: "function_1", toPort: "fn_input_1" },
      { from: "function_1", port: "fn_output_1", to: "execute", toPort: "x_in" },
    ]) {
      expect(saved.edges).toContainEqual(e);
    }

    // ファンクションを消すと、中のノードと線も消える
    await user.click(within(inspector()).getByRole("button", { name: "ファンクションを中ごと消す" }));
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    expect(callsOf(client, "resetWorkflow")).toHaveLength(1);
    await enter("遂行");
    expect(nodeButton("階層 実行役に作業させるチケット")).toBeInTheDocument();
  });

  it("条件で選べる項目は流れてくるものに合わせる（ファンクションの境をまたいでも）: レビューの結論はレビューが終わった後だけ、GitHub の変化には扱うチケットの項目", async () => {
    const { user, enter } = await open();
    const fieldsOf = () => within(within(inspector()).getByRole("combobox", { name: "ルール1の項目" })).getAllByRole("option").map((o) => o.textContent);
    await enter("整理", "PR レビューを回す", "② レビューの結論を振り分ける");
    await user.click(nodeButton("条件 直す項目がある？"));
    expect(fieldsOf()).toEqual(expect.arrayContaining(["レビューの結論", "直す項目", "今の段階"]));
    expect(fieldsOf()).not.toContain("エラー文");
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("GitHub の変化に応じる");
    // GitHub の変化は、収集の出口 → 整理の入口 → このファンクションの入口を通って届く
    await user.click(nodeButton("条件 CI 失敗・修正の依頼・コンフリクトで、担当が AI？"));
    expect(fieldsOf()).toEqual(expect.arrayContaining(["変化の種類", "扱うチケットの担当", "扱うチケットの今の段階"]));
    expect(fieldsOf()).not.toContain("レビューの結論");
    await user.click(nodeButton("階層 GitHub の変化"));
    expect(within(inspector()).getByText(/^ファンクションの入口。/)).toBeInTheDocument();
  });

  it("AI エージェントは、新しい会話で判断させるかチケットの会話で作業させるかを選び、欄がそれに合わせて変わる", async () => {
    const { user, enter } = await open();
    // 実行役への指示は、整理の中の「チケットを操作」が決める
    await enter("整理");
    await enter("GitHub の変化に応じる");
    await user.click(nodeButton("チケットの操作 直す指示を決める（CI の失敗・修正の依頼・コンフリクト）"));
    expect((within(inspector()).getByRole("textbox", { name: "実行役への指示" }) as HTMLTextAreaElement).value).toContain("{{text}}");
    await user.click(crumbs().getByRole("button", { name: "オートメーション" }));
    // 遂行の中は「入口 → 遂行の条件 → 実行役」。条件を満たすまでチケットは順番待ちになる
    await enter("遂行");
    expect(nodeButton("条件 遂行の条件を満たすまで待つ")).toHaveTextContent("空きがある · 使用率 95% 未満");
    await user.click(nodeButton("条件 遂行の条件を満たすまで待つ"));
    expect(within(inspector()).getByText("→ 再開の指示に、今の段階と残りの受け入れ要件を添える")).toBeInTheDocument();
    // 開発の段階のノードは、段階を踏んでいる仕事の数を出す（段階の並びは仕事ごとに違う）（並びの正本は開発ビューの「段階の設定」）
    expect(nodeButton("条件 再開の指示に、今の段階と残りの受け入れ要件を添える")).toHaveTextContent("段階を踏んでいる仕事 2件");
    const ceiling = within(inspector()).getByRole("spinbutton", { name: /使用率/ });
    await user.clear(ceiling);
    await user.type(ceiling, "80");
    expect(nodeButton("条件 遂行の条件を満たすまで待つ")).toHaveTextContent("使用率 80% 未満");
    // 足せるルールは、順番が来た時にも値があるチケットの項目と全体の値だけ（エラー文や GitHub の変化の内容は出さない）
    await user.click(within(inspector()).getByRole("button", { name: "ルールを足す" }));
    const offered = within(within(inspector()).getByRole("combobox", { name: "ルール1の項目" })).getAllByRole("option").map((o) => o.textContent);
    expect(offered).toContain("タイトル");
    expect(offered).not.toContain("エラー文");
    expect(offered).not.toContain("変化の種類");
    await user.click(nodeButton("AI エージェント 実行役: チケットの会話で作業する"));
    expect(within(inspector()).getByText(/前に「遂行の条件」がある時は、そちらの値を使う/)).toBeInTheDocument();
    expect(nodeButton("AI エージェント 実行役: チケットの会話で作業する")).toHaveTextContent("チケットの会話で作業させる");
    expect(within(inspector()).getByRole("textbox", { name: "実行役への指示" })).toHaveValue("");
    expect(within(inspector()).queryByRole("group", { name: "使える Belph の道具" })).not.toBeInTheDocument();
    await user.selectOptions(within(inspector()).getByRole("combobox", { name: "どの会話で動かすか" }), "new");
    expect(within(inspector()).getByRole("textbox", { name: "役割（システムプロンプト）" })).toBeInTheDocument();
    expect(within(inspector()).getByRole("group", { name: "使える Belph の道具" })).toBeInTheDocument();
    // 開発の段階のノードから、段階の設定と仕事の一覧（開発ビュー）へ行ける
    await user.click(screen.getByRole("button", { name: "開発ビューで段階と仕事を見る" }));
    expect(screen.getByRole("list", { name: "進行中の仕事" })).toBeInTheDocument();
  });

  it("数える部品は「数える」と「0に戻す」の入口を持ち、回数を変えられる", async () => {
    const { client, user, enter } = await open();
    await enter("整理", "静かな時に、進められることを探す");
    expect(nodeButton("条件 変化なしが12回（1時間）続いた")).toHaveTextContent("12回続いたら流す");
    await user.click(nodeButton("階層 変化があった（数え直す）"));
    expect(within(inspector()).getByText("→ 変化なしが12回（1時間）続いたの「0に戻す」")).toBeInTheDocument();
    await user.click(nodeButton("階層 変化が無かった"));
    expect(within(inspector()).getByText("→ 変化なしが12回（1時間）続いたの「数える」")).toBeInTheDocument();
    await user.click(nodeButton("条件 変化なしが12回（1時間）続いた"));
    const times = within(inspector()).getByRole("spinbutton", { name: /回数/ });
    await user.clear(times);
    await user.type(times, "6");
    expect(nodeButton("条件 変化なしが12回（1時間）続いた")).toHaveTextContent("6回続いたら流す");
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = callsOf(client, "saveWorkflow")[0] as [Workflow];
    expect(saved.nodes.find((n) => n.id === "quiet")!.config.times).toBe(6);
    expect(saved.edges).toContainEqual({ from: "i_reset", port: "out", to: "quiet", toPort: "reset" });
    expect(saved.edges).toContainEqual({ from: "i_none", port: "out", to: "quiet", toPort: "in" });
  });

  it("AI エージェントはプロンプトと道具を変えるだけで役割が変わる", async () => {
    const { client, user, enter } = await open();
    await enter("整理", "推進役に判断させる");
    await user.click(nodeButton("AI エージェント 推進役: 止まったチケットを AI が進めるか人に回す"));
    const panel = inspector();
    const prompt = within(panel).getByRole("textbox", { name: "指示" });
    await user.clear(prompt);
    await user.type(prompt, "止まったチケットは全部見直す");
    await user.click(within(panel).getByRole("checkbox", { name: "止まったチケットに次の一手を渡して再開させる" }));
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = callsOf(client, "saveWorkflow")[0] as [Workflow];
    const pusher = saved.nodes.find((n) => n.id === "pusher")!;
    expect(pusher.config.prompt).toBe("止まったチケットは全部見直す");
    expect(pusher.config.tools).not.toContain("push_task");
  });

  it("つなぐ先は同じ階層の、受け取れるノードだけ。チケットの操作の欄は選んだ操作に合わせて出る", async () => {
    const { user, enter, top } = await open();
    const targets = (port: string) =>
      within(within(inspector()).getByRole("combobox", { name: `${port}のつなぐ先` }))
        .getAllByRole("option")
        .map((o) => o.textContent);
    // 合図は、チケットか GitHub の変化を受け取る先（整理の入口の先の条件・遂行の実行役）へはつなげない
    await user.click(nodeButton("きっかけ 5分ごと"));
    expect(targets("合図").filter((t) => /遂行|GitHub の変化/.test(t ?? ""))).toEqual([]);
    await enter("収集");
    await user.click(nodeButton("データ GitHub で前回から変わったこと"));
    const changes = targets("変化があった");
    expect(changes).toContain("変化が無かった（c_none）");
    expect(changes).not.toContain("見直し役: 静かな時に進められることを探す（rethink）");
    // 別のファンクションの中のノードは選べない（入口・出口を通してつなぐ）
    expect(changes).not.toContain("推進役: 止まったチケットを AI が進めるか人に回す（pusher）");
    expect(changes.some((c) => c?.includes("push_cap"))).toBe(false);

    await top();
    await enter("整理", "止まった仕事の次の一手を決める");
    await user.click(nodeButton("チケットの操作 人に回す"));
    expect(within(inspector()).queryByRole("spinbutton", { name: /最初の待ち時間/ })).not.toBeInTheDocument();
    await user.selectOptions(within(inspector()).getByRole("combobox", { name: "操作" }), "retry");
    expect(within(inspector()).getByRole("spinbutton", { name: /最初の待ち時間/ })).toBeInTheDocument();
  });

  it("既定に戻して保存すると保存を消す。保存できなければ理由を出して編集を続けられる", async () => {
    const { client, user, enter } = await open((s) => {
      s.workflow.edges = s.workflow.edges.filter((e) => e.from !== "requested");
    });
    await user.click(screen.getByRole("button", { name: "既定に戻す" }));
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    expect(callsOf(client, "resetWorkflow")).toHaveLength(1);

    vi.spyOn(client, "saveWorkflow").mockRejectedValueOnce(new Error("線が輪になっています"));
    await enter("収集");
    await user.click(nodeButton("きっかけ チャットで収集を頼まれた"));
    await user.click(within(inspector()).getByRole("button", { name: "起きた → 収集役: 新しい仕事を拾ってチケットにする を外す" }));
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("保存できませんでした: 線が輪になっています");
    expect(screen.getByText("未保存の変更があります")).toBeInTheDocument();
  });

  it("昔の保存（ファンクションの無い平らな図）はそのまま1枚で出て、既定に戻すと階層の図になる", async () => {
    const { user } = await open((s) => {
      s.workflow = {
        nodes: s.workflow.nodes.filter((n) => ["arrived", "startable", "worker"].includes(n.id)).map((n) => ({ ...n, parent: undefined })),
        edges: [
          { from: "arrived", port: "out", to: "startable", toPort: "in" },
          { from: "startable", port: "yes", to: "worker", toPort: "in" },
        ],
      };
    });
    expect(nodeButton("AI エージェント 実行役: チケットの会話で作業する")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "ファンクション 整理" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "既定に戻す" }));
    expect(nodeButton("ファンクション 整理")).toBeInTheDocument();
  });
});

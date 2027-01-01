import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createMockClient, demoFactoryTasks, demoFirstRun, demoSnapshot, type MockClient } from "../api/mockClient";
import type { AutomationRun, PhaseRule, Snapshot, TaskDiff, Workflow } from "../api/types";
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

async function openChecks(user: ReturnType<typeof userEvent.setup>) {
  const panel = within(await screen.findByRole("group", { name: "検証と手順" }));
  const toggle = panel.getByRole("button");
  expect(toggle).toHaveAttribute("aria-expanded", "false");
  await user.click(toggle);
  expect(toggle).toHaveAttribute("aria-expanded", "true");
  return panel;
}

async function setup(edit?: (s: Snapshot) => void) {
  const s = demoSnapshot();
  edit?.(s);
  const client = createMockClient(s, "full");
  render(<FullApp client={client} />);
  await screen.findByRole("group", { name: "表示の切り替え" });
  return { client, user: userEvent.setup() };
}

/** ヘッダーの表示切り替え */
const viewButton = (name: string) => within(screen.getByRole("group", { name: "表示の切り替え" })).getByRole("button", { name });

const input = () =>
  screen.getByRole("textbox", {
    name: "アシスタントへのメッセージ",
  }) as HTMLTextAreaElement;

describe("ボードの要対応", () => {
  const answer = () => screen.getByRole("button", { name: /^#9 / });
  const close = () => screen.getByRole("button", { name: "詳細を閉じる" });
  it("画面を切り替えても回答が残り、失敗時は再送でき成功時だけ消す", async () => {
    const { user, client } = await setup();
    const box = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.click(answer());
    await user.type(box(), "書籍のみ");
    await user.click(viewButton("PR"));
    expect(screen.queryByRole("dialog", { name: /^#9 / })).toBeNull();
    await user.click(viewButton("ボード"));
    await user.click(answer());
    expect(box()).toHaveValue("書籍のみ");
    await user.type(box(), "、雑誌は除外");
    vi.spyOn(console, "error").mockImplementation(() => {});
    vi.spyOn(client, "messageTask").mockRejectedValueOnce(new Error("接続失敗"));
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    expect(await screen.findByText(/接続失敗/)).toBeInTheDocument();
    await user.click(close());
    await user.click(answer());
    expect(box()).toHaveValue("書籍のみ、雑誌は除外");
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "書籍のみ、雑誌は除外", "needs_you"]]);
    expect(box()).toHaveValue("");
  });

  it("回答の送信中は詳細を開き直しても二重送信を防ぐ", async () => {
    const { user, client } = await setup();
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    const send = vi.spyOn(client, "messageTask").mockReturnValueOnce(pending);
    await user.click(answer());
    await user.type(screen.getByRole("textbox", { name: "担当へのメッセージ" }), "今回は保留");
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    await user.click(close());
    await user.click(answer());
    const detail = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(detail).toBeDisabled();
    expect(screen.getByRole("button", { name: "回答して再開" })).toBeDisabled();
    await act(async () => { finish(); await pending; });
    expect(detail).toHaveValue("");
    expect(detail).toBeEnabled();
    expect(send).toHaveBeenCalledTimes(1);
  });

  it("完了した仕事の下書きを再開後の質問に持ち越さない", async () => {
    const { user, client } = await setup();
    await user.click(answer());
    const box = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box(), "今回は保留");
    await user.click(close());
    const { tasks } = await client.getSnapshot();
    act(() => client.emit("tasks-changed", tasks.map(t => t.id === 9 ? { ...t, status: "done" as const } : t)));
    act(() => client.emit("tasks-changed", tasks));
    await user.click(answer());
    expect(box()).toHaveValue("");
  });

  it("推進役の引き継ぎでも根拠と選択肢を表示し、回答を担当に送る", async () => {
    const { user, client } = await setup((s) => {
      s.tasks.find((t) => t.id === 9)!.brief!.handoff = true;
    });
    await user.click(answer());
    expect(screen.getByLabelText("推進役の引き継ぎ")).toHaveTextContent("返品のテストが2件失敗");
    await user.click(screen.getByRole("button", { name: /今回は小規模な更新のみ/ }));
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "今回は小規模な更新のみ", "needs_you"]]);
  });

  it("質問が同じでも根拠や推奨が変わったら前回の内容を確認できる", async () => {
    const { user, client } = await setup((s) => {
      const task = s.tasks.find(t => t.id === 9)!;
      const brief = task.brief!;
      task.previousAnswer = "小規模な更新のみ";
      task.previousContext = { at: new Date().toISOString(), report: {
        evidence: "すべて成功", nextStep: brief.nextStep,
        choices: brief.choices.map(c => ({ ...c, recommended: !c.recommended })),
      } };
    });
    await user.click(answer());
    await user.click(screen.getByText("前回から変更あり · 根拠、選択肢"));
    expect(screen.getByText("前回の根拠 · すべて成功")).toBeVisible();
    expect(screen.getByText("前回の選択肢")).toBeVisible();
    expect(screen.queryByText(/前回の次の行動/)).toBeNull();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("前回の回答を確認して編集でき、選んだだけでは再送しない", async () => {
    const { user, client } = await setup((s) => {
      s.tasks.find((t) => t.id === 9)!.previousAnswer = "書籍のみ";
    });
    await user.click(answer());
    expect(screen.getByText(/前回と今回の報告を比較できません/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "前回の回答を下書きに使う" }));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveValue("書籍のみ");
    expect(box).toHaveFocus();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    expect(screen.queryByRole("button", { name: "前回の回答を下書きに使う" })).toBeNull();
    await user.type(box, "、雑誌は除外");
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "書籍のみ、雑誌は除外", "needs_you"]]);
  });

  it("回答中に質問が変わったら古い回答の送信を止める", async () => {
    const { user, client } = await setup();
    await user.click(answer());
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "小さな更新のみ");
    await user.click(close());
    await user.click(viewButton("PR"));
    const { tasks } = await client.getSnapshot();
    Object.assign(tasks.find((t) => t.id === 9)!, { needs: "追加テストも実行しますか", brief: null });
    act(() => client.emit("tasks-changed", tasks));
    await user.click(viewButton("ボード"));
    await user.click(answer());
    expect(within(screen.getByRole("dialog")).getByText("追加テストも実行しますか")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("小さな更新のみ");
    expect(screen.getByRole("button", { name: "回答して再開" })).toBeDisabled();
  });

  it("長文の根拠が回答欄を押し下げないよう冒頭だけを見せ、開いたときに重ねて出さない", async () => {
    const reason = "注文台帳と返品一覧を照合しました。".repeat(20) + "最終確認は明日です。";
    const { user } = await setup(s => { s.tasks.find(t => t.id === 9)!.brief!.evidence = reason; });
    await user.click(answer());
    const panel = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(panel.getByText(reason)).not.toBeVisible();
    const preview = panel.getByText("全文を読む");
    await user.click(preview);
    expect(panel.getByText(reason)).toBeVisible();
    const collapse = await panel.findByText("折りたたむ");
    expect(preview).not.toBeInTheDocument();
    await user.click(collapse);
    expect(panel.getByText(reason)).not.toBeVisible();
    expect(panel.getByRole("textbox", { name: "担当へのメッセージ" })).toBeVisible();
  });

  it("詳細で実行記録と手順を開き、検証後の変更を成功件数から除く", async () => {
    const { user, client } = await setup((s) => {
      const t = s.tasks.find(t => t.id === 9)!;
      t.pstackActive = true;
      t.observedChecks = [{ checkId: "a", label: "pytest", at: t.updatedAt, failed: false, recovered: false, exitCode: 0 }];
      t.brief!.verification = [{ method: "書籍の返品", observation: "返金を確認", checkId: "a", guide: "poteto-mode", outcome: "passed" }];
    });
    await user.click(answer());
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "返品を優先");
    expect(screen.queryByRole("region", { name: "実行役の検証報告" })).toBeNull();
    expect(screen.getByRole("button", { name: "検証 · コマンド正常終了 1件" })).toHaveAttribute("aria-expanded", "false");
    await openChecks(user);
    expect(screen.getByText("報告で参照した手順 · poteto-mode")).toBeVisible();
    expect(screen.getByText(/pytest · 正常終了（終了コード 0）/)).toBeVisible();
    expect(screen.queryByRole("region", { name: "検証コマンドの実行記録" })).toBeNull();
    const { tasks } = await client.getSnapshot();
    const t = tasks.find(t => t.id === 9)!;
    t.observedChecks![0].outdated = true;
    act(() => client.emit("tasks-changed", tasks));
    expect(screen.getByText("検証開始後に変更あり · pytest")).toBeVisible();
    const report = within(screen.getByRole("region", { name: "実行役の検証報告" }));
    expect(report.getByText("未確認 1件")).toBeVisible();
    expect(report.getByText("当時は成功・現在未確認 · 書籍の返品")).toBeVisible();
    expect(report.queryByText("成功 1件")).toBeNull();
    expect(box).toHaveValue("返品を優先");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("承認操作の前に直近の失敗を確認しても、許可を送信しない", async () => {
    const { user, client } = await setup((s) => {
      const t = s.tasks.find(t => t.id === 12)!;
      t.observedChecks = [{ label: "cargo test", at: t.updatedAt, failed: true, recovered: false, exitCode: 101 }];
    });
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    const card = within(screen.getByRole("dialog"));
    await user.click(card.getByRole("button", { name: /実行失敗 · cargo test/ }));
    expect(card.getByText("終了コード 101")).toBeVisible();
    expect(card.getByRole("button", { name: "今回だけ許可" })).toBeEnabled();
    expect(callsOf(client, "decideApproval")).toHaveLength(0);
  });

  it("根拠を確認して一覧で承認と回答を処理し、他の下書きを保持する", async () => {
    const { user, client } = await setup();
    await user.click(answer());
    expect(screen.getByLabelText("実行役の報告")).toHaveTextContent("返品のテストが2件失敗");
    await user.click(screen.getByRole("button", { name: /今回は小規模な更新のみ/ }));
    await user.click(close());
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    await user.click(screen.getByRole("button", { name: "今回だけ許可" }));
    expect(screen.getByRole("region", { name: "要対応 1件" })).toBeInTheDocument();
    await user.click(answer());
    await user.click(screen.getByRole("button", { name: "回答して再開" }));
    await user.click(close());
    expect(callsOf(client, "messageTask")).toEqual([[9, "今回は小規模な更新のみ", "needs_you"]]);
    expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
  });

  it("承認と重なる質問や実行予約を重複して数えず、承認後に残った質問を表示する", async () => {
    const { user } = await setup((s) => {
      s.approvals[0].taskId = 9;
      s.tasks.push({ ...s.tasks.find((t) => t.id === 9)!, id: 88, queued: true });
    });
    expect(screen.getByRole("region", { name: "Belph が対応中 1件" })).toBeInTheDocument();
    expect(screen.queryByText("回答して再開")).toBeNull();
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    await user.click(screen.getByRole("button", { name: "今回だけ許可" }));
    expect(answer()).toBeVisible();
    expect(screen.getByRole("region", { name: "要対応 1件" })).toBeInTheDocument();
  });
});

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
    await user.click(await within(dialog).findByText("手順と連携の詳細"));
    expect(await within(dialog).findByText(/pstack 0.15.50 · poteto-mode 検出済み · worker.md あり/)).toBeVisible();
    expect(within(dialog).getByText("作業別の手順 2件")).toBeVisible();
    expect(within(dialog).getByText("機能追加の設計・実装・動作確認")).toBeVisible();
    expect(within(dialog).getByText(/playbook-session-pickup/)).toBeVisible();
    expect(within(dialog).getByText("利用できる補助手順 3件")).toBeVisible();
    expect(within(dialog).getByText("ketchup")).toBeVisible();
    await user.click(pstack);
    await user.click(within(dialog).getByRole("switch", { name: "Claude Desktop で進める" }));
    expect(callsOf(client, "updateSettings")).toEqual([[{ pstack: true }], [{ desktopSessions: true }]]);
    expect(within(dialog).getByRole("switch", { name: "pstack を使う" })).toHaveAttribute("aria-checked", "true");
  });

  it("ステータスバーは実績への入口と現在動いている担当を示し、週間集計は常時表示しない", async () => {
    await setup((s) => {
      s.engine.agents = { pusher: "推進役" };
      s.engine.drive = { pushed: 5, handedOff: 2, retried: 1, unblocked: 3, humanReplies: 4 };
    });
    expect(screen.getByText("推進役が動作中")).toBeInTheDocument();
    const summary = screen.getByLabelText(/^仕事の実績を開く · 直近7日: 推進役が再開 5・見張りで再開 3・エラーのやり直し 1/);
    expect(summary).toHaveTextContent("仕事の実績");
    expect(summary).not.toHaveTextContent("再開・再試行");
  });

  it("実績を開いたときだけ集計し、対応が多かったチケットへ移れる", async () => {
    const { client, user } = await setup();
    expect(callsOf(client, "getTaskEffort")).toHaveLength(0);
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map((r) =>
      r.taskId === 9 ? { ...r, replies: 3, decisions: 1, retries: 2 } : r);
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    expect(await panel.findByText(/追加対応 4回/)).toBeInTheDocument();
    expect(panel.getByRole("combobox", { name: "表示する実績" })).toHaveValue("assisted");
    expect(panel.getByRole("heading", { level: 3 })).toHaveTextContent("追加対応なしで完了");
    expect(panel.getByText("回答・指示 3回 · 許可・却下 1回 · 再試行 2回", { exact: false })).toBeInTheDocument();
    expect(panel.queryByText(/#12 PR/)).toBeNull();
    await user.click(panel.getByRole("button", { name: /#9 依存ライブラリ/ }));
    expect(screen.queryByRole("dialog", { name: "仕事の実績" })).toBeNull();
    expect(screen.getByRole("dialog", { name: /#9 依存ライブラリ/ })).toBeInTheDocument();
  });

  it("再確認が必要になった仕事を検出後の対応で絞り、経緯をたどれる", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      for (const id of [9,13]) Object.assign(s.tasks.find(t => t.id === id)!, {
        status: "done", result: "照合済み", updatedAt: at, observedChecks: [], brief: null,
      });
    });
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map(row =>
      [9,13].includes(row.taskId) ? { ...row, decisions: 1, operationIncidents: 1, operationReconciliations: 1,
        assistedSinceIssue: row.taskId === 13 } : row);
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, kind: "operation_issue", at, text: "取消 · 集計" },
      { id: 2, taskId, kind: "operation_reconciled", at, text: "取消 · 集計" },
    ];
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    await user.click(await panel.findByText("検証・追加対応の内訳と集計条件"));
    await user.click(await panel.findByRole("button", { name: "失敗・取消の再確認が必要になった仕事 2件" }));
    await user.click(panel.getByRole("button", { name: "検出後に追加対応・引き継ぎあり 1件" }));
    expect(panel.getByRole("button", { name: /#13 .*操作の再確認/ })).toBeVisible();
    expect(panel.queryByText(/#9 /)).toBeNull();
    await user.click(panel.getByRole("button", { name: "検出後に追加対応なしで再確認・完了 1件" }));
    expect(panel.queryByText(/#13 /)).toBeNull();
    await user.click(panel.getByRole("button", { name: /#9 .*操作の再確認/ }));
    await openChecks(user);
    const summary = await screen.findByText("操作の再確認履歴 · 直近2件");
    await user.click(summary);
    expect(within(summary.closest("details")!).getByText(/実行役が影響を再確認 · 取消 · 集計/)).toBeVisible();
  });

  it("失敗から再検証した仕事を追加対応の有無で絞り、詳細で実行記録を読める", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      for (const id of [9,13]) {
        Object.assign(s.tasks.find(t => t.id === id)!, {
          status: "done", result: "集計済み", updatedAt: at, observedChecks: [], brief: null,
        });
      }
    });
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map(row =>
      [9,13].includes(row.taskId) ? { ...row, decisions: Number(row.taskId === 13), checkRecoveries: 1 } : row);
    client.getTaskEvents = async taskId => [{ id: 4, taskId, kind: "check_recovered", at, text: "pytest · 正常終了" }];
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    await user.click(await panel.findByText("検証・追加対応の内訳と集計条件"));
    await user.click(await panel.findByRole("button", { name: "検証コマンドの失敗あり 2件" }));
    expect(panel.getByRole("button", { name: /#13 .*失敗後に正常終了/ })).toBeVisible();
    await user.click(panel.getByRole("button", { name: "うち再検証後に追加対応なしで完了 1件" }));
    expect(panel.queryByText(/#13 /)).toBeNull();
    await user.click(panel.getByRole("button", { name: /#9 .*失敗後に正常終了 1回/ }));
    await openChecks(user);
    const summary = await screen.findByText("検証失敗後の正常終了 · 直近1件");
    await user.click(summary);
    expect(within(summary.closest("details")!).getByText(/pytest · 正常終了/)).toBeVisible();
  });

  it("実行役が過去の回答を確認して続行した仕事を絞り込んで開ける", async () => {
    const { user, client } = await setup();
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map(row =>
      row.taskId === 9 ? { ...row, replies: 1, answerContinuations: 2 } : row);
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    await user.click(await panel.findByText("検証・追加対応の内訳と集計条件"));
    await user.click(await panel.findByRole("button", { name: /^過去の回答を確認して続行 2回/ }));
    expect(panel.getByText("回答を確認して続行 1件")).toBeVisible();
    expect(panel.getByText(/追加対応 1回/)).toBeVisible();
    expect(panel.queryByText(/#12 PR/)).toBeNull();
    await user.click(panel.getByRole("button", { name: /#9 依存ライブラリ/ }));
    expect(screen.getByRole("dialog", { name: /#9 依存ライブラリ/ })).toBeVisible();
  });

  it("何度も判断を求められた仕事を実績から絞り込める", async () => {
    const { user, client } = await setup();
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map(row =>
      row.taskId === 9 ? { ...row, replies: 3, repeatedQuestions: 2 } : row);
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    await user.click(await panel.findByText("検証・追加対応の内訳と集計条件"));
    const filter = await panel.findByRole("button", { name: /^同じ質問への再回答 2回/ });
    expect(panel.getByText(/追加対応 3回/)).toBeInTheDocument();
    await user.click(filter);
    expect(panel.getByText("再回答・再申請あり 1件")).toBeVisible();
    expect(panel.getByRole("button", { name: /#9 依存ライブラリ/ })).toHaveTextContent("うち同じ質問への再回答 2回");
    expect(panel.queryByText(/#12 PR/)).toBeNull();
    await user.click(filter);
    expect(panel.getByText(/#12 PR/)).toBeVisible();
  });

  it("実績で自動許可と人による許可の解除を分ける", async () => {
    const { user, client } = await setup();
    const original = client.getTaskEffort;
    client.getTaskEffort = async () => (await original()).map((row) =>
      row.taskId === 9 ? { ...row, decisions: 1, repeatReads: 3, revokedReads: 1 } : row);
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const dialog = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    expect(await dialog.findByText(/追加対応 2回/)).toBeVisible();
    await user.click(await dialog.findByText("検証・追加対応の内訳と集計条件"));
    expect(dialog.getByText("再読み込みの自動許可 3回 · 許可の解除 1回")).toBeVisible();
    expect(dialog.getByRole("button", { name: /#9 依存ライブラリ/ })).toHaveTextContent("再読み込みの自動許可 3回");
  });

  it("実績の取得失敗を空の実績と区別し再集計できる", async () => {
    const { client, user } = await setup();
    vi.spyOn(client, "getTaskEffort").mockRejectedValueOnce(new Error("読み込み失敗")).mockResolvedValue([]);
    await user.click(screen.getByRole("button", { name: /^仕事の実績を開く/ }));
    const panel = within(screen.getByRole("dialog", { name: "仕事の実績" }));
    expect(await panel.findByRole("alert")).toHaveTextContent("読み込み失敗");
    await user.click(panel.getByRole("button", { name: "実績を再集計" }));
    expect(await panel.findByText("該当する仕事はありません。")).toBeInTheDocument();
    await user.click(panel.getByRole("button", { name: "実績を閉じる" }));
    expect(screen.queryByRole("dialog", { name: "仕事の実績" })).toBeNull();
  });

  it("設定に業務の説明と自走方針の欄は無く、オートメーションの説明と「設定する」ボタンがある。Esc で閉じる", async () => {
    const { user } = await setup();
    const gear = screen.getByRole("button", { name: "設定" });
    expect(gear).toHaveAttribute("title", "設定（AI エージェント・オートメーション）");
    await user.click(gear);
    const dialog = screen.getByRole("dialog", { name: "設定" });
    expect(within(dialog).queryByRole("textbox")).not.toBeInTheDocument();
    const section = within(dialog).getByRole("region", { name: "仕事の進め方" });
    expect(within(section).getByRole("heading", { name: "仕事の進め方" })).toBeInTheDocument();
    expect(within(section).getByText("業務の説明、自走方針、オートメーション、開発の段階を変更できます。")).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: "設定する" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "設定" })).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: /^要対応/ })).toBeInTheDocument();
  });
});

describe("ボード", () => {
  const card = (id: number) => screen.getByRole("button", { name: new RegExp(`^#${id} `) });

  it("本人の仕事を完了にしても選択した1件だけを完了欄に残し、閉じると同じ行へ戻る", async () => {
    const { user } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    await user.click(card(17));
    await user.click(screen.getByRole("button", { name: "完了にする" }));
    expect(card(17)).toHaveAttribute("aria-current", "true");
    expect(card(17).closest(".bcol-done")).not.toBeNull();
    expect(document.querySelectorAll(".bcol-done [data-ticket]")).toHaveLength(1);
    expect(document.querySelector(".drawer-title")).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(card(17)).toHaveFocus();
    expect(document.querySelectorAll(".bcol-done [data-ticket]")).toHaveLength(1);
    await user.keyboard("{Enter}");
    expect(screen.getByRole("dialog", { name: /^#17 / })).toBeVisible();
    expect(screen.queryByRole("button", { name: "完了にする" })).toBeNull();
  });

  it("新たな完了で選択した仕事が4件目になっても、3件の表示を保ち選択元へ戻れる", async () => {
    const { user, client } = await setup(s => {
      s.approvals = [];
      const done = s.tasks.find(t => t.id === 8)!;
      s.tasks = [1, 2, 3, 4, 5].map(n => ({
        ...done, id: 100 + n, title: `店舗${n}の在庫確認`, updatedAt: new Date(Date.now() - n * 60_000).toISOString(),
      }));
    });
    const ids = () => [...document.querySelectorAll<HTMLElement>(".bcol-done [data-ticket]")].map(el => el.dataset.ticket);
    expect(ids()).toEqual(["101", "102", "103"]);
    await user.click(card(103));
    expect(ids()).toEqual(["101", "102", "103"]);
    const { tasks } = await client.getSnapshot();
    tasks.push({ ...tasks[0], id: 106, title: "全店の在庫確認", updatedAt: new Date().toISOString() });
    act(() => client.emit("tasks-changed", tasks));
    expect(ids()).toEqual(["106", "101", "103"]);
    expect(card(103)).toHaveAttribute("aria-current", "true");
    await user.keyboard("{Escape}");
    expect(card(103)).toHaveFocus();
    await user.click(screen.getByRole("button", { name: "残り3件を表示" }));
    await user.click(card(105));
    await user.keyboard("{Escape}");
    expect(ids()).toHaveLength(6);
    expect(card(105)).toHaveFocus();
  });

  it("更新をすべて確認して完了の行が通常の一覧に戻った場合も同じ仕事に復帰する", async () => {
    const { user } = await setup(s => {
      const done = s.tasks.find(t => t.id === 8)!;
      done.statusDigest = { previous: "running", through: 8, count: 1 };
      done.statusChanges = [{ at: done.updatedAt, previous: "running", current: "done", reason: done.result }];
    });
    await user.click(screen.getByText("更新のある仕事 1件"));
    await user.click(card(8));
    await user.click(screen.getByText("変更通知 1件を既読にする"));
    expect(card(8)).toHaveAttribute("aria-current", "true");
    expect(card(8).closest(".bcol-done")).not.toBeNull();
    await user.keyboard("{Escape}");
    expect(card(8)).toHaveFocus();
  });

  it("既読で絞り込みの対象から外れた場合は、別の仕事に移らず更新一覧の見出しへ戻る", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      s.tasks.find(t => t.id === 13)!.unreadReplies = { firstId: 2, lastId: 2, count: 1, preview: "集計済み" };
      s.tasks.find(t => t.id === 8)!.checkDigest = { at, through: 12, label: "在庫照合", failures: 0, recoveries: 1, recovered: true };
    });
    client.getTaskEvents = async taskId => [{ id: 2, taskId, at, kind: "worker_reply", text: "集計済み" }];
    await user.click(screen.getByText("更新のある仕事 2件"));
    await user.selectOptions(screen.getByRole("combobox", { name: "表示する仕事" }), "unread");
    await user.click(card(13));
    await user.click(await screen.findByRole("button", { name: "返答 1件を既読にする" }));
    expect(screen.getByText("該当する更新はありません")).toBeVisible();
    expect(document.querySelector(".drawer-title")).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.getByText("すべての仕事に戻る").closest("summary")).toHaveFocus();
    expect(screen.getByRole("combobox", { name: "表示する仕事" })).toHaveValue("unread");
  });

  it("同じ仕事の送信状況・返答・変更を一行にまとめ、ボードで確認して実行役へ追加指示できる", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      Object.assign(task, {
        status: "running", sessionId: "opencode:orders", missedInstructions: [3],
        unreadReplies: { firstId: 2, lastId: 2, count: 1, preview: "書籍は3件" },
        statusDigest: { previous: "todo", count: 1, through: 10 },
        statusChanges: [{ previous: "todo", current: "running", at, reason: "集計開始" }],
      });
    });
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, kind: "instruction", text: "書籍は何件？", at, replyEventId: 2 },
      { id: 2, taskId, kind: "worker_reply", text: "書籍は3件です", at },
      { id: 3, taskId, kind: "missed_instruction", text: "別の未送信", at },
    ];
    const summary = screen.getByText("更新のある仕事 1件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    const ticket = list.getByRole("button", { name: /^#13 / });
    expect(ticket).toHaveTextContent("集計開始");
    expect(ticket).toHaveTextContent("未送信 1件");
    expect(ticket).toHaveTextContent("書籍は3件");
    expect(list.queryByText("書籍は何件？")).toBeNull();
    await user.click(ticket);
    expect(ticket).toHaveAttribute("aria-current", "true");
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(await panel.findByText("書籍は何件？")).toBeVisible();
    expect(panel.getByText("書籍は3件です")).toBeVisible();
    const detail = within(screen.getByRole("dialog", { name: /^#13 / }));
    const delivery = detail.getByRole("region", { name: "指示の送信を確認" });
    expect(within(delivery).getByText("別の未送信")).toBeVisible();
    expect(delivery.compareDocumentPosition(panel.getByText("書籍は3件です")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(detail.getAllByText("別の未送信")).toHaveLength(1);
    await user.type(panel.getByRole("textbox", { name: "担当へのメッセージ" }), "雑誌も確認");
    await user.click(panel.getByText("追加指示を送る"));
    expect(callsOf(client,"messageTask")).toEqual([[13,"雑誌も確認","running"]]);
    expect(callsOf(client,"readReplies")).toHaveLength(0);
    await user.click(panel.getByText("返答 1件を既読にする"));
    expect(callsOf(client,"readReplies")).toEqual([[13,2]]);
    expect(list.getByText("指示の送信を確認 1件")).toBeVisible();
    expect(list.queryByRole("textbox")).toBeNull();
    expect(list.getByText(/新着 → 実行中/)).toBeVisible();
    expect(screen.getByRole("dialog", { name: /#13/ })).toBeVisible();
  });

  it("状態変更の行から詳細の検証記録と報告を比較し、下書きから担当に直接確認できる", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status: "running", executor: "background", sessionId: "opencode:books",
        statusDigest: { previous: "todo", count: 1, through: 10 },
        statusChanges: [{ previous: "todo", current: "running", at, reason: "集計開始" }],
        observedChecks: [{ label: "pytest", at, checkId: "latest", failed: true, recovered: false, exitCode: 1 }],
        brief: { reportedAt: at, evidence: null, nextStep: null, choices: [], verification: [
          { method: "在庫", outcome: "passed", observation: "3冊一致", checkId: "previous" },
        ] },
      });
    });
    client.getTaskEvents = vi.fn().mockRejectedValueOnce(new Error("一時的なエラー")).mockResolvedValue([]);
    const summary = screen.getByText("更新のある仕事 1件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    expect(list.getByText("実行失敗 · pytest")).toBeVisible();
    expect(client.getTaskEvents).not.toHaveBeenCalled();
    await user.click(list.getByRole("button", { name: /^#13 / }));
    const panel = within(screen.getByRole("dialog"));
    await openChecks(user);
    expect(panel.getByText("終了コード 1")).toBeVisible();
    expect(panel.getByText("当時は成功・現在未確認 · 在庫")).toBeVisible();
    expect(await panel.findByRole("alert")).toHaveTextContent("一時的なエラー");
    await user.click(panel.getByText("再読み込み"));
    await waitFor(() => expect(panel.queryByRole("alert")).toBeNull());
    await user.click(panel.getByText("検証状況を尋ねる文を下書きに入れる"));
    const box = await panel.findByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    expect((box as HTMLTextAreaElement).value).toContain("実行失敗 · pytest");
    expect(panel.queryByText("検証状況を尋ねる文を下書きに入れる")).toBeNull();
    expect(callsOf(client,"messageTask")).toHaveLength(0);
    await user.keyboard("{Escape}");
    await user.click(list.getByRole("button", { name: /^#13 / }));
    await user.click(await screen.findByText("追加指示を送る"));
    expect(callsOf(client,"messageTask")).toEqual([[13, expect.stringContaining("実行失敗 · pytest"), "running"]]);
    expect(callsOf(client,"acknowledgeChanges")).toHaveLength(0);
    expect(list.queryByRole("textbox")).toBeNull();
  });

  it("ボードで既読にした後も送信待ちの指示を読み、その場で取り消せる", async () => {
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      Object.assign(task, { status: "running", executor: "background", sessionId: "opencode:shop",
        unreadReplies: { firstId: 2, lastId: 2, count: 1, preview: "集計済み" } });
    });
    const original = client.getTaskEvents;
    client.getTaskEvents = async taskId => [
      { id: 2, taskId, kind: "worker_reply", text: "集計済み", at: new Date().toISOString() },
      ...(await original(taskId)).filter(e => e.kind === "pending_instruction"),
    ];
    expect(card(13)).toHaveTextContent("集計済み");
    await user.click(card(13));
    expect(screen.queryByText("すべての仕事に戻る")).toBeNull();
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    await user.type(await panel.findByRole("textbox"), "倉庫別に確認");
    await user.click(panel.getByText("追加指示を送る"));
    expect(await panel.findByText("倉庫別に確認")).toBeVisible();
    await user.click(panel.getByText("返答 1件を既読にする"));
    expect(within(card(13)).getByText("送信待ち 1件")).toBeVisible();
    expect(screen.getAllByRole("textbox", {name:"担当へのメッセージ"})).toHaveLength(1);
    await user.click(await panel.findByText("取り消す"));
    expect(callsOf(client, "withdrawInstruction")).toEqual([[13,4]]);
    expect(screen.queryByText("更新のある仕事 1件")).toBeNull();
  });

  it("詳細を開き直しても指示の編集を保持し、送信待ちの順番と別の下書きを守る", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, { status: "running", executor: "background" });
    });
    await act(async () => { await client.messageTask(13,"注文を確認",(await client.getSnapshot()).tasks.find(t => t.id === 13)!,null); });
    expect(screen.queryByText(/更新のある仕事/)).toBeNull();
    await user.click(card(13));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    await user.type(await panel.findByRole("textbox", { name: "担当へのメッセージ" }), "下書き");
    await user.click(panel.getByRole("button", { name: "編集" }));
    const editor = panel.getByRole("textbox", { name: "編集する指示" });
    await user.clear(editor);
    await user.type(editor, "書籍の注文を確認");
    await user.keyboard("{Escape}");
    await user.click(card(13));
    const drawer = within(screen.getByRole("dialog", { name: /#13/ }));
    expect(await drawer.findByRole("textbox", { name: "編集する指示" })).toHaveValue("書籍の注文を確認");
    const save = drawer.getByRole("button", { name: "指示を更新" });
    await waitFor(() => expect(save).toBeEnabled());
    await user.click(save);
    expect(callsOf(client,"editInstruction")).toEqual([[13,4,0,"pending_instruction","書籍の注文を確認"]]);
    expect(callsOf(client,"messageTask")).toHaveLength(1);
    expect(drawer.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("下書き");
    await user.click(drawer.getByRole("button", { name: "取り消す" }));
    expect(callsOf(client,"withdrawInstruction")).toEqual([[13,4,1]]);
  });

  it("編集中に送信が始まっても訂正文を失わず、上書きしない", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, { status: "running", executor: "background" });
    });
    await act(async () => { await client.messageTask(13,"注文を確認",(await client.getSnapshot()).tasks.find(t => t.id === 13)!,null); });
    expect(screen.queryByText(/更新のある仕事/)).toBeNull();
    await user.click(card(13));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    await user.click(await panel.findByRole("button", { name: "編集" }));
    await user.type(panel.getByRole("textbox", { name: "編集する指示" }), "、雑誌は除外");
    const { tasks } = await client.getSnapshot();
    tasks.find(t => t.id === 13)!.instructionQueue = [{ id:4,kind:"steering_instruction" }];
    act(() => client.emit("tasks-changed",tasks));
    expect(panel.getByRole("button", { name: "指示を更新" })).toBeDisabled();
    expect(panel.getByRole("textbox", { name: "編集する指示" })).toHaveValue("注文を確認、雑誌は除外");
    expect(callsOf(client,"editInstruction")).toHaveLength(0);
  });

  it("再開を止めずに指示だけ取り消せるが、起動処理が始まった指示は取り消せない", async () => {
    const { client, user } = await setup(s => {
      const task = s.tasks.find(t => t.id === 15)!;
      Object.assign(task, { queued: true, retryAt: new Date().toISOString(),
        instructionQueue: [{ id: 7, kind: "retry_instruction" }, { id: 8, kind: "retry_instruction" }] });
    });
    const at = new Date().toISOString();
    const { tasks } = await client.getSnapshot();
    const task = tasks.find(t => t.id === 15)!;
    client.getTaskEvents = async taskId => task.instructionQueue!.map(({id,kind}) =>
      ({ taskId, id, kind, text: id === 7 ? "注文も確認" : "棚卸も確認", at }));
    client.withdrawInstruction = async (taskId,eventId) => {
      expect([taskId,eventId]).toEqual([15,7]);
      task.instructionQueue = [{ id: 8, kind: "launching_instruction" }];
      client.emit("tasks-changed", structuredClone(tasks));
    };
    expect(screen.queryByText(/更新のある仕事/)).toBeNull();
    await user.click(card(15));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(await panel.findByText("注文も確認")).toBeVisible();
    await user.click(panel.getAllByText("再開時の送信を取り消す")[0]);
    expect(await panel.findByText("再開処理中 · 取り消し不可")).toBeVisible();
    expect(panel.queryByText("注文も確認")).toBeNull();
    expect(panel.getByText("棚卸も確認")).toBeVisible();
    expect(panel.queryByText("再開時の送信を取り消す")).toBeNull();
    expect(callsOf(client,"stopTask")).toHaveLength(0);
  });

  it("送信中から返答待ちへ変わるとボードの本文も更新し、取り消しは表示しない", async () => {
    const { client, user } = await setup(s => {
      const t = s.tasks.find(t => t.id === 13)!;
      Object.assign(t, { status: "running", executor: "background", sessionId: "opencode:shop",
        instructionQueue: [{ id: 8, kind: "steering_instruction" }] });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [{ id: 8, taskId, at, kind: "steering_instruction", text: "個数は？" }];
    expect(screen.queryByText(/更新のある仕事/)).toBeNull();
    await user.click(card(13));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(await panel.findByText("OpenCode に送信中")).toBeVisible();
    expect(panel.queryByText("取り消す")).toBeNull();
    client.getTaskEvents = async taskId => [{ id: 8, taskId, at, kind: "instruction", awaitingReply: true, text: "個数は？" }];
    const { tasks } = await client.getSnapshot();
    Object.assign(tasks.find(t => t.id === 13)!, { instructionQueue: [], awaitingReplies: 1 });
    act(() => client.emit("tasks-changed", tasks));
    expect(await panel.findByText("自分 · 送信済み・返答待ち")).toBeVisible();
    expect(panel.getByText("個数は？")).toBeVisible();
    expect(within(card(13)).queryByText("取り消す")).toBeNull();
  });

  it("途中経過を開いたまま更新し、最終回答までは結果待ちのままにする", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        awaitingReplies: 2, pendingProgress: { 8: 10 },
        workerSteps: [{ text: "棚卸し", status: "inProgress" }],
        stepMessages: [{ index: 0, id: 8, kind: "instruction", replyEventId: null }],
      });
    });
    const at = new Date().toISOString();
    let progress = { id: 10, text: "倉庫を確認します", at };
    client.getTaskEvents = async taskId => [
      { id: 8, taskId, at, kind: "instruction", awaitingReply: true, text: "在庫は？", replyProgress: progress },
      { id: 9, taskId, at, kind: "instruction", awaitingReply: true, text: "入荷日は？" },
    ];
    expect(within(card(13)).getByText("結果待ち 1件")).toBeVisible();
    expect(within(card(13)).getByText("返答待ち 1件")).toBeVisible();
    expect(screen.queryByText(/更新のある仕事/)).toBeNull();
    await user.click(card(13));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    const thread = within(await panel.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("倉庫を確認します")).toBeVisible();
    expect(thread.getByText("自分 · 結果待ち")).toBeVisible();
    expect(panel.queryByText(/既読にする/)).toBeNull();
    progress = { id: 11, text: "倉庫で照合中", at };
    const { tasks } = await client.getSnapshot();
    tasks.find(t => t.id === 13)!.pendingProgress = { 8: 11 };
    act(() => client.emit("tasks-changed", tasks));
    expect(await thread.findByText("倉庫で照合中")).toBeVisible();
    expect(thread.queryByText("倉庫を確認します")).toBeNull();
    await user.click(within(screen.getByRole("dialog")).getByText("結果待ち · 棚卸し"));
    const drawer = within(screen.getByRole("dialog"));
    await user.click(drawer.getByRole("button", { name: "結果待ち" }));
    expect(thread.getByText("在庫は？").parentElement).toHaveFocus();
    expect(drawer.getByText("倉庫で照合中")).toBeVisible();
    expect(callsOf(client, "readReplies")).toHaveLength(0);
  });

  it("ボードで返答が増えたら再表示を待ち、本文が揃わないうちは既読にしない", async () => {
    let tasks: Snapshot["tasks"] = [];
    const { user, client } = await setup(s => {
      const t = s.tasks.find(t => t.id === 13)!;
      t.unreadReplies = { firstId: 8, lastId: 8, count: 1, preview: "在庫あり" };
      tasks = structuredClone(s.tasks);
    });
    client.getTaskEvents = async taskId => [
      { id: 8, taskId, kind: "worker_reply", text: "在庫あり", at: new Date().toISOString() },
    ];
    await user.click(card(13));
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(await panel.findByText("返答 1件を既読にする")).toBeVisible();
    tasks.find(t => t.id === 13)!.unreadReplies = { firstId: 8, lastId: 11, count: 2, preview: "注文も確認" };
    act(() => client.emit("tasks-changed", tasks));
    expect(panel.queryByText(/既読にする/)).toBeNull();
    expect(card(13)).toHaveTextContent("注文も確認");
    expect(await screen.findByRole("alert")).toHaveTextContent("返答が更新されました");
    expect(panel.queryByText(/既読にする/)).toBeNull();
    expect(callsOf(client,"readReplies")).toHaveLength(0);
  });

  it("状態変更のない連続失敗を一覧に載せ、開いた後の正常終了を確認対象から外す", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      task.checkDigest = { at, through: 17, label: "pytest", failures: 1, recoveries: 0, recovered: false };
      task.observedChecks = [{ at, label: "pytest", failed: true, failureCount: 3, recovered: false, exitCode: 1 }];
    });
    const summary = screen.getByText("検証に変化 1件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    expect(list.getByText(/pytest · 連続失敗を検出/)).toBeVisible();
    expect(list.getByText(/pytest · 連続失敗を検出 · 同条件で3回失敗/)).toBeVisible();
    expect(list.getByText("変更通知 1件を既読にする")).toBeEnabled();
    const { tasks } = await client.getSnapshot();
    const task = tasks.find(t => t.id === 13)!;
    task.checkDigest = { ...task.checkDigest!, through: 19, recovered: true, recoveries: 1 };
    task.observedChecks = [{ at, label: "pytest", failed: false, failureCount: 3, recovered: true, exitCode: 0 }];
    act(() => client.emit("tasks-changed", tasks));
    expect(list.getByText(/pytest · 連続失敗後に正常終了/)).toBeVisible();
    expect(list.getByText("変更通知 0件を既読にする")).toBeDisabled();
    await user.click(list.getByText("新しい変更 1件も含める"));
    await user.click(list.getByText("変更通知 1件を既読にする"));
    expect(callsOf(client, "acknowledgeChanges")).toEqual([[[], [19]]]);
  });

  it("状態と検証の更新は一行にまとめ、両方を確認しても返答は残す", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      task.statusDigest = { previous: "todo", through: 8, count: 1 };
      task.statusChanges = [{ at, previous: "todo", current: task.status, reason: "在庫調査" }];
      task.checkDigest = { at, through: 52, label: "pytest", failures: 0, recoveries: 1, recovered: true };
      task.unreadReplies = { firstId: 53, lastId: 53, count: 1, preview: "在庫確認" };
    });
    await user.click(screen.getByText("更新のある仕事 1件"));
    await user.click(screen.getByText("変更通知 1件を既読にする"));
    expect(callsOf(client, "acknowledgeChanges")).toEqual([[[8], [52]]]);
    expect(screen.queryByText("検証に変化 1件")).toBeNull();
    expect(screen.queryByText("状態が変わった仕事 1件")).toBeNull();
    const summary = within(screen.getByText("更新のある仕事 1件").closest("summary")!);
    expect(summary.getByText("未読の返答 1件")).toBeVisible();
    expect(callsOf(client, "readReplies")).toHaveLength(0);
  });

  it("回答欄は左端の要対応に一つだけ置き、別タブや更新欄に重複させない", async () => {
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 9)!;
      task.statusDigest = { previous: "running", through: 32, count: 1 };
      task.statusChanges = [{ previous: "running", current: "needs_you", at: task.updatedAt, reason: "回答待ち" }];
      task.unreadReplies = { firstId: 12, lastId: 12, count: 1, preview: "調査しました" };
    });
    expect(screen.queryByRole("button", { name: /^判断待ち/ })).toBeNull();
    const lane = within(screen.getByRole("region", { name: "要対応 2件" }));
    expect(lane.getByRole("button", { name: /^#9 / })).toHaveTextContent("回答する");
    const summary = screen.getByText("更新のある仕事 1件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    expect(screen.queryByRole("region", { name: "要対応 2件" })).toBeNull();
    const ticket = screen.getByRole("button", { name: /^#9 / });
    expect(ticket).toHaveTextContent((await client.getSnapshot()).tasks.find(t => t.id === 9)!.needs!);
    expect(list.queryByText("根拠を見て回答")).toBeNull();
    await user.click(ticket);
    const panel = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(panel.getByLabelText("実行役の報告")).toHaveTextContent("返品のテストが2件失敗");
    await user.click(panel.getByRole("button", { name: /今回は小規模な更新のみ/ }));
    expect(screen.getAllByRole("textbox", { name: "担当へのメッセージ" })).toHaveLength(1);
    expect(list.queryByRole("textbox")).toBeNull();
    await user.click(panel.getByText("回答して再開"));
    expect(callsOf(client,"readReplies")).toHaveLength(0);
    expect(callsOf(client,"acknowledgeChanges")).toHaveLength(0);
  });

  it("更新をブロックに絞り、非表示の仕事や検証を確認済みにしない", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      s.settings.autopilot = true;
      s.settings.onboardingDone = true;
      const base = s.tasks.find(t => t.id === 13)!;
      for (const id of [81, 82, 83, 84]) {
        const status = id === 82 ? "blocked" : id === 84 ? "done" : "needs_you";
        s.tasks.push({ ...base, id, title: "書籍の照合 " + id, status, queued: id === 83,
          blocker: id === 82 ? "入荷待ち" : null, needs: id === 81 ? "どの店舗を対象にしますか" : null,
          statusDigest: { previous: "todo", count: 1, through: id },
          statusChanges: [{ previous: "todo", current: status, at, reason: "照合を開始" }],
          checkDigest: id === 84 ? { through: 96, at, label: "pytest", failures: 1, recoveries: 1, recovered: true } : undefined,
          unreadReplies: id === 84 ? { firstId: 6, lastId: 6, count: 1, preview: "照合済み" } : undefined,
        });
      }
    });
    const summary = screen.getByText("更新のある仕事 4件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    expect(list.queryByRole("option", { name: /判断・承認待ち/ })).toBeNull();
    const filter = list.getByRole("combobox", { name: "表示する仕事" });
    await user.selectOptions(filter, "blocked");
    expect(list.getByText("4件中 1件を表示")).toBeVisible();
    expect(list.getByText(/#82 /)).toBeVisible();
    expect(list.queryByText(/#81 |#83 |#84 /)).toBeNull();
    await user.click(list.getByText("変更通知 1件を既読にする"));
    expect(callsOf(client,"acknowledgeChanges")).toEqual([[[82]]]);
    expect(list.getByText("該当する更新はありません")).toBeVisible();
    expect(list.queryByText(/変更通知 .*件を既読にする/)).toBeNull();
    await user.selectOptions(filter, "checks");
    expect(list.getByText(/#84 /)).toBeVisible();
    expect(list.getByText("3件中 1件を表示")).toBeVisible();
    await user.selectOptions(filter, "all");
    expect(list.queryByText(/#82 /)).toBeNull();
    expect(callsOf(client,"readReplies")).toHaveLength(0);
  });

  it("状態が変わった仕事を更新一覧から確認し、展開後の更新と返答は残す", async () => {
    let tasks: Snapshot["tasks"] = [];
    const { user, client } = await setup(s => {
      for (const id of [9, 13]) {
        const t = s.tasks.find(t => t.id === id)!;
        t.status = id === 9 ? "needs_you" : "done";
        t.statusDigest = { previous: id === 9 ? "needs_you" : "todo", count: 2, through: id };
        t.statusChanges = [{ at: new Date().toISOString(), previous: "running", current: t.status,
          reason: id === 9 ? "注文範囲の確認" : "在庫を集計" }];
        if (id === 13) t.unreadReplies = { firstId: 2, lastId: 2, count: 1, preview: "回答あり" };
      }
      tasks = structuredClone(s.tasks);
    });
    const summary = screen.getByText("更新のある仕事 2件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    const first = list.getAllByRole("button")[0];
    expect(first).toHaveTextContent("要対応に戻る · 状態変更2回");
    expect(first).toHaveTextContent("注文範囲の確認");
    expect(list.getByText(/新着 → 完了/)).toBeVisible();
    await user.click(first);
    await user.click(within(screen.getByRole("dialog", { name: /#9/ })).getByRole("button", { name: "詳細を閉じる" }));
    await list.findByText("変更通知 2件を既読にする");
    tasks.find(t => t.id === 9)!.statusDigest = { previous: "needs_you", through: 14, count: 4 };
    act(() => client.emit("tasks-changed", tasks));
    expect(list.getByText(/新着の変更 · #9/)).toBeVisible();
    expect(list.getByText("新しい変更 1件も含める")).toBeVisible();
    await user.click(list.getByText("変更通知 1件を既読にする"));
    expect(callsOf(client, "acknowledgeChanges")).toEqual([[[13]]]);
    expect(screen.getByText("更新のある仕事 2件")).toBeVisible();
    expect(screen.getByText("未読の返答 1件")).toBeVisible();
  });

  it("同じ起動原因をまとめ、設定と個別の停止へ移動でき、復旧したら一覧から消える", async () => {
    const { user, client } = await setup(s => {
      s.settings.autopilot = true;
      s.engine.workerWaits = {};
      s.engine.startupWaits = {};
      for (const id of [15, 16]) {
        const t = s.tasks.find(t => t.id === id)!;
        Object.assign(t, { queued: true, executor: "background", plan: [] });
        s.engine.workerWaits[id] = "起動待ち · 基本手順が見つかりません";
        s.engine.startupWaits[id] = { cause: "pstack", updatedAt: t.updatedAt };
      }
    });
    await user.click(screen.getByText("起動待ち 2件", { selector: "strong" }));
    const group = within(screen.getByRole("region", { name: "pstackで起動待ち 2件" }));
    expect(group.getAllByRole("button")).toHaveLength(2);
    expect(group.getByText("基本手順が見つかりません")).toBeVisible();
    await user.click(group.getByRole("button", { name: /^#15 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#15/ }));
    await user.click(screen.getByLabelText("チケットの操作"));
    expect(drawer.getByRole("button", { name: "自動再開を停止" })).toBeVisible();
    await user.click(drawer.getByRole("button", { name: "詳細を閉じる" }));
    await user.click(screen.getByRole("button", { name: "実行役と pstack の設定を開く" }));
    expect(screen.getByRole("dialog", { name: "設定" })).toBeVisible();
    await user.keyboard("{Escape}");
    expect(callsOf(client, "updateSettings")).toEqual([]);
    expect(callsOf(client, "stopTask")).toEqual([]);
    expect(screen.getByText("起動待ち 2件", { selector: "strong" })).toBeVisible();
    const { engine } = await client.getSnapshot();
    act(() => client.emit("engine-changed", { ...engine, startupWaits: {}, workerWaits: { 15: "同時実行の上限 · 2 件が実行中" } }));
    expect(screen.queryByText(/復旧後に自動で再開/)).toBeNull();
  });

  it.each([
    "計画役が決めずに終わりました。",
    "オートメーションの図に、段階を決める計画役（道具 plan_task を持つ AI エージェント）がありません。",
  ])("計画役に回答できない場合は段階の選択へ進む · %s", async reason => {
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 9)!, {
        needs: "踏む段階が決まっていません: " + reason + "詳細パネルで段階を選んでください。",
        plan: null, sessionId: null, phase: null, brief: null,
      });
    });
    expect(card(9)).toHaveTextContent("段階を決める");
    expect(card(9)).not.toHaveTextContent("回答する");
    await user.click(card(9));
    const drawer = within(screen.getByRole("dialog", { name: /^#9 / }));
    expect(drawer.queryByRole("textbox")).toBeNull();
    await user.click(drawer.getByRole("button", { name: "段階を決める" }));
    await user.click(drawer.getByRole("button", { name: "段階なしで保存" }));
    expect(callsOf(client, "setTaskPlan")).toEqual([[9, []]]);
    expect(callsOf(client, "messageTask")).toEqual([]);
    expect(screen.getByRole("region", { name: /^新着 / })).toContainElement(card(9));
  });

  it("計画役からの質問にはその場で回答できる", async () => {
    const { user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 9)!, {
        needs: "踏む段階が決まっていません: デザインを含めますか？\n\nアシスタントに答えを伝えると、計画役がそれを読んで段階を決めます。",
        plan: null, sessionId: null, phase: null, brief: null,
      });
    });
    expect(card(9)).toHaveTextContent("デザインを含めますか？");
    expect(card(9)).not.toHaveTextContent("アシスタントに答え");
    await user.click(card(9));
    const drawer = within(screen.getByRole("dialog", { name: /^#9 / }));
    expect(drawer.getByRole("button", { name: "計画役に回答" })).toBeDisabled();
    expect(drawer.getByRole("textbox", { name: "担当へのメッセージ" })).toBeVisible();
  });

  it("新着で自動実行がオンでも、予約前は順番待ちと表示しない", async () => {
    const { user } = await setup(s => { s.settings.autopilot = true; });
    expect(card(16)).toHaveTextContent("実行予約なし");
    await user.click(card(16));
    const drawer = within(screen.getByRole("dialog", { name: /#16/ }));
    expect(drawer.getByText("実行予約なし")).toBeVisible();
    expect(drawer.getByText(/入荷通知を受け取る方法/)).toBeVisible();
    expect(drawer.getByRole("button", { name: "本文のまま開始" })).toBeEnabled();
    expect(drawer.queryByText(/順番待ち|着手待ち|作業に着手/)).toBeNull();
  });

  it("実行枠が足りない理由をカードと詳細の両方に出す", async () => {
    const reason = "同時実行の上限 · 2 件が実行中";
    const { user } = await setup((s) => {
      s.settings.autopilot = true;
      s.engine.workerWaits = { 16: reason };
      Object.assign(s.tasks.find((t) => t.id === 16)!, { queued: true, plan: [] });
    });
    expect(within(card(16)).getByText(reason)).toBeInTheDocument();
    await user.click(card(16));
    const drawer = within(screen.getByRole("dialog", { name: /#16/ }));
    expect(drawer.getByText(reason)).toBeInTheDocument();
    expect(drawer.queryByRole("textbox")).toBeNull();
    await user.click(drawer.getByRole("button", { name: "順番を待たずに開始する" }));
    expect(drawer.getByRole("button", { name: "本文のまま開始" })).toBeEnabled();
  });

  it("自動実行オフでは予約済みでも回答でき、以前の待ち理由は別の質問に残らない", async () => {
    const { user, client } = await setup((s) => {
      s.approvals = [];
      s.settings.autopilot = false;
      s.tasks.find((t) => t.id === 9)!.queued = true;
      s.engine.workerWaits = { 9: "前の待機理由" };
    });
    expect(within(card(9)).getByText("実行待ち · 自動実行オフ")).toBeInTheDocument();
    expect(within(screen.getByRole("region", { name: "要対応 1件" })).getByText("対応内容")).toBeInTheDocument();
    const s = await client.getSnapshot();
    act(() => client.emit("tasks-changed", s.tasks.map((t) => t.id === 9 ? { ...t, queued: false } : t)));
    expect(within(card(9)).queryByText("前の待機理由")).toBeNull();
    await user.click(card(9));
    expect(screen.getByRole("button", { name: "回答して再開" })).toBeInTheDocument();
  });

  it("推進役が判断中の質問は分けて表示し、質問が変わったらすぐ要対応へ戻す", async () => {
    const { user, client } = await setup((s) => {
      s.approvals = [];
      const t = s.tasks.find((t) => t.id === 9)!;
      s.engine.agents = { pusher: "推進役" };
      s.engine.assessing = { pusher: { 9: t.updatedAt } };
    });
    const handled = within(screen.getByRole("region", { name: "Belph が対応中 1件" }));
    expect(handled.getByText("推進役が次の手を検討中")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
    await user.click(card(9));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(drawer.queryByRole("textbox")).toBeNull();
    expect(drawer.queryByRole("button", { name: "自分で回答して再開" })).toBeNull();
    await user.click(drawer.getByRole("button", { name: "自分で回答する" }));
    expect(callsOf(client, "messageTask")).toEqual([]);
    expect(drawer.getByRole("button", { name: "自分で回答して再開" })).toBeDisabled();
    expect(drawer.getByText("推進役が次の手を検討中")).toBeInTheDocument();
    const s = await client.getSnapshot();
    act(() => client.emit("tasks-changed", s.tasks.map((t) => t.id === 9
      ? { ...t, updatedAt: "2030-01-01T00:00:00Z", needs: "更新日を指定してください", brief: null } : t)));
    expect(screen.queryByRole("region", { name: /Belph が対応中/ })).toBeNull();
    expect(within(screen.getByRole("region", { name: "要対応 1件" })).getByText("更新日を指定してください")).toBeInTheDocument();
    expect(drawer.getByRole("button", { name: "回答して再開" })).toBeInTheDocument();
  });

  it("推進役が検討中のブロックと回答待ちを同じ優先順で並べ、検討終了時に戻す", async () => {
    const { client } = await setup((s) => {
      const question = s.tasks.find(t => t.id === 9)!;
      const blocked = s.tasks.find(t => t.id === 15)!;
      blocked.rank = question.rank - 1;
      s.engine.agents = { pusher: "推進役" };
      s.engine.assessing = { pusher: { 9: question.updatedAt, 15: blocked.updatedAt } };
    });
    const group = within(screen.getByRole("region", { name: "Belph が対応中 2件" }));
    expect(group.getAllByRole("button", { name: /Belph が対応中/ })).toEqual([card(15), card(9)]);
    expect(screen.queryByRole("region", { name: /^ブロック / })).toBeNull();
    const { engine } = await client.getSnapshot();
    act(() => client.emit("engine-changed", { ...engine, agents: {}, assessing: {} }));
    expect(within(screen.getByRole("region", { name: "ブロック 1件" })).getByText("ブロック理由")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: /Belph が対応中/ })).toBeNull();
  });

  function manualPause(s: Snapshot) {
    s.settings.autopilot = false;
    Object.assign(s.tasks.find(t => t.id === 13)!, {
      status: "needs_you", statusLine: "着手しました", needs: "エラーで止まりました: HTTP 429 Too Many Requests", activity: "",
    });
  }
  const quickResume = () => screen.queryByRole("button", { name: "続きから再開 · #13" });

  it("一覧から再開すると 1 件だけ再開し、移動先にフォーカスを残す", async () => {
    const { user, client } = await setup(manualPause);
    await user.click(quickResume()!);
    expect(callsOf(client, "messageTask")).toEqual([[13, "続きから再開", "needs_you"]]);
    expect(card(13)).toHaveFocus();
    expect(card(13)).toHaveTextContent("作業を再開しました");
    expect(quickResume()).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect((await client.getSnapshot()).settings.autopilot).toBe(false);
  });

  it("一覧から再開する前に保存した下書きを、閉じても飛ばさない", async () => {
    const { user, client } = await setup(manualPause);
    const box = () => screen.getByPlaceholderText("再開時の追加指示（任意）");
    expect(quickResume()).toBeVisible();
    await user.click(card(13));
    await user.type(box(), "店頭分だけ");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(quickResume()).toBeNull();
    await user.click(card(13));
    expect(box()).toHaveValue("店頭分だけ");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it.each([
    { awaitingReplies: 1 },
    { unreadReplies: { firstId: 2, lastId: 2, count: 1, preview: "集計済み" } },
    { instructionQueue: [{ id: 2, kind: "retry_instruction", text: "店頭分だけ" }] },
  ])("一覧から再開できない未確認のやり取りがある場合 %o", async state => {
    await setup(s => {
      manualPause(s);
      Object.assign(s.tasks.find(t => t.id === 13)!, state);
    });
    expect(card(13)).toHaveTextContent("利用制限");
    expect(quickResume()).toBeNull();
  });

  it("一覧から再開が拒否されたら状態を動かさず、理由を再開ボタンのそばに残す", async () => {
    const { user, client } = await setup(manualPause);
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    const failed = new Error("質問が更新されました");
    vi.spyOn(client, "messageTask").mockRejectedValueOnce(failed);
    await user.click(quickResume()!);
    expect(log).toHaveBeenCalledWith(failed);
    expect(screen.getByRole("alert")).toHaveTextContent(failed.message);
    expect(card(13)).toHaveTextContent("利用制限");
    expect(quickResume()).toBeEnabled();
  });

  it("予約時刻は、過去の相対時刻や利用枠の次回確認と区別する", async () => {
    const retryAt = new Date(Date.now() + 30 * 60000).toISOString();
    const { user } = await setup(s => {
      s.settings.autopilot = true;
      Object.assign(s.tasks.find(t => t.id === 15)!, {
        queued: true, retryAt, blocker: "一時的なエラーのため、15分後にやり直す", statusLine: "15分後にやり直す",
      });
      s.engine.workerWaits = {15: "5時間枠を再判定"};
    });
    expect(card(15)).toHaveTextContent(formatTime(retryAt) + " 以降に自動再試行");
    expect(card(15)).not.toHaveTextContent("15分後");
    await user.click(card(15));
    const panel = screen.getByRole("dialog", { name: /#15/ });
    expect(panel).toHaveTextContent("5時間枠を再判定");
    expect(panel).toHaveTextContent("停止理由 · 一時的なエラー");
    // 当時の報告は作業履歴にだけ残し、現在の予定と並べない。
    const past = within(panel).getByText("作業履歴").closest("details")!;
    const reports = within(panel).getAllByText(/15分後/);
    expect(reports).toHaveLength(1);
    expect(past).toContainElement(reports[0]);
    expect(past).not.toHaveAttribute("open");
  });

  function stoppedAfterAnswer(s: Snapshot) {
    manualPause(s);
    const t = s.tasks.find(t => t.id === 13)!;
    t.sessionId = "codex:bookstore";
    t.canScheduleResume = true;
    t.latestDecision = {answerId:91, at:t.updatedAt, question:"返品を含めますか？", answer:"除いてください"};
  }

  it("予約と取消は特定の停止・予約だけを対象とし、回答を再送しない", async () => {
    const {user,client} = await setup(stoppedAfterAnswer);
    expect(card(13)).toHaveTextContent("回答の受信未確認");
    await user.click(card(13));
    const drawer = within(screen.getByRole("dialog", {name:/#13/}));
    expect(drawer.getByText("除いてください")).toBeVisible();
    await user.click(drawer.getByRole("button", {name:"15分後に再開"}));
    const scheduled = await client.getSnapshot();
    const target = scheduled.tasks.find(t => t.id === 13)!;
    expect(callsOf(client,"scheduleResumeOnce")).toEqual([[13,target.updatedAt]]);
    expect(quickResume()).toBeNull();
    expect(drawer.queryByRole("textbox")).toBeNull();
    expect(drawer.getByText(/以降に1回だけ再開/)).toHaveTextContent(formatTime(target.resumeOnceAt!));
    await user.click(drawer.getByRole("button", {name:"予約を取り消す"}));
    expect(callsOf(client,"cancelResumeOnce")).toEqual([[13,target.resumeOnceAt]]);
    expect((await client.getSnapshot()).settings.autopilot).toBe(false);
    expect(callsOf(client,"messageTask")).toEqual([]);
    expect(drawer.getByRole("button", {name:"今すぐ再開"})).toBeEnabled();
  });

  it("報告を受理しても、本人回答への受信確認を推測しない", async () => {
    const {user} = await setup(s => {
      stoppedAfterAnswer(s);
      const task = s.tasks.find(t => t.id === 13)!;
      task.latestDecision!.firstReportAt = task.updatedAt;
    });
    await user.click(card(13));
    const drawer = within(screen.getByRole("dialog",{name:/#13/}));
    expect(drawer.getByText("報告あり · 回答の受信未確認")).toBeVisible();
    expect(drawer.queryByText(/実行役が受信/)).toBeNull();
  });

  it("以前の利用制限で停止した仕事は、回答の書き直しなしで本人の操作から再開する", async () => {
    const { user, client } = await setup(s => {
      s.settings.autopilot = false;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status:"needs_you", statusLine:"着手しました", needs:"エラーで止まりました: HTTP 429 Too Many Requests",
      });
    });
    expect(card(13)).not.toHaveTextContent("回答する");
    expect(card(13)).toHaveTextContent("再試行の予約なし");
    await user.click(card(13));
    const drawer = within(screen.getByRole("dialog", {name:/#13/}));
    expect(drawer.getByText("利用制限で一時停止")).toBeVisible();
    expect(drawer.getByPlaceholderText("再開時の追加指示（任意）")).toHaveValue("");
    expect(callsOf(client,"messageTask")).toHaveLength(0);
    await user.click(drawer.getByRole("button",{ name:"続きから再開" }));
    expect(callsOf(client,"messageTask")).toEqual([[13,"続きから再開","needs_you"]]);
    expect(drawer.queryByText("自分 · 回答")).toBeNull();
    expect(drawer.queryByText(/質問 · .*429/)).toBeNull();
  });

  it("再試行の予定と失敗理由が分かり、実行を待たずに自動再開を止められる", async () => {
    const { user, client } = await setup((s) => {
      s.settings.autopilot = true;
      Object.assign(s.tasks.find((t) => t.id === 15)!, {
        queued: true, retryAt: "2026-01-01T10:20:00Z", blocker: "一時エラー", statusLine: "",
      });
    });
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, at: new Date().toISOString(), kind: "error", text: "HTTP 503" },
      { id: 2, taskId, at: new Date().toISOString(), kind: "retry", text: "再試行" },
      { id: 3, taskId, at: new Date().toISOString(), kind: "retry_instruction", text: "在庫も確認" },
    ];
    expect(screen.getByRole("region", { name: "Belph が対応中 1件" })).toContainElement(card(15));
    expect(within(card(15)).getByText(/以降に自動再試行/)).toBeInTheDocument();
    await user.click(card(15));
    const drawer = within(screen.getByRole("dialog", { name: /#15/ }));
    expect(drawer.getByText("再試行待ち")).toBeVisible();
    expect(drawer.queryByRole("button", { name: "今すぐ指示して再開" })).toBeNull();
    expect(drawer.getByRole("button", { name: "自分で再開する" })).toBeInTheDocument();
    const resume = drawer.getByText("Belph の再開予定");
    expect(resume.parentElement).toHaveTextContent(/以降に自動再試行/);
    expect(resume.compareDocumentPosition(drawer.getByRole("region", { name: "状況と次の一手" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(await drawer.findByText("前回のエラー · HTTP 503")).toBeInTheDocument();
    expect(drawer.getByText(/再開時に送信 1 件/)).toBeInTheDocument();
    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(drawer.getByRole("button", { name: "自動再開を停止" }));
    expect(callsOf(client, "stopTask")).toEqual([[15]]);
    expect(screen.getByRole("region", { name: "ブロック 1件" })).toContainElement(card(15));
    expect(drawer.getByText(/手動停止中/)).toBeInTheDocument();
    expect(drawer.queryByText("Belph の再開予定")).toBeNull();
    expect(within(card(15)).queryByText(/以降に自動再試行/)).not.toBeInTheDocument();
  });

  it("再開予約が取り消された後も監視の判断とその後の再開根拠を新しい順に示す", async () => {
    const url = "https://github.com/acme/book/pull/1";
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 15)!, {
        watch: { url, until: "checks_passed" }, queued: true,
        watchSample: { at, state: "OPEN", checks: "SUCCESS" },
      });
    });
    const stopped = { id: 8, taskId: 15, at, kind: "watch_recheck", text: "CI 成功待ち → オープン · CI FAILURE · " + url };
    const ready = { id: 9, taskId: 15, at, kind: "watch_ready", text: "CI 成功待ち → オープン · CI SUCCESS · " + url };
    client.getTaskEvents = async () => [];
    await user.click(card(15));
    const drawer = within(screen.getByRole("dialog", { name: /#15/ }));
    const { tasks } = await client.getSnapshot();
    client.getTaskEvents = async () => [stopped];
    const task = tasks.find(t => t.id === 15)!;
    Object.assign(task, { queued: false, watchSample: { at, state: "OPEN", checks: "FAILURE" } });
    act(() => client.emit("tasks-changed", tasks));
    expect(await drawer.findByText("監視の経緯 · 再開予約を取り消して監視を継続")).toBeVisible();
    client.getTaskEvents = async () => [stopped, ready];
    Object.assign(task, { status: "running", watch: null, watchSample: null, blocker: null });
    act(() => client.emit("tasks-changed", [...tasks]));
    await user.click(await drawer.findByText("監視の経緯 · 条件を確認して再開を決定"));
    const rows = within(drawer.getByRole("list", { name: "監視による再開の判断" })).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent(ready.text);
    expect(rows[1]).toHaveTextContent(stopped.text);
  });

  it("監視する条件と対象を表示し、自動実行オフでは監視中と表示しない", async () => {
    const url = "https://github.com/acme/book/pull/1";
    vi.spyOn(window, "open").mockReturnValue(null);
    const { user, client } = await setup((s) => {
      s.settings.autopilot = false;
      const t = s.tasks.find((t) => t.id === 15)!;
      t.watch = { url, until: "checks_passed" };
      t.watchSample = { at: new Date().toISOString(), state: "OPEN", checks: "PENDING" };
    });
    expect(within(card(15)).getByText("CI の通過待ち · 自動実行オフ")).toBeInTheDocument();
    await user.click(card(15));
    expect(screen.getByText(/確認 · オープン · CI 実行中/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /監視対象を開く · acme\/book#1/ }));
    expect(callsOf(client, "openUrl")).toEqual([[url]]);
  });

  it("タスクカードに状態ごとの見るべき一行（人への依頼・ブロック理由・実行中の動き・結果）が出る", async () => {
    const { user } = await setup();
    expect(within(card(9)).getByText("対応内容")).toBeInTheDocument();
    expect(within(card(9)).getByText("メジャー更新を含めるか決めてください")).toBeInTheDocument();
    expect(within(card(15)).getByText("ブロック理由")).toBeInTheDocument();
    expect(within(card(15)).getByText("ログ基盤の閲覧権限がまだ付与されていない")).toBeInTheDocument();
    expect(within(card(13)).getByText("先週分の数字を集計中")).toBeVisible();
    expect(within(card(13)).queryByText("bq query …")).toBeNull();
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    const done = screen.getByRole("region", { name: /^完了/ });
    const doneCard = within(done).getAllByRole("button", { name: /^#\d+ / })[0];
    expect(within(doneCard).getByText("再現手順と原因候補を Issue にまとめた")).toBeInTheDocument();
  });

  it("承認を待つ仕事は左列だけに出し、許可すると実行中に戻す", async () => {
    const { user } = await setup();
    const approval = within(screen.getByRole("article", { name: /承認待ち.*git push/ }));
    expect(approval.getByText("git push origin fix/review-482")).toBeVisible();
    expect(approval.getByRole("button", { name: /^#12 / })).toBeVisible();
    expect(within(screen.getByRole("region", { name: /^実行中 / })).queryByRole("button", { name: /^#12 / })).toBeNull();
    expect(approval.queryByRole("button", { name: "今回だけ許可" })).toBeNull();
    await user.click(approval.getByRole("button", { name: /^#12 / }));
    await user.click(screen.getByRole("button", { name: "今回だけ許可" }));
    expect(within(screen.getByRole("region", { name: /^実行中 / })).getByRole("button", { name: /^#12 / })).toBeVisible();
  });

  it("Desktop の起動時の定型文より進行中の操作を優先し、カードと詳細をそろえる", async () => {
    const { user } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    expect(within(card(41)).getByText("go test ./usecase/...")).toBeVisible();
    expect(within(card(41)).queryByText("Claude Desktop で作業中")).toBeNull();
    expect(within(card(33)).queryByText("レビュー")).toBeNull();
    await user.click(card(41));
    const panel = within(screen.getByRole("dialog"));
    expect(panel.getByText("現在の操作")).toBeVisible();
    expect(panel.getByText("go test ./usecase/...")).toBeVisible();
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

  it("再開後のカードは前回から残る失敗を示し、作業計画が届いたら進捗を優先する", async () => {
    const { client } = await setup((s) => {
      const t = s.tasks.find((item) => item.id === 13)!;
      Object.assign(t, { status: "running", executor: "background", brief: null, workerSteps: [],
        observedChecks: [{ label: "pytest", at: t.updatedAt, failed: true, recovered: false, carried: true, exitCode: 1 }],
      });
    });
    expect(card(13)).toHaveAccessibleDescription(/前回から未解決 · pytest/);
    const { tasks } = await client.getSnapshot();
    tasks.find((item) => item.id === 13)!.workerSteps = [{ text: "再検証", status: "inProgress" }];
    act(() => client.emit("tasks-changed", tasks));
    expect(card(13)).toHaveAccessibleDescription(/作業 0\/1 件完了 · 再検証/);
  });

  it("同条件の検証が繰り返し失敗したら作業中に示し、再検証で正常終了したら解除する", async () => {
    const { client, user } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      Object.assign(task, { status: "running", executor: "background",
        workerSteps: [{ text: "在庫確認", status: "inProgress" }],
        observedChecks: [{ label: "pytest", at: task.updatedAt, failed: true, failureCount: 3, recovered: false, exitCode: 1 }] });
    });
    expect(card(13)).toHaveAccessibleDescription(/同条件で3回失敗 · pytest/);
    await user.click(card(13));
    await openChecks(user);
    const checks = within(screen.getByRole("region", { name: "検証コマンドの実行記録" }));
    expect(checks.getByText("同条件で3回失敗 · pytest")).toBeVisible();
    const { tasks } = await client.getSnapshot();
    const check = tasks.find(t => t.id === 13)!.observedChecks![0];
    expect(checks.queryByText(/実行役に原因調査を依頼済み/)).toBeNull();
    check.diagnosisAt = check.at;
    act(() => client.emit("tasks-changed", tasks));
    expect(card(13)).toHaveAccessibleDescription(/同条件で3回失敗 · pytest · 調査依頼済み/);
    expect(checks.getByText(/実行役に原因調査を依頼済み/).querySelector("time")).toHaveAttribute("datetime", check.at);
    Object.assign(check, { failed: false, recovered: true, exitCode: 0, diagnosisAt: undefined });
    act(() => client.emit("tasks-changed", [...tasks]));
    expect(checks.queryByText(/実行役に原因調査を依頼済み/)).toBeNull();
    await user.click(checks.getByText("正常終了 1件（うち失敗後の再実行 1件）"));
    expect(checks.getByText("3回失敗後に正常終了 · pytest")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));
    expect(card(13)).toHaveAccessibleDescription(/在庫確認/);
    expect(card(13)).not.toHaveAccessibleDescription(/3回失敗/);
  });

  it("実行役が成功を報告しても検証コマンドの失敗をカードと詳細から隠さない", async () => {
    const { user } = await setup((s) => {
      const base = s.tasks.find((t) => t.id === 8)!;
      s.tasks.push({ ...base, id: 51, title: "注文", status: "done", result: "一覧を確認",
        observedChecks: [
          { label: "cargo test", at: base.updatedAt, failed: true, recovered: false, exitCode: 101 },
          { label: "pytest", at: base.updatedAt, failed: false, recovered: false, exitCode: null },
          { label: "npm run build", at: base.updatedAt, failed: true, carried: true, recovered: false, exitCode: 1 },
          { label: "npm test", at: base.updatedAt, failed: false, recovered: true, exitCode: 0 },
        ],
        brief: { evidence: null, nextStep: null, choices: [], reportedAt: base.updatedAt,
          verification: [{ method: "一覧", observation: "注文3件", outcome: "passed" }] },
      });
    });
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    expect(card(51)).toHaveAccessibleDescription(/実行失敗の記録 · cargo test/);
    await user.click(card(51));
    await openChecks(user);
    const checks = within(screen.getByRole("region", { name: "検証コマンドの実行記録" }));
    expect(checks.getByText("終了コード 101")).toBeVisible();
    expect(checks.getByText("前回から未解決 · npm run build")).toBeVisible();
    await user.click(checks.getByText("正常終了 1件（うち失敗後の再実行 1件） · 終了コード不明 1件"));
    expect(checks.getByText("終了コード不明 · pytest")).toBeVisible();
    expect(checks.getByText("再実行で正常終了 · npm test")).toBeVisible();
    expect(screen.getByRole("region", { name: "実行役の検証報告" })).toHaveTextContent("注文3件");
  });

  it("検証報告にその実行の記録だけを表示し、再実行後は古い成功と関連付けない", async () => {
    const { user, client } = await setup((s) => {
      const task = s.tasks.find((t) => t.id === 13)!;
      task.observedChecks = [{ checkId: "run1", label: "cargo test", at: task.updatedAt, failed: false, recovered: true, exitCode: 0 }];
      task.brief = { reportedAt: task.updatedAt, evidence: null, nextStep: null, choices: [],
        verification: [{ checkId: "run1", method: "在庫照合", outcome: "passed", observation: "3冊一致" },
          { method: "帳票", outcome: "unverified", observation: "印刷待ち" }] };
    });
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    await openChecks(user);
    const report = within(screen.getByRole("region", { name: "実行役の検証報告" }));
    expect(report.getByText("実行記録と対応する報告 1/2件")).toBeVisible();
    expect(report.getByText(/cargo test · 再実行で正常終了（終了コード 0）/)).toBeVisible();
    const { tasks } = await client.getSnapshot();
    const t = tasks.find((t) => t.id === 13)!;
    act(() => client.emit("tasks-changed", tasks.map((item) => item.id === t.id
      ? { ...item, observedChecks: [{ ...t.observedChecks![0], outdated: true }] } : item)));
    expect(report.getByText("報告後に実行記録が変わった項目 1件")).toBeVisible();
    expect(report.queryByText(/再実行で正常終了/)).toBeNull();
    expect(screen.getByText("最新の変更を含むか、実行役の再確認が必要です。")).toBeVisible();
    t.observedChecks = [{ ...t.observedChecks![0], checkId: "run2", failed: true, exitCode: 1, recovered: false }];
    act(() => client.emit("tasks-changed", tasks));
    expect(report.getByText("報告後に実行記録が変わった項目 1件")).toBeVisible();
    expect(report.queryByText(/再実行で正常終了/)).toBeNull();
    expect(screen.getByText("実行失敗 · cargo test")).toBeVisible();
  });

  it("定型質問がなくても pstack の用途と名前で絞り込み、作業手順を添えて送れる", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status: "running", executor: "background", pstackActive: true, sessionId: "opencode:inventory",
      });
    });
    client.checkPstack = vi.fn().mockResolvedValue({ version: null, worker: false,
      guides: [{ name: "principle-prove-it-works", when: "動作を検証" }],
      playbooks: [{ name: "playbook-feature", when: "新機能の検証" }] });
    await user.click(card(13));
    const panel = within(screen.getByRole("dialog", { name: /#13/ }));
    await user.click(panel.getByRole("button", {name:"pstack の手順"}));
    const search = await panel.findByRole("searchbox", { name: "pstack の手順を検索" });
    expect(panel.getByText("principle-prove-it-works")).toBeVisible();
    await user.type(search, "検証 BUG");
    expect(panel.getByText("該当する手順がありません。")).toBeVisible();
    await user.clear(search);
    await user.type(search, "検証 FEATURE");
    expect(panel.queryByText("principle-prove-it-works")).toBeNull();
    await user.click(panel.getByRole("button", { name: /新機能の検証/ }));
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    expect(panel.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveFocus();
    await user.click(panel.getByRole("button", { name: "追加指示を送る" }));
    expect(callsOf(client, "messageTask")).toEqual([[13, expect.stringMatching(/^pstack の playbook-feature を参照して、/), "running", "playbook-feature"]]);
  });

  it("取得できる pstack 手順だけで実行役への質問を下書きし、編集してから送る", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status: "running", executor: "background", pstackActive: true, sessionId: "opencode:inventory",
      });
    });
    client.checkPstack = vi.fn().mockResolvedValue({ version: null, worker: false, guides: [{ name: "why", when: "根拠" }] });
    await user.click(card(13));
    const panel = within(screen.getByRole("dialog", { name: /#13/ }));
    expect(client.checkPstack).not.toHaveBeenCalled();
    await user.click(panel.getByRole("button", {name:"pstack の手順"}));
    const why = await panel.findByRole("button", { name: /判断の根拠 why/ });
    expect(panel.queryByRole("button", { name: /進捗を要約/ })).toBeNull();
    await user.click(why);
    const box = panel.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    expect((box as HTMLTextAreaElement).value).not.toContain("pstack の why");
    expect((box as HTMLTextAreaElement).value).toContain("方針を選んだ理由");
    expect(panel.getByText("why")).toBeVisible();
    const message = (box as HTMLTextAreaElement).value;
    await user.click(panel.getByRole("button", {name:"手順指定を解除"}));
    expect(box).toHaveValue(message);
    expect(box).toHaveFocus();
    expect(panel.queryByText("why")).toBeNull();
    await user.clear(box);
    expect(panel.queryByText("why")).toBeNull();
    await user.click(panel.getByRole("button", {name:"pstack の手順"}));
    await user.click(await panel.findByRole("button", { name: /判断の根拠 why/ }));
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    expect(panel.queryByRole("button", {name:"pstack の手順"})).toBeNull();
    await user.type(box, "在庫の扱いを中心に。");
    await user.click(panel.getByRole("button", { name: "追加指示を送る" }));
    expect(callsOf(client, "messageTask")).toEqual([[13, expect.stringMatching(/pstack の why.*在庫の扱いを中心に。/), "running", "why"]]);
  });

  it("前の返答に返信し、引用と本文を保ったまま / で手順を選ぶ。選択と IME 確定では送信しない", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        pstackActive:true, sessionId:"opencode:stock",
        unreadReplies:{firstId:21,lastId:23,count:2,preview:"店頭在庫は2冊です。"},
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => taskId === 13 ? [
      {taskId, at, id:21,kind:"worker_reply",text:"予約分を4冊除外しました。"},
      {taskId, at, id:23,kind:"worker_reply",text:"店頭在庫は2冊です。"},
    ] : [];
    await user.click(card(13));
    const editor = () => screen.getByRole("textbox", {name:"担当へのメッセージ"});
    const buttons = await screen.findAllByRole("button",{name:/この返答に返信/});
    await user.type(editor(), "除外した理由は？");
    await user.click(buttons[0]);
    expect(editor()).toHaveFocus();
    expect(screen.getByLabelText("返信先")).toHaveTextContent("予約分を4冊");
    await user.keyboard(" /why");
    const why = await screen.findByRole("button",{name:/判断の根拠 why/});
    expect(editor()).toHaveAttribute("aria-activedescendant",why.id);
    fireEvent.keyDown(editor(), {key:"Enter",isComposing:true});
    expect(why).toBeVisible();
    await user.keyboard("{Enter}");
    expect(editor()).toHaveValue("除外した理由は？");
    expect(editor()).toHaveFocus();
    expect(screen.getByText("why")).toBeVisible();
    await user.keyboard("{Escape}");
    await user.click(card(13));
    expect(screen.getByLabelText("返信先")).toHaveTextContent("予約分を4冊");
    fireEvent.keyDown(editor(), {key:"Enter",ctrlKey:true,isComposing:true});
    expect(callsOf(client,"messageTask")).toEqual([]);
    await user.click(editor());
    await user.keyboard("{Control>}{Enter}{/Control}");
    expect(callsOf(client,"messageTask")).toEqual([[13,`pstack の why を参照して、除外した理由は？\n返信先 · 実行役 ${formatTime(at)}（返答 21）「予約分を4冊除外しました。」`,"running","why"]]);
    expect(callsOf(client,"readReplies")).toEqual([]);
    expect(editor()).toHaveValue("");
    expect(screen.queryByLabelText("返信先")).toBeNull();
  });

  it("引用を外しても本文・手順を保持し、実行役が変わったら古い返信先を送らない", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {pstackActive:true,sessionId:"opencode:stock"});
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [{taskId,at,id:5,kind:"worker_reply",text:"入荷は来週です。"}];
    await user.click(card(13));
    const reply = await screen.findByRole("button",{name:/この返答に返信/});
    const editor = screen.getByRole("textbox",{name:"担当へのメッセージ"});
    await user.type(editor, "今週分は？");
    await user.click(reply);
    await user.click(screen.getByRole("button",{name:"pstack の手順"}));
    await user.click(await screen.findByRole("button",{name:/判断の根拠 why/}));
    await user.click(screen.getByText("引用を外す"));
    expect(editor).toHaveValue("今週分は？");
    expect(screen.getByText("why")).toBeVisible();
    await user.click(reply);
    const {tasks} = await client.getSnapshot();
    tasks.find(t => t.id === 13)!.sessionId = "opencode:other";
    act(() => client.emit("tasks-changed",tasks));
    expect(screen.queryByLabelText("返信先")).toBeNull();
    expect(editor).toHaveValue("今週分は？");
    expect(screen.getByText("追加指示を送る")).toBeDisabled();
    expect(callsOf(client,"messageTask")).toEqual([]);
  });

  it("候補を選び直すと定型文は差し替え、書き足した質問は保持する", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {pstackActive:true});
    });
    await user.click(card(13));
    const editor = screen.getByRole("textbox",{name:"担当へのメッセージ"}) as HTMLTextAreaElement;
    await user.type(editor, "/why");
    await screen.findByRole("button",{name:/判断の根拠 why/});
    await user.keyboard("{Enter}");
    expect(editor.value).toContain("方針を選んだ理由");
    await user.keyboard(" /ketchup");
    await screen.findByRole("button",{name:/進捗を要約 ketchup/});
    await user.keyboard("{Enter}");
    expect(editor.value).toContain("前回からの変更");
    await user.keyboard("倉庫別に。");
    const body = editor.value;
    await user.keyboard(" /why");
    await screen.findByRole("button",{name:/判断の根拠 why/});
    await user.keyboard("{Enter}");
    expect(editor).toHaveValue(body);
    expect(callsOf(client, "messageTask")).toEqual([]);
  });

  it("送信待ちの質問を編集しても引用と手順を保ち、それぞれ外せる", async () => {
    const {client,user} = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {pstackActive:true});
    });
    const suffix = "\n返信先 · 実行役 12:34（返答 2）「予約は4件です。」";
    const prefix = "pstack の why を参照して、";
    const task = (await client.getSnapshot()).tasks.find(t => t.id === 13)!;
    await act(async () => { await client.messageTask(13, prefix + "理由は？" + suffix, task, null, "why"); });
    await user.click(card(13));
    const panel = within(screen.getByRole("dialog",{name:/#13/}));
    await user.click(await panel.findByRole("button",{name:"編集"}));
    const box = panel.getByRole("textbox",{name:"編集する指示"});
    expect(box).toHaveValue("理由は？");
    expect(panel.queryByRole("textbox",{name:"担当へのメッセージ"})).toBeNull();
    await user.clear(box);
    await user.type(box,"内訳は？");
    await user.click(panel.getByText("指示を更新"));
    expect(callsOf(client,"editInstruction")).toEqual([[13,4,0,"pending_instruction",prefix + "内訳は？" + suffix]]);
    await user.click(await panel.findByRole("button",{name:"編集"}));
    await user.click(panel.getByText("手順指定を解除"));
    await user.click(panel.getByText("引用を外す"));
    await user.click(panel.getByText("指示を更新"));
    expect(callsOf(client,"editInstruction")[1]).toEqual([13,4,1,"pending_instruction","内訳は？"]);
  });

  it("手順候補を Esc で閉じても編集中の仕事と入力したパスは残る", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {pstackActive:true});
    });
    client.checkPstack = vi.fn(client.checkPstack);
    await user.click(card(13));
    const editor = screen.getByRole("textbox",{name:"担当へのメッセージ"});
    await user.type(editor, "orders/items ");
    expect(client.checkPstack).not.toHaveBeenCalled();
    await user.keyboard("/orders");
    expect(await screen.findByText("該当する手順がありません。")).toBeVisible();
    await user.keyboard("{Escape}");
    expect(editor).toHaveValue("orders/items /orders");
    expect(screen.queryByText("該当する手順がありません。")).toBeNull();
    await user.clear(editor);
    await user.keyboard("/");
    await screen.findByText("why");
    await user.keyboard("{ArrowDown}{Enter}");
    expect(screen.getByText("why")).toBeVisible();
    expect((editor as HTMLTextAreaElement).value).toContain("方針を選んだ理由");
    expect(callsOf(client,"messageTask")).toEqual([]);
  });

  it("再開後にまだ基本手順を受け取っていなければ前回の取得と区別する", async () => {
    const { user, client } = await setup((s) => {
      s.tasks.find((t) => t.id === 13)!.pstackActive = true;
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "pstack_guide", text: "poteto-mode", at },
      { id: 2, taskId, kind: "pstack_mcp_start", text: "pstack 指定で着手", at },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    await openChecks(user);
    expect(await screen.findByText("pstack 基本手順 · 取得記録なし")).toBeVisible();
    expect(screen.queryByText(/今回取得した pstack 手順/)).toBeNull();
  });

  it("再開前の根拠と手順を今回の取得記録から分けて読める", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup((s) => {
      const task = s.tasks.find(t => t.id === 13)!;
      task.pstackActive = true;
      task.resumeReport = {
        at, status: "running", line: "棚卸しを開始", evidence: "在庫表を取得",
        nextStep: "差分を確認", playbooks: ["playbook-feature"],
      };
    });
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, kind: "pstack_mcp_start", text: "pstack 指定で着手", at },
      { id: 2, taskId, kind: "pstack_guide", text: "playbook-session-pickup", at },
      { id: 3, taskId, kind: "pstack_guide", text: "poteto-mode", at },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const brief = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(brief.getByText("棚卸しを開始")).not.toBeVisible();
    await user.click(brief.getByText(/再開前の報告/));
    expect(brief.getByText("当時の根拠 · 在庫表を取得")).toBeVisible();
    expect(brief.getByText("予定していた作業 · 差分を確認")).toBeVisible();
    expect(brief.getByText("前回取得した手順 · feature")).toBeVisible();
    const checkArea = await openChecks(user);
    await user.click(await checkArea.findByText("今回取得した pstack 手順 · 2件"));
    expect(checkArea.getByText("作業別手順 · session-pickup")).toBeVisible();
    expect(checkArea.queryByText("作業別手順 · feature")).toBeNull();
  });

  it("段階をまたぐ同じ手順はまとめ、前回と今後の指定を今回の取得に含めない", async () => {
    const { user, client } = await setup(s => {
      const plan = ["requirements", "spec", "implementation", "qa"].map((phase,i) => ({
        ...s.settings.phaseRules.find(r => r.phase === phase)!,
        pstackPlaybook: ["playbook-investigation","playbook-feature","playbook-feature","playbook-eval"][i],
      }));
      Object.assign(s.tasks.find(t => t.id === 13)!, { pstackActive:true, phase:"implementation", plan });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id:1, taskId, at, kind:"pstack_guide", text:"playbook-investigation" },
      { id:2, taskId, at, kind:"pstack_mcp_start", text:"pstack 指定で着手" },
      { id:3, taskId, at, kind:"pstack_guide", text:"playbook-feature" },
    ];
    await user.click(card(13));
    await openChecks(user);
    const summary = await screen.findByText("段階の指定手順 · 今回取得 1/2種類");
    await user.click(summary);
    const entries = within(summary.closest("details")!);
    expect(entries.getByText("詳細要件・実装の指定手順 · feature · 今回取得済み")).toBeVisible();
    expect(entries.getByText("要求整理の指定手順 · investigation · 取得記録なし")).toBeVisible();
    expect(entries.queryByText(/eval/)).toBeNull();
    expect(screen.getByText("pstack 基本手順 · 取得記録なし")).toBeVisible();
  });

  it("更新一覧と詳細で再検証と根拠説明を分け、過去の解決報告について質問を下書きできる", async () => {
    const at = new Date().toISOString();
    const latest = "在庫 · 不足 → 別棚を含めると一致";
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:books",
        statusDigest: { previous: "todo", count: 1, through: 10 },
        statusChanges: [{ at, previous: "todo", current: "running", reason: "在庫を確認中" }],
        resolutionSummary: { matched: 1, reported: 2, explained: 1, kind: "explained", latest },
      });
    });
    client.getTaskEvents = async taskId => [
      { id: 7, taskId, kind: "failure_resolved", text: "価格 · 不一致 → 一致", at, resolutionKind: "matched" },
      { id: 8, taskId, kind: "failure_resolved", text: latest, at, resolutionKind: "explained" },
    ];
    const summary = screen.getByText("更新のある仕事 1件");
    await user.click(summary);
    const list = within(summary.closest("details")!);
    const item = list.getByText(/再検証・記録照合済み 1件 · 再検証・自己報告 2件 · 根拠説明 1件/);
    expect(item).toHaveTextContent(latest);
    await user.click(item);
    await openChecks(user);
    const preview = within(await screen.findByRole("region", { name: "検証失敗への対応" }));
    expect(preview.getByText("直近の対応 · 代替確認・影響なしの説明")).toBeVisible();
    const history = await screen.findByText("検証失敗の解決報告 · 直近2件");
    await user.click(history);
    const matched = within(history.closest("details")!).getByText(/再検証成功・報告時に実行記録と照合/);
    await user.click(within(matched.closest("article")!).getByRole("button"));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect((box as HTMLTextAreaElement).value).toContain("価格 · 不一致 → 一致");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("pstack を指定しても、報告も今回の取得記録もないチケットに空の検証欄を出さない", async () => {
    const { user, client } = await setup(s => {
      s.tasks.find(t => t.id === 13)!.pstackActive = true;
    });
    client.getTaskEvents = async () => [
      { id: 1, taskId: 13, kind: "pstack_guide", text: "poteto-mode", at: new Date().toISOString() },
      { id: 2, taskId: 13, kind: "pstack_start", text: "開始", at: new Date().toISOString() },
    ];
    await user.click(card(13));
    expect(await screen.findByRole("textbox", { name: "担当へのメッセージ" })).toBeVisible();
    expect(screen.queryByRole("group", { name: "検証と手順" })).toBeNull();
  });

  it("同名の検証は実行番号で失敗報告を区別し、選んだ対象だけを質問する", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      const record = { at, failed: true, recovered: false, exitCode: 1 };
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:books",
        brief: { reportedAt: at, evidence: null, nextStep: null, choices: [],
          verification: [{ method: "pytest", checkId: "b", observation: "注文不足", outcome: "failed", guide: "poteto-mode" }] },
        observedChecks: [{ ...record, label: "pytest", checkId: "a" }, { ...record, label: "pytest #2", checkId: "b" }],
        openFailures: [
          { id: 14, at, method: "pytest", checkId: "b", observation: "注文不足" },
          { id: 13, at, method: "pytest", checkId: "a", observation: "在庫不足" },
          { id: 12, at, method: "pytest", checkId: "old", observation: "価格不一致" },
        ],
      });
    });
    await user.click(card(13));
    await openChecks(user);
    const checks = within(await screen.findByRole("region", { name: "検証コマンドの実行記録" }));
    const order = within(checks.getByText("実行失敗 · pytest #2").closest("li")!);
    expect(screen.getByText("注文不足")).toBe(order.getByText("注文不足"));
    expect(order.getByText("報告で参照した手順 · poteto-mode")).toBeVisible();
    expect(screen.queryByRole("region", { name: "実行役の検証報告" })).toBeNull();
    expect(screen.getByPlaceholderText("OpenCode に質問・追加指示")).toBeVisible();
    expect(screen.queryByText(/実行中の OpenCode に送ります/)).toBeNull();
    expect(order.queryByText("在庫不足")).toBeNull();
    expect(checks.queryByText("価格不一致")).toBeNull();
    expect(screen.getByText("以前の報告から未解決 · 1件")).toBeVisible();
    await user.click(order.getByText("対応状況を尋ねる文を下書きに入れる"));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" }) as HTMLTextAreaElement;
    expect(box.value).toContain("検証報告 #14「pytest」の失敗（注文不足）");
    expect(screen.getByText(/実行中の OpenCode に送ります/)).toBeVisible();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("同条件の再検証で正常終了したら実行役の報告待ちと示し、再編集で取り下げる", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status: "running", executor: "background",
        observedChecks: [{ label: "pytest #2", at, checkId: "again", failed: false, recovered: true, exitCode: 0 }],
        openFailures: [{ id: 12, at, method: "在庫", checkId: "first", currentCheckId: "again", recheckExitedAt: at, observation: "1冊不足" }],
      });
    });
    expect(card(13)).toHaveAccessibleDescription(/再検証で正常終了 · 報告待ち 1件/);
    await user.click(card(13));
    await openChecks(user);
    const pending = within(await screen.findByRole("region", { name: "以前の報告から未解決の検証" }));
    expect(pending.getByText(/pytest #2 · 再検証で正常終了/)).toHaveTextContent("実行役の結果報告待ち");
    const { tasks } = await client.getSnapshot();
    tasks.find(t => t.id === 13)!.observedChecks![0].outdated = true;
    act(() => client.emit("tasks-changed", tasks));
    expect(card(13)).toHaveAccessibleDescription(/検証開始後に変更あり/);
    expect(pending.queryByText(/実行役の結果報告待ち/)).toBeNull();
  });

  it("新しい報告にない検証失敗を残し、解決の根拠と区別して担当に尋ねられる", async () => {
    const at = new Date().toISOString();
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:books",
        openFailures: [{ id: 12, at, method: "在庫", observation: "1冊不足" }],
      });
    });
    client.getTaskEvents = async taskId => [
      { id: 9, taskId, kind: "failure_resolved", text: "価格 · 不一致 → 値札を確認", at },
    ];
    expect(card(13)).toHaveTextContent("未解決の検証 1件 · 在庫");
    await user.click(card(13));
    await openChecks(user);
    const pending = within(await screen.findByRole("region", { name: "以前の報告から未解決の検証" }));
    expect(pending.getByText("1冊不足")).toBeVisible();
    const summary = await screen.findByText("検証失敗の解決報告 · 直近1件");
    await user.click(summary);
    expect(within(summary.closest("details")!).getByText(/値札を確認/)).toBeVisible();
    await user.click(pending.getByText("対応状況を尋ねる文を下書きに入れる"));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect((box as HTMLTextAreaElement).value).toContain("「在庫」の失敗（1冊不足）");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("過去の検証は段階ごとに最新の結果を残し、担当への再確認を下書きできる", async () => {
    const now = new Date().toISOString();
    const check = { method: "在庫確認", observation: "残り3冊", outcome: "passed" as const };
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:books",
        brief: { reportedAt: now, verification: [check], evidence: null, nextStep: null, choices: [] },
      });
    });
    client.getTaskEvents = async taskId => ["古い報告", "在庫を照合", "現在の報告"].map((line, i) => ({
      id: i + 1, taskId, kind: "brief", text: line, at: now,
      verificationRecord: {
        reportedAt: i === 2 ? now : new Date(i * 1000).toISOString(),
        phase: "implementation", label: "棚卸し", movedTo: "確認", status: "running" as const, line,
        checks: [{ ...check, guide: "playbook-feature", matchedAtReport: true }],
      },
    }));
    await user.click(card(13));
    await openChecks(user);
    const summary = await screen.findByText("過去の検証 · 1件");
    await user.click(summary);
    const history = within(summary.closest("details")!);
    expect(history.getByText(/棚卸し → 確認/)).toBeVisible();
    expect(history.getByText("在庫を照合")).toBeVisible();
    expect(history.getByText("実行記録への参照あり · playbook-feature")).toBeVisible();
    await user.click(history.getByText("この検証の再確認を下書きに入れる"));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    expect((box as HTMLTextAreaElement).value).toContain("「在庫確認」の結果は「残り3冊」");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("今回取得した pstack 手順だけを検証報告と分けて表示する", async () => {
    const { user, client } = await setup((s) => {
      const stage = s.settings.phaseRules.find(r => r.phase === "implementation")!;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        pstackActive: true, phase: stage.phase, plan: [{ ...stage, pstackPlaybook: "playbook-feature" }],
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "pstack_guide", text: "architect", at },
      { id: 2, taskId, kind: "pstack_start", text: "pstack 指定で着手", at },
      { id: 3, taskId, kind: "pstack_guide", text: "poteto-mode", at },
      { id: 4, taskId, kind: "pstack_guide", text: "ketchup", at },
      { id: 5, taskId, kind: "pstack_worker", text: "worker.md", at },
      { id: 6, taskId, kind: "pstack_guide", text: "playbook-feature", at },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const brief = within(screen.getByRole("group", { name: "検証と手順" }));
    await openChecks(user);
    await user.click(await brief.findByText("今回取得した pstack 手順 · 3件"));
    expect(brief.getByText("作業別手順 · feature")).toBeVisible();
    expect(brief.getByText("実装の指定手順 · feature · 今回取得済み")).toBeVisible();
    expect(brief.getByText(/poteto-mode/)).toBeVisible();
    expect(brief.getByText(/ketchup/)).toBeVisible();
    expect(brief.getByText(/実行役向けの worker.md を含む/)).toBeVisible();
    expect(brief.queryByText(/architect/)).toBeNull();
    expect(brief.getByText(/実行役からの検証報告待ち/)).toBeVisible();
  });

  it("照合中の失敗をカードから追って、対象の操作だけを質問できる", async () => {
    const { user, client } = await setup(s => {
      const at = new Date().toISOString();
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:book",
        operationIssues: [
          { id: 61, label: "棚卸し", at, outcome: "tool_failed" },
          { id: 62, label: "発送", at, outcome: "tool_cancelled" },
        ],
      });
    });
    expect(card(13)).toHaveAccessibleDescription(/失敗の影響を再確認 · 棚卸し ほか1件/);
    await user.click(card(13));
    await openChecks(user);
    const issues = within(screen.getByRole("region", { name: "再確認が必要な操作" }));
    expect(issues.getByText(/失敗 · 棚卸し/)).toBeVisible();
    expect(issues.getByText(/取消 · 発送/)).toBeVisible();
    await user.click(issues.getAllByRole("button", { name: "影響を尋ねる文を下書きに入れる" })[1]);
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" }) as HTMLTextAreaElement;
    expect(box).toHaveFocus();
    expect(box.value).toContain("発送");
    expect(box.value).not.toContain("棚卸し");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("完了後の失敗を照合し直した操作を終了通知待ちと区別する", async () => {
    const { user } = await setup(s => {
      const base = s.tasks.find(t => t.id === 8)!;
      s.tasks.push({ ...base, id: 50, title: "棚卸し", status: "done", result: "集計済み",
        reconciledOperations: ["在庫を照合"],
        brief: { evidence: "台帳と出力が一致", nextStep: null, choices: [], reportedAt: base.updatedAt, verification: [] },
      });
    });
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    expect(card(50)).toHaveAccessibleDescription(/失敗・取消後に再確認 1件/);
    expect(card(50)).not.toHaveAccessibleDescription(/終了通知なし/);
    await user.click(card(50));
    const brief = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(brief.getByText("台帳と出力が一致")).toBeVisible();
    await user.click(brief.getByText("失敗・取消後に実行役が再確認した操作 1件"));
    expect(brief.getByText("在庫を照合")).toBeVisible();
  });

  it("終了通知が欠けたまま実行役が結果を確認した操作と根拠を示す", async () => {
    const { user } = await setup(s => {
      const base = s.tasks.find(t => t.id === 8)!;
      s.tasks.push({ ...base, id: 50, title: "棚卸し", status: "done", result: "集計済み",
        reviewedOperations: ["在庫表の出力"],
        brief: { evidence: "出力ファイルの3行を照合", nextStep: null, choices: [], reportedAt: base.updatedAt, verification: [] },
      });
    });
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    expect(card(50)).toHaveAccessibleDescription(/終了通知なし · 実行役が確認 1件/);
    await user.click(card(50));
    const brief = within(screen.getByRole("region", { name: "状況と次の一手" }));
    expect(brief.getByText("出力ファイルの3行を照合")).toBeVisible();
    await user.click(brief.getByText("終了通知なし · 実行役が結果を確認した操作 1件"));
    expect(brief.getByText("在庫表の出力")).toBeVisible();
  });

  it("完了しても未確認点をカードと詳細に残し、検証の成功はまとめて展開する", async () => {
    const { user } = await setup((s) => {
      const base = s.tasks.find((t) => t.id === 8)!;
      s.tasks.push({ ...base, id: 50, title: "集計", status: "done", result: "集計済み", pstackActive: true,
        brief: { evidence: null, nextStep: null, choices: [], reportedAt: base.updatedAt, verification: [
          { method: "一覧", observation: "注文3件", outcome: "passed", guide: "poteto-mode" },
          { method: "検索", observation: "一致1件", outcome: "passed" },
          { method: "印刷", observation: "プリンターなし", outcome: "unverified" },
        ] },
      });
    });
    await user.click(screen.getByRole("button", { name: /^完了 \d+件を開く$/ }));
    expect(card(50)).toHaveAccessibleDescription(/検証 · 未確認 1件 · 実行役の報告のみ 2件/);
    await user.click(card(50));
    await openChecks(user);
    const report = within(screen.getByRole("region", { name: "実行役の検証報告" }));
    expect(report.getByText("pstack 指定 · 実行役の検証")).toBeVisible();
    expect(report.getByText("プリンターなし")).toBeVisible();
    expect(report.getByText("注文3件")).not.toBeVisible();
    await user.click(report.getByText(/成功と報告された項目/));
    expect(report.getByText("注文3件")).toBeVisible();
    expect(report.getByText("報告で参照した手順 · poteto-mode")).toBeVisible();
    expect(report.getByText("成功の報告 · 一覧").closest("li")).toHaveAttribute("data-outcome", "reported");
    expect(report.queryByText(/コマンド正常終了|成功 2件/)).toBeNull();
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

  it("工程は実行中のカードに出し、回答が必要なカードは質問を優先する", async () => {
    await setup((s) => {
      // 仕事ごとに踏む段階が違う。#13 は実装とレビューだけの小さな仕事にする
      const small = s.tasks.find((t) => t.id === 13)!;
      small.plan = s.settings.phaseRules.filter((r) => r.phase === "implementation" || r.phase === "review");
      small.phase = "implementation";
    });
    expect(within(card(9)).queryByTitle(/^開発の段階/)).toBeNull();
    expect(within(card(13)).getByTitle("開発の段階: 実装（1/2）")).toBeInTheDocument();
    expect(within(card(16)).queryByTitle(/^開発の段階/)).not.toBeInTheDocument();
  });

  it("要対応だけ経過を明示し、通常のカードは番号から更新時刻が分かる", async () => {
    await setup((s) => {
      s.tasks.find((t) => t.id === 9)!.updatedAt = new Date(Date.now() - 5 * 60_000).toISOString();
      s.tasks.find((t) => t.id === 15)!.updatedAt = new Date(Date.now() - 3 * 3_600_000).toISOString();
    });
    expect(within(card(9)).getByText("5分前")).toBeVisible();
    expect(within(card(15)).queryByText(/3時間/)).toBeNull();
    for (const id of [9, 15]) {
      expect(within(card(id)).getByText(`#${id}`)).toHaveAttribute("title", expect.stringMatching(/\d{1,2}:\d{2} 更新$/));
    }
  });

  it("要対応の先頭の承認依頼から、上下キーで質問と行き来できる", async () => {
    await setup();
    const col = screen.getByRole("region", { name: "要対応 2件" });
    expect(within(col).getByText("承認待ち")).toBeInTheDocument();
    const approval = within(col).getByRole("button", { name: /の承認依頼を確認/ });
    const question = within(col).getByRole("button", { name: /依存ライブラリの更新/ });
    expect(col.compareDocumentPosition(screen.getByRole("region", { name: /^実行中 / })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    act(() => approval.focus());
    fireEvent.keyDown(approval, { key: "ArrowDown" });
    expect(question).toHaveFocus();
    fireEvent.keyDown(question, { key: "ArrowUp" });
    expect(approval).toHaveFocus();
  });

  it("要対応が0件なら、空の枠を出さない", async () => {
    await setup((s) => {
      s.approvals = [];
      s.tasks = s.tasks.filter((t) => t.status !== "needs_you");
    });
    expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
  });

  it("完了は初め畳まれていて、開くとタスクが見える", async () => {
    const { user } = await setup();
    expect(screen.queryByText("Issue #301 の再現手順を整理")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "完了 1件を開く" }));
    expect(screen.getByText("Issue #301 の再現手順を整理")).toBeInTheDocument();
  });

  it("承認の操作は一か所だけに表示し、詳細を行き来しても却下理由を保持する", async () => {
    const { user } = await setup();
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    await user.click(screen.getByRole("button", { name: "却下" }));
    const reason = () => screen.getByRole("textbox", { name: "却下の理由（任意）" });
    await user.type(reason(), "テストを先に");
    await user.keyboard("{Escape}");
    await user.click(screen.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));
    expect(reason()).toHaveValue("テストを先に");
    expect(screen.getByRole("dialog", { name: /#12/ }).querySelector(".drawer-status")).toHaveTextContent("承認待ち");
    expect(screen.getByRole("dialog", { name: /#12/ })).toContainElement(reason());
    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));
    expect(screen.queryByRole("textbox", { name: "却下の理由（任意）" })).toBeNull();
  });

  it("チケットの詳細で差分を確認し、並行する承認を個別に判断できる", async () => {
    const { user, client } = await setup((s) => {
      s.approvals.push({ ...s.approvals[0], id: "second", summary: "Bash: git status", input: { command: "git status" } });
    });
    const first = within(screen.getByRole("article", { name: /承認待ち.*git push/ }));
    await user.click(first.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));
    const drawer = within(screen.getByRole("dialog", { name: /#12/ }));
    await drawer.findByText("4 ファイル");
    const changes = within(drawer.getByRole("region", { name: "変更したコード" }));
    expect(drawer.getByText("承認待ち")).toBeInTheDocument();
    await user.click(changes.getByRole("button", { name: /^差分を確認/ }));
    expect(await screen.findByText("承認待ちの変更")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /行目）について実行役に質問/ })).toBeNull();
    await user.keyboard("{Escape}");
    expect(drawer.getAllByRole("article", { name: /^承認待ち/ })).toHaveLength(1);
    await user.click(drawer.getByRole("button", { name: /git status/ }));
    const status = within(drawer.getByRole("article", { name: /git status/ }));
    await user.click(status.getByRole("button", { name: "今回だけ許可" }));
    expect(callsOf(client, "decideApproval")).toEqual([["second", true, undefined]]);
    expect(drawer.queryByRole("textbox", { name: "担当へのメッセージ" })).toBeNull();
    const push = within(drawer.getByRole("article", { name: /git push/ }));
    await user.click(push.getByRole("button", { name: "却下" }));
    await user.type(push.getByRole("textbox"), "差分の確認まで");
    const reject = push.getByRole("button", { name: "却下して送信" });
    await waitFor(() => expect(reject).toBeEnabled());
    await user.click(reject);
    expect(callsOf(client, "decideApproval")[1]).toEqual(["a-1", false, "差分の確認まで"]);
    expect(drawer.getByRole("textbox", { name: "担当へのメッセージ" })).toBeInTheDocument();
  });

  it("実行を停止せずに指定ファイルの再読み込みだけを解除できる", async () => {
    const { user, client } = await setup((s) => {
      s.tasks.find((t) => t.id === 13)!.readGrants = [
        { id: "books", path: "/shop/books", uses: 3 },
        { id: "orders", path: "/shop/orders", uses: 0 },
      ];
    });
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    await user.click(screen.getByRole("button", { name: "再読み込み許可中 2件" }));
    const section = within(screen.getByRole("region", { name: "再読み込みの許可" }));
    expect(section.getByText("自動許可 3回")).toBeVisible();
    await user.click(section.getByRole("button", { name: /books/ }));
    expect(callsOf(client, "revokeRead")).toEqual([[13, "books"]]);
    expect(callsOf(client, "stopTask")).toHaveLength(0);
    expect(section.queryByText("/shop/books")).toBeNull();
    expect(section.queryByRole("button", { name: /books/ })).toBeNull();
    const remaining = section.getByRole("button", { name: /orders/ });
    expect(remaining).toBeDisabled();
    await user.click(remaining);
    expect(callsOf(client, "revokeRead")).toEqual([[13, "books"]]);
    await waitFor(() => expect(remaining).toBeEnabled());
    await user.click(remaining);
    expect(callsOf(client, "revokeRead")).toEqual([[13, "books"], [13, "orders"]]);
    expect(screen.queryByRole("region", { name: "再読み込みの許可" })).toBeNull();
    expect(screen.queryByRole("button", { name: /再読み込み許可中/ })).toBeNull();
    expect(screen.getByRole("dialog").querySelector(".drawer-title")).toHaveFocus();
  });

  it("再読み込みの許可は明示的に選んだファイルだけに適用する", async () => {
    const { user, client } = await setup((s) => {
      const input = { toolCallId: "book", belphWorkspace: { cwd: "/shop" }, belphRepeatRead: "/books/catalog.txt" };
      Object.assign(s.approvals[0], { input, summary: "書籍一覧" });
      s.approvals.push({ ...s.approvals[0], id: "second", summary: "在庫一覧",
        input: { ...input, toolCallId: "stock", belphRepeatRead: "/books/stock.txt" } });
    });
    expect(screen.getAllByRole("button", { name: /の承認依頼を確認/ })).toHaveLength(1);
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    const card = within(within(screen.getByRole("dialog")).getByRole("article", { name: /catalog.txt/ }));
    expect(card.getByText("catalog.txt")).toBeVisible();
    expect(card.getByText("catalog.txt").parentElement).toHaveTextContent("/books/catalog.txt");
    const box = card.getByRole("checkbox", { name: /再読み込みも許可/ });
    expect(box).not.toBeChecked();
    await user.click(box);
    expect(card.getByText(/別ファイルや書き込みは含みません/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: /stock.txt/ }));
    await user.click(screen.getByRole("button", { name: /catalog.txt/ }));
    const again = screen.getByRole("checkbox", { name: /再読み込みも許可/ });
    expect(again).not.toBeChecked();
    await user.click(again);
    await user.click(screen.getByRole("button", { name: "再読み込みも許可" }));
    expect(callsOf(client, "decideApproval")).toEqual([["a-1", true, undefined, true]]);
    expect(screen.getByRole("checkbox", { name: /再読み込みも許可/ })).not.toBeChecked();
  });

  it("チケットなしの承認でも交代直後の連続許可を防ぎ、却下理由を渡せるときだけ入力できる", async () => {
    const { user, client } = await setup(s => {
      const request = { ...s.approvals[0], taskId: null, requester: "secretary" };
      s.approvals = ["codex", "mcp"].map((source, i) => {
        const command = i === 0 ? "books list" : "books stock";
        return { ...request, id: source, input: { command, belphApproval: { source, action: "command", target: command } } };
      });
    });
    const allow = () => screen.getByRole("button", { name: "今回だけ許可" });
    expect(allow()).toBeDisabled();
    expect(screen.queryByRole("textbox", { name: "却下の理由（任意）" })).toBeNull();
    await waitFor(() => expect(allow()).toBeEnabled(), { timeout: 2000 });
    await user.click(allow());
    expect(allow()).toBeDisabled();
    await user.click(allow());
    expect(screen.getByRole("textbox", { name: "却下の理由（任意）" })).toBeVisible();
    expect(callsOf(client, "decideApproval")).toEqual([["codex", true, undefined]]);
  });

  it("承認の許可は decideApproval(id, true) を呼ぶ", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    await user.click(screen.getByRole("button", { name: "今回だけ許可" }));
    expect(callsOf(client, "decideApproval")).toEqual([["a-1", true, undefined]]);
    await waitFor(() => expect(screen.queryByText("承認待ち")).not.toBeInTheDocument());
  });

  it("承認の却下は理由を添えて decideApproval(id, false, 理由) を呼ぶ", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /の承認依頼を確認/ }));
    await user.click(screen.getByRole("button", { name: "却下" }));
    await user.type(screen.getByRole("textbox", { name: "却下の理由（任意）" }), "push は自分でやる");
    await user.click(screen.getByRole("button", { name: "却下して送信" }));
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

  it("PR 1本＝1行に状態と指摘を集約し、要判断の PR から表示する", async () => {
    const { user } = await openPr();
    expect(viewButton("PR")).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("list", { name: "様子ごとの PR 数" })).toBeNull();
    const rows = within(screen.getByRole("list", { name: "PR ごとの状態" })).getAllByRole("listitem");
    // 人が判断する PR が上。どの PR か分かるようタイトルを出し、タスクの文言（求めていること）は行に出さない
    expect(within(rows[0]).getByText("api#110")).toBeInTheDocument();
    expect(within(rows[0]).getByText("要判断")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "api#120 のレビュー結果を見る" })).toHaveTextContent("マージ前に確認");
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

  it("レビューの相談は人が決める内容を先に示し、対象の仕事を指定して相談できる", async () => {
    const { user, client } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    await user.click(screen.getByRole("button", { name: /^#35 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#35/ }));
    const question = await drawer.findByText("強制アップデートの時期は人が決める", { selector: ".brief-check span" });
    expect(question).toBeVisible();
    expect(question.compareDocumentPosition(drawer.getByText(/対応案 · 旧版向けに既定値/)) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(drawer.queryByText(/開発ビューでレビュー/)).toBeNull();
    await user.click(drawer.getByRole("button", { name: "対応方針をアシスタントに相談" }));
    expect(screen.getByRole("textbox", { name: "アシスタントへのメッセージ" })).toHaveAccessibleDescription(/^#35 .+/);
    expect(input()).toHaveValue("");
    expect(screen.getByRole("button", { name: "送信" })).toBeDisabled();
    expect(input()).toHaveFocus();
    expect(callsOf(client, "sendChat")).toEqual([]);
  });

  it("手動判定は PR と未解決の指摘を確認し、表示した結果を指定して確定する", async () => {
    const { user, client } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    const { tasks } = await client.getSnapshot();
    const head = "1b7e3f0" + "a".repeat(33);
    client.checks.gates.find(g => g.taskId === 35)!.head = head;
    // 検品報告は短縮 SHA でも、確定時にはゲートの完全な SHA を渡す。
    client.checks.checks.filter(c => c.taskId === 35).forEach(c => { c.head = head.slice(0, 7); });
    await act(async () => client.emit("tasks-changed", tasks));
    await user.click(screen.getByRole("button", { name: /^#35 / }));
    const drawer = within(screen.getByRole("dialog"));
    expect(drawer.queryByLabelText("チケットの操作")).toBeNull();
    expect(drawer.queryByText("完了にする")).toBeNull();
    await user.click(await drawer.findByRole("button", { name: "マージ可と判定…" }));
    const confirm = drawer.getByRole("region", { name: "マージ可の判定を確認" });
    expect(confirm).toHaveTextContent("api#110 · 1b7e3f0");
    expect(drawer.queryByRole("button", { name: "対応方針をアシスタントに相談" })).toBeNull();
    expect(confirm).toHaveTextContent("要修正 1件、人の確認 1件");
    expect(confirm).toHaveTextContent("PR はマージされません");
    expect(within(confirm).getByRole("button", { name: "キャンセル" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(confirm).not.toBeInTheDocument();
    expect(callsOf(client, "completeTask")).toEqual([]);
    await user.click(drawer.getByRole("button", { name: "マージ可と判定…" }));
    await user.click(drawer.getByRole("button", { name: "マージ可と記録" }));
    expect(callsOf(client, "completeTask")).toEqual([[35, {
      head, checkId: 3, status: "needs_you", updatedAt: tasks.find(t => t.id === 35)!.updatedAt,
    }]]);
    expect(drawer.queryByRole("button", { name: "マージ可と判定…" })).toBeNull();
  });

  it("修正待ちの手動判定はメニューからのみ開き、修正の続行を確認して判定する", async () => {
    const { user, client } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    await user.click(screen.getByRole("button", { name: /^#32 / }));
    const drawer = within(screen.getByRole("dialog"));
    expect(await drawer.findByRole("button", { name: "マージ可と判定…" })).not.toBeVisible();
    await user.click(drawer.getByLabelText("チケットの操作"));
    expect(drawer.queryByRole("button", { name: "完了にする" })).toBeNull();
    await user.click(await drawer.findByRole("button", { name: "マージ可と判定…" }));
    expect(drawer.getByText(/修正 #41 は続行/)).toBeVisible();
    expect(callsOf(client, "completeTask")).toEqual([]);
    await user.click(drawer.getByRole("button", { name: "マージ可と記録" }));
    expect(callsOf(client, "completeTask")).toEqual([[32, expect.objectContaining({ head: "77d0e2a", checkId: 2, status: "blocked" })]]);
  });

  it("判定の確認中に結果や承認依頼が変われば確定操作を閉じ、前の push では判定できない", async () => {
    const { user, client } = await setup(s => { s.tasks.push(...demoFactoryTasks()); });
    const { tasks, approvals } = await client.getSnapshot();
    await user.click(screen.getByRole("button", { name: /^#35 / }));
    const drawer = within(screen.getByRole("dialog"));
    await user.click(await drawer.findByRole("button", { name: "マージ可と判定…" }));
    client.checks.gates.find(g => g.taskId === 35)!.checkId = 99;
    await act(async () => client.emit("tasks-changed", tasks));
    await waitFor(() => expect(drawer.queryByRole("button", { name: "マージ可と記録" })).toBeNull());
    await user.click(drawer.getByRole("button", { name: "マージ可と判定…" }));
    await act(async () => client.emit("approvals-changed", [{ ...approvals[0], taskId: 35 }]));
    expect(drawer.queryByRole("button", { name: /マージ可と/ })).toBeNull();
    const arrived = drawer.getByRole("button", { name: "今回だけ許可" });
    expect(arrived).toBeVisible();
    expect(arrived).toBeDisabled();
    client.checks.checks.filter(c => c.taskId === 35).forEach(c => { c.stale = true; });
    await act(async () => client.emit("approvals-changed", []));
    expect(await drawer.findByText(/再確認待ち/)).toBeVisible();
    expect(drawer.queryByRole("button", { name: /マージ可と/ })).toBeNull();
    expect(callsOf(client, "completeTask")).toEqual([]);
  });

  it("PR で確認した指摘は詳細を開き直さず相談に移る", async () => {
    const { user, client } = await openPr();
    await user.click(screen.getByRole("button", { name: "対応方針を相談" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("textbox", { name: "アシスタントへのメッセージ" })).toHaveAccessibleDescription(/^#35 .+/);
    expect(input()).toHaveValue("");
    expect(input()).toHaveFocus();
    expect(callsOf(client, "sendChat")).toEqual([]);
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
    expect(within(rowsOf("進行中の仕事")[0]).getByText("PR #482 のレビュー指摘に対応")).toBeInTheDocument();

    // 行を開くと、段階ごと・項目ごとの結果と根拠が出る
    await user.click(cell("#9 依存ライブラリの更新（要対応）の受け入れ要件を見る"));
    const checks = screen.getByRole("region", { name: "#9 の受け入れ要件" });
    expect(within(checks).getByText("人の確認が要る項目が 1 項目あります")).toBeInTheDocument();
    expect(within(checks).getByText("今の段階: 詳細要件（1/4 段階が済み）")).toBeInTheDocument();
    expect(within(checks).getByText("人が確認すること")).toBeInTheDocument();
    expect(within(checks).getByText("メジャー更新を含めるかを決める")).toBeInTheDocument();
    // 並びは上の段階ボタンに集約し、下には選んだ段階の根拠だけを出す。
    expect(within(checks).queryByRole("listitem", { name: "要求整理: 済み" })).toBeNull();
    await user.click(cell("#9 要求整理: 済み（1/1）"));
    expect(within(checks).getByRole("listitem", { name: "要求整理: 済み" })).toBeVisible();
    await user.click(cell("#9 実装: これから"));
    expect(within(checks).getByRole("listitem", { name: "実装: これから" })).toBeVisible();
    // まだ確かめていない項目は、確かめ方を出す
    expect(within(checks).getAllByText("まだ確かめていません").length).toBeGreaterThan(0);

    await user.click(screen.getByRole("button", { name: "回答する #9" }));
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

  it("段階未決定でも実行中なら進行中の仕事に並び、詳細から段階を指定できる", async () => {
    const { client, user } = await openDev((s) => {
      s.tasks.find((t) => t.id === 13)!.plan = null;
    });
    await user.click(within(screen.getByRole("list", { name: "進行中の仕事" })).getByRole("button", { name: /^#13 .*（実行中）の詳細を開く$/ }));
    const drawer = screen.getByRole("dialog", { name: /#13/ });
    expect(within(drawer).getByText(/まだ決まっていません。決まるまで実行役は着手しません/)).toBeInTheDocument();
    // 型から足し、その仕事だけの段階も書いて足す
    await user.click(within(drawer).getByRole("button", { name: "段階を決める" }));
    const editor = within(drawer).getByRole("region", { name: "この仕事の段階" });
    await user.selectOptions(within(editor).getByRole("combobox", { name: "型から段階を足す" }), "実装");
    await user.selectOptions(await within(editor).findByRole("combobox", { name: "実装の pstack 手順" }), "playbook-feature");
    await user.click(within(editor).getByRole("button", { name: "段階を書いて足す" }));
    const name = within(editor).getByRole("textbox", { name: "段階の名前" });
    await user.clear(name);
    await user.type(name, "数字の突き合わせ");
    await user.click(within(editor).getByRole("button", { name: "項目を追加" }));
    await user.type(within(editor).getByRole("textbox", { name: "項目1の名前" }), "先週の値と一致する");
    await user.click(within(editor).getByRole("button", { name: "保存" }));

    const [taskId, plan] = callsOf(client, "setTaskPlan")[0] as [number, PhaseRule[]];
    expect(taskId).toBe(13);
    expect(plan[0].pstackPlaybook).toBe("playbook-feature");
    expect(plan[1].pstackPlaybook).toBeUndefined();
    expect(plan.map((r) => [r.label, r.verifier, r.acceptance.map((a) => a.title)])).toEqual([
      ["実装", "worker", ["テストと lint が通る"]],
      ["数字の突き合わせ", "worker", ["先週の値と一致する"]],
    ]);
    // 決めた並びで、開発ビューの行になる
    await user.click(within(drawer).getByRole("button", { name: "詳細を閉じる" }));
    expect(stepsOf(13)).toEqual(["実装", "数字の突き合わせ"]);
    expect(within(screen.getByRole("list", { name: "進行中の仕事" })).getByText("週次レポートの下書き")).toBeVisible();
  });

  it("仕事の段階は、詳細から並べ替える・消すことができる（型は変わらない）", async () => {
    const { client, user } = await openDev();
    await user.click(cell("#9 依存ライブラリの更新（要対応）の受け入れ要件を見る"));
    await user.click(screen.getByRole("button", { name: "回答する #9" }));
    const drawer = screen.getByRole("dialog", { name: /#9/ });
    await user.click(within(drawer).getByText("チケット情報と段階"));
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
    await user.click(within(drawer).getByRole("button", { name: "詳細を閉じる" }));
    expect(stepsOf(9)).toEqual(["詳細要件", "レビュー", "実装"]);
    expect(callsOf(client, "updateSettings")).toEqual([]);
  });

  it("開発のチケットが出した PR のレビューは、その仕事の段階として同じ行に載る。仕事の無い PR は開発ビューに出さない", async () => {
    await openDev(withPrs);
    // 開発のチケット #12 の行に、その PR（app#482）のレビューが載る
    expect(cell("#12 レビュー: 進行中（0/6）")).toHaveTextContent("レビュー待ち");
    expect(within(cell("#12 PR #482 のレビュー指摘に対応（承認待ち）の受け入れ要件を見る")).getByText("app#482")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^#37 / })).not.toBeInTheDocument();
    // 仕事の無い PR（レビューのチケットだけ）は PR ビューで見る
    for (const id of [31, 32, 33, 34, 35, 36]) expect(screen.queryByRole("list", { name: `#${id} が踏む段階` })).not.toBeInTheDocument();
    expect(screen.queryByText("api#110")).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "完了した仕事" })).not.toBeInTheDocument();
  });

  it("実行役が担当する型にだけインストール済みの pstack 手順を指定できる", async () => {
    const { client, user } = await openDev();
    await user.click(screen.getByRole("button", { name: "段階の型（6）" }));
    const editor = within(screen.getByRole("region", { name: "段階の型" }));
    await user.click(editor.getByRole("tab", { name: /実装/ }));
    const select = await editor.findByRole("combobox", { name: "実装の pstack 手順" });
    expect(select).toHaveValue("");
    await user.selectOptions(select, "playbook-feature");
    await user.click(editor.getByRole("tab", { name: /レビュー/ }));
    expect(editor.queryByRole("combobox", { name: /pstack 手順/ })).toBeNull();
    await user.click(editor.getByRole("button", { name: "保存" }));
    const saves = callsOf(client, "updateSettings");
    const [patch] = saves[saves.length - 1];
    const rules = (patch as { phaseRules: PhaseRule[] }).phaseRules;
    expect(rules.find(r => r.phase === "implementation")?.pstackPlaybook).toBe("playbook-feature");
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
  it("上下キーは要対応の次にブロックを開けるようにする", async () => {
    const { user, client } = await setup();
    const cards = within(screen.getByRole("region", { name: /^要対応/ })).getAllByRole("button", { name: /の詳細を開く/ });
    cards[cards.length - 1].focus();
    await user.keyboard("{ArrowDown}");
    expect(within(screen.getByRole("region", { name: /^ブロック/ })).getAllByRole("button", { name: /の詳細を開く/ })[0]).toHaveFocus();
    expect(callsOf(client, "moveTask")).toEqual([]);
  });

  it("根拠・影響を比較し、選択した回答に補足してから送る", async () => {
    const { user, client } = await setup();
    const card = screen.getByRole("button", { name: /#9 依存ライブラリの更新/ });
    expect(within(card).getByText("推奨 · 今回は小規模な更新のみ")).toBeInTheDocument();
    await user.click(card);
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(drawer.getByLabelText("実行役の報告")).toHaveTextContent("返品のテストが2件失敗");
    expect(drawer.getByText(/対象を確定し/)).toBeInTheDocument();
    const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "注文も確認");
    const recommended = drawer.getByRole("button", { name: /今回は小規模な更新のみ/ });
    await user.click(recommended);
    expect(box).toHaveValue("今回は小規模な更新のみ\n注文も確認");
    expect(recommended).toHaveAttribute("aria-pressed", "true");
    await user.click(drawer.getByRole("button", { name: /メジャー更新も含める/ }));
    expect(box).toHaveValue("メジャー更新も含める\n注文も確認");
    expect(callsOf(client, "messageTask")).toEqual([]);
    await user.click(drawer.getByRole("button", { name: "回答して再開" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "メジャー更新も含める\n注文も確認", "needs_you"]]);
    expect(drawer.queryByLabelText("実行役の報告")).not.toBeInTheDocument();
    expect(await drawer.findByText("指示を受けて再開", { selector: ".drawer-focus-text" })).toBeVisible();
    expect(drawer.queryByText(/^要判断/)).toBeNull();
    expect(drawer.queryByText(/確認事項 · メジャー更新/)).toBeNull();
  });

  it("回答中に新しい質問が届いたら下書きを保持して送信を止める", async () => {
    const { user, client } = await setup();
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "今週中でお願いします");
    const { tasks } = await client.getSnapshot();
    const t = tasks.find((t) => t.id === 9)!;
    t.needs = "追加テストを含めますか";
    t.brief = null;
    act(() => client.emit("tasks-changed", tasks));
    expect(box).toHaveValue("今週中でお願いします");
    expect(drawer.getByRole("button", { name: "回答して再開" })).toBeDisabled();
    expect(drawer.queryByRole("group", { name: "回答案" })).not.toBeInTheDocument();
    await user.click(drawer.getByRole("button", { name: "下書きを引き継ぐ" }));
    expect(drawer.getByRole("button", { name: "回答して再開" })).toBeEnabled();
    expect(callsOf(client, "messageTask")).toEqual([]);
  });

  it("未送信と受信未確認を区別し、後の会話があっても一件ずつ確認できる", async () => {
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 9)!;
      task.missedInstructions = [2, 3];
      task.uncertainInstructions = [1];
    });
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, kind: "uncertain_instruction", at: new Date().toISOString(), text: "注文を確認" },
      { id: 2, taskId, kind: "missed_instruction", at: new Date().toISOString(), text: "在庫を確認" },
      { id: 3, taskId, kind: "missed_instruction", at: new Date().toISOString(), text: "出荷を確認" },
      { id: 4, taskId, kind: "worker_reply", at: new Date().toISOString(), text: "別件の返答" },
    ];
    await user.click(screen.getByRole("button",{ name: /^#9 / }));
    expect(screen.getByRole("button", {name:/^#9 /})).toHaveTextContent("未送信 2件 · 受信未確認 1件");
    const panel = within(await screen.findByRole("region", { name: "指示の送信を確認" }));
    const [uncertain, first, second] = panel.getAllByRole("article");
    expect(uncertain).toHaveTextContent("注文を確認");
    expect(within(uncertain).queryByText("未送信の文を使う")).toBeNull();
    await user.click(within(first).getByText("未送信の文を使う"));
    expect(screen.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("在庫を確認");
    expect(within(second).queryByText("未送信の文を使う")).toBeNull();
    await user.click(within(first).getByText("確認済みにする"));
    expect(callsOf(client, "acknowledgeDeliveryIssue")).toEqual([[9, 2]]);
    expect(panel.queryByText("在庫を確認")).toBeNull();
    expect(panel.getByText("出荷を確認")).toBeVisible();
    expect(screen.getByRole("button",{name:/^#9 /})).toHaveTextContent("未送信 1件 · 受信未確認 1件");
    await user.click(within(uncertain).getByText("確認済みにする"));
    await user.click(within(second).getByText("確認済みにする"));
    expect(screen.queryByRole("region", { name: "指示の送信を確認" })).toBeNull();
    expect(screen.queryByText(/未送信または受信未確認/)).toBeNull();
    expect(screen.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("在庫を確認");
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("未送信の工程別の質問は手順指定も下書きに戻し、再送は手動で行う", async () => {
    const { client, user } = await setup(s => {
      s.settings.pstack = true;
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        status: "running", executor: "background", pstackActive: true, missedInstructions: [7],
        sessionId: "opencode:inventory",
      });
    });
    const text = "「在庫を集計」について\npstack の why を参照して、判断の根拠を教えてください。";
    client.getTaskEvents = async taskId => [{ id: 7, taskId, kind: "missed_instruction",
      requestedGuide: "why", text, at: new Date().toISOString() }];
    await user.click(screen.getByRole("button", { name: /^#13 .*（実行中）/ }));
    const drawer = within(screen.getByRole("dialog", { name: /#13/ }));
    await user.click(await drawer.findByText("未送信の文を使う"));
    expect(drawer.getByText("why")).toBeVisible();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    await user.click(drawer.getByRole("button", { name: "追加指示を送る" }));
    expect(callsOf(client, "messageTask")).toEqual([[13, text, "running", "why"]]);
  });

  it("同名の並行操作は開始番号でまとめ、失敗と取消の所要時間を履歴で確認できる", async () => {
    const { client, user } = await setup();
    const at = (s: number) => new Date(1730000000000 + s * 1000).toISOString();
    const base = { taskId: 9, text: "注文を集計" };
    client.getTaskEvents = async () => [
      { ...base, id: 1, kind: "tool", at: at(0) },
      { ...base, id: 2, kind: "tool", at: at(10) },
      { ...base, id: 3, kind: "tool_failed", at: at(14), toolStartId: 2, toolStartedAt: at(10) },
      { ...base, id: 4, kind: "tool_end", at: at(62), toolStartId: 1, toolStartedAt: at(0) },
      { ...base, id: 6, kind: "tool_cancelled", at: at(80), toolStartId: 5, toolStartedAt: at(79) },
    ];
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const panel = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(await panel.findByText("操作失敗 · 注文を集計")).toHaveTextContent("開始 · 4秒");
    expect(panel.getByText("操作終了 · 注文を集計")).toHaveTextContent("開始 · 1分2秒");
    expect(panel.getByText("操作取消 · 注文を集計")).toHaveTextContent("開始 · 1秒");
    expect(panel.queryByText("操作開始 · 注文を集計")).toBeNull();
    await user.click(panel.getByText("作業履歴"));
    await user.click(panel.getByRole("button", { name: "表示中の操作失敗・取消に絞る（2件）" }));
    expect(panel.queryByText("操作終了 · 注文を集計")).toBeNull();
    expect(panel.getByText("操作失敗 · 注文を集計")).toBeVisible();
    await user.click(panel.getByRole("button", { name: "前後の記録も表示" }));
    expect(panel.getByText("操作終了 · 注文を集計")).toBeVisible();
  });

  it("別の操作が動いていても終了未確認の長い操作を選んで質問できる", async () => {
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId: "opencode:inventory", activity: "2件 · 新着を確認",
        activeOperations: [
          { label: "在庫を照合", startedAt: new Date(Date.now() - 700000).toISOString(), longRunning: true },
          { label: "新着を確認", startedAt: new Date().toISOString(), longRunning: false },
        ],
      });
    });
    const card = screen.getByRole("button", { name: /^#13 / });
    expect(card).toHaveAccessibleDescription(/10分以上終了未確認 · 1件/);
    expect(card).not.toHaveAccessibleDescription(/実行役の更新なし/);
    await user.click(card);
    const panel = within(screen.getByRole("region", { name: "状況と次の一手" }));
    await user.click(panel.getByText("終了未確認の操作 · 2件（10分以上 1件）"));
    expect(panel.getByText("在庫を照合")).toBeVisible();
    expect(panel.getByText("新着を確認")).toBeVisible();
    await user.click(panel.getByRole("button", { name: "1件目の操作について下書き" }));
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    expect((box as HTMLTextAreaElement).value).toContain("在庫を照合");
    expect(panel.queryByRole("button", { name: /件目の操作について下書き/ })).toBeNull();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "追加指示を送る" }));
    expect(callsOf(client, "messageTask")).toEqual([[13, expect.stringContaining("再実行は不要"), "running"]]);
  });

  it("更新が途絶えた時は終了未確認の操作を示し、終了した操作を履歴で区別できる", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 9)!, {
        status: "running", needs: null, activity: "在庫を照合",
        quietSince: new Date(Date.now() - 700000).toISOString(),
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async () => [
      { id: 5, taskId: 9, kind: "tool", text: "注文を集計", at },
      { id: 6, taskId: 9, kind: "tool_end", text: "注文を集計", at },
    ];
    const card = screen.getByRole("button", { name: /#9 依存ライブラリの更新/ });
    expect(card).toHaveAccessibleDescription(/終了未確認.*在庫を照合/);
    await user.click(card);
    const panel = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(panel.getByText("終了未確認の操作")).toBeVisible();
    expect(panel.getByText(/処理中の可能性あり/)).toBeVisible();
    await user.click(await panel.findByText("作業履歴"));
    expect(await panel.findByText("操作終了 · 注文を集計")).toBeVisible();
    expect(panel.getByText("操作開始 · 注文を集計")).toBeVisible();
  });

  it("実行役が参照した当時の回答と理由を確認し、再確認の依頼を編集して送れる", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 9)!, { status: "running", needs: null, sessionId: "opencode:books" });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id: 4, taskId, at, kind: "answer_continued", text: "以前の記録" },
      { id: 6, taskId, at, kind: "answer_continued", text: "対象の棚は？ — 入荷済み", reviewedAnswer: {
        id: 5, at, question: "対象の棚は？", answer: "1番で", reason: "入荷済み", superseded: true,
        report: { evidence: "集計前", nextStep: null, choices: [{ label: "上段", consequence: "書籍のみ", recommended: true }] },
      } },
      { id: 7, taskId, at, kind: "note", text: "自分: 下段", answeredQuestion: "対象の棚は？" },
    ];
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const summary = await screen.findByText("過去の回答で続行した理由 · 直近1件");
    await user.click(summary);
    const history = within(summary.closest("details")!);
    expect(history.getByText("続行理由 · 入荷済み")).toBeVisible();
    expect(history.getByText("1番で")).toBeVisible();
    expect(history.getByText(/新しい回答があります/)).toBeVisible();
    expect(history.queryByText("下段")).toBeNull();
    await user.click(history.getByText("回答時の判断材料"));
    expect(history.getByText("1. 上段（当時の推奨） · 書籍のみ")).toBeVisible();
    await user.click(history.getByText("この判断の再確認を下書きに入れる"));
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    const box = screen.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    expect(history.queryByText("この判断の再確認を下書きに入れる")).toBeNull();
    await user.type(box, "訂正後の範囲も確認。");
    await user.click(screen.getByRole("button", { name: "追加指示を送る" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, expect.stringMatching(/対象の棚は？.*訂正後の範囲も確認。/), "running"]]);
  });

  it("実行役から更新がない時はカードで分かり、中断せずに進捗を聞ける", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 9)!, {
        status: "running", needs: null, sessionId: "opencode:books",
        activity: "", quietSince: new Date(Date.now() - 700000).toISOString(),
      });
    });
    const card = screen.getByRole("button", { name: /#9 依存ライブラリの更新/ });
    expect(card).toHaveAccessibleDescription(/実行役の更新なし/);
    await user.click(card);
    const panel = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(panel.getByText("10分以上、実行役の更新なし")).toBeVisible();
    expect(panel.getByText(/終了待ちの操作なし/)).toBeVisible();
    const ask = { name: "進捗を聞く" };
    await user.click(panel.getByRole("button", ask));
    const box = panel.getByRole("textbox", { name: "担当へのメッセージ" }) as HTMLTextAreaElement;
    expect(box).toHaveFocus();
    const question = box.value;
    expect(question).toMatch(/中断せず.*直近の結果.*待機理由.*次の予定/);
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    expect(panel.queryByRole("button", ask)).toBeNull();
    const send = panel.getByRole("button", { name: "追加指示を送る" });
    await user.click(send);
    expect(await panel.findByText("送信待ち 1 件")).toBeVisible();
    expect(panel.getByText(question)).toBeVisible();
    expect(panel.queryByRole("button", ask)).toBeNull();
    await user.click(box);
    await user.paste(" " + question + " ");
    expect(send).toBeDisabled();
    expect(panel.getByText("同じ内容が送信待ちです。")).toBeVisible();
    await user.keyboard("{Control>}{Enter}{/Control}");
    expect(callsOf(client, "messageTask")).toEqual([[9, question, "running"]]);
    await user.clear(box);
    await user.click(panel.getByRole("button", {name:"取り消す"}));
    expect(await panel.findByRole("button", ask)).toBeVisible();
    expect(callsOf(client, "stopTask")).toHaveLength(0);
  });

  it("進捗の質問は別の指示があっても送れ、編集で同文に重ねられない", async () => {
    const { client, user } = await setup(s => {
      s.tasks.find(t => t.id === 13)!.quietSince = new Date(Date.now() - 720000).toISOString();
    });
    await user.click(screen.getByRole("button", {name:/^#13 /}));
    const panel = within(screen.getByRole("dialog", {name:/#13/}));
    const box = panel.getByRole("textbox", {name:"担当へのメッセージ"}) as HTMLTextAreaElement;
    const send = panel.getByRole("button", {name:"追加指示を予約"});
    await user.type(box,"店頭分を除外");
    await user.click(send);
    const other = (await panel.findByText("店頭分を除外")).closest<HTMLElement>("[data-instruction-id]")!;
    await user.click(panel.getByRole("button", {name:"進捗を聞く"}));
    const question = box.value;
    await user.click(send);
    expect(await panel.findByText("送信待ち 2 件")).toBeVisible();
    await user.click(within(other).getByRole("button", {name:"編集"}));
    const edit = panel.getByRole("textbox", {name:"編集する指示"});
    await user.clear(edit);
    await user.paste(question);
    expect(panel.getByRole("button", {name:"指示を更新"})).toBeDisabled();
    expect(callsOf(client,"editInstruction")).toHaveLength(0);
    await user.type(edit,"返品も確認");
    expect(panel.getByRole("button", {name:"指示を更新"})).toBeEnabled();
  });

  it("進捗の質問を送信中・受信未確認・返答待ちには重ねず、別の文は送れる", async () => {
    const { client, user } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        sessionId:"codex:books", quietSince:new Date(Date.now() - 720000).toISOString(),
      });
    });
    const ticket = () => screen.getByRole("button", {name:/^#13 /});
    await user.click(ticket());
    const panel = () => within(screen.getByRole("dialog", {name:/#13/}));
    const ask = () => panel().queryByRole("button", {name:"進捗を聞く"});
    const send = () => panel().getByRole("button", {name:"追加指示を送る"});
    const box = () => panel().getByRole("textbox", {name:"担当へのメッセージ"}) as HTMLTextAreaElement;
    await user.click(ask()!);
    const text = box().value;
    await user.click(send());
    expect(await panel().findByText("送信待ち 1 件")).toBeVisible();
    const { tasks } = await client.getSnapshot();
    const task = tasks.find(t => t.id === 13)!;
    const instruction = { id:task.instructionQueue![0].id, taskId:task.id, text, at:task.updatedAt };
    const update = (state: Partial<typeof task>) => {
      Object.assign(task,state);
      act(() => client.emit("tasks-changed",structuredClone(tasks)));
    };
    client.getTaskEvents = async () => [{...instruction,kind:"steering_instruction"}];
    update({ instructionQueue:[{id:instruction.id,kind:"steering_instruction"}] });
    expect(await panel().findByText("Codex に送信中")).toBeVisible();
    expect(ask()).toBeNull();
    client.getTaskEvents = async () => [{...instruction,kind:"uncertain_instruction"}];
    update({ instructionQueue:[], uncertainInstructions:[instruction.id] });
    expect(await panel().findByText(/実行役の受信を確認できませんでした/)).toBeVisible();
    expect(ask()).toBeNull();
    client.getTaskEvents = async () => [{...instruction,kind:"instruction",awaitingReply:true}];
    update({ uncertainInstructions:[], awaitingReplies:1 });
    expect(await panel().findByText("自分 · 送信済み・返答待ち")).toBeVisible();
    expect(ask()).toBeNull();
    await user.click(panel().getByRole("button", {name:"詳細を閉じる"}));
    await user.click(ticket());
    expect(await panel().findByText(text)).toBeVisible();
    expect(ask()).toBeNull();
    await user.click(box());
    await user.paste(text);
    await user.keyboard("{Control>}{Enter}{/Control}");
    expect(send()).toBeDisabled();
    expect(callsOf(client,"messageTask")).toHaveLength(1);
    await user.clear(box());
    await user.type(box(),"先に返品分を確認");
    expect(send()).toBeEnabled();
    await user.clear(box());
    const replyId = instruction.id + 1;
    client.getTaskEvents = async () => [
      {...instruction,kind:"instruction",replyEventId:replyId},
      {...instruction,id:replyId,kind:"worker_reply",text:"残り3冊です"},
    ];
    update({ awaitingReplies:0,quietSince:undefined });
    expect(await panel().findByText("残り3冊です")).toBeVisible();
    expect(ask()).toBeNull();
    update({quietSince:instruction.at});
    expect(ask()).toBeVisible();
  });

  it.each(["Codex", "OpenCode"])("実行中の %s は直接送信を案内し、受信未確認の文を自動再送しない", async (provider) => {
    const { client, user } = await setup((s) => {
      const t = s.tasks.find((item) => item.id === 9)!;
      Object.assign(t, { status: "running", needs: null, sessionId: `${provider.toLowerCase()}:books` });
    });
    client.getTaskEvents = async () => [
      { id: 1, taskId: 9, kind: "uncertain_instruction", at: new Date().toISOString(), text: "売上も確認" },
      { id: 2, taskId: 9, kind: "steering_instruction", at: new Date().toISOString(), text: "在庫も確認" },
    ];
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(await drawer.findByText(`${provider} に送信中`)).toBeInTheDocument();
    expect(drawer.getByText(/受信を確認できませんでした/)).toBeInTheDocument();
    expect(drawer.getByText("売上も確認")).toBeInTheDocument();
    expect(drawer.queryByRole("button", { name: "取り消す" })).not.toBeInTheDocument();
    expect(drawer.getByRole("button", { name: "追加指示を送る" })).toBeDisabled();
    expect(callsOf(client, "messageTask")).toEqual([]);
  });

  it("再開した実行役の新しい計画が届くまでは前回の未完了項目を閲覧だけにする", async () => {
    const { client, user } = await setup((s) => {
      const t = s.tasks.find((item) => item.id === 9)!;
      t.status = "running";
      t.needs = null;
      t.previousSteps = [
        { text: "集計", status: "completed" }, { text: "照合", status: "inProgress" },
        { text: "報告", status: "pending" }, { text: "印刷", status: "cancelled" },
      ];
    });
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    await user.click(drawer.getByText("前回の計画 · 未完了の記載 2件"));
    expect(drawer.getByText("集計")).toBeVisible();
    expect(drawer.queryByRole("button", { name: "照合について指示" })).toBeNull();
    const { tasks } = await client.getSnapshot();
    const task = tasks.find((item) => item.id === 9)!;
    task.previousSteps = [];
    task.workerSteps = [{ text: "再確認", status: "inProgress" }];
    act(() => client.emit("tasks-changed", tasks));
    expect(drawer.queryByText(/前回の計画/)).toBeNull();
    await user.click(drawer.getByText(/実行役の計画/));
    expect(drawer.getByRole("button", { name: "再確認について指示" })).toBeVisible();
  });

  it("順不同の返答には対象の指示を添え、後から送った未回答の質問と区別する", async () => {
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        unreadReplies: { firstId: 3, lastId: 3, count: 1, preview: "残り3冊" }, awaitingReplies: 1,
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, at, kind: "instruction", text: "在庫は？", replyEventId: 3 },
      { id: 2, taskId, at, kind: "instruction", text: "入荷日は？", awaitingReply: true },
      { id: 3, taskId, at, kind: "worker_reply", text: "残り3冊" },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    const quote = thread.getByLabelText("返答先の指示");
    expect(thread.getByText("在庫は？")).toBeVisible();
    expect(quote).toHaveTextContent("在庫は？");
    expect(quote).not.toHaveTextContent("入荷日は？");
    expect(thread.getByText("自分 · 送信済み・返答待ち").parentElement).toHaveTextContent("入荷日は？");
    expect(thread.getByText("残り3冊").parentElement).toContainElement(quote);
    expect(callsOf(client,"readReplies")).toHaveLength(0);
  });

  it("工程をまたぐまとめ返答は一度だけ表示し、各工程から対応する質問に移動する", async () => {
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        workerSteps: [{ text: "在庫集計", status: "completed" }, { text: "出荷確認", status: "inProgress" }],
        stepMessages: [
          { index: 0, id: 1, kind: "instruction", replyEventId: 3 },
          { index: 1, id: 2, kind: "instruction", replyEventId: 3 },
        ],
        unreadReplies: { firstId: 3, lastId: 3, count: 1, preview: "残り3冊、明日出荷" },
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, at, kind: "instruction", text: "在庫は？", replyEventId: 3 },
      { id: 2, taskId, at, kind: "instruction", text: "発送日は？", replyEventId: 3 },
      { id: 3, taskId, at, kind: "worker_reply", text: "残り3冊、明日出荷" },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#13/ }));
    const notice = drawer.getByText("未読の返答 · 在庫集計 ほか1項目");
    await user.click(notice);
    const plan = within(notice.closest("details")!);
    const thread = within(await drawer.findByRole("region", { name: "担当とのやりとり" }));
    const answer = thread.getByText("残り3冊、明日出荷").parentElement!;
    for (const [step, question] of [["在庫集計", "在庫は？"], ["出荷確認", "発送日は？"]]) {
      const row = within(plan.getByText(step).closest("li")!);
      await user.click(row.getByRole("button", { name: "未読の返答" }));
      const text = drawer.getByText(question);
      expect(text.parentElement).toHaveFocus();
      expect(answer).toContainElement(text);
    }
    expect(plan.queryByText("残り3冊、明日出荷")).toBeNull();
    expect(callsOf(client, "readReplies")).toHaveLength(0);
  });

  it("計画の各作業で送信状況とまとめ返答を確認しても自動では既読にしない", async () => {
    const { user, client } = await setup(s => {
      Object.assign(s.tasks.find(t => t.id === 13)!, {
        workerSteps: [
          { text: "棚卸し", status: "completed" },
          { text: "価格照合", status: "inProgress" },
          { text: "伝票発行", status: "pending" },
        ],
        stepMessages: [
          { index: 0, id: 1, kind: "instruction", replyEventId: 3 },
          { index: 0, id: 2, kind: "instruction", replyEventId: 3 },
          { index: 1, id: 4, kind: "instruction", replyEventId: null },
          { index: 2, id: 5, kind: "pending_instruction", replyEventId: null },
          { index: 2, id: 6, kind: "pending_instruction", replyEventId: null },
        ],
        instructionQueue: [
          { id: 5, kind: "pending_instruction", revision: 1 },
          { id: 6, kind: "pending_instruction", revision: 0 },
        ],
        unreadReplies: { firstId: 3, lastId: 3, count: 1, preview: "残り3冊" }, awaitingReplies: 1,
      });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id: 1, taskId, at, kind: "instruction", text: "入荷数は？", replyEventId: 3 },
      { id: 2, taskId, at, kind: "instruction", text: "残数は？", replyEventId: 3 },
      { id: 3, taskId, at, kind: "worker_reply", text: "残り3冊" },
      { id: 4, taskId, at, kind: "instruction", text: "税抜で確認", awaitingReply: true },
      { id: 5, taskId, at, kind: "pending_instruction", text: "古い指示", revision: 0 },
      { id: 6, taskId, at, kind: "pending_instruction", text: "伝票を二部発行", revision: 0 },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#13/ }));
    const notice = drawer.getByText("未読の返答 · 棚卸し ほか2項目");
    await user.click(notice);
    const plan = within(notice.closest("details")!);
    await user.click(await plan.findByRole("button", { name: "未読の返答（指示2件）" }));
    const thread = within(drawer.getByRole("region", { name: "担当とのやりとり" }));
    const answer = thread.getByText("残り3冊").parentElement!;
    expect(answer).toHaveFocus();
    expect(answer).toContainElement(drawer.getByText("入荷数は？"));
    expect(answer).toContainElement(drawer.getByText("残数は？"));
    expect(plan.queryByText("残り3冊")).toBeNull();
    await user.click(plan.getByRole("button", { name: "返答待ち" }));
    expect(thread.getByText("税抜で確認").parentElement).toHaveFocus();
    expect(plan.queryByText("税抜で確認")).toBeNull();
    await user.click(plan.getByRole("button", { name: /^送信待ち/ }));
    expect(drawer.getByText("伝票を二部発行").parentElement).toHaveFocus();
    expect(drawer.queryByText("古い指示")).toBeNull();
    expect(plan.getByText("最新の指示を確認中")).toBeVisible();
    await user.click(drawer.getByRole("button", { name: "編集" }));
    await user.type(drawer.getByRole("textbox", { name: "編集する指示" }), "する");
    await user.click(plan.getByRole("button", { name: "返答待ち" }));
    expect(drawer.getByRole("textbox", { name: "編集する指示" })).toHaveValue("伝票を二部発行する");
    expect(callsOf(client,"readReplies")).toHaveLength(0);
    const { tasks } = await client.getSnapshot();
    const task = tasks.find(t => t.id === 13)!;
    task.stepMessages = [];
    task.unreadReplies = undefined;
    act(() => client.emit("tasks-changed",tasks));
    expect(plan.queryByRole("button", { name: /未読の返答/ })).toBeNull();
  });

  it("詳細の先頭で進捗・予定・検証の問題を確認し、作業を指定して担当に指示できる", async () => {
    const { user, client } = await setup(s => {
      const task = s.tasks.find(t => t.id === 13)!;
      Object.assign(task, {
        workerSteps: [
          { text: "目録を取得", status: "completed" },
          { text: "入荷数の照合", status: "inProgress" },
          { text: "一覧を作成", status: "pending" },
        ],
        observedChecks: [{ label: "cargo test", at: task.updatedAt, failed: true, recovered: false, exitCode: 1 }],
        brief: { reportedAt: task.updatedAt, evidence: "取込済み", choices: [], nextStep: null },
      });
    });
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#13/ }));
    const plan = drawer.getByText("実行役の計画 · 作業 1/3 件完了");
    expect(plan.compareDocumentPosition(drawer.getByLabelText("実行役の報告")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(drawer.getByText("進行中 · 入荷数の照合")).toBeVisible();
    expect(drawer.getByText("予定 · 一覧を作成")).toBeVisible();
    await user.click(drawer.getByRole("button", { name: "実行失敗 · cargo test" }));
    expect(drawer.getByRole("button", { name: "検証の記録" })).toHaveFocus();
    await user.click(plan);
    await user.click(drawer.getByRole("button", { name: "一覧を作成について指示" }));
    expect(drawer.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveFocus();
    expect(drawer.getByText(/指示先 · 一覧を作成/)).toBeVisible();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("作業項目を指定して指示でき、計画が変わったら下書きを残して送信を止める", async () => {
    const { client, user } = await setup((s) => {
      const t = s.tasks.find((item) => item.id === 9)!;
      t.status = "running";
      t.needs = null;
      t.workerSteps = [
        { text: "対象を確認", status: "completed" },
        { text: "在庫を集計", status: "inProgress" },
        { text: "印刷", status: "cancelled" },
      ];
    });
    const ticket = screen.getByRole("button", { name: /#9 依存ライブラリの更新/ });
    expect(within(ticket).getByText("作業 1/2 件完了 · 在庫を集計")).toBeInTheDocument();
    await user.click(ticket);
    let drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    await user.click(drawer.getByText(/実行役の計画/));
    await user.click(drawer.getByRole("button", { name: "在庫を集計について指示" }));
    const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(box).toHaveFocus();
    await user.type(box, "書籍のみ");
    await user.click(drawer.getByRole("button", { name: "詳細を閉じる" }));
    await user.click(ticket);
    drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(drawer.getByText(/指示先 · 在庫を集計/)).toBeInTheDocument();
    await user.click(drawer.getByText(/実行役の計画/));
    const { tasks } = await client.getSnapshot();
    tasks.find((t) => t.id === 9)!.workerSteps = [{ text: "再集計", status: "inProgress" }];
    act(() => client.emit("tasks-changed", tasks));
    expect(drawer.getByRole("button", { name: "追加指示を予約" })).toBeDisabled();
    expect(drawer.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("書籍のみ");
    expect(callsOf(client, "messageTask")).toEqual([]);
    await user.click(drawer.getByRole("button", { name: "再集計について指示" }));
    await user.click(drawer.getByRole("button", { name: "追加指示を予約" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "「再集計」について\n書籍のみ", "running"]]);
  });

  it("実行役に直接回答し、実行中は次の報告への指示として残す", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
    expect(drawer.getByRole("button", { name: "回答して再開" })).toBeDisabled();
    await user.type(box, "  小さな更新のみ  ");
    await user.click(drawer.getByRole("button", { name: "回答して再開" }));
    expect(callsOf(client, "messageTask")).toEqual([[9, "小さな更新のみ", "needs_you"]]);
    expect(box).toHaveValue("");
    await user.type(box, "互換性を確認");
    await user.click(drawer.getByRole("button", { name: "追加指示を予約" }));
    expect(await drawer.findByText(/送信待ち 1 件/)).toBeInTheDocument();
    await user.click(drawer.getByRole("button", { name: "取り消す" }));
    await waitFor(() => expect(drawer.queryByText(/送信待ち 1 件/)).not.toBeInTheDocument());
    expect(callsOf(client, "withdrawInstruction")).toHaveLength(1);
    expect(drawer.getByText("自分 · 取り消し済み")).toBeInTheDocument();
    expect(callsOf(client, "sendChat")).toEqual([]);
  });

  it("回答の下書きを保ったまま検証と履歴を確認し、差分の入口を一つに絞る", async () => {
    const { user } = await setup((s) => {
      s.approvals = [];
      const t = s.tasks.find((task) => task.id === 9)!;
      t.statusChanges = [
        { at: t.updatedAt, previous: "running", current: "needs_you", reason: "対象範囲の確認" },
        { at: t.createdAt, previous: "blocked", current: "running", reason: "入荷を確認" },
      ];
      t.observedChecks = [{ label: "cargo test", at: t.updatedAt, failed: true, recovered: false, exitCode: 1 }];
    });
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const drawer = within(screen.getByRole("dialog", { name: /#9/ }));
    expect(drawer.queryByRole("navigation")).toBeNull();
    await user.click(drawer.getByText(/状態の経緯/));
    expect(drawer.getByText("入荷を確認")).toBeVisible();
    expect(drawer.getByText("対象範囲の確認")).toBeVisible();
    const box = drawer.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "在庫を優先");
    const checks = drawer.getByRole("group", { name: "検証と手順" });
    expect(checks.compareDocumentPosition(box) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await user.click(drawer.getByRole("button", { name: /実行失敗 · cargo test/ }));
    expect(within(checks).getByRole("region", { name: "検証コマンドの実行記録" })).toBeVisible();
    expect(await drawer.findAllByRole("button", { name: /差分/ })).toHaveLength(1);
    const log = await drawer.findByText("作業履歴");
    expect(log.closest("details")).not.toHaveAttribute("open");
    await user.click(log);
    expect(log.closest("details")).toHaveAttribute("open");
    expect(box).toHaveValue("在庫を優先");
  });

  it("質問が繰り返されたら最新の回答を示し、別の質問への返答は履歴で区別する", async () => {
    const { client, user } = await setup((s) => {
      s.approvals = [];
      Object.assign(s.tasks.find((t) => t.id === 9)!, { status: "needs_you", needs: "集計する倉庫は？" });
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, at, kind: "note", answeredQuestion: "集計する倉庫は？", laterAnswerId: 2, text: "自分: 東側" },
      { id: 2, taskId, at, kind: "note", answeredQuestion: "集計する倉庫は？", text: "自分: 西側" },
      { id: 3, taskId, at, kind: "note", answeredQuestion: "対象の棚は？", text: "自分: 上段" },
      { id: 4, taskId, at, kind: "worker_reply", text: "確認します" },
    ];
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("同じ質問への前回の回答")).toBeVisible();
    expect(thread.getByText("西側")).toBeVisible();
    expect(thread.queryByText("東側")).toBeNull();
    expect(thread.queryByText("上段")).toBeNull();
    await user.click(thread.getByRole("button", { name: /直近のやりとり/ }));
    expect(thread.getByText("自分 · 同じ質問に新しい回答あり")).toBeVisible();
    expect(thread.getByText("質問 · 対象の棚は？")).toBeVisible();
    expect(thread.getByText("上段")).toBeVisible();
    expect(screen.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("");
  });

  it("完了欄を開かずに複数の未読の返答と元の指示を読み、表示した返答まで既読にする", async () => {
    const { client, user } = await setup((s) => {
      const task = s.tasks.find((t) => t.id === 13)!;
      task.status = "done";
      task.unreadReplies = { firstId: 2, lastId: 4, count: 2, preview: "注文は3件です" };
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "instruction", text: "在庫は？", at, replyEventId: 2 },
      { id: 2, taskId, kind: "worker_reply", text: "残り2冊です", at },
      { id: 3, taskId, kind: "instruction", text: "注文は？", at, replyEventId: 4 },
      { id: 4, taskId, kind: "worker_reply", text: "注文は3件です", at },
      { id: 5, taskId, kind: "note", text: "自分: 次も確認", at },
    ];
    await user.click(screen.getByText("未読の返答 2件"));
    expect(screen.getByRole("dialog", { name: /#13/ })).toBeVisible();
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("在庫は？")).toBeVisible();
    expect(thread.getByText("残り2冊です")).toBeVisible();
    expect(thread.getByText("注文は？")).toBeVisible();
    expect(thread.getAllByText("実行役 · 未読")).toHaveLength(2);
    await user.click(thread.getByRole("button", { name: "返答 2件を既読にする" }));
    expect(screen.queryByText("未読の返答 2件")).toBeNull();
    expect(thread.queryByText("実行役 · 未読")).toBeNull();
    expect(thread.getByText("残り2冊です")).toBeVisible();
    await user.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: /^#13 / })).toHaveFocus();
  });

  it("まとめて返答された質問ごとに手順の取得時点を示し、後の取得を過去の返答に使わない", async () => {
    const { client, user } = await setup();
    const at = new Date().toISOString();
    client.getTaskEvents = async taskId => [
      { id: 2, taskId, kind: "instruction", text: "対象は？", at, requestedGuide: "blast-radius", replyEventId: 7 },
      { id: 3, taskId, kind: "instruction", text: "なぜ？", at, requestedGuide: "why", guideAt: at, guideEventId: 1, replyEventId: 7 },
      { id: 4, taskId, kind: "instruction", text: "進捗は？", at, requestedGuide: "ketchup", guideAt: at, guideEventId: 6, replyEventId: 7 },
      { id: 7, taskId, kind: "worker_reply", text: "回答です", at },
      { id: 8, taskId, kind: "pstack_guide", text: "blast-radius", at },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("pstack · blast-radius · 返信時の取得記録なし")).toBeVisible();
    expect(thread.getByText(/pstack · why · 質問前に取得済み/)).toBeVisible();
    expect(thread.getByText(/pstack · ketchup · 返信前に取得/)).toBeVisible();
    expect(thread.getByText("回答です")).toBeVisible();
    expect(thread.getByText(/回答への適用は返信内容/)).toBeVisible();
  });

  it("追加指示の受信と返答を区別し、回答と対応する指示を一緒に読める", async () => {
    const { client, user } = await setup((s) => {
      s.tasks.find((t) => t.id === 13)!.awaitingReplies = 1;
    });
    const at = new Date().toISOString();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "instruction", text: "前の指示", at },
      { id: 2, taskId, kind: "instruction", text: "注文は何件？", at, awaitingReply: true },
    ];
    const ticket = screen.getByRole("button", { name: /^#13 / });
    expect(ticket).toHaveAccessibleDescription(/返答待ち 1件/);
    await user.click(ticket);
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("自分 · 送信済み・返答待ち")).toBeVisible();
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "instruction", text: "前の指示", at },
      { id: 2, taskId, kind: "instruction", text: "注文は何件？", at, replyEventId: 4 },
      { id: 3, taskId, kind: "tool", text: "検索", at },
      { id: 4, taskId, kind: "worker_reply", text: "注文は3件です", at },
    ];
    const { tasks } = await client.getSnapshot();
    Object.assign(tasks.find((t) => t.id === 13)!, { updatedAt: at, awaitingReplies: 0 });
    act(() => client.emit("tasks-changed", tasks));
    expect(await thread.findByText("注文は3件です")).toBeVisible();
    expect(thread.getByText("注文は何件？")).toBeVisible();
    expect(thread.queryByText("前の指示")).toBeNull();
    expect(ticket).not.toHaveAccessibleDescription(/返答待ち/);
  });

  it("実行役の返事を最新順に確認し、会話だけを展開できる", async () => {
    const { client, user } = await setup();
    const at = new Date().toISOString();
    const question = "在庫はある？" + "補足".repeat(100);
    client.getTaskEvents = async (taskId) => [
      { id: 1, taskId, kind: "instruction", text: question, at },
      { id: 2, taskId, kind: "worker_reply", text: "残り3冊です", at },
      { id: 3, taskId, kind: "tool", text: "検索を実行", at },
    ];
    await user.click(screen.getByRole("button", { name: /^#13 / }));
    const thread = within(await screen.findByRole("region", { name: "担当とのやりとり" }));
    expect(thread.getByText("残り3冊です")).toBeInTheDocument();
    expect(thread.queryByText(question)).toBeNull();
    await user.click(thread.getByRole("button", { name: /直近のやりとり/ }));
    expect(thread.getByText(question)).not.toBeVisible();
    await user.click(thread.getByText(/全文を読む/));
    expect(thread.getByText(question)).toBeVisible();
    expect(thread.queryByText("検索を実行")).toBeNull();
  });

  it("選択した仕事の担当だけに入力し、切り替えても相談と各指示の下書きを混ぜない", async () => {
    const { user } = await setup();
    await user.type(input(), "相談の下書き");
    const running = screen.getByRole("button", { name: /#13 週次レポート/ });
    await user.click(running);
    expect(running).toHaveAttribute("aria-current", "true");
    expect(screen.queryByRole("region", { name: "アシスタントとのチャット" })).toBeNull();
    const reply = () => screen.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(reply(), "集計範囲を確認");
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    expect(reply()).toHaveValue("");
    expect(running).not.toHaveAttribute("aria-current");
    await user.click(running);
    expect(reply()).toHaveValue("集計範囲を確認");
    await user.keyboard("{Escape}");
    expect(input()).toHaveValue("相談の下書き");
  });

  it("未完了のチケットでは Desktop に担当を引き継ぐと分かり、アシスタントにも相談できる", async () => {
    const { client, user } = await setup(s => {
      s.approvals = [];
      Object.assign(s.tasks.find(t => t.id === 12)!, { status: "needs_you", activeRun: undefined });
    });
    await user.click(screen.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));

    const drawer = screen.getByRole("dialog", { name: /#12/ });
    expect(await within(drawer).findByText("GitHub から収集")).toBeInTheDocument();
    expect(callsOf(client, "getTaskEvents")).toContainEqual([12]);

    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(within(drawer).getByRole("button", { name: "Claude Desktop に引き継ぐ" }));
    expect(callsOf(client, "openInDesktop")).toEqual([[12]]);

    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(within(drawer).getByRole("button", { name: "アシスタントに相談" }));
    expect(screen.getByRole("textbox", { name: "アシスタントへのメッセージ" })).toHaveAccessibleDescription(/^#12 .+/);
    expect(input()).toHaveValue("");
    expect(input()).toHaveFocus();
  });

  it("承認待ちのまま完了や Desktop への引き継ぎはできず、実行中も Desktop では開けない", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /^#12 / }));
    const drawer = within(screen.getByRole("dialog"));
    await user.click(drawer.getByLabelText("チケットの操作"));
    expect(drawer.queryByRole("button", { name: /Claude Desktop|完了にする/ })).toBeNull();
    expect(drawer.getByRole("button", { name: "停止" })).toBeVisible();
    const { tasks } = await client.getSnapshot();
    const task = tasks.find(t => t.id === 12)!;
    task.activeRun = 1;
    await act(async () => {
      client.emit("tasks-changed", tasks);
      client.emit("approvals-changed", []);
    });
    await user.click(drawer.getByLabelText("チケットの操作"));
    expect(drawer.getByRole("button", { name: "停止" })).toBeVisible();
    expect(drawer.queryByRole("button", { name: /Claude Desktop/ })).toBeNull();
    await act(async () => client.emit("tasks-changed", tasks.map(t => t.id === 12 ? { ...t, activeRun: undefined, status: "done" } : t)));
    expect(drawer.getByRole("button", { name: "Claude Desktop で開く" })).toBeVisible();
    expect(callsOf(client, "openInDesktop")).toEqual([]);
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
    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(screen.getByRole("button", { name: "停止" }));
    expect(callsOf(client, "stopTask")).toEqual([[12]]);

    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    expect(screen.queryByRole("button", { name: "Claude Desktop で開く" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "停止" })).not.toBeInTheDocument();
  });

  it("本人の新着は期限と作業を先に出し、操作は完了の一か所に絞る", async () => {
    const { user } = await setup(s => { s.tasks.find(t => t.id === 17)!.due = "2001-01-02"; });
    await user.click(screen.getByRole("button", { name: /^#17 / }));
    const panel = within(screen.getByRole("dialog", { name: /#17/ }));
    expect(panel.getByText(/1\/2 期限切れ/)).toBeVisible();
    expect(panel.getByText("15時の定例前に")).toBeVisible();
    expect(panel.getByRole("button", { name: "完了にする" })).toBeVisible();
    expect(panel.queryByRole("textbox")).toBeNull();
    expect(panel.queryByText(/実行予約|作業後に完了/)).toBeNull();
  });

  it("アシスタントに頼まず手で完了にできる。閉じたタスクにはボタンを出さない", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    const drawer = screen.getByRole("dialog", { name: /#15/ });
    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(within(drawer).getByRole("button", { name: "完了にする" }));
    expect(callsOf(client, "completeTask")).toEqual([[15]]);
    expect(callsOf(client, "sendChat")).toEqual([]);
    expect(await within(drawer).findByText("完了")).toBeInTheDocument();
    expect(within(drawer).queryByRole("button", { name: "完了にする" })).not.toBeInTheDocument();
  });
});

describe("変更したコード", () => {
  it("差分で複数行に指示しても入力済みの通常の質問と混ぜず、位置と質問を一緒に一度だけ渡す", async () => {
    const { user, client } = await setup(s => { s.approvals = []; });
    await user.click(screen.getByRole("button", { name: /^#12 / }));
    const panel = within(screen.getByRole("dialog"));
    const box = panel.getByRole("textbox", { name: "担当へのメッセージ" });
    await user.type(box, "テストは残してください。");
    await user.click(await panel.findByText("差分を確認"));
    const review = within(screen.getByRole("dialog", { name: /の変更したコード/ }));
    expect(callsOf(client, "getTaskDiff")).toEqual([[12]]);
    const lines = review.getAllByRole("button", { name: /行目）について実行役に質問/ });
    expect(lines).toHaveLength(4);
    expect(lines.filter(b => b.tabIndex === 0)).toHaveLength(1);
    expect(lines[0]).toHaveAccessibleName(/削除行（変更前 19行目）/);
    lines[0].focus();
    await user.keyboard("{ArrowDown}{ArrowDown}{ArrowDown}");
    expect(lines[3]).toHaveFocus();
    await user.keyboard("{Enter}");
    const ref = "src/orders/refund.ts の追加行（変更後 21行目）";
    expect(review.getByRole("textbox", { name: ref + "へのコメント" })).toHaveFocus();
    expect(box).toHaveValue("テストは残してください。");
    await user.keyboard("未発送の判定根拠は？");
    await user.click(lines[0]);
    await user.keyboard("期限は撤廃しますか？");
    expect(review.getByText("未発送の判定根拠は？")).toBeVisible();
    await user.click(review.getByRole("button", { name: /tests\/orders\/refund\.test\.ts/ }));
    await user.click(review.getByRole("button", { name: /変更後 2行目/ }));
    await user.keyboard("支払い前の例も追加");
    await user.click(review.getByRole("button", { name: "差分を閉じる" }));
    expect(panel.getByText("下書き 3件")).toBeVisible();
    await user.click(panel.getByText("差分を確認"));
    const again = within(screen.getByRole("dialog", { name: /の変更したコード/ }));
    expect(again.getByText("支払い前の例も追加")).toBeVisible();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
    await user.click(again.getByRole("button", { name: "実行役に3件を送る" }));
    expect(await again.findByText("送信待ち")).toBeVisible();
    expect(again.queryByRole("button", { name: /実行役に.*件を送る/ })).toBeNull();
    expect(callsOf(client, "messageTask")).toEqual([[12, ref + "\n未発送の判定根拠は？\n\n" +
      "src/orders/refund.ts の削除行（変更前 19行目）\n期限は撤廃しますか？\n\n" +
      "tests/orders/refund.test.ts の追加行（変更後 2行目）\n支払い前の例も追加", "running"]]);
    await user.click(again.getByRole("button", { name: "差分を閉じる" }));
    expect(panel.getByRole("textbox", { name: "担当へのメッセージ" })).toHaveValue("テストは残してください。");
  });

  it("差分が1ファイルなら選択欄がなく、保存済みの変更には質問操作が出ない", async () => {
    const { user } = await setup();
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    await user.click(await screen.findByText("差分を確認"));
    const review = within(screen.getByRole("dialog", { name: /の変更したコード/ }));
    expect(review.queryByRole("navigation")).toBeNull();
    expect(review.getByText("package.json")).toBeVisible();
    expect(review.queryByRole("button", { name: /実行役に質問/ })).toBeNull();
  });

  it("削除行は変更前のファイル名と位置を指定し、更新で変更が消えれば詳細からも入口が消える", async () => {
    const { user, client } = await setup(s => { s.approvals = []; });
    const diff = await client.getTaskDiff(12);
    diff.files[0] = { ...diff.files[0], status: "renamed", oldPath: "src/cancel.ts" };
    client.getTaskDiff = async () => diff;
    await user.click(screen.getByRole("button", { name: /^#12 / }));
    const panel = within(screen.getByRole("dialog"));
    await user.click(await panel.findByText("差分を確認"));
    await user.click(screen.getByRole("button", { name: /cancel.ts の削除行/ }));
    const note = screen.getByRole("textbox", { name: "src/cancel.ts の削除行（変更前 19行目）へのコメント" });
    await user.type(note, "条件を削除した理由は？");
    expect(screen.getByRole("button", { name: "実行役に1件を送る" })).toBeEnabled();
    client.getTaskDiff = async () => ({ ...diff, files: [], additions: 0, deletions: 0 });
    await user.click(screen.getByRole("button", { name: "差分を読み直す" }));
    expect(await screen.findByText("変更されたファイルはありません。")).toBeVisible();
    expect(screen.queryByRole("button", { name: "実行役に1件を送る" })).not.toBeEnabled();
    await user.keyboard("{Escape}");
    expect(panel.queryByText("差分を確認")).toBeNull();
    await user.click(panel.getByRole("button", { name: /行コメントの下書き/ }));
    const earlier = within(screen.getByRole("region", { name: "以前のコメント" }));
    expect(earlier.getByText("src/cancel.ts の削除行（変更前 19行目）")).toBeVisible();
    expect(earlier.getByText("条件を削除した理由は？")).toBeVisible();
    await user.click(earlier.getByRole("button", { name: "削除" }));
    await user.keyboard("{Escape}");
    expect(panel.queryByRole("button", { name: /行コメントの下書き|差分/ })).toBeNull();
    expect(callsOf(client, "messageTask")).toHaveLength(0);
  });

  it("詳細パネルに変更したファイルと行数を出し、アプリ内でファイルごとの差分を確認できる", async () => {
    const { client, user } = await setup((s) => { s.approvals = []; });
    await user.click(screen.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));
    const drawer = screen.getByRole("dialog", { name: /#12/ });
    const section = await within(drawer).findByRole("region", { name: "変更したコード" });
    expect(within(section).queryByText("src/orders/refund.ts")).toBeNull();
    expect(within(section).getByText("4 ファイル")).toBeInTheDocument();
    expect(within(section).getByText("+7")).toBeInTheDocument();
    expect(within(section).getAllByText("−1").length).toBeGreaterThan(0);
    expect(within(drawer).getByText("実行中")).toBeInTheDocument();
    expect(callsOf(client, "getTaskDiff")).toContainEqual([12]);

    await user.click(within(section).getByRole("button", { name: /^差分を確認/ }));
    const review = screen.getByRole("dialog", { name: /#12 .* の変更したコード/ });
    expect(within(review).getByRole("navigation", { name: "変更されたファイル" })).toBeInTheDocument();
    expect(within(review).getByText("4 ファイル · +7 −1")).toBeInTheDocument();
    expect(within(review).getByText("実行中の変更")).toBeInTheDocument();

    const refund = within(review).getByRole("region", { name: "src/orders/refund.ts の差分" });
    expect(within(refund).getByText("@@ -17,4 +17,6 @@ export function canRefundOrder(order: Order): boolean {")).toBeInTheDocument();
    const added = within(refund).getByText("return paid && (withinWindow || notShipped);").closest(".diff-line");
    expect(added).toHaveClass("diff-line-add");
    const removed = within(refund).getByText("return paid && withinWindow;").closest(".diff-line");
    expect(removed).toHaveClass("diff-line-del");
    expect(within(refund).getByText('// 発送前の注文は、支払い済みなら期間内でなくても返金できる')).toBeInTheDocument();

    await user.click(within(review).getByRole("button", { name: /tests\/orders\/refund\.test\.ts/ }));
    const testFile = within(review).getByRole("region", { name: "tests/orders/refund.test.ts の差分" });
    expect(within(testFile).getByText(/発送前なら期間外でも返金できる/)).toBeInTheDocument();

    await user.click(within(review).getByRole("button", { name: /assets\/refund-flow\.png/ }));
    expect(within(review).getByText("バイナリファイルのため、変更の内容は表示しません。")).toBeInTheDocument();

    await user.click(within(review).getByRole("button", { name: /docs\/orders\/refund\.md/ }));
    expect(within(review).getByText("行の変更はありません（名前やモードの変更など）。")).toBeInTheDocument();
    expect(within(review).getByRole("region", { name: "docs/orders/refund.md の差分" })).toBeInTheDocument();
  });

  it("Esc と背景のクリックは差分レビューだけを閉じ、詳細パネルは残る", async () => {
    const { user } = await setup();
    await user.click(screen.getByRole("button", { name: /#12 PR #482 のレビュー指摘に対応/ }));
    const drawer = screen.getByRole("dialog", { name: /#12/ });
    const section = await within(drawer).findByRole("region", { name: "変更したコード" });
    await within(section).findByText("4 ファイル");

    await user.click(within(section).getByRole("button", { name: /^差分を確認/ }));
    expect(screen.getByRole("dialog", { name: /#12 .* の変更したコード/ })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: /の変更したコード/ })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: /#12/ })).toBeInTheDocument();

    await user.click(within(section).getByRole("button", { name: /^差分を確認/ }));
    await user.click(screen.getByRole("button", { name: /tests\/orders\/refund\.test\.ts/ }));
    const review = screen.getByRole("dialog", { name: /#12 .* の変更したコード/ });
    expect(within(review).getByRole("region", { name: "tests/orders/refund.test.ts の差分" })).toBeInTheDocument();
    await user.click(within(review).getByRole("button", { name: "差分を閉じる" }));
    expect(screen.queryByRole("dialog", { name: /の変更したコード/ })).not.toBeInTheDocument();

    await user.click(within(section).getByRole("button", { name: /^差分を確認/ }));
    expect(screen.getByRole("dialog", { name: /#12 .* の変更したコード/ })).toBeInTheDocument();
    await user.click(document.querySelector(".diff-scrim") as HTMLElement);
    expect(screen.queryByRole("dialog", { name: /の変更したコード/ })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: /#12/ })).toBeInTheDocument();
  });

  it.each(["empty", "not_git", "missing_dir", "unavailable", "ready"] as const)(
    "変更ファイルがないときは読み込み中も取得後も差分の入口を出さない (%s)", async state => {
      const { client, user } = await setup();
      let resolve!: (diff: TaskDiff) => void;
      client.getTaskDiff = () => new Promise<TaskDiff>(done => { resolve = done; });
      await user.click(screen.getByRole("button", { name: /^#13 / }));
      const panel = within(screen.getByRole("dialog"));
      const noDiff = () => {
        expect(panel.queryByRole("region", { name: "変更したコード" })).toBeNull();
        expect(panel.queryByRole("button", { name: /差分|変更を読み直す/ })).toBeNull();
        expect(panel.queryByText(/変更の記録|変更を読み込み/)).toBeNull();
      };
      noDiff();
      await act(async () => resolve({ taskId: 13, state, message: null, live: false, repoRoot: null,
        files: [], additions: 0, deletions: 0, truncated: false, capturedAt: null, updatedAt: null }));
      noDiff();
    },
  );

  it("ファイル名やバイナリだけの変更にコード差分の入口は出さない", async () => {
    const { client, user } = await setup();
    client.getTaskDiff = async taskId => ({
      taskId, state: "ready", live: false, message: null, repoRoot: null, capturedAt: null, updatedAt: null,
      additions: 0, deletions: 0, truncated: false,
      files: [
        { path: "new.ts", oldPath: "old.ts", status: "renamed", additions: 0, deletions: 0, binary: false, hunks: [] },
        { path: "image.png", oldPath: null, status: "modified", additions: 0, deletions: 0, binary: true, hunks: [] },
      ],
    });
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const panel = within(screen.getByRole("dialog"));
    expect(await panel.findByText("new.ts")).not.toBeVisible();
    expect(panel.queryByText("差分を確認")).toBeNull();
    await user.click(panel.getByText("チケット情報と段階"));
    expect(panel.getByText("image.png")).toBeVisible();
    expect(panel.getByText("old.ts")).toBeVisible();
    expect(panel.queryByRole("button", { name: /差分/ })).toBeNull();
  });

  it("同じ作業ツリーで重なった変更はチケット単独の成果にしない", async () => {
    const { client, user } = await setup();
    const diff = await client.getTaskDiff(9);
    client.getTaskDiff = async () => ({ ...diff, sharedWorktree: true });
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const panel = within(screen.getByRole("dialog"));
    expect(await panel.findByText("フォルダーの変更を確認")).not.toBeVisible();
    expect(panel.queryByText("差分を確認")).toBeNull();
    await user.click(panel.getByText("チケット情報と段階"));
    expect(panel.getByText(/どの仕事による変更かは特定できません/)).toBeVisible();
    await user.click(panel.getByRole("button", { name: /フォルダーの変更を確認/ }));
    const review = within(await screen.findByRole("dialog", { name: /の共有フォルダーの変更/ }));
    expect(review.getByText(/他のチケットの変更が含まれる/)).toBeVisible();
  });

  it("同じチケットでも更新前の差分を再取得中に開けない", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /^#9 / }));
    const panel = within(screen.getByRole("dialog"));
    expect(await panel.findByText("差分を確認")).toBeVisible();
    let resolve!: (diff: TaskDiff) => void;
    client.getTaskDiff = () => new Promise<TaskDiff>(done => { resolve = done; });
    const { tasks } = await client.getSnapshot();
    act(() => client.emit("tasks-changed", tasks.map(t => t.id === 9 ? { ...t, updatedAt: "2030-01-01T00:00:00Z" } : t)));
    expect(panel.queryByText("差分を確認")).toBeNull();
    await act(async () => resolve({ taskId: 9, state: "empty", message: null, live: false, repoRoot: null,
      files: [], additions: 0, deletions: 0, truncated: false, capturedAt: null, updatedAt: null }));
    expect(panel.queryByText("差分を確認")).toBeNull();
  });

  it("変更がないタスクに差分欄を出さず、取得失敗時だけ再試行できる", async () => {
    const { client, user } = await setup();
    await user.click(screen.getByRole("button", { name: /#16 #dev-help の質問に回答/ }));
    const todo = within(screen.getByRole("dialog", { name: /#16/ }));
    expect(todo.queryByRole("region", { name: "変更したコード" })).toBeNull();
    expect(todo.queryByRole("button", { name: /差分|変更を読み直す/ })).toBeNull();
    await user.click(screen.getByRole("button", { name: "詳細を閉じる" }));

    let attempts = 0;
    client.getTaskDiff = async (taskId) => {
      attempts += 1;
      if (attempts === 1) throw new Error("git を起動できませんでした");
      const msg: TaskDiff = {
        taskId,
        state: "not_git",
        message: "作業ディレクトリは Git のリポジトリではありません。",
        repoRoot: null,
        live: false,
        truncated: false,
        files: [],
        additions: 0,
        deletions: 0,
        capturedAt: null,
        updatedAt: null,
      };
      return msg;
    };
    await user.click(screen.getByRole("button", { name: /#15 本番エラー通知の調査/ }));
    const panel = within(screen.getByRole("dialog", { name: /#15/ }));
    const error = await panel.findByText(/変更の取得に失敗しました: git を起動できませんでした/);
    expect(error).not.toBeVisible();
    await user.click(panel.getByText("チケット情報と段階"));
    expect(error).toBeVisible();
    await user.click(panel.getByRole("button", { name: "変更を読み直す" }));
    await waitFor(() => expect(error).not.toBeInTheDocument());
    expect(panel.queryByRole("region", { name: "変更したコード" })).toBeNull();
    expect(panel.queryByRole("button", { name: /差分|変更を読み直す/ })).toBeNull();
  });

  it("大きな差分は本文を省略したこととバイナリファイルを表示する", async () => {
    const { client, user } = await setup();
    const diff: TaskDiff = {
      taskId: 9,
      state: "ready",
      message: null,
      repoRoot: "/Users/me/project/example-app",
      live: false,
      truncated: true,
      files: [
        { path: "package.json", oldPath: null, status: "modified", binary: false, additions: 3, deletions: 1, hunks: [] },
        { path: "assets/logo.png", oldPath: null, status: "added", binary: true, additions: 0, deletions: 0, hunks: [] },
      ],
      additions: 3,
      deletions: 1,
      capturedAt: null,
      updatedAt: new Date().toISOString(),
    };
    client.getTaskDiff = async (taskId) => ({ ...diff, taskId });
    await user.click(screen.getByRole("button", { name: /#9 依存ライブラリの更新/ }));
    const section = await within(screen.getByRole("dialog", { name: /#9/ })).findByRole("region", { name: "変更したコード" });
    expect(within(section).getByText("本文省略")).toBeVisible();

    await user.click(within(section).getByRole("button", { name: /^差分を確認/ }));
    const review = screen.getByRole("dialog", { name: /#9 .* の変更したコード/ });
    expect(within(review).getByText("2 ファイル · +3 −1")).toBeInTheDocument();
    expect(within(review).getByText("変更が大きいため、ファイル一覧と行数のみ表示しています。")).toBeInTheDocument();
    expect(within(review).getByText("変更が多いため、このファイルの本文は省略しています。")).toBeInTheDocument();

    await user.click(within(review).getByRole("button", { name: /assets\/logo\.png/ }));
    expect(within(review).getByText("バイナリファイルのため、変更の内容は表示しません。")).toBeInTheDocument();
  });
});

describe("アシスタントのチャット", () => {
  const consult = async (user: ReturnType<typeof userEvent.setup>, id: number) => {
    await user.click(screen.getByRole("button", { name: new RegExp(`^#${id} `) }));
    await user.click(screen.getByLabelText("チケットの操作"));
    await user.click(screen.getByRole("button", { name: "アシスタントに相談" }));
    expect(input()).toHaveAccessibleDescription(new RegExp(`^#${id} .+`));
  };

  it("一般の相談と各チケットの本文を別々に復元し、送信先の番号だけを一度付ける", async () => {
    const { client, user } = await setup();
    await user.type(input(), "他の予定を整理");
    await consult(user, 9);
    expect(input()).toHaveValue("");
    await user.keyboard("{Enter}");
    expect(callsOf(client, "sendChat")).toEqual([]);
    await user.type(input(), "更新の優先順位は？");
    await consult(user, 13);
    expect(input()).toHaveValue("");
    await user.type(input(), "集計の範囲は？");
    await user.click(screen.getByRole("button", { name: "一般の相談に戻る" }));
    expect(input()).toHaveValue("他の予定を整理");
    expect(input()).toHaveFocus();
    await consult(user, 9);
    expect(input()).toHaveValue("更新の優先順位は？");
    await user.click(screen.getByRole("button", { name: /^#12 / }));
    await user.keyboard("{Escape}");
    expect(input()).toHaveValue("更新の優先順位は？");
    await user.click(screen.getByRole("button", { name: "送信" }));
    expect(callsOf(client, "sendChat")).toEqual([["#9 について: 更新の優先順位は？"]]);
    expect(input()).toHaveValue("他の予定を整理");
    expect(screen.queryByRole("button", { name: "一般の相談に戻る" })).toBeNull();
    await consult(user, 13);
    expect(input()).toHaveValue("集計の範囲は？");
    await consult(user, 9);
    expect(input()).toHaveValue("");
  });

  it("別の相談を書いている間に送信が失敗しても、元の相談にだけエラーと入力を戻す", async () => {
    const { client, user } = await setup();
    let fail!: (e: Error) => void;
    const send = vi.spyOn(client, "sendChat").mockImplementationOnce(() => new Promise<void>((_, reject) => { fail = reject; }));
    await consult(user, 9);
    expect(input()).toHaveAccessibleDescription("#9 依存ライブラリの更新");
    expect(screen.queryByText("今日のタスクを進めて")).not.toBeInTheDocument();
    await user.type(input(), "  更新の相談  {Enter}");
    expect(send).toHaveBeenCalledWith("#9 について: 更新の相談");
    await consult(user, 13);
    await user.type(input(), "集計の相談");
    await act(async () => fail(new Error("一時的な送信失敗")));
    expect(input()).toHaveValue("集計の相談");
    expect(screen.queryByText(/一時的な送信失敗/)).toBeNull();
    await consult(user, 9);
    expect(input()).toHaveValue("  更新の相談  ");
    expect(screen.getByText(/一時的な送信失敗/)).toBeVisible();
    await user.keyboard("{Enter}");
    expect(send.mock.calls).toEqual([["#9 について: 更新の相談"], ["#9 について: 更新の相談"]]);
    await consult(user, 13);
    expect(input()).toHaveValue("集計の相談");
  });

  it("別の相談に移った後に送信が完了しても、今入力している対象を変えない", async () => {
    const { client, user } = await setup();
    let finish!: () => void;
    vi.spyOn(client, "sendChat").mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
    await consult(user, 9);
    await user.type(input(), "優先順位は？{Enter}");
    await consult(user, 13);
    await user.type(input(), "集計の範囲");
    await act(async () => finish());
    expect(screen.getByRole("textbox", { name: "アシスタントへのメッセージ" })).toHaveAccessibleDescription(/^#13 .+/);
    expect(input()).toHaveValue("集計の範囲");
  });

  it("通常のメッセージの送信失敗も、開いているチケットの相談と混ざらない", async () => {
    const { client, user } = await setup();
    let fail!: (e: Error) => void;
    vi.spyOn(client, "sendChat").mockImplementationOnce(() => new Promise<void>((_, reject) => { fail = reject; }));
    await user.type(input(), "今週の予定は？{Enter}");
    await consult(user, 9);
    await act(async () => fail(new Error("接続が切れました")));
    expect(input()).toHaveValue("");
    expect(screen.queryByText(/接続が切れました/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "一般の相談に戻る" }));
    expect(input()).toHaveValue("今週の予定は？");
    expect(screen.getByText(/接続が切れました/)).toBeVisible();
  });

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
    await waitFor(() => expect(document.querySelector(".has-composer")).toBeInTheDocument());
    await userEvent.click(screen.getByRole("button", { name: "アシスタント" }));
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

  it("オートメーションから設定と別タブを往復しても条件の下書きが残り、別の保存を上書きしない", async () => {
    const { client, user } = await setup();
    const go = (name:string) => user.click(screen.getByRole("button", {name}));
    const save = () => screen.getByRole("button",{name:"オートメーションを保存"});
    await go("オートメーション");
    await go("ノードを追加");
    await user.click(screen.getByRole("menuitem", {name:"条件"}));
    await user.type(screen.getByRole("textbox", {name:"名前"}), "予約がある注文");
    await personalize(user);
    await go("オートメーションに戻る");
    expect(screen.getByRole("textbox", {name:"名前"})).toHaveValue("予約がある注文");
    expect(save()).toBeEnabled();
    await go("ボード");
    stopPrReview(client);
    await go("オートメーション");
    expect(screen.getByRole("textbox", {name:"名前"})).toHaveValue("予約がある注文");
    expect(save()).toBeDisabled();
    expect(screen.getByRole("alert")).toHaveTextContent("保存済みの図が更新");
    expect(callsOf(client,"saveWorkflow")).toEqual([]);
    await go("下書きを破棄して最新の図を開く");
    expect(screen.queryByText("未保存")).toBeNull();
    expect(save()).toBeDisabled();
    await go("開発");
    await go("オートメーション");
    expect(screen.queryByText("予約がある注文")).toBeNull();
  });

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
      ["edit", "何を変えたいですか？", "PR のレビューは自分でやるから止めて"],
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
    expect(within(dialog).getByRole("switch", { name: "pstack を使う" })).toBeInTheDocument();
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
      // 章の表示後に、対話の選択肢が非同期で現れる。
      const press = async (name: RegExp) => user.click(await screen.findByRole("button", { name }));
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

  it("独自の収集を保ったまま監視経路を追加し、保存するまで反映しない", async () => {
    const { user, client } = await open((s) => {
      const drop = new Set(s.workflow.nodes.filter((n) => n.parent === "waiting" ||
        ["waiting", "github", "st_in"].includes(n.id)).map((n) => n.id));
      s.workflow.nodes = s.workflow.nodes.filter((n) => !drop.has(n.id));
      s.workflow.edges = s.workflow.edges.filter((e) => !drop.has(e.from) && !drop.has(e.to) && !drop.has(e.toPort));
      s.workflow.nodes.find((n) => n.id === "push_cap")!.config.rules = [{ field: "pushes", op: "lt", value: 3 }];
      s.workflow.nodes.find((n) => n.id === "collector")!.title = "入荷情報を収集";
      const ticket = s.tasks.find((t) => t.id === 15)!;
      ticket.watch = { url: "https://github.com/acme/book/pull/1", until: "merged" };
      s.settings.autopilot = true;
    });
    await user.click(screen.getByRole("button", { name: "ノードを追加" }));
    await user.click(screen.getByRole("menuitem", { name: "PR・Issue の監視と自動再開を追加" }));
    expect(nodeButton("データ 監視中の PR・Issue を確認").getAttribute("aria-description")).toContain("チケットの監視先だけを確認");
    expect(callsOf(client, "saveWorkflow")).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "オートメーションを保存" }));
    const [saved] = callsOf(client, "saveWorkflow")[0] as [Workflow];
    expect(saved.nodes.find((n) => n.id === "collector")?.title).toBe("入荷情報を収集");
    expect(saved.nodes.find((n) => n.id === "push_cap")?.config.rules).toEqual([
      { field: "pushes", op: "lt", value: 3 }, { field: "watch_reviews", op: "lt", value: 2 },
    ]);
    expect(saved.nodes.find((n) => n.id === "w_tick")?.kind).toBe("schedule");
    expect(saved.edges).toContainEqual({ from: "waiting", port: "w_human", to: "stopped", toPort: "st_in" });
  });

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
    expect(nodeButton("ファンクション 整理").getAttribute("aria-description")).toMatch(/ノード \d+個 · きっかけ 5つ/);
    expect(nodeButton("ファンクション 遂行").getAttribute("aria-description")).toContain("ノード 3個");
    expect(nodeButton("ファンクション 遂行")).not.toHaveTextContent("実行中");
    // 中に置いた入口・出口が、外から見たファンクションの入口・出口になる
    expect(nodeButton("ファンクション 整理")).toHaveTextContent("GitHub の変化");
    expect(nodeButton("ファンクション 整理")).toHaveTextContent("実行役に作業させるチケット");
    expect(screen.queryByRole("navigation", { name: "階層" })).not.toBeInTheDocument();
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
    expect(await log("オートメーション").findByText("この階層に実行の記録はありません")).toBeInTheDocument();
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
    expect(log("遂行").getByText("この階層に実行の記録はありません")).toBeInTheDocument();
  });

  it("動いている AI は、今していることがログとノードに出て、終わると結果に替わる", async () => {
    const { client } = await open();
    const working = collected({ source: "work", state: "running", endedAt: null, functions: ["", "execute"], steps: [step("worker", "実行役", null, "", { items: ["#3 送料の計算"], acted: true })] });
    act(() => client.emit("automation-run", { run: working, removed: null }));
    act(() => client.emit("automation-run", { run: { ...working, acts: [{ at: "2026-01-05T10:00:01Z", text: "pnpm test" }] }, removed: null }));
    expect(log("オートメーション").getByRole("status")).toHaveTextContent("1件が実行中");
    expect(log("オートメーション").getByText("pnpm test")).toBeInTheDocument();
    expect(nodeButton("ファンクション 遂行").getAttribute("aria-description")).toContain("#3 送料の計算 · pnpm test");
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
    for (const name of ["きっかけ チケットが要対応・ブロックになった", "条件 再開・監視結果の再判断がそれぞれ2回未満？", "チケットの操作 人に回す", "階層 推進役に判断させる"]) {
      expect(nodeButton(name)).toBeInTheDocument();
    }
    expect(nodeButton("条件 再開・監視結果の再判断がそれぞれ2回未満？").getAttribute("aria-description")).toContain("人の書き込みや段階の進みがないまま、AI が再開させた回数 が 2回 より小さい");
    await user.click(crumbs().getByRole("button", { name: "整理" }));
    await enter("エラーで止まった仕事をやり直す");
    expect(nodeButton("条件 一時的なエラーで、やり直しが3回未満？").getAttribute("aria-description")).toContain("混雑・通信・時間切れによる一時的なエラー である かつ 人の書き込みや段階の進みがないまま、エラーでやり直した回数 が 3回 より小さい");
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
    expect(nodeButton("条件 急ぎ").getAttribute("aria-description")).toContain("タイトル が「急ぎ」を含む かつ 状態 が 要対応 のどれか");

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
    expect(nodeButton("ファンクション 朝の見回り").getAttribute("aria-description")).toContain("ノード 1個");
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
    expect(nodeButton("条件 遂行の条件を満たすまで待つ").getAttribute("aria-description")).toContain("空きがある · 使用率 95% 未満");
    await user.click(nodeButton("条件 遂行の条件を満たすまで待つ"));
    expect(within(inspector()).getByText("→ 再開の指示に、今の段階と残りの受け入れ要件を添える")).toBeInTheDocument();
    // 開発の段階のノードは、段階を踏んでいる仕事の数を出す（段階の並びは仕事ごとに違う）（並びの正本は開発ビューの「段階の設定」）
    expect(nodeButton("条件 再開の指示に、今の段階と残りの受け入れ要件を添える").getAttribute("aria-description")).toContain("段階を踏んでいる仕事 2件");
    const ceiling = within(inspector()).getByRole("spinbutton", { name: /使用率/ });
    await user.clear(ceiling);
    await user.type(ceiling, "80");
    expect(nodeButton("条件 遂行の条件を満たすまで待つ").getAttribute("aria-description")).toContain("使用率 80% 未満");
    // 足せるルールは、順番が来た時にも値があるチケットの項目と全体の値だけ（エラー文や GitHub の変化の内容は出さない）
    await user.click(within(inspector()).getByRole("button", { name: "ルールを足す" }));
    const offered = within(within(inspector()).getByRole("combobox", { name: "ルール1の項目" })).getAllByRole("option").map((o) => o.textContent);
    expect(offered).toContain("タイトル");
    expect(offered).not.toContain("エラー文");
    expect(offered).not.toContain("変化の種類");
    await user.click(nodeButton("AI エージェント 実行役: チケットの会話で作業する"));
    expect(within(inspector()).getByText(/前に「遂行の条件」がある時は、そちらの値を使う/)).toBeInTheDocument();
    expect(nodeButton("AI エージェント 実行役: チケットの会話で作業する").getAttribute("aria-description")).toContain("チケットの会話で作業させる");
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
    expect(nodeButton("条件 変化なしが12回（1時間）続いた").getAttribute("aria-description")).toContain("12回続いたら流す");
    await user.click(nodeButton("階層 変化があった（数え直す）"));
    expect(within(inspector()).getByText("→ 変化なしが12回（1時間）続いたの「0に戻す」")).toBeInTheDocument();
    await user.click(nodeButton("階層 変化が無かった"));
    expect(within(inspector()).getByText("→ 変化なしが12回（1時間）続いたの「数える」")).toBeInTheDocument();
    await user.click(nodeButton("条件 変化なしが12回（1時間）続いた"));
    const times = within(inspector()).getByRole("spinbutton", { name: /回数/ });
    await user.clear(times);
    await user.type(times, "6");
    expect(nodeButton("条件 変化なしが12回（1時間）続いた").getAttribute("aria-description")).toContain("6回続いたら流す");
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
    expect(screen.getByText("未保存")).toBeVisible();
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

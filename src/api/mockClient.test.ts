import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BackendEvents, EventName } from "./client";
import { createMockClient, demoFirstRun, demoSnapshot, type MockClient } from "./mockClient";
import type { Approval, OnboardingStep, Snapshot, Task } from "./types";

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

describe("利用制限後に1回だけ再開する予約", () => {
  const setup = (patch?: Partial<Task>) => {
    const data = demoSnapshot();
    data.settings.autopilot = false;
    const task = data.tasks.find(t => t.id === 13)!;
    Object.assign(task, {
      status: "needs_you", needs: "エラーで止まりました: HTTP 429 Too Many Requests",
      activity: "", canScheduleResume: true,
    }, patch);
    const client = createMockClient(data);
    const snapshot = async () => (await client.getSnapshot()).tasks.find(t => t.id === task.id)!;
    const schedule = () => client.scheduleResumeOnce(task.id, task.updatedAt);
    return { task, client, snapshot, schedule };
  };

  it("停止時刻を保ったまま15分後の予約と取消を通知し、質問への回答や指示は増やさない", async () => {
    const { task, client, snapshot, schedule } = setup();
    const events: Task[] = [];
    await client.listen("tasks-changed", list => events.push(list.find(t => t.id === task.id)!));
    const at = new Date(Date.now() + 15 * 60_000).toISOString();
    await expect(client.scheduleResumeOnce(task.id, "古い版")).rejects.toThrow("更新されました");
    await schedule();
    await expect(schedule()).rejects.toThrow("予約済み");
    expect(await snapshot()).toMatchObject({ status: "needs_you", updatedAt: task.updatedAt, resumeOnceAt: at });
    expect(events).toHaveLength(1);
    expect(events[0].canScheduleResume).toBeFalsy();
    await client.cancelResumeOnce(task.id, at);
    expect(events[1]).toMatchObject({ status: "needs_you", updatedAt: task.updatedAt, canScheduleResume: true });
    expect(events[1].resumeOnceAt).toBeFalsy();
    expect((await client.getSnapshot()).settings.autopilot).toBe(false);
    expect((await client.getTaskEvents(task.id)).some(e => e.kind === "note" || e.kind === "instruction")).toBe(false);
  });

  it("一覧を開いたまま予約が入れ替わっても古い時刻で新しい予約を消さない", async () => {
    const old = new Date(Date.now() + 60_000).toISOString();
    const { task, client, schedule, snapshot } = setup({ resumeOnceAt: old, canScheduleResume: false });
    await client.cancelResumeOnce(task.id, old);
    await schedule();
    const current = await snapshot();
    const changed = vi.fn();
    await client.listen("tasks-changed", changed);
    await expect(client.cancelResumeOnce(task.id, old)).rejects.toThrow("予約が変更");
    expect(current.resumeOnceAt).not.toBe(old);
    expect(changed).toHaveBeenCalledWith(expect.arrayContaining([current]));
    expect(await snapshot()).toEqual(current);
  });

  it.each<Partial<Task>>([
    { canScheduleResume: false }, { status: "running" }, { needs: "返品を含めますか？" },
    { executor: "desktop" }, { sessionId: null }, { activeRun: 4 }, { queued: true },
    { instructionQueue: [{ id: 42, kind: "retry_instruction" }] },
    { missedInstructions: [42] }, { uncertainInstructions: [42] },
  ])("手動の予約対象にできない状態を拒否する %o", async patch => {
    const { schedule, snapshot } = setup(patch);
    await expect(schedule()).rejects.toThrow("予約できません");
    expect((await snapshot()).resumeOnceAt).toBeFalsy();
  });

  it.each(["再開", "停止", "完了", "引き継ぎ", "実行役の変更", "承認待ち"])("%s で前の停止に対する予約を失効させる", async change => {
    const { task, client, snapshot, schedule } = setup();
    await schedule();
    const old = (await snapshot()).resumeOnceAt!;
    if (change === "再開") await client.messageTask(task.id, "続きから再開", task, task.needs);
    if (change === "停止") await client.stopTask(task.id);
    if (change === "完了") await client.completeTask(task.id);
    if (change === "引き継ぎ") await client.openInDesktop(task.id);
    if (change === "実行役の変更") await client.updateSettings({ agentProvider: "open_code" });
    if (change === "承認待ち") client.requestApproval({ ...demoSnapshot().approvals[0], id: "book-list", taskId: task.id });
    expect((await snapshot()).resumeOnceAt).toBeFalsy();
    await expect(client.cancelResumeOnce(task.id, old)).rejects.toThrow("予約が変更");
  });
});

describe("再読み込みの許可", () => {
  const folder = "D:\\書店\\仕入れ";
  const books = folder + "\\新刊の在庫.csv";
  const orders = folder + "\\新刊の予約.csv";
  const read = (id: string, path = books, taskId = 12): Approval => ({
    ...demoSnapshot().approvals[0], id, taskId, toolName: "OpenCode", summary: folder,
    input: {
      toolCallId: id, rawInput: { filepath: path, parentDir: folder },
      belphApproval: { source: "opencode", action: "read", target: path },
      belphWorkspace: { cwd: "D:\\書店" }, belphRepeatRead: path,
    },
  });
  const setup = (...approvals: Approval[]) => createMockClient({ ...demoSnapshot(), approvals });
  const ticket = (tasks: Task[], id = 12) => tasks.find(t => t.id === id)!;
  const grants = async (client: MockClient, id = 12) => ticket((await client.getSnapshot()).tasks, id).readGrants ?? [];
  const effort = async (client: MockClient, id = 12) => (await client.getTaskEffort()).find(row => row.taskId === id);

  it("許可したファイルだけを同じ仕事で自動許可し、解除後も実績と履歴を保つ", async () => {
    const client = setup(read("first"), read("other", orders));
    const cards: Task[] = [];
    const pending: string[][] = [];
    await client.listen("tasks-changed", tasks => cards.push(ticket(tasks)));
    await client.listen("approvals-changed", list => pending.push(list.map(a => a.id)));
    await client.decideApproval("first", true, undefined, true);
    const [grant] = await grants(client);
    expect(grant).toEqual({ id: expect.any(String), path: books, uses: 0 });
    client.requestApproval(read("again"));
    expect(cards.map(t => t.readGrants?.[0].uses)).toEqual([0, 1]);
    expect(pending).toEqual([["other"]]);
    client.requestApproval(read("other-ticket", books, 13));
    expect(last(pending)).toEqual(["other", "other-ticket"]);
    await client.decideApproval("other", true, undefined, true);
    await client.decideApproval("other-ticket", true);
    expect(await grants(client, 13)).toEqual([]);
    expect(await grants(client)).toEqual(expect.arrayContaining([{ ...grant, uses: 1 }, expect.objectContaining({ path: orders, uses: 0 })]));
    await client.revokeRead(12, grant.id);
    expect(last(cards).status).toBe("running");
    expect(await grants(client)).toEqual([expect.objectContaining({ path: orders, uses: 0 })]);
    await expect(client.revokeRead(12, grant.id)).rejects.toThrow("すでに解除");
    client.requestApproval(read("recheck"));
    expect(last(pending)).toEqual(["recheck"]);
    expect((await client.getSnapshot()).approvals[0].input).toMatchObject({
      belphApproval: { prior: { allowed: 1, denied: 0 } },
    });
    await client.decideApproval("recheck", false, "  予約だけ確認  ");
    expect(await effort(client)).toMatchObject({ decisions: 3, repeatedPaths: 1, repeatReads: 1, revokedReads: 1 });
    expect(await effort(client, 13)).toMatchObject({ decisions: 1, repeatedPaths: 0, repeatReads: 0, revokedReads: 0 });
    const events = (await client.getTaskEvents(12)).slice(3);
    expect(events.map(e => e.kind)).toEqual(["approval", "repeat_read", "approval", "revoke_read", "approval", "pending_instruction"]);
    expect(events[1].text).toContain(books);
    expect(events[3].text).toContain(books);
    expect(events[4]).toMatchObject({ text: "却下: 予約だけ確認", approvalDecision: true, approval: { id: "recheck", status: "denied" } });
    expect(last(events)).toMatchObject({ text: "予約だけ確認", isApprovalFeedback: true, taskId: 12 });
    expect(await effort(client)).toMatchObject({ decisions: 3, unsent: 0, replies: 0 });
    const instructionId = last(events).id;
    client.acceptInstruction(13, instructionId);
    expect(last(await client.getTaskEvents(12)).kind).toBe("pending_instruction");
    client.acceptInstruction(12, instructionId);
    client.acceptInstruction(12, instructionId);
    expect(last(events).kind).toBe("pending_instruction");
    expect(last(await client.getTaskEvents(12))).toMatchObject({ kind: "instruction", isApprovalFeedback: true, feedbackSent: true });
    expect(ticket((await client.getSnapshot()).tasks).sentFeedbackId).toBe(instructionId);
    client.reportProgress(13, "在庫を確認中");
    expect(ticket((await client.getSnapshot()).tasks).sentFeedbackId).toBe(instructionId);
    client.reportProgress(12, "予約を集計中");
    expect(ticket((await client.getSnapshot()).tasks).sentFeedbackId).toBeUndefined();
    expect(ticket((await client.getSnapshot()).tasks).previousFeedbackId).toBe(instructionId);
    expect((await client.getTaskEvents(12)).find(e => e.id === instructionId)?.feedbackSent).toBe(true);
    expect(await effort(client)).toMatchObject({ decisions: 3, unsent: 0, replies: 0 });
  });

  it("同じ却下文の送信待ち・取消・停止と、別の送信成功を取り違えない", async () => {
    const client = setup(read("one"), read("two", orders));
    const current = async () => ticket((await client.getSnapshot()).tasks);
    await client.decideApproval("one", false, "差だけ報告");
    await client.decideApproval("two", false, "差だけ報告");
    const [first, second] = (await current()).instructionQueue!;
    client.acceptInstruction(12, "差だけ報告");
    expect((await current()).sentFeedbackId).toBeUndefined();
    await client.withdrawInstruction(12, first.id);
    client.acceptInstruction(12, first.id);
    expect((await current()).sentFeedbackId).toBeUndefined();
    client.acceptInstruction(12, second.id);
    expect((await current()).sentFeedbackId).toBe(second.id);
    client.reportProgress(12, "在庫を照合中");
    client.reportProgress(12, "入荷日を確認中");
    expect((await current()).previousFeedbackId).toBe(second.id);
    await client.messageTask(12, "予約分は何冊ですか", await current());
    const [later] = (await current()).instructionQueue!;
    await client.withdrawInstruction(12, later.id);
    expect((await current()).previousFeedbackId).toBeUndefined();
    await client.stopTask(12);
    expect((await current()).sentFeedbackId).toBeUndefined();
    expect((await current()).previousFeedbackId).toBeUndefined();
    const events = await client.getTaskEvents(12);
    expect(events.find(e => e.id === first.id)?.feedbackSent).toBeUndefined();
    expect(events.find(e => e.id === second.id)?.feedbackSent).toBe(true);
  });

  it("今回だけ許可・却下・対象が未確認の操作には自動許可を作らない", async () => {
    const client = setup(read("once"), demoSnapshot().approvals[0]);
    expect(() => client.requestApproval({ ...read("late"), status: "expired" })).toThrow("処理済み");
    await expect(client.decideApproval("a-1", true, undefined, true)).rejects.toThrow("許可できません");
    await expect(client.decideApproval("once", false, undefined, true)).rejects.toThrow("許可できません");
    expect((await client.getSnapshot()).approvals.map(a => a.id)).toEqual(["once", "a-1"]);
    await client.decideApproval("once", true);
    await expect(client.decideApproval("once", true, undefined, true)).rejects.toThrow("処理済み");
    client.requestApproval(read("again"));
    await client.decideApproval("again", false);
    await client.decideApproval("a-1", true);
    expect(await grants(client)).toEqual([]);
    expect(await effort(client)).toMatchObject({ decisions: 3, repeatedPaths: 1, repeatReads: 0 });
  });

  it("同じパスでも解決先が変われば再確認し、確認できなくなったら許可を残さない", async () => {
    const client = setup(read("first"));
    await client.decideApproval("first", true, undefined, true);
    client.readTargets.set(books, orders);
    client.requestApproval(read("replaced"));
    expect(await grants(client)).toEqual([]);
    expect((await client.getSnapshot()).approvals.map(a => a.id)).toEqual(["replaced"]);
    client.readTargets.set(books, null);
    await client.decideApproval("replaced", true, undefined, true);
    expect(await grants(client)).toEqual([]);
    expect(await effort(client)).toMatchObject({ decisions: 2, repeatReads: 0, revokedReads: 0 });
  });

  it("同一パスの過去の判断を重複集計せず、書き込みを自動許可しない", async () => {
    const initial = read("books");
    const input = initial.input as { belphApproval: object };
    Object.assign(input.belphApproval, { prior: { allowed: 2, denied: 1 } });
    const client = setup(initial, { ...initial, id: "pending" });
    await client.decideApproval("books", true, undefined, true);
    client.requestApproval({ ...read("edit"), input: {
      belphApproval: { source: "opencode", action: "edit", target: books }, rawInput: { filepath: books },
    } });
    const list = (await client.getSnapshot()).approvals;
    expect(list.map(a => a.id)).toEqual(["pending", "edit"]);
    expect(list[1].input).toMatchObject({ belphApproval: { prior: { allowed: 3, denied: 1 } } });
    await client.decideApproval("edit", false);
    expect(await grants(client)).toEqual([expect.objectContaining({ path: books, uses: 0 })]);
    expect(await effort(client)).toMatchObject({ decisions: 5, repeatedPaths: 4, repeatReads: 0 });
  });

  it("停止時に申請と許可を失効させ、再開後の同じパスを前の許可の番号で解除しない", async () => {
    const client = setup(read("first"), read("old", orders), read("other", orders, 13));
    await client.decideApproval("first", true, undefined, true);
    const [before] = await grants(client);
    const stopped = await client.stopTask(12);
    expect(await grants(client)).toEqual([]);
    expect((await client.getSnapshot()).approvals.map(a => a.id)).toEqual(["other"]);
    await expect(client.decideApproval("old", true, undefined, true)).rejects.toThrow();
    expect(() => client.requestApproval(read("late"))).toThrow("実行役は終了");
    await client.messageTask(12, "再開", stopped);
    client.requestApproval(read("new"));
    await client.decideApproval("new", true, undefined, true);
    const [after] = await grants(client);
    expect(after.id).not.toBe(before.id);
    await expect(client.revokeRead(12, before.id)).rejects.toThrow("実行が切り替わりました");
    await expect(client.revokeRead(13, after.id)).rejects.toThrow();
    expect(await grants(client)).toEqual([after]);
    expect(await effort(client)).toMatchObject({ decisions: 2, repeatedPaths: 1, repeatReads: 0, revokedReads: 0 });
  });

  it.each(["completeTask", "openInDesktop"] as const)("%s で実行中の許可を消し、自動許可回数を実績に残す", async end => {
    const snapshot = demoSnapshot();
    snapshot.approvals = [];
    const task = ticket(snapshot.tasks);
    task.activeRun = 1;
    task.readGrants = [{ id: "books", path: books, uses: 2 }];
    const client = createMockClient(snapshot);
    await client.messageTask(12, "在庫を確認", task);
    client.requestApproval(read("again"));
    expect(await grants(client)).toEqual([{ id: "books", path: books, uses: 3 }]);
    await client[end](12);
    expect(await grants(client)).toEqual([]);
    expect(ticket((await client.getSnapshot()).tasks).activeRun).toBeUndefined();
    expect(await effort(client)).toMatchObject({ decisions: 0, repeatReads: 3, revokedReads: 0 });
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
      ["assistant", "初期設定が終わりました。今ある仕事を集めています。集まった仕事はボードに出ます。決めた内容は、右下の設定の「設定する」から、いつでも変えられます。"],
      ["activity", "タスクを収集"],
    ]);
    expect(client.calls).toEqual([{ method: "finishOnboarding", args: [] }]);
  });

  it("業務の説明が空なら収集せず、集めている旨も言わない", async () => {
    const { client, events } = await firstRun();
    await client.finishOnboarding();
    expect(events["chat-message"]!.map((m) => [m.role, m.text])).toEqual([
      ["assistant", "初期設定が終わりました。決めた内容は、右下の設定の「設定する」から、いつでも変えられます。"],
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

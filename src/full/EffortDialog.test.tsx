import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMockClient, demoChecks, demoFactoryTasks, demoSnapshot } from "../api/mockClient";
import { MANUAL_OK, PR_CLOSED } from "./dev";
import EffortDialog from "./EffortDialog";

afterEach(cleanup);

function fixture() {
  const snapshot = demoSnapshot();
  const client = createMockClient(snapshot);
  return { snapshot, checks: demoChecks(), client, onOpenTask: vi.fn(), onClose: vi.fn() };
}

it("同じ時刻の一括予約は仕事別に示し、予約の取消や手動再開は再集計後に区別できる", async () => {
  const props = fixture();
  const resetAt = Math.floor(Date.now() / 1000) + 3600;
  const { snapshot } = props;
  snapshot.settings.autopilot = false;
  snapshot.settings.onboardingDone = true;
  snapshot.approvals = [];
  snapshot.engine.resumeAtLimit = resetAt;
  const base = snapshot.tasks.find(t => t.id === 13)!;
  snapshot.tasks = [41, 42].map(id => ({
    ...base, id, title: `注文${id}の発送`, status: "needs_you", sessionId: `codex:orders-${id}`,
    needs: "実行役の利用制限で止まりました。時間をおいて再開してください。",
    canScheduleResume: true, canScheduleResumesOnce: true, activeRun: undefined, brief: null,
  }));
  const client = createMockClient(snapshot, "full");
  await client.scheduleResumesOnce(snapshot.tasks.map(t => ({ taskId: t.id, updatedAt: t.updatedAt })), resetAt);
  const { rerender } = render(<EffortDialog {...props} client={client} snapshot={await client.getSnapshot()} />);
  expect(await screen.findByText(/追加対応 2回/)).toHaveTextContent("仕事別の合計");
  expect(screen.getByRole("combobox")).toHaveValue("assisted");
  for (const id of [41, 42]) {
    const row = screen.getByRole("button", {name: new RegExp(`#${id} 注文`)});
    expect(row).toHaveTextContent("再開の予約・変更 1回");
    expect(row).toHaveTextContent("再開予約済み");
    expect(row).not.toHaveTextContent(/対応中|予約を確認/);
  }
  fireEvent.click(screen.getByText("検証・追加対応の内訳と集計条件"));
  expect(screen.getByText("再開の予約・変更 2回")).toBeVisible();
  expect(screen.getByText(/一括予約は仕事1件につき1回/)).toBeVisible();
  fireEvent.click(screen.getByText("集計の範囲と数え方"));
  expect(screen.getByText(/クリック数や席に戻った回数/)).toBeVisible();
  expect(screen.getByText(/旧版で手動か判別できない再開/)).toBeVisible();
  const first = snapshot.tasks[0];
  await client.cancelResumeOnce(first.id, new Date(resetAt * 1000).toISOString());
  await client.messageTask(first.id, "続きから再開", first, first.needs);
  rerender(<EffortDialog {...props} client={client} snapshot={await client.getSnapshot()} />);
  expect(screen.getByText(/追加対応 2回/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", {name:"実績を再集計"}));
  expect(await screen.findByText(/追加対応 4回/)).toBeVisible();
  const row = screen.getByRole("button", {name:/#41 注文/});
  expect(row).toHaveTextContent("手動再開 1回 · 再開の予約・変更 1回 · 予約の取消 1回");
  expect(row).not.toHaveTextContent(/回答・指示|自動再開の手配/);
  fireEvent.click(row);
  expect(props.onOpenTask).toHaveBeenCalledWith(41);
});

it("実行枠待ちと、利用枠の更新前に切れる予約を区別し、見直す仕事を開く", async () => {
  const props = fixture();
  const at = new Date(Date.now() - 30 * 60_000).toISOString();
  const resetAt = Math.floor(Date.now() / 1000) + 3600;
  const { snapshot } = props;
  const base = snapshot.tasks.find(t => t.id === 13)!;
  snapshot.tasks = [41, 42].map(id => ({
    ...base, id, title: `注文${id}の発送`, status: "needs_you", sessionId: `codex:orders-${id}`,
    needs: "実行役の利用制限で止まりました。時間をおいて再開してください。",
    resumeOnceAt: at, activeRun: undefined, brief: null,
  }));
  snapshot.engine.resumeWaits = { 41: { at, cause: "capacity" }, 42: { at, cause: "limit", resetAt } };
  const client = createMockClient(snapshot, "full");
  const records = await client.getTaskEffort();
  vi.spyOn(client, "getTaskEffort").mockResolvedValue(records.map(r => ({...r, resumeSchedules: 1})));
  render(<EffortDialog {...props} client={client} />);
  const waiting = await screen.findByRole("button", {name:/#41 注文/});
  expect(waiting).toHaveTextContent("再開待ち");
  expect(waiting).toHaveTextContent("同時実行の空き待ち");
  const late = screen.getByRole("button", {name:/#42 注文/});
  expect(late).toHaveTextContent("予約を確認");
  expect(late).toHaveTextContent(/利用枠の更新前に予約が切れます · 予約期限 .* · 更新予定 /);
  expect(late).not.toHaveTextContent(/対応中|再開予約済み|再開待ち/);
  fireEvent.click(late);
  expect(props.onOpenTask).toHaveBeenCalledWith(42);
  expect(client.calls.some(c => c.method === "scheduleResumeOnce")).toBe(false);
});

it("自動再開の手配や自動の再試行は追加対応のない完了から除外しない", async () => {
  const props = fixture();
  const records = await props.client.getTaskEffort();
  Object.assign(records.find(row => row.taskId === 8)!, { resumes: 2, retries: 1 });
  vi.spyOn(props.client, "getTaskEffort").mockResolvedValue(records);
  render(<EffortDialog {...props} />);
  fireEvent.change(await screen.findByRole("combobox"), { target: { value: "independent" } });
  const row = screen.getByRole("button", { name: /#8 Issue/ });
  expect(row).toHaveTextContent("再試行 1回（自動予約） · 自動再開の手配 2回");
  expect(row).not.toHaveTextContent(/手動再開|再開の予約・変更/);
  expect(screen.queryByText(/追加対応 \d+回/)).toBeNull();
  expect(screen.queryByText(/一括予約は/)).toBeNull();
});

it("追加対応なしの集計でもレビューの完了とマージ前の確認事項を分け、対象の仕事を開く", async () => {
  const props = fixture();
  const gate = demoFactoryTasks().find(t => t.id === 31)!;
  props.snapshot.tasks.push(gate);
  props.client = createMockClient(props.snapshot);
  const { rerender } = render(<EffortDialog {...props} />);
  fireEvent.change(await screen.findByRole("combobox"), { target: { value: "independent" } });
  const review = screen.getByRole("button", { name: /#31 レビュー/ });
  expect(review).toHaveTextContent("レビュー完了 · マージ前に人の確認あり");
  expect(review).not.toHaveTextContent(/マージ可|人間の承認待ち/);
  // 表示中の集計だけが後から届いた別の変更のチェックで書き換わらない。
  const checks = demoChecks();
  checks.gates.find(g => g.taskId === 31)!.head = "aa12345";
  rerender(<EffortDialog {...props} checks={checks} />);
  expect(review).toHaveTextContent("マージ前に人の確認あり");
  fireEvent.click(screen.getByRole("button", { name: "実績を再集計" }));
  const refreshed = await screen.findByRole("button", { name: /#31 レビュー/ });
  expect(refreshed).toHaveTextContent("レビュー完了 · マージは集計外");
  fireEvent.click(refreshed);
  expect(props.onOpenTask).toHaveBeenCalledWith(31);
});

it.each([
  [PR_CLOSED, PR_CLOSED],
  [MANUAL_OK, "人がレビューを完了 · マージは集計外"],
  ["要修正（head 4f2a9c1）。注文が二重に登録される", "レビュー完了 · 要修正"],
  ["書籍の注文履歴を確認できませんでした", "書籍の注文履歴を確認できませんでした"],
])("指摘が残っても終了や要修正、判定不能な報告をマージ待ちにしない · %s", async (result, expected) => {
  const props = fixture();
  props.snapshot.tasks.push({ ...demoFactoryTasks().find(t => t.id === 31)!, result });
  render(<EffortDialog {...props} client={createMockClient(props.snapshot)} />);
  const review = await screen.findByRole("button", { name: /#31 レビュー/ });
  expect(review).toHaveTextContent(expected);
  expect(review).not.toHaveTextContent("マージ前に人の確認あり");
});

it("結果報告を計測できない完了を先頭に出し、追加対応なしに絞ると対象から外れる", async () => {
  const props = fixture();
  const done = props.snapshot.tasks.find(t => t.id === 8)!;
  props.snapshot.tasks.push({ ...done, id: 42, title: "予約注文を確認", result: null });
  const records = await props.client.getTaskEffort();
  records.push({ ...records.find(r => r.taskId === done.id)!, taskId: 42, resultAt: null });
  const load = vi.spyOn(props.client, "getTaskEffort").mockResolvedValue(records);
  render(<EffortDialog {...props} />);
  const select = await screen.findByRole("combobox", { name: "表示する実績" });
  expect(select).toHaveValue("completed");
  const missing = screen.getByRole("button", { name: /#42 予約注文を確認/ });
  expect(missing.previousElementSibling).toBeNull();
  expect(missing).toHaveTextContent("結果報告の記録がありません");
  fireEvent.change(select, { target: { value: "independent" } });
  expect(missing).not.toBeInTheDocument();
  expect(screen.getByText(done.result!)).toBeVisible();
  expect(load).toHaveBeenCalledTimes(1);
});

it("追加対応なしでも検証が失敗していれば成功の報告より実行記録を優先する", async () => {
  const props = fixture();
  const done = props.snapshot.tasks.find(t => t.id === 8)!;
  done.observedChecks = [{ label: "order.test", at: done.updatedAt, failed: true, recovered: false, exitCode: 1 }];
  render(<EffortDialog {...props} />);
  const row = await screen.findByRole("button", { name: /#8 Issue/ });
  expect(row).toHaveTextContent("order.test");
  expect(row).not.toHaveTextContent(done.result!);
  fireEvent.click(row);
  expect(props.onOpenTask).toHaveBeenCalledWith(8);
});

it("追加対応が記録されていなくても人への引き継ぎを確認でき、全期間の未完了には週の集計を重ねない", async () => {
  const props = fixture();
  const records = await props.client.getTaskEffort();
  records.find(r => r.taskId === 9)!.handoffs = 1;
  vi.spyOn(props.client, "getTaskEffort").mockResolvedValue(records);
  render(<EffortDialog {...props} />);
  expect(await screen.findByRole("combobox")).toHaveValue("handedOff");
  const question = screen.getByRole("button", { name: /#9 依存ライブラリ/ });
  expect(question).toHaveTextContent("人への引き継ぎ 1回");
  expect(question).toHaveTextContent(props.snapshot.tasks.find(task => task.id === 9)!.needs!);
  expect(screen.queryByRole("button", { name: /#12 PR/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /以前の仕事も含む未完了/ }));
  expect(screen.queryByRole("heading", { level: 3 })).toBeNull();
  const approval = within(screen.getByRole("button", { name: /#12 PR/ }));
  expect(approval.getByText(props.snapshot.approvals[0].summary)).toBeVisible();
  expect(approval.queryByText(/メジャー更新/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "直近7日に戻す" }));
  expect(screen.getByRole("heading", { level: 3 })).toBeVisible();
});

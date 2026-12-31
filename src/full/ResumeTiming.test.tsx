import { act, cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createMockClient, demoSnapshot } from "../api/mockClient";
import type { EngineState } from "../api/types";
import FullApp from "./FullApp";
import { reservationGroup } from "./ResumeTogether";

// 日付をまたぐ更新予定。表示上の分に切り捨てず、提供元の秒数を使う。
const resetAt = new Date(2027, 0, 1, 0, 25, 17).getTime() / 1000;
const ticket = () => screen.getByRole("button", { name: /^#13 / });
const drawer = () => screen.getByRole("dialog", { name: /^#13 / });

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(2026, 11, 31, 23, 50));
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function setup(engine: Partial<EngineState>, resumeOnceAt?: string) {
  const s = demoSnapshot();
  s.approvals = [];
  s.settings.autopilot = false;
  s.tasks = s.tasks.filter(t => t.id === 13 || t.id === 15);
  const task = s.tasks.find(t => t.id === 13)!;
  Object.assign(task, {
    status: "needs_you", activity: "", sessionId: "codex:bookstore",
    needs: "実行役の利用制限で止まりました。時間をおいて再開してください。",
    statusLine: "実行役の利用制限で停止", canScheduleResume: !resumeOnceAt, resumeOnceAt,
  });
  Object.assign(s.engine, engine);
  const client = createMockClient(s, "full");
  render(<FullApp client={client} />);
  await screen.findByRole("button", { name: /^#13 / });
  return { client, user: userEvent.setup(), task, engine: s.engine };
}

it("利用枠の更新時刻を翌日と明示し、提示された UNIX 秒でこの仕事だけを予約する", async () => {
  const { client, user, task } = await setup({ rateLimitUtilization: 1, resumeAtLimit: resetAt });
  expect(ticket()).toHaveTextContent("利用枠の更新予定 · 1/1 00:25");
  expect(ticket()).toHaveTextContent("再開方法を選ぶ");
  expect(screen.queryByRole("button", { name: /続きから再開/ })).toBeNull();
  await user.click(ticket());
  const panel = within(drawer());
  expect(panel.queryByRole("button", { name: "15分後に再開" })).toBeNull();
  await user.click(panel.getByRole("button", { name: "1/1 00:25 以降に再開" }));
  expect(client.calls.filter(c => c.method === "scheduleResumeOnce").map(c => c.args)).toEqual([[13, task.updatedAt, resetAt]]);
  const snapshot = await client.getSnapshot();
  expect(snapshot.tasks.find(t => t.id === 13)?.resumeOnceAt).toBe(new Date(resetAt * 1000).toISOString());
  expect(snapshot.settings.autopilot).toBe(false);
  expect(ticket()).toHaveTextContent("1/1 00:25 以降に1回だけ再開");
  expect(drawer()).toHaveTextContent("1/1 01:25 で予約終了");
  expect(drawer()).toHaveTextContent("自動実行オフでも予約は有効");
  expect(panel.getByRole("button", { name: "予約を取り消す" })).toBeEnabled();
  expect(client.calls.some(c => c.method === "messageTask")).toBe(false);
});

it("更新時刻が不明なら使用量表示用の時刻や15分後を流用せず、手動再開だけを選べる", async () => {
  const { client, user } = await setup({ rateLimitUtilization: 1, rateLimitExpiresAt: resetAt, resumeAtLimitUnknown: true });
  expect(ticket()).toHaveTextContent("更新時刻は未定 · 予約なし");
  expect(ticket()).not.toHaveTextContent("00:25");
  await user.click(ticket());
  expect(drawer()).toHaveTextContent("更新時刻が不明なため、予約できません");
  expect(drawer()).not.toHaveTextContent(/15分後|00:25/);
  expect(drawer().querySelector(".schedule-resume")).toBeNull();
  await user.click(within(drawer()).getByRole("button", { name: "続きから再開" }));
  expect(client.calls.some(c => c.method === "scheduleResumeOnce")).toBe(false);
  expect(client.calls.filter(c => c.method === "messageTask").map(c => c.args)).toEqual([[13, "続きから再開", "needs_you"]]);
});

it("表示した利用枠と実際の枠が変わっていたら古い予約を拒否し、新しい時刻で選び直せる", async () => {
  const { client, user, engine } = await setup({ rateLimitUtilization: 1, resumeAtLimit: resetAt });
  // 最後に画面へ届いた情報だけが古く、受付時点では利用枠が更新済み。
  act(() => client.emit("engine-changed", { ...engine, resumeAtLimit: resetAt - 15 * 60 }));
  await user.click(ticket());
  const log = vi.spyOn(console, "error").mockImplementation(() => {});
  await user.click(within(drawer()).getByRole("button", { name: "1/1 00:10 以降に再開" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("利用枠の状況が変わりました。再開時刻を確認してください");
  expect(log).toHaveBeenCalledWith(expect.objectContaining({ message: expect.stringContaining("利用枠の状況が変わりました") }));
  expect((await client.getSnapshot()).tasks.find(t => t.id === 13)?.resumeOnceAt).toBeFalsy();
  expect(screen.queryByRole("button", { name: "予約を取り消す" })).toBeNull();
  act(() => client.emit("engine-changed", engine));
  expect(drawer()).not.toHaveTextContent("00:10");
  await user.click(within(drawer()).getByRole("button", { name: "1/1 00:25 以降に再開" }));
  expect(drawer()).toHaveTextContent("1/1 00:25 以降に1回だけ再開");
  expect(screen.queryByRole("alert")).toBeNull();
});

it.each([
  ["capacity", "同時実行の空き待ち"],
  ["limit", "利用枠の更新待ち"],
  ["setup", "初期設定の完了待ち"],
  ["workspace", "専用の作業場所の復旧待ち"],
] as const)("予約時刻を過ぎたら同じ予約の待ち理由だけを一覧と詳細に出す（%s）", async (cause, reason) => {
  const at = new Date(Date.now() - 35 * 60_000).toISOString();
  const { client, user, engine } = await setup({ resumeWaits: { 13: { at, cause } } }, at);
  expect(ticket()).toHaveTextContent(reason);
  expect(screen.queryByRole("region", { name: /^要対応 / })).toBeNull();
  await user.click(ticket());
  expect(drawer()).toHaveTextContent(reason);
  if (cause === "limit") {
    expect(drawer()).toHaveTextContent("時刻未定");
    act(() => client.emit("engine-changed", { ...engine, resumeWaits: { 13: { at, cause, resetAt } } }));
    expect(drawer()).toHaveTextContent("利用枠の更新前に予約が切れます");
    expect(drawer()).toHaveTextContent("予約期限 1/1 00:15");
    expect(within(drawer()).getByRole("button", { name: "1/1 00:25 以降に変更" })).toBeEnabled();
    act(() => client.emit("engine-changed", { ...engine, resumeAtLimitUnknown: true, resumeWaits: { 13: { at, cause, resetAt } } }));
    expect(drawer()).toHaveTextContent("時刻未定");
    expect(drawer()).not.toHaveTextContent("更新前に予約が切れます");
    expect(within(drawer()).queryByRole("button", { name: /以降に変更/ })).toBeNull();
  }
  const stale = new Date(Date.now() - 20 * 60_000).toISOString();
  act(() => client.emit("engine-changed", { ...engine, resumeWaits: { 13: { at: stale, cause } } }));
  expect(ticket()).not.toHaveTextContent(reason);
  expect(drawer()).not.toHaveTextContent(reason);
  await user.click(within(drawer()).getByRole("button", { name: "予約を取り消す" }));
  expect(client.calls.filter(c => c.method === "cancelResumeOnce").map(c => c.args)).toEqual([[13, at]]);
});

it("予約の期限以降に枠が戻る時だけ要対応へ戻し、取消を挟まず同じ仕事の時刻だけを変更する", async () => {
  const at = new Date(resetAt * 1000 - 3600000).toISOString();
  const wait = { at, cause:"limit" as const };
  const { client, user, task, engine } = await setup({ resumeWaits:{13:wait}, resumeAtLimit:resetAt, rateLimitUtilization:1 },at);
  expect(ticket()).toHaveTextContent("利用枠の更新前に予約が切れます");
  expect(ticket()).toHaveTextContent("1/1 00:25");
  expect(within(screen.getByRole("region",{ name:/^要対応 / })).getByRole("button",{name:/^#13 /})).toBe(ticket());
  act(() => client.emit("engine-changed", { ...engine, resumeAtLimit:resetAt-1 }));
  expect(screen.queryByRole("region",{ name:/^要対応 / })).toBeNull();
  act(() => client.emit("engine-changed", { ...engine, resumeAtLimit:resetAt }));
  await user.click(ticket());
  await user.click(within(drawer()).getByRole("button", { name:"1/1 00:25 以降に変更" }));
  expect(client.calls.filter(c => c.method === "scheduleResumeOnce").map(c => c.args)).toEqual([[13,task.updatedAt,resetAt,at]]);
  expect(client.calls.filter(c => ["cancelResumeOnce","messageTask"].includes(c.method))).toEqual([]);
  expect(drawer()).toHaveTextContent("1/1 01:25 で予約終了");
  expect(screen.queryByRole("region",{ name:/^要対応 / })).toBeNull();
  expect((await client.getSnapshot()).settings.autopilot).toBe(false);
  expect((await client.getTaskEffort()).find(row=>row.taskId===13)).toMatchObject({manualResumes:0,resumeSchedules:1,resumeCancellations:0});
  await user.click(within(drawer()).getByRole("button",{name:"予約を取り消す"}));
  expect((await client.getTaskEffort()).find(row=>row.taskId===13)).toMatchObject({manualResumes:0,resumeSchedules:1,resumeCancellations:1});
});

function sharedReset() {
  const s = demoSnapshot();
  s.approvals = [];
  s.settings.autopilot = false;
  s.settings.onboardingDone = true;
  s.engine.resumeAtLimit = resetAt;
  s.engine.rateLimitUtilization = 1;
  const source = s.tasks.find(t => t.id === 13)!;
  s.tasks = [13, 18, 19].map(id => ({
    ...source, id, rank: id, title: "注文の照合 " + id, status: "needs_you", activity: "",
    sessionId: "codex:book-" + id, canScheduleResume: true, canScheduleResumesOnce: true,
    needs: "実行役の利用制限で止まりました。時間をおいて再開してください。",
    statusLine: "実行役の利用制限で停止",
  }));
  return s;
}

const included = (id: number) => screen.getByRole("checkbox", { name: new RegExp("^#" + id + " ") });

function reopened() {
  const s = sharedReset();
  s.engine.rateLimitUtilization = null;
  delete s.engine.resumeAtLimit;
  s.tasks[0].resumeLimitAt = s.tasks[1].resumeLimitAt = resetAt;
  return s;
}

it("再起動前に更新時刻が未定だった仕事だけ予約を止め、新しい観測を同じ画面に反映する", async () => {
  const s = reopened();
  const stopped = s.tasks[0];
  delete stopped.resumeLimitAt;
  stopped.resumeLimitAtUnknown = true;
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  expect(await screen.findByRole("button", { name: /^#13 / })).toHaveTextContent("利用枠の更新時刻は未定 · 予約なし");
  expect(screen.getByRole("button", { name: /^#18 / })).toHaveTextContent("利用枠の更新予定 · 1/1 00:25");
  expect(screen.getByRole("button", { name: /^#19 / })).not.toHaveTextContent(/未定|更新予定/);
  expect(screen.queryByRole("checkbox", { name:/予約に含める/ })).toBeNull();
  await user.click(ticket());
  const panel = within(drawer());
  expect(drawer()).toHaveTextContent("更新時刻が不明なため、予約できません");
  expect(drawer()).not.toHaveTextContent(/15分後|00:25/);
  expect(drawer().querySelector(".schedule-resume")).toBeNull();
  expect(panel.getByRole("button", { name: "続きから再開" })).toBeEnabled();
  expect(client.calls.filter(c => c.method.startsWith("schedule") || c.method === "messageTask")).toEqual([]);
  act(() => client.emit("engine-changed", {...s.engine, rateLimitUtilization:1, resumeAtLimit:resetAt+600}));
  expect(panel.getByRole("button", { name:"1/1 00:35 以降に再開" })).toBeEnabled();
  act(() => client.emit("engine-changed", {...s.engine, rateLimitUtilization:0}));
  expect(panel.getByRole("button", { name:"15分後に再開" })).toBeEnabled();
  expect(drawer()).not.toHaveTextContent(/不明|00:35/);
});

it("再起動後の時刻未定には古い画面からも予約できず、手動で再開したら停止情報は残さない", async () => {
  const s = reopened();
  const stopped = s.tasks[2];
  stopped.resumeLimitAtUnknown = true;
  const client = createMockClient(s, "full");
  await expect(client.scheduleResumeOnce(19, stopped.updatedAt)).rejects.toThrow("更新時刻が不明");
  await expect(client.scheduleResumeOnce(19, stopped.updatedAt, resetAt)).rejects.toThrow("更新時刻が不明");
  expect((await client.getSnapshot()).tasks.some(t => t.resumeOnceAt)).toBe(false);
  expect((await client.getTaskEffort()).some(t => t.resumeSchedules)).toBe(false);
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: /^#19 / }));
  await user.click(screen.getByRole("button", { name: "続きから再開" }));
  expect(client.calls.filter(c => c.method === "messageTask").map(c => c.args)).toEqual([[19, "続きから再開", "needs_you"]]);
  const result = await client.getSnapshot();
  expect(result.tasks.find(t => t.id === 19)?.resumeLimitAtUnknown).toBeUndefined();
  expect(result.tasks.find(t => t.id === 13)?.resumeLimitAt).toBe(resetAt);
});

it("再起動後は同時刻の記録が複数あっても一括予約せず、選んだ仕事だけを停止時の秒で予約する", async () => {
  const s = reopened();
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  expect(await screen.findByRole("button", { name: /^#13 / })).toHaveTextContent("利用枠の更新予定 · 1/1 00:25");
  expect(screen.getByRole("button", { name: /^#19 / })).not.toHaveTextContent("更新予定");
  expect(screen.queryByRole("meter")).toBeNull();
  expect(screen.queryByRole("checkbox", { name:/予約に含める/ })).toBeNull();
  expect(client.calls.filter(c => c.method.startsWith("schedule"))).toEqual([]);
  await user.click(ticket());
  const panel = within(drawer());
  expect(panel.queryByRole("button", { name: "15分後に再開" })).toBeNull();
  await user.click(panel.getByRole("button", { name: "1/1 00:25 以降に再開" }));
  expect(client.calls.filter(c => c.method === "scheduleResumeOnce").map(c => c.args)).toEqual([[13,s.tasks[0].updatedAt,resetAt]]);
  const result = await client.getSnapshot();
  expect(result.tasks.filter(t => t.resumeOnceAt).map(t => [t.id,t.resumeOnceAt])).toEqual([[13,new Date(resetAt * 1000).toISOString()]]);
  expect(result.settings.autopilot).toBe(false);
  expect(result.engine.rateLimitUtilization).toBeNull();
  await user.click(panel.getByRole("button", { name: "予約を取り消す" }));
  expect(panel.getByRole("button", { name: "1/1 00:25 以降に再開" })).toBeEnabled();
  expect(client.calls.some(c => ["messageTask","updateSettings","scheduleResumesOnce"].includes(c.method))).toBe(false);
});

it("上限の新しい観測、時刻不明、使用率0%は、停止時の記録よりも優先する", async () => {
  const s = reopened();
  const client = createMockClient(s, "full");
  render(<FullApp client={client} />);
  await userEvent.setup().click(await screen.findByRole("button", { name: /^#13 / }));
  const panel = within(drawer());
  act(() => client.emit("engine-changed", {...s.engine, rateLimitUtilization:1, resumeAtLimit:resetAt+600}));
  expect(panel.getByRole("button", { name:"1/1 00:35 以降に再開" })).toBeEnabled();
  act(() => client.emit("engine-changed", {...s.engine, resumeAtLimitUnknown:true}));
  expect(drawer()).toHaveTextContent("更新時刻が不明");
  expect(drawer()).not.toHaveTextContent(/15分後|00:25|00:35/);
  act(() => client.emit("engine-changed", {...s.engine, rateLimitUtilization:0}));
  expect(panel.getByRole("button", {name:"15分後に再開"})).toBeEnabled();
  expect(drawer()).not.toHaveTextContent("00:25");
});

it("復元時刻の取り違えや期限経過、他の仕事での流用を拒否し、期限後は通常の15分に戻す", async () => {
  const s = reopened();
  const client = createMockClient(s);
  const items = s.tasks.map(t => ({taskId:t.id, updatedAt:t.updatedAt}));
  const at = s.tasks[0].updatedAt;
  await expect(client.scheduleResumesOnce(items.slice(0,2), resetAt)).rejects.toThrow("利用枠");
  await expect(client.scheduleResumeOnce(13, at)).rejects.toThrow("利用枠");
  await expect(client.scheduleResumeOnce(13, at, resetAt-1)).rejects.toThrow("利用枠");
  await expect(client.scheduleResumeOnce(19, s.tasks[2].updatedAt, resetAt)).rejects.toThrow("利用枠");
  vi.setSystemTime(resetAt * 1000);
  await expect(client.scheduleResumeOnce(13, at, resetAt)).rejects.toThrow("利用枠");
  await client.scheduleResumeOnce(13, at);
  expect((await client.getSnapshot()).tasks[0].resumeOnceAt).toBe(new Date(resetAt*1000 + 900_000).toISOString());
});

function sharedUpdates() {
  const s = sharedReset();
  for (const [i,t] of s.tasks.entries()) {
    t.statusDigest = { previous:"running", count:1, through:50+i };
    t.statusChanges = [{ at:t.updatedAt, previous:"running", current:"needs_you", reason:t.needs }];
  }
  return s;
}

it("選択を保ち、表示後に入れ替わった通知を前の操作で既読にしない", async () => {
  const s = sharedUpdates();
  // emit は表示だけを更新する。予約の応答でも最新の通知が返るよう、保存側を先に更新しておく。
  const previous = structuredClone(s.tasks);
  s.tasks[0].statusDigest!.through = 83;
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await screen.findByText("状態の通知 3件");
  act(() => client.emit("tasks-changed", previous));
  await user.click(screen.getByText("状態の通知 3件"));
  await user.click(included(18));
  expect(screen.getByRole("button", {name:"通知3件を既読にする"})).toBeEnabled();
  const {tasks} = await client.getSnapshot();
  expect(tasks[0].statusDigest!.through).toBe(83);
  act(() => client.emit("tasks-changed", structuredClone(tasks)));
  expect(screen.queryByRole("button", {name:"通知3件を既読にする"})).toBeNull();
  expect(client.calls.some(c => c.method === "acknowledgeChanges")).toBe(false);
  await user.click(screen.getByText("状態の通知 3件"));
  await user.click(screen.getByText("2件を1回ずつ予約"));
  expect(screen.queryByText("すべての仕事に戻る")).toBeNull();
  expect(screen.queryByText("状態の通知 3件")).toBeNull();
  expect(screen.getByRole("button", {name:"通知3件を既読にする"})).toBeEnabled();
  expect(client.calls.some(c => c.method === "acknowledgeChanges")).toBe(false);
  expect((await client.getSnapshot()).tasks.filter(t => t.resumeOnceAt).map(t => t.id)).toEqual([13,19]);
});

it("予約の応答で別の通知に変わったら件数が同じでも前の既読操作を閉じる", async () => {
  const client = createMockClient(sharedUpdates(), "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByText("状態の通知 3件"));
  await user.click(included(18));
  const {tasks} = await client.getSnapshot();
  tasks[0].statusDigest!.through = 83;
  act(() => client.emit("tasks-changed", structuredClone(tasks)));
  await user.click(screen.getByText("状態の通知 3件"));
  expect(screen.getByRole("button", {name:"通知3件を既読にする"})).toBeEnabled();
  await user.click(screen.getByText("2件を1回ずつ予約"));
  expect(screen.queryByRole("button", {name:"通知3件を既読にする"})).toBeNull();
  expect(screen.getByText("状態の通知 3件")).toHaveAttribute("aria-expanded", "false");
  expect(client.calls.some(c => c.method === "acknowledgeChanges")).toBe(false);
  expect((await client.getSnapshot()).tasks.filter(t => t.resumeOnceAt).map(t => t.id)).toEqual([13,19]);
});

it("別の更新もあれば絞り込みを保ち、同じ対象の選択と予約だけ共通にする", async () => {
  const s = sharedUpdates();
  const done = demoSnapshot().tasks.find(t => t.id === 8)!;
  done.statusDigest = { previous:"running", count:1, through:80 };
  done.statusChanges = [{ at:done.updatedAt, previous:"running", current:"done", reason:done.result }];
  s.tasks.push(done);
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByText("更新のある仕事 4件"));
  await user.click(included(19));
  const filter = screen.getByRole("combobox", {name:"表示する仕事"});
  await user.selectOptions(filter,"done");
  expect(screen.queryByText("2件を1回ずつ予約")).toBeNull();
  expect(document.querySelectorAll("[data-ticket]")).toHaveLength(1);
  await user.selectOptions(filter,"all");
  expect(included(19)).not.toBeChecked();
  expect(document.querySelectorAll("[data-ticket]")).toHaveLength(4);
  await user.click(screen.getByText("2件を1回ずつ予約"));
  expect((await client.getSnapshot()).tasks.filter(t => t.resumeOnceAt).map(t => t.id)).toEqual([13,18]);
  expect(client.calls.some(c => c.method === "acknowledgeChanges")).toBe(false);
});

it("個別に扱うべき仕事、根拠のない更新時刻、重複した会話をまとめて予約させない", () => {
  const s = sharedReset();
  const group = () => reservationGroup(s, s.tasks, new Set())?.tasks;
  const [a,b,c] = s.tasks;
  expect(group()?.size).toBe(3);
  expect(reservationGroup(s, s.tasks, new Set([a.id]))?.tasks).toEqual(new Set([b, c]));
  for (const fields of [
    { canScheduleResumesOnce: false }, { canScheduleResume: false }, { interruptedOnce: true },
    { activeRun: 5 }, { missedInstructions: [7] }, { uncertainInstructions: [7] }, { awaitingReplies: 2 },
    { unreadReplies: {firstId:7, lastId:7, count:1, preview:"照合しました"} },
    { latestDecision: { answerId:8, at:a.updatedAt, question:"対象は？", answer:"全件" } },
  ]) {
    s.tasks = [{ ...a, ...fields }, b, c];
    expect(group()).toEqual(new Set([b, c]));
  }
  s.tasks = [{ ...a, sessionId: b.sessionId }, b, c];
  expect(group()).toBeUndefined();
  s.tasks = [a,b,c];
  s.settings.autopilot = true;
  expect(group()).toBeUndefined();
  s.settings.autopilot = false;
  s.engine.resumeAtLimitUnknown = true;
  expect(group()).toBeUndefined();
  s.engine.resumeAtLimitUnknown = false;
  s.engine.resumeAtLimit = Date.now() / 1000;
  expect(group()).toBeUndefined();
  delete s.engine.resumeAtLimit;
  s.engine.rateLimitExpiresAt = resetAt;
  expect(group()).toBeUndefined();
});

it("選択中に更新された仕事や新着は勝手に加えず、更新時刻が変われば選び直せる", async () => {
  const s = sharedReset();
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await screen.findByRole("button", { name: "3件を1回ずつ予約" });
  await user.click(included(19));
  const tasks = structuredClone(s.tasks);
  tasks[0].updatedAt = new Date(Date.now() + 1000).toISOString();
  tasks.push({...tasks[0], id:21, sessionId:"codex:book-21"});
  act(() => client.emit("tasks-changed", tasks));
  for (const id of [13, 19, 21]) expect(included(id)).not.toBeChecked();
  expect(included(18)).toBeChecked();
  act(() => client.emit("engine-changed", { ...s.engine, resumeAtLimit:resetAt + 300 }));
  expect(screen.getByRole("button", {name:"仕事を選択"})).toBeDisabled();
  expect(included(18)).not.toBeChecked();
  expect(client.calls.some(c => c.method === "scheduleResumesOnce")).toBe(false);
});

it("詳細から戻ると下書きは対象外。選んだ1件だけを指定時刻で予約し、残りと自動実行設定は保つ", async () => {
  const s = sharedReset();
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await screen.findByRole("button", { name: "3件を1回ずつ予約" });
  await user.click(ticket());
  await user.type(within(drawer()).getByRole("textbox", {name:"担当へのメッセージ"}), "今月分のみ");
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("checkbox", {name:/^#13 /})).toBeNull();
  await user.click(included(19));
  await user.click(screen.getByRole("button", {name:"1件を1回だけ予約"}));
  const result = await client.getSnapshot();
  expect(result.tasks.filter(t => t.resumeOnceAt).map(t => [t.id,t.resumeOnceAt])).toEqual([[18,new Date(resetAt*1000).toISOString()]]);
  expect(result.settings.autopilot).toBe(false);
  expect(client.calls.filter(c => c.method === "scheduleResumesOnce").map(c => c.args))
    .toEqual([[[{taskId:18,updatedAt:s.tasks[1].updatedAt}], resetAt]]);
  await user.click(ticket());
  expect(within(drawer()).getByRole("textbox", {name:"担当へのメッセージ"})).toHaveValue("今月分のみ");
});

it("選択した最後の1件が古ければ、先頭の予約も実績も残さない", async () => {
  const s = sharedReset();
  const client = createMockClient(s, "full");
  const items = s.tasks.map(t => ({taskId:t.id,updatedAt:t.updatedAt}));
  items[2].updatedAt = "old";
  await expect(client.scheduleResumesOnce(items, resetAt)).rejects.toThrow(/#19 の状態が変わりました/);
  expect((await client.getSnapshot()).tasks.some(t => t.resumeOnceAt)).toBe(false);
  expect((await client.getTaskEffort()).some(t => t.resumeSchedules)).toBe(false);
});

it("予約の失敗時は該当する番号を示し、選択を失わずに見直せる", async () => {
  const client = createMockClient(sharedReset(), "full");
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.spyOn(client, "scheduleResumesOnce").mockRejectedValueOnce(new Error("#19 の状態が変わりました。対象を確認してください"));
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await user.click(await screen.findByRole("button", { name: "3件を1回ずつ予約" }));
  const alert = screen.getByRole("alert");
  expect(alert).toHaveTextContent("一括予約はできませんでした。#19 の状態が変わりました");
  await user.click(within(alert).getByRole("button", {name:"閉じる"}));
  expect(screen.queryByRole("alert")).toBeNull();
  expect(included(19)).toBeChecked();
  await user.click(included(19));
  await user.click(screen.getByRole("button", {name:"2件を1回ずつ予約"}));
  expect((await client.getSnapshot()).tasks.filter(t => t.resumeOnceAt).map(t => t.id)).toEqual([13,18]);
});

it("更新一覧と別タブを往復しても、いったん外した仕事を予約しない", async () => {
  const s = sharedReset();
  s.tasks[0].statusDigest = { previous: "running", count: 1, through: 84 };
  s.tasks[0].statusChanges = [{ at: s.tasks[0].updatedAt, previous: "running", current: "needs_you", reason: "利用制限" }];
  const client = createMockClient(s, "full");
  const user = userEvent.setup();
  render(<FullApp client={client} />);
  await screen.findByRole("button", { name: "3件を1回ずつ予約" });
  await user.click(included(19));
  await user.click(screen.getByText("更新のある仕事 1件"));
  expect(screen.queryByRole("button", { name: "2件を1回ずつ予約" })).toBeNull();
  await user.click(screen.getByText("すべての仕事に戻る"));
  expect(included(19)).not.toBeChecked();
  await user.click(screen.getByText("開発"));
  await user.click(screen.getByText("ボード"));
  expect(included(19)).not.toBeChecked();
  await user.click(screen.getByRole("button", { name: "2件を1回ずつ予約" }));
  expect((await client.getSnapshot()).tasks.filter(t => t.resumeOnceAt).map(t => t.id)).toEqual([13,18]);
});

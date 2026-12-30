// ボードの振り分け・並び・表示用の小さな変換。画面から切り離してテストする。

import {
  BookText,
  CornerDownRight,
  GitPullRequest,
  Hash,
  Monitor,
  Pin,
  Repeat,
  MessageSquare,
  Server,
  User,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import type { Approval, Executor, ObservedCheck, Task, TaskStatus, Verification } from "../api/types";
import { STOPPED_SUFFIX } from "../lib/overview";
import { GithubIcon } from "../components/icons";

export interface Board {
  /** 「要対応」の先頭に出す承認待ち（待ちが長い順） */
  approvals: Approval[];
  needsYou: Task[];
  running: Task[];
  todo: Task[];
  blocked: Task[];
  /** done と dropped（新しい順）。どこまで「最近」かはバックエンドが決める（7日） */
  closed: Task[];
}

// prompts.rs の計画依頼。計画役がいない・決められなかった時は、回答を渡しても着手できない。
export function planRequest(t: Task) {
  const prefix = "踏む段階が決まっていません: ";
  if (t.status !== "needs_you" || t.plan !== null || !t.needs?.startsWith(prefix)) return null;
  const reason = t.needs.slice(prefix.length);
  if (reason.startsWith("オートメーションの図に、段階を決める計画役")) {
    return { manual: true, text: "計画役が設定されていません。作業の段階を選んでください。" };
  }
  if (reason.startsWith("計画役が決めずに終わりました。")) {
    return { manual: true, text: "計画役が段階を決められませんでした。作業の段階を選んでください。" };
  }
  return { manual: false, text: reason.split("\n\nアシスタントに答えを伝えると、計画役が")[0] || reason };
}

const time = (iso: string) => {
  const t = Date.parse(iso);
  return Number.isNaN(t) ? 0 : t;
};

/** 未完了の並び: 人が決めた並び順（rank）。AI もこの順に着手する */
export function compareOpen(a: Task, b: Task): number {
  return a.rank - b.rank || a.id - b.id;
}

export interface MoveResult {
  /** 動かした後の列の並び */
  order: number[];
  /** バックエンドに渡す「この直前に置く」チケット。末尾なら null */
  beforeId: number | null;
}

/** 列の中で activeId を overId の位置へ動かした結果。動かない時は null */
export function moveWithin(ids: number[], activeId: number, overId: number): MoveResult | null {
  const from = ids.indexOf(activeId);
  const to = ids.indexOf(overId);
  if (from < 0 || to < 0 || from === to) return null;
  const order = ids.filter((id) => id !== activeId);
  order.splice(to, 0, activeId);
  return { order, beforeId: order[to + 1] ?? null };
}

/** キーボード（Alt+↑/↓）で1つ上・下へ */
export function stepWithin(ids: number[], id: number, dir: -1 | 1): MoveResult | null {
  const over = ids[ids.indexOf(id) + dir];
  return over === undefined ? null : moveWithin(ids, id, over);
}

export function buildBoard(tasks: Task[], approvals: Approval[]): Board {
  const pending = approvals.filter((a) => a.status === "pending").sort((a, b) => time(a.createdAt) - time(b.createdAt));
  // 承認待ちのチケットは承認カード（#id 題を出す）と二重にしない
  const awaiting = new Set(pending.map((a) => a.taskId));
  const remaining = tasks.filter((t) => !awaiting.has(t.id));
  const pick = (...st: TaskStatus[]) => remaining.filter((t) => st.includes(t.status));
  return {
    approvals: pending,
    needsYou: pick("needs_you").sort(compareOpen),
    running: pick("running").sort(compareOpen),
    todo: pick("todo").sort(compareOpen),
    blocked: pick("blocked").sort(compareOpen),
    closed: pick("done", "dropped").sort((a, b) => time(b.updatedAt) - time(a.updatedAt)),
  };
}

/** 開発の工程（上流から順）。models.rs の DevPhase と同じ並び */
export const STATUS_LABEL: Record<TaskStatus, string> = {
  needs_you: "要対応",
  running: "実行中",
  todo: "新着",
  blocked: "ブロック",
  done: "完了",
  dropped: "取りやめ",
};

type IconComponent = LucideIcon | typeof GithubIcon;

const SOURCES: Record<string, { icon: IconComponent; label: string }> = {
  github: { icon: GithubIcon, label: "GitHub" },
  slack: { icon: Hash, label: "Slack" },
  notion: { icon: BookText, label: "Notion" },
  routine: { icon: Repeat, label: "定例" },
  chat: { icon: MessageSquare, label: "チャット" },
  followup: { icon: CornerDownRight, label: "後続" },
  pr_gate: { icon: GitPullRequest, label: "PRレビュー" },
  pr_fix: { icon: Wrench, label: "PR修正" },
};

export function sourceInfo(source: string): {
  icon: IconComponent;
  label: string;
} {
  return SOURCES[source] ?? { icon: Pin, label: source || "その他" };
}

export const EXECUTOR_BADGE: Record<Executor, { icon: LucideIcon; label: string; title: string }> = {
  background: {
    icon: Server,
    label: "バックグラウンド",
    title: "Belph がバックグラウンドで実行",
  },
  desktop: {
    icon: Monitor,
    label: "Desktop",
    title: "Claude Desktop の会話で実行",
  },
  human: { icon: User, label: "自分", title: "自分で対応" },
};

const pad = (n: number) => String(n).padStart(2, "0");
const localDay = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const monthDay = (ymd: string) => {
  const [, m, d] = ymd.split("-");
  return `${Number(m)}/${Number(d)}`;
};

/** 期限の表示。urgent は今日まで・期限切れ */
export function formatDue(due: string, now: Date = new Date()): { text: string; urgent: boolean } {
  const today = localDay(now);
  if (due === today) return { text: "今日まで", urgent: true };
  if (due < today) return { text: `${monthDay(due)} 期限切れ`, urgent: true };
  return { text: `〜${monthDay(due)}`, urgent: false };
}

/** 履歴などの時刻。今日なら時刻だけ */
export function formatTime(iso: string, now: Date = new Date()): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return localDay(d) === localDay(now) ? hm : `${d.getMonth() + 1}/${d.getDate()} ${hm}`;
}

/** 経過時間の短い表示（「たった今」「5分」「3時間」「2日」） */
export function formatAgo(iso: string, now: Date = new Date()): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "";
  const min = Math.floor(Math.max(0, now.getTime() - t) / 60000);
  if (min < 1) return "たった今";
  if (min < 60) return `${min}分`;
  const h = Math.floor(min / 60);
  if (h < 24) return `${h}時間`;
  return `${Math.floor(h / 24)}日`;
}

export function errorText(e: unknown): string {
  if (e instanceof Error) return e.message;
  return typeof e === "string" ? e : JSON.stringify(e);
}

// orchestrator::STOPPED_BLOCKER_SUFFIX は過去のチケットでも手動停止を識別する印。
export { STOPPED_SUFFIX };
export function blockerReason(blocker: string) {
  return blocker.endsWith(STOPPED_SUFFIX) ? blocker.slice(0, -STOPPED_SUFFIX.length) : blocker;
}

/** 実行開始時の定型文より、進行中の作業が分かる情報をカードと詳細の両方で優先する。 */
export function runningFocus(task: Task) {
  if (task.activity && task.quietSince)
    return { label: "終了未確認の操作", text: task.activity, mono: true };
  if (task.activity && (!task.statusLine || task.statusLine === "Claude Desktop で作業中"))
    return { label: "現在の操作", text: task.activity, mono: true };
  return task.statusLine ? { label: "進捗", text: task.statusLine } : null;
}

/** 新着の印と実行予約は別。自動実行がオンでも、まだ実行先が決まっていないことがある。 */
export function startCondition(task: Task, autopilot: boolean): string {
  if (task.executor === "human") return "自分の着手待ち";
  if (task.plan === null) return "段階の決定待ち";
  return autopilot ? "実行予約なし" : "自動実行オフ";
}

/** 実行予定はチケットの文章から推測せず、実際に登録された待ち条件から表示する。 */
export function automaticStep(task: Task, autopilot: boolean, reason?: string, now?: Date): string | null {
  if (task.executor === "human" || task.status === "running" || task.status === "done" ||
      task.status === "dropped" || task.blocker?.endsWith(STOPPED_SUFFIX)) return null;
  if (task.queued) {
    if (!autopilot) return "実行待ち · 自動実行オフ";
    if (reason) return reason;
    if (task.retryAt) return `${formatTime(task.retryAt, now)} 以降に自動再試行`;
    if (task.status === "todo" && task.plan === null) return "段階の決定待ち";
    return "実行役の順番待ち";
  }
  if (task.status === "needs_you" || (task.status === "blocked" && !task.watch)) return reason ?? null;
  if (task.status !== "blocked" || !task.watch) return null;
  const condition = {
    merged: "PR のマージ",
    closed: task.watch.url.includes("/issues/") ? "Issue のクローズ" : "PR のマージ・クローズ",
    checks_passed: "CI の通過",
  }[task.watch.until];
  const sample = task.watchSample;
  const off = autopilot ? "" : " · 自動実行オフ";
  if (task.blocker?.startsWith("レビュー待ち: ")) return null;
  if (reason) return reason + off;
  if (sample?.state === "NOT_FOUND" || sample?.state === "FORBIDDEN") {
    const why = sample.state === "FORBIDDEN" ? "監視先へのアクセス拒否" : "監視先を取得できません";
    const count = sample.unavailableCount ? `（連続${sample.unavailableCount}回）` : "";
    return why + count + (sample.needsReview ? " · 再判断が必要" : "") + off;
  }
  if (sample?.state === "CLOSED" && task.watch.until !== "closed") return "未マージで終了 · 再判断が必要" + off;
  if (sample?.state === "OPEN" && task.watch.until === "checks_passed" && ["FAILURE", "ERROR"].includes(sample.checks))
    return "CI 失敗 · 再判断が必要" + off;
  if (sample?.state === "MERGED" || (sample?.state === "CLOSED" && task.watch.until === "closed") ||
      (sample?.state === "OPEN" && task.watch.until === "checks_passed" && sample.checks === "SUCCESS"))
    return "前回確認時に条件達成" + off;
  if (!autopilot) return `${condition}待ち${off}`;
  return `${condition}待ち · ${task.watchSample ? "監視中" : "確認待ち"}`;
}

export function watchEvidence(task: Task): string | null {
  const sample = task.watchSample;
  if (!task.watch || !sample || task.status !== "blocked") return null;
  if (sample.state === "NOT_FOUND" || sample.state === "FORBIDDEN") {
    const why = sample.state === "FORBIDDEN" ? "アクセス拒否" : "監視先を取得できません";
    const count = sample.unavailableCount ? `（連続${sample.unavailableCount}回）` : "";
    return `${formatTime(sample.at)} 確認 · ${why}${count} · 条件達成は未確認`;
  }
  const states: Record<string, string> = { MERGED: "マージ済み", CLOSED: "クローズ済み", OPEN: "オープン" };
  const checks: Record<string, string> = { SUCCESS: "成功", FAILURE: "失敗", PENDING: "実行中", ERROR: "エラー", EXPECTED: "開始待ち" };
  const ci = sample.checks ? ` · CI ${checks[sample.checks] ?? sample.checks}` : "";
  return `${formatTime(sample.at)} 確認 · ${states[sample.state] ?? sample.state}${ci}`;
}

/** 受け入れ要件・工程とは別に、実行役が現在示している作業項目だけを数える。 */
export function workProgress(task: Task) {
  if (task.status !== "running" || task.executor !== "background" || !task.workerSteps?.length) return null;
  const steps = task.workerSteps;
  const total = steps.filter((s) => s.status !== "cancelled").length;
  const done = steps.filter((s) => s.status === "completed").length;
  const active = steps.filter((s) => s.status === "inProgress");
  const current = active.length ? active[0].text + (active.length > 1 ? ` ほか${active.length - 1}件` : "") : "";
  return { steps, count: total ? `作業 ${done}/${total} 件完了` : "全項目取り消し", current };
}

export function linkedCheck(task: Task, item: Verification) {
  if (!item.checkId) return undefined;
  return task.observedChecks?.find(c => c.checkId === item.checkId && !c.carried && !c.outdated);
}

/** 自己申告と照合済みの結果を区別し、更新された成功を現時点の成功として扱わない。 */
export function currentOutcome(task: Task, item: Verification): Verification["outcome"] {
  return item.outcome === "passed" && item.checkId && !linkedCheck(task, item) ? "unverified" : item.outcome;
}

export function checkStatus(item: ObservedCheck) {
  if (item.outdated) return "検証開始後に変更あり";
  const count = item.failureCount ?? 0;
  if (item.failed && count >= 2) return (item.carried ? "前回から未解決 · " : "") + `同条件で${count}回失敗`;
  if (item.failed) return item.carried ? "前回から未解決" : "実行失敗";
  if (item.exitCode == null) return "終了コード不明";
  if (item.recovered && count >= 2) return `${count}回失敗後に正常終了`;
  return item.recovered ? "再実行で正常終了" : "正常終了";
}

export function repeatedFailure(task: Task) {
  const repeated = task.observedChecks?.filter(c => c.failed && (c.failureCount ?? 0) >= 2);
  return repeated?.find(c => !c.diagnosisAt) ?? repeated?.[0];
}

export function checkHeadline(item: ObservedCheck) {
  const diagnosis = item.failed && item.diagnosisAt ? " · 調査依頼済み" : "";
  return `${checkStatus(item)} · ${item.label}${diagnosis}`;
}

export function operationConcern(task: Task) {
  const issues = task.operationIssues;
  if (!issues?.length || task.status === "done" || task.status === "dropped") return null;
  const first = issues[0];
  const outcome = first.outcome === "tool_failed" ? "失敗" : "取消";
  return `${outcome}の影響を再確認 · ${first.label || "操作名なし"}${issues.length > 1 ? ` ほか${issues.length - 1}件` : ""}`;
}

export function normalRecheck(task: Task, failure: NonNullable<Task["openFailures"]>[number]) {
  if (!failure.recheckExitedAt || !failure.checkId || !failure.currentCheckId || failure.checkId === failure.currentCheckId) return;
  return task.observedChecks?.find(c => c.checkId === failure.currentCheckId && c.at === failure.recheckExitedAt
    && !c.carried && !c.outdated && !c.failed && c.exitCode === 0);
}

export function openFailureHeadline(task: Task) {
  const rows = task.openFailures;
  if (!rows?.length) return null;
  const pending = rows.filter(f => !normalRecheck(task, f));
  if (!pending.length) return `再検証で正常終了 · 報告待ち ${rows.length}件`;
  const waiting = rows.length - pending.length;
  return `未解決の検証 ${pending.length}件 · ${pending[0].method}` + (waiting ? ` · ほか報告待ち ${waiting}件` : "");
}

/** 判断前に見せる一件。実行役の報告だけでは、観測した失敗や変更を打ち消さない。 */
export function verificationConcern(task: Task): string | null {
  const issue = operationConcern(task);
  if (issue) return issue;
  const checks = task.observedChecks ?? [];
  const items = task.brief?.verification ?? [];
  const failure = repeatedFailure(task) ?? checks.find(c => c.failed);
  if (failure) return checkHeadline(failure);
  const failed = items.find(v => v.outcome === "failed" && !task.openFailures?.some(
    f => f.checkId === v.checkId && f.method === v.method && normalRecheck(task, f)));
  if (failed) return "失敗の報告 · " + failed.method;
  const changed = checks.find(c => c.outdated);
  if (changed) return "検証開始後に変更あり · " + changed.label;
  const pending = openFailureHeadline(task);
  if (pending) return pending;
  const stale = items.find(v => v.checkId && !linkedCheck(task, v));
  if (stale) return "報告後に記録が更新 · " + stale.method;
  const gap = items.find(v => v.outcome === "unverified");
  if (gap) return "未確認 · " + gap.method;
  const unknown = checks.find(c => c.exitCode == null);
  return unknown ? "終了コード不明 · " + unknown.label : null;
}

export const resolutionLabel = {
  matched: "再検証成功・報告時に実行記録と照合",
  reported: "再検証成功・実行役の報告のみ",
  explained: "代替確認・影響なしの説明",
};

export function resolutionSummary(task: Task) {
  const r = task.resolutionSummary;
  if (!r) return null;
  return "失敗への対応 · " + [
    r.matched && `再検証・記録照合済み ${r.matched}件`,
    r.reported && `再検証・自己報告 ${r.reported}件`,
    r.explained && `根拠説明 ${r.explained}件`,
  ].filter(Boolean).join(" · ");
}

export function verificationSummary(task: Task) {
  const checks = task.brief?.verification ?? [];
  if (!checks.length) return null;
  const counts = { failed: 0, unverified: 0, passed: 0 };
  for (const item of checks) counts[currentOutcome(task, item)]++;
  return [
    counts.failed && `失敗 ${counts.failed}件`,
    counts.unverified && `未確認 ${counts.unverified}件`,
    counts.passed && `成功 ${counts.passed}件`,
  ].filter(Boolean).join(" · ");
}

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
import { formatTime, localDay } from "../lib/localTime";
export { formatTime };
import { pausedByProvider, scheduledResume } from "../lib/rateLimit";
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
/** 利用制限による停止は人への質問ではない。旧版の保存済み停止も対象にする。 */
export function limitNotice(text: string) {
  if (!pausedByProvider(text)) return null;
  return {
    title: text.startsWith("実行役の利用制限で止まりました。予約した1回の再開でも")
      ? "再開を試みましたが、利用制限が続いています" : "利用制限で一時停止",
    reason: text.includes("自動実行がオフ")
      ? "自動実行がオフのため、再試行の予約はありません。"
      : "再試行の予約はありません。",
  };
}

export function providerPause(task: Task) {
  if (scheduledResume(task)) return null;
  if (task.status !== "needs_you" || task.executor !== "background" || task.source === "pr_gate" || task.queued || task.retryAt || task.brief?.choices.length) return null;
  if (task.interruptedOnce) return {
    title:"アプリ終了で作業が中断しました",
    reason:"予約した再開は1回限りです。自動では再開しません。",
  };
  return limitNotice(task.needs ?? "");
}

/** 実行を予約した時刻と、利用枠を再判定する時刻は別。後者だけでは再開を約束しない。 */
export function retrySchedule(task: Task, autopilot: boolean, now?: Date, waitReason?: string) {
  const once = scheduledResume(task);
  if (once && waitReason) return {
    label: "再開待ち",
    next: waitReason,
    reason: formatTime(once, now) + " の再開予約",
  };
  if (once) return {
    label: "再開予約",
    next: `${formatTime(once, now)} 以降に1回だけ再開`,
    reason: "利用制限で一時停止",
  };
  if (autopilot && waitReason?.startsWith("起動待ち · ")) return null;
  if (task.status !== "blocked" || task.executor === "human" || !task.queued || !task.retryAt ||
      task.blocker?.endsWith(STOPPED_SUFFIX) || !Number.isFinite(Date.parse(task.retryAt))) return null;
  const at = formatTime(task.retryAt, now);
  return {
    label: autopilot ? "再試行待ち" : "自動実行オフ",
    next: autopilot ? `${at} 以降に自動再試行` : `自動実行オフ · ${at} の再試行は保留`,
    reason: (blockerReason(task.blocker ?? "") || task.statusLine)
      .replace(/^一時的なエラーのため、\d+分後にやり直す$/u, "一時的なエラー"),
  };
}

export function isPreviousDecision(task: Task, checkedAt?: string) {
  return task.status === "running" && !!task.lastAnsweredAt && !!checkedAt
    && Date.parse(checkedAt) < Date.parse(task.lastAnsweredAt);
}

export function blockerReason(blocker: string) {
  return blocker.endsWith(STOPPED_SUFFIX) ? blocker.slice(0, -STOPPED_SUFFIX.length) : blocker;
}

/** 未採用の案はその調査報告を表示している間だけ補う。最新の質問や停止理由を優先する。 */
export function currentFinding(task: Task) {
  const found = task.improvementFinding;
  if (!found || (task.status !== "running" && task.status !== "needs_you") ||
      providerPause(task) || task.retryAt || task.resumeOnceAt || planRequest(task) ||
      task.missedInstructions?.length || task.uncertainInstructions?.length || task.unreadReplies) return;
  if (!found.selected && (task.status !== "running" || found.evidence !== task.brief?.evidence)) return;
  return found;
}

/** 実行開始時の定型文より、進行中の作業が分かる情報をカードと詳細の両方で優先する。 */
export function runningFocus(task: Task) {
  if (task.activity && task.quietSince)
    return { label: "終了未確認の操作", text: task.activity, mono: true };
  const started = /^(?:着手しました|作業を開始しました|作業に着手しました|作業に着手)[。.]?$/.test(task.statusLine.trim());
  if (task.activity && (started || !task.statusLine || task.statusLine === "Claude Desktop で作業中"))
    return { label: "現在の操作", text: task.activity, mono: true };
  if (started) {
    const { lead } = resultParts(task.detail);
    return lead && lead !== task.title ? { label: "依頼内容", text: lead } : null;
  }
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
  if (task.queued || scheduledResume(task)) {
    const retry = retrySchedule(task, autopilot, now, reason);
    if (retry) return retry.next;
    if (!autopilot) return "実行待ち · 自動実行オフ";
    if (reason) return reason;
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

/** 本文・履歴・一覧で同じ区切りを使う。文中にある問い合わせの原文やコードは途中で切らない。 */
export function resultParts(report: string) {
  const text = report.trim();
  const chars = Array.from(text);
  if (chars.length <= 96 && text.split("\n").length <= 3) return { lead: text, body: "" };
  const pairs: Record<string,string> = { "「":"」", "『":"』", "（":"）", "(":")", "【":"】", "\u0060":"\u0060" };
  const ends: string[] = [];
  for (let i = 0; i < Math.min(chars.length, 180); i++) {
    const ch = chars[i];
    if (ends.length && ends[ends.length - 1] === ch) ends.pop();
    else if (ends[ends.length - 1] !== "\u0060" && pairs[ch]) ends.push(pairs[ch]);
    if (ends.length) continue;
    if ("。！？\n".includes(ch) || (".!?".includes(ch) && /^\s*$/.test(chars[i+1] ?? ""))) {
      const lead = chars.slice(0, i+1).join("").trimEnd();
      return { lead, body: text.slice(lead.length).trimStart() };
    }
  }
  // 区切りが見つからない原文は、切れ端を結論扱いしない。
  return chars.length <= 180 ? { lead: text, body: "" } : { lead: "", body: text };
}

export function resultPreview(report: string) {
  const { lead, body } = resultParts(report);
  return lead ? lead + (body ? "…" : "") : '報告 ' + Array.from(body).length + '文字';
}

/** 完了報告の要点と同じ抜粋なら、未読件数だけにする。 */
export function replyPreview(preview: string | undefined, visibleReport?: string | null) {
  if (!preview?.trim()) return null;
  const limited = Array.from(preview).length >= 101;
  if (limited && visibleReport?.trimStart().startsWith(preview.trimStart())) return null;
  const { lead, body } = resultParts(preview);
  if (!lead) return null;
  const shown = visibleReport && resultParts(visibleReport).lead;
  if (shown && shown.replace(/\s+/g, " ") === lead.replace(/\s+/g, " ")) return null;
  return lead + (body || limited ? "…" : "");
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
  const matches = task.observedChecks?.filter(c => c.checkId === item.checkId);
  if (matches?.length !== 1) return;
  const [check] = matches;
  if (check.carried || check.outdated) return;
  if (item.outcome === "passed" && (check.failed || check.exitCode !== 0)) return;
  if (item.outcome === "failed" && !check.failed) return;
  return check;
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
  if (item.exitCode !== 0) return "実行失敗";
  if (item.carried) return "前回の記録";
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
  const uncertain = checks.find(c => c.exitCode !== 0 || c.carried);
  if (uncertain) return checkHeadline(uncertain);
  const stale = items.find(v => v.checkId && !linkedCheck(task, v));
  if (stale) return "報告後に記録が更新 · " + stale.method;
  const gap = items.find(v => v.outcome === "unverified");
  return gap ? "未確認 · " + gap.method : null;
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

/** 二時点の内容から、その間の経緯や誰が書いたかは推定しない。 */
export function completionFile(task: Task) {
  const feedback = task.completedFeedback;
  if (task.status !== "done" || !feedback?.fileName || task.executor !== "background") return;
  const conflict = feedback.comparison === "changed" || !!feedback.unresolvedRead;
  const label = feedback.unresolvedRead
    ? (feedback.basis ? "報告の根拠が完了時の内容と違います" : "読み直しを確認できません")
    : feedback.comparison === "same" ? "却下時と内容が一致"
    : feedback.comparison === "changed" ? (feedback.reviewed ? "内容の違いを確認済み" : "却下時と内容が異なります") : "ファイルは未照合";
  return { ...feedback, fileName: feedback.fileName, label, conflict };
}

export function verificationSummary(task: Task) {
  const checks = task.brief?.verification ?? [];
  if (!checks.length) return null;
  const counts = { failed: 0, unverified: 0, reported: 0 };
  // 同じ終了通知を複数の報告が引用することがある。成功した主張の数とは限らない。
  const exited = new Set<string>();
  for (const item of checks) {
    const outcome = currentOutcome(task, item);
    if (outcome !== "passed") counts[outcome]++;
    else if (item.checkId) exited.add(item.checkId);
    else counts.reported++;
  }
  return [
    counts.failed && `失敗 ${counts.failed}件`,
    counts.unverified && `未確認 ${counts.unverified}件`,
    counts.reported && `実行役の報告のみ ${counts.reported}件`,
    exited.size && `コマンド正常終了 ${exited.size}件`,
  ].filter(Boolean).join(" · ");
}

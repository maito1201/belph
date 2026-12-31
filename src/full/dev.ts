import { scheduledResume } from "../lib/rateLimit";
// 開発ビューの集計。仕事（チケット）ごとに、その仕事が踏む段階の並び（チケットが持つ plan）と受け入れ要件の結果から、1行を作る。
// 段階の並びは仕事ごとに違う。PR のレビュー（検品のチケット）は、別のレビュアーが確かめる段階として同じ行に載せる。
// PR ビューは同じ行から、PR を持つ行だけを PR 1本＝1行として並べる。画面から切り離してテストする。

import type { ExpectedReview } from "../api/client";
import type { ChecksView, CheckStatus, PhaseRule, Task, TaskCheck } from "../api/types";
import { compareOpen, isPreviousDecision } from "./board";

/** レビューの型の id。仕事に結べない PR はこの型でレビューするので、型からは消せず、確かめる役も変えられない（phases.rs の PR_REVIEW） */
export const REVIEW_TYPE = "review";
export const SOURCE_GATE = "pr_gate";
export const SOURCE_FIX = "pr_fix";
/** gate.rs が PR の終わりに書く結果（同じ文言） */
export const PR_CLOSED = "PR はマージかクローズされました";
/** 人が判定済みの head は再度確認を求めない（gate.rs の MANUAL_OK）。 */
export const MANUAL_OK = "マージ可（人が判断）。手動で完了にしました";
/** gate.rs が修正待ちの時に書く blocker の書き出し。これ以外の blocked は人が保留にしたもの */
const FIX_WAIT_PREFIX = "修正待ち: ";
/** マージ済みの PR だけの行を出しておく期間 */
const SHIPPED_DAYS = 7;

/** まだ結果の無い項目は pending */
export type ItemStatus = CheckStatus | "pending";

export interface StageItem {
  id: string;
  title: string;
  /** 確かめ方（設定に書いた指示）。設定から消えた項目の結果では空 */
  how: string;
  status: ItemStatus;
  check: TaskCheck | null;
}

/** 段階の様子。passed: 済み / active: 今ここ / upcoming: これから / skipped: この仕事では通らない */
export type CellState = "passed" | "active" | "upcoming" | "skipped";

/** レビューの段階の中の様子（左から進む順） */
export type ReviewState = "waiting" | "checking" | "fixing" | "needsYou" | "mergeable" | "shipped";

export const REVIEW_LABEL: Record<ReviewState, string> = {
  waiting: "レビュー待ち",
  checking: "レビュー中",
  fixing: "修正中",
  needsYou: "要判断",
  mergeable: "マージ可",
  shipped: "マージ済み",
};

export interface StageCell {
  phase: string;
  label: string;
  verifier: PhaseRule["verifier"];
  state: CellState;
  items: StageItem[];
  ok: number;
  ng: number;
  human: number;
  /** 済みだが、項目ごとの結果が残っていない（結果を残すようになる前に通った・手で進めた） */
  unrecorded: boolean;
  /** 前の push に対する結果を出している */
  stale: boolean;
}

export interface PrInfo {
  preMerge: TaskCheck[];
  /** レビューは完了したが、報告と今回の変更の照合ができない。 */
  unconfirmed?: boolean;
  /** 画面で確認した判定対象。表示用の短い head や、過去のチェックからは補わない。 */
  expectedReview?: ExpectedReview;
  url: string | null;
  /** repo#番号 */
  label: string;
  title: string | null;
  /** 確かめた head（先頭7桁） */
  head: string | null;
  /** 差し戻して直しに回した回数 */
  rounds: number;
  summary: string | null;
}

export interface DevRow {
  /** 開発のチケット。開発のチケットが無い PR では、レビューのチケット */
  task: Task;
  /** PR のレビューのチケット */
  gate: Task | null;
  /** 進行中の修正のチケット */
  fix: Task | null;
  pr: PrInfo | null;
  review: ReviewState | null;
  cells: StageCell[];
  /** 今いる段階の位置（この仕事の並びの中）。全て済みなら段階の数。今の段階が並びに無ければ -1 */
  at: number;
  /** この仕事は終わった（全ての段階が済んだ・手で完了にした・PR が閉じた） */
  closed: boolean;
  /** 人が動く番 */
  attention: boolean;
  ok: number;
  total: number;
}

export interface Pipeline {
  /** 進行中の行（人が動く行を上に） */
  open: DevRow[];
  /** 終わった行（新しい順） */
  closed: DevRow[];
  /** 踏む段階がまだ決まっていない、進行中のチケット（計画役が決める・人が詳細で決める） */
  unplanned: Task[];
  /** PR ビューの行。PR 1本＝1行（仕事が出した PR はその仕事の行、仕事の無い PR は PR だけの行）。マージ済みは直近の分だけ */
  prs: DevRow[];
}

/** PR ビューで、人が動く PR を上に並べる順 */
const PR_ORDER: ReviewState[] = ["needsYou", "mergeable", "fixing", "checking", "waiting", "shipped"];

const time = (iso: string) => {
  const t = Date.parse(iso);
  return Number.isNaN(t) ? 0 : t;
};

/** 結果の1行目（gate.rs の verdict_of と同じ） */
export function verdictOf(result: string | null): "ok" | "fix" | "unknown" {
  const s = (result ?? "").trimStart();
  if (s.startsWith("マージ可")) return "ok";
  if (s.startsWith("要修正")) return "fix";
  return "unknown";
}

/** 修正役が人の返事待ち・ブロックで止まっている */
const fixWaitsForYou = (fix: Task | null) => fix != null && !scheduledResume(fix) && (fix.status === "needs_you" || fix.status === "blocked");

/** 人が保留にしたレビュー（gate.rs の is_held と同じ判定） */
const isHeld = (gate: Task) => gate.status === "blocked" && !(gate.blocker ?? "").startsWith(FIX_WAIT_PREFIX);

/** レビューのチケットと進行中の修正から、レビューの段階の中の様子を決める（決め方は gate.rs と揃える） */
export function reviewStateOf(gate: Task, openFix: Task | null): ReviewState {
  // 人が保留にしたレビューは、再開の判断が人にある
  if (isHeld(gate)) return "needsYou";
  // 修正中でも、修正役が人を待っているなら人の番
  if (gate.status === "blocked" && fixWaitsForYou(openFix)) return "needsYou";
  switch (gate.status) {
    case "todo":
      return "waiting";
    case "running":
      return "checking";
    case "blocked":
      return "fixing";
    case "needs_you":
      return "needsYou";
    default: {
      if (gate.result === PR_CLOSED) return "shipped";
      const v = verdictOf(gate.result);
      if (v === "ok") return "mergeable";
      // 要修正は数秒後に修正へ回る。結論が読めないものは人に回る
      return v === "fix" || openFix ? "fixing" : "needsYou";
    }
  }
}

/** 「マージ可（head abc1234）。根拠…」から head を読む */
const verdictHead = (result: string): string | null =>
  /^(?:マージ可|要修正)（head ([0-9a-fA-F]{7,40})）/.exec(result.trimStart())?.[1] ?? null;

// submit_pr_check は16進7桁以上。gate.rs の is_current と同様に短縮 SHA と完全 SHA を照合する。
const validHead = (head: string) => /^[0-9a-fA-F]{7,40}$/.test(head);
const sameHead = (a: string, b: string) => a.startsWith(b) || b.startsWith(a);

/** レビューの報告と同じ PR・同じ変更に残っている確認事項。報告文の表現からは推測しない。 */
function preMergeReview(task: Task, view: ChecksView | null): Pick<PrInfo, "preMerge" | "unconfirmed"> {
  if (task.source !== SOURCE_GATE || task.status !== "done" || task.result === MANUAL_OK || verdictOf(task.result) !== "ok") return { preMerge: [] };
  const gate = view?.gates.find(g => g.taskId === task.id && g.prUrl === task.sourceUrl);
  const unknown = { preMerge: [], unconfirmed: true };
  if (!view || !gate?.head || !validHead(gate.head) || gate.checkId == null) return unknown;
  const head = verdictHead(task.result ?? "");
  const current = gate.head;
  if (!head || !sameHead(current, head)) return unknown;
  const checks = view.checks.filter(c => c.taskId === task.id);
  if (!checks.length || checks.some(c => c.stale || c.status === "ng" || !c.head || !validHead(c.head)
    || !sameHead(current, c.head) || !sameHead(head, c.head))) return unknown;
  return { preMerge: checks.filter(c => c.status === "human") };
}

/** レビューの仕事が完了した範囲。過去の報告の「マージ可」を現在の PR の状態として抜粋しない。 */
export interface ReviewCompletion {
  text: string;
  beforeMerge?: boolean;
}

export function reviewCompletion(task: Task, view: ChecksView | null, location: "board" | "effort" = "board"): ReviewCompletion | null {
  if (task.source !== SOURCE_GATE || task.status !== "done") return null;
  if (task.result === PR_CLOSED) return { text: PR_CLOSED };
  const scope = location === "effort" ? " · マージは集計外" : "";
  if (task.result === MANUAL_OK) return { text: "人がレビューを完了" + scope };
  switch (verdictOf(task.result)) {
    case "ok": return preMergeReview(task, view).preMerge.length
      ? { text: "レビュー完了 · マージ前に人の確認あり", beforeMerge: true }
      : { text: "レビュー完了" + scope };
    case "fix": return { text: "レビュー完了 · 要修正" };
    default: return null;
  }
}

const isOpen = (t: Task) => t.status !== "done" && t.status !== "dropped";
const planOf = (t: Task): PhaseRule[] => t.plan ?? [];
const isReview = (t: Task) => t.source === SOURCE_GATE || t.source === SOURCE_FIX;
const isDev = (t: Task) => planOf(t).length > 0 && !isReview(t);

/** 段階の位置（0 始まり）と名前。並びに無い段階は位置 -1 で、id を名前にする */
export function stageInfo(stages: PhaseRule[], phase: string): { index: number; label: string } {
  const index = stages.findIndex((s) => s.phase === phase);
  return { index, label: index < 0 ? phase : stages[index].label };
}

/** 実行役が自分で進める最後の段階の位置（無ければ -1） */
export const lastWorkerStage = (stages: PhaseRule[]) => stages.reduce((last, s, i) => (s.verifier === "worker" ? i : last), -1);

function itemsOf(stage: PhaseRule, checks: TaskCheck[]): StageItem[] {
  const items: StageItem[] = stage.acceptance
    .filter((a) => a.enabled)
    .map((a) => {
      const check = checks.find((c) => c.id === a.id) ?? null;
      return { id: a.id, title: a.title, how: a.how, status: check?.status ?? "pending", check };
    });
  // 設定から消えた・対象を絞って外れた項目の結果も、出ているものは見せる
  for (const c of checks) {
    if (!items.some((i) => i.id === c.id)) items.push({ id: c.id, title: c.title, how: "", status: c.status, check: c });
  }
  return items;
}

function cell(stage: PhaseRule, state: CellState, checks: TaskCheck[]): StageCell {
  const items = state === "skipped" ? [] : itemsOf(stage, checks);
  const count = (s: ItemStatus) => items.filter((i) => i.status === s).length;
  return {
    phase: stage.phase,
    label: stage.label,
    verifier: stage.verifier,
    state,
    items,
    ok: count("ok"),
    ng: count("ng"),
    human: count("human"),
    unrecorded: state === "passed" && items.length > 0 && checks.length === 0,
    stale: checks.some((c) => c.stale),
  };
}

/**
 * 開発ビューの行。踏む段階を持つチケットごとに1行で、段階の並びはそのチケットのもの。そのチケットが出した PR のレビューは、並びの中の
 * 「別のレビュアーが確かめる段階」に載せる。開発のチケットが無い PR（自分で出した PR）は、レビューのチケットだけの行にして PR ビューにだけ出す。
 * library は段階の型（設定）。並びを持たない古いレビューのチケットの段階を補うのに使う。取りやめたチケットは出さない
 */
export function buildPipeline(tasks: Task[], library: PhaseRule[], view: ChecksView | null, now: number = Date.now()): Pipeline {
  // 回答済みの判断は再確認まで保留する。元の仕事と PR はそれぞれの実行役の回答時刻で比べる。
  const checksOf = (task: Task, phase: string) => (view?.checks ?? []).filter((c) =>
    c.taskId === task.id && c.phase === phase && !(c.status === "human" && isPreviousDecision(task, c.at))
  );
  const gates = tasks.filter((t) => t.source === SOURCE_GATE && t.status !== "dropped");
  /** レビューのチケットが確かめる段階（チケットが持つ。無ければレビューの型から） */
  const reviewStageOf = (gate: Task) => planOf(gate).find((s) => s.verifier === "reviewer") ?? library.find((s) => s.phase === REVIEW_TYPE) ?? null;

  const prOf = (gate: Task): { pr: PrInfo; fix: Task | null; review: ReviewState } => {
    const url = gate.sourceUrl;
    const fixes = url ? tasks.filter((t) => t.source === SOURCE_FIX && (t.sourceUrl ?? "").startsWith(`${url}#belph-fix-`)).sort((a, b) => a.id - b.id) : [];
    const open = fixes.filter(isOpen);
    const fix = open[open.length - 1] ?? null;
    const info = view?.gates.find((g) => g.taskId === gate.id);
    const manual = gate.status === "needs_you" ||
      (gate.status === "blocked" && gate.blocker?.startsWith(FIX_WAIT_PREFIX) && info?.fixTaskId != null);
    const [label, ...title] = gate.title.replace(/^(?:レビュー|検品) /, "").split(" ");
    const head = info?.head?.slice(0, 7) ?? verdictHead(gate.result ?? "")?.slice(0, 7) ?? /head ([0-9a-f]{7})/.exec(gate.statusLine)?.[1] ?? null;
    return {
      pr: {
        ...preMergeReview(gate, view),
        url, label, title: title.join(" ") || null, head, rounds: info?.rounds ?? fixes.length, summary: info?.summary ?? null,
        expectedReview: manual && info?.head && info.checkId != null && info.prUrl === url
          ? { head: info.head, checkId: info.checkId, updatedAt: gate.updatedAt, status: gate.status }
          : undefined,
      },
      fix,
      review: reviewStateOf(gate, fix),
    };
  };

  const finish = (task: Task, gate: Task | null, stages: PhaseRule[], at: number, closed: boolean, state: (i: number) => CellState): DevRow => {
    const linked = gate ? prOf(gate) : null;
    // レビューの結果は、レビューのチケットが持つ段階の id で届く
    const reviewPhase = gate ? reviewStageOf(gate)?.phase : undefined;
    const cells = stages.map((s, i) => cell(s, state(i), s.verifier === "reviewer" ? (gate ? checksOf(gate, reviewPhase ?? s.phase) : []) : checksOf(task, s.phase)));
    const shown = cells.filter((c) => c.state !== "skipped" && c.state !== "upcoming");
    const here = cells[at];
    return {
      task,
      gate,
      fix: linked?.fix ?? null,
      pr: linked?.pr ?? null,
      review: linked?.review ?? null,
      cells,
      at,
      closed,
      attention: !closed && ((task.status === "needs_you" && !scheduledResume(task)) || linked?.review === "needsYou" || (here?.state === "active" && here.human > 0)),
      ok: shown.reduce((n, c) => n + c.ok, 0),
      total: shown.reduce((n, c) => n + c.items.length, 0),
    };
  };

  const linkedGates = new Set<number>();
  const rows: DevRow[] = tasks
    .filter((t) => isDev(t) && t.status !== "dropped")
    .map((task) => {
      const gateId = view?.links.find((l) => l.taskId === task.id)?.gateTaskId;
      const gate = gates.find((g) => g.id === gateId) ?? null;
      if (gate) linkedGates.add(gate.id);
      const review = gate ? prOf(gate).review : null;
      // この仕事の並び。レビューの段階を持たない仕事の PR がレビューされていれば、末尾に足して見せる
      const own = planOf(task);
      const extra = gate && !own.some((s) => s.verifier === "reviewer") ? reviewStageOf(gate) : null;
      const stages = extra ? [...own, extra] : own;
      const reviewAt = stages.findIndex((s) => s.verifier === "reviewer");
      const idx = task.phase === null ? -1 : stageInfo(stages, task.phase).index;
      const lastWorker = lastWorkerStage(stages);
      // レビューが、実行役の段階を全て終えた後にある並びか（途中にある並びでは、レビューは通ってから先へ進んでいる）
      const tailReview = reviewAt > lastWorker;
      // 踏む段階を最後まで通して終えた: 実行役の最後の段階で完了にした、または最後のレビューが通って Belph が完了にした
      // （途中の段階で手で完了にしたチケットは、その段階のまま出す）
      const workerDone = task.status === "done" && (idx === lastWorker || (tailReview && idx === reviewAt));
      const reviewed = review === "shipped" || review === "mergeable";
      // 最後のレビューが通っても、PR がマージされるまでは人がマージする番として残す
      const reviewing = gate !== null && review !== "shipped" && tailReview;
      const at = workerDone ? (reviewing ? reviewAt : stages.length) : idx;
      const closed = task.status === "done" && !(workerDone && reviewing);
      return finish(task, gate, stages, at, closed, (i) => {
        if (stages[i].verifier === "reviewer") {
          // 先へ進んでいる・ここで全て終えたなら、レビューは通っている
          if (idx > i || (workerDone && idx === i)) return "passed";
          if (gate) return reviewed ? "passed" : "active";
          // PR のレビューがまだ始まっていない: ここで待っていれば進行中
          if (idx === i) return "active";
          return workerDone ? "skipped" : "upcoming";
        }
        if (workerDone || (idx >= 0 && i < idx)) return "passed";
        return i === idx ? "active" : "upcoming";
      });
    });

  // 開発のチケットが無い PR。レビューの段階だけを踏み、PR ビューにだけ出す
  const prOnly: DevRow[] = [];
  for (const gate of gates.filter((g) => !linkedGates.has(g.id))) {
    const stage = reviewStageOf(gate);
    if (!stage) continue;
    const { review } = prOf(gate);
    const shipped = review === "shipped";
    prOnly.push(finish(gate, gate, [stage], shipped ? 1 : 0, shipped, () => (shipped || review === "mergeable" ? "passed" : "active")));
  }

  // マージ・クローズされた PR は直近の分だけ出す（ずっと残すと終わった PR で埋まる）
  const recent = (r: DevRow) => r.review !== "shipped" || now - time(r.gate!.updatedAt) <= SHIPPED_DAYS * 24 * 60 * 60 * 1000;
  const rank = (r: DevRow) => (r.attention ? 0 : r.review === "mergeable" ? 1 : 2);
  return {
    open: rows.filter((r) => !r.closed).sort((a, b) => rank(a) - rank(b) || compareOpen(a.task, b.task)),
    closed: rows.filter((r) => r.closed).sort((a, b) => time(b.task.updatedAt) - time(a.task.updatedAt)),
    unplanned: tasks.filter((t) => t.plan === null && isOpen(t) && !isReview(t) && t.executor !== "human").sort(compareOpen),
    prs: [...rows.filter((r) => r.gate), ...prOnly]
      .filter(recent)
      .sort((a, b) => PR_ORDER.indexOf(a.review!) - PR_ORDER.indexOf(b.review!) || a.gate!.id - b.gate!.id),
  };
}

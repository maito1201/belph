import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import {
  ArrowRightLeft,
  Check,
  CircleCheck,
  Clock3,
  CircleDot,
  Dot,
  ExternalLink,
  Eye,
  FileDiff,
  Hand,
  ListChecks,
  LockOpen,
  Milestone,
  MessageSquare,
  Monitor,
  Plus,
  Rocket,
  RotateCcw,
  ShieldCheck,
  Square,
  Terminal,
  TriangleAlert,
  X,
  type LucideIcon,
} from "lucide-react";
import type { BelphClient } from "../api/client";
import { ApprovalQueue } from "./ApprovalCard";
import type { Approval, PhaseRule, Task, TaskDiff, TaskEvent } from "../api/types";
import { ApprovalHistory, revealHistory, visibleOperations } from "./ApprovalHistory";
import { StatusIcon } from "../components/icons";
import { scheduledResume, type ResumeWindow } from "../lib/rateLimit";
import { QuoteAction, useSelectedText } from "./QuoteAction";
import { needsFileReview } from "../lib/overview";
import { completionFile, resultParts, providerPause, retrySchedule, buildBoard, runningFocus, planRequest, verificationConcern, blockerReason, errorText, EXECUTOR_BADGE, formatDue, formatTime, sourceInfo, STATUS_LABEL } from "./board";
import { SOURCE_FIX, SOURCE_GATE, stageInfo, type DevRow, type PrInfo, type StageCell } from "./dev";
import TaskBrief, { FileOutcome, CheckDetails, DeliveryIssues, eventLabel, guidance, hasCheckDetails, hasUnreadRange, MessageText, PhaseCheck } from "./TaskBrief";
import PhaseRulesEditor from "./PhaseRulesEditor";
import StageChecks, { CELL_LABEL, cellTone } from "./StageChecks";
import { useFinishedDraft, useReviewDraft } from "./ReplyDrafts";
import { useReadAccess } from "./useReadAccess";
import { useAction } from "./useAction";
import { DIFF_STATUS_LABEL } from "./diff";
import DiffReview from "./DiffReview";
import { useTaskDiff } from "./useTaskDiff";
import { useTaskWorkspace, WorkspaceLocation } from "./TaskWorkspace";
import "./drawer.css";
import "./diff.css";

export interface TaskDrawerProps {
  resumeWindow?: ResumeWindow;
  lateReset?: number;
  pstack: boolean;
  autopilot: boolean;
  waitReason?: string;
  waitingForWorkspace?: boolean;
  handled: boolean;
  task: Task;
  client: BelphClient;
  onClose(): void;
  onConsult(id: number, text?: string): void;
  consultDraft?: { text: string; sending?: boolean };
  /** このタスクで判断を待っている操作 */
  approvals?: Approval[];
  /** 段階の型（設定）。この仕事の段階を編集する時に、型から足すのに使う */
  library: PhaseRule[];
  /** このチケットが載っている開発ビューの行（段階の付いた仕事・PR のレビューと修正）。無ければ null */
  row: DevRow | null;
}

interface Loaded {
  taskId: number;
  events: TaskEvent[];
  error: string | null;
}

const EVENT_ICON: Record<string, LucideIcon> = {
  created: Plus,
  status: ArrowRightLeft,
  progress: CircleDot,
  brief: ListChecks,
  phase: Milestone,
  tool: Terminal,
  tool_end: Terminal,
  tool_failed: TriangleAlert,
  tool_cancelled: Square,
  approval: ShieldCheck,
  result: CircleCheck,
  error: TriangleAlert,
  note: MessageSquare,
  instruction: MessageSquare,
  worker_reply: MessageSquare,
  push: Rocket,
  handoff: Hand,
  retry: RotateCcw,
  unblock: LockOpen,
  watch_ready: LockOpen,
  watch_recheck: Eye,
  drive: Eye,
};

/** 古いイベント文の先頭に付いた絵文字を落とす */
const stripEmoji = (text: string) => text.replace(/^\p{Extended_Pictographic}️?\s*/u, "");

function toolDuration(ev: TaskEvent) {
  if (!ev.toolStartedAt) return null;
  const ms = Date.parse(ev.at) - Date.parse(ev.toolStartedAt);
  if (!Number.isFinite(ms) || ms < 0) return null;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 1) return "1秒未満";
  if (seconds < 60) return `${seconds}秒`;
  return `${Math.floor(seconds / 60)}分${seconds % 60}秒`;
}

function ActivityTimeline({ events }: { events: TaskEvent[] }) {
  const [issuesOnly, setIssuesOnly] = useState(false);
  const rows = visibleOperations(events);
  const issues = rows.filter(e => e.kind === "tool_failed" || e.kind === "tool_cancelled");
  const filtered = issuesOnly && issues.length > 0;
  return <>
    {issues.length > 0 && <button className="link-btn" type="button" aria-pressed={filtered}
      onClick={() => setIssuesOnly(!filtered)}>
      {filtered ? "前後の記録も表示" : `表示中の操作失敗・取消に絞る（${issues.length}件）`}
    </button>}
    <ol className="timeline">
      {(filtered ? issues : rows).map(ev => {
        const Icon = EVENT_ICON[ev.kind] ?? Dot;
        const duration = toolDuration(ev);
        return (
          <li key={ev.id} className={`ev ev-${ev.kind}`}>
            <Icon className="ev-icon" width={14} height={14} aria-hidden="true" />
            {ev.kind === "approval" && ev.approval && ev.approval.taskId === ev.taskId && ev.approvalDecision != null
              ? <ApprovalHistory approval={ev.approval} decision={ev.approvalDecision} text={ev.text} />
              : <span className="ev-text">{eventLabel(ev.kind)}{stripEmoji(ev.text)}
              {duration && ev.toolStartedAt && <small className="ev-duration num">
                {formatTime(ev.toolStartedAt)} 開始 · {duration}
              </small>}
            </span>}
            <time className="ev-time num" dateTime={ev.at}>{formatTime(ev.at)}</time>
          </li>
        );
      })}
    </ol>
  </>;
}

function PreMergeReview({ pr, report, open, busy, onQuote }: {
  pr: PrInfo; report: string; open: () => void; busy: boolean; onQuote?: (text: string) => void;
}) {
  const root = useRef<HTMLElement>(null);
  const picked = useSelectedText(root, !!onQuote);
  return <section ref={root} className="drawer-focus pre-merge result-report" aria-label={pr.unconfirmed ? "レビュー完了" : "マージ前の確認"}>
    <div className="pre-merge-head">
      <strong>{pr.unconfirmed ? "レビュー完了" : "マージ前に確認"}</strong>
      {!pr.unconfirmed && pr.head && <code>head {pr.head}</code>}
      {!pr.unconfirmed && <button type="button" className="btn btn-s btn-primary" disabled={busy} onClick={open}>
        PR を開く <ExternalLink aria-hidden="true" />
      </button>}
    </div>
    {pr.unconfirmed && <p className="drawer-focus-text">今回の変更に対するレビュー項目は未確認です。</p>}
    {pr.preMerge.map(item => {
      const request = item.fix || item.evidence || item.title;
      return <div key={item.id}>
        <MessageText text={request} className="drawer-focus-text" />
        {item.evidence && item.evidence !== request && <dl className="brief-facts">
          <dt>根拠</dt><dd><MessageText text={item.evidence} /></dd>
        </dl>}
      </div>;
    })}
    <details className="brief-long result-body">
      <summary>レビュー報告の原文</summary>
      <p data-quote-source="result">{report}</p>
    </details>
    {picked && onQuote && <QuoteAction picked={picked} label="引用して相談" onPick={onQuote} />}
  </section>;
}

/** 状態ごとに一番見るべき情報（カードと同じ対応） */
function focusOf(task: Task): { label: string; text: string; mono?: boolean } | null {
  switch (task.status) {
    case "needs_you":
      return task.needs || task.statusLine ? { label: "対応内容", text: task.needs || task.statusLine } : null;
    case "blocked":
      return task.blocker || task.statusLine ? { label: "ブロック理由", text: blockerReason(task.blocker ?? "") || task.statusLine } : null;
    case "running":
      return runningFocus(task);
    case "done":
      return task.result || task.statusLine ? { label: task.completedFeedback ? "実行役の完了報告" : task.result ? "結果" : "最後の報告", text: task.result || task.statusLine } : null;
    case "dropped":
      return task.result || task.statusLine ? { label: "取りやめ", text: task.result || task.statusLine } : null;
    default:
      return null;
  }
}

/** 一覧で読んだ結論を同じ位置に保ち、根拠の一部を選択すれば同じ仕事の相談に移せる。 */
function ResultText({ text, onQuote }: { text: string; onQuote?: (text: string) => void }) {
  const { lead, body } = resultParts(text);
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const picked = useSelectedText(root, !!onQuote);
  return <div className="result-report" ref={root}>
    {lead && <p className="drawer-focus-text" data-quote-source="result" data-dense={lead.length > 64 || undefined}>{lead}</p>}
    {body && <details className="brief-long result-body" open={open} onToggle={e => setOpen(e.currentTarget.open)}>
      <summary onClick={e => { e.preventDefault(); setOpen(value => !value); }}>{open ? (lead ? "続きを閉じる" : "報告を閉じる") : lead ? "報告の続きを読む" : `報告を読む（${Array.from(body).length}文字）`}</summary>
      <p data-quote-source="result">{body}</p>
    </details>}
    {picked && onQuote && <QuoteAction picked={picked} label="引用して相談" onPick={onQuote} />}
  </div>;
}

function WatchHistory({ events }: { events: TaskEvent[] }) {
  const decisions = events.filter(e => e.kind === "watch_ready" || e.kind === "watch_recheck").slice(-4).reverse();
  if (!decisions.length) return null;
  const latest = decisions[0];
  const decision = (event: TaskEvent) => event.kind === "watch_ready" ? "条件を確認して再開を決定" : "再開予約を取り消して監視を継続";
  return <details className="status-history">
    <summary>監視の経緯 · {decision(latest)}</summary>
    <ol aria-label="監視による再開の判断">
      {decisions.map(event => <li key={event.id}>
        <time dateTime={event.at}>{formatTime(event.at)} 確認</time>
        <strong>{decision(event)}</strong>
        <p>{event.text}</p>
      </li>)}
    </ol>
  </details>;
}

function StatusHistory({ task }: { task: Task }) {
  const changes = task.statusChanges;
  if (!changes?.length || changes[0].current !== task.status) return null;
  const latest = changes[0];
  return (
    <details className="status-history">
      <summary>
        <span className="history-preview"><time dateTime={latest.at}>{formatTime(latest.at)}</time>
          {STATUS_LABEL[latest.previous]} → {STATUS_LABEL[latest.current]} · </span>状態の経緯
      </summary>
      <ol aria-label="直近の状態変更">
        {changes.map((change, index) => (
          <li key={index}>
            <time dateTime={change.at}>{formatTime(change.at)}</time>
            <strong>{STATUS_LABEL[change.previous]} → {STATUS_LABEL[change.current]}</strong>
            <p>{change.reason || "変更時の理由は未記録です"}</p>
          </li>
        ))}
      </ol>
    </details>
  );
}

function DiffSummary({ diff, onOpen, notes }: { diff: TaskDiff; notes?: string; onOpen(): void }) {
  const single = diff.files.length === 1 ? diff.files[0] : null;
  return (
    <section aria-label={diff.sharedWorktree ? "共有フォルダーの変更" : "変更したコード"}>
      {diff.sharedWorktree && <p>同じ作業フォルダーで他のチケットも実行されました。どの仕事による変更かは特定できません。</p>}
      <button type="button" className="drawer-diff-summary" onClick={onOpen}>
        <FileDiff size={15} aria-hidden="true" />
        <span>{diff.sharedWorktree ? "フォルダーの変更を確認" : "差分を確認"}</span>
        {notes && <span className="drawer-comment-count">{notes}</span>}
        <span className="drawer-diff-name">{single ? single.path : `${diff.files.length} ファイル`}</span>
        {diff.additions > 0 && <span className="diff-add num">+{diff.additions}</span>}
        {diff.deletions > 0 && <span className="diff-del num">−{diff.deletions}</span>}
        {diff.truncated && <small>本文省略</small>}
      </button>
    </section>
  );
}

/** 「完了」と違い、残っている指摘を人の判断で通す。 */
function ManualReview({ label, head, stage, fixId, busy, onCancel, onConfirm }: {
  label: string; head: string; stage: StageCell; fixId?: number; busy: boolean; onCancel(): void; onConfirm(): void;
}) {
  const pending = stage.items.filter(item => item.status === "pending").length;
  const remaining = [
    stage.ng && `要修正 ${stage.ng}件`,
    stage.human && `人の確認 ${stage.human}件`,
    pending && `未確認 ${pending}件`,
  ].filter(Boolean).join("、");
  return (
    <section className="manual-review" aria-label="マージ可の判定を確認">
      <p className="drawer-line"><strong>{label} · {head.slice(0, 7)}</strong></p>
      <p className="drawer-line">
        {remaining && <strong>{remaining}が残っています。</strong>}
        人の判断でレビューを通します。PR はマージされません。
      </p>
      {fixId != null && <p className="drawer-line">修正 #{fixId} は続行します。新しい push は再レビューの対象です。</p>}
      <button type="button" className="btn btn-s" autoFocus onClick={onCancel}>キャンセル</button>{" "}
      <button type="button" className="btn btn-danger btn-s" disabled={busy} onClick={onConfirm}>マージ可と記録</button>
    </section>
  );
}

export default function TaskDrawer({
  task,
  resumeWindow,
  lateReset,
  pstack,
  autopilot,
  waitReason,
  waitingForWorkspace,
  handled,
  client,
  onClose,
  onConsult,
  consultDraft,
  approvals: requests = [],
  library,
  row,
}: TaskDrawerProps) {
  // この仕事が踏む段階の並び
  const stages = task.plan ?? [];
  const [planning, setPlanning] = useState(false);
  const reviewNote = task.source === SOURCE_GATE || task.source === SOURCE_FIX;
  const [revision, refresh] = useState(0);
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const action = useAction();
  const body = useRef<HTMLDivElement>(null);
  const planReturn = useRef<{ button: HTMLButtonElement; scrollTop: number } | null>(null);
  const openPlan = (event: MouseEvent<HTMLButtonElement>) => {
    planReturn.current = { button: event.currentTarget, scrollTop: body.current?.scrollTop ?? 0 };
    setPlanning(true);
  };
  const tools = useRef<HTMLDetailsElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const { expanded, close: closeAccess, button: accessButton, list: accessList } = useReadAccess(task, client, headingRef);
  // 一覧で確認した依頼と、詳細で最初に判断する操作を一致させる。
  const { approvals } = buildBoard([task], requests.filter(a => a.taskId === task.id));
  const [openedApproval] = useState(approvals[0]?.id);
  const awaitingApproval = approvals.length > 0;
  const [confirming, setConfirming] = useState<string | null>(null);
  const [reviewOpen, setReviewOpen] = useState(false);
  const review = useReviewDraft(task.id);
  const { drafts, submitted, positions } = review.state;
  const notes = drafts.length ? `下書き ${drafts.length}件` : submitted.length ? `コメント ${submitted.length}件` : undefined;
  const onOpenDiff = () => {
    if (!positions) review.change({ positions: new Map() });
    setReviewOpen(true);
  };
  const approvalRevision = JSON.stringify(approvals.map(a => a.id));
  const changes = useTaskDiff(client, task.id, JSON.stringify([task.activeRun, task.sessionId, task.updatedAt, task.status, approvalRevision]));
  const { diff, error: loadError, loading: diffLoading, refresh: refreshDiff } = changes;
  const workspace = useTaskWorkspace(client, task, diff?.repoRoot ?? null, action.run, waitingForWorkspace);

  const messageRevision = JSON.stringify([task.instructionQueue, task.sentFeedbackId, task.previousFeedbackId, task.completedFeedback, task.pendingProgress, task.awaitingReplies,
    task.unreadReplies, task.missedInstructions, task.uncertainInstructions]);
  const readRevision = task.readGrants?.map((g) => `${g.id}:${g.uses}`).join(",");
  // タスクが更新されたら履歴も取り直す（取り直す間は前の履歴を出しておく）
  useEffect(() => {
    let alive = true;
    client
      .getTaskEvents(task.id)
      .then((events) => alive && setLoaded({ taskId: task.id, events: events.filter(e => e.taskId === task.id), error: null }))
      .catch((e) => alive && setLoaded({ taskId: task.id, events: [], error: errorText(e) }));
    return () => {
      alive = false;
    };
  }, [client, task.id, task.updatedAt, task.resumeOnceAt, task.queued, task.watchSample?.at, messageRevision, readRevision, approvalRevision, revision]);

  const question = !handled && !awaitingApproval && task.status === "needs_you" && !providerPause(task)
    ? task.needs || task.statusLine : null;
  useLayoutEffect(() => {
    if (body.current?.hidden) return;
    // 同じ仕事の新しい質問は、履歴を読んでいるときも先頭から。入力中は選択・変換を保つ。
    const typing = body.current?.contains(document.activeElement) && document.activeElement?.matches("input, textarea");
    if (typing && !question) return;
    if (body.current) body.current.scrollTop = 0;
    if (!typing && !document.activeElement?.closest(".read-grants, .read-toggle, dialog[open]")) headingRef.current?.focus({ preventScroll: true });
  }, [task.id, awaitingApproval, task.resumeOnceAt, question]);

  useLayoutEffect(() => {
    if (planning || !planReturn.current || !body.current) return;
    const { button, scrollTop } = planReturn.current;
    planReturn.current = null;
    // 着手条件を満たすと、元の「段階を決める」が消えることがある。
    if (!button.isConnected) {
      headingRef.current?.focus({ preventScroll: true });
      return;
    }
    const details = button.closest("details");
    if (details) details.open = true;
    body.current.scrollTop = scrollTop;
    button.focus({ preventScroll: true });
  }, [planning]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // 差分レビューなど、上に重なる画面が先に Esc を処理した時は閉じない
      if (e.key !== "Escape" || e.isComposing || e.keyCode === 229 || e.defaultPrevented) return;
      if (tools.current?.open) {
        tools.current.open = false;
        tools.current.querySelector("summary")?.focus();
        return;
      }
      if (!planning && expanded) closeAccess();
      else if (planning) setPlanning(false);
      else if (confirming) setConfirming(null);
      else onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, confirming, planning, expanded, closeAccess]);

  const history = loaded?.taskId === task.id ? loaded : null;
  const messageError = history && (history.error
    ? "アクティビティの取得に失敗しました: " + history.error
    : !hasUnreadRange(task, history.events) ? "返答が更新されました。未読の本文が揃っていません。"
    : task.missedInstructions?.some(id => !history.events.some(e => e.id === id && e.kind === "missed_instruction"))
      || task.uncertainInstructions?.some(id => !history.events.some(e => e.id === id && e.kind === "uncertain_instruction"))
      ? "送信を確認する指示の本文を取得できません。"
    : task.instructionQueue?.some(q => !history.events.some(e => q.id === e.id && q.kind === e.kind && (q.revision ?? 0) === (e.revision ?? 0)))
      ? "最新の指示を取得できていません。" : null);
  const src = sourceInfo(task.source);
  const SrcIcon = src.icon;
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const closed = task.status === "done" || task.status === "dropped";
  const finished = useFinishedDraft(task.id);
  const unsent = closed ? finished.text : undefined;
  const [discarding, setDiscarding] = useState(false);
  useLayoutEffect(() => {
    // 入力欄が消えた直後、見出しにフォーカスが戻ってから下書きが届く場合もある。
    if (!unsent || !body.current || body.current.hidden) return;
    if (document.activeElement !== document.body && document.activeElement !== headingRef.current) return;
    body.current.scrollTop = 0;
    headingRef.current?.focus({ preventScroll:true });
  }, [unsent]);
  const once = !awaitingApproval && scheduledResume(task);
  const canOpenDesktop = (closed || (!workspace.bound && !workspace.loading)) && !once && task.sessionId && !task.sessionId.includes(":") && task.activeRun == null && !awaitingApproval;
  const desktopAction = closed || (task.executor === "desktop" && task.status === "needs_you")
    ? "Claude Desktop で開く" : "Claude Desktop に引き継ぐ";
  const reviewGate = !awaitingApproval && !handled && task.source === SOURCE_GATE;
  const reviewStage = reviewGate && row?.gate?.id === task.id ? row.cells.find(c => c.verifier === "reviewer") : null;
  const expected = row?.pr?.expectedReview;
  const target = task.activeRun == null && expected && reviewStage && !reviewStage.stale
    && reviewStage.items.some(({ check }) => check?.taskId === task.id && check.head && check.head.length >= 7
      && expected.head.startsWith(check.head)) ? expected : null;
  // 確認を始めた時点のコミット・結果・チケットが変わったら判定をやり直す。
  const reviewKey = target ? JSON.stringify(target) : null;
  if (confirming && confirming !== reviewKey) setConfirming(null);
  const reviewDecision = reviewGate && (task.status === "needs_you" || !!confirming);
  const canStop = task.status === "running" || task.queued || task.watch;
  const reviewFile = needsFileReview(task);
  const displayStatus = awaitingApproval || reviewFile ? "needs_you" : handled ? "running" : task.status;
  const { button, next } = guidance({ task, approval: awaitingApproval, autopilot, waitReason });
  const canReply = !!button;
  const focusReply = canReply ? () => jump("reply") : undefined;
  const canFinish = !once && !closed && !awaitingApproval && task.source !== SOURCE_GATE;
  const manualFinish = canFinish && task.executor === "human";
  const ownTodo = manualFinish && task.status === "todo";
  const deadline = !closed && task.due && formatDue(task.due);
  const waiting = !awaitingApproval && (handled || task.status === "blocked" || task.status === "todo"
    || (task.status === "needs_you" && !!waitReason));
  const guidanceAbove = waiting && !!next;
  const diffError = loadError ?? (diff?.state === "error" ? diff.message || "差分を読み取れませんでした" : null);
  const changed = !diffLoading && diff?.taskId === task.id && diff.state === "ready" && diff.files.length > 0 ? diff : null;
  const code = changed && (changed.additions > 0 || changed.deletions > 0) ? changed : null;
  const hasChecks = hasCheckDetails(task, history?.events ?? []);
  const attention = verificationConcern(task);
  const checkPanel = hasChecks && <CheckDetails key={`checks-${task.id}`} task={task}
    events={history?.events ?? []} canReply={canReply} busy={action.pending} concern={attention} />;
  const jump = (name: string) => {
    const node = body.current?.querySelector<HTMLElement>(`[data-jump="${name}"]`);
    if (!node) return;
    node.focus({ preventScroll: true });
    node.scrollIntoView?.({ block: name === "reply" ? "nearest" : "start", inline: "nearest" });
  };
  const owner = handled ? "Belph の再開予定"
    : task.executor === "human" ? "あなたの作業"
    : task.watch && !task.queued ? "監視状況"
    : task.status === "todo" ? "着手条件" : "再開条件";
  const delivery = <DeliveryIssues task={task} events={history?.events ?? []} pstack={!!pstack}
    busy={action.pending} focusReply={focusReply}
    acknowledge={(eventId) => action.run(() => client.acknowledgeDeliveryIssue(task.id, eventId))} />;
  const request = planRequest(task);
  const selectPlan = request?.manual && !awaitingApproval && !handled && !reviewNote;
  const retry = !awaitingApproval && retrySchedule(task, autopilot, undefined, waitReason);
  const reason = retry ? { label: "停止理由", text: retry.reason } : request ? { label: request.manual ? "着手条件" : "計画役からの質問", text: request.text } : focusOf(task);
  const todoWork = task.detail.trim() || (!task.queued && task.statusLine.trim());
  const pause = !handled && !awaitingApproval && providerPause(task);
  const lastEvent = history?.events[history.events.length - 1];
  const reservationIssue = lastEvent && ["resume_failed", "resume_expired"].includes(lastEvent.kind) ? lastEvent : null;
  const restoreWorkspace = workspace.missing && !awaitingApproval && !closed &&
    (task.status === "blocked" || task.status === "todo" || !!pause);
  const focus = awaitingApproval ? null
    : restoreWorkspace ? { label:"再開条件", text:"専用の作業場所を確認できません" }
    : once && lateReset != null ? { label:"対応内容", text:"利用枠の更新前に予約が切れます" }
    : pause ? { label:"対応内容", text:pause.title }
    : handled && next ? { label: owner, text: next }
    : ownTodo ? { label: "自分の担当", text: todoWork || "" }
    : task.status === "todo" ? { label: todoWork ? "作業内容" : owner, text: todoWork || next || task.title }
    : reason;
  // 完了・取りやめの一言は見出しや結果と重なるので、焦点と違う時だけ出す
  const line = task.status === "running" && !task.quietSince
    ? task.activity
    : task.statusLine && task.statusLine !== focus?.text && task.status !== "done" ? task.statusLine : null;
  const sourceUrl = task.sourceUrl && /^https?:\/\//.test(task.sourceUrl) ? task.sourceUrl : null;
  const beforeMerge = reviewGate && row?.gate?.id === task.id && (row.pr?.preMerge.length || row.pr?.unconfirmed) ? row.pr : null;
  const file = !awaitingApproval && completionFile(task);
  const conflict = file && file.conflict;
  const canAskAgain = reviewFile && task.completedFeedback?.unresolvedRead && !unsent;
  const outcome = file && <FileOutcome task={task} events={history?.events ?? []} busy={action.pending}
    onRecheck={canAskAgain ? () => onConsult(task.id, consultDraft?.text ? undefined :
      "ファイルを変更せず、現在の内容でこの報告を再確認してください。結果が異なる場合は、違いと根拠を教えてください。") : undefined}
    drafting={!!consultDraft?.text} sending={consultDraft?.sending}
    onReview={() => void action.run(() => client.acknowledgeFileDifference(task.id, file.id))} />;
  // 読んでいた指示の照合結果が今届いたときに限り、その行へ視線を戻す。
  const lastSent = useRef<{task: number; id?: number} | null>(null);
  const comparedId = file ? file.id : null;
  useLayoutEffect(() => {
    const last = lastSent.current;
    lastSent.current = task.status === "running"
      ? { task:task.id, id:task.sentFeedbackId ?? task.previousFeedbackId } : null;
    if (comparedId == null || last?.task !== task.id || last.id !== comparedId ||
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    body.current?.querySelector<HTMLElement>(".file-result strong")?.animate?.(
      [{ backgroundColor:"color-mix(in srgb, currentColor 16%, transparent)" }, { backgroundColor:"transparent" }],
      { id:"file-compared", duration:560, easing:"ease-out" });
  }, [task.id, task.status, task.sentFeedbackId, task.previousFeedbackId, comparedId]);
  const quoteResult = unsent || consultDraft?.sending ? undefined : (part: string) =>
    onConsult(task.id, "完了報告からの引用\n" + part.split(/\r?\n/).map(line => "> " + line).join("\n") + "\n");

  return (
    <>
    <aside className={`drawer drawer-${displayStatus}`} role="dialog" aria-label={`#${task.id} ${task.title} の詳細`}>
      <header className="drawer-head">
        <span key={displayStatus} className="drawer-status">
          {once ? <Clock3 size={14} aria-hidden="true" /> : <StatusIcon status={displayStatus} />}
          <span>{awaitingApproval ? "承認待ち" : reviewFile ? "要確認" : lateReset != null ? "要対応" : pause ? "再開待ち" : retry ? retry.label : handled ? "Belph が対応中" : STATUS_LABEL[task.status]}</span>
          <span className="drawer-id mono">#{task.id}</span>
        </span>
        <h2 className="drawer-title" data-jump="summary" tabIndex={-1} ref={headingRef}>
          {task.title}
        </h2>
        {!planning && accessButton}
        {((!reviewDecision && !unsent && !canAskAgain) || canOpenDesktop || canStop) && <details ref={tools} className="drawer-tools" onBlur={e => {
          if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.open = false;
        }}>
          <summary aria-label="チケットの操作" title="チケットの操作">•••</summary>
          <div className="drawer-actions" onClick={e => {
            if ((e.target as Element).closest("button") && tools.current) tools.current.open = false;
          }}>
            {!reviewDecision && !unsent && !canAskAgain && <button type="button" className="btn" onClick={() => onConsult(task.id)} aria-label="アシスタントに相談">
              <MessageSquare />
              アシスタントに相談
            </button>}
            {canOpenDesktop && (
              <button
                type="button"
                className="btn"
                disabled={action.pending}
                onClick={() => void action.run(() => client.openInDesktop(task.id))}
              >
                <Monitor />
                {desktopAction}
              </button>
            )}
            {canStop && (
              <button
                type="button"
                className="btn btn-danger"
                disabled={action.pending}
                onClick={() => void action.run(() => client.stopTask(task.id))}
                aria-label={task.status === "running" ? "停止" : "自動再開を停止"}
              >
                <Square />
                {task.status === "running" ? "停止" : "自動再開を停止"}
              </button>
            )}
            {target && !reviewDecision && (
              <button type="button" className="btn" disabled={action.pending} onClick={() => setConfirming(reviewKey)}>
                <ShieldCheck />マージ可と判定…
              </button>
            )}
            {canFinish && !manualFinish && (
              <button
                type="button"
                className="btn"
                disabled={action.pending}
                onClick={() => void action.run(() => client.completeTask(task.id))}
                aria-label="完了にする"
              >
                <Check />
                完了にする
              </button>
            )}
          </div>
        </details>}
        <button type="button" className="icon-btn" onClick={onClose} aria-label="詳細を閉じる">
          <X />
        </button>
      </header>

      {!planning && accessList}
      <div className="drawer-body" ref={body} hidden={planning}>
        {!awaitingApproval && delivery}
        {conflict && outcome}
        {beforeMerge && task.result && sourceUrl ? (
          <PreMergeReview key={task.result} pr={beforeMerge} report={task.result} busy={action.pending} onQuote={quoteResult}
            open={() => void action.run(() => client.openUrl(sourceUrl))} />
        ) : focus && (
          <div className="drawer-focus">
            {(!handled || task.queued) && focus.label !== "対応内容" && <div className="drawer-focus-label">
              {focus.label}
              {ownTodo && deadline && <span className={deadline.urgent ? "drawer-due-urgent" : undefined}> · {deadline.text}</span>}
            </div>}
            {task.status === "done" && task.result && focus.text === task.result
              ? <ResultText key={task.result} text={task.result} onQuote={quoteResult} />
              : focus.text && <MessageText key={focus.text} className={focus.mono ? "drawer-focus-text mono" : "drawer-focus-text"} text={focus.text} />}
          </div>
        )}
        {!conflict && outcome}
        {pause && (!restoreWorkspace || reservationIssue) && (reservationIssue ? <div role="status" className="pause-reason"><MessageText text={reservationIssue.text} /></div>
          : <p className="pause-reason">{task.interruptedOnce ? pause.reason
            : task.canScheduleResume && resumeWindow === "unknown"
            ? "利用枠の更新時刻が不明なため、予約できません。"
            : task.canScheduleResume && typeof resumeWindow === "number"
            ? "利用枠の更新後に、この仕事だけ1回再開できます。"
            : task.canScheduleResume
            ? autopilot ? "再試行の予約はありません。" : "自動実行はオフのまま、この仕事だけ再開できます。"
            : !autopilot ? "自動実行がオフのため、再試行の予約はありません。" : pause.reason}</p>)}
        {once && <div className="resume-reservation" key={once}>
          <span>{lateReset != null ? "予約期限 " + formatTime(new Date(Date.parse(once) + 3600000).toISOString())
            + " · 利用枠の更新予定 " + formatTime(new Date(lateReset * 1000).toISOString())
            : (waitReason ? formatTime(once) + " の再開予約" : "利用制限で停止中") + " · " + formatTime(new Date(Date.parse(once) + 3600000).toISOString()) + " で予約終了"}
            {lateReset == null && !autopilot && !waitReason && " · 自動実行オフでも予約は有効"}</span>
          {lateReset != null && <button type="button" className="btn btn-s btn-primary" disabled={action.pending}
            onClick={() => void action.run(() => client.scheduleResumeOnce(task.id, task.updatedAt, lateReset, once))}>
            {formatTime(new Date(lateReset * 1000).toISOString())} 以降に変更
          </button>}
          <button type="button" className={lateReset != null ? "link-btn" : "btn btn-s"} disabled={action.pending}
            onClick={() => void action.run(() => client.cancelResumeOnce(task.id, once))}>予約を取り消す</button>
        </div>}
        {!once && retry && handled && waitReason && waitReason !== next && waitReason !== "自動再試行待ち" &&
          <p className="retry-condition">{waitReason}</p>}
        {!once && handled && reason && reason.text !== focus?.text && (
          <p className="drawer-line">{task.status === "blocked" ? "停止理由" : "検討中の質問"} · {reason.text}</p>
        )}
        {selectPlan && <button type="button" className="btn btn-primary" onClick={openPlan}>段階を決める</button>}
        {!awaitingApproval && line && !focus && <p className="drawer-line">{line}</p>}
        {guidanceAbove && !workspace.missing && lateReset == null && next !== focus?.text && <div className="drawer-wait"><strong>{owner}</strong><span>{next}</span></div>}
        {attention && checkPanel}
        {unsent && <section className="finished-draft" aria-label="実行役への下書き">
          <span>実行役への下書き · 未送信</span>
          <MessageText text={unsent} />
          <div>
            {discarding ? <>
              <button type="button" className="btn btn-s" onClick={() => setDiscarding(false)}>残す</button>
              <button type="button" className="btn btn-danger btn-s" onClick={() => {
                finished.clear();
                setDiscarding(false);
                headingRef.current?.focus();
              }}>下書きを破棄</button>
            </> : <>
              <button type="button" className="btn btn-s btn-primary" disabled={consultDraft?.sending}
                onClick={() => { onConsult(task.id, unsent); finished.clear(); }}>
                {consultDraft?.text ? "相談欄の末尾に追加" : "アシスタントの相談欄に移す"}
              </button>
              <button type="button" className="link-btn" onClick={() => setDiscarding(true)}>破棄…</button>
            </>}
          </div>
        </section>}
        {awaitingApproval && <ApprovalQueue guard={openedApproval !== approvals[0].id} approvals={approvals} task={task} client={client}
          context={<>
            <PhaseCheck task={task} row={row} approval />
            {code && !code.sharedWorktree && <DiffSummary diff={code} notes={notes} onOpen={onOpenDiff} />}
          </>} />}
        {messageError && <p className="inline-error" role="alert">{messageError}{" "}
          <button type="button" className="link-btn" onClick={() => refresh(n => n + 1)}>再読み込み</button>
        </p>}
        {awaitingApproval && delivery}
        {(workspace.first || restoreWorkspace || waitingForWorkspace) &&
          <WorkspaceLocation view={workspace} waiting={waitingForWorkspace} />}
        <TaskBrief key={`TaskBrief-${task.id}`} workspace={workspace} task={task} handled={handled} guidanceAbove={guidanceAbove} pstackClient={pstack ? client : undefined} autopilot={autopilot} waitReason={waitReason} row={row} events={history?.events ?? []}
          scheduleResume={pause && !workspace.missing && task.canScheduleResume && !messageError && resumeWindow !== "unknown"
            ? { at:resumeWindow, reserve:() => void action.run(() => client.scheduleResumeOnce(task.id, task.updatedAt, resumeWindow)) }
            : undefined}
          approval={awaitingApproval} busy={action.pending} focusReply={focusReply}
          openWatch={(url) => void action.run(() => client.openUrl(url))}
          readReplies={(through) => void action.run(() => client.readReplies(task.id, through))}
          revise={async (eventId, revision, kind, text) => {
            const ok = await action.run(() => client.editInstruction(task.id, eventId, revision, kind, text));
            refresh(n => n + 1);
            return ok;
          }}
          withdraw={async (eventId, revision) => {
            await action.run(() => client.withdrawInstruction(task.id, eventId, revision));
            refresh((n) => n + 1);
          }}
          send={async (message, step, guide, origin) => {
            if (workspace.startError) workspace.clearError();
            const ok = await action.run(() => client.messageTask(task.id, message, { ...task, ...origin }, task.status === "needs_you" ? task.brief?.reportedAt ?? task.needs : step ?? null, guide));
            if (ok) refresh((n) => n + 1);
            else if (task.status !== "running") workspace.refresh();
            return ok;
          }} />

        {reviewDecision && <div className="review-decision">
          {!confirming && <>
            <button type="button" className="btn btn-primary" onClick={() => onConsult(task.id)}>対応方針をアシスタントに相談</button>
            {sourceUrl && <button type="button" className="link-btn" disabled={action.pending}
              onClick={() => void action.run(() => client.openUrl(sourceUrl))}>PR を開く <ExternalLink size={13} aria-hidden="true" /></button>}
          </>}
          {target && row?.pr && reviewStage && (confirming ? (
            <ManualReview label={row.pr.label} head={target.head} stage={reviewStage} fixId={row.fix?.id}
              busy={action.pending} onCancel={() => setConfirming(null)}
              onConfirm={() => {
                setConfirming(null);
                void action.run(() => client.completeTask(task.id, target));
              }} />
          ) : (
            <button type="button" className="link-btn" disabled={action.pending} onClick={() => setConfirming(reviewKey)}>
              マージ可と判定…
            </button>
          ))}
        </div>}
        {manualFinish && <button type="button" className="btn btn-primary drawer-finish" disabled={action.pending}
          onClick={() => void action.run(() => client.completeTask(task.id))}>完了にする</button>}
        {action.error && (
          <p className="inline-error" role="alert">
            操作に失敗しました: {action.error}
          </p>
        )}

        {!attention && checkPanel}
        {!workspace.first && !restoreWorkspace && !waitingForWorkspace && <WorkspaceLocation view={workspace} />}
        {!awaitingApproval && code && !code.sharedWorktree && (
          <DiffSummary diff={code} notes={notes} onOpen={onOpenDiff} />
        )}
        {!code && !diffLoading && notes && <button type="button" className="drawer-diff-summary" onClick={onOpenDiff}>
          <MessageSquare size={15} aria-hidden="true" />{drafts.length ? "行コメントの下書き" : "以前の行コメント"} {drafts.length || submitted.length}件
        </button>}
        <StatusHistory key={`StatusHistory-${task.id}`} task={task} />
        <WatchHistory key={`WatchHistory-${task.id}`} events={history?.events ?? []} />

        <details className="drawer-more" open={!selectPlan && task.plan === null && !task.sessionId && !canReply && !awaitingApproval}>
          <summary>チケット情報と段階</summary>
          {diffError && <p className="inline-error">
            変更の取得に失敗しました: {diffError}{" "}
            <button type="button" className="link-btn" onClick={refreshDiff} disabled={diffLoading}>変更を読み直す</button>
          </p>}
          {code?.sharedWorktree && <DiffSummary diff={code} notes={notes} onOpen={onOpenDiff} />}
          {changed && !code && <section className="drawer-section">
            <h3>{changed.sharedWorktree ? "共有フォルダーのファイル変更" : "ファイルの変更"}</h3>
            {changed.files.map(file => <p className="drawer-line" key={file.path}>
              {DIFF_STATUS_LABEL[file.status]} · {file.oldPath && <><bdi>{file.oldPath}</bdi> → </>}<bdi>{file.path}</bdi>
              {file.binary && "（バイナリ）"}
            </p>)}
          </section>}
          {!pause && !retry && line && focus && line !== focus.text && <p className="drawer-line">{line}</p>}
          <dl className="drawer-props">
            {task.phase && (
              <>
                <dt>段階</dt>
                <dd>
                  {/* 行があれば、段階ごとの様子（済み・進行中・これから）を行のとおりに出す。実行役の段階を最後まで終えたチケットは全て済みになり、
                      途中の段階で手で完了にしたチケットは、その段階のまま出る */}
                  <ol
                    className="phase-steps"
                    aria-label={row && row.at >= stages.length ? "開発の段階: 全て済み" : `開発の段階: ${(row ? row.cells[row.at]?.label : null) ?? stageInfo(stages, task.phase).label}`}
                  >
                    {row
                      ? row.cells
                          .filter((c) => c.state !== "skipped")
                          .map((c) => (
                            <li
                              key={c.phase}
                              className={c.state === "passed" ? "is-past" : c.state === "active" ? "is-now" : ""}
                              aria-current={c.state === "active" ? "step" : undefined}
                              title={CELL_LABEL[cellTone(c)]}
                            >
                              {c.label}
                            </li>
                          ))
                      : stages.map((p, i) => {
                          const at = stageInfo(stages, task.phase!).index;
                          return (
                            <li key={p.phase} className={i < at ? "is-past" : i === at ? "is-now" : ""} aria-current={i === at ? "step" : undefined}>
                              {p.label}
                            </li>
                          );
                        })}
                  </ol>
                </dd>
              </>
            )}
            <dt>実行</dt>
            <dd>
              <ExeIcon width={14} height={14} aria-hidden="true" />
              {exe.title}
            </dd>
            <dt>取得元</dt>
            <dd>
              <SrcIcon width={14} height={14} aria-hidden="true" />
              {src.label}
              {sourceUrl && !reviewDecision && !beforeMerge?.preMerge.length && (
                <button
                  type="button"
                  className="link-btn drawer-src-link"
                  onClick={() => void action.run(() => client.openUrl(sourceUrl))}
                >
                  元のページ
                  <ExternalLink aria-hidden="true" />
                </button>
              )}
            </dd>
            {!ownTodo && deadline && (
              <>
                <dt>期限</dt>
                <dd className="num">{deadline.text}</dd>
              </>
            )}
            {task.cwd && !workspace.bound && (
              <>
                <dt>作業ディレクトリ</dt>
                <dd className="mono">{task.cwd}</dd>
              </>
            )}
            {task.costUsd > 0 && (
              <>
                <dt>コスト</dt>
                <dd className="num">${task.costUsd.toFixed(2)}</dd>
              </>
            )}
            <dt>更新</dt>
            <dd className="num">{formatTime(task.updatedAt)}</dd>
            <dt>作成</dt>
            <dd className="num">{formatTime(task.createdAt)}</dd>
          </dl>

          {!selectPlan && (row || !reviewNote) && (
            <section className="drawer-section">
              <h3 className="drawer-plan-head">
                段階と受け入れ要件
                {!reviewNote && (
                  <button type="button" className="btn btn-ghost btn-s" onClick={openPlan}>
                    <ListChecks aria-hidden="true" />
                    {stages.length > 0 ? "段階を編集" : "段階を決める"}
                  </button>
                )}
              </h3>
              {!row && (
                <p className="drawer-plan-note">
                  {task.plan === null ? "この仕事が踏む段階は、まだ決まっていません。決まるまで実行役は着手しません。" : "段階を踏まない仕事です（受け入れ要件を確かめずに進みます）。"}
                </p>
              )}
              {row && <StageChecks row={row} onOpenUrl={row.pr?.url === sourceUrl ? undefined :
                (url) => void action.run(() => client.openUrl(url))} />}
            </section>
          )}

          {task.detail && task.detail !== focus?.text && (
            <section className="drawer-section">
              <h3>内容</h3>
              <p className="drawer-detail">{task.detail}</p>
            </section>
          )}

        </details>
        {history && history.events.length > 0 && <details className="drawer-more" onToggle={event => revealHistory(event.currentTarget)}>
          <summary>作業履歴</summary>
          <ActivityTimeline key={task.id} events={history.events} />
        </details>}
      </div>
      {planning && (
        <div className="drawer-body drawer-planning">
          <PhaseRulesEditor rules={stages} client={client} task={{ id: task.id, library }}
            initial={task.phase ?? undefined} onClose={() => setPlanning(false)} />
        </div>
      )}
    </aside>
    {reviewOpen && <DiffReview task={task} changes={changes} awaitingApproval={awaitingApproval}
      events={history?.events ?? []}
      canAsk={canReply && !awaitingApproval && !action.pending && !!history && !messageError}
      send={async (message, submission) => {
        await client.messageTask(task.id, message, task, undefined, undefined, submission);
        refresh(n => n + 1);
      }}
      onClose={() => setReviewOpen(false)} />}
    </>
  );
}

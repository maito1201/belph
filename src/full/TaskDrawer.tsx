import { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowRightLeft,
  Check,
  CircleCheck,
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
import ApprovalCard from "./ApprovalCard";
import type { Approval, PhaseRule, Task, TaskDiff, TaskEvent } from "../api/types";
import { StatusIcon } from "../components/icons";
import { buildBoard, runningFocus, planRequest, verificationConcern, blockerReason, errorText, EXECUTOR_BADGE, formatDue, formatTime, sourceInfo, STATUS_LABEL } from "./board";
import { SOURCE_FIX, SOURCE_GATE, stageInfo, type DevRow, type StageCell } from "./dev";
import TaskBrief, { CheckDetails, eventLabel, guidance, hasCheckDetails, hasUnreadRange, MessageText, PhaseCheck, WorkerPlan } from "./TaskBrief";
import PhaseRulesEditor from "./PhaseRulesEditor";
import StageChecks, { CELL_LABEL, cellTone } from "./StageChecks";
import { useAction } from "./useAction";
import { DIFF_STATUS_LABEL } from "./diff";
import DiffReview from "./DiffReview";
import { useTaskDiff } from "./useTaskDiff";
import "./drawer.css";
import "./diff.css";

export interface TaskDrawerProps {
  pstack: boolean;
  autopilot: boolean;
  waitReason?: string;
  handled: boolean;
  task: Task;
  client: BelphClient;
  onClose(): void;
  /** 「アシスタントに相談」: チャット入力欄に #id を入れる */
  onConsult(id: number): void;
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
  const paired = new Set(events.map(e => e.toolStartId).filter(id => id != null));
  const rows = events.filter(e => e.kind !== "tool" || !paired.has(e.id)).reverse();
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
            <span className="ev-text">{eventLabel(ev.kind)}{stripEmoji(ev.text)}
              {duration && ev.toolStartedAt && <small className="ev-duration num">
                {formatTime(ev.toolStartedAt)} 開始 · {duration}
              </small>}
            </span>
            <time className="ev-time num" dateTime={ev.at}>{formatTime(ev.at)}</time>
          </li>
        );
      })}
    </ol>
  </>;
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
      return task.result || task.statusLine ? { label: task.result ? "結果" : "最後の報告", text: task.result || task.statusLine } : null;
    case "dropped":
      return task.result || task.statusLine ? { label: "取りやめ", text: task.result || task.statusLine } : null;
    default:
      return null;
  }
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

function DiffSummary({ diff, onOpen }: { diff: TaskDiff; onOpen(): void }) {
  const single = diff.files.length === 1 ? diff.files[0] : null;
  return (
    <section aria-label={diff.sharedWorktree ? "共有フォルダーの変更" : "変更したコード"}>
      {diff.sharedWorktree && <p>同じ作業フォルダーで他のチケットも実行されました。どの仕事による変更かは特定できません。</p>}
      <button type="button" className="drawer-diff-summary" onClick={onOpen}>
        <FileDiff size={15} aria-hidden="true" />
        <span>{diff.sharedWorktree ? "フォルダーの変更を確認" : "差分を確認"}</span>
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
  pstack,
  autopilot,
  waitReason,
  handled,
  client,
  onClose,
  onConsult,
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
  const tools = useRef<HTMLDetailsElement>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  // 一覧で確認した依頼と、詳細で最初に判断する操作を一致させる。
  const { approvals } = buildBoard([task], requests.filter(a => a.taskId === task.id));
  const firstApprovalId = approvals[0]?.id;
  const [confirming, setConfirming] = useState<string | null>(null);
  const [reviewOpen, setReviewOpen] = useState(false);
  const onOpenDiff = () => setReviewOpen(true);
  const changes = useTaskDiff(client, task.id, JSON.stringify([task.activeRun, task.updatedAt, task.status]));
  const { diff, error: loadError, loading: diffLoading, refresh: refreshDiff } = changes;

  const messageRevision = JSON.stringify([task.instructionQueue, task.pendingProgress, task.awaitingReplies,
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
  }, [client, task.id, task.updatedAt, task.queued, task.watchSample?.at, messageRevision, readRevision, revision]);

  useLayoutEffect(() => {
    // 別の承認の却下理由を入力中なら、その入力位置を保つ。
    if (body.current?.contains(document.activeElement) && document.activeElement?.matches("input, textarea")) return;
    if (body.current) body.current.scrollTop = 0;
    headingRef.current?.focus({ preventScroll: true });
  }, [task.id, firstApprovalId]);

  useLayoutEffect(() => {
    if (planning) body.current?.querySelector(".prc")?.scrollIntoView?.({ block: "start" });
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
      if (confirming) setConfirming(null);
      else onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, confirming]);

  const history = loaded?.taskId === task.id ? loaded : null;
  const messageError = history && (history.error
    ? "アクティビティの取得に失敗しました: " + history.error
    : !hasUnreadRange(task, history.events) ? "返答が更新されました。未読の本文が揃っていません。"
    : task.instructionQueue?.some(q => !history.events.some(e => q.id === e.id && q.kind === e.kind && (q.revision ?? 0) === (e.revision ?? 0)))
      ? "最新の指示を取得できていません。" : null);
  const src = sourceInfo(task.source);
  const SrcIcon = src.icon;
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const awaitingApproval = approvals.length > 0;
  const closed = task.status === "done" || task.status === "dropped";
  const canOpenDesktop = task.sessionId && !task.sessionId.includes(":") && task.activeRun == null && !awaitingApproval;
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
  const displayStatus = awaitingApproval ? "needs_you" : handled ? "running" : task.status;
  const { button, next } = guidance({ task, approval: awaitingApproval, autopilot, waitReason });
  const canReply = !!button;
  const canFinish = !closed && !awaitingApproval && task.source !== SOURCE_GATE;
  const manualFinish = canFinish && task.executor === "human";
  const ownTodo = manualFinish && task.status === "todo";
  const deadline = task.due && formatDue(task.due);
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
  const request = planRequest(task);
  const selectPlan = request?.manual && !awaitingApproval && !handled && !reviewNote;
  const reason = request ? { label: request.manual ? "着手条件" : "計画役からの質問", text: request.text } : focusOf(task);
  const todoWork = task.detail.trim() || (!task.queued && task.statusLine.trim());
  const focus = awaitingApproval ? null
    : handled && next ? { label: owner, text: next }
    : ownTodo ? { label: "自分の担当", text: todoWork || "" }
    : task.status === "todo" ? { label: todoWork ? "作業内容" : owner, text: todoWork || next || task.title }
    : reason;
  // 完了・取りやめの一言は見出しや結果と重なるので、焦点と違う時だけ出す
  const line = task.status === "running" && !task.quietSince
    ? task.activity
    : task.statusLine && task.statusLine !== focus?.text && task.status !== "done" ? task.statusLine : null;
  const sourceUrl = task.sourceUrl && /^https?:\/\//.test(task.sourceUrl) ? task.sourceUrl : null;

  return (
    <>
    <aside className={`drawer drawer-${displayStatus}`} role="dialog" aria-label={`#${task.id} ${task.title} の詳細`}>
      <header className="drawer-head">
        <span className="drawer-status">
          <StatusIcon status={displayStatus} />
          <span>{awaitingApproval ? "承認待ち" : handled ? "Belph が対応中" : STATUS_LABEL[task.status]}</span>
          <span className="drawer-id mono">#{task.id}</span>
        </span>
        <h2 className="drawer-title" data-jump="summary" tabIndex={-1} ref={headingRef}>
          {task.title}
        </h2>
        {(!reviewDecision || canOpenDesktop || canStop) && <details ref={tools} className="drawer-tools" onBlur={e => {
          if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.open = false;
        }}>
          <summary aria-label="チケットの操作" title="チケットの操作">•••</summary>
          <div className="drawer-actions" onClick={e => {
            if ((e.target as Element).closest("button") && tools.current) tools.current.open = false;
          }}>
            {!reviewDecision && <button type="button" className="btn" onClick={() => onConsult(task.id)} aria-label="アシスタントに相談">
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

      <div className="drawer-body" ref={body}>
        {focus && (
          <div className="drawer-focus">
            {(!handled || task.queued) && focus.label !== "対応内容" && <div className="drawer-focus-label">
              {focus.label}
              {ownTodo && deadline && <span className={deadline.urgent ? "drawer-due-urgent" : undefined}> · {deadline.text}</span>}
            </div>}
            {focus.text && <MessageText key={focus.text} className={focus.mono ? "drawer-focus-text mono" : "drawer-focus-text"} text={focus.text} />}
          </div>
        )}
        {handled && reason && reason.text !== focus?.text && (
          <p className="drawer-line">{task.status === "blocked" ? "停止理由" : "検討中の質問"} · {reason.text}</p>
        )}
        {selectPlan && (planning
          ? <PhaseRulesEditor key={task.id} rules={stages} client={client} task={{ id: task.id, library }} onClose={() => setPlanning(false)} />
          : <button type="button" className="btn btn-primary" onClick={() => setPlanning(true)}>段階を決める</button>)}
        {!awaitingApproval && line && !focus && <p className="drawer-line">{line}</p>}
        {guidanceAbove && next !== focus?.text && <div className="drawer-wait"><strong>{owner}</strong><span>{next}</span></div>}
        {attention && checkPanel}
        {approvals.map((approval, index) => (
          <ApprovalCard inDrawer key={approval.id} approval={approval} task={task} client={client}
            context={index === 0 && <PhaseCheck task={task} row={row} approval />} />
        ))}
        <WorkerPlan key={`WorkerPlan-${task.id}`} task={task} events={history?.events ?? []} busy={action.pending} focusReply={canReply ? () => jump("reply") : undefined} />
        {messageError && <p className="inline-error" role="alert">{messageError}{" "}
          <button type="button" className="link-btn" onClick={() => refresh(n => n + 1)}>再読み込み</button>
        </p>}
        <TaskBrief key={`TaskBrief-${task.id}`} task={task} changes={changes} handled={handled} guidanceAbove={guidanceAbove} pstackClient={pstack ? client : undefined} autopilot={autopilot} waitReason={waitReason} row={row} events={history?.events ?? []}
          approval={awaitingApproval} busy={action.pending}
          openWatch={(url) => void action.run(() => client.openUrl(url))}
          acknowledge={(eventId) => void action.run(() => client.acknowledgeDeliveryIssue(task.id, eventId))}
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
          send={async (message, step, guide) => {
            const ok = await action.run(() => client.messageTask(task.id, message, task, task.status === "needs_you" ? task.brief?.reportedAt ?? task.needs : step ?? null, guide));
            if (ok) refresh((n) => n + 1);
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
        {!!task.readGrants?.length && <section className="read-grants" aria-label="再読み込みの許可">
          <strong>今回の実行中に再読み込みを許可 · {task.readGrants.length}件</strong>
          {task.readGrants.map((grant) => <div key={grant.id}>
            <bdi dir="ltr">{grant.path}</bdi>
            <span>自動許可 {grant.uses}回</span>
            <button type="button" className="link-btn" disabled={action.pending}
              aria-label={`${grant.path} の再読み込み許可を解除`}
              onClick={() => void action.run(() => client.revokeRead(task.id, grant.id))}>許可を解除</button>
          </div>)}
          <small>解除すると次の要求から再び確認します。進行中の操作は続きます。</small>
        </section>}
        {manualFinish && <button type="button" className="btn btn-primary drawer-finish" disabled={action.pending}
          onClick={() => void action.run(() => client.completeTask(task.id))}>完了にする</button>}
        {action.error && (
          <p className="inline-error" role="alert">
            操作に失敗しました: {action.error}
          </p>
        )}

        {!attention && checkPanel}
        {code && !code.sharedWorktree && (
          <DiffSummary diff={code} onOpen={onOpenDiff} />
        )}
        <StatusHistory key={`StatusHistory-${task.id}`} task={task} />
        <WatchHistory key={`WatchHistory-${task.id}`} events={history?.events ?? []} />

        <details className="drawer-more" open={!selectPlan && task.plan === null && !task.sessionId && !canReply && !awaitingApproval}>
          <summary>チケット情報と段階</summary>
          {diffError && <p className="inline-error">
            変更の取得に失敗しました: {diffError}{" "}
            <button type="button" className="link-btn" onClick={refreshDiff} disabled={diffLoading}>変更を読み直す</button>
          </p>}
          {code?.sharedWorktree && <DiffSummary diff={code} onOpen={onOpenDiff} />}
          {changed && !code && <section className="drawer-section">
            <h3>{changed.sharedWorktree ? "共有フォルダーのファイル変更" : "ファイルの変更"}</h3>
            {changed.files.map(file => <p className="drawer-line" key={file.path}>
              {DIFF_STATUS_LABEL[file.status]} · {file.oldPath && <><bdi>{file.oldPath}</bdi> → </>}<bdi>{file.path}</bdi>
              {file.binary && "（バイナリ）"}
            </p>)}
          </section>}
          {line && focus && line !== focus.text && <p className="drawer-line">{line}</p>}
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
              {sourceUrl && !reviewDecision && (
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
            {task.cwd && (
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
                {!reviewNote && !planning && (
                  <button type="button" className="btn btn-ghost btn-s" onClick={() => setPlanning(true)}>
                    <ListChecks aria-hidden="true" />
                    {stages.length > 0 ? "段階を編集" : "段階を決める"}
                  </button>
                )}
              </h3>
              {planning && <PhaseRulesEditor key={task.id} rules={stages} client={client} task={{ id: task.id, library }} onClose={() => setPlanning(false)} />}
              {!planning && !row && (
                <p className="drawer-plan-note">
                  {task.plan === null ? "この仕事が踏む段階は、まだ決まっていません。決まるまで実行役は着手しません。" : "段階を踏まない仕事です（受け入れ要件を確かめずに進みます）。"}
                </p>
              )}
              {!planning && row && <StageChecks row={row} onOpenUrl={(url) => void action.run(() => client.openUrl(url))} />}
            </section>
          )}

          {task.detail && task.detail !== focus?.text && (
            <section className="drawer-section">
              <h3>内容</h3>
              <p className="drawer-detail">{task.detail}</p>
            </section>
          )}

        </details>
        {history && history.events.length > 0 && <details className="drawer-more">
          <summary>作業履歴</summary>
          <ActivityTimeline key={task.id} events={history.events} />
        </details>}
      </div>
    </aside>
    {reviewOpen && <DiffReview task={task} changes={changes} awaitingApproval={awaitingApproval}
      canAsk={canReply && !action.pending && task.status === "running" && task.executor === "background"}
      onClose={() => setReviewOpen(false)} focusReply={() => jump("reply")} />}
    </>
  );
}

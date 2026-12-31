// ミニ表示（画面端に常駐する吹き出し）。今何が進んでいて、人の出番があるかを一目で分かるようにする。
// 承認待ち > 指示の送信確認 > ファイルの不一致 > 直近の知らせ > 質問 > 予約の見直し > 手動再開 > 再試行予定 > 更新のないやりとり > 全体の一言。

import { Fragment, useEffect, useLayoutEffect, useRef, useState, type ComponentType, type SVGProps } from "react";
import { Ban, ChevronRight, CircleAlert, CircleCheck, CirclePause, CirclePlus, Clock3, Info, ShieldAlert, TriangleAlert } from "lucide-react";
import type { BelphClient } from "../api/client";
import type { Approval, Snapshot, Task, Toast, ToastKind } from "../api/types";
import BelphMark from "../components/BelphMark";
import { APPROVAL_ARM_MS, approvalPresentation, type ApprovalPresentation } from "../lib/approval";
import { automaticStep, compareOpen, formatTime, providerPause, retrySchedule } from "../full/board";
import { taskResumeWindow } from "../lib/rateLimit";
import { useResumeExpiry } from "../lib/useResumeExpiry";
import { computeOverview, handlingStep, lateResumeReset, needsDeliveryCheck, needsFileReview, taskWaitReason, type Overview } from "../lib/overview";
import { useBelph } from "../state/useBelph";
import PreviousDecision from "../components/PreviousDecision";
import "./mini.css";

/** 知らせを出しておく時間 */
export const TOAST_MS = 8000;
/** ウィンドウの大きさ合わせを待つ時間（連続した変化をまとめる） */
export const RESIZE_DEBOUNCE_MS = 100;

const TOAST_ICONS: Record<ToastKind, { icon: ComponentType<SVGProps<SVGSVGElement>>; tone: string }> = {
  done: { icon: CircleCheck, tone: "done" },
  found: { icon: CirclePlus, tone: "info" },
  needs_you: { icon: CircleAlert, tone: "needs" },
  blocked: { icon: Ban, tone: "blocked" },
  error: { icon: TriangleAlert, tone: "blocked" },
  info: { icon: Info, tone: "muted" },
};

const REQUESTER_LABELS: Record<string, string> = {
  agent: "AI エージェントから",
  secretary: "アシスタントから",
  collector: "タスク収集から",
  worker: "実行中のタスクから",
};

type KeyedToast = Toast & { key: number };

type Bubble =
  | { kind: "loading" }
  | {
      kind: "approval";
      approval: Approval;
      task: Task | undefined;
      rest: number;
    }
  | { kind: "toast"; toast: KeyedToast }
  | { kind: "needs"; task: Task; count: number; paused: number }
  | { kind: "delivery"; task: Task; count: number }
  | { kind: "difference"; task: Task; other: number }
  | { kind: "late"; task: Task; count: number; deadline: number; reset: number }
  | { kind: "quiet"; task: Task; count: number; since: string; waiting: string[] }
  | { kind: "pause" | "retry"; task: Task; count: number; text: string; note?: string }
  | { kind: "headline"; overview: Overview };

export default function MiniApp({ client }: { client: BelphClient }) {
  const { snapshot, toasts, dismissToast } = useBelph(client);
  useResumeExpiry(snapshot);
  useExpiringToasts(toasts, dismissToast);
  const rootRef = useFitWindow(client);

  const overview = snapshot ? computeOverview(snapshot) : null;
  const bubble = pickBubble(snapshot, overview, toasts);
  const open = (taskId?: number) => {
    client.setMode("full", taskId).catch((e) => console.error("setMode failed", e));
  };
  const taskId = bubble.kind === "toast" ? bubble.toast.taskId
    : bubble.kind !== "approval" && "task" in bubble ? bubble.task.id : null;
  const action = bubble.kind === "delivery" ? "指示の送信を確認"
    : bubble.kind === "difference" ? (bubble.task.completedFeedback?.unresolvedRead ? "報告の根拠を確認" : "ファイルの違いを確認")
    : bubble.kind === "quiet" ? "やりとりを確認"
    : bubble.kind === "pause" ? "再開方法を確認"
    : bubble.kind === "retry" || bubble.kind === "late" ? "再開予定を確認"
    : "詳細を開く";
  const enter = bubble.kind === "approval" || bubble.kind === "toast" || bubble.kind === "difference";
  // 押してから離すまでに別の仕事に替わったら、新しいボタンに操作を引き継がない。
  const bubbleKey = bubble.kind === "approval" ? `a:${bubble.approval.id}`
    : bubble.kind === "difference" ? `difference:${taskId}:${bubble.task.completedFeedback?.id}`
    : bubble.kind === "toast" ? `t:${bubble.toast.key}` : `${bubble.kind}:${taskId}`;
  const body = <BubbleBody bubble={bubble} client={client} />;

  return (
    <div className="mini-root" ref={rootRef}>
      <div
        key={bubbleKey}
        className={`mini-bubble mini-bubble--${bubble.kind}${enter ? " mini-bubble--enter" : ""}`}
        role={["toast", "delivery", "difference", "pause", "retry", "late", "quiet"].includes(bubble.kind) ? "status" : undefined}
      >
        {taskId == null ? body :
          <button type="button" className="mini-open-ticket" data-ticket={taskId}
            aria-label={`#${taskId} ${action}`} aria-describedby="mini-ticket-summary" onClick={() => open(taskId)}>
            <span id="mini-ticket-summary">{body}</span>
            <ChevronRight className="mini-chevron" width={15} height={15} aria-hidden />
          </button>}
      </div>
      <div className="mini-mascot">
        <div className="mini-grip" data-tauri-drag-region title="ドラッグで移動" />
        <button type="button" className="mini-mark" onClick={() => open()} title="フル表示に戻る" aria-label="フル表示に戻る">
          <BelphMark mood={overview?.mood ?? "sleeping"} size={22} />
        </button>
      </div>
    </div>
  );
}

function pickBubble(snapshot: Snapshot | null, overview: Overview | null, toasts: KeyedToast[]): Bubble {
  if (!snapshot || !overview) return { kind: "loading" };
  const pending = snapshot.approvals
    .filter((a) => a.status === "pending")
    .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt));
  if (pending.length > 0) {
    const approval = pending[0];
    const task = snapshot.tasks.find((t) => t.id === approval.taskId);
    return { kind: "approval", approval, task, rest: pending.length - 1 };
  }
  const delivery = snapshot.tasks.filter(needsDeliveryCheck).sort(compareOpen);
  if (delivery.length) return { kind: "delivery", task: delivery[0], count: delivery.length };
  // 完了通知が消えても、本人が詳細で違いを確認するまでは同じ仕事を開ける。
  const difference = snapshot.tasks.filter(needsFileReview).sort(compareOpen)[0];
  if (difference) return { kind: "difference", task: difference, other: overview.needsYou - 1 };
  const { autopilot, onboardingDone } = snapshot.settings;
  const latest = [...toasts].reverse().find((toast) => {
    // 違いを確認した直後、同じ件を完了の知らせとして再掲しない。
    if (toast.kind === "done" && toast.taskId != null &&
        snapshot.tasks.some(task => task.id === toast.taskId && task.completedFeedback?.reviewed)) return false;
    if (toast.taskId == null || !["needs_you", "blocked", "error"].includes(toast.kind)) return true;
    const t = snapshot.tasks.find((task) => task.id === toast.taskId);
    if (!t) return true;
    // 実行役のエラー通知は needs_you への遷移で届く。再開後に古い停止を出さない。
    if (providerPause(t) || retrySchedule(t, autopilot) || handlingStep(snapshot, t)) return false;
    return t.status === (toast.kind === "error" ? "needs_you" : toast.kind);
  });
  if (latest) return { kind: "toast", toast: latest };
  const waiting = snapshot.tasks
    .filter((t) => t.status === "needs_you" && !handlingStep(snapshot, t))
    .sort((a, b) => b.priority - a.priority || Date.parse(a.updatedAt) - Date.parse(b.updatedAt));
  const questions: Task[] = [];
  const pauses: { task: Task; title: string }[] = [];
  const late: { task: Task; deadline: number; reset: number }[] = [];
  for (const task of waiting) {
    const pause = providerPause(task);
    const reset = lateResumeReset(snapshot, task);
    if (task.resumeOnceAt && reset != null) late.push({ task, deadline: Date.parse(task.resumeOnceAt) + 3600000, reset });
    else if (pause) pauses.push({ task, title: pause.title });
    else questions.push(task);
  }
  if (questions.length) return { kind: "needs", task: questions[0], count: questions.length, paused: pauses.length + late.length };
  if (late.length) {
    late.sort((a, b) => a.deadline - b.deadline);
    return { kind: "late", ...late[0], count: late.length };
  }
  if (pauses.length) {
    const { task, title } = pauses[0];
    const reset = taskResumeWindow(snapshot.engine, task);
    const note = task.interruptedOnce ? "自動では再開しません"
      : reset === "unknown" ? "更新時刻未定 · 予約なし"
      : typeof reset === "number" ? "利用枠の更新予定 " + formatTime(new Date(reset * 1000).toISOString())
      : autopilot ? "再試行の予約なし" : "自動実行オフ · 予約なし";
    return { kind: "pause", task, count: pauses.length, text: title, note };
  }
  if (onboardingDone && !snapshot.engine.lastError) {
    const retries = snapshot.tasks.flatMap(task => {
      const retry = retrySchedule(task, autopilot);
      const at = task.resumeOnceAt ?? task.retryAt;
      return retry && at ? [{ task, retry, at: Date.parse(at) }] : [];
    }).sort((a, b) => a.at - b.at || a.task.rank - b.task.rank);
    if (retries.length) {
      const { task, retry } = retries[0];
      const text = automaticStep(task, autopilot, taskWaitReason(snapshot, task)) ?? retry.next;
      const note = text === retry.next && task.blocker ? retry.reason : undefined;
      return { kind: "retry", task, count: retries.length, text, note };
    }
    // 最終更新は実行役からの報告時刻。指示を入れた時刻や経過時間から停止を推測しない。
    const quiet = snapshot.tasks.flatMap(task => {
      if (task.status !== "running" || !task.quietSince) return [];
      const pending = task.instructionQueue?.filter(q => q.kind === "pending_instruction").length ?? 0;
      const replies = task.awaitingReplies ?? 0;
      if (!pending && !replies) return [];
      const progress = Math.min(replies, Object.keys(task.pendingProgress ?? {}).length);
      const waiting = [];
      if (pending) waiting.push(`送信待ち ${pending}件`);
      if (replies > progress) waiting.push(`返答待ち ${replies - progress}件`);
      if (progress) waiting.push(`結果待ち ${progress}件`);
      return [{ task, since: task.quietSince, waiting }];
    }).sort((a, b) => compareOpen(a.task, b.task));
    if (quiet.length) return { kind: "quiet", ...quiet[0], count: quiet.length };
  }
  return { kind: "headline", overview };
}

function TicketLabel({ task, count }: { task: Task; count: number }) {
  return (
    <span className="mini-ticket">
      <span className="mini-id num">#{task.id}</span> {task.title}
      {count > 1 && <span className="mini-more num">他 {count - 1}件</span>}
    </span>
  );
}

function BubbleBody({ bubble, client }: { bubble: Bubble; client: BelphClient }) {
  switch (bubble.kind) {
    case "loading":
      return <p className="mini-line mini-line--muted">読み込み中</p>;
    case "approval":
      return <ApprovalCard {...bubble} client={client} />;
    case "quiet": {
      const { task, since, waiting, count } = bubble;
      return (
        <span className="mini-quiet">
          <span className="mini-line">
            <Clock3 className="mini-icon mini-icon--needs" width={15} height={15} aria-hidden />
            実行役の更新なし
            <time dateTime={since} className="num">{formatTime(since)} から</time>
          </span>
          <span className="mini-quiet-count num">
            {waiting.map(text => <span key={text}>{text}</span>)}
          </span>
          <TicketLabel task={task} count={count} />
        </span>
      );
    }
    case "delivery": {
      const { task, count } = bubble;
      const missed = task.missedInstructions?.length;
      const uncertain = task.uncertainInstructions?.length;
      const summary = [missed && `未送信 ${missed}件`, uncertain && `受信未確認 ${uncertain}件`].filter(Boolean).join(" · ");
      return (
        <span className="mini-delivery">
          <span className="mini-line">
            <CircleAlert className="mini-icon mini-icon--needs" width={15} height={15} aria-hidden />
            指示の送信を確認
          </span>
          <span className="mini-delivery-count num">{summary}</span>
          <TicketLabel task={task} count={count} />
        </span>
      );
    }
    case "difference":
      return (
        <span className="mini-difference">
          <span className="mini-line">
            <CircleAlert className="mini-icon mini-icon--needs" width={15} height={15} aria-hidden />
            {bubble.task.completedFeedback?.unresolvedRead
              ? bubble.task.completedFeedback.basis ? "報告の根拠が完了時と違います" : "読み直しを確認できません"
              : "却下時と内容が異なります"}
          </span>
          <bdi dir="ltr">{bubble.task.completedFeedback?.fileName}</bdi>
          <TicketLabel task={bubble.task} count={1} />
          {bubble.other > 0 && <span className="mini-resume-note num">ほかに要対応 {bubble.other}件</span>}
        </span>
      );
    case "toast": {
      const { icon: Icon, tone } = TOAST_ICONS[bubble.toast.kind];
      const { taskId } = bubble.toast;
      const text = withoutLeadingEmoji(bubble.toast.text);
      return (
        <span className="mini-line">
          <Icon className={`mini-icon mini-icon--${tone}`} width={14} height={14} aria-hidden />
          <span className="mini-text">
            {taskId != null && !text.split(/\s+/u).includes(`#${taskId}`) && <span className="mini-id num">#{taskId} </span>}
            <span>{text}</span>
          </span>
        </span>
      );
    }
    case "needs": {
      const { task, count, paused } = bubble;
      return (
        <span className="mini-line">
          <CircleAlert className="mini-icon mini-icon--needs" width={14} height={14} aria-hidden />
          <span className="mini-text">
            <span className="mini-id num">#{task.id}</span> {task.needs || task.title}
            {paused ? <span className="mini-resume-note num">
              {count > 1 && `ほかに判断待ち ${count - 1}件 · `}再開の確認 {paused}件
            </span> : count > 1 && <span className="mini-more num">他 {count - 1}件</span>}
          </span>
        </span>
      );
    }
    case "late":
      return (
        <span className="mini-resume">
          <span className="mini-line">
            <CircleAlert className="mini-icon mini-icon--needs" width={15} height={15} aria-hidden />
            利用枠の更新が間に合いません
          </span>
          <TicketLabel task={bubble.task} count={bubble.count} />
          <span className="mini-timing num">
            <span>予約期限 {formatTime(new Date(bubble.deadline).toISOString())}</span>
            <span>更新予定 {formatTime(new Date(bubble.reset * 1000).toISOString())}</span>
          </span>
        </span>
      );
    case "pause":
    case "retry": {
      const { task, text, count } = bubble;
      const manual = bubble.kind === "pause";
      const Icon = manual ? CirclePause : Clock3;
      return (
        <span className={manual ? "mini-resume" : "mini-retry-at"}>
          <span className="mini-line">
            <Icon className={manual ? "mini-icon mini-icon--needs" : "mini-icon mini-icon--muted"}
              width={15} height={15} aria-hidden />
            <span className="mini-text">{text}</span>
          </span>
          <TicketLabel task={task} count={count} />
          {bubble.note && <span className="mini-resume-note">{bubble.note}</span>}
        </span>
      );
    }
    case "headline":
      return (
        <>
          <p className="mini-line">{bubble.overview.headline}</p>
          <Stats overview={bubble.overview} />
        </>
      );
  }
}

// 深いパスでも、実行ファイル名の途中よりフォルダー境界で折り返す。二重の区切りは分けない。
function wrapPath(text: string, boundary = /(?<=[\\/])(?![\\/])/) {
  return text.split(boundary).map((part, index) => (
    <Fragment key={index}>{index > 0 && <wbr />}{part}</Fragment>
  ));
}

// 画面幅で折り返す箇所と、コマンドに実際に含まれる改行を区別する。
function commandLines(command: string) {
  return command.split(/(?<=\n)/).map((line, index) => (
    <span key={index} className="mini-approval__line">{wrapPath(line, /(?<=\\)(?!\\)/)}</span>
  ));
}

/** 対象は通知用の要約で切らない。ファイル名の違いを、共通の長いフォルダー名より先に読めるようにする。 */
function ApprovalInput({ data, ticket }: { data: ApprovalPresentation; ticket: string }) {
  const { title, target, command, git, cwd, reason, scope, relation, prior, paths, details, showOriginal, isFile } = data;
  const slash = Math.max(target.lastIndexOf("/"), target.lastIndexOf("\\"));
  const file = isFile && slash < target.length - 1;
  const summary = (
    <pre className="mini-approval__summary" dir="ltr">{file ? (
      <>
        {slash >= 0 && <span className="mini-approval__directory">{wrapPath(target.slice(0, slash + 1))}</span>}
        <strong className="mini-approval__filename">{target.slice(slash + 1)}</strong>
      </>
    ) : command === target ? commandLines(command) : target}</pre>
  );
  return (
    <>
      <strong className="mini-approval__operation">{data.previous && "今回は"}{title}</strong>
      {scope && <p className="mini-approval__scope">許可の範囲 · {scope}</p>}
      {(git || data.access) && <strong className="mini-approval__subject" dir="ltr">{git?.subject ?? data.access}</strong>}
      {git?.detail && <p className="mini-approval__change" dir="ltr">{git.detail}</p>}
      {!git && summary}
      {command && command !== target && <pre className="mini-approval__command" dir="ltr">{commandLines(command)}</pre>}
      {data.plannedReason && <p className="mini-approval__why mini-approval__plan"><span>実行役</span>{data.plannedReason}</p>}
      {relation && <p className="mini-approval__relation">{relation}</p>}
      {paths?.map(path => <pre key={path} dir="ltr">{path}</pre>)}
      {cwd && <p className="mini-approval__cwd">作業フォルダー <bdi>{cwd}</bdi></p>}
      {reason && <p className="mini-approval__why">{reason}</p>}
      {data.scopeNote ? <p className="mini-approval__scope">{data.scopeNote}</p> : data.previous
        ? <PreviousDecision data={data} />
        : prior && <p>同じパスで許可 {prior.allowed}回 · 却下 {prior.denied}回</p>}
      {details && (showOriginal && !data.access ?
        <pre className="mini-approval__original" dir="ltr">{details}</pre> :
        <details className="mini-approval__detail">
          <summary>依頼の原文</summary>
          {relation && <p>記載パスのみを比較しています。リンク先やコマンドの影響範囲は未確認です。</p>}
          <pre dir="ltr">{details}</pre>
        </details>
      )}
      <p className="mini-approval__target">{ticket}</p>
      {/* Git の要点と理由が長くても、許可が有効になる末尾には実際のコマンドを置く。 */}
      {git && summary}
    </>
  );
}

function cardFits(frame: HTMLElement) {
  const r = frame.getBoundingClientRect();
  return r.top >= 0 && r.left >= 0 && r.bottom <= window.innerHeight && r.right <= window.innerWidth;
}

function moreBelow(body: HTMLElement) {
  return body.scrollHeight - body.scrollTop - body.clientHeight > 1;
}

/** 窓の大きさが変わるまで、または入力の末尾が隠れている間は許可を受け付けない。 */
function useApprovalVisibility() {
  const card = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(false);
  const [more, setMore] = useState(false);
  useLayoutEffect(() => {
    const frame = card.current!;
    const body = input.current!;
    const measure = () => {
      setFits(cardFits(frame));
      setMore(moreBelow(body));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    observer.observe(body);
    observer.observe(body.firstElementChild!);
    window.addEventListener("resize", measure);
    body.addEventListener("scroll", measure);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", measure);
      body.removeEventListener("scroll", measure);
    };
  }, []);
  return { card, input, fits, more };
}

function ApprovalCard({
  approval,
  task,
  rest,
  client,
}: {
  approval: Approval;
  task: Task | undefined;
  rest: number;
  client: BelphClient;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const { card, input, fits, more } = useApprovalVisibility();
  const [editing, setEditing] = useState(false);
  const data = approvalPresentation(approval, task);
  const [repeat, setRepeat] = useState(false);
  const canRepeat = data.repeatFile && task?.id === approval.taskId && task?.executor === "background";
  const [reason, setReason] = useState("");
  // 選択は表示中の許可にだけ属する。理由の消去、戻る、許可の交代で入力ごと破棄する。
  const comparison = useRef<HTMLInputElement>(null);
  const editButton = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef(false);
  const back = () => {
    restoreFocus.current = true;
    setEditing(false);
  };
  useLayoutEffect(() => {
    if (!editing && restoreFocus.current) {
      restoreFocus.current = false;
      editButton.current?.focus();
    }
  }, [editing]);
  // 吹き出しが承認カードに差し替わった瞬間のクリックで、読まずに許可しないよう少し待ってから受け付ける
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    const t = setTimeout(() => setArmed(true), APPROVAL_ARM_MS);
    return () => clearTimeout(t);
  }, []);
  const disabled = busy || !armed;
  const decide = (allow: boolean) => {
    if (disabled || (allow && (more || !fits))) return;
    // スクロールやリサイズの通知と同時に押された場合も、実際の位置で確かめる。
    if (allow && (!input.current || !card.current || moreBelow(input.current) || !cardFits(card.current))) return;
    setBusy(true);
    setFailed(false);
    const message = !allow && editing ? reason.trim() : undefined;
    const decision = allow && canRepeat && repeat
      ? client.decideApproval(approval.id, true, undefined, true)
      : message && data.compareReadId && comparison.current?.checked
      ? client.decideApproval(approval.id, false, message, false, data.compareReadId)
      : client.decideApproval(approval.id, allow, message);
    decision.catch((err) => {
      console.error("decideApproval failed", err);
      setFailed(true);
      setBusy(false);
    });
  };
  const target = task
    ? `#${task.id} ${task.title}`
    : approval.taskId !== null
      ? `#${approval.taskId}`
      : (REQUESTER_LABELS[approval.requester] ?? approval.requester);

  return (
    <div className="mini-approval" ref={card}>
      <div className="mini-approval__head">
        <ShieldAlert className="mini-icon mini-icon--needs" width={14} height={14} aria-hidden />
        <span className="mini-approval__label">承認待ち</span>
        {rest > 0 && <span className="mini-more num">他 {rest}件</span>}
      </div>
      <div className={`mini-approval__input${data.git ? " mini-approval__input--git" : ""}`}
        ref={input} tabIndex={0} role="region" aria-label="承認する内容">
        <div>
          <ApprovalInput data={data} ticket={target} />
          {canRepeat && !editing && <div className="mini-approval__read">
            <label><input type="checkbox" checked={repeat} disabled={disabled}
              onChange={e => setRepeat(e.target.checked)} />今回の実行中は再読み込みも許可</label>
            {repeat && <p>更新後もこのファイルの読み取りだけ。停止・再開で解除します。</p>}
          </div>}
        </div>
      </div>
      {more && !editing && <p id="mini-read-more" className="mini-approval__hint">許可するには末尾まで確認してください</p>}
      {editing ? (
        <div className="mini-approval__actions" onKeyDown={e => {
          if (e.key === "Escape" && !e.nativeEvent.isComposing && !busy) back();
        }}>
          {/* 窓は右下が固定。入力欄より上に出し、書き始めてもカーソル位置を動かさない。 */}
          {reason.trim() && data.compareReadId && (
            <label key={data.compareReadId} className="mini-approval__compare">
              <input type="checkbox" ref={comparison} disabled={disabled} autoComplete="off" />
              却下時と完了報告時にファイルを読み、実行役の参照した本文も比較（8 MiB以下）
            </label>
          )}
          <textarea className="mini-approval__reason" autoFocus rows={3} disabled={busy} aria-label="却下の理由や代替手順"
            placeholder="代わりの進め方" value={reason} onChange={(e) => setReason(e.target.value)}
          />
          <button type="button" className="btn btn-ghost btn-s" disabled={busy} onClick={back}>戻る</button>
          <button type="button" className="btn btn-danger btn-s" disabled={disabled || !reason.trim()} onClick={() => decide(false)}>
            {reason.trim() ? "却下して送信" : "却下する"}
          </button>
        </div>
      ) : (
        <div className="mini-approval__actions">
          {task?.executor === "background" && <button ref={editButton} type="button" className="btn btn-ghost btn-s"
            disabled={disabled} onClick={() => { setRepeat(false); setEditing(true); }}>理由を添える</button>}
          <button type="button" className="btn btn-ghost btn-s" disabled={disabled} onClick={() => decide(false)}>
            却下
          </button>
          <button type="button" className="btn btn-primary btn-s" disabled={disabled || more || !fits}
            aria-describedby={more ? "mini-read-more" : undefined} onClick={() => decide(true)}>
            {canRepeat ? (repeat ? "再読み込みも許可" : "今回だけ許可") : "許可"}
          </button>
        </div>
      )}
      {failed && <p role="alert" className="inline-error mini-error">承認の送信に失敗しました</p>}
    </div>
  );
}

/** バックエンドの知らせは先頭に絵文字が付いていることがある。種類のアイコンと二重にしない */
export function withoutLeadingEmoji(text: string): string {
  return text.replace(/^\p{Extended_Pictographic}\uFE0F?\s*/u, "");
}

function Stats({ overview }: { overview: Overview }) {
  const items: [string, number, string][] = [
    ["実行中", overview.running, "st-running"],
    ["対応中", overview.handling, "st-running"],
    ["新着", overview.todo, "st-todo"],
    ["ブロック", overview.blocked, "st-blocked"],
    ["本日完了", overview.doneToday, "st-done"],
  ];
  const shown = items.filter(([label, n]) => n > 0 && !overview.headline.includes(`${label} ${n}件`));
  if (shown.length === 0) return null;
  return (
    <p className="mini-stats">
      {shown.map(([label, n, tone]) => (
        <span key={label} className="mini-stat">
          <span className={`dot ${tone}`} aria-hidden />
          <span className="num">{`${label} ${n}`}</span>
        </span>
      ))}
    </p>
  );
}

/** 知らせは届いてから TOAST_MS で消す（表示されていなくても時間で消える） */
function useExpiringToasts(toasts: KeyedToast[], dismiss: (key: number) => void) {
  const dismissRef = useRef(dismiss);
  const timers = useRef(new Map<number, ReturnType<typeof setTimeout>>());
  useEffect(() => {
    dismissRef.current = dismiss;
  });
  useEffect(() => {
    const map = timers.current;
    for (const t of toasts) {
      if (map.has(t.key)) continue;
      map.set(
        t.key,
        setTimeout(() => {
          map.delete(t.key);
          dismissRef.current(t.key);
        }, TOAST_MS),
      );
    }
  }, [toasts]);
  useEffect(() => {
    const map = timers.current;
    return () => {
      map.forEach(clearTimeout);
      map.clear();
    };
  }, []);
}

/** 中身の大きさにウィンドウを合わせる（透明な余白がクリックを奪わないように） */
function useFitWindow(client: BelphClient) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let last = "";
    const send = () => {
      const rect = el.getBoundingClientRect();
      const width = Math.ceil(rect.width);
      const height = Math.ceil(rect.height);
      if (width === 0 || height === 0) return;
      const size = `${width}x${height}`;
      if (size === last) return;
      last = size;
      client.resizeMini(width, height).catch((e) => {
        last = "";
        console.error("resizeMini failed", e);
      });
    };
    const observer = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(send, RESIZE_DEBOUNCE_MS);
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
      clearTimeout(timer);
    };
  }, [client]);
  return ref;
}

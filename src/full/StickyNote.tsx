import { ArrowRight, Clock } from "lucide-react";
import { useId, useLayoutEffect, useRef, type ButtonHTMLAttributes } from "react";
import { needsFileReview } from "../lib/overview";
import type { Task } from "../api/types";
import type { ResumeWindow } from "../lib/rateLimit";
import { currentFinding, replyPreview, resultPreview, retrySchedule, providerPause, runningFocus, planRequest, startCondition, automaticStep, operationConcern, openFailureHeadline, checkHeadline, repeatedFailure, blockerReason, EXECUTOR_BADGE, formatAgo, formatDue, formatTime, STATUS_LABEL, verificationSummary, verificationConcern, completionFile, workProgress } from "./board";
import { stageInfo, type ReviewCompletion } from "./dev";
import { followFileResult } from "./ticketMotion";
import "./board.css";

export interface StickyNoteProps {
  task: Task;
  onOpen(id: number): void;
  now?: Date;
  autopilot?: boolean;
  waitReason?: string;
  handled?: boolean;
  answerable?: boolean;
  selected?: boolean;
  quickResume?: boolean;
  deliveryFirst?: boolean;
  review?: ReviewCompletion | null;
  resumeWindow?: ResumeWindow;
  lateReset?: number;
  /** 並べ替え用（ドラッグのつかみ・キーボード操作）。カードのボタンにそのまま付ける */
  sortProps?: ButtonHTMLAttributes<HTMLButtonElement>;
  /** このタスクが承認を待っている操作の要約。承認待ちなら焦点の行をこれにする */
  awaitingApproval?: string | null;
}

interface Focus {
  /** 本文の上に出す小さな見出し（要対応・ブロック理由） */
  label?: string;
  text: string;
  /** コマンドなど等幅で出す */
  mono?: boolean;
}

/** 待っていた指示の送信だけを、その行で知らせる。開き直したときは描き直さない。 */
function InstructionDelivery({ task, step, sent, id }: { task: Task; step?: string; sent?: number; id?: string }) {
  const check = useRef<SVGPathElement>(null);
  const waiting = useRef<number[]>([]);
  useLayoutEffect(() => {
    const previous = waiting.current;
    waiting.current = task.instructionQueue?.map(q => q.id) ?? [];
    if (!check.current || sent == null || sent !== task.sentFeedbackId || !previous.includes(sent) ||
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    const animation = check.current.animate?.([{ strokeDashoffset: 1 }, { strokeDashoffset: 0 }],
      { id: "feedback-dispatched", duration: 280, easing: "cubic-bezier(.3,0,.2,1)" });
    return () => animation?.cancel();
  }, [task.instructionQueue, task.sentFeedbackId, sent]);
  // 同じ指示を見ていた人だけ、次の判断先または完了の通知へ案内する。
  useLayoutEffect(() => {
    const card = check.current?.closest("button");
    if (!card || sent == null) return;
    return () => {
      if (document.activeElement !== card) return;
      const from = card.getBoundingClientRect();
      queueMicrotask(() => {
        if (card.isConnected || document.activeElement !== document.body) return;
        const next = document.querySelector<HTMLButtonElement>(`button[data-file-result="${sent}"]`);
        if (!next) return;
        next.focus({preventScroll:true});
        followFileResult(from, next);
      });
    };
  }, [sent]);
  if (sent == null) return <span id={id} className="tcard-dispatch"><Clock aria-hidden="true" />{step}</span>;
  return <span id={id} className="tcard-dispatch tcard-sent" data-reported={sent === task.previousFeedbackId || undefined}>
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round" strokeWidth="2" aria-hidden="true">
      <path ref={check} pathLength="1" strokeDasharray="1" d="M2 8.5 6 12 14 3.5" />
    </svg>
    指示を送信済み
  </span>;
}

/** 今いちばん見るべき一行。要対応なら人がやること、ブロックなら理由、実行中なら今の動き、完了なら成果 */
function focusOf(task: Task, awaitingApproval: string | null, autopilot: boolean): Focus | null {
  if (awaitingApproval) return { label: "承認待ち", text: awaitingApproval, mono: true };
  switch (task.status) {
    case "needs_you": {
      const text = task.needs || task.statusLine;
      return text ? { label: "対応内容", text } : null;
    }
    case "blocked": {
      const text = blockerReason(task.blocker ?? "") || task.statusLine;
      return text ? { label: "ブロック理由", text } : null;
    }
    case "running": {
      const current = runningFocus(task);
      return current && { ...current, label: task.quietSince && current.mono ? "終了未確認" : undefined };
    }
    case "done": {
      const text = task.result || task.statusLine;
      return text ? { text: resultPreview(text) } : null;
    }
    case "dropped":
      return { text: task.result || task.statusLine || "取りやめ" };
    case "todo":
      return { text: task.statusLine || startCondition(task, autopilot) };
  }
}

/** タスクカード。開かずに「何を・状態・今の焦点・誰が実行・鮮度/期限」が分かるようにする */
export default function StickyNote({ selected, quickResume, deliveryFirst, review, resumeWindow, lateReset, task, onOpen, now, autopilot = false, waitReason, handled = false, answerable, sortProps, awaitingApproval = null }: StickyNoteProps) {
  // この仕事が踏む段階の並び（仕事ごとに違う）
  const stages = task.plan ?? [];
  const descId = useId();
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const due = task.status !== "done" && task.status !== "dropped" && task.due ? formatDue(task.due, now) : null;
  const automatic = !awaitingApproval && automaticStep(task, autopilot, waitReason, now);
  const compare = !deliveryFirst && !awaitingApproval && needsFileReview(task);
  const displayStatus = compare ? "needs_you" : handled ? "running" : task.status;
  const request = planRequest(task);
  const pause = !awaitingApproval && !handled && providerPause(task);
  const retry = !awaitingApproval && retrySchedule(task, autopilot, now, waitReason);
  const primary: Focus | null = pause ? { text: pause.title } : (handled || task.status === "todo") && automatic ? { text: automatic }
    : retry ? { text: retry.reason }
    : review ?? (request ? { label: "対応内容", text: request.text } : focusOf(task, awaitingApproval, autopilot));
  const long = task.activeOperations?.filter(op => op.longRunning);
  // 実行役はバックグラウンドが既定なので、Desktop・自分の時だけ出す
  const showExe = task.executor === "human" || (task.executor === "desktop" && !primary?.text.includes("Claude Desktop"));
  const withSub = task.status === "needs_you" || (task.status === "running" && task.statusLine !== "Claude Desktop で作業中");
  const recommended = task.status === "needs_you" && task.brief?.choices.find((c) => c.recommended);
  const briefLine = !awaitingApproval && !request && (!task.unreadReplies && task.brief?.reply ? `返答 · ${task.brief.reply}` : recommended ? `推奨 · ${recommended.label}`
    : task.status === "running" && task.brief?.nextStep ? `次 · ${task.brief.nextStep}`
    : task.status === "done" && task.brief?.evidence ? `根拠 · ${task.brief.evidence}` : null);
  const work = !awaitingApproval && workProgress(task);
  const file = !awaitingApproval && completionFile(task);
  const checks = !awaitingApproval && task.status === "done" && verificationSummary(task);
  const repeated = !awaitingApproval && (task.status === "done" || task.status === "running") && repeatedFailure(task);
  const failure = !awaitingApproval && task.observedChecks?.find((item) =>
    item.failed && (task.status === "done" || (task.status === "running" && (task.openFailures?.length || (item.carried && !work && !briefLine)))));
  const outdated = !awaitingApproval && (task.status === "done" || task.status === "running")
    && task.observedChecks?.find((item) => item.outdated);
  const issue = !awaitingApproval && operationConcern(task);
  const missed = task.missedInstructions?.length ?? 0;
  const uncertain = task.uncertainInstructions?.length ?? 0;
  const delivery = [missed && `未送信 ${missed}件`, uncertain && `受信未確認 ${uncertain}件`].filter(Boolean).join(" · ");
  const preview = replyPreview(task.unreadReplies?.preview, task.status === "done" ? task.result : null);
  const focus = deliveryFirst ? { text: delivery, mono:false, label:undefined } : lateReset != null ? { text:"利用枠の更新前に予約が切れます" } : compare && file ? { text:file.label } : primary;
  const offer = pause && task.canScheduleResume && resumeWindow !== "unknown";
  const finding = !awaitingApproval && currentFinding(task);
  const subject = finding && ![task.title, focus?.text].some(text => text?.includes(finding.candidate))
    ? (finding.selected ? "改善対象" : "見送り") + " · " + finding.candidate : null;
  const sub = deliveryFirst ? primary?.text
    : compare && file ? file.fileName + (file.firstDifference ? " · 最初の違いは" + file.firstDifference + "行目" : "")
    : file && file.conflict ? file.label
    : pause && task.interruptedOnce ? "予約した1回を実行済み · 手動で再開"
    : pause && resumeWindow === "unknown" ? "利用枠の更新時刻は未定 · 予約なし"
    : offer && typeof resumeWindow === "number" ? "利用枠の更新予定 · " + formatTime(new Date(resumeWindow * 1000).toISOString(), now)
    : pause && task.latestDecision && !task.latestDecision.receivedAt ? "回答の受信未確認 · 再試行の予約なし"
    : pause ? (autopilot ? "再試行の予約なし" : "自動実行オフ · 再試行の予約なし")
    : retry && handled ? retry.reason : issue && task.status !== "blocked" ? issue
    : repeated ? checkHeadline(repeated)
    : failure ? `${failure.carried ? "前回から未解決" : "実行失敗の記録"} · ${failure.label}`
    : outdated ? `検証開始後に変更あり · ${outdated.label}`
    : !awaitingApproval && task.openFailures?.length && (task.status === "running" || task.status === "done")
      ? openFailureHeadline(task)
    : preview ? `返答 · ${preview}`
    : file ? verificationConcern(task) ?? file.label
    : checks ? `検証 · ${checks}`
    : work ? [work.count, work.current !== focus?.text && work.current].filter(Boolean).join(" · ")
    : subject || briefLine || (withSub && !request && task.statusLine && task.statusLine !== focus?.text ? task.statusLine : null);
  const action = compare ? (file && file.unresolvedRead ? "根拠を確認" : "違いを確認") : deliveryFirst ? "指示を確認" : handled || task.status !== "needs_you" ? null
    : lateReset != null ? "予約を変更" : offer ? "再開方法を選ぶ" : pause ? "再開前に確認" : request?.manual ? "段階を決める" : answerable ? "回答する" : "確認する";
  const queued = task.instructionQueue ?? [];
  const sent = task.status === "running" && task.executor === "background" && !awaitingApproval &&
    !queued.length && !delivery && !task.quietSince && !selected ? task.sentFeedbackId ?? task.previousFeedbackId : undefined;
  const deliverySteps = [
    ["送信待ち", queued.filter(q => q.kind === "pending_instruction").length],
    ["送信中", queued.filter(q => q.kind === "steering_instruction").length],
    ["再開処理中", queued.filter(q => q.kind === "launching_instruction").length],
    ["再開時に送信", queued.filter(q => q.kind === "retry_instruction").length],
  ].filter(([, count]) => count).map(([label,count]) => label + " " + count + "件");
  const compactDelivery = task.status === "running" && !delivery && !awaitingApproval && !handled &&
    (sent != null || deliverySteps.length === 1);
  const inMeta = compactDelivery && task.priority < 2;
  const dispatchId = descId + "-delivery";
  const dispatch = compactDelivery &&
    <InstructionDelivery key={task.id} id={inMeta ? dispatchId : undefined} task={task} step={deliverySteps[0]} sent={sent} />;
  const waiting = task.awaitingReplies ?? 0;
  const progress = task.status === "running" ? Math.min(waiting, Object.keys(task.pendingProgress ?? {}).length) : 0;
  const ago = formatAgo(task.updatedAt, now);
  const stage = task.status === "running" && stages.length > 0 && task.phase ? stageInfo(stages, task.phase) : null;
  const phase = stages.length === 1 && stage && task.title.startsWith(stage.label) ? null : stage;

  return (
    <button
      {...sortProps}
      aria-current={selected || undefined}
      data-ticket={task.id}
      data-file-result={compare && file ? file.id : undefined}
      data-paused={pause ? true : undefined}
      data-delivery={deliveryFirst || undefined}
      data-before-merge={review?.beforeMerge}
      data-retry={retry ? true : undefined}
      type="button"
      className={`tcard tcard-${displayStatus}`}
      onClick={() => onOpen(task.id)}
      aria-label={`#${task.id} ${task.title}（${compare ? (file && file.unresolvedRead ? "報告の根拠を確認" : "ファイルの違いを確認") : retry && task.resumeOnceAt ? retry.next : handled ? "Belph が対応中" : STATUS_LABEL[task.status]}）の詳細を開く`}
      // 焦点の行・実行役・期限も読み上げる（並べ替えの操作説明は dnd-kit が付けた id を残す）
      aria-describedby={[descId, inMeta && dispatchId, sortProps?.["aria-describedby"]].filter(Boolean).join(" ")}
    >
      <span className="tcard-meta">
        <span className="tcard-id num" title={ago ? `${formatTime(task.updatedAt, now)} 更新` : undefined}>#{task.id}</span>
        {inMeta && dispatch}
        {task.priority >= 2 && task.status !== "done" && task.status !== "dropped" && (
          <span className="pill pill-warn" title="優先度: 高">
            優先
          </span>
        )}
        {task.status === "dropped" && !deliveryFirst && task.result && <span>取りやめ</span>}
        {deliveryFirst ? <span className="tcard-lifecycle">{STATUS_LABEL[task.status]}</span>
          : action && ago && <span className="tcard-ago num">{ago === "たった今" ? ago : `${ago}前`}</span>}
      </span>
      <span className="tcard-title">{task.title}</span>
      <span id={descId} className="tcard-desc">
        {!awaitingApproval && task.status === "running" && task.quietSince &&
          <span className="pill pill-warn">実行役の更新なし · {formatTime(task.quietSince, now)} から</span>}
        {!awaitingApproval && task.status === "running" && !task.quietSince && !!long?.length &&
          <span className="pill">10分以上終了未確認 · {long.length}件</span>}
        {task.status === "done" && !!task.reconciledOperations?.length &&
          <span className="pill">失敗・取消後に再確認 {task.reconciledOperations.length}件</span>}
        {task.status === "done" && !!task.reviewedOperations?.length &&
          <span className="pill">終了通知なし · 実行役が確認 {task.reviewedOperations.length}件</span>}
        {focus && (
          <span
            className={`tcard-focus tcard-focus-${awaitingApproval ? "needs_you" : displayStatus}${focus.mono ? " is-mono" : ""}`}
          >
            {focus.label && <span className="tcard-focus-label">{focus.label}</span>}
            <span className="tcard-focus-text" data-comparison={compare && file ? file.comparison : undefined}>{focus.text}</span>
          </span>
        )}
        {(!handled || retry) && (!deliveryFirst && automatic && automatic !== focus?.text ? <span className="tcard-automatic"><Clock aria-hidden="true" width={12} height={12} />{automatic}</span>
          : sub && sub !== focus?.text && <span className="tcard-sub" data-comparison={file && file.label === sub ? file.comparison : undefined}>{sub}</span>)}
        {((!inMeta && (deliverySteps.length > 0 || sent != null)) || delivery || action || phase || showExe || due || waiting > 0 || task.unreadReplies) && (
          <span className="tcard-foot">
            {!inMeta && (dispatch || deliverySteps.map(label => <span className="pill" key={label}>{label}</span>))}
            {delivery && !deliveryFirst && <span className="pill pill-warn">{delivery}</span>}
            {task.unreadReplies && <span className="pill">未読の返答 {task.unreadReplies.count}件</span>}
            {waiting > progress && <span className="pill">{task.status === "running" ? "返答待ち" : "返答未記録"} {waiting - progress}件</span>}
            {progress > 0 && <span className="pill">結果待ち {progress}件</span>}
            {phase && (
              <span className="pill tcard-phase" title={phase.index < 0 ? `開発の段階: ${phase.label}（この仕事の並びにありません）` : `開発の段階: ${phase.label}（${phase.index + 1}/${stages.length}）`}>
                <span className="phase-meter" aria-hidden="true">
                  {stages.map((p, i) => (
                    <span key={p.phase} className={i < phase.index ? "is-past" : i === phase.index ? "is-now" : undefined} />
                  ))}
                </span>
                {phase.label}
              </span>
            )}
            {showExe && (
              <span className="pill" title={exe.title}>
                <ExeIcon />
                {exe.label}
              </span>
            )}
            {due && (
              <span className={due.urgent ? "pill pill-danger" : "pill"}>
                <Clock />
                {due.text}
              </span>
            )}
            {action && !selected && !quickResume && <span className="tcard-answer">{action}<ArrowRight size={13} aria-hidden="true" /></span>}
          </span>
        )}
      </span>
    </button>
  );
}

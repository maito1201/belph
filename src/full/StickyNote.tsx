import { ArrowRight, Clock } from "lucide-react";
import { useEffect, useId, useRef, type ButtonHTMLAttributes } from "react";
import type { Task } from "../api/types";
import { runningFocus, planRequest, startCondition, automaticStep, operationConcern, openFailureHeadline, checkHeadline, repeatedFailure, blockerReason, EXECUTOR_BADGE, formatAgo, formatDue, formatTime, STATUS_LABEL, verificationSummary, workProgress } from "./board";
import { stageInfo } from "./dev";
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
      return text ? { text } : null;
    }
    case "dropped":
      return { text: task.result || task.statusLine || "取りやめ" };
    case "todo":
      return { text: task.statusLine || startCondition(task, autopilot) };
  }
}

/** タスクカード。開かずに「何を・状態・今の焦点・誰が実行・鮮度/期限」が分かるようにする */
export default function StickyNote({ selected, task, onOpen, now, autopilot = false, waitReason, handled = false, answerable, sortProps, awaitingApproval = null }: StickyNoteProps) {
  // この仕事が踏む段階の並び（仕事ごとに違う）
  const stages = task.plan ?? [];
  const descId = useId();
  const card = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // 更新一覧から開いた場合、下にある同じカードまで画面を飛ばさない。
    if (!selected || card.current?.closest(".board")?.querySelector('.update-ticket[aria-current="true"]')) return;
    card.current?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [selected]);
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const due = task.due ? formatDue(task.due, now) : null;
  const automatic = !awaitingApproval && automaticStep(task, autopilot, waitReason, now);
  const displayStatus = handled ? "running" : task.status;
  const request = planRequest(task);
  const focus: Focus | null = (handled || task.status === "todo") && automatic ? { text: automatic }
    : request ? { label: "対応内容", text: request.text } : focusOf(task, awaitingApproval, autopilot);
  const long = task.activeOperations?.filter(op => op.longRunning);
  // 実行役はバックグラウンドが既定なので、Desktop・自分の時だけ出す
  const showExe = task.executor === "human" || (task.executor === "desktop" && !focus?.text.includes("Claude Desktop"));
  const withSub = task.status === "needs_you" || (task.status === "running" && task.statusLine !== "Claude Desktop で作業中");
  const recommended = task.status === "needs_you" && task.brief?.choices.find((c) => c.recommended);
  const briefLine = !awaitingApproval && !request && (task.brief?.reply ? `返答 · ${task.brief.reply}` : recommended ? `推奨 · ${recommended.label}`
    : task.status === "running" && task.brief?.nextStep ? `次 · ${task.brief.nextStep}`
    : task.status === "done" && task.brief?.evidence ? `根拠 · ${task.brief.evidence}` : null);
  const work = !awaitingApproval && workProgress(task);
  const checks = !awaitingApproval && task.status === "done" && verificationSummary(task);
  const repeated = !awaitingApproval && (task.status === "done" || task.status === "running") && repeatedFailure(task);
  const failure = !awaitingApproval && task.observedChecks?.find((item) =>
    item.failed && (task.status === "done" || (task.status === "running" && (task.openFailures?.length || (item.carried && !work && !briefLine)))));
  const outdated = !awaitingApproval && (task.status === "done" || task.status === "running")
    && task.observedChecks?.find((item) => item.outdated);
  const issue = !awaitingApproval && operationConcern(task);
  const sub = issue && task.status !== "blocked" ? issue
    : repeated ? checkHeadline(repeated)
    : failure ? `${failure.carried ? "前回から未解決" : "実行失敗の記録"} · ${failure.label}`
    : outdated ? `検証開始後に変更あり · ${outdated.label}`
    : !awaitingApproval && task.openFailures?.length && (task.status === "running" || task.status === "done")
      ? openFailureHeadline(task)
    : checks ? `検証 · ${checks}`
    : work ? [work.count, work.current !== focus?.text && work.current].filter(Boolean).join(" · ")
    : briefLine || (withSub && !request && task.statusLine && task.statusLine !== focus?.text ? task.statusLine : null);
  const action = handled || task.status !== "needs_you" ? null
    : request?.manual ? "段階を決める" : answerable ? "回答する" : "確認する";
  const waiting = task.awaitingReplies ?? 0;
  const progress = task.status === "running" ? Math.min(waiting, Object.keys(task.pendingProgress ?? {}).length) : 0;
  const ago = formatAgo(task.updatedAt, now);
  const stage = task.status === "running" && stages.length > 0 && task.phase ? stageInfo(stages, task.phase) : null;
  const phase = stages.length === 1 && stage && task.title.startsWith(stage.label) ? null : stage;

  return (
    <button
      {...sortProps}
      ref={card}
      aria-current={selected || undefined}
      data-ticket={task.id}
      type="button"
      className={`tcard tcard-${displayStatus}`}
      onClick={() => onOpen(task.id)}
      aria-label={`#${task.id} ${task.title}（${handled ? "Belph が対応中" : STATUS_LABEL[task.status]}）の詳細を開く`}
      // 焦点の行・実行役・期限も読み上げる（並べ替えの操作説明は dnd-kit が付けた id を残す）
      aria-describedby={[descId, sortProps?.["aria-describedby"]].filter(Boolean).join(" ")}
    >
      <span className="tcard-meta">
        <span className="tcard-id num" title={ago ? `${formatTime(task.updatedAt, now)} 更新` : undefined}>#{task.id}</span>
        {task.priority >= 2 && (
          <span className="pill pill-warn" title="優先度: 高">
            優先
          </span>
        )}
        {action && ago && <span className="tcard-ago num">{ago === "たった今" ? ago : `${ago}前`}</span>}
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
            <span className="tcard-focus-text">{focus.text}</span>
          </span>
        )}
        {!handled && (automatic && automatic !== focus?.text ? <span className="tcard-automatic"><Clock aria-hidden="true" width={12} height={12} />{automatic}</span>
          : sub && sub !== focus?.text && <span className="tcard-sub">{sub}</span>)}
        {(action || phase || showExe || due || waiting > 0 || task.unreadReplies) && (
          <span className="tcard-foot">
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
            {action && <span className="tcard-answer">{action}<ArrowRight size={13} aria-hidden="true" /></span>}
          </span>
        )}
      </span>
    </button>
  );
}

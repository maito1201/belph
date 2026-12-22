import { Clock } from "lucide-react";
import { useId, type ButtonHTMLAttributes } from "react";
import type { Task } from "../api/types";
import { StatusIcon } from "../components/icons";
import { EXECUTOR_BADGE, formatAgo, formatDue, formatTime, sourceInfo, STATUS_LABEL } from "./board";
import { stageInfo } from "./dev";
import "./board.css";

export interface StickyNoteProps {
  task: Task;
  onOpen(id: number): void;
  now?: Date;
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
function focusOf(task: Task, awaitingApproval: string | null): Focus | null {
  if (awaitingApproval) return { label: "承認待ち", text: awaitingApproval, mono: true };
  switch (task.status) {
    case "needs_you": {
      const text = task.needs || task.statusLine;
      return text ? { label: "対応内容", text } : null;
    }
    case "blocked": {
      const text = task.blocker || task.statusLine;
      return text ? { label: "ブロック理由", text } : null;
    }
    case "running":
      if (task.activity) return { text: task.activity, mono: true };
      return task.statusLine ? { text: task.statusLine } : null;
    case "done": {
      const text = task.result || task.statusLine;
      return text ? { text } : null;
    }
    case "dropped":
      return { text: task.result || task.statusLine || "取りやめ" };
    case "todo":
      return task.statusLine ? { text: task.statusLine } : null;
  }
}

/** タスクカード。開かずに「何を・状態・今の焦点・誰が実行・鮮度/期限」が分かるようにする */
export default function StickyNote({ task, onOpen, now, sortProps, awaitingApproval = null }: StickyNoteProps) {
  // この仕事が踏む段階の並び（仕事ごとに違う）
  const stages = task.plan ?? [];
  const descId = useId();
  const src = sourceInfo(task.source);
  const SrcIcon = src.icon;
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const due = task.due ? formatDue(task.due, now) : null;
  const focus = focusOf(task, awaitingApproval);
  // 実行役はバックグラウンドが既定なので、Desktop・自分の時だけ出す
  const showExe = task.executor !== "background";
  const withSub = task.status === "needs_you" || task.status === "blocked" || task.status === "running";
  const sub = withSub && task.statusLine && task.statusLine !== focus?.text ? task.statusLine : null;
  const ago = formatAgo(task.updatedAt, now);
  const phase = stages.length > 0 && task.phase ? stageInfo(stages, task.phase) : null;

  return (
    <button
      {...sortProps}
      type="button"
      className={`tcard tcard-${task.status}`}
      onClick={() => onOpen(task.id)}
      aria-label={`#${task.id} ${task.title}（${STATUS_LABEL[task.status]}）の詳細を開く`}
      // 焦点の行・実行役・期限も読み上げる（並べ替えの操作説明は dnd-kit が付けた id を残す）
      aria-describedby={[descId, sortProps?.["aria-describedby"]].filter(Boolean).join(" ")}
    >
      <span className="tcard-meta">
        <StatusIcon status={task.status} size={14} />
        <span className="tcard-id num">#{task.id}</span>
        <span className="tcard-src" title={`取得元: ${src.label}`} aria-label={`取得元: ${src.label}`}>
          <SrcIcon width={12} height={12} />
        </span>
        {task.priority >= 2 && (
          <span className="pill pill-warn" title="優先度: 高">
            優先
          </span>
        )}
        {ago && (
          <span className="tcard-ago num" title={`${formatTime(task.updatedAt, now)} 更新`}>
            {ago}
          </span>
        )}
      </span>
      <span className="tcard-title">{task.title}</span>
      <span id={descId} className="tcard-desc">
        {focus && (
          <span
            className={`tcard-focus tcard-focus-${awaitingApproval ? "needs_you" : task.status}${focus.mono ? " is-mono" : ""}`}
          >
            {focus.label && <span className="tcard-focus-label">{focus.label}</span>}
            <span className="tcard-focus-text">{focus.text}</span>
          </span>
        )}
        {sub && <span className="tcard-sub">{sub}</span>}
        {(phase || showExe || due || task.costUsd > 0) && (
          <span className="tcard-foot">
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
            {task.costUsd > 0 && <span className="tcard-cost num">${task.costUsd.toFixed(2)}</span>}
          </span>
        )}
      </span>
    </button>
  );
}

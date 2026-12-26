import { useEffect, useRef, useState } from "react";
import {
  ArrowRightLeft,
  Check,
  CircleCheck,
  CircleDot,
  Dot,
  ExternalLink,
  Eye,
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
import type { PhaseRule, Task, TaskEvent } from "../api/types";
import { StatusIcon } from "../components/icons";
import { errorText, EXECUTOR_BADGE, formatDue, formatTime, sourceInfo, STATUS_LABEL } from "./board";
import { SOURCE_FIX, SOURCE_GATE, stageInfo, type DevRow } from "./dev";
import PhaseRulesEditor from "./PhaseRulesEditor";
import StageChecks, { CELL_LABEL, cellTone } from "./StageChecks";
import { useAction } from "./useAction";
import "./drawer.css";

export interface TaskDrawerProps {
  task: Task;
  client: BelphClient;
  onClose(): void;
  /** 「アシスタントに相談」: チャット入力欄に #id を入れる */
  onConsult(id: number): void;
  /** このタスクが承認を待っている操作の要約（承認待ちでなければ null） */
  awaitingApproval?: string | null;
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
  phase: Milestone,
  tool: Terminal,
  approval: ShieldCheck,
  result: CircleCheck,
  error: TriangleAlert,
  note: MessageSquare,
  push: Rocket,
  handoff: Hand,
  retry: RotateCcw,
  unblock: LockOpen,
  drive: Eye,
};

/** 古いイベント文の先頭に付いた絵文字を落とす */
const stripEmoji = (text: string) => text.replace(/^\p{Extended_Pictographic}️?\s*/u, "");

/** 状態ごとに一番見るべき情報（カードと同じ対応） */
function focusOf(task: Task, awaitingApproval: string | null): { label: string; text: string; mono?: boolean } | null {
  if (awaitingApproval)
    return {
      label: "承認待ち（要対応列で許可・却下）",
      text: awaitingApproval,
      mono: true,
    };
  switch (task.status) {
    case "needs_you":
      return task.needs ? { label: "対応内容", text: task.needs } : null;
    case "blocked":
      return task.blocker ? { label: "ブロック理由", text: task.blocker } : null;
    case "running":
      return task.activity ? { label: "現在の操作", text: task.activity, mono: true } : null;
    case "done":
      return task.result ? { label: "結果", text: task.result } : null;
    default:
      return null;
  }
}

/** タスクの詳細。右から出るドロワー（チャットは隠さない） */
export default function TaskDrawer({ task, client, onClose, onConsult, awaitingApproval = null, library, row }: TaskDrawerProps) {
  // この仕事が踏む段階の並び
  const stages = task.plan ?? [];
  const [planning, setPlanning] = useState(false);
  const reviewNote = task.source === SOURCE_GATE || task.source === SOURCE_FIX;
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const action = useAction();
  const headingRef = useRef<HTMLHeadingElement>(null);

  // タスクが更新されたら履歴も取り直す（取り直す間は前の履歴を出しておく）
  useEffect(() => {
    let alive = true;
    client
      .getTaskEvents(task.id)
      .then((events) => alive && setLoaded({ taskId: task.id, events, error: null }))
      .catch((e) => alive && setLoaded({ taskId: task.id, events: [], error: errorText(e) }));
    return () => {
      alive = false;
    };
  }, [client, task.id, task.updatedAt]);

  useEffect(() => {
    headingRef.current?.focus();
  }, [task.id]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.isComposing && e.keyCode !== 229) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const history = loaded?.taskId === task.id ? loaded : null;
  const src = sourceInfo(task.source);
  const SrcIcon = src.icon;
  const exe = EXECUTOR_BADGE[task.executor];
  const ExeIcon = exe.icon;
  const focus = focusOf(task, awaitingApproval);
  // 完了・取りやめの一言は見出しや結果と重なるので、焦点と違う時だけ出す
  const line = task.statusLine && task.statusLine !== focus?.text && task.status !== "done" ? task.statusLine : null;
  const sourceUrl = task.sourceUrl && /^https?:\/\//.test(task.sourceUrl) ? task.sourceUrl : null;

  return (
    <aside className={`drawer drawer-${task.status}`} role="dialog" aria-label={`#${task.id} ${task.title} の詳細`}>
      <header className="drawer-head">
        <span className="drawer-status">
          <StatusIcon status={task.status} />
          <span>{STATUS_LABEL[task.status]}</span>
          <span className="drawer-id mono">#{task.id}</span>
        </span>
        <button type="button" className="icon-btn" onClick={onClose} aria-label="詳細を閉じる">
          <X />
        </button>
      </header>

      <div className="drawer-body">
        <h2 className="drawer-title" tabIndex={-1} ref={headingRef}>
          {task.title}
        </h2>

        {focus && (
          <div className={`drawer-focus drawer-focus-${awaitingApproval ? "needs_you" : task.status}`}>
            <div className="drawer-focus-label">{focus.label}</div>
            <p className={focus.mono ? "drawer-focus-text mono" : "drawer-focus-text"}>{focus.text}</p>
          </div>
        )}
        {line && <p className="drawer-line">{line}</p>}

        <div className="drawer-actions">
          <button type="button" className="btn btn-primary" onClick={() => onConsult(task.id)} aria-label="アシスタントに相談">
            <MessageSquare />
            アシスタントに相談
          </button>
          {task.sessionId && !task.sessionId.includes(":") && (
            <button
              type="button"
              className="btn"
              disabled={action.pending}
              onClick={() => void action.run(() => client.openInDesktop(task.id))}
              aria-label="Claude Desktop で開く"
            >
              <Monitor />
              Desktop で開く
            </button>
          )}
          {task.status === "running" && (
            <button
              type="button"
              className="btn btn-danger"
              disabled={action.pending}
              onClick={() => void action.run(() => client.stopTask(task.id))}
              aria-label="停止"
            >
              <Square />
              停止
            </button>
          )}
          {task.status !== "done" && task.status !== "dropped" && (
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
        {action.error && (
          <p className="inline-error" role="alert">
            操作に失敗しました: {action.error}
          </p>
        )}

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
            {sourceUrl && (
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
          {task.due && (
            <>
              <dt>期限</dt>
              <dd className="num">{formatDue(task.due).text}</dd>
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

        {(row || !reviewNote) && (
          <section className="drawer-section">
            <h3 className="drawer-plan-head">
              段階と受け入れ要件
              {!reviewNote && (
                <button type="button" className="btn btn-ghost btn-s" aria-expanded={planning} onClick={() => setPlanning((v) => !v)}>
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

        {task.detail && (
          <section className="drawer-section">
            <h3>内容</h3>
            <p className="drawer-detail">{task.detail}</p>
          </section>
        )}

        <section className="drawer-section">
          <h3>アクティビティ</h3>
          {!history ? (
            <p className="muted drawer-state">読み込み中</p>
          ) : history.error ? (
            <p className="inline-error" role="alert">
              アクティビティの取得に失敗しました: {history.error}
            </p>
          ) : history.events.length === 0 ? (
            <p className="muted drawer-state">なし</p>
          ) : (
            <ol className="timeline">
              {[...history.events].reverse().map((ev) => {
                const Icon = EVENT_ICON[ev.kind] ?? Dot;
                return (
                  <li key={ev.id} className={`ev ev-${ev.kind}`}>
                    <Icon className="ev-icon" width={14} height={14} aria-hidden="true" />
                    <span className="ev-text">{stripEmoji(ev.text)}</span>
                    <time className="ev-time num" dateTime={ev.at}>
                      {formatTime(ev.at)}
                    </time>
                  </li>
                );
              })}
            </ol>
          )}
        </section>
      </div>
    </aside>
  );
}

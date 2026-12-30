import {
  closestCenter,
  DndContext,
  PointerSensor,
  useSensor,
  useSensors,
  type Announcements,
  type DragEndEvent,
} from "@dnd-kit/core";
import { SortableContext, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useState, type KeyboardEvent, type ReactNode } from "react";
import type { BelphClient } from "../api/client";
import type { Snapshot, Task, TaskStatus } from "../api/types";
import { StatusIcon } from "../components/icons";
import { guidance } from "./TaskBrief";
import ApprovalCard from "./ApprovalCard";
import { handlingStep, taskWaitReason } from "../lib/overview";
import { watchSchedule } from "./workflowGraph";
import { buildBoard, compareOpen, errorText, moveWithin, stepWithin, type MoveResult } from "./board";
import StatusDigest from "./StatusDigest";
import StickyNote from "./StickyNote";
import "./board.css";

export interface BoardViewProps {
  selectedId?: number;
  snapshot: Snapshot;
  client: BelphClient;
  onOpenTask(id: number): void;
}

/** 並べ替えできる列。完了列は並べ替えない */
type SortableColumn = "needs-you" | "handling" | "running" | "todo" | "blocked";

/** 上下キーでの移動優先順位の列順（上から順にフォーカスがいく） */
type TabOrderColumn =
  | "handling"
  | "needs-you"
  | "running"
  | "todo"
  | "blocked"
  | "done";

/** 読み上げ用の案内（既定は英語で、使っていない Space キー操作の説明になるため差し替える） */
const SCREEN_READER = {
  screenReaderInstructions: {
    draggable: "Enter で詳細を開きます。上下キーで要対応・ブロックを優先して移動します。Alt と上下の矢印キーで並べ替えます",
  },
  announcements: {
    onDragStart: ({ active }) => `#${active.id} を選択しました`,
    onDragOver: ({ active, over }) => (over ? `#${active.id} を #${over.id} の位置へ` : undefined),
    onDragEnd: ({ active, over }) =>
      over ? `#${active.id} を #${over.id} の位置に置きました` : `#${active.id} を元に戻しました`,
    onDragCancel: ({ active }) => `#${active.id} の並べ替えを取り消しました`,
  } satisfies Announcements,
};

/** 落とした直後の並び。バックエンドの反映（tasks-changed）が届くまで、この並びで出してちらつきを防ぐ */
interface PendingOrder {
  base: Task[];
  column: SortableColumn;
  ids: number[];
}

/** 上下キーで移動する列順。優先的にアクセスしたい列を前方に配置 */
const TAB_ORDER: TabOrderColumn[] = ["needs-you", "blocked", "handling", "running", "todo", "done"];

/** タスクボード。上段は本人に届いた依頼。下段は進行状況別。列の中はタスクをドラッグで並べ替えられる */
export default function BoardView({ selectedId, snapshot, client, onOpenTask }: BoardViewProps) {
  const [showClosed, setShowClosed] = useState(false);
  const [pending, setPending] = useState<PendingOrder | null>(null);
  const [moveError, setMoveError] = useState<string | null>(null);
  const [focusedTaskId, setFocusedTaskId] = useState<number | null>(null);
  // 少し動かしてから掴む（クリックで詳細を開く操作と区別する）
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));

  const watchGap = snapshot.tasks.some((t) => t.watch) ? watchSchedule(snapshot.workflow) : undefined;
  const board = buildBoard(snapshot.tasks, snapshot.approvals);
  const taskById = new Map(snapshot.tasks.map((t) => [t.id, t]));
  // 承認待ちの間は要対応の承認依頼から詳細を開く。
  const awaiting = new Map(board.approvals.filter((a) => a.taskId != null).map((a) => [a.taskId as number, a.summary]));
  const counts = new Map<number, number>();
  const requests = board.approvals.filter(a => {
    if (a.taskId == null || !taskById.has(a.taskId)) return true;
    const count = counts.get(a.taskId) ?? 0;
    counts.set(a.taskId, count + 1);
    return count === 0;
  });
  const ordered = (column: SortableColumn, list: Task[]): Task[] => {
    if (!pending || pending.base !== snapshot.tasks || pending.column !== column) return list;
    const at = new Map(pending.ids.map((id, i) => [id, i]));
    return [...list].sort((a, b) => (at.get(a.id) ?? 0) - (at.get(b.id) ?? 0));
  };
  const handling = [...board.needsYou, ...board.blocked].filter((t) => handlingStep(snapshot, t)).sort(compareOpen);
  const handled = new Set(handling.map((t) => t.id));
  const actionable = board.needsYou.filter((t) => !handled.has(t.id));
  const columns: Record<SortableColumn, Task[]> = {
    "needs-you": ordered("needs-you", actionable),
    handling: ordered("handling", handling),
    running: ordered("running", board.running),
    todo: ordered("todo", board.todo),
    blocked: ordered("blocked", board.blocked.filter((t) => !handled.has(t.id))),
  };

  const attentionCount = requests.length + actionable.length;
  const apply = (column: SortableColumn, taskId: number, result: MoveResult | null) => {
    if (!result) return;
    setMoveError(null);
    setPending({ base: snapshot.tasks, column, ids: result.order });
    client.moveTask(taskId, result.beforeId).catch((e) => {
      console.error("moveTask failed", e);
      setPending(null);
      setMoveError(errorText(e));
    });
  };

  const onDragEnd = ({ active, over }: DragEndEvent) => {
    const column = active.data.current?.column as SortableColumn | undefined;
    // 列をまたぐ移動（状態の変更）はアシスタントに頼む。ここでは同じ列の中だけ
    if (!column || !over || over.data.current?.column !== column) return;
    const ids = columns[column].map((t) => t.id);
    apply(column, Number(active.id), moveWithin(ids, Number(active.id), Number(over.id)));
  };

  const sortable = (column: SortableColumn) => (
    <SortableContext items={columns[column].map((t) => t.id)} strategy={verticalListSortingStrategy}>
      {columns[column].map((t) => (
        <SortableNote
          selected={t.id === selectedId}
          key={t.id}
          task={t}
          column={column}
          autopilot={snapshot.settings.autopilot}
          waitReason={taskWaitReason(snapshot, t, watchGap)}
          awaitingApproval={awaiting.get(t.id) ?? null}
          onOpen={onOpenTask}
          onStep={(dir) =>
            apply(
              column,
              t.id,
              stepWithin(
                columns[column].map((x) => x.id),
                t.id,
                dir,
              ),
            )
          }
        />
      ))}
    </SortableContext>
  );

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragEnd={onDragEnd}
      accessibility={SCREEN_READER}
    >
      {moveError && (
        <p className="board-error bcol-error" role="alert">
          並べ替えに失敗しました: {moveError}
        </p>
      )}
      <div className="board-content"
        onFocus={(e) => setFocusedTaskId(Number(e.target.dataset.ticket) || null)}
        onKeyDown={(e) => {
          if (focusedTaskId === null || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey ||
              (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
          const approvals = requests.flatMap(a => a.taskId != null && taskById.has(a.taskId) ? [a.taskId] : []);
          const ids = approvals.concat(TAB_ORDER.flatMap((key) => key === "done" ? (showClosed ? board.closed : []) : columns[key]).map((t) => t.id));
          const index = ids.indexOf(focusedTaskId);
          if (index === -1) return;
          const target = ids[index + (e.key === "ArrowDown" ? 1 : -1)];
          if (target !== undefined) {
            e.preventDefault();
            e.currentTarget.querySelector<HTMLButtonElement>(`[data-ticket="${target}"]`)?.focus();
          }
        }}
      >
        {attentionCount > 0 && <div className="attention-list">
          <Column status="needs_you" title="要対応" count={attentionCount}>
            {requests.map((a) => (
              <ApprovalCard count={a.taskId != null ? counts.get(a.taskId) : 1} selected={selectedId != null && a.taskId === selectedId} key={a.id} approval={a} task={a.taskId != null ? taskById.get(a.taskId) : undefined} client={client} onOpenTask={onOpenTask} />
            ))}
            {sortable("needs-you")}
          </Column>
        </div>}
        <StatusDigest selectedId={selectedId} snapshot={snapshot} client={client} onOpenTask={onOpenTask} awaiting={awaiting} />
        {!snapshot.tasks.length && !attentionCount && <p className="board-empty">現在のチケットはありません。</p>}
        <div className="bcols">
          {(board.running.length > 0 || handling.length > 0) && <div className="bcol-stack">
            <Column status="running" title="Belph が対応中" count={handling.length}>
              {sortable("handling")}
            </Column>
            <Column status="running" title="実行中" count={board.running.length}>
              {sortable("running")}
            </Column>
          </div>}
          <Column status="todo" title="新着" count={board.todo.length}>
            {sortable("todo")}
          </Column>
          <Column status="blocked" title="ブロック" count={columns.blocked.length}>
            {sortable("blocked")}
          </Column>
          {!board.closed.length ? null : showClosed ? (
            <Column
              status="done"
              title="完了"
              count={board.closed.length}
              onToggle={() => setShowClosed(false)}
              expanded
            >
              {board.closed.map((t) => (
                <StickyNote selected={t.id === selectedId} key={t.id} task={t} onOpen={onOpenTask} />
              ))}
            </Column>
          ) : (
            <section className="bcol bcol-collapsed" aria-label={`完了 ${board.closed.length}件`}>
              <button
                type="button"
                className="bcol-expand"
                aria-expanded={false}
                aria-label={`完了 ${board.closed.length}件を開く`}
                onClick={() => setShowClosed(true)}
              >
                <StatusIcon status="done" size={14} />
                <span className="bcol-title">完了</span>
                <span className="bcol-count num">{board.closed.length}件</span>
                <ChevronRight className="bcol-chevron" width={14} height={14} aria-hidden="true" />
              </button>
            </section>
          )}
        </div>
      </div>
    </DndContext>
  );
}

interface SortableNoteProps {
  selected: boolean;
  autopilot: boolean;
  waitReason?: string;
  task: Task;
  column: SortableColumn;
  awaitingApproval: string | null;
  onOpen(id: number): void;
  onStep(dir: -1 | 1): void;
}

/** ドラッグで並べ替えられるタスク。キーボードでは Alt+↑/↓ で1つずつ動かせる */
function SortableNote({ selected, task, column, autopilot, waitReason, awaitingApproval, onOpen, onStep }: SortableNoteProps) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: task.id,
    data: { column },
  });
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    onStep(e.key === "ArrowUp" ? -1 : 1);
  };
  return (
    <div
      ref={setNodeRef}
      className={`tslot${isDragging ? " is-dragging" : ""}`}
      style={{ transform: CSS.Translate.toString(transform), transition }}
    >
      <StickyNote
        selected={selected}
        handled={column === "handling"}
        answerable={column === "needs-you" && !!guidance({ task, approval: false, autopilot, waitReason }).button}
        task={task}
        awaitingApproval={awaitingApproval}
        autopilot={autopilot}
        waitReason={waitReason}
        onOpen={onOpen}
        sortProps={{
          ...attributes,
          ...listeners,
          onKeyDown,
          "aria-roledescription": "並べ替えできるタスク",
        }}
      />
    </div>
  );
}

interface ColumnProps {
  status: TaskStatus;
  title: string;
  count: number;
  children: ReactNode;
  /** 完了列だけ: 見出しで開閉する */
  onToggle?(): void;
  expanded?: boolean;
}

function Column({ status, title, count, children, onToggle, expanded }: ColumnProps) {
  if (!count) return null;
  const heading = (
    <>
      <StatusIcon status={status} size={14} />
      <span className="bcol-title">{title}</span>
      <span className="bcol-count num">{count}</span>
    </>
  );
  return (
    <section className={`bcol bcol-${status}`} aria-label={`${title} ${count}件`}>
      {onToggle ? (
        <button
          type="button"
          className="bcol-head bcol-toggle"
          aria-expanded={expanded}
          aria-label={`${title}を閉じる`}
          onClick={onToggle}
        >
          {heading}
          <ChevronDown className="bcol-chevron" width={14} height={14} aria-hidden="true" />
        </button>
      ) : (
        <h2 className="bcol-head">{heading}</h2>
      )}
      <div className="bcol-body">{children}</div>
    </section>
  );
}

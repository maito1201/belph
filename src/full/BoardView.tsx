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
import ApprovalCard from "./ApprovalCard";
import { buildBoard, errorText, moveWithin, stepWithin, type MoveResult } from "./board";
import StickyNote from "./StickyNote";
import "./board.css";

export interface BoardViewProps {
  snapshot: Snapshot;
  client: BelphClient;
  onOpenTask(id: number): void;
}

/** 並べ替えできる列。完了列は並べ替えない */
type SortableColumn = "needs-you" | "running" | "todo" | "blocked";

/** 読み上げ用の案内（既定は英語で、使っていない Space キー操作の説明になるため差し替える） */
const SCREEN_READER = {
  screenReaderInstructions: {
    draggable: "Enter で詳細を開きます。Alt と上下の矢印キーで並べ替えます",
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

/** タスクボード。左から「要対応 → 実行中 → 新着 → ブロック → 完了」。列の中はタスクをドラッグで並べ替えられる */
export default function BoardView({ snapshot, client, onOpenTask }: BoardViewProps) {
  const [showClosed, setShowClosed] = useState(false);
  const [pending, setPending] = useState<PendingOrder | null>(null);
  const [moveError, setMoveError] = useState<string | null>(null);
  // 少し動かしてから掴む（クリックで詳細を開く操作と区別する）
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));

  const board = buildBoard(snapshot.tasks, snapshot.approvals);
  const taskById = new Map(snapshot.tasks.map((t) => [t.id, t]));
  // 承認を待っている実行中のタスクは、カードの焦点を承認内容にする（動いているように見せない）
  const awaiting = new Map(board.approvals.filter((a) => a.taskId != null).map((a) => [a.taskId as number, a.summary]));
  const ordered = (column: SortableColumn, list: Task[]): Task[] => {
    if (!pending || pending.base !== snapshot.tasks || pending.column !== column) return list;
    const at = new Map(pending.ids.map((id, i) => [id, i]));
    return [...list].sort((a, b) => (at.get(a.id) ?? 0) - (at.get(b.id) ?? 0));
  };
  const columns: Record<SortableColumn, Task[]> = {
    "needs-you": ordered("needs-you", board.needsYou),
    running: ordered("running", board.running),
    todo: ordered("todo", board.todo),
    blocked: ordered("blocked", board.blocked),
  };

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
          key={t.id}
          task={t}
          column={column}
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
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd} accessibility={SCREEN_READER}>
      {moveError && (
        <p className="board-error bcol-error" role="alert">
          並べ替えに失敗しました: {moveError}
        </p>
      )}
      <div className="bcols">
        <Column status="needs_you" title="要対応" count={board.approvals.length + board.needsYou.length} empty="なし">
          {board.approvals.map((a) => (
            <ApprovalCard key={a.id} approval={a} task={a.taskId != null ? taskById.get(a.taskId) : undefined} client={client} />
          ))}
          {sortable("needs-you")}
        </Column>
        <Column status="running" title="実行中" count={board.running.length} empty="なし">
          {sortable("running")}
        </Column>
        <Column status="todo" title="新着" count={board.todo.length} empty="なし">
          {sortable("todo")}
        </Column>
        <Column status="blocked" title="ブロック" count={board.blocked.length} empty="なし">
          {sortable("blocked")}
        </Column>
        {showClosed ? (
          <Column
            status="done"
            title="完了"
            count={board.closed.length}
            empty="なし"
            onToggle={() => setShowClosed(false)}
            expanded
          >
            {board.closed.map((t) => (
              <StickyNote key={t.id} task={t} onOpen={onOpenTask} />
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
    </DndContext>
  );
}

interface SortableNoteProps {
  task: Task;
  column: SortableColumn;
  awaitingApproval: string | null;
  onOpen(id: number): void;
  onStep(dir: -1 | 1): void;
}

/** ドラッグで並べ替えられるタスク。キーボードでは Alt+↑/↓ で1つずつ動かせる */
function SortableNote({ task, column, awaitingApproval, onOpen, onStep }: SortableNoteProps) {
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
        task={task}
        awaitingApproval={awaitingApproval}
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
  empty: string;
  children: ReactNode;
  /** 完了列だけ: 見出しで開閉する */
  onToggle?(): void;
  expanded?: boolean;
}

function Column({ status, title, count, empty, children, onToggle, expanded }: ColumnProps) {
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
      <div className="bcol-body">{count === 0 ? <p className="bcol-empty">{empty}</p> : children}</div>
    </section>
  );
}

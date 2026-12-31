import { approvalHeadline } from "../lib/approval";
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
import { scheduledResume, taskResumeWindow, type ResumeWindow } from "../lib/rateLimit";
import { ChevronDown, ChevronRight, Clock3 } from "lucide-react";
import { useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { BelphClient } from "../api/client";
import type { ChecksView, Snapshot, Task, TaskStatus } from "../api/types";
import { StatusIcon } from "../components/icons";
import { guidance } from "./TaskBrief";
import ApprovalCard, { ApprovalQueue } from "./ApprovalCard";
import { handlingStep, lateResumeReset, needsDeliveryCheck, needsFileReview, taskWaitReason } from "../lib/overview";
import { watchSchedule } from "./workflowGraph";
import { useAction } from "./useAction";
import ResumeTogether, { reservationGroup, type Selection } from "./ResumeTogether";
import { useReplyDraft, useInstructionEdit, useDraftedTasks, useReviewDraft } from "./ReplyDrafts";
import { buildBoard, providerPause, compareOpen, errorText, moveWithin, stepWithin, type MoveResult } from "./board";
import StatusDigest from "./StatusDigest";
import { reviewCompletion } from "./dev";
import StickyNote from "./StickyNote";
import { BoardReturn, showFromTop } from "./BoardReturn";
import { useBoardViewport } from "./useBoardViewport";
import "./board.css";
import { moveAcrossBoard } from "./boardKeys";
import { resumeOrigins, showResumed } from "./ticketMotion";
import "./kanban.css";

export interface BoardViewProps {
  boardActions?: HTMLElement | null;
  selectedId?: number;
  snapshot: Snapshot;
  checks: ChecksView | null;
  client: BelphClient;
  onOpenTask(id: number): void;
}

/** 並べ替えできる列。完了列は並べ替えない */
type SortableColumn = "resume" | "needs-you" | "handling" | "running" | "todo" | "blocked";

/** 読み上げ用の案内（既定は英語で、使っていない Space キー操作の説明になるため差し替える） */
const SCREEN_READER = {
  screenReaderInstructions: {
    draggable: "Enter で詳細を開きます。上下キーで次のチケットへ、左右キーで隣の列へ移動します。Alt と上下の矢印キーで並べ替えます",
  },
  announcements: {
    onDragStart: ({ active }) => `#${active.id} を選択しました`,
    onDragOver: ({ active, over }) => (over && over.data.current?.column === active.data.current?.column ? `#${active.id} を #${over.id} の位置へ` : undefined),
    onDragEnd: ({ active, over }) =>
      over && over.data.current?.column === active.data.current?.column ? `#${active.id} を #${over.id} の位置に置きました` : `#${active.id} を元に戻しました`,
    onDragCancel: ({ active }) => `#${active.id} の並べ替えを取り消しました`,
  } satisfies Announcements,
};

/** 落とした直後の並び。バックエンドの反映（tasks-changed）が届くまで、この並びで出してちらつきを防ぐ */
interface PendingOrder {
  base: Task[];
  column: SortableColumn;
  ids: number[];
}

/** タスクボード。左端は本人の判断。他の列は進行状況別。列の中はタスクをドラッグで並べ替えられる */
export default function BoardView({ selectedId, snapshot, checks, client, onOpenTask, boardActions }: BoardViewProps) {
  const [closedView, setClosedView] = useState<"all" | "collapsed">();
  const [last, setLast] = useState<{ selected?: number; closed?: number; nearby?: boolean }>({});
  const content = useRef<HTMLDivElement>(null);
  useBoardViewport(content);
  const resuming = useRef<{id:number; ids:number[]; button:HTMLButtonElement; from:ReturnType<typeof resumeOrigins>} | null>(null);
  const [pending, setPending] = useState<PendingOrder | null>(null);
  const [moveError, setMoveError] = useState<string | null>(null);
  // 少し動かしてから掴む（クリックで詳細を開く操作と区別する）
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));

  const watchGap = snapshot.tasks.some((t) => t.watch) ? watchSchedule(snapshot.workflow) : undefined;
  // 届かなかった指示は完了した仕事にも残る。承認中は承認依頼を一つだけ表示する。
  const board = buildBoard(snapshot.tasks.filter(t => !needsDeliveryCheck(t) && !needsFileReview(t)), snapshot.approvals);
  const taskById = new Map(snapshot.tasks.map((t) => [t.id, t]));
  // 承認待ちの間は要対応の承認依頼から詳細を開く。
  const counts = new Map<number, number>();
  const standalone = board.approvals.filter(a => a.taskId == null || !taskById.has(a.taskId));
  const requests = board.approvals.filter(a => {
    if (a.taskId == null || !taskById.has(a.taskId)) return false;
    const count = counts.get(a.taskId) ?? 0;
    counts.set(a.taskId, count + 1);
    return count === 0;
  });
  const awaiting = new Map(requests.filter((a) => a.taskId != null).map((a) => [a.taskId as number, approvalHeadline(a)]));
  const delivery = snapshot.tasks.filter(t => needsDeliveryCheck(t) && !awaiting.has(t.id)).sort(compareOpen);
  const ordered = (column: SortableColumn, list: Task[]): Task[] => {
    if (!pending || pending.base !== snapshot.tasks || pending.column !== column) return list;
    const at = new Map(pending.ids.map((id, i) => [id, i]));
    return [...list].sort((a, b) => (at.get(a.id) ?? 0) - (at.get(b.id) ?? 0));
  };
  const handling = [...board.needsYou, ...board.blocked].filter((t) => handlingStep(snapshot, t)).sort(compareOpen);
  const scheduledOnly = handling.every(scheduledResume);
  const handled = new Set(handling.map((t) => t.id));
  const actionable = board.needsYou.filter((t) => !handled.has(t.id));
  const drafted = useDraftedTasks(actionable);
  const group = reservationGroup(snapshot, actionable, drafted);
  const reserve = useAction();
  const columns: Record<SortableColumn, Task[]> = {
    "needs-you": ordered("needs-you", group ? actionable.filter(t => !group.tasks.has(t)) : actionable),
    resume: group ? ordered("resume", [...group.tasks]) : [],
    handling: ordered("handling", handling),
    running: ordered("running", board.running),
    todo: ordered("todo", board.todo),
    blocked: ordered("blocked", board.blocked.filter((t) => !handled.has(t.id))),
  };

  const reviews = snapshot.tasks.filter(t => needsFileReview(t) && !needsDeliveryCheck(t) && !awaiting.has(t.id)).sort(compareOpen);
  const attentionCount = standalone.length + requests.length + delivery.length + actionable.length + reviews.length;
  const activeCount = snapshot.tasks.length - board.closed.length;
  const compact = activeCount <= 3 && requests.length + standalone.length <= 3;
  // 詳細を開いたまま完了欄へ移った一件は、残る要対応のすぐ下に置く。
  // 既に完了欄を開いていた場合は元の並びを守り、詳細を閉じても戻り先は残す。
  const selectedClosed = board.closed.find(t => t.id === (selectedId ?? last.closed));
  const nearby = selectedClosed?.status === "done" && selectedId != null && last.selected === selectedId &&
    (last.closed == null ? closedView !== "all" : last.nearby);
  if (last.selected !== selectedId || last.closed !== selectedClosed?.id)
    setLast({ selected: selectedId, closed: selectedClosed?.id, nearby });
  const preview = !closedView && compact;
  const showClosed = closedView === "all" || !!selectedClosed || (preview && !selectedId && board.closed.length > 0);
  // 「残り」を展開しても、今確認した行の上に別の完了を挿入しない。
  const completed = nearby ? [selectedClosed, ...board.closed.filter(t => t !== selectedClosed)] : board.closed;
  const first = completed.slice(0, preview ? 3 : 1);
  const closed = closedView === "all" ? completed :
    selectedClosed && !first.includes(selectedClosed) ? [...first.slice(0, -1), selectedClosed] : first;
  // 一覧から直接再開した時も、他の行へ移った利用者のフォーカスは奪わない。
  useLayoutEffect(() => {
    const origin = resuming.current;
    if (!origin) return;
    const current = snapshot.tasks.find(t => t.id === origin.id);
    if (current && providerPause(current)) return;
    resuming.current = null;
    if (selectedId || (document.activeElement !== document.body && document.activeElement !== origin.button)) return;
    const row = content.current?.querySelector<HTMLButtonElement>(`[data-ticket="${origin.id}"]`);
    row?.focus({preventScroll:true});
    if (row && !showFromTop(row)) row.scrollIntoView?.({block:"nearest"});
    if (content.current) showResumed(content.current, origin.ids, origin.from);
  }, [snapshot.tasks, selectedId]);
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

  const resumeFromList = async (ids: number[], button: HTMLButtonElement, request: () => Promise<void>) => {
    const attempt = { id: ids[0], ids, button, from:resumeOrigins(content.current, ids) };
    resuming.current = attempt;
    try {
      await request();
    } catch (error) {
      if (resuming.current === attempt) resuming.current = null;
      throw error;
    }
  };

  const sortable = (column: SortableColumn, selection?: Selection) => (
    <SortableContext items={columns[column].map((t) => t.id)} strategy={verticalListSortingStrategy}>
      {columns[column].map((t) => (
        <SortableNote
          selected={t.id === selectedId}
          resumeWindow={taskResumeWindow(snapshot.engine, t)}
          lateReset={lateResumeReset(snapshot, t)}
          selection={selection}
          resume={column === "needs-you" && !selectedId && providerPause(t) ? button =>
            resumeFromList([t.id], button, () =>
              client.messageTask(t.id, "続きから再開", t, t.brief?.reportedAt ?? t.needs)) : undefined}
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

  const reservations = group && <ResumeTogether tasks={columns.resume} resetAt={group.resetAt} pending={reserve.pending}
    onReserve={(selected, button) => {
      const items = selected.map(({id, updatedAt}) => ({taskId: id, updatedAt}));
      void reserve.run(() => resumeFromList(items.map(i => i.taskId), button, () =>
        client.scheduleResumesOnce(items, group.resetAt)));
    }}>
    {selection => sortable("resume", selection)}
  </ResumeTogether>;

  const done = !board.closed.length ? null : showClosed ? (
    <Column
      key="done"
      status="done"
      title="完了"
      count={board.closed.length}
      onToggle={selectedClosed && selectedId ? undefined : () => {
        setLast({});
        setClosedView("collapsed");
      }}
      expanded
    >
      {closed.map((t) => (
        <StickyNote selected={t.id === selectedId} key={t.id} task={t} review={reviewCompletion(t, checks)} onOpen={onOpenTask} />
      ))}
      {closed.length < board.closed.length && <button type="button" className="link-btn more-closed" onClick={() => setClosedView("all")}>
        残り{board.closed.length - closed.length}件を表示
      </button>}
    </Column>
  ) : (
    <section className="bcol bcol-collapsed" aria-label={`完了 ${board.closed.length}件`}>
      <button
        type="button"
        className="bcol-expand"
        aria-expanded={false}
        aria-label={`完了 ${board.closed.length}件を開く`}
        onClick={() => setClosedView("all")}
      >
        <StatusIcon status="done" size={14} />
        <span className="bcol-title">完了</span>
        <span className="bcol-count num">{board.closed.length}件</span>
        <ChevronRight className="bcol-chevron" width={14} height={14} aria-hidden="true" />
      </button>
    </section>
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
      <div className="board-content" ref={content} data-work={!!(snapshot.tasks.length || attentionCount) || undefined}
        onKeyDown={(e) => {
          moveAcrossBoard(e);
          if (e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey ||
              (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
          // 詳細を開くと縦一列になる。並べ替え・更新後も目の前の仕事の順を使う。
          const rows = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>(".bcol [data-ticket]"));
          const index = rows.findIndex(row => row === e.target);
          if (index < 0) return;
          const target = rows[index + (e.key === "ArrowDown" ? 1 : -1)];
          if (target) {
            e.preventDefault();
            target.focus();
          }
        }}
      >
        {reserve.error && <div className="board-error bcol-error" role="alert">
          一括予約はできませんでした。{reserve.error}{" "}
          <button type="button" className="link-btn" onClick={reserve.clearError}>閉じる</button>
        </div>}
        <StatusDigest boardActions={boardActions} visibleClosed={showClosed ? closed.map(t => t.id) : []} selectedId={selectedId} snapshot={snapshot} checks={checks} client={client} onOpenTask={onOpenTask} awaiting={awaiting}
          attentionCount={attentionCount} grouped={group?.tasks} reservations={reservations} attention={
          attentionCount > 0 && <div className="attention-list">
            {boardActions && <BoardReturn slot={boardActions} count={attentionCount} />}
            <Column status="needs_you" title="要対応" count={attentionCount}>
              {standalone.length > 0 && <div className="approval-standalone">
                <ApprovalQueue approvals={standalone} task={undefined} client={client} guard />
              </div>}
              {requests.map((a) => (
                <ApprovalCard count={a.taskId != null ? counts.get(a.taskId) : 1} selected={selectedId != null && a.taskId === selectedId} key={a.id} approval={a} task={a.taskId != null ? taskById.get(a.taskId) : undefined} client={client} onOpenTask={onOpenTask} />
              ))}
              {delivery.map(t => (
                <div key={t.id}>
                  <StickyNote task={t} onOpen={onOpenTask} selected={t.id === selectedId}
                    deliveryFirst review={reviewCompletion(t, checks)} autopilot={snapshot.settings.autopilot} />
                </div>
              ))}
              {sortable("needs-you")}
              {reviews.map(t => <StickyNote key={t.id} task={t} onOpen={onOpenTask} selected={t.id === selectedId} />)}
              {reservations}
            </Column>
          </div>
        }>
          {!snapshot.tasks.length && !attentionCount && <p className="board-empty">現在のチケットはありません。</p>}
          <div className="bcols">
            {nearby && done}
            {!!snapshot.tasks.length && !board.todo.length && <EmptyLane status="todo" title="新着" />}
            {!!snapshot.tasks.length && !board.running.length && !handling.length && <EmptyLane status="running" title="実行中" />}
            {!!snapshot.tasks.length && !board.closed.length && <EmptyLane status="done" title="完了" />}
            <Column status="blocked" title="ブロック" count={columns.blocked.length}>
              {sortable("blocked")}
            </Column>
            {(board.running.length > 0 || handling.length > 0) && <div className="bcol-stack">
              <Column status="running" scheduled={scheduledOnly} title={scheduledOnly ? "再開予定" : "Belph が対応中"} count={handling.length}>
                {sortable("handling")}
              </Column>
              <Column status="running" title="実行中" count={board.running.length}>
                {sortable("running")}
              </Column>
            </div>}
            <Column status="todo" title="新着" count={board.todo.length}>
              {sortable("todo")}
            </Column>
            {!nearby && done}
          </div>
        </StatusDigest>
      </div>
    </DndContext>
  );
}

interface SortableNoteProps {
  selection?: Selection;
  resumeWindow?: ResumeWindow;
  lateReset?: number;
  resume?: (button:HTMLButtonElement) => Promise<void>;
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
function SortableNote({ selection, selected, resume, resumeWindow, lateReset, task, column, autopilot, waitReason, awaitingApproval, onOpen, onStep }: SortableNoteProps) {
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
      {selection ? (
        <div className="resume-row">
          <label>
            <input type="checkbox" value={task.id} checked={selection.has(task)} disabled={selection.pending}
              aria-label={"#" + task.id + " " + task.title + " を予約に含める"}
              onChange={() => selection.toggle(task)} />
          </label>
          <button type="button" data-ticket={task.id} aria-current={selected || undefined}
            {...attributes} {...listeners} onKeyDown={onKeyDown} aria-roledescription="並べ替えできるタスク"
            aria-label={"#" + task.id + " " + task.title + " の詳細を開く"} onClick={() => onOpen(task.id)}>
            <span className="num">#{task.id}</span>
            <span>{task.title}</span>
            <ChevronRight size={14} aria-hidden="true" />
          </button>
        </div>
      ) : <BoardTicket
        resume={resume}
        resumeWindow={resumeWindow}
        lateReset={lateReset}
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
      />}
    </div>
  );
}

type TicketProps = React.ComponentProps<typeof StickyNote> & Pick<SortableNoteProps, "resume">;

function BoardTicket({resume, ...props}: TicketProps) {
  const t = props.task;
  // 未達・受領不明・返答・下書きは、内容を見てから再開する。
  if (!resume || t.interruptedOnce || t.canScheduleResume || props.resumeWindow != null || (t.latestDecision && !t.latestDecision.receivedAt) ||
      t.unreadReplies || t.awaitingReplies || t.missedInstructions?.length || t.uncertainInstructions?.length ||
      t.instructionQueue?.length || t.activeOperations?.length || t.activeRun != null || t.watch || t.brief?.choices.length)
    return <StickyNote {...props} />;
  return <PausedTicket {...props} resume={resume} />;
}

function PausedTicket({resume, ...props}: TicketProps & Required<Pick<SortableNoteProps,"resume">>) {
  const {draft, submit} = useReplyDraft(props.task);
  const {edit} = useInstructionEdit(props.task.id);
  const {run, error} = useAction();
  const review = useReviewDraft(props.task.id);
  if (edit || draft.text || review.state.drafts.length || draft.target || draft.quote) return <StickyNote {...props} />;
  return <div className="board-interruption">
    <StickyNote {...props} quickResume />
    <button type="button" className="btn btn-primary board-resume" disabled={draft.sending}
      aria-label={`続きから再開 · #${props.task.id}`} onClick={e => {
        const button = e.currentTarget;
        void submit(() => run(() => resume(button)), true);
      }}>{draft.sending ? "再開中…" : "続きから再開"}</button>
    {error && <p className="inline-error" role="alert">{error}</p>}
  </div>;
}

// 空の工程も位置を保つ。詳細の隣の切り替え欄と通知の絞り込みには出さない。
function EmptyLane({status,title}: {status: TaskStatus; title: string}) {
  return <div className={`lane-empty bcol-${status}`}>
    <h2 className="bcol-head"><StatusIcon status={status} size={14} />
      <span className="bcol-title">{title}</span><span className="bcol-count num">0</span>
    </h2>
  </div>;
}

interface ColumnProps {
  scheduled?: boolean;
  status: TaskStatus;
  title: string;
  count: number;
  children: ReactNode;
  /** 完了列だけ: 見出しで開閉する */
  onToggle?(): void;
  expanded?: boolean;
}

function Column({ status, scheduled, title, count, children, onToggle, expanded }: ColumnProps) {
  if (!count) return null;
  const heading = (
    <>
      {scheduled ? <Clock3 size={14} aria-hidden="true" /> : <StatusIcon status={status} size={14} />}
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
        <h2 className="bcol-head" tabIndex={status === "needs_you" ? -1 : undefined}>{heading}</h2>
      )}
      <div className="bcol-body">{children}</div>
    </section>
  );
}

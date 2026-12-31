import type { ReactNode } from "react";
import { useReservationDraft } from "./ReplyDrafts";
import { Clock3 } from "lucide-react";
import type { Snapshot, Task } from "../api/types";
import { resumeWindow } from "../lib/rateLimit";
import { formatTime, providerPause } from "./board";

export function reservationGroup(s: Snapshot, actionable: Task[], drafted: Set<number>, now = Date.now()) {
  const resetAt = resumeWindow(s.engine);
  if (s.settings.autopilot || !s.settings.onboardingDone || typeof resetAt !== "number" || resetAt * 1000 <= now) return;
  const sessions = new Map<string, number>();
  for (const t of s.tasks) {
    if (t.sessionId) sessions.set(t.sessionId, (sessions.get(t.sessionId) ?? 0) + 1);
  }
  const tasks = new Set(actionable.filter(t => t.canScheduleResumesOnce && t.canScheduleResume &&
    t.sessionId && sessions.get(t.sessionId) === 1 && !drafted.has(t.id) &&
    !t.interruptedOnce && !t.resumeOnceAt && !t.unreadReplies && !t.awaitingReplies &&
    !t.instructionQueue?.length && !t.activeOperations?.length && !t.missedInstructions?.length &&
    !t.uncertainInstructions?.length && t.activeRun == null && !t.watch &&
    (!t.latestDecision || t.latestDecision.receivedAt) && providerPause(t)));
  if (tasks.size >= 2) return { tasks, resetAt };
}

export interface Selection {
  pending: boolean;
  has(task: Task): boolean;
  toggle(task: Task): void;
}

interface Props {
  tasks: Task[];
  resetAt: number;
  pending: boolean;
  onReserve(tasks: Task[], button: HTMLButtonElement): void;
  children(selection: Selection): ReactNode;
}

export default function ResumeTogether({ tasks, resetAt, pending, onReserve, children }: Props) {
  // 一覧を見ている間に追加・更新された仕事や、変更された時刻に選択を引き継がない。
  const version = (t: Task) => [resetAt, t.id, t.updatedAt].join("/");
  const [selected, setSelected] = useReservationDraft(tasks.map(version));
  const has = (t: Task) => selected.has(version(t));
  const picked = tasks.filter(has);
  const toggle = (task: Task) => {
    const next = new Set(picked.map(version));
    if (has(task)) next.delete(version(task));
    else next.add(version(task));
    setSelected(next);
  };
  const time = new Date(resetAt * 1000).toISOString();
  return (
    <section className="resume-together" aria-label="利用枠の更新待ち">
      <div className="resume-timing">
        <Clock3 size={15} aria-hidden="true" />
        <span>利用枠の更新待ち</span>
        <time className="num" dateTime={time}>
          {formatTime(time)} 以降に再開可能
        </time>
      </div>
      <div className="resume-choices">{children({ has, toggle, pending })}</div>
      <div className="resume-submit">
        <button type="button" className="btn btn-primary" disabled={pending || !picked.length}
          onClick={e => onReserve(picked, e.currentTarget)}>
          {pending ? "予約中…" : !picked.length ? "仕事を選択" :
            picked.length === 1 ? "1件を1回だけ予約" : picked.length + "件を1回ずつ予約"}
        </button>
      </div>
    </section>
  );
}

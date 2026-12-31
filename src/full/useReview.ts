import { useState } from "react";
import type { DiffSubmission, Task, TaskEvent } from "../api/types";
import { useReviewDraft } from "./ReplyDrafts";
import { duplicateQuestion } from "./question";
import { attached, recipient, reviewMessage, type Note, type Submitted, type Target } from "./reviewNotes";
import type { TaskDiffView } from "./useTaskDiff";

export interface ReviewProps {
  task: Task;
  changes: TaskDiffView;
  events: TaskEvent[];
  canAsk: boolean;
  send(text: string, review: DiffSubmission): Promise<void>;
}

export type Review = ReturnType<typeof useReview>;

export function useReview({ task, changes, events, canAsk, send }: ReviewProps) {
  const { state, change, submit } = useReviewDraft(task.id);
  const { drafts, submitted, sending } = state;
  const [editor, setEditor] = useState<{ target: Target; button: HTMLButtonElement }>();
  const [requested, setMoving] = useState<Note>();
  const { diff, loading } = changes;
  const scope = recipient(task, diff);
  const orphan = drafts.filter(n => n.scope !== scope || !attached(n, diff));
  const moving = requested && orphan.includes(requested) ? requested : undefined;
  const previous = submitted.filter(n => !attached(n, diff));
  const message = reviewMessage(drafts);
  const extra = Array.from(message).length - 4000;
  const issue = extra > 0 ? `行の位置を含めて${extra}文字超過しています。`
    : duplicateQuestion(task, events, message, undefined, true);
  const disabled = !canAsk || loading || !!sending || !scope;
  const ready = !disabled && !issue && drafts.length > 0 && !orphan.length;

  function leave(restore = false) {
    setMoving(undefined);
    setEditor(undefined);
    if (restore) editor?.button.focus();
  }
  function edit(target: Target, button: HTMLButtonElement, draft?: Note) {
    if (disabled) return;
    if (moving) {
      if (draft) return;
      change({ drafts: drafts.map(n => n === moving ? { ...target, body: n.body } : n), error: undefined });
      setMoving(undefined);
    }
    setEditor({ target, button });
  }
  function write(target: Target, body: string, draft?: Note) {
    if (sending || target.scope !== scope) return;
    const next = { ...target, body };
    change({
      drafts: !body.trim() ? drafts.filter(n => n !== draft)
        : draft ? drafts.map(n => n === draft ? next : n) : [...drafts, next],
      error: undefined,
    });
  }
  function remove(note: Note) {
    if (sending) return;
    change({ drafts: drafts.filter(n => n !== note), error: undefined });
    leave(true);
  }
  function resolve(note: Submitted) {
    if (!sending) change({ submitted: submitted.filter(n => n !== note) });
  }
  function deliver() {
    const version = diff?.reviewVersion;
    if (!ready || !version) return;
    const afterId = events.reduce((id, e) => Math.max(id, e.id), 0);
    leave();
    void submit(async () => {
      try {
        await send(message, { version, lines: drafts.map(n => n.anchor) });
      } catch (error) {
        changes.refresh();
        throw error;
      }
      return { drafts: [], submitted: [...submitted, ...drafts.map(n => ({ ...n, message, afterId }))] };
    });
  }
  return {
    state, change, disabled, scope, editor, edit, leave, write, remove, resolve, deliver, ready, events,
    issue: issue || state.error, orphan, previous, moving,
    move(note: Note) { setEditor(undefined); setMoving(note); },
  };
}

import { createContext, useContext, useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import type { ReviewState } from "./reviewNotes";
import { errorText } from "./board";
import type { Approval, Task, TaskEvent, TaskWorkspace, WorkerStep } from "../api/types";

interface Draft {
  scope: string;
  text: string;
  restoredFrom?: number;
  workspace?: TaskWorkspace;
  guide?: string;
  target: (WorkerStep & { index: number }) | null;
  targetScope?: string;
  quote?: Pick<TaskEvent, "id" | "text" | "at"> & { excerpt?: string };
  sending: boolean;
}

// 進捗や最終更新時刻だけが変わった場合は同じ宛先。別セッション・別の質問への送信は再確認する。
function replyScope(task: Task) {
  return JSON.stringify([
    task.status, task.executor, task.sessionId, task.activeRun,
    task.status === "needs_you" ? [task.brief?.reportedAt, task.needs] : null,
    task.status === "blocked" ? task.blocker : null,
  ]);
}

function draftInScope(saved: Draft | undefined, scope: string) {
  // 旧実行の宛先だけが残ると、空の再開指示が古い下書きとして差し止められる。
  if (!saved || (!saved.sending && saved.scope !== scope && !saved.text.trim())) return undefined;
  if (saved.targetScope && saved.targetScope !== scope) {
    return { ...saved, workspace: undefined, target: null, quote: undefined, targetScope: undefined };
  }
  return saved;
}

// 終了した実行への宛先は引き継がない。本人が範囲を選んだ場合だけ参考文を添える。
function consultationText({ text, quote }: Draft) {
  if (!quote?.excerpt) return text;
  const excerpt = quote.excerpt.split(/\r\n?|\n/).map(line => "> " + line).join("\n");
  return `${text}\n\n実行役の返答 ${quote.id} からの引用\n${excerpt}`;
}

interface InstructionEdit {
  id: number;
  kind: string;
  revision: number;
  original: string;
  quote?: ReturnType<typeof instructionParts>["quote"];
  text: string;
  guide?: string;
  saving: boolean;
}

// 一覧と詳細が同時に開いていても、入力中のチケットだけを更新する。
interface ApprovalDraft {
  rejecting: boolean;
  reason: string;
  pending: boolean;
  error?: string;
}

class Drafts {
  private reservations?: ReadonlySet<string>;
  getReservations = () => this.reservations;
  saveReservations = (next: ReadonlySet<string>) => {
    this.reservations = next;
    this.listeners.forEach(notify => notify());
  };
  private decisions = new Map<string, ApprovalDraft>();
  decision = (id: string) => this.decisions.get(id);
  putDecision(id: string, value: ApprovalDraft) {
    this.decisions.set(id, value);
    this.listeners.forEach(notify => notify());
  }
  pruneDecisions(approvals: Approval[]) {
    if (!this.decisions.size) return;
    const pending = new Set(approvals.filter(a => a.status === "pending").map(a => a.id));
    for (const id of this.decisions.keys()) if (!pending.has(id)) this.decisions.delete(id);
  }

  private edits = new Map<number, InstructionEdit>();
  getEdit = (id: number) => this.edits.get(id);
  putEdit(id: number, edit?: InstructionEdit) {
    if (edit) this.edits.set(id, edit);
    else this.edits.delete(id);
    this.listeners.forEach(notify => notify());
  }
  private reviews = new Map<number, ReviewState>();
  review = (id: number) => this.reviews.get(id);
  updateReview(id: number, patch: Partial<ReviewState>) {
    this.reviews.set(id, { ...emptyReview, ...this.review(id), ...patch });
    this.listeners.forEach(notify => notify());
  }
  private entries = new Map<number, Draft>();
  // 相談欄へ移せる文面だけを残し、次の実行には引き継がない。
  private finished = new Map<number, string>();
  private closing = new Set<number>();
  finishedText = (id: number) => this.finished.get(id);
  clearFinished(id: number) {
    if (this.finished.delete(id)) this.listeners.forEach(notify => notify());
  }
  private listeners = new Set<() => void>();
  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    return () => { this.listeners.delete(notify); };
  };
  get = (id: number) => this.entries.get(id);

  put(id: number, draft?: Draft) {
    if (this.closing.delete(id)) {
      // 送信中の完了通知では、失敗が確定したときだけ下書きを戻す。
      if (draft?.text.trim()) this.finished.set(id, consultationText(draft));
      this.entries.delete(id);
    } else if (draft && (draft.text || draft.target || draft.quote || draft.workspace || draft.sending)) this.entries.set(id, draft);
    else this.entries.delete(id);
    this.listeners.forEach((notify) => notify());
  }

  prune(tasks: Task[]) {
    if (!this.entries.size && !this.edits.size && !this.finished.size && !this.reviews.size) return;
    const visible = new Set(tasks.map(t => t.id));
    for (const id of this.reviews.keys()) if (!visible.has(id)) this.reviews.delete(id);
    for (const id of this.edits.keys()) if (!visible.has(id)) this.putEdit(id);
    const active = new Map(tasks.filter(t => t.status !== "done" && t.status !== "dropped").map(t => [t.id, t]));
    for (const id of this.finished.keys()) if (!visible.has(id) || active.has(id)) this.clearFinished(id);
    for (const [id, saved] of this.entries) {
      const task = active.get(id);
      if (!visible.has(id) || (task && this.closing.has(id))) this.put(id);
      else if (!task) {
        this.closing.add(id);
        if (!saved.sending) this.put(id, saved);
      } else if (!saved.sending) {
        // 再開で同じセッション・状態に戻っても、古い引用や工程指定を復活させない。
        const next = draftInScope(saved, replyScope(task));
        if (next !== saved) this.put(id, next);
      }
    }
  }
}

const Context = createContext<Drafts | null>(null);

export function ReplyDrafts({ tasks, approvals, children }: { tasks: Task[]; approvals: Approval[]; children: ReactNode }) {
  const [store] = useState(() => new Drafts());
  useEffect(() => store.pruneDecisions(approvals), [store, approvals]);
  useEffect(() => store.prune(tasks), [store, tasks]);
  return <Context.Provider value={store}>{children}</Context.Provider>;
}

/** 更新一覧・別タブ・詳細の往復で外した候補が選ばれ直すのを防ぐ。 */
export function useReservationDraft(versions: string[]) {
  const store = useContext(Context)!;
  const saved = useSyncExternalStore(store.subscribe, store.getReservations);
  const [initial] = useState(() => new Set(versions));
  useEffect(() => {
    if (!store.getReservations()) store.saveReservations(initial);
  }, [store, initial]);
  return [saved ?? initial, store.saveReservations] as const;
}

/** 開いていない仕事にも下書きが残る。本文がある間はまとめて再開しない。 */
export function useDraftedTasks(tasks: Task[]) {
  const store = useContext(Context)!;
  const ids = useSyncExternalStore(store.subscribe, () =>
    tasks.filter(t => store.get(t.id) || store.getEdit(t.id) || store.review(t.id)?.drafts.length).map(t => t.id).join(","));
  return new Set(ids ? ids.split(",").map(Number) : []);
}

const emptyReview: ReviewState = { drafts: [], submitted: [] };

// 通常の指示と行コメントの送り先・下書き・送信中のロックを分ける。
export function useReviewDraft(id: number) {
  const store = useContext(Context)!;
  const saved = useSyncExternalStore(store.subscribe, () => store.review(id));
  const state = saved ?? emptyReview;
  const change = (patch: Partial<ReviewState>) => store.updateReview(id, patch);
  const submit = async (send: () => Promise<Partial<ReviewState>>) => {
    if (state.sending || !state.drafts.length || saved !== store.review(id)) return;
    change({ sending: true, error: undefined });
    try {
      const result = await send();
      if (store.review(id)?.sending) change({ ...result, sending: false });
    } catch (e) {
      if (store.review(id)?.sending) change({ sending: false, error: errorText(e) });
    }
  };
  return { state, change, submit };
}

export function useApprovalDraft(id: string) {
  const store = useContext(Context)!;
  const saved = useSyncExternalStore(store.subscribe, () => store.decision(id));
  const draft: ApprovalDraft = saved ?? { rejecting: false, reason: "", pending: false };
  const change = (patch: Partial<ApprovalDraft>) => {
    if (!store.decision(id)?.pending) store.putDecision(id, { ...draft, ...patch });
  };
  async function run(send: () => Promise<unknown>) {
    if (store.decision(id)?.pending) return;
    const sending = { ...draft, pending: true, error: undefined };
    store.putDecision(id, sending);
    try {
      // 承認一覧から消えるまでは、画面を切り替えても再送できないようにする。
      await send();
    } catch (e) {
      if (store.decision(id) === sending) store.putDecision(id, { ...draft, error: errorText(e) });
    }
  }
  return { ...draft, change, run };
}

export function useInstructionEdit(taskId: number) {
  const store = useContext(Context)!;
  const edit = useSyncExternalStore(store.subscribe, () => store.getEdit(taskId));
  const change = (next?: InstructionEdit) => store.putEdit(taskId, next);
  async function save(apply: (edit: InstructionEdit) => Promise<boolean>) {
    if (!edit || edit.saving || store.getEdit(taskId) !== edit) return;
    const pending = { ...edit, saving: true };
    change(pending);
    let ok = false;
    try {
      ok = await apply(edit);
    } finally {
      if (store.getEdit(taskId) === pending) change(ok ? undefined : edit);
    }
  }
  return { edit, change, save };
}

// 手順の指定は「工程名 → 手順名 → 質問」の順で実行役に渡す。
const stepHeader = /^「[^\n]*」について\n/;
export function withoutGuide(text: string, name?: string | null) {
  if (!name) return text;
  const step = text.match(stepHeader)?.[0] ?? "";
  const lead = step + `pstack の ${name} を参照して、`;
  return text.startsWith(lead) ? step + text.slice(lead.length) : text;
}

export function withGuide(text: string, name?: string) {
  if (!name) return text;
  const step = text.match(stepHeader)?.[0] ?? "";
  return step + `pstack の ${name} を参照して、` + text.slice(step.length);
}

// 実行役には通常の文章として渡す。送信待ちの編集では、質問と引用を別々に保つ。
export function instructionParts(event: TaskEvent) {
  const text = withoutGuide(event.text, event.requestedGuide);
  const match = text.match(/\n返信先 · 実行役 ((?:\d{1,2}\/\d{1,2} )?\d\d:\d\d)（返答 \d+）「([^\n]+)」$/u);
  return {
    text: match ? text.slice(0, match.index) : text,
    quote: match ? { label: match[1], text: match[2], source: match[0] } : undefined,
    guide: text === event.text ? undefined : event.requestedGuide,
  };
}

export function useFinishedDraft(id: number) {
  const store = useContext(Context)!;
  const text = useSyncExternalStore(store.subscribe, () => store.finishedText(id));
  return { text, clear: () => store.clearFinished(id) };
}

export function useReplyDraft(task: Task) {
  const store = useContext(Context)!;
  const id = task.id;
  const scope = replyScope(task);
  const stored = useSyncExternalStore(store.subscribe, () => store.get(id));
  const saved = draftInScope(stored, scope);
  const stale = !!saved?.text && saved.scope !== scope;
  const draft: Draft = saved ?? { scope, text: "", target: null, sending: false };
  const setText = (text: string, selected?: string, options?: { carry?: boolean; restoredFrom?: number }) => {
    // 送信待ちからの復元時は工程名を保ち、手順名は本文と別に編集する。
    if (selected) text = withoutGuide(text, selected);
    const guide = selected ?? draft.guide;
    store.put(id, { ...draft, scope: stale && text && !options?.carry ? draft.scope : scope, text,
      restoredFrom: text.trim() ? options?.restoredFrom ?? draft.restoredFrom : undefined,
      guide: text && guide && task.status === "running" && task.pstackActive ? guide : undefined });
  };
  const setQuote = (event?: TaskEvent, excerpt?: string) => {
    const quote = event && { id: event.id, at: event.at, text: event.text, excerpt };
    store.put(id, { ...draft, quote, targetScope: scope });
  };
  const releaseSource = (eventId: number) => {
    const current = store.get(id);
    if (current?.restoredFrom === eventId && !current.sending)
      store.put(id, { ...current, restoredFrom: undefined });
  };
  const carryOver = () => setText(draft.text, undefined, { carry:true });
  const setWorkspace = (workspace?: TaskWorkspace) => store.put(id, { ...draft, workspace, targetScope: scope });
  const setTarget = (target: Draft["target"]) => store.put(id, { ...draft, target, targetScope: scope });

  async function submit(send: () => Promise<boolean>, allowEmpty = false) {
    if ((!saved && !allowEmpty) || draft.scope !== scope || draft.sending || store.get(id) !== stored) return;
    const pending = { ...draft, sending: true };
    store.put(id, pending);
    let ok = false;
    try {
      ok = await send();
    } finally {
      if (store.get(id) === pending) store.put(id, ok ? undefined : saved);
    }
  }
  return { draft, setText, setTarget, setQuote, setWorkspace, submit, stale, carryOver, releaseSource };
}

import { createContext, useContext, useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import type { ReviewLine } from "./diff";
import { errorText } from "./board";
import type { Approval, Task, WorkerStep } from "../api/types";

interface Draft {
  scope: string;
  text: string;
  guide?: string;
  target: (WorkerStep & { index: number }) | null;
  targetScope?: string;
  line?: ReviewLine;
  sending: boolean;
}

interface InstructionEdit {
  id: number;
  kind: string;
  revision: number;
  original: string;
  text: string;
  guide?: string;
  saving: boolean;
}

// 一覧と詳細が同時に開いていても、入力中のチケットだけを更新する。
interface ApprovalDraft {
  rejecting: boolean;
  reason: string;
  repeat: boolean;
  pending: boolean;
  error?: string;
}

class Drafts {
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
  private entries = new Map<number, Draft>();
  private listeners = new Set<() => void>();
  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    return () => { this.listeners.delete(notify); };
  };
  get = (id: number) => this.entries.get(id);

  put(id: number, draft?: Draft) {
    if (draft && (draft.text || draft.target || draft.line || draft.sending)) this.entries.set(id, draft);
    else this.entries.delete(id);
    this.listeners.forEach((notify) => notify());
  }

  prune(tasks: Task[]) {
    if (!this.entries.size && !this.edits.size) return;
    const visible = new Set(tasks.map(t => t.id));
    for (const id of this.edits.keys()) if (!visible.has(id)) this.putEdit(id);
    const active = new Set(tasks.filter(t => t.status !== "done" && t.status !== "dropped").map(t => t.id));
    for (const id of this.entries.keys()) if (!active.has(id)) this.put(id);
  }
}

const Context = createContext<Drafts | null>(null);

export function ReplyDrafts({ tasks, approvals, children }: { tasks: Task[]; approvals: Approval[]; children: ReactNode }) {
  const [store] = useState(() => new Drafts());
  useEffect(() => store.pruneDecisions(approvals), [store, approvals]);
  useEffect(() => store.prune(tasks), [store, tasks]);
  return <Context.Provider value={store}>{children}</Context.Provider>;
}

export function useApprovalDraft(id: string) {
  const store = useContext(Context)!;
  const saved = useSyncExternalStore(store.subscribe, () => store.decision(id));
  const draft: ApprovalDraft = saved ?? { rejecting: false, reason: "", repeat: false, pending: false };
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

export function useReplyDraft(task: Task) {
  const store = useContext(Context)!;
  const id = task.id;
  // 進捗や最終更新時刻だけが変わった場合は同じ宛先。別セッション・別の質問への送信は再確認する。
  const scope = JSON.stringify([
    task.status, task.executor, task.sessionId, task.activeRun,
    task.status === "needs_you" ? [task.brief?.reportedAt, task.needs] : null,
    task.status === "blocked" ? task.blocker : null,
  ]);
  const saved = useSyncExternalStore(store.subscribe, () => store.get(id));
  const stale = !!saved?.text && saved.scope !== scope;
  // 同名の工程でも、新しい実行で選び直すまでは指示先にしない。
  const draft: Draft = (saved?.target || saved?.line) && saved.targetScope !== scope
    ? { ...saved, target: null, line: undefined }
    : saved ?? { scope, text: "", target: null, sending: false };
  const setText = (text: string, selected?: string, carry = false) => {
    const guide = selected ?? draft.guide;
    // 工程別の未送信メッセージでは先頭の工程名を除いて手順指定を確認する。
    const body = text.replace(/^「[^\n]*」について\n/, "");
    const keepsGuide = guide && body.startsWith(`pstack の ${guide} を参照して、`);
    // 質問が切り替わった直後の入力や IME の確定は、下書きの引き継ぎに含めない。
    store.put(id, { ...draft, scope: stale && text && !carry ? draft.scope : scope, text,
      guide: task.status === "running" && task.pstackActive && guide && keepsGuide ? guide : undefined });
  };
  const carryOver = () => setText(draft.text, undefined, true);
  const setLine = (line?: ReviewLine) => store.put(id, { ...draft, line, targetScope: scope });
  const setTarget = (target: Draft["target"]) => store.put(id, { ...draft, target, targetScope: scope });

  async function submit(send: () => Promise<boolean>) {
    if (!saved || saved.scope !== scope || saved.sending || store.get(id) !== saved) return;
    const pending = { ...saved, sending: true };
    store.put(id, pending);
    let ok = false;
    try {
      ok = await send();
    } finally {
      if (store.get(id) === pending) store.put(id, ok ? undefined : saved);
    }
  }
  return { draft, setText, setTarget, setLine, submit, stale, carryOver };
}

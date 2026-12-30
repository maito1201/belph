// ミニ表示（画面端に常駐する吹き出し）。今何が進んでいて、人の出番があるかを一目で分かるようにする。
// 吹き出しの中身は優先順に1つだけ: 承認待ち > 直近の知らせ > 要対応 > 全体の一言。

import { useEffect, useRef, useState, type ComponentType, type MouseEvent, type SVGProps } from "react";
import { Ban, CircleAlert, CircleCheck, CirclePlus, Info, ShieldAlert, TriangleAlert } from "lucide-react";
import type { BelphClient } from "../api/client";
import type { Approval, Snapshot, Task, Toast, ToastKind } from "../api/types";
import BelphMark from "../components/BelphMark";
import { APPROVAL_ARM_MS, approvalDetail } from "../lib/approval";
import { handlingStep, computeOverview, type Overview } from "../lib/overview";
import { useBelph } from "../state/useBelph";
import "./mini.css";

/** 知らせを出しておく時間 */
export const TOAST_MS = 8000;
/** ウィンドウの大きさ合わせを待つ時間（連続した変化をまとめる） */
export const RESIZE_DEBOUNCE_MS = 100;

const TOAST_ICONS: Record<ToastKind, { icon: ComponentType<SVGProps<SVGSVGElement>>; tone: string }> = {
  done: { icon: CircleCheck, tone: "done" },
  found: { icon: CirclePlus, tone: "info" },
  needs_you: { icon: CircleAlert, tone: "needs" },
  blocked: { icon: Ban, tone: "blocked" },
  error: { icon: TriangleAlert, tone: "blocked" },
  info: { icon: Info, tone: "muted" },
};

const REQUESTER_LABELS: Record<string, string> = {
  secretary: "アシスタントから",
  collector: "タスク収集から",
  worker: "実行中のタスクから",
};

type KeyedToast = Toast & { key: number };

type Bubble =
  | { kind: "loading" }
  | {
      kind: "approval";
      approval: Approval;
      task: Task | undefined;
      rest: number;
    }
  | { kind: "toast"; toast: KeyedToast }
  | { kind: "needs"; task: Task; count: number; overview: Overview }
  | { kind: "headline"; overview: Overview };

export default function MiniApp({ client }: { client: BelphClient }) {
  const { snapshot, toasts, dismissToast } = useBelph(client);
  useExpiringToasts(toasts, dismissToast);
  const rootRef = useFitWindow(client);

  const overview = snapshot ? computeOverview(snapshot) : null;
  const bubble = pickBubble(snapshot, overview, toasts);
  const openBoard = () => {
    client.setMode("full").catch((e) => console.error("setMode failed", e));
  };
  const enter = bubble.kind === "approval" || bubble.kind === "toast";
  // 承認・知らせが入れ替わるたびに作り直して、出現の動きをやり直す
  const bubbleKey =
    bubble.kind === "approval" ? `a:${bubble.approval.id}` : bubble.kind === "toast" ? `t:${bubble.toast.key}` : "calm";

  return (
    <div className="mini-root" ref={rootRef}>
      <div
        key={bubbleKey}
        className={`mini-bubble mini-bubble--${bubble.kind}${enter ? " mini-bubble--enter" : ""}`}
        onClick={openBoard}
      >
        <BubbleBody bubble={bubble} client={client} />
      </div>
      <div className="mini-mascot">
        <div className="mini-grip" data-tauri-drag-region title="ドラッグで移動" />
        <button type="button" className="mini-mark" onClick={openBoard} title="ボードを開く" aria-label="ボードを開く">
          <BelphMark mood={overview?.mood ?? "sleeping"} size={22} />
        </button>
      </div>
    </div>
  );
}

function pickBubble(snapshot: Snapshot | null, overview: Overview | null, toasts: KeyedToast[]): Bubble {
  if (!snapshot || !overview) return { kind: "loading" };
  const pending = snapshot.approvals
    .filter((a) => a.status === "pending")
    .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt));
  if (pending.length > 0) {
    const approval = pending[0];
    const task = snapshot.tasks.find((t) => t.id === approval.taskId);
    return { kind: "approval", approval, task, rest: pending.length - 1 };
  }
  const latest = [...toasts].reverse().find((toast) => {
    if (toast.taskId == null || (toast.kind !== "needs_you" && toast.kind !== "blocked")) return true;
    const t = snapshot.tasks.find((task) => task.id === toast.taskId);
    return !t || (t.status === toast.kind && !handlingStep(snapshot, t));
  });
  if (latest) return { kind: "toast", toast: latest };
  const needs = snapshot.tasks
    .filter((t) => t.status === "needs_you" && !handlingStep(snapshot, t))
    .sort((a, b) => b.priority - a.priority || Date.parse(a.updatedAt) - Date.parse(b.updatedAt));
  if (needs.length > 0) return { kind: "needs", task: needs[0], count: needs.length, overview };
  return { kind: "headline", overview };
}

function BubbleBody({ bubble, client }: { bubble: Bubble; client: BelphClient }) {
  switch (bubble.kind) {
    case "loading":
      return <p className="mini-line mini-line--muted">読み込み中</p>;
    case "approval":
      return <ApprovalCard {...bubble} client={client} />;
    case "toast": {
      const { icon: Icon, tone } = TOAST_ICONS[bubble.toast.kind];
      return (
        <p className="mini-line" role="status">
          <Icon className={`mini-icon mini-icon--${tone}`} width={14} height={14} aria-hidden />
          <span className="mini-text">{withoutLeadingEmoji(bubble.toast.text)}</span>
        </p>
      );
    }
    case "needs": {
      const { task, count, overview } = bubble;
      return (
        <>
          <p className="mini-line">
            <CircleAlert className="mini-icon mini-icon--needs" width={14} height={14} aria-hidden />
            <span className="mini-text">
              <span className="mini-id num">#{task.id}</span> {task.needs || task.title}
              {count > 1 && <span className="mini-more num">他 {count - 1}件</span>}
            </span>
          </p>
          <Stats overview={overview} />
        </>
      );
    }
    case "headline":
      return (
        <>
          <p className="mini-line">{bubble.overview.headline}</p>
          <Stats overview={bubble.overview} />
        </>
      );
  }
}

function ApprovalCard({
  approval,
  task,
  rest,
  client,
}: {
  approval: Approval;
  task: Task | undefined;
  rest: number;
  client: BelphClient;
}) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  // 吹き出しが承認カードに差し替わった瞬間のクリックで、読まずに許可しないよう少し待ってから受け付ける
  const [reason, setReason] = useState<string | null>(null);
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    const t = setTimeout(() => setArmed(true), APPROVAL_ARM_MS);
    return () => clearTimeout(t);
  }, []);
  const decide = (allow: boolean) => (e: MouseEvent) => {
    e.stopPropagation();
    setBusy(true);
    setFailed(false);
    client
      .decideApproval(approval.id, allow, allow ? undefined : reason?.trim() || undefined)
      .catch((err) => {
        console.error("decideApproval failed", err);
        setFailed(true);
      })
      .finally(() => setBusy(false));
  };
  const target = task
    ? `#${task.id} ${task.title}`
    : approval.taskId !== null
      ? `#${approval.taskId}`
      : (REQUESTER_LABELS[approval.requester] ?? approval.requester);

  return (
    <div className="mini-approval">
      <div className="mini-approval__head">
        <ShieldAlert className="mini-icon mini-icon--needs" width={14} height={14} aria-hidden />
        <span className="mini-approval__label">承認待ち</span>
        {rest > 0 && <span className="mini-more num">他 {rest}件</span>}
      </div>
      <code className="mini-approval__summary" title={approval.summary}>
        {approval.summary}
      </code>
      <p className="mini-approval__target">{target}</p>
      <details className="mini-approval__detail" onClick={(e) => e.stopPropagation()}>
        <summary>全文</summary>
        <pre>{approvalDetail(approval)}</pre>
      </details>
      {reason !== null ? (
        <div className="mini-approval__actions" onClick={(e) => e.stopPropagation()}>
          <input className="mini-approval__reason" autoFocus disabled={busy} aria-label="却下の理由や代替手順"
            placeholder="代わりの進め方" value={reason} onChange={(e) => setReason(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Escape" && !e.nativeEvent.isComposing && !busy) setReason(null); }} />
          <button type="button" className="btn btn-ghost btn-s" disabled={busy} onClick={() => setReason(null)}>戻る</button>
          <button type="button" className="btn btn-danger btn-s" disabled={busy || !armed || !reason.trim()} onClick={decide(false)}>却下する</button>
        </div>
      ) : (
        <div className="mini-approval__actions">
          {task?.executor === "background" && <button type="button" className="btn btn-ghost btn-s" disabled={busy || !armed}
            onClick={(e) => { e.stopPropagation(); setReason(""); }}>理由を添える</button>}
          <button type="button" className="btn btn-ghost btn-s" disabled={busy || !armed} onClick={decide(false)}>
            却下
          </button>
          <button type="button" className="btn btn-primary btn-s" disabled={busy || !armed} onClick={decide(true)}>
            許可
          </button>
        </div>
      )}
      {failed && <p className="inline-error mini-error">承認の送信に失敗しました</p>}
    </div>
  );
}

/** バックエンドの知らせは先頭に絵文字が付いていることがある。種類のアイコンと二重にしない */
export function withoutLeadingEmoji(text: string): string {
  return text.replace(/^\p{Extended_Pictographic}\uFE0F?\s*/u, "");
}

function Stats({ overview }: { overview: Overview }) {
  const items: [string, number, string][] = [
    ["実行中", overview.running, "st-running"],
    ["対応中", overview.handling, "st-running"],
    ["新着", overview.todo, "st-todo"],
    ["ブロック", overview.blocked, "st-blocked"],
    ["本日完了", overview.doneToday, "st-done"],
  ];
  const shown = items.filter(([, n]) => n > 0);
  if (shown.length === 0) return null;
  return (
    <p className="mini-stats">
      {shown.map(([label, n, tone]) => (
        <span key={label} className="mini-stat">
          <span className={`dot ${tone}`} aria-hidden />
          <span className="num">{`${label} ${n}`}</span>
        </span>
      ))}
    </p>
  );
}

/** 知らせは届いてから TOAST_MS で消す（表示されていなくても時間で消える） */
function useExpiringToasts(toasts: KeyedToast[], dismiss: (key: number) => void) {
  const dismissRef = useRef(dismiss);
  const timers = useRef(new Map<number, ReturnType<typeof setTimeout>>());
  useEffect(() => {
    dismissRef.current = dismiss;
  });
  useEffect(() => {
    const map = timers.current;
    for (const t of toasts) {
      if (map.has(t.key)) continue;
      map.set(
        t.key,
        setTimeout(() => {
          map.delete(t.key);
          dismissRef.current(t.key);
        }, TOAST_MS),
      );
    }
  }, [toasts]);
  useEffect(() => {
    const map = timers.current;
    return () => {
      map.forEach(clearTimeout);
      map.clear();
    };
  }, []);
}

/** 中身の大きさにウィンドウを合わせる（透明な余白がクリックを奪わないように） */
function useFitWindow(client: BelphClient) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let last = "";
    const send = () => {
      const rect = el.getBoundingClientRect();
      const width = Math.ceil(rect.width);
      const height = Math.ceil(rect.height);
      if (width === 0 || height === 0) return;
      const size = `${width}x${height}`;
      if (size === last) return;
      last = size;
      client.resizeMini(width, height).catch((e) => {
        last = "";
        console.error("resizeMini failed", e);
      });
    };
    const observer = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(send, RESIZE_DEBOUNCE_MS);
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
      clearTimeout(timer);
    };
  }, [client]);
  return ref;
}

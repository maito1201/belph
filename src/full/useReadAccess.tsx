import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronDown, ShieldCheck } from "lucide-react";
import type { Task } from "../api/types";
import type { BelphClient } from "../api/client";
import { errorText } from "./board";
import { APPROVAL_ARM_MS } from "../lib/approval";

type Grant = NonNullable<Task["readGrants"]>[number];

// 同名なら、区別に必要な親ディレクトリまでを見出しに含める。
function suffixStart(grant: Grant, grants: Grant[]) {
  const path = grant.path;
  for (let i = path.length - 1; i >= 0; i--) {
    if (path[i] !== "\\" && path[i] !== "/") continue;
    const suffix = path.slice(i + 1);
    if (!grants.some(g => g !== grant && (g.path.endsWith("/" + suffix) || g.path.endsWith("\\" + suffix)))) return i + 1;
  }
  return 0;
}

/** 現在の許可はチケットの見出しから確認する。操作中の下書きやスクロール位置は変えない。 */
export function useReadAccess(task: Task, client: BelphClient, heading: { current: HTMLElement | null }) {
  const grants = task.readGrants ?? [];
  const id = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const [expanded, setExpanded] = useState(false);
  if (expanded && !grants.length) setExpanded(false);
  const panel = useRef<HTMLElement>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<{ id: string; text: string } | null>(null);
  const focusAfter = useRef<string | null>(null);
  // 解除直後に同じ位置に来た別のファイルを、連打で解除させない。
  const order = JSON.stringify(grants.map(g => g.id));
  const [armedOrder, setArmedOrder] = useState(order);
  const moved = expanded && order !== armedOrder;
  if (!expanded && order !== armedOrder) setArmedOrder(order);
  useEffect(() => {
    if (!moved) return;
    const timer = setTimeout(() => setArmedOrder(order), APPROVAL_ARM_MS);
    return () => clearTimeout(timer);
  }, [moved, order]);

  useLayoutEffect(() => {
    if (expanded) panel.current?.focus({ preventScroll: true });
  }, [expanded]);

  useLayoutEffect(() => {
    if (!focusAfter.current || grants.some(g => g.id === focusAfter.current)) return;
    focusAfter.current = null;
    if (document.activeElement === document.body || panel.current?.contains(document.activeElement)) {
      (toggle.current ?? heading.current)?.focus({ preventScroll: true });
    }
  });

  async function revoke(grant: Grant) {
    if (busy || moved) return;
    setBusy(grant.id);
    setError(null);
    focusAfter.current = grant.id;
    try {
      await client.revokeRead(task.id, grant.id);
    } catch (e) {
      focusAfter.current = null;
      setError({ id: grant.id, text: errorText(e) });
    } finally {
      setBusy(null);
    }
  }

  const close = useCallback(() => {
    setExpanded(false);
    toggle.current?.focus({ preventScroll: true });
  }, []);

  const button = grants.length > 0 && (
    <button type="button" ref={toggle} className="read-toggle" aria-expanded={expanded} aria-controls={expanded ? id : undefined}
      onClick={() => setExpanded(!expanded)}>
      <ShieldCheck size={14} aria-hidden />
      再読み込み許可中 {grants.length}件
      <ChevronDown size={13} aria-hidden />
    </button>
  );
  const list = expanded && (
    <section ref={panel} className="read-grants" tabIndex={-1} id={id} aria-label="再読み込みの許可">
      <p>今回の実行中のみ。解除すると次の読み取りから確認します。</p>
      {grants.map(grant => {
        const split = suffixStart(grant, grants);
        return <div key={grant.id} className="read-grant">
          <bdi dir="ltr">{split > 0 && <span>{grant.path.slice(0, split)}</span>}<strong>{grant.path.slice(split)}</strong></bdi>
          <span className="num">自動許可 {grant.uses}回</span>
          <button type="button" className="btn btn-ghost btn-s" disabled={busy !== null || moved}
            aria-label={`${grant.path} の再読み込み許可を解除`} onClick={() => void revoke(grant)}>
            {busy === grant.id ? "解除中…" : "許可を解除"}
          </button>
          {error?.id === grant.id && <p role="alert" className="inline-error">解除できませんでした。{error.text}</p>}
        </div>;
      })}
    </section>
  );
  return { button, list, expanded, close };
}

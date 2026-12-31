import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Quote } from "lucide-react";

type Picked = { source: string; text: string; root: HTMLElement; header: HTMLElement };

/** 一つの返答または結果の本文内だけ。時刻、操作ボタン、別の発言を引用に含めない。 */
function selectedText(root: HTMLElement): Picked | null {
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return null;
  const range = selection.getRangeAt(0);
  const element = range.commonAncestorContainer;
  const target = (element instanceof Element ? element : element.parentElement)?.closest<HTMLElement>("[data-quote-source]");
  const source = target?.dataset.quoteSource;
  if (!source || !target || !root.contains(target)) return null;
  const text = range.toString().trim();
  if (!text || !target.textContent?.includes(text)) return null;
  const header = root.closest(".drawer")?.querySelector<HTMLElement>(".drawer-head");
  const viewport = root.closest(".drawer-body")?.getBoundingClientRect();
  if (!header || !viewport) return null;
  if (!range.getClientRects || !Array.from(range.getClientRects()).some(r => r.height && r.width && r.bottom > viewport.top && r.top < viewport.bottom)) return null;
  return { source, text, root, header };
}

export function useSelectedText(ref: RefObject<HTMLElement | null>, enabled: boolean) {
  const [picked, pick] = useState<Picked | null>(null);
  useLayoutEffect(() => {
    const root = ref.current;
    if (!enabled || !root) return;
    const update = () => pick(selectedText(root));
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !selectedText(root)) return;
      e.stopPropagation();
      document.getSelection()?.removeAllRanges();
      pick(null);
    };
    update();
    document.addEventListener("selectionchange", update);
    document.addEventListener("keydown", esc, true);
    root.addEventListener("toggle", update, true);
    const scroller = root.closest(".drawer-body");
    scroller?.addEventListener("scroll", update);
    window.addEventListener("resize", update);
    return () => {
      document.removeEventListener("selectionchange", update);
      document.removeEventListener("keydown", esc, true);
      root.removeEventListener("toggle", update, true);
      scroller?.removeEventListener("scroll", update);
      window.removeEventListener("resize", update);
    };
  }, [ref, enabled]);
  return enabled ? picked : null;
}

export function QuoteAction({ picked, label, onPick }: { picked: Picked; label: "選択箇所に返信" | "引用して相談"; onPick: (text: string) => void }) {
  const button = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const action = button.current;
    if (!action) return;
    const fit = () => {
      action.style.display = "none";
      const before = picked.header.offsetHeight;
      action.removeAttribute("data-compact");
      action.style.display = "";
      action.toggleAttribute("data-compact", picked.header.offsetHeight > before);
    };
    fit();
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  }, [picked.header]);
  const quoteSelection = () => {
    const current = selectedText(picked.root);
    if (!current || current.source !== picked.source || current.text !== picked.text) return;
    document.getSelection()?.removeAllRanges();
    onPick(picked.text);
  };
  useLayoutEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Enter" || !e.altKey || e.isComposing || e.repeat) return;
      e.preventDefault();
      e.stopPropagation();
      quoteSelection();
    };
    document.addEventListener("keydown", key, true);
    return () => document.removeEventListener("keydown", key, true);
  });
  // 操作を常に見える見出しへ置き、選択した本文も前後の根拠も覆わない。
  return createPortal(
    <button ref={button} className="selection-quote" aria-label={label} type="button" aria-keyshortcuts="Alt+Enter" title={label + " (Alt+Enter)"}
      onMouseDown={e => e.preventDefault()} onClick={quoteSelection}>
      <Quote size={14} aria-hidden="true" /><span>{label === "選択箇所に返信"
        ? <><span>選択箇所に</span>返信</> : <><span>引用して</span>相談</>}</span>
    </button>,
    picked.header,
  );
}

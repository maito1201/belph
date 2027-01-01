import { ArrowUp } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { reducedMotion } from "./onboarding/viewTransition";

// 移動した仕事と要対応の先頭が共に収まるときは、途中までスクロールする必要がない。
export function showFromTop(row: HTMLElement) {
  const list = row.closest<HTMLElement>(".board");
  if (!list?.clientHeight || !list.querySelector(".attention-list, .board-updates[open]")) return false;
  const bottom = row.getBoundingClientRect().bottom - list.getBoundingClientRect().top + list.scrollTop;
  if (bottom > (list.parentElement?.clientHeight || list.clientHeight) - 6) return false;
  list.scrollTop = 0;
  return true;
}

export function BoardReturn({ slot, count }: { slot: HTMLElement; count: number }) {
  const marker = useRef<HTMLSpanElement>(null);
  const [above, setAbove] = useState(false);
  useLayoutEffect(() => {
    const root = marker.current?.closest(".board");
    const head = marker.current?.parentElement?.querySelector(".bcol-head");
    if (!head || !root || !window.ResizeObserver) return;
    const column = marker.current?.parentElement?.querySelector(".bcol-body");
    const update = () => {
      const rect = head.getBoundingClientRect();
      const first = column?.firstElementChild;
      const away = root.closest(".has-ticket") && column && first &&
        first.getBoundingClientRect().bottom <= column.getBoundingClientRect().top;
      setAbove(!!rect.height && (!!away || rect.top < root.getBoundingClientRect().top - 1));
    };
    const observer = new ResizeObserver(update);
    observer.observe(root);
    observer.observe(head);
    if (column) observer.observe(column);
    root.addEventListener("scroll", update, {passive:true, capture:true});
    return () => {
      root.removeEventListener("scroll", update, true);
      observer.disconnect();
    };
  }, []);

  function goBack() {
    const list = marker.current?.parentElement;
    const head = list?.querySelector<HTMLElement>(".bcol-head");
    const board = list?.closest<HTMLElement>(".board");
    if (!head || !board) return;
    board.scrollTop = 0;
    const column = list?.querySelector(".bcol-body");
    if (column) column.scrollTop = 0;
    head.focus({preventScroll:true});
    head.scrollIntoView?.({block:"nearest"});
    if (!reducedMotion()) head.animate?.(
      [{ translate: "0 -5px", color:"var(--st-needs)" }, { translate:"0 0" }],
      {duration:320, easing:"ease-out", id:"return-to-attention"},
    );
  }

  return <>
    <span hidden ref={marker} />
    {above && createPortal(
      <button type="button" className="view-btn board-return" onClick={goBack}
        aria-label={`要対応 ${count}件の先頭へ戻る`}>
        <ArrowUp size={14} aria-hidden="true" />要対応 {count}件
      </button>, slot)}
  </>;
}

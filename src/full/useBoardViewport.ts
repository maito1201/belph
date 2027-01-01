import { useLayoutEffect, type RefObject } from "react";

// スクロール位置は動かさず、下端で文字にかかる分だけ表示領域を短くする。
// 1行分も入らないときは行の手前、長い本文なら最後まで読める行の後で区切る。
function clearance(content: HTMLElement, boundary: number, start = false) {
  const edges: {top: number; bottom: number}[] = [];
  const range = document.createRange();
  function scan(element: Element) {
    const bounds = element.getBoundingClientRect();
    // 読み上げ専用の1px枠は可視行ではない。折り返した文字列を数えると隣のカードまで隠れる。
    if (bounds.width === 1 && bounds.height === 1 && getComputedStyle(element).clipPath === "inset(50%)") return;
    if (bounds.width && (bounds.top >= boundary + (start ? 64 : 0) || bounds.bottom < boundary - (start ? 0 : 64))) return;
    if (bounds.width && element.matches("[data-ticket], .bcol-head, .board-updates > summary, .resume-row") &&
        (start ? bounds.bottom <= boundary + 24 && bounds.top < boundary : bounds.top >= boundary - 24 && bounds.bottom > boundary)) {
      edges.push(bounds);
      return;
    }
    for (const child of element.childNodes) {
      if (child instanceof Element) {
        if (child instanceof SVGElement || child instanceof HTMLInputElement) edges.push(child.getBoundingClientRect());
        else scan(child);
      } else if (child.nodeType === Node.TEXT_NODE && child.textContent?.trim()) {
        range.selectNodeContents(child);
        for (const rect of range.getClientRects()) edges.push(rect);
      }
    }
  }
  scan(content);
  let edge = boundary;
  if (start) {
    for (const rect of edges.sort((a,b) => a.top - b.top)) {
      if (rect.top < edge && rect.bottom > edge) edge = rect.bottom;
    }
    return Math.ceil(edge - boundary);
  }
  for (const rect of edges.sort((a,b) => b.bottom - a.bottom)) {
    if (rect.top < edge && rect.bottom > edge) edge = rect.top;
  }
  return Math.ceil(boundary - edge);
}

export function useBoardViewport(ref: RefObject<HTMLDivElement | null>) {
  useLayoutEffect(() => {
    const content = ref.current;
    const board = content?.closest<HTMLElement>(".board");
    const frame = board?.parentElement;
    if (!frame?.classList.contains("board-wrap") || !board || !content || !window.ResizeObserver) return;
    // 列の外枠やスクロール位置を変えず、端をまたいだ文字だけを次のスクロールまで隠す。
    // 高さを変えると別の列の位置や、ドラッグ中のドロップ先まで変わってしまう。
    const lanes = new Set<HTMLElement>();
    function fitLane(lane: HTMLElement) {
      const rect = lane.getBoundingClientRect();
      const top = lane.scrollTop > 0 ? clearance(lane, rect.top, true) : 0;
      const bottom = lane.scrollHeight > lane.clientHeight ? clearance(lane, rect.bottom) : 0;
      lane.style.clipPath = top || bottom ? `inset(${top}px 0px ${bottom}px)` : "";
    }
    function fit() {
      if (!frame?.clientHeight || !board || !content) return;
      // 開発では段階を展開すると次の仕事の理由が表示境界に来る。
      // 表全体を一つの列として扱い、スクロールの位置と長さを保つ。
      if (content.matches(".dev")) {
        lanes.add(board);
        fitLane(board);
        return;
      }
      if (content.matches("[data-view=board] .board-content:has(.bcols)")) {
        board.style.removeProperty("height");
        const visible = content.querySelectorAll<HTMLElement>(".bcol-body");
        for (const lane of visible) {
          lanes.add(lane);
          fitLane(lane);
        }
        for (const lane of lanes) if (!lane.isConnected) lanes.delete(lane);
        return;
      }
      for (const lane of lanes) lane.style.removeProperty("clip-path");
      lanes.clear();
      const end = frame.getBoundingClientRect().bottom;
      const gap = clearance(content, end);
      const height = gap ? `calc(100% - ${gap}px)` : "";
      if (board.style.height !== height) board.style.height = height;
    }
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(frame);
    for (const child of board.children) observer.observe(child);
    const changes = new MutationObserver(records => {
      // フォントの切り替えやカード移動で列の外寸が変わらない時も内容を再計測する。
      for (const record of records) {
        if (record.target !== board) continue;
        for (const node of record.addedNodes) if (node instanceof Element) observer.observe(node);
        for (const node of record.removedNodes) if (node instanceof Element) observer.unobserve(node);
      }
      fit();
    });
    changes.observe(board, {childList:true, subtree:true, characterData:true});
    if (frame.parentElement) changes.observe(frame.parentElement, {attributes:true, attributeFilter:["class"]});
    const onScroll = (event: Event) => {
      if (event.target === board) fit();
      else if (event.target instanceof HTMLElement && lanes.has(event.target)) fitLane(event.target);
    };
    board.addEventListener("scroll", onScroll, {passive:true, capture:true});
    document.fonts?.addEventListener("loadingdone", fit);
    return () => {
      document.fonts?.removeEventListener("loadingdone", fit);
      board.removeEventListener("scroll", onScroll, true);
      for (const lane of lanes) lane.style.removeProperty("clip-path");
      observer.disconnect();
      changes.disconnect();
      board.style.removeProperty("height");
    };
  }, [ref]);
}

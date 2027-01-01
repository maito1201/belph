import type { KeyboardEvent } from "react";

const lane = ".attention-list .bcol, .bcols > .bcol, .bcols > .bcol-stack";

/** DOM は上下キーの優先順。左右キーでは、画面上の隣の列で同じ高さに近い仕事を選ぶ。 */
export function moveAcrossBoard(e: KeyboardEvent<HTMLDivElement>) {
  if (e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.nativeEvent.isComposing ||
      (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
  const card = e.target;
  if (!(card instanceof HTMLButtonElement) || !card.hasAttribute("data-ticket") ||
      !e.currentTarget.matches(":is(.has-composer,[data-view=board]) .board-content")) return;
  const current = card.closest(lane);
  if (!current) return;

  const origin = current.getBoundingClientRect();
  const { top, height } = card.getBoundingClientRect();
  let across = Infinity;
  let offset = Infinity;
  let next: HTMLButtonElement | undefined;
  for (const column of Array.from(e.currentTarget.querySelectorAll(lane))) {
    if (column === current) continue;
    const rect = column.getBoundingClientRect();
    const distance = e.key === "ArrowLeft" ? origin.left - rect.right : rect.left - origin.right;
    if (distance < 0 || distance > across || !rect.width) continue;
    for (const button of Array.from(column.querySelectorAll<HTMLButtonElement>("button[data-ticket]:enabled"))) {
      const box = button.getBoundingClientRect();
      if (!box.width || !box.height) continue;
      const diff = Math.abs(box.top + box.height / 2 - (top + height / 2));
      if (distance < across || diff < offset) {
        next = button;
        across = distance;
        offset = diff;
      }
    }
  }
  if (next) {
    e.preventDefault();
    next.focus();
  }
}

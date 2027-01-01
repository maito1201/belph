import { useCallback, useEffect, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";
import type { Point } from "./workflowGraph";

/** 図の見え方。図の点 p は、画面の枠の左上から (x + p.x * z, y + p.y * z) に出る */
export interface View extends Point {
  z: number;
  scrollable?: boolean;
}
export interface Size {
  w: number;
  h: number;
}
export type Rect = Point & Size;

export const ZOOM_MIN = 0.25;
export const ZOOM_MAX = 2;
const clampZoom = (z: number) => Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, z));
/** 全体を出す時に、図の周りに空ける幅（画面の px） */
const PAD = 32;
export const FIT_PAD = 8;
// 自動表示で文字を補正できる範囲。手動ズームの下限とは別。
export const MIN_AUTO_ZOOM = 0.76;

/** 図の全体が枠の中央に収まる見え方。小さい図を等倍より大きくはしない */
export function fitView(box: Rect, area: Size, padding = PAD): View {
  const z = clampZoom(Math.min(1, (area.w - padding * 2) / box.w, (area.h - padding * 2) / box.h));
  return { x: (area.w - box.w * z) / 2 - box.x * z, y: (area.h - box.h * z) / 2 - box.y * z, z };
}

// 全体表示では、文字を縮める前に列内の縦の余白を使う。保存座標・順序は変えない。
export function fitRows(rows: (Rect & { id: string })[], height: number) {
  const offsets = new Map<string, number>();
  const top = Math.min(...rows.map(r => r.y));
  const span = Math.max(...rows.map(r => r.y + r.h)) - top;
  if (span <= height) return offsets;

  const placed: Rect[] = [];
  const sorted = [...rows].sort((a, b) => a.y - b.y);
  for (const row of sorted) {
    const below = placed.filter(p => p.x < row.x + row.w && p.x + p.w > row.x);
    const y = Math.max(top, ...below.map(p => p.y + p.h + 10));
    placed.push({ ...row, y });
  }
  const packed = Math.max(...placed.map(p => p.y + p.h)) - top;
  if (packed >= span) return offsets;
  // 元の余白を収まる範囲で均等に残す。
  const fraction = Math.min(1, (span - height) / (span - packed));
  sorted.forEach((row, i) => offsets.set(row.id, (placed[i].y - row.y) * fraction));
  return offsets;
}

/** 枠の中の点 at に見えている所を動かさずに、factor 倍する */
export function zoomAt(v: View, at: Point, factor: number): View {
  const z = clampZoom(v.z * factor);
  const k = z / v.z;
  return { x: at.x - (at.x - v.x) * k, y: at.y - (at.y - v.y) * k, z };
}

/** rect が枠からはみ出していれば、見える所まで最小限ずらす */
export function revealView(v: View, rect: Rect, area: Size): View {
  const shift = (from: number, size: number, limit: number) => (from < PAD ? PAD - from : from + size > limit - PAD ? Math.max(PAD - from, limit - PAD - from - size) : 0);
  const dx = shift(v.x + rect.x * v.z, rect.w * v.z, area.w);
  const dy = shift(v.y + rect.y * v.z, rect.h * v.z, area.h);
  return dx || dy ? { ...v, x: v.x + dx, y: v.y + dy } : v;
}

/** ホイールの送り量を倍率にする。ピンチ（ctrlKey 付きで届く）は送り量が小さいので、指の動きに合うよう強めに効かせる */
export const wheelFactor = (e: Pick<WheelEvent, "deltaY" | "ctrlKey">) => Math.exp(-Math.max(-120, Math.min(120, e.deltaY)) * (e.ctrlKey ? 0.01 : 0.0015));

/** WebKit（アプリの画面）がトラックパッドのピンチで出すイベント。scale はピンチの始まりからの倍率 */
type GestureEvent = UIEvent & { scale: number; clientX: number; clientY: number };

const sizeOf = (el: HTMLElement): Size => ({ w: el.clientWidth, h: el.clientHeight });

/** 枠 areaRef の中の図を、スクロールとピンチで拡大縮小し、背景のドラッグで動かす */
export function useCanvasView(areaRef: RefObject<HTMLElement | null>) {
  const [view, setView] = useState<View>({ x: 0, y: 0, z: 1 });

  useEffect(() => {
    const el = areaRef.current;
    if (!el) return;
    const zoom = (e: { clientX: number; clientY: number }, factor: number) => {
      const r = el.getBoundingClientRect();
      const left = el.scrollLeft, top = el.scrollTop;
      setView((v) => zoomAt({ x: v.x-left, y: v.y-top, z: v.z }, { x: e.clientX - r.left, y: e.clientY - r.top }, factor));
    };
    /** ピンチの間だけ、直前の倍率を持つ */
    let pinch: number | null = null;
    const onWheel = (e: WheelEvent) => {
      if (el.classList.contains("is-scrollable") && !e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      if (pinch === null) zoom(e, wheelFactor(e));
    };
    const onGesture = (ev: Event) => {
      const e = ev as GestureEvent;
      e.preventDefault();
      if (e.type === "gesturechange" && pinch !== null) zoom(e, e.scale / pinch);
      pinch = e.type === "gestureend" ? null : e.scale;
    };
    const gestures = ["gesturestart", "gesturechange", "gestureend"];
    // React の onWheel は passive で、画面ごと拡大されるのを止められないので、直に付ける
    el.addEventListener("wheel", onWheel, { passive: false });
    for (const g of gestures) el.addEventListener(g, onGesture, { passive: false });
    return () => {
      el.removeEventListener("wheel", onWheel);
      for (const g of gestures) el.removeEventListener(g, onGesture);
    };
  }, [areaRef]);

  /** box の全体を出す。出した見え方を返す（枠の大きさがまだ無ければ null） */
  const fit = useCallback(
    (box: Rect, readable = false, focus?: Rect, explicit = false): View | null => {
      const el = areaRef.current;
      if (!el?.clientWidth) return null;
      const area = sizeOf(el);
      const all = fitView(box, area);
      const fitted = all.z >= 0.85 ? all : fitView(box, area, FIT_PAD);
      const v: View = readable || (!explicit && fitted.z + 1e-6 < MIN_AUTO_ZOOM)
        ? { x: PAD, y: PAD, z: 1, scrollable: true }
        : fitted;
      el.scrollLeft = el.scrollTop = 0;
      if (v.scrollable && focus) {
        const offset = revealView(v, focus, area);
        el.scrollLeft = v.x - offset.x;
        el.scrollTop = v.y - offset.y;
      }
      setView(v);
      return v;
    },
    [areaRef],
  );
  const reveal = useCallback(
    (rect: Rect) => {
      const el = areaRef.current;
      if (!el?.clientWidth) return;
      if (view.scrollable) {
        const offset = revealView({ x: view.x - el.scrollLeft, y: view.y - el.scrollTop, z: 1 }, rect, sizeOf(el));
        el.scrollLeft = view.x - offset.x;
        el.scrollTop = view.y - offset.y;
      } else setView((v) => revealView(v, rect, sizeOf(el)));
    },
    [areaRef, view],
  );

  /** 背景をつかんで動かす。動かさずに離したら onClick */
  const startPan = (e: ReactPointerEvent, onClick: () => void) => {
    const { clientX, clientY } = e;
    const el = areaRef.current;
    const left = el?.scrollLeft ?? 0, top = el?.scrollTop ?? 0;
    let moved = false;
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - clientX;
      const dy = ev.clientY - clientY;
      if (!moved && Math.abs(dx) + Math.abs(dy) < 4) return;
      moved = true;
      if (el && view.scrollable) {
        el.scrollLeft = left - dx;
        el.scrollTop = top - dy;
        return;
      }
      setView((v) => ({ ...v, x: view.x + dx, y: view.y + dy }));
    };
    const end = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", end);
      window.removeEventListener("pointercancel", end);
      if (!moved && ev.type === "pointerup") onClick();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
  };

  return { view, fit, reveal, startPan };
}

import { reducedMotion } from "./onboarding/viewTransition";
import type { Rect, Size, View } from "./canvasView";

/**
 * ファンクションに潜る・外へ戻る動き。
 * 中の図は、外の図のノードの枠の中に、縮んで入っていると見なす。その枠を画面いっぱいまで広げるのが「潜る」、枠へ縮めるのが「戻る」で、
 * 外の図と中の図は、どの瞬間も同じ1つの空間の拡大として動く
 */

const IN_MS = 620;
const OUT_MS = 480;
const FRAMES = 32;

const mix = (a: number, b: number, t: number) => a + (b - a) * t;
/** a で 0、b で 1 */
const ramp = (t: number, a: number, b: number) => Math.min(1, Math.max(0, (t - a) / (b - a)));
/** 吸い込まれるように入り、静かに止まる */
const ease = (t: number) => 0.4 * t * t * (3 - 2 * t) + 0.6 * (1 - (1 - t) ** 4);

export interface DiveFrame {
  /** ノードの枠（画面の枠の中の px） */
  frame: Rect;
  /** 外の図と中の図の見え方 */
  outer: View;
  inner: View;
}

/** 深さ d（0 = 外の図を見ている、1 = 中の図を見ている）の時の見え方。node は、深さ 0 の時のノードの枠 */
export function diveAt(d: number, node: Rect, area: Size, outer: View, inner: View): DiveFrame {
  // 拡大の速さを一定に見せるため、幅は掛け算で変える
  const w = node.w * (area.w / node.w) ** d;
  const k = area.w === node.w ? d : (w - node.w) / (area.w - node.w);
  const c = { x: mix(node.x + node.w / 2, area.w / 2, k), y: mix(node.y + node.h / 2, area.h / 2, k) };
  // 枠はノードと同じ形のまま広げる。画面の枠の方が縦に長ければ、着くまでにそこまで伸ばす
  const h = Math.max((node.h * w) / node.w, mix(node.h, area.h, k));
  const frame = { x: c.x - w / 2, y: c.y - h / 2, w, h };
  const around = (v: View, from: { x: number; y: number }, s: number): View => ({ x: c.x + (v.x - from.x) * s, y: c.y + (v.y - from.y) * s, z: v.z * s });
  return {
    frame,
    outer: around(outer, { x: node.x + node.w / 2, y: node.y + node.h / 2 }, w / node.w),
    inner: around(inner, { x: area.w / 2, y: area.h / 2 }, w / area.w),
  };
}

export const canDive = () => typeof Element.prototype.animate === "function" && !reducedMotion();

export interface Dive {
  /** 潜る（中の図へ）か、戻る（外の図へ）か */
  dir: "in" | "out";
  area: HTMLElement;
  /** 今の階層の図（もう中身は入れ替わっている） */
  canvas: HTMLElement;
  /** 直前の階層の図の写し */
  ghost: HTMLElement;
  /** 外の図の中の、ファンクションのノードの枠（画面の枠の中の px） */
  node: Rect;
  outer: View;
  inner: View;
}

const css = (v: View) => `translate(${v.x}px, ${v.y}px) scale(${v.z})`;

/** 動かす。戻り値を呼ぶと、その場で終わらせる（途中で触られた時に、すぐ操作へ渡す） */
export function playDive({ dir, area, canvas, ghost, node, outer, inner }: Dive): () => void {
  const size: Size = { w: area.clientWidth, h: area.clientHeight };
  const portal = document.createElement("div");
  portal.className = "wf-portal";
  portal.setAttribute("aria-hidden", "true");
  // 下から、外の図・ノードの枠・中の図 の順に重ねる
  if (dir === "in") {
    area.insertBefore(ghost, canvas);
    area.insertBefore(portal, canvas);
  } else {
    area.append(portal, ghost);
  }
  const frames = Array.from({ length: FRAMES + 1 }, (_, i) => {
    const t = i / FRAMES;
    const d = dir === "in" ? ease(t) : 1 - ease(t);
    return { d, ...diveAt(d, node, size, outer, inner) };
  });
  const timing: KeyframeAnimationOptions = { duration: dir === "in" ? IN_MS : OUT_MS, easing: "linear", fill: "both" };
  const outerEl = dir === "in" ? ghost : canvas;
  const innerEl = dir === "in" ? canvas : ghost;
  const anims = [
    outerEl.animate(frames.map((f) => ({ transform: css(f.outer), opacity: 1 - ramp(f.d, 0.45, 0.9) })), timing),
    innerEl.animate(frames.map((f) => ({ transform: css(f.inner), opacity: ramp(f.d, 0.2, 0.7) })), timing),
    portal.animate(
      frames.map((f) => ({
        transform: `translate(${f.frame.x}px, ${f.frame.y}px)`,
        width: `${f.frame.w}px`,
        height: `${f.frame.h}px`,
        opacity: ramp(f.d, 0, 0.12) * (1 - ramp(f.d, 0.9, 1)),
      })),
      timing,
    ),
  ];
  let over = false;
  const end = () => {
    if (over) return;
    over = true;
    for (const a of anims) a.cancel();
    ghost.remove();
    portal.remove();
  };
  anims[0].finished.then(end, end);
  return end;
}

/** 今の図の写しを作る。押せず、読み上げもされない絵にする */
export function ghostOf(canvas: HTMLElement): HTMLElement {
  const ghost = canvas.cloneNode(true) as HTMLElement;
  ghost.classList.add("is-ghost");
  ghost.setAttribute("aria-hidden", "true");
  ghost.inert = true;
  ghost.querySelectorAll("[data-node-id]").forEach((n) => n.removeAttribute("data-node-id"));
  return ghost;
}

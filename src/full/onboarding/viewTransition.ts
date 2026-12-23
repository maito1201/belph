// 画面の入れ替えを、ブラウザの View Transitions に繋がせる。

import { flushSync } from "react-dom";

/** 動きを減らす設定か。matchMedia が無い環境では、減らさない側にする */
export function reducedMotion(): boolean {
  return typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** 画面を入れ替える。形が変わる所は、ブラウザに前後の絵を繋がせる。
 *  繋げない環境と、動きを減らす設定では、そのまま入れ替える */
export function swapView(fn: () => void): void {
  if (typeof document.startViewTransition !== "function" || reducedMotion()) return fn();
  // 入れ替えた後の絵を撮らせるので、callback の中で DOM まで反映させる
  document.startViewTransition(() => flushSync(fn));
}

import { afterEach, describe, expect, it, vi } from "vitest";
import { reducedMotion, swapView } from "./viewTransition";

type Doc = { startViewTransition?: unknown };
type Win = { matchMedia?: unknown };

afterEach(() => {
  delete (document as Doc).startViewTransition;
  delete (window as Win).matchMedia;
});

const motion = (reduce: boolean) => {
  (window as Win).matchMedia = vi.fn((query: string) => ({ matches: reduce && query === "(prefers-reduced-motion: reduce)" }));
};

describe("swapView", () => {
  it("View Transitions が無い環境では、そのまま入れ替える", () => {
    const fn = vi.fn();
    swapView(fn);
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it("View Transitions がある時は、その callback の中で入れ替える", () => {
    motion(false);
    const start = vi.fn();
    (document as Doc).startViewTransition = start;
    const fn = vi.fn();
    swapView(fn);
    // 入れ替えは、ブラウザが前の絵を撮った後に呼ぶ callback に任せる
    expect(fn).not.toHaveBeenCalled();
    expect(start).toHaveBeenCalledTimes(1);
    (start.mock.calls[0][0] as () => void)();
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it("動きを減らす設定では、View Transitions を使わずに入れ替える", () => {
    motion(true);
    const start = vi.fn();
    (document as Doc).startViewTransition = start;
    const fn = vi.fn();
    swapView(fn);
    expect(start).not.toHaveBeenCalled();
    expect(fn).toHaveBeenCalledTimes(1);
  });
});

describe("reducedMotion", () => {
  it("matchMedia が無い環境では false", () => {
    expect(reducedMotion()).toBe(false);
  });

  it("設定に従う", () => {
    motion(true);
    expect(reducedMotion()).toBe(true);
    motion(false);
    expect(reducedMotion()).toBe(false);
  });
});

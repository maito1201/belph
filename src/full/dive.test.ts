import { describe, expect, it } from "vitest";
import { diveAt } from "./dive";

const area = { w: 1000, h: 500 };
const node = { x: 600, y: 100, w: 200, h: 120 };
const outer = { x: 40, y: 60, z: 0.8 };
const inner = { x: 10, y: 20, z: 0.5 };
const at = (d: number) => diveAt(d, node, area, outer, inner);

describe("diveAt", () => {
  it("始まりは外の図そのまま、終わりは中の図そのままで、切り替わりに段差が出ない", () => {
    expect(at(0).outer).toEqual(outer);
    expect(at(0).frame).toEqual(node);
    const end = at(1).inner;
    expect(end.x).toBeCloseTo(inner.x);
    expect(end.y).toBeCloseTo(inner.y);
    expect(end.z).toBeCloseTo(inner.z);
    // 枠は画面を覆いきる
    const f = at(1).frame;
    expect(f.x).toBeCloseTo(0);
    expect(f.w).toBeCloseTo(area.w);
    expect(f.y).toBeLessThanOrEqual(0);
    expect(f.y + f.h).toBeGreaterThanOrEqual(area.h);
  });

  it("途中も、外の図のノードは枠にぴったり重なったまま広がる", () => {
    const local = { x: (node.x - outer.x) / outer.z, y: (node.y - outer.y) / outer.z, w: node.w / outer.z };
    let before = 0;
    for (const d of [0.2, 0.5, 0.8]) {
      const { frame, outer: v } = at(d);
      expect(v.x + local.x * v.z).toBeCloseTo(frame.x);
      expect(v.y + local.y * v.z).toBeCloseTo(frame.y);
      expect(local.w * v.z).toBeCloseTo(frame.w);
      expect(frame.w).toBeGreaterThan(before);
      before = frame.w;
    }
  });
});

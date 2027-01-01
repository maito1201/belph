import { describe, expect, it } from "vitest";
import { fitRows, fitView, revealView, wheelFactor, ZOOM_MAX, ZOOM_MIN, zoomAt } from "./canvasView";

const area = { w: 1000, h: 600 };

describe("fitRows", () => {
  const rows = [
    { id: "b", x: 10, y: 260, w: 120, h: 80 },
    { id: "a", x: 0, y: 20, w: 120, h: 80 },
    { id: "c", x: 180, y: 20, w: 120, h: 80 },
  ];
  it("全体が収まれば配置を変えない", () => {
    expect(fitRows(rows, 320).size).toBe(0);
  });
  it("重なる列の間隔を必要な分だけ詰めて保存座標を保つ", () => {
    const offsets = fitRows(rows, 240);
    expect(offsets.get("a")).toBe(0);
    expect(offsets.get("b")).toBe(-80);
    expect(offsets.get("c")).toBe(0);
    expect(fitRows(rows, 100).get("b")).toBe(-150);
    expect(rows[0].y).toBe(260);
  });
});

describe("fitView", () => {
  it("広い図は、縮めて全体を枠の中央に出す", () => {
    const v = fitView({ x: 16, y: 40, w: 1872, h: 400 }, area);
    expect(v.z).toBe(0.5);
    expect([v.x + 16 * v.z, v.x + (16 + 1872) * v.z]).toEqual([32, 968]);
    expect(v.y + (40 + 200) * v.z).toBe(300);
  });

  it("小さい図は等倍のまま。大きすぎる図も下限より縮めない", () => {
    expect(fitView({ x: 0, y: 0, w: 200, h: 100 }, area)).toEqual({ x: 400, y: 250, z: 1 });
    expect(fitView({ x: 0, y: 0, w: 90_000, h: 100 }, area).z).toBe(ZOOM_MIN);
  });
});

describe("zoomAt", () => {
  it("指した所は、拡大しても画面の同じ位置にある", () => {
    const before = { x: 30, y: -20, z: 0.5 };
    const at = { x: 400, y: 200 };
    const after = zoomAt(before, at, 1.5);
    expect(after.z).toBe(0.75);
    expect((at.x - after.x) / after.z).toBeCloseTo((at.x - before.x) / before.z);
    expect((at.y - after.y) / after.z).toBeCloseTo((at.y - before.y) / before.z);
  });

  it("上限と下限で止まり、止まった後は位置もずれない", () => {
    const v = { x: 10, y: 10, z: ZOOM_MAX };
    expect(zoomAt(v, { x: 500, y: 300 }, 3)).toEqual(v);
    expect(zoomAt(v, { x: 500, y: 300 }, 0.001).z).toBe(ZOOM_MIN);
  });
});

it("ホイールは上で拡大・下で縮小。ピンチは同じ送り量でも強く効く", () => {
  expect(wheelFactor({ deltaY: -100, ctrlKey: false })).toBeGreaterThan(1);
  expect(wheelFactor({ deltaY: 100, ctrlKey: false })).toBeLessThan(1);
  expect(wheelFactor({ deltaY: -5, ctrlKey: true })).toBeGreaterThan(wheelFactor({ deltaY: -5, ctrlKey: false }));
});

it("revealView は、隠れたノードが見える所まで最小限ずらし、見えていれば動かさない", () => {
  const v = { x: 0, y: 0, z: 1 };
  expect(revealView(v, { x: 100, y: 100, w: 200, h: 100 }, area)).toBe(v);
  expect(revealView(v, { x: 900, y: 100, w: 200, h: 100 }, area)).toEqual({ x: -132, y: 0, z: 1 });
  expect(revealView(v, { x: 100, y: -50, w: 200, h: 100 }, area)).toEqual({ x: 0, y: 82, z: 1 });
});

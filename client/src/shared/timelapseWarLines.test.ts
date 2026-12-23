import { describe, expect, it, vi } from 'vitest';
import { renderTimelapseWarLines2d, resolveWarLineColor } from './timelapseWarLines';
import type { FactionClusterAnchor, TimelapseWarSnapshotEntry } from './protocol';

function createMockCtx() {
  return {
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    stroke: vi.fn(),
    setLineDash: vi.fn(),
    lineCap: 'butt',
    lineJoin: 'miter',
    strokeStyle: '',
    lineWidth: 1,
    globalAlpha: 1,
  } as unknown as CanvasRenderingContext2D & {
    quadraticCurveTo: ReturnType<typeof vi.fn>;
    lineTo: ReturnType<typeof vi.fn>;
    stroke: ReturnType<typeof vi.fn>;
  };
}

describe('renderTimelapseWarLines2d', () => {
  const cam = { cx: 50, cy: 50, zoom: 4 };
  const anchors: FactionClusterAnchor[] = [
    { factionId: 1, centerX: 20, centerY: 50, cellCount: 100, spanW: 10, spanH: 10, isPrimary: true },
    { factionId: 1, centerX: 90, centerY: 90, cellCount: 20, spanW: 5, spanH: 5, isPrimary: false },
    { factionId: 2, centerX: 80, centerY: 50, cellCount: 120, spanW: 12, spanH: 10, isPrimary: true },
  ];

  it('交戦ペア間にベジェ曲線と攻撃方向矢尻を描画する', () => {
    const ctx = createMockCtx();
    const wars: TimelapseWarSnapshotEntry[] = [
      { a: 1, b: 2, attacker: 1, a_captures: 12, b_captures: 4 },
    ];
    renderTimelapseWarLines2d(ctx, { cam, cssW: 800, cssH: 600, anchors, wars });
    expect(ctx.quadraticCurveTo).toHaveBeenCalledTimes(2);
    expect(ctx.lineTo).toHaveBeenCalled();
    expect(ctx.stroke).toHaveBeenCalled();
  });

  it('片方の勢力アンカーが存在しない場合は例外を出さずスキップする', () => {
    const ctx = createMockCtx();
    const wars: TimelapseWarSnapshotEntry[] = [
      { a: 1, b: 99, attacker: 1, a_captures: 0, b_captures: 0 },
    ];
    expect(() =>
      renderTimelapseWarLines2d(ctx, { cam, cssW: 800, cssH: 600, anchors, wars })
    ).not.toThrow();
    expect(ctx.quadraticCurveTo).not.toHaveBeenCalled();
  });

  it('交戦 0 件のときは何も描画しない', () => {
    const ctx = createMockCtx();
    renderTimelapseWarLines2d(ctx, { cam, cssW: 800, cssH: 600, anchors, wars: [] });
    expect(ctx.stroke).not.toHaveBeenCalled();
  });

  it('同じ war_id は同色になり、異なる war_id は別の色になる', () => {
    const c1a = resolveWarLineColor({ a: 1, b: 2, war_id: 1 });
    const c1b = resolveWarLineColor({ a: 3, b: 4, war_id: 1 });
    const c2 = resolveWarLineColor({ a: 1, b: 2, war_id: 2 });
    const c3 = resolveWarLineColor({ a: 1, b: 2, war_id: 3 });

    expect(c1a).toEqual(c1b);
    expect(c1a.stroke).not.toBe(c2.stroke);
    expect(c2.stroke).not.toBe(c3.stroke);
  });

  it('war_id がない場合は勢力ペアの順序によらず決定論的に同じ色を返す', () => {
    const ab = resolveWarLineColor({ a: 2, b: 5 });
    const ba = resolveWarLineColor({ a: 5, b: 2 });
    const other = resolveWarLineColor({ a: 2, b: 6 });

    expect(ab).toEqual(ba);
    expect(ab.stroke).not.toBe(other.stroke);
  });

  it('複数の交戦線を色分けしてストロークと矢尻を描画する', () => {
    const captured: string[] = [];
    const ctx = createMockCtx();
    ctx.stroke = vi.fn(() => {
      captured.push(String(ctx.strokeStyle));
    });
    const extraAnchors: FactionClusterAnchor[] = [
      ...anchors,
      { factionId: 3, centerX: 50, centerY: 20, cellCount: 90, spanW: 8, spanH: 8, isPrimary: true },
    ];
    const wars: TimelapseWarSnapshotEntry[] = [
      { a: 1, b: 2, attacker: 1, a_captures: 5, b_captures: 1, war_id: 1 },
      { a: 1, b: 3, attacker: 3, a_captures: 2, b_captures: 2, war_id: 2 },
    ];
    renderTimelapseWarLines2d(ctx, { cam, cssW: 800, cssH: 600, anchors: extraAnchors, wars });

    const color1 = resolveWarLineColor(wars[0]);
    const color2 = resolveWarLineColor(wars[1]);
    expect(captured).toContain(color1.stroke);
    expect(captured).toContain(color1.arrow);
    expect(captured).toContain(color2.stroke);
    expect(captured).toContain(color2.arrow);
    expect(ctx.globalAlpha).toBe(1);
  });
});

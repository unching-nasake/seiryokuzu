import { describe, expect, it, vi } from 'vitest';
import { renderTimelapseWarLines2d } from './timelapseWarLines';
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
});

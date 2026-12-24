import { describe, expect, it } from 'vitest';
import { computeMinimapViewportRect, sampleStart } from './Minimap';

describe('computeMinimapViewportRect', () => {
  const cases = [
    { name: '正方形盤面', boardW: 100, boardH: 100, minimapW: 160, minimapH: 160 },
    { name: '横長盤面', boardW: 200, boardH: 100, minimapW: 160, minimapH: 80 },
    { name: '縦長盤面', boardW: 100, boardH: 200, minimapW: 80, minimapH: 160 },
  ];

  for (const c of cases) {
    it(`${c.name}: 全体表示・端にかかる部分表示・交差なしを正しく算出する`, () => {
      const lineWidth = 1.5;
      const half = lineWidth * 0.5;

      // 1. 全体表示（初期fitのように四辺が盤面外へ広がる）
      const full = computeMinimapViewportRect(
        { minX: -20, minY: -20, maxX: c.boardW + 20, maxY: c.boardH + 20 },
        c.boardW,
        c.boardH,
        c.minimapW,
        c.minimapH,
        lineWidth
      );
      expect(full).not.toBeNull();
      expect(full!.x).toBeCloseTo(half, 5);
      expect(full!.y).toBeCloseTo(half, 5);
      expect(full!.x + full!.w).toBeCloseTo(c.minimapW - half, 5);
      expect(full!.y + full!.h).toBeCloseTo(c.minimapH - half, 5);

      // 2. 右下端にかかる部分表示
      const partial = computeMinimapViewportRect(
        {
          minX: c.boardW * 0.5,
          minY: c.boardH * 0.5,
          maxX: c.boardW * 1.4,
          maxY: c.boardH * 1.4,
        },
        c.boardW,
        c.boardH,
        c.minimapW,
        c.minimapH,
        lineWidth
      );
      expect(partial).not.toBeNull();
      expect(partial!.x).toBeCloseTo(c.minimapW * 0.5, 5);
      expect(partial!.y).toBeCloseTo(c.minimapH * 0.5, 5);
      expect(partial!.x + partial!.w).toBeCloseTo(c.minimapW - half, 5);
      expect(partial!.y + partial!.h).toBeCloseTo(c.minimapH - half, 5);

      // 3. 盤面と交差なし
      const outside = computeMinimapViewportRect(
        { minX: c.boardW + 10, minY: 0, maxX: c.boardW + 50, maxY: c.boardH },
        c.boardW,
        c.boardH,
        c.minimapW,
        c.minimapH,
        lineWidth
      );
      expect(outside).toBeNull();
    });
  }
});

it('ミニマップの逆引きは非正方形・拡大・縮小時も既存サンプルと一致する', () => {
  for (const [size, pixels] of [[1000, 176], [500, 88], [250, 132], [31, 132]]) {
    const samples = Array.from({ length: pixels }, (_, p) => Math.floor(p / pixels * size));
    for (let x = 0; x < size; x++) {
      const start = sampleStart(x, size, pixels);
      const end = sampleStart(x + 1, size, pixels);
      expect(samples.slice(start, end)).toEqual(samples.filter(cell => cell === x));
    }
  }
});

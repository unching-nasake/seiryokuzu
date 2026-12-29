import { packSelection, unpackSelection } from './multiPaint/selectionTransfer';
import { it, expect } from 'vitest';
import { collectRectAddCells, planMultiSelectExecution } from './multiPaint';
import { baseParams, createLandBoard, setCell } from './multiPaint.testHelpers';

it('10万マスまで矩形の順序を保ち、隣接する空き地を計画できる', () => {
  const board = createLandBoard(1000);
  setCell(board, 1000, 0, 100, { factionId: 1, layers: 1, isCore: true });
  for (const n of [10_000, 50_000, 100_000]) {
    const { cells } = collectRectAddCells(0, 100 - n / 1000, 999, 99, 1000, new Set(), n);
    const selection = new Map(cells.map(c => [c.y * 1000 + c.x, c]));
    const packed = packSelection(selection);
    const received = unpackSelection(structuredClone(packed, { transfer: [packed.buffer] }));
    // 唯一の領土兼中核からの距離を直接計算し、Worker の距離索引と切り離して検証する。
    const distance = (x: number, y: number) => Math.max(x, 100 - y);
    const plan = planMultiSelectExecution(board, 1000, received, baseParams(), distance, distance);
    expect(received[0]).toEqual(cells[0]);
    expect(received[n - 1]).toEqual(cells[n - 1]);
    expect(plan.executable[0]).toMatchObject({ x: 0, y: 99 });
    expect(plan.executable.length).toBe(n);
  }
}, 30000);

it('転送時に色未指定・解除・パレットの両端を区別する', () => {
  const cells = [{ x: 3, y: 4 }, { x: 1, y: 4, colorId: null },
    { x: 2, y: 4, colorId: 0 }, { x: 0, y: 4, colorId: 255 }];
  expect(unpackSelection(packSelection(new Map(cells.map(c => [c.x, c]))))).toStrictEqual(cells);
});

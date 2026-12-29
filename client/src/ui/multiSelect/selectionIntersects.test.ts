import { expect, it, vi } from 'vitest';
import { selectionIntersects } from './selectionIntersects';

it('10万選択で実行中は走査せず、疎な差分は更新点だけを引く', () => {
  const cells = new Map<number, { x: number; y: number }>();
  for (let k = 0; k < 100000; k++) cells.set(k, { x: k % 1000, y: Math.floor(k / 1000) });
  const values = vi.spyOn(cells, 'values'), has = vi.spyOn(cells, 'has');
  for (const n of [65, 300]) {
    const rects = Array.from({ length: n }, (_, x) => ({ minX:x, maxX:x, minY:100, maxY:100 }));
    const start = performance.now();
    let visits = 0;
    for (const c of cells.values()) for (const r of rects) {
      visits++;
      if (c.x === r.minX && c.y === r.minY) throw Error();
    }
    values.mockClear();
    const t = performance.now();
    expect(selectionIntersects(cells, 1000, rects, true, true)).toBe(false);
    expect(selectionIntersects(cells, 1000, rects, false, false)).toBe(false);
    expect(has).not.toHaveBeenCalled();
    expect(selectionIntersects(cells, 1000, rects, true, false)).toBe(false);
    console.log('dirty', visits, t-start, has.mock.calls.length, performance.now()-t);
    expect(has).toHaveBeenCalledTimes(n);
    rects[n-1].minY = 99;
    expect(selectionIntersects(cells, 1000, rects, true, false)).toBe(true);
    expect(values).not.toHaveBeenCalled();
    has.mockClear();
  }
  expect(selectionIntersects(cells, 1000, [
    { minX:0, maxX:999, minY:100, maxY:499 },
    { minX:999, maxX:999, minY:99, maxY:499 }
  ], true, false)).toBe(true);
  expect(values).toHaveBeenCalledTimes(1);
});

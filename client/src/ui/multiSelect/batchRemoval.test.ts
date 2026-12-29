import { expect, it, vi } from 'vitest';
import { batchRemoval } from './batchRemoval';

it.each([100000, 12345])('確定した%d件だけを一度の複製で解除し、遅延結果を次世代に適用しない', count => {
  const cells = Array.from({ length: 100000 }, (_, i) => ({ x:i % 1000, y:Math.floor(i / 1000) }));
  const initial = new Map(cells.map((c, i) => [i, c]));
  const ref = { current: initial }, gen = { current: 1 };
  const publish = vi.fn();
  const remove = batchRemoval(ref, gen, 1000, publish, () => {});
  const t = performance.now();
  for (let i = 0; i < count; i++) remove([cells[i]]);
  console.log('remove', count, performance.now()-t);
  expect(publish).toHaveBeenCalledTimes(1);
  expect(initial.size).toBe(100000);
  expect(ref.current.size).toBe(100000-count);
  expect(Array.from(ref.current.keys())).toEqual(Array.from({ length:100000-count }, (_, i) => i+count));
  gen.current++;
  expect(remove([cells[99999]])).toBe(0);
  ref.current = initial;
  expect(remove([cells[0]])).toBe(0);
});

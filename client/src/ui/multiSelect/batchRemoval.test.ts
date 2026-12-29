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

it('実行中に遅延ACKで復元された同世代の選択を保持して解除を続ける', () => {
  const cells = [0,1,2].map(x => ({ x, y:0 }));
  const ref = { current:new Map(cells.map(c => [c.x,c])) };
  const gen = { current:3 };
  const remove = batchRemoval(ref,gen,3,() => {},() => {});
  remove([cells[0]]);
  const restored = new Map(ref.current).set(0,cells[0]);
  ref.current = restored;
  expect(remove([cells[1]])).toBe(1);
  expect(restored.has(1)).toBe(true);
  expect([...ref.current.keys()]).toEqual([2,0]);
  gen.current++;
  expect(remove([cells[2]])).toBe(0);
});

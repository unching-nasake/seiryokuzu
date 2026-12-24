import { expect, it } from 'vitest';
import { computeFactionLabelAnchors } from '../shared/factionLabels';
import { LogicChunkIndex } from './logicChunkIndex';

it('橋の分断・再結合・滅亡・ID再利用で全量と一致し無関係な勢力を再利用する', () => {
  const index = new LogicChunkIndex();
  const w = 500, h = 100;
  const raw = new Uint8Array(w * h * 8);
  const scratch = { visited: new Uint8Array(w * h), queue: new Int32Array(w * h) };
  const set = (x: number, y: number, fid: number, color = 1) => {
    const off = (y * w + x) * 8;
    const cell = Uint8Array.of(1, color, 1, 0, fid, 0, 0, 0);
    if (index.valid) index.applyCellDelta(x, y, 10, raw, off, cell, 0);
    raw.set(cell, off);
  };
  for (let x = 0; x < 150; x++) {
    set(x, 10, 1);
    if (x < 40 || x > 110) for (let y = 11; y < 30; y++) set(x, y, 1);
  }
  set(499, 99, 3);
  const compute = () => index.computeLabels(raw, w, h, scratch);
  const initial = compute();
  set(1, 10, 1, 4);
  expect(compute()).toBe(initial);
  for (const id of [2, 1, 0, 2, 1]) {
    set(71, 10, id);
    set(72, 10, id);
    const labels = compute();
    expect(labels).toEqual(computeFactionLabelAnchors(raw, w, undefined, undefined, h));
    expect(labels.find(a => a.factionId === 3)).toBe(initial.find(a => a.factionId === 3));
  }
  index.invalidate();
  raw.fill(0);
  expect(compute()).toEqual([]);
});

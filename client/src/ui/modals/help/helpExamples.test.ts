import { DEFAULT_COST_CONFIG } from '../../../shared/multiPaint';
import { expect, it } from 'vitest';
import { buildWarAdjacencyMap, isCellEncircled } from '../../../shared/encirclement';
import { CELL_BYTES } from '../../../shared/protocol';
import { siege, distanceSamples, discountSamples } from './helpExamples';

it.each([
  [siege.closed, true], [siege.gap, false], [siege.core, false],
  [siege.supplied, false], [siege.isolated, true],
] as const)('図解 %j の包囲判定がゲームと一致する', (rows, expected) => {
  const size = rows.length;
  const buf = new Uint8Array(size * size * CELL_BYTES);
  [...rows.join('')].forEach((ch, i) => {
    const offset = i * CELL_BYTES;
    buf[offset] = Number(ch !== '~');
    buf[offset + 2] = Number('ACE'.includes(ch));
    buf[offset + 3] = Number(ch === 'C');
    buf[offset + 4] = ch === 'E' ? 1 : 'AC'.includes(ch) ? 2 : 0;
  });
  expect(isCellEncircled(buf, size, Math.floor(size / 2), size - 2, buildWarAdjacencyMap([[1, 2]]))).toBe(expected);
});

it('距離加算無効・閾値・次の加算境界を反映する', () => {
  expect(distanceSamples({ ...DEFAULT_COST_CONFIG, core_distance_rate: 0 })).toEqual([]);
  expect(distanceSamples({ ...DEFAULT_COST_CONFIG, claim_cost: 3, core_distance_rate: 2 })
    .map(entry => entry.cost)).toEqual([3, 5, 7]);
});

it('割引無効・即時陥落・陥落無効・段階割引を区別する', () => {
  expect(discountSamples(0, 5)).toEqual([]);
  expect(discountSamples(20, 1)).toEqual([]);
  expect(discountSamples(20, 0)).toEqual([{ tick: 0, percent: 20 }]);
  expect(discountSamples(20, 5).map(row => row.percent)).toEqual([0, 5, 10, 20]);
});

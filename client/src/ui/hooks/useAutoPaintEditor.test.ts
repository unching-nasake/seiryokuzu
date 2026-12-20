import { describe, expect, it } from 'vitest';
import { applyAutoPaintCellStrokeToTargets } from './useAutoPaintEditor';

describe('applyAutoPaintCellStrokeToTargets', () => {
  it('新規マス追加・色上書き・同色スキップ・上限到達を正しく判定する', () => {
    const step1 = applyAutoPaintCellStrokeToTargets(
      [],
      [
        { x: 1, y: 2 },
        { x: 3, y: 4 },
      ],
      'paint',
      5,
      2
    );
    expect(step1.changed).toBe(true);
    expect(step1.hitLimit).toBe(false);
    expect(step1.cells).toEqual([
      { x: 1, y: 2, color_id: 5 },
      { x: 3, y: 4, color_id: 5 },
    ]);

    // 同色再塗りは changed=false、上限超過の新規マスは hitLimit=true
    const step2 = applyAutoPaintCellStrokeToTargets(
      step1.cells,
      [
        { x: 1, y: 2 },
        { x: 9, y: 9 },
      ],
      'paint',
      5,
      2
    );
    expect(step2.changed).toBe(false);
    expect(step2.hitLimit).toBe(true);
    expect(step2.cells).toHaveLength(2);

    // 既存マスの色解除（brushCid=null）は上限下でも反映される
    const step3 = applyAutoPaintCellStrokeToTargets(step1.cells, [{ x: 1, y: 2 }], 'paint', null, 2);
    expect(step3.changed).toBe(true);
    expect(step3.cells[0]).toEqual({ x: 1, y: 2 });
  });

  it('remove モードで該当座標のみ削除し、存在しない座標では changed=false を返す', () => {
    const initial = [
      { x: 1, y: 2, color_id: 3 },
      { x: 4, y: 5 },
    ];
    const miss = applyAutoPaintCellStrokeToTargets(initial, [{ x: 9, y: 9 }], 'remove', null);
    expect(miss.changed).toBe(false);
    expect(miss.cells).toHaveLength(2);

    const hit = applyAutoPaintCellStrokeToTargets(initial, [{ x: 1, y: 2 }], 'remove', null);
    expect(hit.changed).toBe(true);
    expect(hit.cells).toEqual([{ x: 4, y: 5 }]);
  });
});

import type { MultiSelectCell } from '../../shared/multiPaint';

// 実行単位で一度だけ編集用Mapを作る。世代が変われば旧結果を適用しない。
export function batchRemoval(
  ref: { current: Map<number, MultiSelectCell> }, generation: { current: number },
  width: number, publish: (next: Map<number, MultiSelectCell>) => void,
  invalidate: () => void
) {
  let current = ref.current;
  const start = generation.current;
  let owned = false;
  return (cells: MultiSelectCell[]) => {
    if (generation.current !== start) return 0;
    // 同世代の遅延結果で未達マスが復元された場合は、その最新版から再開する。
    if (current !== ref.current) {
      current = ref.current;
      owned = false;
    }
    let removed = 0;
    for (const { x, y } of cells) {
      if (x < 0 || x >= width || y < 0) continue;
      const key = y * width + x;
      if (!current.has(key)) continue;
      if (!owned) {
        current = ref.current = new Map(current);
        owned = true;
        publish(current);
      }
      current.delete(key);
      removed++;
    }
    if (removed) invalidate();
    return removed;
  };
}

type Rect = { minX: number; maxX: number; minY: number; maxY: number };
type Cells = ReadonlyMap<number, { x: number; y: number }>;

// 点更新は直接参照し、広い矩形は行ごとの昇順座標から二分探索する。
export function selectionIntersects(
  cells: Cells, width: number, rects: readonly Rect[], active: boolean, running: boolean
): boolean {
  if (!active || running || !cells.size) return false;
  let budget = Math.min(4096, cells.size);
  let rows: Map<number, number[]> | undefined;
  for (const r of rects) {
    const left = Math.max(0, r.minX), right = Math.min(width - 1, r.maxX);
    if (left > right) continue;
    const area = (right - left + 1) * (r.maxY - r.minY + 1);
    if (area <= budget) {
      budget -= area;
      for (let y = r.minY; y <= r.maxY; y++) {
        for (let x = left; x <= right; x++) if (cells.has(y * width + x)) return true;
      }
      continue;
    }
    if (!rows) {
      rows = new Map();
      for (const { x, y } of cells.values()) {
        const row = rows.get(y);
        if (row) row.push(x);
        else rows.set(y, [x]);
      }
      for (const row of rows.values()) row.sort((a, b) => a - b);
    }
    for (let y = r.minY; y <= r.maxY; y++) {
      const row = rows.get(y);
      if (!row) continue;
      let lo = 0, hi = row.length;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (row[mid] < left) lo = mid + 1;
        else hi = mid;
      }
      if (lo < row.length && row[lo] <= right) return true;
    }
  }
  return false;
}

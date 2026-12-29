import type { MultiSelectCell } from './types';

// 大きな選択は座標と色を転送し、メインスレッドでのオブジェクト複製を避ける。
export function packSelection(selection: ReadonlyMap<number, MultiSelectCell>): Int32Array<ArrayBuffer> {
  const data = new Int32Array(selection.size * 3);
  let i = 0;
  for (const cell of selection.values()) {
    data[i++] = cell.x;
    data[i++] = cell.y;
    data[i++] = cell.colorId === undefined ? -2 : cell.colorId ?? -1;
  }
  return data;
}

export function unpackSelection(data: Int32Array): MultiSelectCell[] {
  const cells: MultiSelectCell[] = [];
  for (let i = 0; i < data.length; i += 3) {
    const x = data[i], y = data[i + 1], color = data[i + 2];
    cells.push(color === -2 ? { x, y } : { x, y, colorId: color === -1 ? null : color });
  }
  return cells;
}

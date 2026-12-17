import { cellKey, MAX_MULTI_SELECT_CELLS, MultiSelectCell } from './types';

export interface ClampedRect {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

/** 矩形範囲と盤面の交差領域を返す（盤面外のみの場合は null） */
export function clampRectToBoard(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardWidth: number,
  boardHeight: number = boardWidth
): ClampedRect | null {
  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    !Number.isFinite(x1) ||
    !Number.isFinite(y1) ||
    !Number.isFinite(x2) ||
    !Number.isFinite(y2)
  ) {
    return null;
  }
  const rawMinX = Math.min(x1, x2);
  const rawMaxX = Math.max(x1, x2);
  const rawMinY = Math.min(y1, y2);
  const rawMaxY = Math.max(y1, y2);
  if (rawMaxX < 0 || rawMaxY < 0 || rawMinX >= boardWidth || rawMinY >= boardHeight) {
    return null;
  }
  return {
    minX: Math.max(0, Math.floor(rawMinX)),
    minY: Math.max(0, Math.floor(rawMinY)),
    maxX: Math.min(boardWidth - 1, Math.floor(rawMaxX)),
    maxY: Math.min(boardHeight - 1, Math.floor(rawMaxY)),
  };
}

/** 矩形範囲から未選択セルのみを上限数に達した時点で打ち切って収集する */
export function collectRectAddCells(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardWidth: number,
  existingKeys: ReadonlySet<number> | ReadonlyMap<number, unknown>,
  maxCells = MAX_MULTI_SELECT_CELLS,
  boardHeight: number = boardWidth,
  isSelectableCell?: (x: number, y: number) => boolean
): { cells: MultiSelectCell[]; hitLimit: boolean } {
  const bounds = clampRectToBoard(x1, y1, x2, y2, boardWidth, boardHeight);
  if (!bounds) return { cells: [], hitLimit: false };
  const remain = Math.max(0, maxCells - existingKeys.size);
  const cells: MultiSelectCell[] = [];
  let hitLimit = false;
  for (let y = bounds.minY; y <= bounds.maxY; y++) {
    for (let x = bounds.minX; x <= bounds.maxX; x++) {
      const k = cellKey(x, y, boardWidth);
      if (existingKeys.has(k)) continue;
      if (isSelectableCell && !isSelectableCell(x, y)) continue;
      if (cells.length >= remain) {
        hitLimit = true;
        break;
      }
      cells.push({ x, y });
    }
    if (hitLimit) break;
  }
  return { cells, hitLimit };
}

/** 選択済みセル集合から矩形範囲内のセルを抽出する (O(選択済み件数)) */
export function collectRectRemoveCells(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardWidth: number,
  selectedMap: ReadonlyMap<number, MultiSelectCell>,
  boardHeight: number = boardWidth
): MultiSelectCell[] {
  const bounds = clampRectToBoard(x1, y1, x2, y2, boardWidth, boardHeight);
  if (!bounds || selectedMap.size === 0) return [];
  const cells: MultiSelectCell[] = [];
  for (const c of selectedMap.values()) {
    if (c.x >= bounds.minX && c.x <= bounds.maxX && c.y >= bounds.minY && c.y <= bounds.maxY) {
      cells.push({ x: c.x, y: c.y });
    }
  }
  return cells;
}

/**
 * 矩形範囲の未選択セルを上限まで追加し、既選択の異色セルは上限を消費せず色上書き対象として収集する
 */
export function collectRectUpsertCells(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardWidth: number,
  existingMap: ReadonlyMap<number, MultiSelectCell>,
  targetColorId: number | null,
  maxCells = MAX_MULTI_SELECT_CELLS,
  boardHeight: number = boardWidth,
  isSelectableCell?: (x: number, y: number) => boolean
): { upsertCells: MultiSelectCell[]; addedCount: number; updatedCount: number; hitLimit: boolean } {
  const bounds = clampRectToBoard(x1, y1, x2, y2, boardWidth, boardHeight);
  if (!bounds) {
    return { upsertCells: [], addedCount: 0, updatedCount: 0, hitLimit: false };
  }
  const normColor = typeof targetColorId === 'number' ? targetColorId : null;
  const remain = Math.max(0, maxCells - existingMap.size);
  const upsertCells: MultiSelectCell[] = [];
  const addedKeys = new Set<number>();
  let addedCount = 0;
  let updatedCount = 0;
  let hitLimit = false;

  if (remain > 0) {
    for (let y = bounds.minY; y <= bounds.maxY; y++) {
      for (let x = bounds.minX; x <= bounds.maxX; x++) {
        const k = cellKey(x, y, boardWidth);
        if (existingMap.has(k)) continue;
        if (isSelectableCell && !isSelectableCell(x, y)) continue;
        if (addedCount >= remain) {
          hitLimit = true;
          break;
        }
        addedKeys.add(k);
        upsertCells.push({ x, y, colorId: normColor });
        addedCount += 1;
      }
      if (hitLimit) break;
    }
  } else if (isSelectableCell) {
    // 上限到達時でも海マスなど対象外セルしか未選択に残っていない場合は上限超過とみなさない
    for (let y = bounds.minY; y <= bounds.maxY; y++) {
      for (let x = bounds.minX; x <= bounds.maxX; x++) {
        const k = cellKey(x, y, boardWidth);
        if (existingMap.has(k)) continue;
        if (!isSelectableCell(x, y)) continue;
        hitLimit = true;
        break;
      }
      if (hitLimit) break;
    }
  } else {
    // 既に上限到達時は矩形内に未選択セルが1つでも含まれるかを O(選択件数) で判定する
    const rectArea = (bounds.maxX - bounds.minX + 1) * (bounds.maxY - bounds.minY + 1);
    let insideExistingCount = 0;
    for (const c of existingMap.values()) {
      if (c.x >= bounds.minX && c.x <= bounds.maxX && c.y >= bounds.minY && c.y <= bounds.maxY) {
        insideExistingCount += 1;
      }
    }
    if (rectArea > insideExistingCount) {
      hitLimit = true;
    }
  }

  for (const c of existingMap.values()) {
    if (c.x < bounds.minX || c.x > bounds.maxX || c.y < bounds.minY || c.y > bounds.maxY) {
      continue;
    }
    const k = cellKey(c.x, c.y, boardWidth);
    if (addedKeys.has(k)) continue;
    const prevColor = typeof c.colorId === 'number' ? c.colorId : null;
    if (prevColor !== normColor) {
      upsertCells.push({ x: c.x, y: c.y, colorId: normColor });
      updatedCount += 1;
    }
  }

  return { upsertCells, addedCount, updatedCount, hitLimit };
}

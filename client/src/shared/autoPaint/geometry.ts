import {
  AutoPaintRect,
  AutoPaintTargets,
  CELL_BYTES,
} from '../protocol';
import {
  AutoPaintTargetsSummary,
  calcAutoPaintRectsArea,
  cloneAutoPaintTargets,
  MAX_AUTO_PAINT_UNDO,
  normalizeRectCoords,
  rectsIntersect,
} from './draft';

/** Bresenham アルゴリズムで2点間の全格子点を重複なく列挙する */
export function rasterizeLine(
  x0: number,
  y0: number,
  x1: number,
  y1: number
): Array<{ x: number; y: number }> {
  const pts: Array<{ x: number; y: number }> = [];
  let cx = Math.trunc(x0);
  let cy = Math.trunc(y0);
  const tx = Math.trunc(x1);
  const ty = Math.trunc(y1);
  const dx = Math.abs(tx - cx);
  const dy = Math.abs(ty - cy);
  const sx = cx < tx ? 1 : -1;
  const sy = cy < ty ? 1 : -1;
  let err = dx - dy;

  while (true) {
    pts.push({ x: cx, y: cy });
    if (cx === tx && cy === ty) break;
    const e2 = err * 2;
    if (e2 > -dy) {
      err -= dy;
      cx += sx;
    }
    if (e2 < dx) {
      err += dx;
      cy += sy;
    }
  }
  return pts;
}

/** 指定座標を含む最前面（末尾側）の矩形インデックスを返す（なければ -1） */
export function findTopAutoPaintRectAt(rects: AutoPaintRect[], bx: number, by: number): number {
  for (let i = rects.length - 1; i >= 0; i--) {
    const r = rects[i];
    const x1 = Math.min(r.x1, r.x2);
    const x2 = Math.max(r.x1, r.x2);
    const y1 = Math.min(r.y1, r.y2);
    const y2 = Math.max(r.y1, r.y2);
    if (bx >= x1 && bx <= x2 && by >= y1 && by <= y2) {
      return i;
    }
  }
  return -1;
}

/**
 * 指定座標の自動塗りターゲットを削除する。
 * 個別マスがあれば個別マスだけ削除して終了し（下の矩形を巻き込まない）、
 * 個別マスがなく rectsAllowed !== false の場合のみ最前面の矩形を1件削除する。
 */
export function eraseAutoPaintTargetAt(
  targets: AutoPaintTargets,
  bx: number,
  by: number,
  opts?: { rectsAllowed?: boolean }
): {
  targets: AutoPaintTargets;
  changed: boolean;
  erasedKind: 'cell' | 'rect' | null;
  erasedRectIndex: number;
} {
  if (targets.cells.some((c) => c.x === bx && c.y === by)) {
    return {
      targets: {
        ...targets,
        rects: targets.rects,
        cells: targets.cells.filter((c) => !(c.x === bx && c.y === by)),
      },
      changed: true,
      erasedKind: 'cell',
      erasedRectIndex: -1,
    };
  }

  if (opts?.rectsAllowed !== false) {
    const hitIdx = findTopAutoPaintRectAt(targets.rects, bx, by);
    if (hitIdx >= 0) {
      return {
        targets: {
          ...targets,
          rects: targets.rects.filter((_, idx) => idx !== hitIdx),
          cells: targets.cells,
        },
        changed: true,
        erasedKind: 'rect',
        erasedRectIndex: hitIdx,
      };
    }
  }

  return {
    targets,
    changed: false,
    erasedKind: null,
    erasedRectIndex: -1,
  };
}

/** 矩形配列の要素順序を移動した新しい配列を返す */
export function reorderAutoPaintRect(
  rects: AutoPaintRect[],
  fromIdx: number,
  toIdx: number
): AutoPaintRect[] {
  if (
    fromIdx < 0 ||
    fromIdx >= rects.length ||
    toIdx < 0 ||
    toIdx >= rects.length ||
    fromIdx === toIdx
  ) {
    return rects;
  }
  const next = rects.slice();
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

/**
 * 同一座標矩形の上書き・追加を行う。
 * 既存矩形の後続に交差する矩形がある場合は最前面（末尾）へ移動して優先順位を保つ。
 */
export function upsertAutoPaintRect(
  rects: AutoPaintRect[],
  nextRect: AutoPaintRect
): {
  rects: AutoPaintRect[];
  status: 'added' | 'updated' | 'unchanged';
  selectedIndex: number;
  movedToFront: boolean;
} {
  const nb = normalizeRectCoords(nextRect);
  const normRect: AutoPaintRect = {
    x1: nb.x1,
    y1: nb.y1,
    x2: nb.x2,
    y2: nb.y2,
    ...(typeof nextRect.color_id === 'number' ? { color_id: nextRect.color_id } : {}),
  };
  const existingIdx = rects.findIndex((r) => {
    const rb = normalizeRectCoords(r);
    return rb.x1 === nb.x1 && rb.y1 === nb.y1 && rb.x2 === nb.x2 && rb.y2 === nb.y2;
  });
  if (existingIdx < 0) {
    return {
      rects: [...rects, normRect],
      status: 'added',
      selectedIndex: rects.length,
      movedToFront: false,
    };
  }
  const prevCid = rects[existingIdx].color_id ?? null;
  const nextCid = normRect.color_id ?? null;
  let occludedByLater = false;
  for (let i = existingIdx + 1; i < rects.length; i++) {
    if (rectsIntersect(nb, normalizeRectCoords(rects[i]))) {
      occludedByLater = true;
      break;
    }
  }
  if (occludedByLater) {
    const nextRects = [...rects.filter((_, i) => i !== existingIdx), normRect];
    return {
      rects: nextRects,
      status: 'updated',
      selectedIndex: nextRects.length - 1,
      movedToFront: true,
    };
  }
  if (prevCid === nextCid) {
    return {
      rects,
      status: 'unchanged',
      selectedIndex: existingIdx,
      movedToFront: false,
    };
  }
  return {
    rects: rects.map((r, i) => (i === existingIdx ? normRect : r)),
    status: 'updated',
    selectedIndex: existingIdx,
    movedToFront: false,
  };
}

/** Undo スタックへディープコピーしたスナップショットを追加し、最大件数に収める */
export function pushAutoPaintUndo(
  stack: AutoPaintTargets[],
  snapshot: AutoPaintTargets,
  maxLen: number = MAX_AUTO_PAINT_UNDO
): AutoPaintTargets[] {
  const cloned = cloneAutoPaintTargets(snapshot);
  const next = [...stack, cloned];
  if (next.length > maxLen) {
    return next.slice(next.length - maxLen);
  }
  return next;
}

/**
 * サーバー側 AutoPaintMode::Targeted と同じ優先順位（個別マス末尾→先頭、次に矩形末尾→先頭）で
 * 重複排除しつつターゲット内の陸地・海域・各アクション対象マス数を集計する。
 */
export function summarizeAutoPaintTargets(params: {
  targets: AutoPaintTargets;
  rawCells: Uint8Array | null;
  boardWidth: number;
  boardHeight: number;
  myFactionId: number;
  warFactionIds: ReadonlySet<number>;
  maxLayers: number;
  targetLayers: number;
  canRecolor: boolean;
}): AutoPaintTargetsSummary {
  const {
    targets,
    rawCells,
    myFactionId,
    warFactionIds,
    maxLayers,
    targetLayers,
    canRecolor,
  } = params;
  const boardWidth = params.boardWidth;
  const boardHeight = params.boardHeight;

  const rectAreaTotal = calcAutoPaintRectsArea(targets.rects);
  const effectiveLimit = targetLayers === 0 ? maxLayers : Math.min(targetLayers, maxLayers);

  let landCells = 0;
  let seaCells = 0;
  let actionableExpand = 0;
  let actionableReinforce = 0;
  let actionableRecolor = 0;
  let nonWarEnemyCells = 0;
  let alreadyDoneCells = 0;

  if (boardWidth <= 0 || boardHeight <= 0) {
    return {
      rectAreaTotal,
      uniqueCells: 0,
      landCells: 0,
      seaCells: 0,
      actionableExpand: 0,
      actionableReinforce: 0,
      actionableRecolor: 0,
      nonWarEnemyCells: 0,
      alreadyDoneCells: 0,
    };
  }

  const seen = new Set<number>();

  const classifyCell = (x: number, y: number, desiredColor: number | null) => {
    if (!rawCells) return;
    const off = (y * boardWidth + x) * CELL_BYTES;
    if (off + 5 >= rawCells.length) return;
    const terrain = rawCells[off] & 1;
    if (terrain !== 1) {
      seaCells += 1;
      return;
    }
    landCells += 1;
    const colorId = rawCells[off + 1] & 0xff;
    const layers = rawCells[off + 2];
    const factionId = rawCells[off + 4] | (rawCells[off + 5] << 8);

    if (myFactionId > 0 && factionId === myFactionId) {
      // 対象内の層数だけで候補を数え、補給の連結探索はTick側に任せる。
      const needsReinforce = layers < effectiveLimit;
      const needsRecolor = canRecolor && desiredColor !== null && colorId !== desiredColor;
      if (needsReinforce) actionableReinforce += 1;
      if (needsRecolor) actionableRecolor += 1;
      if (!needsReinforce && !needsRecolor) alreadyDoneCells += 1;
    } else if (factionId === 0 || (myFactionId > 0 && warFactionIds.has(factionId))) {
      actionableExpand += 1;
    } else {
      nonWarEnemyCells += 1;
    }
  };

  for (let i = targets.cells.length - 1; i >= 0; i--) {
    const c = targets.cells[i];
    if (c.x < 0 || c.y < 0 || c.x >= boardWidth || c.y >= boardHeight) continue;
    const key = c.y * boardWidth + c.x;
    if (seen.has(key)) continue;
    seen.add(key);
    classifyCell(c.x, c.y, typeof c.color_id === 'number' ? c.color_id : null);
  }

  for (let i = targets.rects.length - 1; i >= 0; i--) {
    const r = targets.rects[i];
    const x1 = Math.max(0, Math.min(r.x1, r.x2));
    const x2 = Math.min(boardWidth - 1, Math.max(r.x1, r.x2));
    const y1 = Math.max(0, Math.min(r.y1, r.y2));
    const y2 = Math.min(boardHeight - 1, Math.max(r.y1, r.y2));
    if (x1 > x2 || y1 > y2) continue;
    const desired = typeof r.color_id === 'number' ? r.color_id : null;
    for (let y = y1; y <= y2; y++) {
      for (let x = x1; x <= x2; x++) {
        const key = y * boardWidth + x;
        if (seen.has(key)) continue;
        seen.add(key);
        classifyCell(x, y, desired);
      }
    }
  }

  return {
    rectAreaTotal,
    uniqueCells: seen.size,
    landCells,
    seaCells,
    actionableExpand,
    actionableReinforce,
    actionableRecolor,
    nonWarEnemyCells,
    alreadyDoneCells,
  };
}

export interface DirtyBoardRect {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

/**
 * 盤面差分矩形群が自動塗りの対象範囲（矩形または個別セル）と交差し得るかを判定する。
 * 境界が不正・空の場合は安全側（再集計する）として `true` を返す。
 */
export function autoPaintTargetsIntersectDirtyRects(
  targets: AutoPaintTargets | null | undefined,
  dirtyRects: ReadonlyArray<DirtyBoardRect> | null | undefined
): boolean {
  if (!dirtyRects || dirtyRects.length === 0) return true;
  if (!targets) return true;
  if (targets.rects.length === 0 && targets.cells.length === 0) return false;
  for (let i = 0; i < dirtyRects.length; i++) {
    const d = dirtyRects[i];
    if (
      !Number.isFinite(d.minX) ||
      !Number.isFinite(d.minY) ||
      !Number.isFinite(d.maxX) ||
      !Number.isFinite(d.maxY) ||
      d.minX > d.maxX ||
      d.minY > d.maxY
    ) {
      return true;
    }
    for (let j = 0; j < targets.rects.length; j++) {
      const r = targets.rects[j];
      const rx1 = Math.min(r.x1, r.x2);
      const rx2 = Math.max(r.x1, r.x2);
      const ry1 = Math.min(r.y1, r.y2);
      const ry2 = Math.max(r.y1, r.y2);
      if (d.minX <= rx2 && d.maxX >= rx1 && d.minY <= ry2 && d.maxY >= ry1) {
        return true;
      }
    }
    for (let j = 0; j < targets.cells.length; j++) {
      const c = targets.cells[j];
      if (c.x >= d.minX && c.x <= d.maxX && c.y >= d.minY && c.y <= d.maxY) {
        return true;
      }
    }
  }
  return false;
}

/**
 * 指定矩形範囲内に含まれる自勢力・陸地マスの総数を返す
 */
export function countOwnedCellsInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  boardHeight: number = boardWidth
): number {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    myFactionId <= 0 ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return 0;
  }
  const ix1 = Math.trunc(x1);
  const iy1 = Math.trunc(y1);
  const ix2 = Math.trunc(x2);
  const iy2 = Math.trunc(y2);
  const rx1 = Math.max(0, Math.min(ix1, ix2));
  const rx2 = Math.min(boardWidth - 1, Math.max(ix1, ix2));
  const ry1 = Math.max(0, Math.min(iy1, iy2));
  const ry2 = Math.min(boardHeight - 1, Math.max(iy1, iy2));
  if (rx1 > rx2 || ry1 > ry2) return 0;

  let count = 0;
  for (let y = ry1; y <= ry2; y++) {
    const rowBase = y * boardWidth;
    for (let x = rx1; x <= rx2; x++) {
      const off = (rowBase + x) * CELL_BYTES;
      if ((rawCells[off] & 1) !== 1) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid === myFactionId) {
        count += 1;
      }
    }
  }
  return count;
}

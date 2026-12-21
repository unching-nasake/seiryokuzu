import {
  AutoPaintRect,
  AutoPaintTargets,
  CELL_BYTES,
  PALETTE_SIZE,
} from '../protocol';
import {
  areAutoPaintTargetsEqual,
  AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA,
  AutoPaintCaptureColorMode,
  AutoPaintCaptureLimitReason,
  CaptureAutoPaintTargetsFromSnapshotParams,
  CaptureAutoPaintTargetsResult,
  MAX_AUTO_PAINT_CELLS,
  MAX_AUTO_PAINT_CLUSTER_SCAN_CELLS,
  MAX_AUTO_PAINT_RECTS,
  MAX_AUTO_PAINT_TOTAL_CELLS,
  NormalizedRectBounds,
  normalizeRectCoords,
  OwnedColorGridSnapshot,
  RawOwnedClusterScan,
  RawOwnedRectScan,
  rectsIntersect,
} from './draft';



function rectCoordKey(x1: number, y1: number, x2: number, y2: number): string {
  return `${x1},${y1},${x2},${y2}`;
}

function makeCaptureRect(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  color: number,
  colorMode: AutoPaintCaptureColorMode
): AutoPaintRect {
  return colorMode === 'faction'
    ? { x1, y1, x2, y2 }
    : { x1, y1, x2, y2, color_id: color };
}

function findExactAutoPaintRectIndex(
  rects: readonly NormalizedRectBounds[],
  x1: number,
  y1: number,
  x2: number,
  y2: number
): number {
  for (let i = 0; i < rects.length; i++) {
    const r = rects[i];
    if (r.x1 === x1 && r.y1 === y1 && r.x2 === x2 && r.y2 === y2) {
      return i;
    }
  }
  return -1;
}

/**
 * 選択矩形内の自勢力・陸地マスの色グリッドを生バッファのまま高速スキャンする。
 * SeqLock スナップショット読み取り内では最小限の読み取りだけを行い、トリミングはロック外へ逃がす。
 */
export function scanOwnedColorsInRect(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  colorMode: AutoPaintCaptureColorMode = 'colors',
  boardHeight: number = boardWidth
): RawOwnedRectScan | null {
  if (
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    myFactionId <= 0 ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return null;
  }

  const ix1 = Math.trunc(x1);
  const iy1 = Math.trunc(y1);
  const ix2 = Math.trunc(x2);
  const iy2 = Math.trunc(y2);
  const rx1 = Math.max(0, Math.min(ix1, ix2));
  const rx2 = Math.min(boardWidth - 1, Math.max(ix1, ix2));
  const ry1 = Math.max(0, Math.min(iy1, iy2));
  const ry2 = Math.min(boardHeight - 1, Math.max(iy1, iy2));
  if (rx1 > rx2 || ry1 > ry2) return null;

  const rw = rx2 - rx1 + 1;
  const rh = ry2 - ry1 + 1;
  const rawBuf = new Int16Array(rw * rh);
  rawBuf.fill(-1);

  let capturedCells = 0;
  let minX = boardWidth;
  let minY = boardHeight;
  let maxX = -1;
  let maxY = -1;

  for (let y = ry1; y <= ry2; y++) {
    const rowBase = y * boardWidth;
    const localRow = (y - ry1) * rw;
    for (let x = rx1; x <= rx2; x++) {
      const off = (rowBase + x) * CELL_BYTES;
      if ((rawCells[off] & 1) !== 1) continue;
      const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (fid !== myFactionId) continue;
      rawBuf[localRow + (x - rx1)] = colorMode === 'faction' ? 0 : (rawCells[off + 1] & 0xff);
      capturedCells += 1;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
  }

  if (capturedCells === 0) return null;
  return { rx1, ry1, rw, rh, capturedCells, minX, minY, maxX, maxY, rawBuf };
}

/**
 * scanOwnedColorsInRect の生スキャン結果を外接矩形サイズへトリミングする（SeqLock 外で実行）。
 */
export function trimOwnedColorGrid(scan: RawOwnedRectScan | null): OwnedColorGridSnapshot | null {
  if (!scan || scan.capturedCells === 0) return null;
  const { rx1, ry1, rw, rh, capturedCells, minX, minY, maxX, maxY, rawBuf } = scan;
  const width = maxX - minX + 1;
  const height = maxY - minY + 1;
  let colors: Int16Array;
  if (width === rw && height === rh) {
    colors = rawBuf;
  } else {
    colors = new Int16Array(width * height);
    const xOff = minX - rx1;
    for (let y = 0; y < height; y++) {
      const srcStart = (minY - ry1 + y) * rw + xOff;
      colors.set(rawBuf.subarray(srcStart, srcStart + width), y * width);
    }
  }
  return { minX, minY, width, height, capturedCells, colors };
}

/**
 * 開始座標から8近傍で陸続きの自勢力領土クラスタと色を収集する（SeqLock 内での軽量読み取り用）。
 */
export function scanOwnedClusterCells(
  rawCells: Uint8Array,
  boardWidth: number,
  myFactionId: number,
  startX: number,
  startY: number,
  colorMode: AutoPaintCaptureColorMode = 'colors',
  maxCells: number = MAX_AUTO_PAINT_CLUSTER_SCAN_CELLS,
  boardHeight: number = boardWidth
): RawOwnedClusterScan | null {
  if (
    myFactionId <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    startX < 0 ||
    startY < 0 ||
    startX >= boardWidth ||
    startY >= boardHeight
  ) {
    return null;
  }
  const total = boardWidth * boardHeight;
  if (rawCells.length < total * CELL_BYTES) return null;

  const ix = Math.trunc(startX);
  const iy = Math.trunc(startY);
  const startKey = iy * boardWidth + ix;
  const startOff = startKey * CELL_BYTES;
  if ((rawCells[startOff] & 1) !== 1) return null;
  const startFid = rawCells[startOff + 4] | (rawCells[startOff + 5] << 8);
  if (startFid !== myFactionId) return null;

  const limit = Math.max(1, Math.trunc(maxCells));
  const visited = new Uint8Array(total);
  visited[startKey] = 1;
  const keys: number[] = [startKey];
  const colorList: number[] = [colorMode === 'faction' ? 0 : (rawCells[startOff + 1] & 0xff)];
  let minX = ix;
  let maxX = ix;
  let minY = iy;
  let maxY = iy;
  let head = 0;
  let truncated = false;

  bfs: while (head < keys.length) {
    const key = keys[head++];
    const y = Math.floor(key / boardWidth);
    const x = key - y * boardWidth;
    const bx1 = Math.max(0, x - 1);
    const bx2 = Math.min(boardWidth - 1, x + 1);
    const by1 = Math.max(0, y - 1);
    const by2 = Math.min(boardHeight - 1, y + 1);
    for (let ny = by1; ny <= by2; ny++) {
      const rowBase = ny * boardWidth;
      for (let nx = bx1; nx <= bx2; nx++) {
        const nKey = rowBase + nx;
        if (visited[nKey] !== 0) continue;
        const off = nKey * CELL_BYTES;
        if ((rawCells[off] & 1) !== 1) continue;
        const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (fid === myFactionId) {
          if (keys.length >= limit) {
            truncated = true;
            break bfs;
          }
          visited[nKey] = 1;
          keys.push(nKey);
          colorList.push(colorMode === 'faction' ? 0 : (rawCells[off + 1] & 0xff));
          if (nx < minX) minX = nx;
          if (nx > maxX) maxX = nx;
          if (ny < minY) minY = ny;
          if (ny > maxY) maxY = ny;
        }
      }
    }
  }

  return {
    keys,
    colors: Uint8Array.from(colorList),
    boardWidth,
    boardHeight,
    minX,
    minY,
    maxX,
    maxY,
    truncated,
  };
}

/**
 * 塊スキャン結果から OwnedColorGridSnapshot を構築する（SeqLock 外で実行）。
 */
export function buildOwnedColorGridFromClusterScan(
  scan: RawOwnedClusterScan | null
): OwnedColorGridSnapshot | null {
  if (!scan || scan.keys.length === 0) return null;
  const { keys, colors: scannedColors, minX, minY, maxX, maxY } = scan;
  const stride = scan.boardWidth;
  const width = maxX - minX + 1;
  const height = maxY - minY + 1;
  const colors = new Int16Array(width * height);
  colors.fill(-1);
  for (let i = 0; i < keys.length; i++) {
    const k = keys[i];
    const y = Math.floor(k / stride);
    const x = k - y * stride;
    colors[(y - minY) * width + (x - minX)] = scannedColors[i];
  }
  return {
    minX,
    minY,
    width,
    height,
    capturedCells: keys.length,
    colors,
  };
}

/**
 * 抽出済みの自勢力色スナップショットから同色矩形圧縮＋個別マス展開を行い、
 * 既存ターゲットへ追加・上書きマージする（盤面参照・SeqLock 不要の純粋計算）。
 */
export function captureAutoPaintTargetsFromSnapshot(
  params: CaptureAutoPaintTargetsFromSnapshotParams
): CaptureAutoPaintTargetsResult {
  const {
    existingTargets,
    snapshot,
    colorMode = 'colors',
    mergeMode = 'merge',
    replaceBounds = null,
    maxRects = MAX_AUTO_PAINT_RECTS,
    maxTotalCells = MAX_AUTO_PAINT_TOTAL_CELLS,
    maxCells = MAX_AUTO_PAINT_CELLS,
  } = params;

  if (!snapshot || snapshot.capturedCells === 0) {
    return {
      targets: existingTargets,
      capturedCells: 0,
      truncatedCells: 0,
      generatedRects: 0,
      generatedCells: 0,
      limitReason: null,
      changed: false,
    };
  }

  const { minX, minY, width: w, height: h, capturedCells, colors: initialGrid } = snapshot;
  const maxX = minX + w - 1;
  const maxY = minY + h - 1;
  const normReplaceBounds = replaceBounds ? normalizeRectCoords(replaceBounds) : null;
  const isInReplaceBounds = (x: number, y: number): boolean =>
    normReplaceBounds !== null &&
    x >= normReplaceBounds.x1 &&
    x <= normReplaceBounds.x2 &&
    y >= normReplaceBounds.y1 &&
    y <= normReplaceBounds.y2;
  const isRectInsideReplaceBounds = (b: NormalizedRectBounds): boolean =>
    normReplaceBounds !== null &&
    b.x1 >= normReplaceBounds.x1 &&
    b.x2 <= normReplaceBounds.x2 &&
    b.y1 >= normReplaceBounds.y1 &&
    b.y2 <= normReplaceBounds.y2;

  const isCapturedCoord = (x: number, y: number): boolean =>
    x >= minX &&
    x <= maxX &&
    y >= minY &&
    y <= maxY &&
    initialGrid[(y - minY) * w + (x - minX)] >= 0;

  let outsideExistingCount = 0;
  for (const c of existingTargets.cells) {
    if (mergeMode === 'replace' && isInReplaceBounds(c.x, c.y)) continue;
    if (!isCapturedCoord(c.x, c.y)) {
      outsideExistingCount += 1;
    }
  }
  const cellBudget = Math.max(0, maxCells - outsideExistingCount);

  const canExpandSmallRectToNormalArea = (
    b: NormalizedRectBounds,
    expectedVal: number
  ): boolean => {
    const isUniformSpanRow = (yy: number, xStart: number, xEnd: number): boolean => {
      const lRow = (yy - minY) * w;
      for (let xx = xStart; xx <= xEnd; xx++) {
        if (initialGrid[lRow + (xx - minX)] !== expectedVal) return false;
      }
      return true;
    };
    const isUniformSpanCol = (xx: number, yStart: number, yEnd: number): boolean => {
      const lx = xx - minX;
      for (let yy = yStart; yy <= yEnd; yy++) {
        if (initialGrid[(yy - minY) * w + lx] !== expectedVal) return false;
      }
      return true;
    };

    // パターン1: 横に伸ばしてから縦に伸ばす
    let lx1 = b.x1;
    while (lx1 > minX && isUniformSpanCol(lx1 - 1, b.y1, b.y2)) lx1 -= 1;
    let lx2 = b.x2;
    while (lx2 < maxX && isUniformSpanCol(lx2 + 1, b.y1, b.y2)) lx2 += 1;
    let ly1 = b.y1;
    while (ly1 > minY && isUniformSpanRow(ly1 - 1, lx1, lx2)) ly1 -= 1;
    let ly2 = b.y2;
    while (ly2 < maxY && isUniformSpanRow(ly2 + 1, lx1, lx2)) ly2 += 1;
    if ((lx2 - lx1 + 1) * (ly2 - ly1 + 1) >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA) {
      return true;
    }

    // パターン2: 縦に伸ばしてから横に伸ばす
    let vy1 = b.y1;
    while (vy1 > minY && isUniformSpanRow(vy1 - 1, b.x1, b.x2)) vy1 -= 1;
    let vy2 = b.y2;
    while (vy2 < maxY && isUniformSpanRow(vy2 + 1, b.x1, b.x2)) vy2 += 1;
    let vx1 = b.x1;
    while (vx1 > minX && isUniformSpanCol(vx1 - 1, vy1, vy2)) vx1 -= 1;
    let vx2 = b.x2;
    while (vx2 < maxX && isUniformSpanCol(vx2 + 1, vy1, vy2)) vx2 += 1;
    return (vx2 - vx1 + 1) * (vy2 - vy1 + 1) >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA;
  };

  interface RectEntry {
    rect: AutoPaintRect;
    x1: number;
    y1: number;
    x2: number;
    y2: number;
    origIdx: number;
    fromThisCapture: boolean;
  }

  const runCapture = (
    allowLayeredBase: boolean,
    keepExistingRects = false
  ): { result: CaptureAutoPaintTargetsResult; usedLayeredBase: boolean; releasedRects: boolean } => {
  // 再圧縮でも矩形を探索できるよう、走査上限は各パスに適用する。
  let remainingScanCells = 12_000_000;
  const grid = new Int16Array(initialGrid.length);
  for (let i = 0; i < initialGrid.length; i++) {
    const v = initialGrid[i];
    grid[i] = v < 0 ? -1 : colorMode === 'faction' ? 0 : v;
  }

  const rectEntries: RectEntry[] = [];
  const releasedOrigIdxByCoord = new Map<string, number>();
  const keptCoveredBounds: NormalizedRectBounds[] = [];
  const existingNormBounds = existingTargets.rects.map(normalizeRectCoords);

  for (let i = 0; i < existingTargets.rects.length; i++) {
    const r = existingTargets.rects[i];
    const b = existingNormBounds[i];
    const key = rectCoordKey(b.x1, b.y1, b.x2, b.y2);
    if (mergeMode === 'replace' && isRectInsideReplaceBounds(b)) {
      releasedOrigIdxByCoord.set(key, i);
      continue;
    }
    if (!keepExistingRects && b.x1 >= minX && b.x2 <= maxX && b.y1 >= minY && b.y2 <= maxY) {
      let covered = true;
      let uniformColor = -1;
      let mixedColors = false;
      for (let yy = b.y1; yy <= b.y2 && covered; yy++) {
        const lRow = (yy - minY) * w;
        for (let xx = b.x1; xx <= b.x2; xx++) {
          const val = grid[lRow + (xx - minX)];
          if (val < 0) {
            covered = false;
            break;
          }
          if (uniformColor < 0) {
            uniformColor = val;
          } else if (val !== uniformColor) {
            mixedColors = true;
          }
        }
      }
      if (covered) {
        const area = (b.x2 - b.x1 + 1) * (b.y2 - b.y1 + 1);
        const origColor = typeof r.color_id === 'number' ? r.color_id : null;
        const expectedColor = colorMode === 'faction' ? null : mixedColors ? null : uniformColor;
        const colorMatches = !mixedColors && origColor === expectedColor;
        const expandableSmallRect =
          area < AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA &&
          colorMatches &&
          uniformColor >= 0 &&
          canExpandSmallRectToNormalArea(b, colorMode === 'faction' ? 0 : uniformColor);
        // 今回全域を覆える既存矩形は事前解放して上限枠・面積の圧迫や分割破壊を防ぐ（統合余地のない極小単色一致矩形のみ保持）
        if (
          area >= AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA ||
          !colorMatches ||
          expandableSmallRect
        ) {
          releasedOrigIdxByCoord.set(key, i);
          continue;
        }
        let occludedLater = false;
        for (let j = i + 1; j < existingNormBounds.length; j++) {
          if (rectsIntersect(b, existingNormBounds[j])) {
            occludedLater = true;
            break;
          }
        }
        if (!occludedLater) {
          keptCoveredBounds.push(b);
        }
      }
    }
    rectEntries.push({
      rect: { ...r },
      x1: b.x1,
      y1: b.y1,
      x2: b.x2,
      y2: b.y2,
      origIdx: i,
      fromThisCapture: false,
    });
  }

  let rectAreaUsed = rectEntries.reduce(
    (sum, e) => sum + (e.x2 - e.x1 + 1) * (e.y2 - e.y1 + 1),
    0
  );
  let remainingUncovered = capturedCells;
  for (const kb of keptCoveredBounds) {
    for (let yy = kb.y1 - minY; yy <= kb.y2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = kb.x1 - minX; xx <= kb.x2 - minX; xx++) {
        if (grid[lRow + xx] >= 0) {
          grid[lRow + xx] = -1;
          remainingUncovered -= 1;
        }
      }
    }
  }
  let generatedRects = 0;

  // 疎グリッド高速化のため、各行の未カバー列範囲と有効行範囲を追跡する
  const rowMinC = new Int32Array(h);
  const rowMaxC = new Int32Array(h);
  // 疎な行は空白列を飛ばす。矩形を取り除くたびに同じ配列を詰め直す。
  const columns = sparse ? Array.from({ length: h }, (): number[] => []) : null;
  let activeMinR = h;
  let activeMaxR = -1;
  for (let r = 0; r < h; r++) {
    const rowOff = r * w;
    let mn = w;
    let mx = -1;
    for (let c = 0; c < w; c++) {
      if (grid[rowOff + c] >= 0) {
        columns?.[r].push(c);
        if (c < mn) mn = c;
        mx = c;
      }
    }
    rowMinC[r] = mn;
    rowMaxC[r] = mx;
    if (mn <= mx) {
      if (r < activeMinR) activeMinR = r;
      activeMaxR = r;
    }
  }

  const updateRowBounds = (rStart: number, rEnd: number) => {
    for (let r = rStart; r <= rEnd; r++) {
      const rowOff = r * w;
      if (columns) {
        const row = columns[r];
        let size = 0;
        for (const c of row) {
          if (grid[rowOff + c] >= 0) row[size++] = c;
        }
        row.length = size;
        rowMinC[r] = row[0] ?? w;
        rowMaxC[r] = row[size - 1] ?? -1;
        continue;
      }
      const prevMin = rowMinC[r];
      const prevMax = rowMaxC[r];
      if (prevMin > prevMax) continue;
      let mn = w;
      let mx = -1;
      for (let c = prevMin; c <= prevMax; c++) {
        if (grid[rowOff + c] >= 0) {
          if (c < mn) mn = c;
          mx = c;
        }
      }
      rowMinC[r] = mn;
      rowMaxC[r] = mx;
    }
    while (activeMinR <= activeMaxR && rowMinC[activeMinR] > rowMaxC[activeMinR]) {
      activeMinR += 1;
    }
    while (activeMaxR >= activeMinR && rowMinC[activeMaxR] > rowMaxC[activeMaxR]) {
      activeMaxR -= 1;
    }
  };

  const heights = new Int32Array(w);
  const anyHeights = allowLayeredBase && colorMode === 'colors' ? new Int32Array(w) : null;
  const colorCounts = allowLayeredBase && colorMode === 'colors' ? new Int32Array(PALETTE_SIZE) : null;
  const stackIdx = new Int32Array(w + 1);
  const stackH = new Int32Array(w + 1);
  let usedLayeredBase = false;

  const hasIntersectingEntryAfter = (idx: number, bounds: NormalizedRectBounds): boolean => {
    for (let j = idx + 1; j < rectEntries.length; j++) {
      if (rectsIntersect(bounds, rectEntries[j])) {
        return true;
      }
    }
    return false;
  };

  const tryReplaceExactExistingRect = (minArea: number): boolean => {
    let bestIdx = -1;
    let bestArea = 0;
    let bestColor = -1;
    let bx1 = 0;
    let by1 = 0;
    let bx2 = 0;
    let by2 = 0;

    for (let i = 0; i < rectEntries.length; i++) {
      const r = rectEntries[i];
      if (r.x1 < minX || r.x2 > maxX || r.y1 < minY || r.y2 > maxY) continue;
      const area = (r.x2 - r.x1 + 1) * (r.y2 - r.y1 + 1);
      if (area < minArea || area <= bestArea) continue;

      let uniformColor = -1;
      let valid = true;
      for (let yy = r.y1; yy <= r.y2 && valid; yy++) {
        const lRow = (yy - minY) * w;
        for (let xx = r.x1; xx <= r.x2; xx++) {
          const val = grid[lRow + (xx - minX)];
          if (val < 0) {
            valid = false;
            break;
          }
          if (uniformColor < 0) {
            uniformColor = val;
          } else if (val !== uniformColor) {
            valid = false;
            break;
          }
        }
      }
      if (valid && uniformColor >= 0) {
        bestIdx = i;
        bestArea = area;
        bestColor = uniformColor;
        bx1 = r.x1;
        by1 = r.y1;
        bx2 = r.x2;
        by2 = r.y2;
      }
    }

    if (bestIdx < 0) return false;
    const newRect = makeCaptureRect(bx1, by1, bx2, by2, bestColor, colorMode);
    const targetBounds: NormalizedRectBounds = { x1: bx1, y1: by1, x2: bx2, y2: by2 };
    if (hasIntersectingEntryAfter(bestIdx, targetBounds)) {
      rectEntries.splice(bestIdx, 1);
      rectEntries.push({
        rect: newRect,
        ...targetBounds,
        origIdx: -1,
        fromThisCapture: true,
      });
    } else {
      rectEntries[bestIdx] = {
        rect: newRect,
        ...targetBounds,
        origIdx: rectEntries[bestIdx].origIdx,
        fromThisCapture: true,
      };
    }
    generatedRects += 1;
    for (let yy = by1 - minY; yy <= by2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = bx1 - minX; xx <= bx2 - minX; xx++) {
        grid[lRow + xx] = -1;
      }
    }
    updateRowBounds(by1 - minY, by2 - minY);
    remainingUncovered -= bestArea;
    return true;
  };

  let rectStopReason: AutoPaintCaptureLimitReason = null;

  while (remainingUncovered > 0) {
    const minArea =
      remainingUncovered > cellBudget ? 2 : AUTO_PAINT_CAPTURE_NORMAL_MIN_RECT_AREA;
    const remainingRectSlots = maxRects - rectEntries.length;
    const remainingRectArea = maxTotalCells - rectAreaUsed;

    if (remainingRectSlots <= 0 || remainingRectArea < minArea) {
      if (!tryReplaceExactExistingRect(minArea)) {
        rectStopReason = remainingRectSlots <= 0 ? 'rects' : 'area';
        break;
      }
      continue;
    }

    let bestArea = 0;
    let bestX1 = 0;
    let bestY1 = 0;
    let bestX2 = 0;
    let bestY2 = 0;
    let bestColor = -1;

    let scanCells = 0;
    for (let r = activeMinR; r <= activeMaxR; r++) {
      scanCells += columns ? columns[r].length : Math.max(0, rowMaxC[r] - rowMinC[r] + 1);
    }
    if (scanCells > remainingScanCells) break;
    remainingScanCells -= scanCells;

    let anyBestArea = 0;
    let anyBestX1 = 0;
    let anyBestY1 = 0;
    let anyBestX2 = 0;
    let anyBestY2 = 0;

    for (let r = activeMinR; r <= activeMaxR; r++) {
      const cMin = rowMinC[r];
      const cMax = rowMaxC[r];
      if (cMin > cMax) continue;

      const rowOff = r * w;
      const row = columns?.[r];
      const count = row ? row.length : cMax - cMin + 1;
      for (let k = 0; k < count; k++) {
        const c = row ? row[k] : cMin + k;
        const val = grid[rowOff + c];
        if (val < 0) {
          heights[c] = 0;
          if (anyHeights) anyHeights[c] = 0;
        } else {
          if (r > 0 && grid[(r - 1) * w + c] === val) {
            heights[c] += 1;
          } else {
            heights[c] = 1;
          }
          if (anyHeights) {
            if (r > 0 && grid[(r - 1) * w + c] >= 0) {
              anyHeights[c] += 1;
            } else {
              anyHeights[c] = 1;
            }
          }
        }
      }

      // 1. 純単色矩形の最大面積探索
      let c = cMin;
      let cursor = 0;
      while (c <= cMax) {
        if (row) c = row[cursor];
        const color = grid[rowOff + c];
        if (color < 0) {
          c += 1;
          continue;
        }
        const segL = c;
        while (c + 1 <= cMax && grid[rowOff + c + 1] === color) {
          c += 1;
        }
        const segR = c;
        cursor += segR - segL + 1;
        c += 1;

        let sp = 0;
        for (let i = segL; i <= segR + 1; i++) {
          const curH = i <= segR ? heights[i] : 0;
          let startIdx = i;
          while (sp > 0 && stackH[sp - 1] > curH) {
            sp -= 1;
            const bh = stackH[sp];
            const left = stackIdx[sp];
            const bw = i - left;
            startIdx = left;

            let candW = bw;
            let candH = bh;
            let area = bw * bh;
            if (area > remainingRectArea) {
              const h1 = Math.floor(remainingRectArea / bw);
              const w2 = Math.floor(remainingRectArea / bh);
              const a1 = h1 >= 1 ? bw * h1 : 0;
              const a2 = w2 >= 1 ? w2 * bh : 0;
              if (a1 >= a2) {
                candH = h1;
                area = a1;
              } else {
                candW = w2;
                area = a2;
              }
            }
            if (area >= minArea && area > bestArea) {
              bestArea = area;
              bestX1 = minX + left;
              bestX2 = bestX1 + candW - 1;
              bestY2 = minY + r;
              bestY1 = bestY2 - candH + 1;
              bestColor = color;
            }
          }
          if (curH > 0) {
            stackIdx[sp] = startIdx;
            stackH[sp] = curH;
            sp += 1;
          }
        }
      }

      // 2. 重ね合わせベース候補（非自領土を含まない全未カバー自領土矩形）の探索
      if (anyHeights) {
        let ac = cMin;
        while (ac <= cMax) {
          if (grid[rowOff + ac] < 0) {
            ac += 1;
            continue;
          }
          const segL = ac;
          while (ac + 1 <= cMax && grid[rowOff + ac + 1] >= 0) {
            ac += 1;
          }
          const segR = ac;
          ac += 1;

          let sp = 0;
          for (let i = segL; i <= segR + 1; i++) {
            const curH = i <= segR ? anyHeights[i] : 0;
            let startIdx = i;
            while (sp > 0 && stackH[sp - 1] > curH) {
              sp -= 1;
              const bh = stackH[sp];
              const left = stackIdx[sp];
              const bw = i - left;
              startIdx = left;

              let candW = bw;
              let candH = bh;
              let area = bw * bh;
              if (area > remainingRectArea) {
                const h1 = Math.floor(remainingRectArea / bw);
                const w2 = Math.floor(remainingRectArea / bh);
                const a1 = h1 >= 1 ? bw * h1 : 0;
                const a2 = w2 >= 1 ? w2 * bh : 0;
                if (a1 >= a2) {
                  candH = h1;
                  area = a1;
                } else {
                  candW = w2;
                  area = a2;
                }
              }
              if (area >= minArea && area > anyBestArea) {
                anyBestArea = area;
                anyBestX1 = minX + left;
                anyBestX2 = anyBestX1 + candW - 1;
                anyBestY2 = minY + r;
                anyBestY1 = anyBestY2 - candH + 1;
              }
            }
            if (curH > 0) {
              stackIdx[sp] = startIdx;
              stackH[sp] = curH;
              sp += 1;
            }
          }
        }
      }
    }

    // 重ね合わせベース矩形の最頻色を調べ、純単色より有利かつ60%以上一致するなら採用する
    let useLayeredBase = false;
    let chosenX1 = bestX1;
    let chosenY1 = bestY1;
    let chosenX2 = bestX2;
    let chosenY2 = bestY2;
    let chosenColor = bestColor;
    let chosenRectArea = bestArea;
    let chosenCoveredCount = bestArea;

    if (colorCounts && anyBestArea >= minArea && anyBestArea > bestArea) {
      colorCounts.fill(0);
      for (let yy = anyBestY1 - minY; yy <= anyBestY2 - minY; yy++) {
        const lRow = yy * w;
        for (let xx = anyBestX1 - minX; xx <= anyBestX2 - minX; xx++) {
          const val = grid[lRow + xx];
          if (val >= 0 && val < PALETTE_SIZE) {
            colorCounts[val] += 1;
          }
        }
      }
      let domColor = -1;
      let domCount = 0;
      for (let cid = 0; cid < PALETTE_SIZE; cid++) {
        if (colorCounts[cid] > domCount) {
          domCount = colorCounts[cid];
          domColor = cid;
        }
      }
      if (
        domColor >= 0 &&
        domCount >= minArea &&
        domCount > bestArea &&
        domCount * 10 >= anyBestArea * 6
      ) {
        useLayeredBase = true;
        usedLayeredBase = true;
        chosenX1 = anyBestX1;
        chosenY1 = anyBestY1;
        chosenX2 = anyBestX2;
        chosenY2 = anyBestY2;
        chosenColor = domColor;
        chosenRectArea = anyBestArea;
        chosenCoveredCount = domCount;
      }
    }

    // 面積残量不足で新規候補が切り詰められた場合も含め、既存矩形と完全一致する同色塊は枠・面積消費なしで優先置換する
    if (tryReplaceExactExistingRect(Math.max(minArea, chosenCoveredCount))) {
      continue;
    }
    if (chosenCoveredCount < minArea || chosenColor < 0) {
      if (remainingUncovered > 0) {
        rectStopReason = remainingRectArea < 2 ? 'area' : 'cells';
      }
      break;
    }

    const dupIdx = findExactAutoPaintRectIndex(
      rectEntries,
      chosenX1,
      chosenY1,
      chosenX2,
      chosenY2
    );
    const newRect = makeCaptureRect(chosenX1, chosenY1, chosenX2, chosenY2, chosenColor, colorMode);
    const newBounds: NormalizedRectBounds = {
      x1: chosenX1,
      y1: chosenY1,
      x2: chosenX2,
      y2: chosenY2,
    };
    if (dupIdx >= 0) {
      if (hasIntersectingEntryAfter(dupIdx, newBounds)) {
        rectEntries.splice(dupIdx, 1);
        rectEntries.push({
          rect: newRect,
          ...newBounds,
          origIdx: -1,
          fromThisCapture: true,
        });
      } else {
        rectEntries[dupIdx] = {
          rect: newRect,
          ...newBounds,
          origIdx: rectEntries[dupIdx].origIdx,
          fromThisCapture: true,
        };
      }
    } else {
      rectEntries.push({
        rect: newRect,
        ...newBounds,
        origIdx: -1,
        fromThisCapture: true,
      });
      rectAreaUsed += chosenRectArea;
    }
    generatedRects += 1;

    for (let yy = chosenY1 - minY; yy <= chosenY2 - minY; yy++) {
      const lRow = yy * w;
      for (let xx = chosenX1 - minX; xx <= chosenX2 - minX; xx++) {
        if (!useLayeredBase || grid[lRow + xx] === chosenColor) {
          grid[lRow + xx] = -1;
        }
      }
    }
    updateRowBounds(chosenY1 - minY, chosenY2 - minY);
    remainingUncovered -= chosenCoveredCount;
  }

  // 事前解放後に同じ座標で再生成された矩形のうち、元の後続矩形と交差しないものは元の順序へ復元する
  if (releasedOrigIdxByCoord.size > 0) {
    for (let i = 0; i < rectEntries.length; i++) {
      const entry = rectEntries[i];
      if (!entry.fromThisCapture || entry.origIdx >= 0) continue;
      const origIdx = releasedOrigIdxByCoord.get(
        rectCoordKey(entry.x1, entry.y1, entry.x2, entry.y2)
      );
      if (origIdx === undefined) continue;
      let blockedByLater = false;
      for (let j = 0; j < rectEntries.length; j++) {
        if (i === j) continue;
        const other = rectEntries[j];
        if (!rectsIntersect(entry, other)) continue;
        // 元の後続矩形、または今回この矩形より先に（下層として）生成された新規矩形と交差するなら元位置へ戻さない
        if (other.origIdx > origIdx || (j < i && other.origIdx < 0)) {
          blockedByLater = true;
          break;
        }
      }
      if (!blockedByLater) {
        entry.origIdx = origIdx;
      }
    }
    const existingOrdered = rectEntries
      .filter((e) => e.origIdx >= 0)
      .sort((a, b) => a.origIdx - b.origIdx);
    const appendedNew = rectEntries.filter((e) => e.origIdx < 0);
    rectEntries.length = 0;
    rectEntries.push(...existingOrdered, ...appendedNew);
  }

  // 既存個別マスを元の順序で保持しつつ、新矩形へ吸収された座標・置換範囲内座標は除去し、残り座標は最新色で更新する
  const nextCells: AutoPaintTargets['cells'] = [];
  let generatedCells = 0;
  for (const c of existingTargets.cells) {
    if (!isCapturedCoord(c.x, c.y)) {
      if (mergeMode === 'replace' && isInReplaceBounds(c.x, c.y)) {
        continue;
      }
      nextCells.push(typeof c.color_id === 'number' ? { ...c } : { x: c.x, y: c.y });
      continue;
    }
    const idx = (c.y - minY) * w + (c.x - minX);
    const newColor = grid[idx];
    if (newColor < 0) {
      // 新しく追加された矩形（または同一座標の先行セル）に吸収済みのため除去する
      continue;
    }
    nextCells.push(
      colorMode === 'faction' ? { x: c.x, y: c.y } : { x: c.x, y: c.y, color_id: newColor }
    );
    grid[idx] = -1;
    generatedCells += 1;
  }

  let truncatedCells = 0;
  for (let r = activeMinR; r <= activeMaxR; r++) {
    const cMin = rowMinC[r];
    const cMax = rowMaxC[r];
    if (cMin > cMax) continue;
    const lRow = r * w;
    for (let x = cMin; x <= cMax; x++) {
      const color = grid[lRow + x];
      if (color < 0) continue;
      if (nextCells.length < maxCells) {
        nextCells.push(
          colorMode === 'faction'
            ? { x: minX + x, y: minY + r }
            : { x: minX + x, y: minY + r, color_id: color }
        );
        generatedCells += 1;
      } else {
        truncatedCells += 1;
      }
    }
  }

  // 今回の取り込みで切り詰めが発生しなかった場合、後続ターゲットに全域上書きされた古い残留矩形を剪定する
  if (truncatedCells === 0 && rectEntries.length > 1) {
    // 文字列キー `${x},${y}` の大量確保を避けるため整数キー (y * 2048 + x) を使用する
    const cellCoordSet = new Set<number>();
    for (const c of nextCells) {
      cellCoordSet.add(c.y * 2048 + c.x);
    }
    for (let i = rectEntries.length - 1; i >= 0; i--) {
      const entry = rectEntries[i];
      if (entry.fromThisCapture) continue;
      const laterEntries = rectEntries.slice(i + 1);
      // 単一の後続矩形に完全包含されるなら O(1) で除去
      const enclosedBySingle = laterEntries.some(
        (later) =>
          later.x1 <= entry.x1 &&
          later.x2 >= entry.x2 &&
          later.y1 <= entry.y1 &&
          later.y2 >= entry.y2
      );
      if (enclosedBySingle) {
        rectEntries.splice(i, 1);
        continue;
      }
      // 複数矩形＋個別マスの組み合わせで全マス被覆されているか判定
      let allCovered = true;
      for (let yy = entry.y1; yy <= entry.y2 && allCovered; yy++) {
        const rowBase = yy * 2048;
        for (let xx = entry.x1; xx <= entry.x2; xx++) {
          if (cellCoordSet.has(rowBase + xx)) continue;
          let coveredByRect = false;
          for (let j = 0; j < laterEntries.length; j++) {
            const later = laterEntries[j];
            if (xx >= later.x1 && xx <= later.x2 && yy >= later.y1 && yy <= later.y2) {
              coveredByRect = true;
              break;
            }
          }
          if (!coveredByRect) {
            allCovered = false;
            break;
          }
        }
      }
      if (allCovered) {
        rectEntries.splice(i, 1);
      }
    }
  }

  const nextRects = rectEntries.map((e) => e.rect);
  const nextTargets: AutoPaintTargets = {
    ...existingTargets,
    rects: nextRects,
    cells: nextCells,
  };
  const changed = !areAutoPaintTargetsEqual(existingTargets, nextTargets);
  const limitReason: AutoPaintCaptureLimitReason =
    truncatedCells > 0
      ? rectStopReason === 'rects' || rectStopReason === 'area'
        ? rectStopReason
        : 'cells'
      : null;

  return {
    usedLayeredBase,
    releasedRects: releasedOrigIdxByCoord.size > 0,
    result: {
      targets: changed ? nextTargets : existingTargets,
      capturedCells,
      truncatedCells,
      generatedRects,
      generatedCells,
      limitReason,
      changed,
    },
  };
  };

  const sparse = w * h > MAX_AUTO_PAINT_TOTAL_CELLS && capturedCells * 4 < w * h;
  let run = runCapture(colorMode === 'colors' && !sparse);
  // 重ね合わせベース採用時に後続の異色マスが上限で切り詰められるとベース色で誤塗り潰しされるため純単色圧縮へフォールバックする
  if (run.usedLayeredBase && run.result.truncatedCells > 0) {
    run = runCapture(false);
  }
  // 追加時は未収録の座標を消さないよう、既存矩形の枠と面積を確保して再計算する。
  if (mergeMode === 'merge' && run.releasedRects && run.result.truncatedCells > 0) {
    return runCapture(false, true).result;
  }
  return run.result;
}

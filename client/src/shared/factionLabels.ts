import { LAYER_HEATMAP_VALUE_MIN_ZOOM } from './layerHeatmap';
import { CELL_BYTES, FactionClusterAnchor } from './protocol';

/** 飛び地クラスタへの勢力名表示判定設定 */
export interface EnclaveLabelConfig {
  /** 飛び地として扱う最小マス数 */
  minEnclaveCells: number;
  /** メイン領土に対する最小面積比 */
  minEnclaveRatio: number;
  /** メイン領土の大きさに関わらず採用する絶対マス数閾値 */
  largeEnclaveCells: number;
  /** 飛び地の最小最大辺長（Math.max(spanW, spanH)） */
  minEnclaveMaxSpan: number;
  /** 飛び地の最小短辺長（Math.min(spanW, spanH)、細長い線状クラスタ除外用） */
  minEnclaveMinSpan: number;
  /** 1勢力あたりに表示する飛び地ラベルの上限数 */
  maxEnclavesPerFaction: number;
}

export const DEFAULT_ENCLAVE_LABEL_CONFIG: EnclaveLabelConfig = {
  minEnclaveCells: 25,
  minEnclaveRatio: 0.15,
  largeEnclaveCells: 100,
  minEnclaveMaxSpan: 5,
  minEnclaveMinSpan: 3,
  maxEnclavesPerFaction: 4,
};

/** 連結成分探索用の再利用バッファ */
export interface ClusterScanScratch {
  visited: Uint8Array;
  queue: Int32Array;
}

/** スクリーン座標上のラベル矩形 */
export interface LabelScreenRect {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/** 勢力名ラベルの基本最小フォントサイズ（px） */
export const MIN_FACTION_LABEL_FONT_SIZE = 9;
/** 衝突回避時に視認可能な範囲で許容するコンパクト最小フォントサイズ（px） */
export const MIN_COMPACT_FACTION_LABEL_FONT_SIZE = 7;
/** 他勢力ラベル同士の重複判定デフォルト余白（縁取り張り出しは矩形に含む） */
const DEFAULT_LABEL_OVERLAP_PAD_X = 3;
const DEFAULT_LABEL_OVERLAP_PAD_Y = 2;
/** 同一勢力（飛び地）ラベル同士の重複判定デフォルト余白 */
const DEFAULT_SAME_FACTION_PAD_X = 16;
const DEFAULT_SAME_FACTION_PAD_Y = 10;
/** 衝突回避時の上下オフセット最大距離（px） */
const MAX_LABEL_AVOID_OFFSET_Y = 48;
/** 衝突回避時の左右オフセット基本最大距離（px） */
const MAX_LABEL_AVOID_OFFSET_X = 64;

/** ズーム値に応じた勢力名ラベルの描画メトリクス */
export interface FactionLabelDrawMetrics {
  clusterPx: number;
  areaPx: number;
  fontSize: number;
  visible: boolean;
}

/** 勢力名ラベルの配置解決パラメータ */
export interface ResolveFactionLabelPlacementParams {
  anchor: FactionClusterAnchor;
  screenX: number;
  screenY: number;
  baseFontSize: number;
  zoom: number;
  cssW: number;
  cssH: number;
  minSize?: number;
  allPlacedRects: readonly LabelScreenRect[];
  placedSameFactionRects?: readonly LabelScreenRect[];
  measureWidth: (fontSize: number) => number;
  otherPadX?: number;
  otherPadY?: number;
  sameFactionPadX?: number;
  sameFactionPadY?: number;
}

/** 配置確定した勢力名ラベルの情報 */
export interface PlacedFactionLabel {
  screenX: number;
  screenY: number;
  fontSize: number;
  rect: LabelScreenRect;
}

interface RawCluster {
  factionId: number;
  centerX: number;
  centerY: number;
  cellCount: number;
  spanW: number;
  spanH: number;
}

function isSameFactionCell(
  cells: Uint8Array<ArrayBufferLike> | Uint16Array,
  idx: number,
  fid: number
): boolean {
  if (cells.BYTES_PER_ELEMENT === 2) return cells[idx] === fid;
  const off = idx * CELL_BYTES;
  return (cells[off] & 1) === 1 && (cells[off + 4] | (cells[off + 5] << 8)) === fid;
}

/**
 * 盤面から各勢力のメイン領土（最大連結クラスタ）および一定規模以上の飛び地クラスタを算出する。
 * 返却配列はメイン領土優先かつ面積降順（同一順位内は勢力ID・座標順）にソートされる。
 */
export function computeFactionLabelAnchors(
  cells: Uint8Array<ArrayBufferLike> | Uint16Array,
  boardWidth: number,
  scratch?: ClusterScanScratch,
  config: EnclaveLabelConfig = DEFAULT_ENCLAVE_LABEL_CONFIG,
  boardHeight: number = boardWidth,
  subset?: { factions: ReadonlySet<number>; ranges: readonly [number, number][] }
): FactionClusterAnchor[] {
  if (!Number.isInteger(boardWidth) || boardWidth <= 0 || !Number.isInteger(boardHeight) || boardHeight <= 0) {
    return [];
  }
  const total = boardWidth * boardHeight;
  // 単体ビューアは陸地の勢力 ID だけを転送する。
  const compact = cells.BYTES_PER_ELEMENT === 2;
  if (cells.length < total * (compact ? 1 : CELL_BYTES)) {
    return [];
  }

  let visited: Uint8Array;
  let queue: Int32Array;
  if (scratch && scratch.visited.length >= total && scratch.queue.length >= total) {
    visited = scratch.visited;
    queue = scratch.queue;
    if (subset) {
      for (const [start, end] of subset.ranges) visited.fill(0, start, end);
    } else {
      visited.fill(0, 0, total);
    }
  } else {
    visited = new Uint8Array(total);
    queue = new Int32Array(total);
  }

  const clustersByFaction = new Map<number, RawCluster[]>();

  const ranges = subset?.ranges ?? [[0, total]];
  for (const [begin, end] of ranges) {
    for (let start = begin; start < end; start++) {
      if (visited[start]) continue;
      const sOff = start * CELL_BYTES;
      if (!compact && (cells[sOff] & 1) === 0) continue;
      const fid = compact ? cells[start] : cells[sOff + 4] | (cells[sOff + 5] << 8);
      if (fid === 0 || (subset && !subset.factions.has(fid))) continue;

      let head = 0;
      let tail = 0;
      queue[tail++] = start;
      visited[start] = 1;

      let count = 0;
      let sumX = 0;
      let sumY = 0;
      let minX = boardWidth;
      let maxX = 0;
      let minY = boardHeight;
      let maxY = 0;

      const tryEnqueue = (neighborIdx: number): void => {
        if (visited[neighborIdx]) return;
        if (isSameFactionCell(cells, neighborIdx, fid)) {
          visited[neighborIdx] = 1;
          queue[tail++] = neighborIdx;
        }
      };

      while (head < tail) {
        const idx = queue[head++];
        const x = idx % boardWidth;
        const y = (idx - x) / boardWidth;
        count++;
        sumX += x;
        sumY += y;
        if (x < minX) minX = x;
        if (x > maxX) maxX = x;
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;

        const hasLeft = x > 0;
        const hasRight = x + 1 < boardWidth;
        if (hasLeft) tryEnqueue(idx - 1);
        if (hasRight) tryEnqueue(idx + 1);
        if (y > 0) {
          tryEnqueue(idx - boardWidth);
          if (hasLeft) tryEnqueue(idx - boardWidth - 1);
          if (hasRight) tryEnqueue(idx - boardWidth + 1);
        }
        if (y + 1 < boardHeight) {
          tryEnqueue(idx + boardWidth);
          if (hasLeft) tryEnqueue(idx + boardWidth - 1);
          if (hasRight) tryEnqueue(idx + boardWidth + 1);
        }
      }

      const meanX = sumX / count;
      const meanY = sumY / count;
      // 最終描画座標 (meanX + 0.5, meanY + 0.5) が実際に属するセルでクラスタ内判定を行う
      const centroidCellIdx = Math.floor(meanY + 0.5) * boardWidth + Math.floor(meanX + 0.5);
      let centroidInside = false;
      let bestDistSq = Number.POSITIVE_INFINITY;
      let bestInterior = -1;
      let bestX = 0;
      let bestY = 0;

      for (let i = 0; i < tail; i++) {
        const cIdx = queue[i];
        if (cIdx === centroidCellIdx) {
          centroidInside = true;
          break;
        }
        const cx = cIdx % boardWidth;
        const cy = (cIdx - cx) / boardWidth;
        const dx = cx - meanX;
        const dy = cy - meanY;
        const distSq = dx * dx + dy * dy;
        if (distSq < bestDistSq - 1e-9 || Math.abs(distSq - bestDistSq) <= 1e-9) {
          let interior = 0;
          if (cx > 0 && isSameFactionCell(cells, cIdx - 1, fid)) interior++;
          if (cx + 1 < boardWidth && isSameFactionCell(cells, cIdx + 1, fid)) interior++;
          if (cy > 0 && isSameFactionCell(cells, cIdx - boardWidth, fid)) interior++;
          if (cy + 1 < boardHeight && isSameFactionCell(cells, cIdx + boardWidth, fid)) interior++;

          const isCloser = distSq < bestDistSq - 1e-9;
          const isTieBetter =
            Math.abs(distSq - bestDistSq) <= 1e-9 &&
            (interior > bestInterior ||
              (interior === bestInterior && (cy < bestY || (cy === bestY && cx < bestX))));
          if (isCloser || isTieBetter) {
            bestDistSq = distSq;
            bestInterior = interior;
            bestX = cx;
            bestY = cy;
          }
        }
      }

      const cluster: RawCluster = {
        factionId: fid,
        centerX: (centroidInside ? meanX : bestX) + 0.5,
        centerY: (centroidInside ? meanY : bestY) + 0.5,
        cellCount: count,
        spanW: maxX - minX + 1,
        spanH: maxY - minY + 1,
      };

      const list = clustersByFaction.get(fid);
      if (list) {
        list.push(cluster);
      } else {
        clustersByFaction.set(fid, [cluster]);
      }
    }
  }

  const anchors: FactionClusterAnchor[] = [];
  for (const list of clustersByFaction.values()) {
    list.sort((a, b) => b.cellCount - a.cellCount || a.centerY - b.centerY || a.centerX - b.centerX);
    const primary = list[0];
    anchors.push({
      ...primary,
      isPrimary: true,
    });

    let enclaveCount = 0;
    for (let i = 1; i < list.length && enclaveCount < config.maxEnclavesPerFaction; i++) {
      const c = list[i];
      if (c.cellCount < config.minEnclaveCells) break; // cellCount 降順のため以降はすべて未満
      const maxSpan = Math.max(c.spanW, c.spanH);
      const minSpan = Math.min(c.spanW, c.spanH);
      if (maxSpan < config.minEnclaveMaxSpan || minSpan < config.minEnclaveMinSpan) {
        continue;
      }
      if (
        c.cellCount >= primary.cellCount * config.minEnclaveRatio ||
        c.cellCount >= config.largeEnclaveCells
      ) {
        anchors.push({
          ...c,
          isPrimary: false,
        });
        enclaveCount++;
      }
    }
  }

  return sortFactionAnchors(anchors);
}

export function sortFactionAnchors(anchors: FactionClusterAnchor[]) {
  anchors.sort(
    (a, b) =>
      Number(b.isPrimary) - Number(a.isPrimary) ||
      b.cellCount - a.cellCount ||
      a.factionId - b.factionId ||
      a.centerY - b.centerY ||
      a.centerX - b.centerX
  );

  return anchors;
}

/** ズーム率から勢力名ラベルの表示可否とフォントサイズを算出する */
export function computeFactionLabelDrawMetrics(
  anchor: FactionClusterAnchor,
  zoom: number
): FactionLabelDrawMetrics {
  const clusterPx = Math.max(anchor.spanW, anchor.spanH) * zoom;
  const areaPx = Math.sqrt(anchor.cellCount) * zoom;
  const visible = anchor.isPrimary
    ? anchor.cellCount > 0
    : clusterPx >= 24 && areaPx >= 14;
  const fontSize = Math.round(
    Math.max(
      MIN_FACTION_LABEL_FONT_SIZE,
      Math.min(44, Math.min(areaPx * 0.36, clusterPx * 0.25))
    )
  );
  return { clusterPx, areaPx, fontSize, visible };
}

/** 実測テキスト幅と領土サイズから、領土から極端にはみ出さないようフォントサイズを調整する */
export function fitFactionLabelFontSize(
  baseFontSize: number,
  measuredWidthAtBase: number,
  anchor: FactionClusterAnchor,
  zoom: number
): number {
  if (measuredWidthAtBase <= 0 || baseFontSize <= MIN_FACTION_LABEL_FONT_SIZE) {
    return baseFontSize;
  }
  // 縦長・非凸領土で spanW だけ過大になるのを抑えるため面積平方根ベースで上限を設ける
  const effectiveSpanW = Math.min(anchor.spanW, Math.sqrt(anchor.cellCount) * 1.5);
  const territoryW = effectiveSpanW * zoom;
  const maxAllowedWidth = anchor.isPrimary
    ? Math.max(56, territoryW * 0.98)
    : Math.max(48, territoryW * 0.9);
  if (measuredWidthAtBase <= maxAllowedWidth) {
    return baseFontSize;
  }
  return Math.max(
    MIN_FACTION_LABEL_FONT_SIZE,
    Math.min(baseFontSize, Math.floor(baseFontSize * (maxAllowedWidth / measuredWidthAtBase)))
  );
}

/** 高ズーム編集時および重ね塗り層数・開発度数字表示時の勢力名不透明度を算出する */
export function computeFactionLabelAlpha(zoom: number, overlayMode: number): number {
  let alpha = zoom <= 16 ? 1 : Math.max(0.42, 1 - ((zoom - 16) / 16) * 0.58);
  if ((overlayMode === 2 || overlayMode === 7) && zoom >= LAYER_HEATMAP_VALUE_MIN_ZOOM) {
    alpha = Math.min(alpha, 0.35);
  }
  return alpha;
}

/** 既描画ラベルと余白込みで交差（重複）するか判定する */
export function shouldSkipOverlappingLabel(
  rect: LabelScreenRect,
  placedRects: readonly LabelScreenRect[],
  padX = DEFAULT_LABEL_OVERLAP_PAD_X,
  padY = DEFAULT_LABEL_OVERLAP_PAD_Y
): boolean {
  for (const p of placedRects) {
    if (
      rect.left - padX < p.right &&
      rect.right + padX > p.left &&
      rect.top - padY < p.bottom &&
      rect.bottom + padY > p.top
    ) {
      return true;
    }
  }
  return false;
}

/** 同一勢力の既描画ラベルと余白込みで交差（重複）するか判定する */
export function shouldSkipOverlappingSameFactionLabel(
  rect: LabelScreenRect,
  placedRects: readonly LabelScreenRect[],
  padX = DEFAULT_SAME_FACTION_PAD_X,
  padY = DEFAULT_SAME_FACTION_PAD_Y
): boolean {
  return shouldSkipOverlappingLabel(rect, placedRects, padX, padY);
}

/** ラベル矩形が縁取り余白を含めて画面外に完全に出ているか判定する */
export function isLabelRectOutsideViewport(
  rect: LabelScreenRect,
  cssW: number,
  cssH: number,
  strokePad = 6
): boolean {
  return (
    rect.right + strokePad < 0 ||
    rect.left - strokePad > cssW ||
    rect.bottom + strokePad < 0 ||
    rect.top - strokePad > cssH
  );
}

/** フォントサイズに応じた勢力名ラベル縁取り線幅を算出する */
export function computeFactionLabelStrokeWidth(fontSize: number): number {
  if (fontSize < MIN_FACTION_LABEL_FONT_SIZE) {
    // 7〜8px 時は太い縁取りによる文字潰れと判定矩形膨張を抑える
    return Math.max(1.8, fontSize * 0.26);
  }
  return Math.max(2.5, fontSize * 0.22);
}

/** 縁取りの張り出しを含めたラベルのスクリーン座標矩形を構築する */
export function buildFactionLabelScreenRect(
  screenX: number,
  screenY: number,
  textWidth: number,
  fontSize: number
): LabelScreenRect {
  const strokePad = computeFactionLabelStrokeWidth(fontSize) * 0.5;
  return {
    left: screenX - textWidth * 0.5 - strokePad,
    right: screenX + textWidth * 0.5 + strokePad,
    top: screenY - fontSize * 0.5 - strokePad,
    bottom: screenY + fontSize * 0.5 + strokePad,
  };
}

/**
 * 勢力名ラベルの配置先を「中心通常サイズ → サイズ優先の自領土内上下オフセット（通常サイズ→0.78x→0.60x→9px） → 中心コンパクト縮小（8px〜7px） → 全方向フォールバック（エッジ密着・上下多段・左右斜めオフセット）」の順で解決する。
 * 飛び地（isPrimary=false）はメイン領土を圧迫しないよう中心配置のみ試行する。
 */
export function resolveFactionLabelPlacement(
  params: ResolveFactionLabelPlacementParams
): PlacedFactionLabel | null {
  const {
    anchor,
    screenX,
    screenY,
    baseFontSize,
    zoom,
    cssW,
    cssH,
    allPlacedRects,
    placedSameFactionRects,
    measureWidth,
    otherPadX = DEFAULT_LABEL_OVERLAP_PAD_X,
    otherPadY = DEFAULT_LABEL_OVERLAP_PAD_Y,
    sameFactionPadX = DEFAULT_SAME_FACTION_PAD_X,
    sameFactionPadY = DEFAULT_SAME_FACTION_PAD_Y,
  } = params;

  const baseWidth = measureWidth(baseFontSize);
  const minSize = params.minSize ?? MIN_COMPACT_FACTION_LABEL_FONT_SIZE;
  const fittedFontSize = Math.max(minSize, fitFactionLabelFontSize(baseFontSize, baseWidth, anchor, zoom));
  const widthBySize = new Map<number, number>([[baseFontSize, baseWidth]]);

  const getWidth = (fs: number): number => {
    const cached = widthBySize.get(fs);
    if (cached !== undefined) return cached;
    const w = measureWidth(fs);
    widthBySize.set(fs, w);
    return w;
  };

  const computeClipPenalty = (rect: LabelScreenRect): number =>
    (Math.max(0, -rect.left) +
      Math.max(0, rect.right - cssW) +
      Math.max(0, -rect.top) +
      Math.max(0, rect.bottom - cssH)) *
    2;

  const tryPlace = (x: number, y: number, fs: number): PlacedFactionLabel | null => {
    const width = getWidth(fs);
    const rect = buildFactionLabelScreenRect(x, y, width, fs);
    if (isLabelRectOutsideViewport(rect, cssW, cssH, 1)) {
      return null;
    }
    if (
      !anchor.isPrimary &&
      placedSameFactionRects &&
      shouldSkipOverlappingSameFactionLabel(rect, placedSameFactionRects, sameFactionPadX, sameFactionPadY)
    ) {
      return null;
    }
    if (shouldSkipOverlappingLabel(rect, allPlacedRects, otherPadX, otherPadY)) {
      return null;
    }
    return { screenX: x, screenY: y, fontSize: fs, rect };
  };

  // Step 1: 中心・通常サイズ
  const centerPrimary = tryPlace(screenX, screenY, fittedFontSize);
  if (centerPrimary) {
    return centerPrimary;
  }

  // 飛び地はメイン領土の表示枠を圧迫しないよう中心配置のみ
  if (!anchor.isPrimary) {
    return null;
  }

  // 自領土の実効縦幅に連動した上下オフセット許容範囲（非凸・細長クラスタの過大評価を抑制）
  const effectiveSpanH = Math.min(anchor.spanH, Math.sqrt(anchor.cellCount) * 1.5);
  const territoryH = effectiveSpanH * zoom;
  const verticalPreferMaxOffsetY = Math.min(96, Math.ceil(territoryH * 0.45));
  const maxOffsetY = Math.min(
    96,
    Math.max(MAX_LABEL_AVOID_OFFSET_Y, Math.ceil(territoryH * 0.45))
  );

  // Step 2: サイズ維持優先の「中心 → 自領土内上下ずらし」
  // まず見やすいフォントサイズ帯（通常 → 0.78x → 0.60x → 9px）を構築
  const readableSizes: number[] = [fittedFontSize];
  if (fittedFontSize > MIN_FACTION_LABEL_FONT_SIZE) {
    const stepCandidates = [
      Math.max(MIN_FACTION_LABEL_FONT_SIZE, Math.floor(fittedFontSize * 0.78)),
      Math.max(MIN_FACTION_LABEL_FONT_SIZE, Math.floor(fittedFontSize * 0.6)),
      MIN_FACTION_LABEL_FONT_SIZE,
    ];
    for (const s of stepCandidates) {
      if (s >= minSize && s < fittedFontSize && !readableSizes.includes(s)) {
        readableSizes.push(s);
      }
    }
  }
  if (!readableSizes.includes(minSize) && minSize > MIN_FACTION_LABEL_FONT_SIZE) readableSizes.push(minSize);
  const compactSizes: number[] = [];
  for (
    let compactFs = MIN_FACTION_LABEL_FONT_SIZE - 1;
    compactFs >= minSize;
    compactFs--
  ) {
    if (compactFs < fittedFontSize && !readableSizes.includes(compactFs)) {
      compactSizes.push(compactFs);
    }
  }

  /** X固定のまま、指定された上下最大移動量内で衝突しない最適なY位置を探索する */
  const tryPlaceVertical = (fs: number, maxDy: number): PlacedFactionLabel | null => {
    if (maxDy < 1) return null;
    const width = getWidth(fs);
    const strokeW = computeFactionLabelStrokeWidth(fs);
    const halfW = width * 0.5 + strokeW * 0.5;
    const halfH = fs * 0.5 + strokeW * 0.5;
    const stepY = Math.max(10, Math.ceil(fs + strokeW + otherPadY + 1));

    const verticalCandidates: Array<{
      y: number;
      rect: LabelScreenRect;
      cost: number;
    }> = [];
    const seenY = new Set<number>();

    const addCandidateY = (y: number): void => {
      const dy = y - screenY;
      if (Math.abs(dy) < 1 || Math.abs(dy) > maxDy) return;
      const roundedY = Math.round(y);
      if (seenY.has(roundedY)) return;
      seenY.add(roundedY);

      const rect = buildFactionLabelScreenRect(screenX, y, width, fs);
      if (isLabelRectOutsideViewport(rect, cssW, cssH, 1)) return;

      const cost = Math.abs(dy) + computeClipPenalty(rect) + (dy > 0 ? 0.1 : 0);
      verticalCandidates.push({ y, rect, cost });
    };

    // 1. X範囲が重なる既描画ラベルの上下エッジ密着候補
    for (const p of allPlacedRects) {
      if (screenX - halfW - otherPadX < p.right && screenX + halfW + otherPadX > p.left) {
        addCandidateY(Math.floor(p.top - halfH - otherPadY - 0.5));
        addCandidateY(Math.ceil(p.bottom + halfH + otherPadY + 0.5));
      }
    }

    // 2. 定型の上下多段ステップ
    for (let mult = 1; mult <= 4; mult++) {
      const d = stepY * mult;
      if (d > maxDy) break;
      addCandidateY(screenY - d);
      addCandidateY(screenY + d);
    }
    addCandidateY(screenY - maxDy);
    addCandidateY(screenY + maxDy);

    verticalCandidates.sort((a, b) => a.cost - b.cost);
    for (const c of verticalCandidates) {
      if (!shouldSkipOverlappingLabel(c.rect, allPlacedRects, otherPadX, otherPadY)) {
        return {
          screenX,
          screenY: c.y,
          fontSize: fs,
          rect: c.rect,
        };
      }
    }
    return null;
  };

  // 通常サイズでの上下ずらしを最優先で試行（極端な縮小を防ぐ）
  const verticalPrimary = tryPlaceVertical(fittedFontSize, verticalPreferMaxOffsetY);
  if (verticalPrimary) {
    return verticalPrimary;
  }

  // 視認サイズ帯を段階的に下げながら「中心 → 自領土内上下ずらし」を試行
  for (const fs of readableSizes.slice(1)) {
    const centered = tryPlace(screenX, screenY, fs);
    if (centered) {
      return centered;
    }
    const vertical = tryPlaceVertical(fs, verticalPreferMaxOffsetY);
    if (vertical) {
      return vertical;
    }
  }

  // Step 3: 中心・コンパクト縮小（8px / 7px）
  for (const fs of compactSizes) {
    const placed = tryPlace(screenX, screenY, fs);
    if (placed) {
      return placed;
    }
  }

  // Step 4: エッジ密着＋上下多段＋左右・斜めオフセット（移動距離・フォントサイズ・見切れを統合したコスト順）
  const candidateSizes = [...readableSizes, ...compactSizes];
  const maxOffsetX = Math.min(
    96,
    Math.max(MAX_LABEL_AVOID_OFFSET_X, Math.ceil(anchor.spanW * zoom * 0.45))
  );

  const baseCenterRect = buildFactionLabelScreenRect(
    screenX,
    screenY,
    getWidth(fittedFontSize),
    fittedFontSize
  );
  const blockers: LabelScreenRect[] = [];
  for (const p of allPlacedRects) {
    if (
      baseCenterRect.left - otherPadX < p.right &&
      baseCenterRect.right + otherPadX > p.left &&
      baseCenterRect.top - otherPadY < p.bottom &&
      baseCenterRect.bottom + otherPadY > p.top
    ) {
      blockers.push(p);
      if (blockers.length >= 4) break;
    }
  }

  interface PlacementCandidate {
    x: number;
    y: number;
    fs: number;
    rect: LabelScreenRect;
    cost: number;
  }

  const candidates: PlacementCandidate[] = [];
  const seenKeys = new Set<string>();

  const pushCandidate = (x: number, y: number, fs: number, width: number): void => {
    const dx = x - screenX;
    const dy = y - screenY;
    if (Math.abs(dx) > maxOffsetX || Math.abs(dy) > maxOffsetY) return;
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
    const key = `${fs}:${Math.round(x)}:${Math.round(y)}`;
    if (seenKeys.has(key)) return;
    seenKeys.add(key);

    const rect = buildFactionLabelScreenRect(x, y, width, fs);
    if (isLabelRectOutsideViewport(rect, cssW, cssH, 1)) return;

    const distCost = Math.hypot(dx * 1.15, dy);
    const sizePenalty =
      (fs < MIN_FACTION_LABEL_FONT_SIZE ? (MIN_FACTION_LABEL_FONT_SIZE - fs) * 5 : 0) +
      Math.min(18, Math.max(0, fittedFontSize - Math.max(fs, MIN_FACTION_LABEL_FONT_SIZE)) * 1.1);
    const clipPenalty = computeClipPenalty(rect);
    const tieBreak = (dy > 0 ? 0.1 : 0) + (dx > 0 ? 0.05 : 0);
    candidates.push({
      x,
      y,
      fs,
      rect,
      cost: distCost + sizePenalty + clipPenalty + tieBreak,
    });
  };

  for (const fs of candidateSizes) {
    const width = getWidth(fs);
    const strokeW = computeFactionLabelStrokeWidth(fs);
    const halfW = width * 0.5 + strokeW * 0.5;
    const halfH = fs * 0.5 + strokeW * 0.5;
    const stepY = Math.max(10, Math.ceil(fs + strokeW + otherPadY + 1));

    // 1. 衝突相手のエッジ密着候補（大勢力ラベル等も最小移動で跨ぐ）
    const edgeDyList: number[] = [];
    const edgeXList: number[] = [];
    const addEdgeDy = (dySigned: number): void => {
      if (Math.abs(dySigned) >= 1 && Math.abs(dySigned) <= maxOffsetY && !edgeDyList.includes(dySigned)) {
        edgeDyList.push(dySigned);
      }
    };
    const addEdgeX = (ex: number): void => {
      const adx = Math.abs(ex - screenX);
      if (adx >= 1 && adx <= maxOffsetX && !edgeXList.includes(ex)) {
        edgeXList.push(ex);
      }
    };

    for (const p of blockers) {
      const eyTop = Math.floor(p.top - halfH - otherPadY - 0.5);
      const eyBot = Math.ceil(p.bottom + halfH + otherPadY + 0.5);
      const exLeft = Math.floor(p.left - halfW - otherPadX - 0.5);
      const exRight = Math.ceil(p.right + halfW + otherPadX + 0.5);
      pushCandidate(screenX, eyTop, fs, width);
      pushCandidate(screenX, eyBot, fs, width);
      pushCandidate(exLeft, screenY, fs, width);
      pushCandidate(exRight, screenY, fs, width);
      addEdgeDy(eyTop - screenY);
      addEdgeDy(eyBot - screenY);
      addEdgeX(exLeft);
      addEdgeX(exRight);
    }

    // 2. 定型の上下多段候補
    const dySteps: number[] = [];
    for (let mult = 1; mult <= 4; mult++) {
      const d = stepY * mult;
      if (d <= maxOffsetY && !dySteps.includes(d)) {
        dySteps.push(d);
      }
    }
    if (!dySteps.includes(maxOffsetY)) {
      dySteps.push(maxOffsetY);
    }
    for (const dy of dySteps) {
      pushCandidate(screenX, screenY - dy, fs, width);
      pushCandidate(screenX, screenY + dy, fs, width);
    }

    // 3. 定型の左右・斜め候補
    const dx1 = Math.min(maxOffsetX, Math.max(16, Math.ceil(Math.min(width * 0.4, 28))));
    const dx2 = Math.min(maxOffsetX, Math.max(dx1 + 16, Math.ceil(Math.min(width * 0.8, maxOffsetX))));
    const dxList: number[] = [];
    for (const dx of [dx1, dx2, maxOffsetX]) {
      if (dx <= maxOffsetX && !dxList.includes(dx)) {
        dxList.push(dx);
      }
    }

    const diagDySigned: number[] = [];
    const pushDiagDy = (d: number): void => {
      if (Math.abs(d) >= 1 && Math.abs(d) <= maxOffsetY && !diagDySigned.includes(d)) {
        diagDySigned.push(d);
      }
    };
    pushDiagDy(-stepY);
    pushDiagDy(stepY);
    const stepY2 = Math.min(maxOffsetY, stepY * 2);
    pushDiagDy(-stepY2);
    pushDiagDy(stepY2);
    for (const edy of edgeDyList.slice(0, 4)) {
      pushDiagDy(edy);
    }

    for (const dx of dxList) {
      pushCandidate(screenX - dx, screenY, fs, width);
      pushCandidate(screenX + dx, screenY, fs, width);
      for (const dySigned of diagDySigned) {
        pushCandidate(screenX - dx, screenY + dySigned, fs, width);
        pushCandidate(screenX + dx, screenY + dySigned, fs, width);
      }
    }

    for (const ex of edgeXList) {
      pushCandidate(ex, screenY - stepY, fs, width);
      pushCandidate(ex, screenY + stepY, fs, width);
    }
  }

  candidates.sort((a, b) => a.cost - b.cost);

  for (const c of candidates) {
    if (!shouldSkipOverlappingLabel(c.rect, allPlacedRects, otherPadX, otherPadY)) {
      return {
        screenX: c.x,
        screenY: c.y,
        fontSize: c.fs,
        rect: c.rect,
      };
    }
  }

  return null;
}

export interface RenderFactionLabels2dParams {
  ctx: CanvasRenderingContext2D;
  cam: { cx: number; cy: number; zoom: number };
  cssW: number;
  cssH: number;
  anchors: readonly FactionClusterAnchor[];
  resolveFactionName: (factionId: number) => string | undefined;
  overlayMode: number;
  labelWidthCache: Map<string, number>;
  priorityFactionIds?: { pinnedFactionId?: number; myFactionId?: number };
}

function measureFactionLabelWidth(
  ctx: CanvasRenderingContext2D,
  labelWidthCache: Map<string, number>,
  fontSize: number,
  name: string
): number {
  const key = `${fontSize}\0${name}`;
  const cached = labelWidthCache.get(key);
  if (cached !== undefined) return cached;
  ctx.font = `700 ${fontSize}px "Yu Mincho", "Hiragino Mincho ProN", serif`;
  const width = ctx.measureText(name).width;
  if (labelWidthCache.size > 2000) {
    labelWidthCache.clear();
  }
  labelWidthCache.set(key, width);
  return width;
}

/** 2D キャンバス上へ勢力名ラベルを衝突回避・ズーム連動フェード付きで描画する（本体・スタンドアロン共通） */
export function renderFactionLabels2d(params: RenderFactionLabels2dParams): void {
  drawPlacedLabels(params.ctx, params.cam.zoom, params.overlayMode, placeFactionLabels(params));
}

export function placeFactionLabels({
  ctx,
  cam,
  cssW,
  cssH,
  anchors,
  resolveFactionName,
  labelWidthCache,
  priorityFactionIds,
}: RenderFactionLabels2dParams) {
  if (anchors.length === 0) return [];

  const pinnedFid = priorityFactionIds?.pinnedFactionId ?? 0;
  const myFid = priorityFactionIds?.myFactionId ?? 0;

  let orderedAnchors: readonly FactionClusterAnchor[] = anchors;
  if (pinnedFid > 0 || myFid > 0) {
    const top: FactionClusterAnchor[] = [];
    const rest: FactionClusterAnchor[] = [];
    let pinnedPrimary: FactionClusterAnchor | null = null;
    let myPrimary: FactionClusterAnchor | null = null;
    for (const anchor of anchors) {
      if (anchor.isPrimary && pinnedFid > 0 && anchor.factionId === pinnedFid) {
        pinnedPrimary = anchor;
      } else if (anchor.isPrimary && myFid > 0 && anchor.factionId === myFid) {
        myPrimary = anchor;
      } else {
        rest.push(anchor);
      }
    }
    if (pinnedPrimary) top.push(pinnedPrimary);
    if (myPrimary) top.push(myPrimary);
    if (top.length > 0) {
      orderedAnchors = [...top, ...rest];
    }
  }

  const placedByFaction = new Map<number, LabelScreenRect[]>();
  const allPlacedRects: LabelScreenRect[] = [];
  const acceptedLabels: Array<{
    factionId: number;
    name: string;
    mine: boolean;
    originX: number;
    originY: number;
    screenX: number;
    screenY: number;
    fontSize: number;
  }> = [];

  for (const anchor of orderedAnchors) {
    const full = resolveFactionName(anchor.factionId);
    if (!full) continue;
    const mine = anchor.factionId === myFid && myFid > 0;
    const name = mine ? '⚑ ' + full : full;

    const screenX = (anchor.centerX - cam.cx) * cam.zoom + cssW * 0.5;
    const screenY = (anchor.centerY - cam.cy) * cam.zoom + cssH * 0.5;
    if (screenX < -2000 || screenX > cssW + 2000 || screenY < -120 || screenY > cssH + 120) {
      continue;
    }

    const metrics = computeFactionLabelDrawMetrics(anchor, cam.zoom);
    if (!metrics.visible) continue;

    const placedSame = placedByFaction.get(anchor.factionId);
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX,
      screenY,
      baseFontSize: Math.max(11, metrics.fontSize),
      minSize: 11,
      zoom: cam.zoom,
      cssW,
      cssH,
      allPlacedRects,
      placedSameFactionRects: placedSame,
      measureWidth: (fs) => measureFactionLabelWidth(ctx, labelWidthCache, fs, name),
    });
    if (!placed) continue;

    allPlacedRects.push(placed.rect);
    if (placedSame) {
      placedSame.push(placed.rect);
    } else {
      placedByFaction.set(anchor.factionId, [placed.rect]);
    }
    acceptedLabels.push({
      factionId: anchor.factionId,
      mine, originX: screenX, originY: screenY,
      name,
      screenX: placed.screenX,
      screenY: placed.screenY,
      fontSize: placed.fontSize,
    });
  }

  return acceptedLabels;
}

// 外交マップの relation 値順（その他・自勢力・交戦・同盟・停戦・宗主・保護）。
const LABEL_COLORS = ['#f8fafc', '#ffe48a', '#ff8585', '#80baff', '#ffaf61', '#d0a1ff', '#70e9ff'];

export function drawPlacedLabels(
  ctx: CanvasRenderingContext2D, zoom: number, overlayMode: number,
  acceptedLabels: ReturnType<typeof placeFactionLabels>,
  getFactionRelation?: (id: number) => number
) {
  if (acceptedLabels.length > 0) {
    ctx.save();
    ctx.globalAlpha = computeFactionLabelAlpha(zoom, overlayMode);
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.lineJoin = 'round';
    ctx.strokeStyle = 'rgba(9, 14, 26, 0.88)';

    // 配置で領土中心から離れたラベルを細い引き出し線で結ぶ。
    for (const item of acceptedLabels) {
      if (Math.hypot(item.screenX - item.originX, item.screenY - item.originY) < item.fontSize) continue;
      ctx.beginPath();
      ctx.moveTo(item.originX, item.originY);
      ctx.lineTo(item.screenX, item.screenY);
      ctx.lineWidth = 3;
      ctx.stroke();
      ctx.strokeStyle = '#fff3c4';
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.88)';
    }
    let lastFontSize = -1;
    for (let i = acceptedLabels.length - 1; i >= 0; i--) {
      const item = acceptedLabels[i];
      if (item.fontSize !== lastFontSize) {
        lastFontSize = item.fontSize;
        ctx.font = `700 ${item.fontSize}px "Yu Mincho", "Hiragino Mincho ProN", serif`;
        ctx.lineWidth = computeFactionLabelStrokeWidth(item.fontSize);
      }
      ctx.strokeText(item.name, item.screenX, item.screenY);
      const relation = item.mine ? 1 : (getFactionRelation?.(item.factionId) ?? 0);
      ctx.fillStyle = LABEL_COLORS[relation] ?? LABEL_COLORS[0];
      ctx.fillText(item.name, item.screenX, item.screenY);
    }
    ctx.restore();
  }
}

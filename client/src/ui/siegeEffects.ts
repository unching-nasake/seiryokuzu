import { level, MAX_RING_RADIUS } from './mapEffects';
import type { CameraState } from '../renderer/glRenderer';
import { compressCellKeysToSpans } from '../shared/cession';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../shared/encirclement';
import { CessionSpan, FactionSummary, PALETTE_HEX } from '../shared/protocol';

export const ENCIRCLEMENT_FX_DURATION_MS = 950;
export const COLLAPSE_FX_DURATION_MS = 1400;
const MAX_TRANSITION_FX_CLUSTERS = 8;
const MAX_COLLAPSE_FX_CLUSTERS = 12;

export interface SiegeFxItem {
  kind: 'encircled' | 'collapse';
  ownerFactionId?: number;
  startedAt: number;
  durationMs: number;
  spans: ReadonlyArray<CessionSpan>;
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  centerX: number;
  centerY: number;
  radiusCells: number;
  color: string;
  accentColor: string;
  label?: string;
  isVictim?: boolean;
  cellCount?: number;
  seed: number;
}

/** 解囲された範囲に古い「包囲!」を残さず、陥落演出は最後まで再生する。 */
export function isCurrentSiegeFx(
  fx: SiegeFxItem, width: number, ticks: EncirclementTicksMap, active?: EncirclementActiveMap
): boolean {
  if (fx.kind === 'collapse' || !fx.ownerFactionId) return true;
  for (const [y, left, right] of fx.spans) {
    for (let i = y * width + left; i <= y * width + right; i++) {
      if ((ticks.get(i)?.ownerFactionId ?? active?.get(i)) !== fx.ownerFactionId) return false;
    }
  }
  return true;
}

export interface SiegeClusterGeometry {
  ownerFactionId: number;
  maxTicks: number;
  cellCount: number;
  urgency: number;
  isCritical: boolean;
  /** 表示種別（省略時は従来の包囲陥落として扱う） */
  kind?: 'encircled' | 'supply_cut' | 'active';
  /** 種別ごとの上限Tick（包囲陥落または補給切れ消滅の閾値） */
  limitTicks?: number;
  spans: ReadonlyArray<CessionSpan>;
  /** 外周エッジ線分のフラット配列 [x1, y1, x2, y2, ...]（盤面セル座標） */
  edges: Int32Array;
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  centerX: number;
  centerY: number;
}

export interface EncirclementCollapsedBatchPayload {
  victim_faction_id?: unknown;
  capturing_faction_id?: unknown;
  capturing_color_id?: unknown;
  captured_count?: unknown;
  cells?: unknown;
}

interface RawCluster {
  ownerFactionId: number;
  maxTicks: number;
  keys: number[];
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
  sumX: number;
  sumY: number;
}

/**
 * 疎なセル集合をゲーム本体と同じ 8 近傍（斜めを含む）連結クラスターに分割する。
 * 外周の描画辺（上下左右4方向）は buildClusterBoundaryEdges 側で分離して抽出する。
 */
function groupIntoConnectedClusters(
  entries: ReadonlyMap<number, { ownerFactionId: number; ticks: number }>,
  boardWidth: number,
  boardHeight: number,
  splitByOwner: boolean
): RawCluster[] {
  if (entries.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const total = boardWidth * boardHeight;
  const visited = new Set<number>();
  const clusters: RawCluster[] = [];
  const queue: number[] = [];

  for (const [startIdx, startEntry] of entries) {
    if (startIdx < 0 || startIdx >= total || visited.has(startIdx)) continue;
    visited.add(startIdx);
    queue.length = 0;
    queue.push(startIdx);

    const keys: number[] = [];
    let maxTicks = startEntry.ticks;
    let minX = boardWidth;
    let minY = boardHeight;
    let maxX = 0;
    let maxY = 0;
    let sumX = 0;
    let sumY = 0;

    for (let head = 0; head < queue.length; head++) {
      const idx = queue[head];
      const cur = entries.get(idx);
      if (!cur) continue;
      const x = idx % boardWidth;
      const y = (idx - x) / boardWidth;
      keys.push(idx);
      if (cur.ticks > maxTicks) maxTicks = cur.ticks;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
      sumX += x;
      sumY += y;

      const minNx = x > 0 ? x - 1 : 0;
      const maxNx = x + 1 < boardWidth ? x + 1 : boardWidth - 1;
      const minNy = y > 0 ? y - 1 : 0;
      const maxNy = y + 1 < boardHeight ? y + 1 : boardHeight - 1;
      for (let ny = minNy; ny <= maxNy; ny++) {
        const rowStart = ny * boardWidth;
        for (let nx = minNx; nx <= maxNx; nx++) {
          if (nx === x && ny === y) continue;
          const nIdx = rowStart + nx;
          if (visited.has(nIdx)) continue;
          const nEntry = entries.get(nIdx);
          if (!nEntry) continue;
          if (splitByOwner && nEntry.ownerFactionId !== startEntry.ownerFactionId) continue;
          visited.add(nIdx);
          queue.push(nIdx);
        }
      }
    }

    if (keys.length > 0) {
      clusters.push({
        ownerFactionId: startEntry.ownerFactionId,
        maxTicks,
        keys,
        minX,
        minY,
        maxX,
        maxY,
        sumX,
        sumY,
      });
    }
  }
  return clusters;
}

/** 連結クラスターの外周エッジ線分を抽出する */
function buildClusterBoundaryEdges(
  keys: readonly number[],
  keySet: ReadonlySet<number>,
  boardWidth: number,
  boardHeight: number
): Int32Array {
  const segs: number[] = [];
  for (let i = 0; i < keys.length; i++) {
    const idx = keys[i];
    const x = idx % boardWidth;
    const y = (idx - x) / boardWidth;
    if (y === 0 || !keySet.has(idx - boardWidth)) {
      segs.push(x, y, x + 1, y);
    }
    if (y + 1 >= boardHeight || !keySet.has(idx + boardWidth)) {
      segs.push(x, y + 1, x + 1, y + 1);
    }
    if (x === 0 || !keySet.has(idx - 1)) {
      segs.push(x, y, x, y + 1);
    }
    if (x + 1 >= boardWidth || !keySet.has(idx + 1)) {
      segs.push(x + 1, y, x + 1, y + 1);
    }
  }
  return new Int32Array(segs);
}

/** 現在の包囲経過マップから描画用の連結クラスター幾何情報を構築する */
export function extractSiegeClusters(
  map: EncirclementTicksMap | null | undefined,
  boardWidth: number,
  boardHeight: number,
  captureTicks: number
): SiegeClusterGeometry[] {
  if (!map || map.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const rawClusters = groupIntoConnectedClusters(map, boardWidth, boardHeight, true);
  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const out: SiegeClusterGeometry[] = [];

  for (const rc of rawClusters) {
    const keySet = new Set(rc.keys);
    const spans = compressCellKeysToSpans(keySet, boardWidth, boardHeight);
    if (spans.length === 0) continue;
    const edges = buildClusterBoundaryEdges(rc.keys, keySet, boardWidth, boardHeight);
    const cellCount = rc.keys.length;
    const urgency =
      reqTicks > 0 ? Math.min(1, Math.max(0.25, rc.maxTicks / reqTicks)) : 0.45;
    const isCritical = reqTicks > 0 && rc.maxTicks >= Math.max(1, reqTicks - 1);
    out.push({
      ownerFactionId: rc.ownerFactionId,
      maxTicks: rc.maxTicks,
      cellCount,
      urgency,
      isCritical,
      spans,
      edges,
      minX: rc.minX,
      minY: rc.minY,
      maxX: rc.maxX,
      maxY: rc.maxY,
      centerX: rc.sumX / cellCount + 0.5,
      centerY: rc.sumY / cellCount + 0.5,
    });
  }
  return out;
}

export interface SiegeClusterCacheStats {
  geometryBuilds: number;
  spanBuilds: number;
  edgeBuilds: number;
  tickUpdates: number;
  cacheHits: number;
  transitionSpanBuilds: number;
  transitionSpanReuses: number;
}

export function createSiegeClusterCacheStats(): SiegeClusterCacheStats {
  return {
    geometryBuilds: 0,
    spanBuilds: 0,
    edgeBuilds: 0,
    tickUpdates: 0,
    cacheHits: 0,
    transitionSpanBuilds: 0,
    transitionSpanReuses: 0,
  };
}

interface SiegeClusterCacheEntry {
  mapRef?: EncirclementTicksMap;
  version: number;
  boardWidth: number;
  boardHeight: number;
  captureTicks: number;
  clusters: SiegeClusterGeometry[];
  /** 各セル idx がどのクラスタ・所有勢力に属するかの形状インデックス */
  clusterByCell: Map<number, { clusterIndex: number; ownerFactionId: number }>;
  /** 同一形状の判定に使うセル総数 */
  cellCount: number;
}

export interface SiegeClusterVisibilityCache {
  camCx: number;
  camCy: number;
  camZoom: number;
  cssW: number;
  cssH: number;
  encVersion: number;
  boardWidth: number;
  boardHeight: number;
  captureTicks: number;
  hasTickSiege: boolean;
  mapRef: EncirclementTicksMap | EncirclementActiveMap | null;
  supplyCutMapRef?: EncirclementTicksMap | null;
  activeMapRef?: EncirclementActiveMap | null;
  supplyCutLimitTicks?: number;
  clusters?: readonly SiegeClusterGeometry[] | null;
  visible: boolean;
}

const siegeClusterCache = new WeakMap<EncirclementTicksMap, SiegeClusterCacheEntry>();
let lastSiegeClusterEntry: SiegeClusterCacheEntry | null = null;
let lastActiveSiegeClusterEntry: SiegeClusterCacheEntry | null = null;

function isSameTicksShape(
  entry: SiegeClusterCacheEntry,
  map: EncirclementTicksMap,
  boardWidth: number,
  boardHeight: number
): boolean {
  if (
    entry.boardWidth !== boardWidth ||
    entry.boardHeight !== boardHeight ||
    entry.cellCount !== map.size
  ) {
    return false;
  }
  for (const [idx, cur] of map) {
    const prev = entry.clusterByCell.get(idx);
    if (!prev || prev.ownerFactionId !== cur.ownerFactionId) {
      return false;
    }
  }
  return true;
}

function isSameActiveShape(
  entry: SiegeClusterCacheEntry,
  activeMap: EncirclementActiveMap,
  boardWidth: number,
  boardHeight: number
): boolean {
  if (
    entry.boardWidth !== boardWidth ||
    entry.boardHeight !== boardHeight
  ) {
    return false;
  }
  let validCount = 0;
  for (const [idx, ownerFactionId] of activeMap) {
    if (ownerFactionId <= 0) continue;
    validCount += 1;
    const prev = entry.clusterByCell.get(idx);
    if (!prev || prev.ownerFactionId !== ownerFactionId) {
      return false;
    }
  }
  return validCount === entry.cellCount;
}

function buildSiegeClusterEntry(
  rawClusters: RawCluster[],
  boardWidth: number,
  boardHeight: number,
  captureTicks: number,
  version: number,
  stats?: SiegeClusterCacheStats
): SiegeClusterCacheEntry {
  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const clusters: SiegeClusterGeometry[] = [];
  const clusterByCell = new Map<number, { clusterIndex: number; ownerFactionId: number }>();
  let cellCount = 0;

  for (const rc of rawClusters) {
    const keySet = new Set(rc.keys);
    const spans = compressCellKeysToSpans(keySet, boardWidth, boardHeight);
    if (stats) stats.spanBuilds += 1;
    if (spans.length === 0) continue;
    const edges = buildClusterBoundaryEdges(rc.keys, keySet, boardWidth, boardHeight);
    if (stats) stats.edgeBuilds += 1;
    const cellCountInCluster = rc.keys.length;
    const urgency =
      reqTicks > 0 ? Math.min(1, Math.max(0.25, rc.maxTicks / reqTicks)) : 0.45;
    const isCritical = reqTicks > 0 && rc.maxTicks >= Math.max(1, reqTicks - 1);
    const clusterIndex = clusters.length;
    for (let i = 0; i < rc.keys.length; i++) {
      clusterByCell.set(rc.keys[i], {
        clusterIndex,
        ownerFactionId: rc.ownerFactionId,
      });
    }
    cellCount += cellCountInCluster;
    clusters.push({
      ownerFactionId: rc.ownerFactionId,
      maxTicks: rc.maxTicks,
      cellCount: cellCountInCluster,
      urgency,
      isCritical,
      spans,
      edges,
      minX: rc.minX,
      minY: rc.minY,
      maxX: rc.maxX,
      maxY: rc.maxY,
      centerX: rc.sumX / cellCountInCluster + 0.5,
      centerY: rc.sumY / cellCountInCluster + 0.5,
    });
  }
  if (stats) stats.geometryBuilds += 1;

  return {
    version,
    boardWidth,
    boardHeight,
    captureTicks: reqTicks,
    clusters,
    clusterByCell,
    cellCount,
  };
}

function updateClusterTicksFromMap(
  entry: SiegeClusterCacheEntry,
  map: EncirclementTicksMap,
  version: number,
  captureTicks: number,
  stats?: SiegeClusterCacheStats
): SiegeClusterCacheEntry {
  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const maxTicksByCluster = new Int32Array(entry.clusters.length);
  for (const [idx, cur] of map) {
    const info = entry.clusterByCell.get(idx);
    if (!info) continue;
    if (cur.ticks > maxTicksByCluster[info.clusterIndex]) {
      maxTicksByCluster[info.clusterIndex] = cur.ticks;
    }
  }
  let changed = false;
  const nextClusters = entry.clusters.map((cluster, ci) => {
    const maxTicks = maxTicksByCluster[ci];
    const urgency =
      reqTicks > 0 ? Math.min(1, Math.max(0.25, maxTicks / reqTicks)) : 0.45;
    const isCritical = reqTicks > 0 && maxTicks >= Math.max(1, reqTicks - 1);
    if (
      cluster.maxTicks === maxTicks &&
      cluster.urgency === urgency &&
      cluster.isCritical === isCritical
    ) {
      return cluster;
    }
    changed = true;
    // spans / edges などの形状配列はそのまま使い回す
    return {
      ...cluster,
      maxTicks,
      urgency,
      isCritical,
    };
  });
  if (stats) stats.tickUpdates += 1;
  return {
    ...entry,
    version,
    captureTicks: reqTicks,
    clusters: changed ? nextClusters : entry.clusters,
  };
}

// 正式応答は新しい Map、差分は削除のみ。形状版を引き継ぐのはセルと所有者が一致した場合だけ。
const supplyShapes = new WeakMap<EncirclementTicksMap, object>();
let supplyCutClusterCache = new WeakMap<object, SiegeClusterCacheEntry>();

export function registerSupplyShape(map: EncirclementTicksMap, previous?: EncirclementTicksMap) {
  supplyShapes.set(map, (previous && supplyShapes.get(previous)) ?? {});
}

export function getCachedSupplyCutClusters(
  map: EncirclementTicksMap | null | undefined,
  version: number,
  boardWidth: number,
  boardHeight: number,
  supplyCutLimitTicks: number,
  stats?: SiegeClusterCacheStats
): readonly SiegeClusterGeometry[] {
  if (!map || !map.size || boardWidth <= 0 || boardHeight <= 0) return [];
  const limit = Math.max(0, Math.trunc(supplyCutLimitTicks));
  const shape = supplyShapes.get(map);
  const key = shape ?? map;
  const cached = supplyCutClusterCache.get(key);
  if (cached && cached.boardWidth === boardWidth && cached.boardHeight === boardHeight &&
      cached.cellCount === map.size && cached.captureTicks === limit) {
    if (cached.mapRef === map && (shape || cached.version === version)) {
      if (stats) stats.cacheHits++;
      return cached.clusters;
    }
    if (shape || isSameTicksShape(cached, map, boardWidth, boardHeight)) {
      const updated = updateClusterTicksFromMap(cached, map, version, limit, stats);
      supplyCutClusterCache.set(key, { ...updated, mapRef: map });
      return updated.clusters;
    }
  }
  const raw = groupIntoConnectedClusters(map, boardWidth, boardHeight, true);
  const built = buildSiegeClusterEntry(raw, boardWidth, boardHeight, limit, version, stats);
  const clusters = built.clusters.map(c => ({ ...c, kind: 'supply_cut' as const, limitTicks: limit }));
  supplyCutClusterCache.set(key, { ...built, mapRef: map, clusters });
  return clusters;
}

/** テストや再同期後にモジュール内の直近形状キャッシュを明示的にクリアする */
export function resetSiegeClusterGeometryCache(): void {
  supplyCutClusterCache = new WeakMap();
  lastSiegeClusterEntry = null;
  lastActiveSiegeClusterEntry = null;
}

/** バージョン番号で変更検知しながら包囲クラスター幾何情報をキャッシュ取得する */
export function getCachedSiegeClusters(
  map: EncirclementTicksMap | null | undefined,
  version: number,
  boardWidth: number,
  boardHeight: number,
  captureTicks: number,
  stats?: SiegeClusterCacheStats
): readonly SiegeClusterGeometry[] {
  if (!map || map.size === 0 || boardWidth <= 0 || boardHeight <= 0) {
    if (lastSiegeClusterEntry && lastSiegeClusterEntry.boardWidth === boardWidth && lastSiegeClusterEntry.boardHeight === boardHeight) {
      lastSiegeClusterEntry = null;
    }
    return [];
  }
  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const cached = siegeClusterCache.get(map);
  if (
    cached &&
    cached.version === version &&
    cached.boardWidth === boardWidth &&
    cached.boardHeight === boardHeight &&
    cached.captureTicks === reqTicks
  ) {
    if (stats) stats.cacheHits += 1;
    lastSiegeClusterEntry = cached;
    return cached.clusters;
  }
  if (cached && isSameTicksShape(cached, map, boardWidth, boardHeight)) {
    const updated = updateClusterTicksFromMap(cached, map, version, reqTicks, stats);
    siegeClusterCache.set(map, updated);
    lastSiegeClusterEntry = updated;
    return updated.clusters;
  }
  if (
    lastSiegeClusterEntry &&
    isSameTicksShape(lastSiegeClusterEntry, map, boardWidth, boardHeight)
  ) {
    const updated = updateClusterTicksFromMap(
      lastSiegeClusterEntry,
      map,
      version,
      reqTicks,
      stats
    );
    siegeClusterCache.set(map, updated);
    lastSiegeClusterEntry = updated;
    return updated.clusters;
  }
  const rawClusters = groupIntoConnectedClusters(map, boardWidth, boardHeight, true);
  const entry = buildSiegeClusterEntry(
    rawClusters,
    boardWidth,
    boardHeight,
    reqTicks,
    version,
    stats
  );
  siegeClusterCache.set(map, entry);
  lastSiegeClusterEntry = entry;
  return entry.clusters;
}

/** 陥落無効時の成立包囲セル（EncirclementActiveMap）から表示用クラスター幾何情報を構築する */
export function extractActiveSiegeClusters(
  activeMap: EncirclementActiveMap | null | undefined,
  boardWidth: number,
  boardHeight: number
): SiegeClusterGeometry[] {
  if (!activeMap || activeMap.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const normalized = new Map<number, { ownerFactionId: number; ticks: number }>();
  for (const [idx, ownerFactionId] of activeMap) {
    if (ownerFactionId > 0) {
      normalized.set(idx, { ownerFactionId, ticks: 0 });
    }
  }
  if (normalized.size === 0) return [];
  const rawClusters = groupIntoConnectedClusters(normalized, boardWidth, boardHeight, true);
  return buildSiegeClusterEntry(rawClusters, boardWidth, boardHeight, 0, 0).clusters.map((c) => ({
    ...c,
    kind: 'active' as const,
    limitTicks: 0,
  }));
}

const activeSiegeClusterCache = new WeakMap<
  EncirclementActiveMap,
  SiegeClusterCacheEntry
>();

/** バージョン番号で変更検知しながら成立包囲クラスター幾何情報をキャッシュ取得する */
export function getCachedActiveSiegeClusters(
  activeMap: EncirclementActiveMap | null | undefined,
  version: number,
  boardWidth: number,
  boardHeight: number,
  stats?: SiegeClusterCacheStats
): readonly SiegeClusterGeometry[] {
  if (!activeMap || activeMap.size === 0 || boardWidth <= 0 || boardHeight <= 0) {
    if (
      lastActiveSiegeClusterEntry &&
      lastActiveSiegeClusterEntry.boardWidth === boardWidth &&
      lastActiveSiegeClusterEntry.boardHeight === boardHeight
    ) {
      lastActiveSiegeClusterEntry = null;
    }
    return [];
  }
  const cached = activeSiegeClusterCache.get(activeMap);
  if (
    cached &&
    cached.version === version &&
    cached.boardWidth === boardWidth &&
    cached.boardHeight === boardHeight &&
    cached.captureTicks === 0
  ) {
    if (stats) stats.cacheHits += 1;
    lastActiveSiegeClusterEntry = cached;
    return cached.clusters;
  }
  if (
    lastActiveSiegeClusterEntry &&
    isSameActiveShape(lastActiveSiegeClusterEntry, activeMap, boardWidth, boardHeight)
  ) {
    const reused: SiegeClusterCacheEntry = {
      ...lastActiveSiegeClusterEntry,
      version,
    };
    activeSiegeClusterCache.set(activeMap, reused);
    lastActiveSiegeClusterEntry = reused;
    if (stats) stats.cacheHits += 1;
    return reused.clusters;
  }
  const normalized = new Map<number, { ownerFactionId: number; ticks: number }>();
  for (const [idx, ownerFactionId] of activeMap) {
    if (ownerFactionId > 0) {
      normalized.set(idx, { ownerFactionId, ticks: 0 });
    }
  }
  if (normalized.size === 0) return [];
  const rawClusters = groupIntoConnectedClusters(normalized, boardWidth, boardHeight, true);
  const built = buildSiegeClusterEntry(rawClusters, boardWidth, boardHeight, 0, version, stats);
  const entry: SiegeClusterCacheEntry = {
    ...built,
    clusters: built.clusters.map((c) => ({
      ...c,
      kind: 'active' as const,
      limitTicks: 0,
    })),
  };
  activeSiegeClusterCache.set(activeMap, entry);
  lastActiveSiegeClusterEntry = entry;
  return entry.clusters;
}

/** 既存クラスタ配列の中に遷移クラスタと同一形状のクラスタがあればその spans を再利用する */
function findReusableClusterSpans(
  existingClusters: readonly SiegeClusterGeometry[] | undefined,
  rc: RawCluster
): ReadonlyArray<CessionSpan> | null {
  if (!existingClusters || existingClusters.length === 0) return null;
  const count = rc.keys.length;
  for (let i = 0; i < existingClusters.length; i++) {
    const c = existingClusters[i];
    if (
      c.ownerFactionId === rc.ownerFactionId &&
      c.cellCount === count &&
      c.minX === rc.minX &&
      c.minY === rc.minY &&
      c.maxX === rc.maxX &&
      c.maxY === rc.maxY
    ) {
      return c.spans;
    }
  }
  return null;
}

/** 現在のカメラ表示領域内に継続包囲クラスタが1つでも存在するか判定する（drawOngoingSiegeOverlay と同じマージン） */
export function hasVisibleSiegeCluster(
  clusters: readonly SiegeClusterGeometry[],
  cam: CameraState,
  cssW: number,
  cssH: number
): boolean {
  if (clusters.length === 0 || cam.zoom <= 0 || cssW <= 0 || cssH <= 0) return false;
  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const visMinX = cam.cx - halfW - 2;
  const visMaxX = cam.cx + halfW + 2;
  const visMinY = cam.cy - halfH - 2;
  const visMaxY = cam.cy + halfH + 2;
  for (let i = 0; i < clusters.length; i++) {
    const c = clusters[i];
    if (c.maxX < visMinX || c.minX > visMaxX || c.maxY < visMinY || c.minY > visMaxY) continue;
    if (cam.zoom >= 14 && Math.abs(c.centerX - cam.cx) * cam.zoom <= cssW / 2 + 40 &&
        Math.abs(c.centerY - cam.cy) * cam.zoom <= cssH / 2 + 20) return true;
    // 外周は各スパンのセル境界上にある。下地線の半幅には縮小時のハッチのはみ出しも収まる。
    const margin = (Math.max(1.5, Math.min(3, cam.zoom * 0.14)) + 1.6) / (2 * cam.zoom);
    const left = cam.cx - halfW - margin;
    const right = cam.cx + halfW + margin;
    const top = cam.cy - halfH - margin;
    const bottom = cam.cy + halfH + margin;
    for (const [y, x1, x2] of c.spans) {
      if (y + 1 >= top && y <= bottom && x2 + 1 >= left && x1 <= right) return true;
    }
  }
  return false;
}

/** カメラ・表示寸法・包囲形状版に対する可視判定を描画予約と描画側で共有し、毎フレームの全セル走査を避ける */
export function resolveVisibleOngoingSiege(
  visCache: SiegeClusterVisibilityCache | undefined,
  cam: CameraState,
  cssW: number,
  cssH: number,
  ticksMap: EncirclementTicksMap | null | undefined,
  activeMap: EncirclementActiveMap | null | undefined,
  encVersion: number,
  boardWidth: number,
  boardHeight: number,
  captureTicks: number,
  timelapseMode: boolean,
  supplyCutMap?: EncirclementTicksMap | null,
  supplyCutLimitTicks = 0
): {
  hasOngoingSiege: boolean;
  hasVisibleSiege: boolean;
  clusters: readonly SiegeClusterGeometry[] | null;
} {
  if (timelapseMode) {
    return { hasOngoingSiege: false, hasVisibleSiege: false, clusters: null };
  }
  const hasTickSiege = Boolean(ticksMap && ticksMap.size > 0);
  const hasActiveOnlySiege = Boolean(!hasTickSiege && activeMap && activeMap.size > 0);
  const hasSupplyCut = Boolean(supplyCutMap && supplyCutMap.size > 0);
  if (!hasTickSiege && !hasActiveOnlySiege && !hasSupplyCut) {
    if (visCache) {
      visCache.mapRef = null;
      visCache.supplyCutMapRef = null;
      visCache.activeMapRef = null;
      visCache.clusters = null;
      visCache.visible = false;
      visCache.encVersion = encVersion;
    }
    return { hasOngoingSiege: false, hasVisibleSiege: false, clusters: null };
  }
  const mapRef = hasTickSiege
    ? (ticksMap ?? null)
    : hasActiveOnlySiege
      ? (activeMap ?? null)
      : (supplyCutMap ?? null);
  const supplyCutMapRef = hasSupplyCut ? (supplyCutMap ?? null) : null;
  const activeMapRef = hasActiveOnlySiege ? (activeMap ?? null) : null;
  const reqTicks = hasTickSiege ? Math.max(0, Math.trunc(captureTicks)) : 0;
  const reqSupplyLimit = hasSupplyCut ? Math.max(0, Math.trunc(supplyCutLimitTicks)) : 0;
  if (
    visCache &&
    visCache.camCx === cam.cx &&
    visCache.camCy === cam.cy &&
    visCache.camZoom === cam.zoom &&
    visCache.cssW === cssW &&
    visCache.cssH === cssH &&
    visCache.encVersion === encVersion &&
    visCache.boardWidth === boardWidth &&
    visCache.boardHeight === boardHeight &&
    visCache.captureTicks === reqTicks &&
    visCache.supplyCutLimitTicks === reqSupplyLimit &&
    visCache.hasTickSiege === hasTickSiege &&
    visCache.mapRef === mapRef &&
    visCache.activeMapRef === activeMapRef &&
    visCache.supplyCutMapRef === supplyCutMapRef
  ) {
    return {
      hasOngoingSiege: true,
      hasVisibleSiege: visCache.visible,
      clusters: visCache.clusters ?? null,
    };
  }
  const baseClusters =
    hasTickSiege && ticksMap
      ? getCachedSiegeClusters(ticksMap, encVersion, boardWidth, boardHeight, reqTicks)
      : hasActiveOnlySiege
        ? getCachedActiveSiegeClusters(activeMap, encVersion, boardWidth, boardHeight)
        : [];
  const supplyClusters = hasSupplyCut
    ? getCachedSupplyCutClusters(
        supplyCutMap,
        encVersion,
        boardWidth,
        boardHeight,
        reqSupplyLimit
      )
    : [];
  const clusters =
    supplyClusters.length === 0
      ? baseClusters
      : baseClusters.length === 0
        ? supplyClusters
        : [...baseClusters, ...supplyClusters];
  const visible = hasVisibleSiegeCluster(clusters, cam, cssW, cssH);
  if (visCache) {
    visCache.camCx = cam.cx;
    visCache.camCy = cam.cy;
    visCache.camZoom = cam.zoom;
    visCache.cssW = cssW;
    visCache.cssH = cssH;
    visCache.encVersion = encVersion;
    visCache.boardWidth = boardWidth;
    visCache.boardHeight = boardHeight;
    visCache.captureTicks = reqTicks;
    visCache.supplyCutLimitTicks = reqSupplyLimit;
    visCache.hasTickSiege = hasTickSiege;
    visCache.mapRef = mapRef;
    visCache.activeMapRef = activeMapRef;
    visCache.supplyCutMapRef = supplyCutMapRef;
    visCache.clusters = clusters;
    visCache.visible = visible;
  }
  return {
    hasOngoingSiege: true,
    hasVisibleSiege: visible,
    clusters,
  };
}

/** 陥落無効時の成立包囲セルの変化から新規包囲エフェクトを生成する（陥落間近表示は出さない） */
export function diffActiveEncirclementTransitions(
  prevMap: EncirclementActiveMap | null | undefined,
  nextMap: EncirclementActiveMap | null | undefined,
  boardWidth: number,
  boardHeight: number,
  now: number,
  existingClusters?: readonly SiegeClusterGeometry[],
  stats?: SiegeClusterCacheStats
): SiegeFxItem[] {
  if (!nextMap || nextMap.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const transitioned = new Map<number, { ownerFactionId: number; ticks: number }>();
  for (const [idx, ownerFactionId] of nextMap) {
    if (ownerFactionId <= 0) continue;
    const prevOwner = prevMap?.get(idx);
    if (prevOwner !== ownerFactionId) {
      transitioned.set(idx, { ownerFactionId, ticks: 0 });
    }
  }
  if (transitioned.size === 0) return [];
  const rawClusters = groupIntoConnectedClusters(transitioned, boardWidth, boardHeight, true);
  rawClusters.sort((a, b) => b.keys.length - a.keys.length);
  const items: SiegeFxItem[] = [];
  const limit = Math.min(rawClusters.length, MAX_TRANSITION_FX_CLUSTERS);
  for (let i = 0; i < limit; i++) {
    const rc = rawClusters[i];
    const reusedSpans = findReusableClusterSpans(existingClusters, rc);
    const spans =
      reusedSpans ?? compressCellKeysToSpans(new Set(rc.keys), boardWidth, boardHeight);
    if (stats) {
      if (reusedSpans) stats.transitionSpanReuses += 1;
      else stats.transitionSpanBuilds += 1;
    }
    if (spans.length === 0) continue;
    const count = rc.keys.length;
    const radiusCells = Math.max(
      1.2,
      Math.hypot(rc.maxX - rc.minX + 1, rc.maxY - rc.minY + 1) * 0.55
    );
    items.push({
      kind: 'encircled',
      ownerFactionId: rc.ownerFactionId,
      startedAt: now,
      durationMs: ENCIRCLEMENT_FX_DURATION_MS,
      spans,
      minX: rc.minX,
      minY: rc.minY,
      maxX: rc.maxX,
      maxY: rc.maxY,
      centerX: rc.sumX / count + 0.5,
      centerY: rc.sumY / count + 0.5,
      radiusCells,
      color: '#f59e0b',
      accentColor: '#fde68a',
      label: '包囲!',
      seed: ((rc.minX * 73856093) ^ (rc.minY * 19349663) ^ count) >>> 0,
    });
  }
  return items;
}

/**
 * 前回と今回の包囲マップを比較し、新規に包囲された領域・包囲が進行した領域の
 * 収束エフェクト（SiegeFxItem）を生成する。
 */
export function diffEncirclementTransitions(
  prevMap: EncirclementTicksMap | null | undefined,
  nextMap: EncirclementTicksMap | null | undefined,
  boardWidth: number,
  boardHeight: number,
  captureTicks: number,
  now: number,
  existingClusters?: readonly SiegeClusterGeometry[],
  stats?: SiegeClusterCacheStats
): SiegeFxItem[] {
  if (!nextMap || nextMap.size === 0 || boardWidth <= 0 || boardHeight <= 0) return [];
  const transitioned = new Map<number, { ownerFactionId: number; ticks: number }>();

  for (const [idx, nextEntry] of nextMap) {
    const prev = prevMap?.get(idx);
    if (!prev || prev.ownerFactionId !== nextEntry.ownerFactionId || nextEntry.ticks > prev.ticks) {
      transitioned.set(idx, nextEntry);
    }
  }
  if (transitioned.size === 0) return [];

  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const rawClusters = groupIntoConnectedClusters(transitioned, boardWidth, boardHeight, true);
  rawClusters.sort((a, b) => b.keys.length - a.keys.length);

  const items: SiegeFxItem[] = [];
  const limit = Math.min(rawClusters.length, MAX_TRANSITION_FX_CLUSTERS);
  for (let i = 0; i < limit; i++) {
    const rc = rawClusters[i];
    const reusedSpans = findReusableClusterSpans(existingClusters, rc);
    const spans =
      reusedSpans ?? compressCellKeysToSpans(new Set(rc.keys), boardWidth, boardHeight);
    if (stats) {
      if (reusedSpans) stats.transitionSpanReuses += 1;
      else stats.transitionSpanBuilds += 1;
    }
    if (spans.length === 0) continue;
    const count = rc.keys.length;
    const isCritical = reqTicks > 0 && rc.maxTicks >= Math.max(1, reqTicks - 1);
    const radiusCells = Math.max(
      1.2,
      Math.hypot(rc.maxX - rc.minX + 1, rc.maxY - rc.minY + 1) * 0.55
    );
    items.push({
      kind: 'encircled',
      ownerFactionId: rc.ownerFactionId,
      startedAt: now,
      durationMs: ENCIRCLEMENT_FX_DURATION_MS,
      spans,
      minX: rc.minX,
      minY: rc.minY,
      maxX: rc.maxX,
      maxY: rc.maxY,
      centerX: rc.sumX / count + 0.5,
      centerY: rc.sumY / count + 0.5,
      radiusCells,
      color: isCritical ? '#ef4444' : '#f59e0b',
      accentColor: isCritical ? '#fecaca' : '#fde68a',
      label: isCritical ? '陥落間近!' : '包囲!',
      seed: ((rc.minX * 73856093) ^ (rc.minY * 19349663) ^ count) >>> 0,
    });
  }
  return items;
}

/**
 * サーバーの `encirclement_collapsed` イベントのバッチ配列から、
 * 盤面再生用の包囲陥落エフェクト配列を生成する。
 */
export function buildCollapseFxItems(
  batches: ReadonlyArray<EncirclementCollapsedBatchPayload> | undefined | null,
  boardWidth: number,
  boardHeight: number,
  factionMap: ReadonlyMap<number, FactionSummary> | null | undefined,
  myFactionId: number,
  now: number
): { items: SiegeFxItem[]; hasMyVictim: boolean; hasMyCapture: boolean } {
  if (!Array.isArray(batches) || batches.length === 0 || boardWidth <= 0 || boardHeight <= 0) {
    return { items: [], hasMyVictim: false, hasMyCapture: false };
  }

  let hasMyVictim = false;
  let hasMyCapture = false;
  const candidates: Array<{ item: SiegeFxItem; cellCount: number }> = [];

  for (const batch of batches) {
    if (!batch || typeof batch !== 'object') continue;
    const victimFid = Math.trunc(Number(batch.victim_faction_id ?? 0));
    const capturingFid = Math.trunc(Number(batch.capturing_faction_id ?? 0));
    const rawCells = Array.isArray(batch.cells) ? batch.cells : [];
    const totalCaptured = Math.max(
      rawCells.length,
      Math.trunc(Number(batch.captured_count ?? 0)) || 0
    );
    if (rawCells.length === 0) continue;

    const isVictim = myFactionId > 0 && myFactionId === victimFid;
    const isCapturer = myFactionId > 0 && myFactionId === capturingFid;
    if (isVictim) hasMyVictim = true;
    if (isCapturer) hasMyCapture = true;

    const rawColorId =
      typeof batch.capturing_color_id === 'number' && Number.isFinite(batch.capturing_color_id)
        ? Math.trunc(batch.capturing_color_id)
        : factionMap?.get(capturingFid)?.color_id;
    const baseColor =
      rawColorId !== undefined
        ? (PALETTE_HEX[rawColorId & 0xff] ?? '#f97316')
        : isVictim
          ? '#ef4444'
          : '#f59e0b';

    const cellMap = new Map<number, { ownerFactionId: number; ticks: number }>();
    for (let i = 0; i < rawCells.length; i++) {
      const pair = rawCells[i];
      if (!Array.isArray(pair) || pair.length < 2) continue;
      const x = Math.trunc(Number(pair[0]));
      const y = Math.trunc(Number(pair[1]));
      if (x < 0 || y < 0 || x >= boardWidth || y >= boardHeight) continue;
      cellMap.set(y * boardWidth + x, { ownerFactionId: capturingFid, ticks: 1 });
    }
    if (cellMap.size === 0) continue;

    const isTruncated = rawCells.length < totalCaptured;
    const clusters = groupIntoConnectedClusters(cellMap, boardWidth, boardHeight, false);
    for (const rc of clusters) {
      const spans = compressCellKeysToSpans(new Set(rc.keys), boardWidth, boardHeight);
      if (spans.length === 0) continue;
      const clusterCount = rc.keys.length;
      // 座標が切り詰められている場合はバッチ総数を単一地点の件数として誤表示せず、一部表示＋勢力間合計を明示する
      const label = isTruncated
        ? isVictim
          ? `包囲陥落 -${clusterCount}（一部表示・合計 -${totalCaptured}）`
          : `包囲陥落! +${clusterCount}（一部表示・合計 +${totalCaptured}）`
        : isVictim
          ? `包囲陥落 -${clusterCount}`
          : `包囲陥落! +${clusterCount}`;
      const radiusCells = Math.max(
        1.5,
        Math.hypot(rc.maxX - rc.minX + 1, rc.maxY - rc.minY + 1) * 0.65
      );
      candidates.push({
        cellCount: clusterCount,
        item: {
          kind: 'collapse',
          cellCount: clusterCount,
          startedAt: now,
          durationMs: COLLAPSE_FX_DURATION_MS,
          spans,
          minX: rc.minX,
          minY: rc.minY,
          maxX: rc.maxX,
          maxY: rc.maxY,
          centerX: rc.sumX / clusterCount + 0.5,
          centerY: rc.sumY / clusterCount + 0.5,
          radiusCells,
          color: baseColor,
          accentColor: isVictim ? '#fecaca' : '#fef08a',
          label,
          isVictim,
          seed: ((rc.minX * 83492791) ^ (rc.minY * 2971215073) ^ clusterCount) >>> 0,
        },
      });
    }
  }

  candidates.sort((a, b) => b.cellCount - a.cellCount);
  return {
    items: candidates.slice(0, MAX_COLLAPSE_FX_CLUSTERS).map((c) => c.item),
    hasMyVictim,
    hasMyCapture,
  };
}

/** 盤面座標が現在のカメラ表示領域内にあるか判定する */
export function isPointVisibleInCamera(
  x: number,
  y: number,
  cam: CameraState,
  cssW: number,
  cssH: number,
  marginCells = 4
): boolean {
  if (cam.zoom <= 0 || cssW <= 0 || cssH <= 0) return false;
  const halfW = (cssW * 0.5) / cam.zoom + marginCells;
  const halfH = (cssH * 0.5) / cam.zoom + marginCells;
  return (
    x >= cam.cx - halfW &&
    x <= cam.cx + halfW &&
    y >= cam.cy - halfH &&
    y <= cam.cy + halfH
  );
}

/** 対象セルのスパン集合が現在のカメラ表示領域と1セルでも交差するか判定する */
export function areSpansVisibleInCamera(
  spans: ReadonlyArray<CessionSpan>,
  cam: CameraState,
  cssW: number,
  cssH: number,
  marginCells = 0
): boolean {
  if (spans.length === 0 || cam.zoom <= 0 || cssW <= 0 || cssH <= 0) return false;
  const halfW = (cssW * 0.5) / cam.zoom + marginCells;
  const halfH = (cssH * 0.5) / cam.zoom + marginCells;
  const visMinX = cam.cx - halfW;
  const visMaxX = cam.cx + halfW;
  const visMinY = cam.cy - halfH;
  const visMaxY = cam.cy + halfH;
  for (let i = 0; i < spans.length; i++) {
    const [y, x1, x2] = spans[i];
    if (y + 1 > visMinY && y < visMaxY && x2 + 1 > visMinX && x1 < visMaxX) {
      return true;
    }
  }
  return false;
}

const siegeHatchCache = new WeakMap<CanvasRenderingContext2D, Map<string, CanvasPattern | null>>();

function getSiegeHatchPattern(
  ctx: CanvasRenderingContext2D,
  strokeStyle: string,
  fillStyle: string
): CanvasPattern | null {
  let ctxCache = siegeHatchCache.get(ctx);
  const key = `${strokeStyle}\0${fillStyle}`;
  if (ctxCache?.has(key)) {
    return ctxCache.get(key) ?? null;
  }
  if (typeof document === 'undefined') return null;
  const tile = document.createElement('canvas');
  tile.width = 10;
  tile.height = 10;
  const tctx = tile.getContext('2d');
  if (!tctx) return null;
  tctx.fillStyle = fillStyle;
  tctx.fillRect(0, 0, 10, 10);
  tctx.strokeStyle = strokeStyle;
  tctx.lineWidth = 1.6;
  tctx.beginPath();
  tctx.moveTo(-2, 10);
  tctx.lineTo(10, -2);
  tctx.moveTo(0, 12);
  tctx.lineTo(12, 0);
  tctx.stroke();
  const pattern = ctx.createPattern(tile, 'repeat');
  if (!ctxCache) {
    ctxCache = new Map();
    siegeHatchCache.set(ctx, ctxCache);
  }
  ctxCache.set(key, pattern);
  return pattern;
}

/** 継続中の包囲領域エフェクト（斜線ハッチ・動く包囲警戒破線・高ズーム時バッジ）を描画する */
export function drawOngoingSiegeOverlay(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  clusters: readonly SiegeClusterGeometry[],
  captureTicks: number,
  now: number,
  reducedMotion: boolean
): void {
  if (clusters.length === 0 || cam.zoom <= 0) return;

  const halfW = (cssW * 0.5) / cam.zoom;
  const halfH = (cssH * 0.5) / cam.zoom;
  const visMinX = cam.cx - halfW - 2;
  const visMaxX = cam.cx + halfW + 2;
  const visMinY = cam.cy - halfH - 2;
  const visMaxY = cam.cy + halfH + 2;

  const reqTicks = Math.max(0, Math.trunc(captureTicks));
  const normalPulse = reducedMotion ? 0.55 : 0.5 + 0.5 * Math.sin(now * 0.0045);
  const criticalPulse = reducedMotion ? 0.72 : 0.5 + 0.5 * Math.sin(now * 0.0085);
  const dashOffset = reducedMotion ? 0 : -(now * 0.022) % 16;

  const amberHatch = getSiegeHatchPattern(
    ctx,
    'rgba(251, 191, 36, 0.52)',
    'rgba(180, 83, 9, 0.24)'
  );
  const criticalHatch = getSiegeHatchPattern(
    ctx,
    'rgba(248, 113, 113, 0.65)',
    'rgba(153, 27, 27, 0.34)'
  );
  const supplyCutHatch = getSiegeHatchPattern(
    ctx,
    'rgba(56, 189, 248, 0.50)',
    'rgba(14, 116, 144, 0.24)'
  );

  ctx.save();
  const minCellPx = cam.zoom < 3 ? 2.5 : cam.zoom;
  const minOff = (minCellPx - cam.zoom) * 0.5;

  for (let ci = 0; ci < clusters.length; ci++) {
    const c = clusters[ci];
    if (c.maxX < visMinX || c.minX > visMaxX || c.maxY < visMinY || c.minY > visMaxY) {
      continue;
    }

    const isSupplyCut = c.kind === 'supply_cut';
    const clusterLimit = Math.max(0, Math.trunc(c.limitTicks ?? reqTicks));
    const pulse = c.isCritical ? criticalPulse : normalPulse;

    // 1. 領域の斜線ハッチ＋脈動ティント
    ctx.globalAlpha = c.isCritical ? 0.58 + pulse * 0.28 : 0.44 + pulse * 0.22;
    ctx.fillStyle = isSupplyCut
      ? (c.isCritical
          ? (criticalHatch ?? 'rgba(239, 68, 68, 0.34)')
          : (supplyCutHatch ?? 'rgba(56, 189, 248, 0.26)'))
      : c.isCritical
        ? (criticalHatch ?? 'rgba(239, 68, 68, 0.34)')
        : (amberHatch ?? 'rgba(245, 158, 11, 0.26)');

    for (let si = 0; si < c.spans.length; si++) {
      const [y, x1, x2] = c.spans[si];
      if (y < visMinY || y > visMaxY || x2 < visMinX || x1 > visMaxX) continue;
      const sx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
      const sy = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
      const sw = Math.max(minCellPx, (x2 - x1 + 1) * cam.zoom + minOff * 2);
      ctx.fillRect(sx, sy, sw, minCellPx);
    }

    // 2. 外周エッジの包囲警戒破線（マーチングアンツ）
    if (c.edges.length > 0) {
      ctx.globalAlpha = 1;
      ctx.beginPath();
      const edges = c.edges;
      for (let ei = 0; ei < edges.length; ei += 4) {
        const x1 = edges[ei];
        const y1 = edges[ei + 1];
        const x2 = edges[ei + 2];
        const y2 = edges[ei + 3];
        if (
          Math.max(x1, x2) < visMinX ||
          Math.min(x1, x2) > visMaxX ||
          Math.max(y1, y2) < visMinY ||
          Math.min(y1, y2) > visMaxY
        ) {
          continue;
        }
        const sx1 = (x1 - cam.cx) * cam.zoom + cssW * 0.5;
        const sy1 = (y1 - cam.cy) * cam.zoom + cssH * 0.5;
        const sx2 = (x2 - cam.cx) * cam.zoom + cssW * 0.5;
        const sy2 = (y2 - cam.cy) * cam.zoom + cssH * 0.5;
        ctx.moveTo(sx1, sy1);
        ctx.lineTo(sx2, sy2);
      }

      const baseLineWidth = Math.max(1.5, Math.min(3.0, cam.zoom * 0.14));
      ctx.lineCap = 'butt';
      // 暗い下地線で明るい盤面色上でも視認性を確保
      ctx.setLineDash([]);
      ctx.lineWidth = baseLineWidth + 1.6;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.78)';
      ctx.stroke();

      // 上層に動く警戒破線
      const dashLen = Math.max(4, Math.min(8, cam.zoom * 0.45));
      ctx.setLineDash([dashLen, dashLen * 0.75]);
      ctx.lineDashOffset = dashOffset;
      ctx.lineWidth = baseLineWidth;
      ctx.strokeStyle = c.isCritical
        ? `rgba(254, 114, 114, ${(0.78 + pulse * 0.22).toFixed(3)})`
        : isSupplyCut
          ? `rgba(125, 211, 252, ${(0.72 + pulse * 0.24).toFixed(3)})`
          : `rgba(251, 191, 36, ${(0.72 + pulse * 0.24).toFixed(3)})`;
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.lineDashOffset = 0;
    }

    // 3. ズームイン時のみクラスター中心へコンパクトな進捗バッジを表示（包囲と補給切れを区別）
    if (cam.zoom >= 14) {
      const cx = (c.centerX - cam.cx) * cam.zoom + cssW * 0.5;
      const cy = (c.centerY - cam.cy) * cam.zoom + cssH * 0.5;
      if (cx >= -40 && cy >= -20 && cx <= cssW + 40 && cy <= cssH + 20) {
        const badgeText = isSupplyCut
          ? clusterLimit > 0
            ? c.isCritical
              ? `消滅間近 ${c.maxTicks}/${clusterLimit}`
              : `補給切れ ${c.maxTicks}/${clusterLimit}`
            : '補給切れ'
          : c.kind === 'active'
            ? '包囲中'
            : clusterLimit > 0
              ? c.isCritical
                ? `陥落間近 ${c.maxTicks}/${clusterLimit}`
                : `包囲 ${c.maxTicks}/${clusterLimit}`
              : '包囲中';
        ctx.font = '700 10px "Segoe UI", "Hiragino Sans", "Yu Gothic UI", sans-serif';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        const textW = ctx.measureText(badgeText).width;
        const padX = 5;
        const bw = textW + padX * 2;
        const bh = 16;
        const bx = cx - bw * 0.5;
        const by = cy - bh * 0.5;

        ctx.globalAlpha = 0.88;
        ctx.fillStyle = c.isCritical
          ? 'rgba(127, 29, 29, 0.92)'
          : isSupplyCut
            ? 'rgba(12, 74, 110, 0.90)'
            : 'rgba(69, 26, 3, 0.88)';
        ctx.strokeStyle = c.isCritical ? '#f87171' : isSupplyCut ? '#38bdf8' : '#fbbf24';
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        if (typeof ctx.roundRect === 'function') {
          ctx.roundRect(bx, by, bw, bh, 4);
        } else {
          ctx.rect(bx, by, bw, bh);
        }
        ctx.fill();
        ctx.stroke();

        ctx.globalAlpha = 1;
        ctx.fillStyle = c.isCritical ? '#fee2e2' : isSupplyCut ? '#e0f2fe' : '#fef3c7';
        ctx.fillText(badgeText, cx, cy + 0.5);
      }
    }
  }

  ctx.restore();
}

/** トランジェントな包囲発生・包囲陥落エフェクトを描画する */
export function drawSiegeFx(
  ctx: CanvasRenderingContext2D,
  cam: CameraState,
  cssW: number,
  cssH: number,
  activeFx: readonly SiegeFxItem[],
  now: number,
  reducedMotion: boolean
): void {
  if (activeFx.length === 0 || cam.zoom <= 0) return;

  ctx.save();
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';

  const minCellPx = cam.zoom < 3 ? 3 : cam.zoom;
  const minOff = (minCellPx - cam.zoom) * 0.5;

  for (let i = 0; i < activeFx.length; i++) {
    const fx = activeFx[i];
    const elapsed = now - fx.startedAt;
    if (elapsed < 0 || elapsed >= fx.durationMs) continue;
    const t = Math.min(1, Math.max(0, elapsed / fx.durationMs));
    const easeOut = 1 - (1 - t) * (1 - t);
    const easeOutCubic = 1 - Math.pow(1 - t, 3);

    const sx = (fx.centerX - cam.cx) * cam.zoom + cssW * 0.5;
    const sy = (fx.centerY - cam.cy) * cam.zoom + cssH * 0.5;
    const baseRadiusPx = Math.min(20, Math.max(14, fx.radiusCells * cam.zoom));

    if (fx.kind === 'encircled') {
      // 包囲発生・進行: 領域警戒フラッシュ + 外→内へ締まる収束リング
      const flashAlpha = (1 - t) * (reducedMotion ? 0.28 : 0.45);
      if (flashAlpha > 0.01) {
        ctx.globalAlpha = flashAlpha;
        ctx.fillStyle = fx.color;
        for (let si = 0; si < fx.spans.length; si++) {
          const [y, x1, x2] = fx.spans[si];
          const rx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
          const ry = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
          const rw = Math.max(minCellPx, (x2 - x1 + 1) * cam.zoom + minOff * 2);
          if (rx + rw < -4 || ry + minCellPx < -4 || rx > cssW + 4 || ry > cssH + 4) continue;
          ctx.fillRect(rx, ry, rw, minCellPx);
        }
      }

      if (!reducedMotion) {
        // 外側から内側へ収束する二重リング
        const outerR = baseRadiusPx * (1.85 - 0.95 * easeOutCubic);
        const innerR = baseRadiusPx * (1.35 - 0.55 * easeOut);
        ctx.globalAlpha = Math.sin(t * Math.PI) * 0.85;
        ctx.lineWidth = 2.6;
        ctx.strokeStyle = fx.color;
        ctx.setLineDash([6, 4]);
        ctx.beginPath();
        ctx.arc(sx, sy, Math.max(6, outerR), 0, Math.PI * 2);
        ctx.stroke();

        ctx.setLineDash([]);
        ctx.lineWidth = 1.6;
        ctx.strokeStyle = fx.accentColor;
        ctx.beginPath();
        ctx.arc(sx, sy, Math.max(4, innerR), 0, Math.PI * 2);
        ctx.stroke();
      }

      if (fx.label) {
        const textAlpha = t < 0.7 ? 1 : (1 - t) / 0.3;
        const textY = sy - 10 - (reducedMotion ? 4 : easeOut * 18);
        ctx.globalAlpha = Math.max(0, textAlpha);
        ctx.font = '800 12px "Segoe UI", "Hiragino Sans", "Yu Gothic UI", sans-serif';
        ctx.lineWidth = 3.5;
        ctx.strokeStyle = 'rgba(9, 14, 26, 0.92)';
        ctx.fillStyle = fx.accentColor;
        ctx.strokeText(fx.label, sx, textY);
        ctx.fillText(fx.label, sx, textY);
      }
      continue;
    }

    // kind === 'collapse': 包囲陥落の制圧フラッシュ + 二重衝撃波 + 飛散パーティクル + フローティングラベル
    // 1. 領域フラッシュ（白閃光 → 制圧勢力色へフェード）
    if (t < 0.55) {
      const ft = t / 0.55;
      const whitePhase = Math.max(0, 1 - ft * 2.6);
      const colorAlpha = (1 - ft) * (reducedMotion ? 0.38 : 0.72);

      ctx.globalAlpha = colorAlpha;
      ctx.fillStyle = fx.color;
      for (let si = 0; si < fx.spans.length; si++) {
        const [y, x1, x2] = fx.spans[si];
        const rx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
        const ry = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
        const rw = Math.max(minCellPx, (x2 - x1 + 1) * cam.zoom + minOff * 2);
        if (rx + rw < -4 || ry + minCellPx < -4 || rx > cssW + 4 || ry > cssH + 4) continue;
        ctx.fillRect(rx, ry, rw, minCellPx);
      }

      if (!reducedMotion && whitePhase > 0.01) {
        ctx.globalAlpha = whitePhase * 0.75;
        ctx.fillStyle = '#ffffff';
        for (let si = 0; si < fx.spans.length; si++) {
          const [y, x1, x2] = fx.spans[si];
          const rx = (x1 - cam.cx) * cam.zoom + cssW * 0.5 - minOff;
          const ry = (y - cam.cy) * cam.zoom + cssH * 0.5 - minOff;
          const rw = Math.max(minCellPx, (x2 - x1 + 1) * cam.zoom + minOff * 2);
          if (rx + rw < -4 || ry + minCellPx < -4 || rx > cssW + 4 || ry > cssH + 4) continue;
          ctx.fillRect(rx, ry, rw, minCellPx);
        }
      }
    }

    // 2. 二重衝撃波リング（重心から外側へ拡大）
    if (!reducedMotion) {
      const count = fx.cellCount ?? 10;
      if (count >= 10 && t < .32) {
        ctx.strokeStyle = fx.accentColor;
        ctx.globalAlpha = .85 * (1 - t / .32);
        ctx.beginPath();
        ctx.arc(sx, sy, baseRadiusPx * (1.6 - 4*t), 0, Math.PI*2);
        ctx.stroke();
      }
      const startR = baseRadiusPx * 0.45;
      const endR = count < 10 ? 22 : count < 50 ? 34 : count < 200 ? 40 : MAX_RING_RADIUS;
      const wave1R = startR + easeOutCubic * (endR - startR);
      ctx.globalAlpha = (1 - t) * 0.9;
      ctx.lineWidth = Math.max(1.5, 4.2 * (1 - t * 0.65));
      ctx.strokeStyle = fx.color;
      ctx.beginPath();
      ctx.arc(sx, sy, wave1R, 0, Math.PI * 2);
      ctx.stroke();

      if (count >= 10 && t > 0.08) {
        const t2 = Math.min(1, (t - 0.08) / 0.92);
        const ease2 = 1 - Math.pow(1 - t2, 3);
        const wave2R = baseRadiusPx * 0.3 + ease2 * endR * 0.55;
        ctx.globalAlpha = (1 - t2) * 0.78;
        ctx.lineWidth = Math.max(1.2, 2.4 * (1 - t2 * 0.5));
        ctx.strokeStyle = fx.accentColor;
        ctx.beginPath();
        ctx.arc(sx, sy, wave2R, 0, Math.PI * 2);
        ctx.stroke();
      }

      // 3. 飛散火花・破片パーティクル
      if (t < 0.82) {
        const pt = t / 0.82;
        const pEase = 1 - Math.pow(1 - pt, 2.6);
        const pAlpha = (1 - pt) * 0.92;
        const particleCount = (count < 10 ? 5 : count < 50 ? 14 : count < 200 ? 30 : 48) * (level === 3 ? 2 : 1);
        const maxDist = Math.max(26, baseRadiusPx * 1.55);

        ctx.globalAlpha = pAlpha;
        for (let pi = 0; pi < particleCount; pi++) {
          const h = ((fx.seed + pi * 2654435761) >>> 0) % 1000;
          const angle = (pi / particleCount) * Math.PI * 2 + (h / 1000) * 0.45;
          const speedMul = 0.58 + ((h * 7) % 100) / 140;
          const dist = (baseRadiusPx * 0.25 + maxDist * pEase) * speedMul;
          const px = sx + Math.cos(angle) * dist;
          const py = sy + Math.sin(angle) * dist;
          const size = Math.max(1.8, (4.2 - pt * 2.4) * (pi % 3 === 0 ? 1.25 : 0.85));
          ctx.fillStyle = pi % 2 === 0 ? fx.accentColor : fx.color;
          ctx.fillRect(px - size * 0.5, py - size * 0.5, size, size);
        }
      }
    }

    // 4. フローティング陥落テキスト
    if (fx.label) {
      const labelAlpha = t < 0.72 ? 1 : (1 - t) / 0.28;
      const banner = (fx.cellCount ?? 0) >= 200;
      const textX = banner ? cssW / 2 : sx;
      ctx.globalAlpha = Math.max(0, labelAlpha);
      const textY = banner ? 48 : sy - 14 - (reducedMotion ? 6 : easeOut * 34);
      if (banner) {
        ctx.fillStyle = '#101729ed';
        ctx.fillRect(textX - 110, textY - 21, 220, 32);
      }
      ctx.font = '800 14px "Segoe UI", "Hiragino Sans", "Yu Gothic UI", sans-serif';
      ctx.lineWidth = 4;
      ctx.strokeStyle = 'rgba(9, 14, 26, 0.95)';
      ctx.fillStyle = fx.isVictim ? '#fca5a5' : '#fde047';
      ctx.strokeText(fx.label, textX, textY);
      ctx.fillText(fx.label, textX, textY);
    }
  }

  ctx.restore();
}

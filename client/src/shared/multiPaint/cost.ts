import { CELL_BYTES, CostConfig } from '../protocol';
import { DEFAULT_COST_CONFIG } from './types';

export function computeEnemyCaptureCost(
  layers: number,
  claimCost: number,
  multiplier: number
): number {
  const raw = layers * claimCost * multiplier;
  return Math.max(1, Math.ceil(raw - 1e-9));
}

export function computeCoreDistanceAddedAp(
  nearestCoreDist: number,
  cfg: CostConfig
): { addedAp: number; distance: number } {
  const rate = Math.min(
    10,
    Math.max(
      0,
      Math.round(cfg.core_distance_rate ?? DEFAULT_COST_CONFIG.core_distance_rate)
    )
  );
  const threshold = cfg.core_distance_threshold ?? DEFAULT_COST_CONFIG.core_distance_threshold;
  const step = Math.max(
    1,
    Math.trunc(cfg.core_distance_step ?? DEFAULT_COST_CONFIG.core_distance_step)
  );
  if (rate <= 0 || nearestCoreDist < 0 || nearestCoreDist <= threshold) {
    return { addedAp: 0, distance: 0 };
  }
  const excess = nearestCoreDist - threshold;
  const steps = Math.floor((excess + step - 1) / step);
  return {
    addedAp: Math.min(65535, steps * rate),
    distance: nearestCoreDist,
  };
}

/**
 * 海越え沿岸奪取時の経由合計中核距離（最寄り同一海域自領土沿岸 P → 最寄り中核 C + P → 対象 T）を算出する。
 * 自勢力に中核が存在しない場合は -1 を返す。
 */
export function computeOverseasCoastalCoreDistance(
  seaDist: number,
  ports: ReadonlyArray<{ x: number; y: number }>,
  findPortCoreDist: (px: number, py: number) => number,
  earlyStopDist = 0
): number {
  if (ports.length === 0) return -1;
  const stopDist = Math.max(0, earlyStopDist);
  let minPortCoreDist = Number.MAX_SAFE_INTEGER;
  for (let i = 0; i < ports.length; i++) {
    const p = ports[i];
    const d = findPortCoreDist(p.x, p.y);
    if (d < 0) return -1;
    if (d < minPortCoreDist) {
      minPortCoreDist = d;
      if (minPortCoreDist <= stopDist) break;
    }
  }
  return minPortCoreDist === Number.MAX_SAFE_INTEGER ? -1 : seaDist + minPortCoreDist;
}

export function computeActionCost(
  baseCost: number,
  coreAddedAp: number
): number {
  return Math.min(65535, Math.max(1, Math.round(baseCost + Math.max(0, coreAddedAp))));
}

/**
 * 指定座標から最も近い自勢力中核マスまでのチェビシェフ距離を返す（中核なしは -1）。
 * cutoff 指定時はまず中心周辺 (2*cutoff+1)^2 の小矩形内を探索し、見つからなければ全盤面走査する。
 */
export function scanNearestCoreChebyshevDistWithCutoff(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  tx: number,
  ty: number,
  fid: number,
  cutoff?: number,
  skipCutoffBox = false,
  boardHeight: number = boardWidth
): number {
  if (
    fid <= 0 ||
    boardWidth <= 0 ||
    boardHeight <= 0 ||
    tx < 0 ||
    ty < 0 ||
    tx >= boardWidth ||
    ty >= boardHeight
  ) {
    return -1;
  }
  if (rawCells.length < boardWidth * boardHeight * CELL_BYTES) return -1;
  let best = Number.MAX_SAFE_INTEGER;
  if (
    !skipCutoffBox &&
    cutoff !== undefined &&
    cutoff >= 0 &&
    cutoff <= 64 &&
    2 * cutoff + 1 < Math.min(boardWidth, boardHeight)
  ) {
    const minX = Math.max(0, tx - cutoff);
    const maxX = Math.min(boardWidth - 1, tx + cutoff);
    const minY = Math.max(0, ty - cutoff);
    const maxY = Math.min(boardHeight - 1, ty + cutoff);
    for (let y = minY; y <= maxY; y++) {
      const dy = Math.abs(y - ty);
      if (dy >= best) continue;
      const rowStart = y * boardWidth;
      for (let x = minX; x <= maxX; x++) {
        const off = (rowStart + x) * CELL_BYTES;
        if (
          (rawCells[off] & 0x01) === 1 &&
          (rawCells[off + 3] & 0x01) !== 0 &&
          (rawCells[off + 4] | (rawCells[off + 5] << 8)) === fid
        ) {
          const d = Math.max(Math.abs(x - tx), dy);
          if (d < best) {
            best = d;
            if (d <= 1 || d <= cutoff) return d;
          }
        }
      }
    }
    if (best <= cutoff) return best;
  }
  for (let y = 0; y < boardHeight; y++) {
    const dy = Math.abs(y - ty);
    if (dy >= best) continue;
    const rowStart = y * boardWidth;
    for (let x = 0; x < boardWidth; x++) {
      const off = (rowStart + x) * CELL_BYTES;
      if (
        (rawCells[off] & 0x01) === 1 &&
        (rawCells[off + 3] & 0x01) !== 0 &&
        (rawCells[off + 4] | (rawCells[off + 5] << 8)) === fid
      ) {
        const d = Math.max(Math.abs(x - tx), dy);
        if (d < best) {
          best = d;
          if (d <= 1 || (cutoff !== undefined && d <= cutoff)) return d;
        }
      }
    }
  }
  return best === Number.MAX_SAFE_INTEGER ? -1 : best;
}

/**
 * ライブ盤面の最寄り中核距離と、同一バッチ内で差分未反映の仮中核座標群との最小チェビシェフ距離を合成する
 */
export function mergePendingCoreDist(
  liveCoreDist: number | undefined,
  x: number,
  y: number,
  pendingCoreCoords: Iterable<{ x: number; y: number }>
): number | undefined {
  let best =
    liveCoreDist !== undefined && liveCoreDist >= 0 ? liveCoreDist : Number.MAX_SAFE_INTEGER;
  let hasPending = false;
  for (const vc of pendingCoreCoords) {
    hasPending = true;
    const d = Math.max(Math.abs(x - vc.x), Math.abs(y - vc.y));
    if (d < best) {
      best = d;
      if (best === 0) break;
    }
  }
  if (!hasPending) return liveCoreDist;
  return best === Number.MAX_SAFE_INTEGER ? -1 : best;
}

export function scanNearestCoreChebyshevDist(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  tx: number,
  ty: number,
  fid: number,
  boardHeight: number = boardWidth
): number {
  return scanNearestCoreChebyshevDistWithCutoff(
    rawCells,
    boardWidth,
    tx,
    ty,
    fid,
    undefined,
    false,
    boardHeight
  );
}

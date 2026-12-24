import { CELL_BYTES, GPU_SEA_FACTION_ID, isPackedOldCoreCell, packCellToRgba8ui } from '../protocol';
import type { TimelapseLeaderboardSnapshot } from './types';

/** 保存形式には触れず、表示に必要な派生データだけをパックと同じ走査で作る。 */
export function prepareFrame(
  raw: Uint8Array, ticks: number, layers: number, labels: boolean, ranking: boolean
) {
  const total = raw.length / CELL_BYTES;
  const gpu = new Uint8Array(total * 4);
  const owners = labels ? new Uint16Array(total) : undefined;
  const counts = ranking ? new Uint32Array(65536) : undefined;
  const ids: number[] = [];
  let hasOldCore = false;
  let totalLandCells = 0;
  let occupiedCells = 0;
  for (let i = 0; i < total; i++) {
    packCellToRgba8ui(raw, i, gpu, ticks, layers);
    const off = i * 4;
    if (!hasOldCore && isPackedOldCoreCell(gpu, off)) hasOldCore = true;
    if (owners && (raw[i * CELL_BYTES] & 1)) {
      owners[i] = raw[i * CELL_BYTES + 4] | (raw[i * CELL_BYTES + 5] << 8);
    }
    if (!counts) continue;
    const fid = gpu[off + 2] | (gpu[off + 3] << 8);
    if (fid === GPU_SEA_FACTION_ID) continue;
    totalLandCells++;
    if (!fid) continue;
    occupiedCells++;
    if (counts[fid]++ === 0) ids.push(fid);
  }
  const leaderboard: TimelapseLeaderboardSnapshot | undefined = counts ? {
    totalLandCells, occupiedCells,
    entries: ids.map(factionId => ({ factionId, territoryCount: counts[factionId] }))
      .sort((a, b) => b.territoryCount - a.territoryCount || a.factionId - b.factionId),
  } : undefined;
  return { gpu, hasOldCore, owners, leaderboard };
}

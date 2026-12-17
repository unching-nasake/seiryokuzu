import { buildCessionSeaCache, collectFactionsAdjacentToFaction, countFactionTerritoryAndCores } from '../../shared/cession';
import type { CessionDirection } from '../../shared/protocol';
import { readCachedRawSnapshot, type SharedBoardBuffers } from '../../shared/sab';

export type AnalysisInput = Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'boardWidth' | 'boardHeight'> & {
  faction: number;
  direction: CessionDirection;
};

export function analyzeCession(input: AnalysisInput, regions?: Uint32Array | null) {
  const { boardWidth: w, boardHeight: h, faction, direction } = input;
  const snap = readCachedRawSnapshot(input, { current: null });
  if (!snap.ok) return null;
  const cells = snap.value;
  const seaCache = buildCessionSeaCache(cells, w, regions, h);
  const totalsByFaction = new Map<number, ReturnType<typeof countFactionTerritoryAndCores>>();
  let ids: number[] = [];
  if (direction === 'request') {
    ids = collectFactionsAdjacentToFaction(cells, w, faction, seaCache, h, totalsByFaction);
  } else {
    totalsByFaction.set(faction, countFactionTerritoryAndCores(cells, w, faction, h));
  }
  return { cells, seaCache, ids, totalsByFaction };
}

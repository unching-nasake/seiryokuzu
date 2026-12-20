import { buildCessionSeaCache, collectFactionsAdjacentToFaction, countFactionTerritoryAndCores } from '../../shared/cession';
import type { CessionDirection } from '../../shared/protocol';
import { sabTrySnapshotReadWithSeq, type SharedBoardBuffers } from '../../shared/sab';

export type AnalysisInput = Pick<SharedBoardBuffers, 'rawCells' | 'ctrl' | 'boardWidth' | 'boardHeight'> & {
  faction: number;
  direction: CessionDirection;
  rev: number;
};

export function analyzeCession(input: AnalysisInput, regions?: Uint32Array | null) {
  const { rawCells, ctrl, boardWidth: w, boardHeight: h, faction, direction } = input;
  let cells: Uint8Array;
  let rev: number;
  if (ctrl) {
    const data = new Uint8Array(rawCells.length);
    const snap = sabTrySnapshotReadWithSeq(ctrl, () => {
      data.set(rawCells);
    }, 4);
    if (!snap.ok) return null;
    cells = data;
    rev = snap.seq;
  } else {
    cells = rawCells;
    rev = input.rev;
  }
  const seaCache = buildCessionSeaCache(cells, w, regions, h);
  const totalsByFaction = new Map<number, ReturnType<typeof countFactionTerritoryAndCores>>();
  let ids: number[] = [];
  if (direction === 'request') {
    ids = collectFactionsAdjacentToFaction(cells, w, faction, seaCache, h, totalsByFaction);
  } else {
    totalsByFaction.set(faction, countFactionTerritoryAndCores(cells, w, faction, h));
  }
  return { cells, seaCache, ids, totalsByFaction, rev };
}

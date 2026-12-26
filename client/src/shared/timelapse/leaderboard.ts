import {
  GPU_SEA_FACTION_ID,
  TimelapseAllianceSnapshotEntry,
  TimelapseFactionMeta,
} from '../protocol';
import {
  resolveTimelapseFactionColorId,
  resolveTimelapseFactionName,
} from './events';
import {
  MAX_TIMELAPSE_LEADERBOARD_CACHE,
  putTimelapseCacheEntry,
  touchTimelapseCacheEntry,
  TimelapseAllianceLeaderboardRow,
  TimelapseFactionCountEntry,
  TimelapseLeaderboardRow,
  TimelapseLeaderboardSnapshot,
  TimelapseLeaderboardState,
} from './types';

/** GPU 盤面テクスチャ (RGBA8UI, 4B/cell) から勢力別の領土数スナップショットを集計する */
export function computeTimelapseLeaderboardFromGpu(
  gpu: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth
): TimelapseLeaderboardSnapshot {
  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0
  ) {
    return { totalLandCells: 0, occupiedCells: 0, entries: [] };
  }
  const totalCells = boardWidth * boardHeight;
  if (gpu.byteLength < totalCells * 4) {
    return { totalLandCells: 0, occupiedCells: 0, entries: [] };
  }

  let totalLandCells = 0;
  let occupiedCells = 0;
  const counts = new Map<number, number>();
  let lastFid = -1;
  let run = 0;

  for (let i = 0, len = totalCells * 4; i < len; i += 4) {
    const fid = gpu[i + 2] | (gpu[i + 3] << 8);
    if (fid === GPU_SEA_FACTION_ID) continue;
    totalLandCells++;
    if (fid === 0) continue;
    occupiedCells++;
    if (fid === lastFid) {
      run++;
      continue;
    }
    if (run > 0) {
      counts.set(lastFid, (counts.get(lastFid) ?? 0) + run);
    }
    lastFid = fid;
    run = 1;
  }
  if (run > 0) {
    counts.set(lastFid, (counts.get(lastFid) ?? 0) + run);
  }

  const entries: TimelapseFactionCountEntry[] = Array.from(counts.entries(), ([factionId, territoryCount]) => ({
    factionId,
    territoryCount,
  }));
  entries.sort((a, b) => b.territoryCount - a.territoryCount || a.factionId - b.factionId);

  return { totalLandCells, occupiedCells, entries };
}

/** フレームID単位のLRUキャッシュを使って現在・直前フレームのリーダーボード状態を解決する */
export function resolveTimelapseLeaderboardState(
  cache: Map<number, TimelapseLeaderboardSnapshot>,
  frames: readonly { id: number; tick_number: number }[],
  index: number,
  gpu: Uint8Array,
  boardWidth: number,
  boardHeight: number = boardWidth,
  maxEntries: number = MAX_TIMELAPSE_LEADERBOARD_CACHE
): TimelapseLeaderboardState | null {
  const meta = frames[index];
  if (!meta) return null;

  let current = touchTimelapseCacheEntry(cache, meta.id);
  if (!current) {
    current = computeTimelapseLeaderboardFromGpu(gpu, boardWidth, boardHeight);
    putTimelapseCacheEntry(cache, meta.id, current, maxEntries);
  }

  const prevMeta = index > 0 ? frames[index - 1] : undefined;
  const prev = prevMeta ? (cache.get(prevMeta.id) ?? null) : null;
  return {
    frameId: meta.id,
    tickNumber: meta.tick_number,
    current,
    prev,
  };
}

/** 現在・直前フレームの集計結果からリーダーボード表示用の行データを構築する */
export function buildTimelapseLeaderboardRows(
  current: TimelapseLeaderboardSnapshot | null,
  prev: TimelapseLeaderboardSnapshot | null,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined,
  limit?: number
): TimelapseLeaderboardRow[] {
  if (!current || current.entries.length === 0) {
    return [];
  }

  let prevRankMap: Map<number, number> | null = null;
  let prevCountMap: Map<number, number> | null = null;
  if (prev) {
    prevRankMap = new Map();
    prevCountMap = new Map();
    for (let i = 0; i < prev.entries.length; i++) {
      const e = prev.entries[i];
      prevRankMap.set(e.factionId, i + 1);
      prevCountMap.set(e.factionId, e.territoryCount);
    }
  }

  const maxRows =
    limit !== undefined && limit > 0
      ? Math.min(limit, current.entries.length)
      : current.entries.length;
  const topCount = current.entries[0]?.territoryCount ?? 0;
  const rows: TimelapseLeaderboardRow[] = [];

  for (let i = 0; i < maxRows; i++) {
    const entry = current.entries[i];
    const rank = i + 1;
    const meta = factionMap.get(entry.factionId);
    const name = resolveTimelapseFactionName(meta, frameId) ?? `勢力 #${entry.factionId}`;
    const colorId = resolveTimelapseFactionColorId(meta, frameId);
    const sharePct =
      current.totalLandCells > 0 ? (entry.territoryCount / current.totalLandCells) * 100 : 0;
    const leaderRatioPct = topCount > 0 ? (entry.territoryCount / topCount) * 100 : 0;

    let deltaCells: number | null = null;
    let rankDelta: number | null = null;
    let isNew = false;
    if (prevRankMap && prevCountMap) {
      const prevCount = prevCountMap.get(entry.factionId);
      const prevRank = prevRankMap.get(entry.factionId);
      if (prevCount === undefined || prevRank === undefined) {
        deltaCells = entry.territoryCount;
        rankDelta = null;
        isNew = true;
      } else {
        deltaCells = entry.territoryCount - prevCount;
        rankDelta = prevRank - rank;
      }
    }

    rows.push({
      rank,
      factionId: entry.factionId,
      name,
      colorId,
      territoryCount: entry.territoryCount,
      sharePct,
      leaderRatioPct,
      deltaCells,
      rankDelta,
      isNew,
    });
  }

  return rows;
}

interface AggregatedAllianceLeaderboardEntry {
  key: string;
  isAlliance: boolean;
  entityId: number;
  name: string;
  colorId: number;
  territoryCount: number;
  memberIds: number[];
}

function aggregateTimelapseLeaderboardByAlliance(
  snapshot: TimelapseLeaderboardSnapshot,
  alliances: readonly TimelapseAllianceSnapshotEntry[]
): AggregatedAllianceLeaderboardEntry[] {
  const allianceByFaction = new Map<number, TimelapseAllianceSnapshotEntry>();
  const rosterByAllianceId = new Map<number, number[]>();
  for (let i = 0; i < alliances.length; i++) {
    const al = alliances[i];
    let roster = rosterByAllianceId.get(al.id);
    if (!roster) {
      roster = [];
      rosterByAllianceId.set(al.id, roster);
    }
    for (let j = 0; j < al.members.length; j++) {
      const fid = al.members[j];
      // 同一勢力が複数同盟に重複していた場合は先頭の同盟だけを採用し、名簿と領土帰属を一致させて二重計上を防ぐ
      if (!allianceByFaction.has(fid)) {
        allianceByFaction.set(fid, al);
        roster.push(fid);
      }
    }
  }

  const grouped = new Map<number, AggregatedAllianceLeaderboardEntry>();
  const result: AggregatedAllianceLeaderboardEntry[] = [];

  for (let i = 0; i < snapshot.entries.length; i++) {
    const entry = snapshot.entries[i];
    const al = allianceByFaction.get(entry.factionId);
    if (!al) {
      result.push({
        key: `faction:${entry.factionId}`,
        isAlliance: false,
        entityId: entry.factionId,
        name: '',
        colorId: 0,
        territoryCount: entry.territoryCount,
        memberIds: [entry.factionId],
      });
      continue;
    }
    const existing = grouped.get(al.id);
    if (existing) {
      existing.territoryCount += entry.territoryCount;
    } else {
      const agg: AggregatedAllianceLeaderboardEntry = {
        key: `alliance:${al.id}`,
        isAlliance: true,
        entityId: al.id,
        name: al.name,
        colorId: al.color_id,
        territoryCount: entry.territoryCount,
        memberIds: rosterByAllianceId.get(al.id) ?? [],
      };
      grouped.set(al.id, agg);
      result.push(agg);
    }
  }

  result.sort(
    (a, b) =>
      b.territoryCount - a.territoryCount ||
      (a.isAlliance === b.isAlliance ? a.entityId - b.entityId : a.isAlliance ? -1 : 1)
  );
  return result;
}

/**
 * 同盟単位（未加盟勢力は単独行）で集計したリーダーボード行データを構築する。
 * alliances と prevAlliances は null/undefined（未記録）と空配列（同盟なし）を区別する。
 * 現在・直前フレームの両方で同盟データが記録されている場合のみ増減・順位変動・NEW を算出する。
 */
export function buildTimelapseAllianceLeaderboardRows(
  current: TimelapseLeaderboardSnapshot | null,
  prev: TimelapseLeaderboardSnapshot | null,
  factionMap: ReadonlyMap<number, TimelapseFactionMeta>,
  frameId: number | null | undefined,
  alliances: readonly TimelapseAllianceSnapshotEntry[] | null | undefined,
  prevAlliances: readonly TimelapseAllianceSnapshotEntry[] | null | undefined,
  limit?: number
): {
  rows: TimelapseAllianceLeaderboardRow[];
  totalAllianceCount: number;
  totalSoloFactionCount: number;
  totalRowCount: number;
} {
  if (!current || current.entries.length === 0) {
    return { rows: [], totalAllianceCount: 0, totalSoloFactionCount: 0, totalRowCount: 0 };
  }

  const hasCurrentAlliances = alliances !== undefined && alliances !== null;
  const hasPrevAlliances = prevAlliances !== undefined && prevAlliances !== null;
  const aggregated = aggregateTimelapseLeaderboardByAlliance(
    current,
    hasCurrentAlliances ? alliances : []
  );
  let totalAllianceCount = 0;
  let totalSoloFactionCount = 0;
  for (let i = 0; i < aggregated.length; i++) {
    if (aggregated[i].isAlliance) totalAllianceCount++;
    else totalSoloFactionCount++;
  }

  let prevRankMap: Map<string, number> | null = null;
  let prevCountMap: Map<string, number> | null = null;
  if (hasCurrentAlliances && prev && hasPrevAlliances) {
    const prevAgg = aggregateTimelapseLeaderboardByAlliance(prev, prevAlliances);
    prevRankMap = new Map();
    prevCountMap = new Map();
    for (let i = 0; i < prevAgg.length; i++) {
      prevRankMap.set(prevAgg[i].key, i + 1);
      prevCountMap.set(prevAgg[i].key, prevAgg[i].territoryCount);
    }
  }

  const maxRows =
    limit !== undefined && limit > 0 ? Math.min(limit, aggregated.length) : aggregated.length;
  const topCount = aggregated[0]?.territoryCount ?? 0;
  const rows: TimelapseAllianceLeaderboardRow[] = [];

  for (let i = 0; i < maxRows; i++) {
    const entry = aggregated[i];
    const rank = i + 1;
    let name = entry.name;
    let colorId = entry.colorId;
    if (!entry.isAlliance) {
      const meta = factionMap.get(entry.entityId);
      name = resolveTimelapseFactionName(meta, frameId) ?? `勢力 #${entry.entityId}`;
      colorId = resolveTimelapseFactionColorId(meta, frameId);
    }

    const sharePct =
      current.totalLandCells > 0 ? (entry.territoryCount / current.totalLandCells) * 100 : 0;
    const leaderRatioPct = topCount > 0 ? (entry.territoryCount / topCount) * 100 : 0;

    let deltaCells: number | null = null;
    let rankDelta: number | null = null;
    let isNew = false;
    if (prevRankMap && prevCountMap) {
      const prevCount = prevCountMap.get(entry.key);
      const prevRank = prevRankMap.get(entry.key);
      if (prevCount === undefined || prevRank === undefined) {
        deltaCells = entry.territoryCount;
        rankDelta = null;
        isNew = true;
      } else {
        deltaCells = entry.territoryCount - prevCount;
        rankDelta = prevRank - rank;
      }
    }

    rows.push({
      key: entry.key,
      rank,
      isAlliance: entry.isAlliance,
      entityId: entry.entityId,
      name,
      colorId,
      territoryCount: entry.territoryCount,
      sharePct,
      leaderRatioPct,
      memberCount: entry.memberIds.length,
      memberIds: entry.memberIds,
      deltaCells,
      rankDelta,
      isNew,
    });
  }

  return {
    rows,
    totalAllianceCount,
    totalSoloFactionCount,
    totalRowCount: aggregated.length,
  };
}

/** 確定済み戦績に、各戦線で交戦中のペアの戦績を一度だけ加算する。 */
export function recordedCampaigns(
  fronts: readonly import('../protocol').TimelapseCampaignSnapshotEntry[],
  warsByCampaign: ReadonlyMap<number, readonly import('../protocol').TimelapseWarSnapshotEntry[]> = new Map(),
) {
  const groups = new Map<number, typeof fronts[number][]>();
  for (const front of fronts) {
    const id = front.parent_id ?? front.id;
    const group = groups.get(id);
    if (group) group.push(front);
    else groups.set(id, [front]);
  }
  return Array.from(groups, ([id, sources]) => {
    const scores = new Map<number, { captured: number; lost: number }>();
    for (const source of sources) {
      for (const m of source.members ?? []) {
        if (!m.joined) continue;
        const score = scores.get(m.fid) ?? { captured: 0, lost: 0 };
        score.captured += m.captured;
        score.lost += m.lost;
        scores.set(m.fid, score);
      }
      for (const w of warsByCampaign.get(source.id) ?? []) {
        const a = scores.get(w.a), b = scores.get(w.b);
        if (!a || !b) continue;
        a.captured += w.a_captures;
        a.lost += w.b_captures;
        b.captured += w.b_captures;
        b.lost += w.a_captures;
      }
    }
    return { id, sources, scores };
  });
}

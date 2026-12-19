import { supportedDistance } from '../diplomacy';
import {
  addCoastalCellBySea,
  applyWeightedAttackDiscountTotal,
  buildWarAdjacencyMap,
  computeEffectiveEncirclementDiscountPct,
  createEncirclementScanCache,
  findNearestOverseasCoastalCells,
  getCellAdjacentSeaRegions,
  getCellEncirclementTicks,
  getFactionCoastalCellsBySea,
  isCellEncircled,
} from '../encirclement';
import {
  CELL_BYTES,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  MAX_LAYERS,
  PALETTE_SIZE,
  readCellOldCoreTtl,
} from '../protocol';
import {
  computeActionCost,
  computeCoreDistanceAddedAp,
  computeEnemyCaptureCost,
  computeOverseasCoastalCoreDistance,
  mergePendingCoreDist,
  scanNearestCoreChebyshevDist,
} from './cost';
import {
  cellKey,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  MultiSelectCell,
  MultiSelectPlan,
  MultiSelectPlannedItem,
  MultiSelectPlanParams,
  MultiSelectSatisfiedItem,
  MultiSelectSkippedItem,
  MultiSelectStepKind,
  MultiSelectWarTargetSummary,
  MultiSelectWithoutWarPlan,
  NON_WAR_NO_PERM_REASON,
  normalizeMultiSelectTargetLayers,
} from './types';

interface PaintCandidate {
  x: number;
  y: number;
  key: number;
  origIdx: number;
  kind: Exclude<MultiSelectStepKind, 'recolor'>;
  colorId: number | null;
  baseCost: number;
  startLayers: number;
  targetFactionId: number;
  needsWarConfirm: boolean;
  requiresAutoJoin?: boolean;
}

/** 最小ヒープ（昇順）へ値を追加する */
function minHeapPush(heap: number[], val: number): void {
  let i = heap.length;
  heap.push(val);
  while (i > 0) {
    const p = (i - 1) >> 1;
    if (heap[p] <= val) break;
    heap[i] = heap[p];
    i = p;
  }
  heap[i] = val;
}

/** 最小ヒープから最小値を取り出す */
function minHeapPop(heap: number[]): number {
  const top = heap[0];
  const last = heap.pop()!;
  if (heap.length > 0) {
    let i = 0;
    const len = heap.length;
    while (true) {
      const l = (i << 1) + 1;
      if (l >= len) break;
      const r = l + 1;
      const smallest = r < len && heap[r] < heap[l] ? r : l;
      if (last <= heap[smallest]) break;
      heap[i] = heap[smallest];
      i = smallest;
    }
    heap[i] = last;
  }
  return top;
}

/**
 * 選択された複数マスの実行計画（隣接優先ソート・飛び地最小化・中核距離見積もり・AP見積もり・除外理由）を作成する
 */
export function planMultiSelectExecution(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  selectedCells: readonly MultiSelectCell[],
  params: MultiSelectPlanParams,
  findNearestOwnedDist: (x: number, y: number, myFactionId: number) => number,
  findNearestCoreDist?: (x: number, y: number, myFactionId: number) => number,
  boardHeight: number = boardWidth
): MultiSelectPlan {
  const executable: MultiSelectPlannedItem[] = [];
  const alreadySatisfied: MultiSelectSatisfiedItem[] = [];
  const skipped: MultiSelectSkippedItem[] = [];
  const counts = { claim: 0, reinforce: 0, capture: 0, recolor: 0 };
  const maxLayers = params.maxLayers ?? MAX_LAYERS;
  const effectiveTargetLayers =
    params.mode === 0 ? normalizeMultiSelectTargetLayers(params.targetLayers, maxLayers) : null;

  if (
    !Number.isInteger(boardWidth) ||
    boardWidth <= 0 ||
    !Number.isInteger(boardHeight) ||
    boardHeight <= 0 ||
    rawCells.length < boardWidth * boardHeight * CELL_BYTES
  ) {
    return {
      executable,
      alreadySatisfied,
      skipped,
      totalCostAp: 0,
      totalActionCount: 0,
      targetLayers: effectiveTargetLayers,
      insufficientAp: false,
      counts,
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
  }

  const seen = new Set<number>();
  const uniqueCells: Array<{ x: number; y: number; key: number; colorId: number | null }> = [];
  for (const c of selectedCells) {
    if (!Number.isInteger(c.x) || !Number.isInteger(c.y)) continue;
    if (c.x < 0 || c.y < 0 || c.x >= boardWidth || c.y >= boardHeight) {
      skipped.push({ x: c.x, y: c.y, key: -1, reason: '盤面範囲外です' });
      continue;
    }
    const key = cellKey(c.x, c.y, boardWidth);
    if (seen.has(key)) continue;
    seen.add(key);
    uniqueCells.push({
      x: c.x,
      y: c.y,
      key,
      colorId: typeof c.colorId === 'number' ? c.colorId : null,
    });
  }

  if (uniqueCells.length === 0) {
    return {
      executable,
      alreadySatisfied,
      skipped,
      totalCostAp: 0,
      totalActionCount: 0,
      targetLayers: effectiveTargetLayers,
      insufficientAp: false,
      counts,
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
  }

  let globalBlockReason: string | null = null;
  if (params.phase !== 'active') {
    globalBlockReason =
      params.phase === 'preparation' ? '開催開始まで実行できません' : 'シーズン終了・閲覧専用';
  } else if (params.isLoggedIn === false) {
    globalBlockReason = 'ログインが必要です';
  } else if (params.myFactionId <= 0) {
    globalBlockReason = '先に勢力を設立または参加してください';
  } else if (params.mode === 1 && !params.canRecolor) {
    globalBlockReason = '所属勢力でマス色変更権限がありません';
  } else if (
    params.mode === 1 &&
    (!Number.isInteger(params.selectedColorId) || params.selectedColorId < 0 || params.selectedColorId >= PALETTE_SIZE)
  ) {
    globalBlockReason = '無効な色が選択されています';
  }

  if (globalBlockReason !== null) {
    for (const c of uniqueCells) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: globalBlockReason });
    }
    return {
      executable,
      alreadySatisfied,
      skipped,
      totalCostAp: 0,
      totalActionCount: 0,
      targetLayers: effectiveTargetLayers,
      insufficientAp: false,
      counts,
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
  }

  // マス色変更モード
  if (params.mode === 1) {
    for (const c of uniqueCells) {
      const off = c.key * CELL_BYTES;
      const terrain = rawCells[off] & 0x01;
      const colorId = rawCells[off + 1] & 0xff;
      const factionId = rawCells[off + 4] | (rawCells[off + 5] << 8);
      if (terrain === 0) {
        skipped.push({ x: c.x, y: c.y, key: c.key, reason: '海域' });
      } else if (factionId !== params.myFactionId) {
        skipped.push({ x: c.x, y: c.y, key: c.key, reason: '自勢力のマスのみ色変更可能です' });
      } else if (colorId === params.selectedColorId) {
        skipped.push({ x: c.x, y: c.y, key: c.key, reason: '現在と同じ色です' });
      } else {
        executable.push({
          x: c.x,
          y: c.y,
          key: c.key,
          kind: 'recolor',
          colorId: params.selectedColorId,
          costAp: 0,
          firstStepCostAp: 0,
          baseCostAp: 0,
          actionCount: 1,
          isEnclave: false,
          coreDistance: 0,
          coreDistanceAddedAp: 0,
          targetFactionId: params.myFactionId,
          needsWarConfirm: false,
          order: executable.length + 1,
        });
        counts.recolor += 1;
      }
    }
    return {
      executable,
      alreadySatisfied,
      skipped,
      totalCostAp: 0,
      totalActionCount: executable.length,
      targetLayers: null,
      insufficientAp: false,
      counts,
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
  }

  // 塗るモード
  const cfg = { ...DEFAULT_COST_CONFIG, ...(params.costConfig ?? {}) };
  const corePenaltyEnabled = cfg.core_distance_rate > 0;
  const encirclementDiscountPct = Math.max(
    0,
    Math.trunc(cfg.encirclement_attack_discount_pct)
  );
  const encirclementBonusEnabled = encirclementDiscountPct > 0;
  const warAdjMap = encirclementBonusEnabled
    ? buildWarAdjacencyMap(params.allWarPairs)
    : null;
  // 保護中のマスは自動参戦が成立した勢力だけ後から探索対象に戻す。
  const protectedIndices = new Map<number, number[]>();
  const declaredWars = new Set<number>();
  let virtualSeaSupplySupport: Record<string, readonly number[]> | undefined;
  let allianceMembersByFaction: Map<number, readonly number[]> | null = null;
  if (params.allianceGroups && params.allianceGroups.length > 0) {
    allianceMembersByFaction = new Map<number, readonly number[]>();
    for (const members of params.allianceGroups) {
      if (members.length < 2) continue;
      for (const fid of members) {
        allianceMembersByFaction.set(fid, members);
      }
    }
  }
  const encScanCache =
    params.encirclementCache &&
    params.encirclementCache.boardWidth === boardWidth &&
    params.encirclementCache.boardHeight === boardHeight
      ? params.encirclementCache
      : createEncirclementScanCache(boardWidth, boardHeight);
  const virtualCoastalCellsBySea = new Map<number, number[]>();
  let virtualCoastalVersion = 0;
  const resolveNearestCoreDist =
    findNearestCoreDist ??
    ((x: number, y: number, fid: number) =>
      scanNearestCoreChebyshevDist(rawCells, boardWidth, x, y, fid, boardHeight));
  const candidates: PaintCandidate[] = [];

  for (let i = 0; i < uniqueCells.length; i++) {
    const c = uniqueCells[i];
    const off = c.key * CELL_BYTES;
    const terrain = rawCells[off] & 0x01;
    const layers = rawCells[off + 2];
    const isCore = (rawCells[off + 3] & 0x01) !== 0;
    const factionId = rawCells[off + 4] | (rawCells[off + 5] << 8);

    if (terrain === 0) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: '海マスは塗れません' });
      continue;
    }

    if (c.colorId !== null) {
      if (!Number.isInteger(c.colorId) || c.colorId < 0 || c.colorId >= PALETTE_SIZE) {
        skipped.push({ x: c.x, y: c.y, key: c.key, reason: '無効な色が選択されています' });
        continue;
      }
      if (!params.canRecolor) {
        skipped.push({ x: c.x, y: c.y, key: c.key, reason: '所属勢力でマス色変更権限がありません' });
        continue;
      }
    }

    if (factionId === 0) {
      candidates.push({
        x: c.x,
        y: c.y,
        key: c.key,
        origIdx: i,
        kind: 'claim',
        colorId: c.colorId,
        baseCost: cfg.claim_cost,
        startLayers: 0,
        targetFactionId: 0,
        needsWarConfirm: false,
      });
    } else if (factionId === params.myFactionId) {
      if (effectiveTargetLayers !== null) {
        if (layers >= effectiveTargetLayers) {
          alreadySatisfied.push({ x: c.x, y: c.y, key: c.key, layers });
          continue;
        }
      } else if (layers >= maxLayers) {
        skipped.push({
          x: c.x,
          y: c.y,
          key: c.key,
          reason: `最大${maxLayers}層に到達しています`,
        });
        continue;
      }
      candidates.push({
        x: c.x,
        y: c.y,
        key: c.key,
        origIdx: i,
        kind: 'reinforce',
        colorId: c.colorId,
        baseCost: cfg.reinforce_cost,
        startLayers: layers,
        targetFactionId: params.myFactionId,
        needsWarConfirm: false,
      });
    } else {
      const atWar = params.warFactionIds.has(factionId);
      if (params.support?.allies[0].includes(factionId) || (!atWar && params.support?.invitations.includes(factionId))) {
        skipped.push({x:c.x, y:c.y, key:c.key, reason:params.support.allies[0].includes(factionId)
          ? '同盟国は攻撃できません' : '勢力主・副主が「戦争・停戦」から参戦できます'});
        continue;
      }
      const protRem = !atWar ? (params.protectedFactionTicks?.get(factionId) ?? 0) : 0;
      if (protRem > 0 && (!params.canDeclareWar || !allianceMembersByFaction?.has(factionId))) {
        skipped.push({
          x: c.x,
          y: c.y,
          key: c.key,
          reason: `設立後保護期間中（残り ${protRem} Tick）`,
        });
        continue;
      }
      const truceRem = !atWar ? (params.truceFactionTicks?.get(factionId) ?? 0) : 0;
      if (truceRem > 0) {
        skipped.push({
          x: c.x,
          y: c.y,
          key: c.key,
          reason: `停戦期間中（残り ${truceRem} Tick）`,
        });
        continue;
      }
      if (!atWar && !params.canDeclareWar) {
        skipped.push({
          x: c.x,
          y: c.y,
          key: c.key,
          reason: NON_WAR_NO_PERM_REASON,
        });
        continue;
      }
      if (protRem > 0) {
        const indices = protectedIndices.get(factionId) ?? [];
        indices.push(candidates.length);
        protectedIndices.set(factionId, indices);
      }
      const effectiveLayers = Math.max(1, layers);
      const baseCost = isCore
        ? computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_core_multiplier)
        : computeEnemyCaptureCost(effectiveLayers, cfg.claim_cost, cfg.enemy_normal_multiplier);
      candidates.push({
        x: c.x,
        y: c.y,
        key: c.key,
        origIdx: i,
        kind: isCore ? 'capture_core' : 'capture',
        colorId: c.colorId,
        baseCost,
        startLayers: 0,
        targetFactionId: factionId,
        needsWarConfirm: !atWar && protRem <= 0,
        requiresAutoJoin: protRem > 0,
      });
    }
  }

  // 8近傍隣接チェーン優先＋飛び地橋頭堡最小化ソート＋仮想中核（初期中核枠）シミュレーション
  const candCount = candidates.length;
  const processed = new Uint8Array(candCount);
  let remainingCount = candCount;
  const candIdxByKey = new Map<number, number>();
  for (let i = 0; i < candCount; i++) {
    candIdxByKey.set(candidates[i].key, i);
  }
  const virtualOwned = new Set<number>();
  const virtualOwnedCoords: MultiSelectCell[] = [];
  const virtualCore = new Set<number>();
  const virtualCoreCoords: MultiSelectCell[] = [];
  let remainingInitialCore = Math.max(0, Math.floor(params.initialCoreRemaining ?? 0));
  const baseDistCache = new Map<number, number>();
  const baseCoreDistCache = new Map<number, number>();
  const factionCounts = new Map<number, { territory: number; cores: number }>();
  const extinct = new Set<number>();
  for (const c of candidates) {
    const fid = c.targetFactionId;
    if (fid && fid !== params.myFactionId && !factionCounts.has(fid)) {
      factionCounts.set(fid, { territory: 0, cores: 0, ...params.getFactionCounts?.(fid) });
    }
  }
  // ワーカーのチャンク索引がない場合だけ、全対象勢力をまとめて一度集計する。
  if (!params.getFactionCounts && factionCounts.size > 0) {
    for (let off = 0; off < boardWidth * boardHeight * CELL_BYTES; off += CELL_BYTES) {
      if (!(rawCells[off] & 1)) continue;
      const faction = factionCounts.get(rawCells[off + 4] | (rawCells[off + 5] << 8));
      if (!faction) continue;
      faction.territory++;
      faction.cores += rawCells[off + 3] & 1;
    }
  }
  const own = remainingInitialCore > 0 ? params.getFactionCounts?.(params.myFactionId) : undefined;
  const initialNonCores = own ? own.territory - own.cores : Infinity;

  const activeOldCoreFaction = (off: number): number => {
    const fid = rawCells[off + 6] | (rawCells[off + 7] << 8);
    return fid && !extinct.has(fid) && readCellOldCoreTtl(rawCells, off) > 0 ? fid : 0;
  };

  // 各候補の仮想領土/仮想中核に対する最短距離を差分更新でキャッシュする（-2: 未計算, -1: 存在しない）
  const minOwnedDistByCand = new Int32Array(candCount).fill(-2);
  const syncedOwnedLenByCand = new Int32Array(candCount);
  const minCoreDistByCand = new Int32Array(candCount).fill(-2);
  const syncedCoreLenByCand = new Int32Array(candCount);

  const getBaseNearestDist = (c: PaintCandidate): number => {
    const cached = baseDistCache.get(c.key);
    if (cached !== undefined) return cached;
    const d = findNearestOwnedDist(c.x, c.y, params.myFactionId);
    baseDistCache.set(c.key, d);
    return d;
  };

  const cachedCore = (x: number, y: number, fid: number) => {
    const key = (fid * boardHeight + y) * boardWidth + x;
    const cached = baseCoreDistCache.get(key);
    if (cached !== undefined) return cached;
    const d = resolveNearestCoreDist(x, y, fid);
    baseCoreDistCache.set(key, d);
    return d;
  };
  const sharedCore = (x: number, y: number, target: number) =>
    supportedDistance(params.myFactionId, params.support?.allies[target], id => cachedCore(x, y, id));
  const getBaseNearestCoreDist = (c: PaintCandidate) => sharedCore(c.x, c.y, c.targetFactionId);
  let cachedHasExistingCore: boolean | null = null;
  const hasNoCoreOnBoard = (c: PaintCandidate): boolean => {
    if (virtualCore.size > 0) return false;
    if (cachedHasExistingCore === null) {
      if (virtualOwned.size === 0 && getBaseNearestDist(c) < 0) {
        cachedHasExistingCore = false;
      } else {
        cachedHasExistingCore = cachedCore(c.x, c.y, params.myFactionId) >= 0;
      }
    }
    return !cachedHasExistingCore;
  };

  const isOwnedCell = (key: number): boolean => {
    if (virtualOwned.has(key)) return true;
    const off = key * CELL_BYTES;
    return (
      (rawCells[off] & 0x01) === 1 &&
      (rawCells[off + 4] | (rawCells[off + 5] << 8)) === params.myFactionId
    );
  };

  const isCoreCell = (key: number): boolean => {
    if (virtualCore.has(key)) return true;
    const off = key * CELL_BYTES;
    return (
      (rawCells[off] & 0x01) === 1 &&
      (rawCells[off + 3] & 0x01) !== 0 &&
      (rawCells[off + 4] | (rawCells[off + 5] << 8)) === params.myFactionId
    );
  };

  const isAdjacentToOwned = (x: number, y: number, target: number): boolean => {
    for (let dy = -1; dy <= 1; dy++) {
      const ny = y + dy;
      if (ny < 0 || ny >= boardHeight) continue;
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        if (nx < 0 || nx >= boardWidth) continue;
        const key = cellKey(nx, ny, boardWidth);
        if (isOwnedCell(key)) return true;
        const off = key * CELL_BYTES;
        const adjFid = rawCells[off + 4] | (rawCells[off + 5] << 8);
        if (target && !extinct.has(adjFid) && params.support?.allies[target]?.includes(adjFid)) {
          return true;
        }
      }
    }
    return false;
  };

  const isAdjacentToCore = (x: number, y: number): boolean => {
    for (let dy = -1; dy <= 1; dy++) {
      const ny = y + dy;
      if (ny < 0 || ny >= boardHeight) continue;
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        if (nx < 0 || nx >= boardWidth) continue;
        if (isCoreCell(cellKey(nx, ny, boardWidth))) return true;
      }
    }
    return false;
  };

  const getEffectiveNearestOwnedDist = (candIdx: number): number => {
    const c = candidates[candIdx];
    let d = minOwnedDistByCand[candIdx];
    if (d === -2) {
      d = getBaseNearestDist(c);
      syncedOwnedLenByCand[candIdx] = 0;
    }
    let best = d < 0 ? Number.MAX_SAFE_INTEGER : d;
    const startV = syncedOwnedLenByCand[candIdx];
    for (let v = startV; v < virtualOwnedCoords.length; v++) {
      const vc = virtualOwnedCoords[v];
      const vd = Math.max(Math.abs(c.x - vc.x), Math.abs(c.y - vc.y));
      if (vd < best) best = vd;
    }
    syncedOwnedLenByCand[candIdx] = virtualOwnedCoords.length;
    const res = best === Number.MAX_SAFE_INTEGER ? -1 : best;
    minOwnedDistByCand[candIdx] = res;
    return res;
  };

  const getEffectiveNearestCoreDist = (candIdx: number): number => {
    const c = candidates[candIdx];
    if (isAdjacentToCore(c.x, c.y)) {
      minCoreDistByCand[candIdx] = 1;
      syncedCoreLenByCand[candIdx] = virtualCoreCoords.length;
      return 1;
    }
    let d = minCoreDistByCand[candIdx];
    if (d === -2) {
      d = getBaseNearestCoreDist(c);
      syncedCoreLenByCand[candIdx] = 0;
    }
    let best = d < 0 ? Number.MAX_SAFE_INTEGER : d;
    const startV = syncedCoreLenByCand[candIdx];
    for (let v = startV; v < virtualCoreCoords.length; v++) {
      const vc = virtualCoreCoords[v];
      const vd = Math.max(Math.abs(c.x - vc.x), Math.abs(c.y - vc.y));
      if (vd < best) {
        best = vd;
        if (best <= 1) break;
      }
    }
    syncedCoreLenByCand[candIdx] = virtualCoreCoords.length;
    const res = best === Number.MAX_SAFE_INTEGER ? -1 : best;
    minCoreDistByCand[candIdx] = res;
    return res;
  };

  const promoteVirtualCore = (x: number, y: number, key: number): void => {
    if (!virtualCore.has(key)) {
      virtualCore.add(key);
      virtualCoreCoords.push({ x, y });
    }
  };

  const getCorePriorityIfChosen = (c: PaintCandidate): 0 | 1 | 2 => {
    if (c.kind === 'reinforce') return 0;
    const off = c.key * CELL_BYTES;
    const oldIsCore = (rawCells[off + 3] & 0x01) !== 0;
    const oldCoreFaction = activeOldCoreFaction(off);
    if (!oldIsCore && oldCoreFaction === params.myFactionId) {
      return 2;
    }
    if (
      remainingInitialCore > 0 &&
      c.kind === 'claim' &&
      !oldIsCore &&
      oldCoreFaction === 0 &&
      (isAdjacentToCore(c.x, c.y) || hasNoCoreOnBoard(c))
    ) {
      return 1;
    }
    return 0;
  };

  // 優先度別フロンティアヒープ（元の選択順＝candIdx 昇順を維持）
  const reinforceHeap: number[] = [];
  const tier2Heap: number[] = [];
  const tier1Heap: number[] = [];
  const tier0Heap: number[] = [];
  const remainingClaimIndices: number[] = [];

  const rebuildFrontier = (): void => {
    reinforceHeap.length = tier2Heap.length = tier1Heap.length = tier0Heap.length = 0;
    remainingClaimIndices.length = 0;
    for (let i = 0; i < candCount; i++) {
      if (processed[i]) continue;
      const c = candidates[i];
      if (protectedIndices.has(c.targetFactionId)) continue;
      if (extinct.has(c.targetFactionId)) {
        c.kind = 'claim';
        c.targetFactionId = 0;
        c.baseCost = cfg.claim_cost;
        c.needsWarConfirm = false;
        c.requiresAutoJoin = false;
        minCoreDistByCand[i] = -2;
      }
      if (c.kind === 'claim') remainingClaimIndices.push(i);
      if (c.kind === 'reinforce') {
        reinforceHeap.push(i);
      } else if (isAdjacentToOwned(c.x, c.y, c.targetFactionId)) {
        const p = getCorePriorityIfChosen(c);
        if (p === 2) tier2Heap.push(i);
        else if (p === 1) tier1Heap.push(i);
        else tier0Heap.push(i);
      }
    }
  };
  rebuildFrontier();

  const enqueueAdjacentNeighbors = (x: number, y: number): void => {
    for (let dy = -1; dy <= 1; dy++) {
      const ny = y + dy;
      if (ny < 0 || ny >= boardHeight) continue;
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        if (nx < 0 || nx >= boardWidth) continue;
        const nIdx = candIdxByKey.get(cellKey(nx, ny, boardWidth));
        if (nIdx === undefined || processed[nIdx]) continue;
        const nc = candidates[nIdx];
        if (nc.kind === 'reinforce' || protectedIndices.has(nc.targetFactionId)) continue;
        const p = getCorePriorityIfChosen(nc);
        if (p === 2) minHeapPush(tier2Heap, nIdx);
        else if (p === 1) minHeapPush(tier1Heap, nIdx);
        else minHeapPush(tier0Heap, nIdx);
      }
    }
  };

  const peekHeap = (heap: number[]): number => {
    while (heap.length > 0 && processed[heap[0]]) {
      minHeapPop(heap);
    }
    return heap.length > 0 ? heap[0] : Number.MAX_SAFE_INTEGER;
  };

  const peekTier1 = (): number => {
    while (tier1Heap.length > 0) {
      const idx = tier1Heap[0];
      if (processed[idx]) {
        minHeapPop(tier1Heap);
        continue;
      }
      if (getCorePriorityIfChosen(candidates[idx]) !== 1) {
        minHeapPop(tier1Heap);
        minHeapPush(tier0Heap, idx);
        continue;
      }
      return idx;
    }
    return Number.MAX_SAFE_INTEGER;
  };

  const targetSeasByCand: Array<number[] | undefined> = new Array(candCount);
  const baseOverseasByCand: Array<
    { dist: number; ports: Array<{ x: number; y: number }> } | null | undefined
  > = new Array(candCount);
  const syncedOverseasVerByCand = new Int32Array(candCount).fill(-1);
  const scannedVirtualSeaLensByCand: Array<number[] | undefined> = new Array(candCount);
  const effOverseasByCand: Array<
    { dist: number; ports: Array<{ x: number; y: number }> } | null
  > = new Array(candCount).fill(null);

  const getEffectiveOverseasInfo = (
    candIdx: number
  ): { dist: number; ports: Array<{ x: number; y: number }> } | null => {
    const c = candidates[candIdx];
    let targetSeas = targetSeasByCand[candIdx];
    if (targetSeas === undefined) {
      targetSeas = getCellAdjacentSeaRegions(rawCells, boardWidth, c.x, c.y, encScanCache, boardHeight);
      targetSeasByCand[candIdx] = targetSeas;
    }
    if (targetSeas.length === 0) return null;

    if (!corePenaltyEnabled && !params.support?.allies[c.targetFactionId]) {
      // 中核距離ペナルティ無効時は距離・港一覧が不要なため O(1) で到達可否のみ判定する
      const myBySea = getFactionCoastalCellsBySea(
        rawCells,
        boardWidth,
        params.myFactionId,
        encScanCache,
        boardHeight
      );
      for (let i = 0; i < targetSeas.length; i++) {
        const sid = targetSeas[i];
        if (
          (myBySea.get(sid)?.length ?? 0) > 0 ||
          (virtualCoastalCellsBySea.get(sid)?.length ?? 0) > 0
        ) {
          return { dist: 0, ports: [] };
        }
      }
      return null;
    }

    if (syncedOverseasVerByCand[candIdx] === virtualCoastalVersion) {
      return effOverseasByCand[candIdx];
    }

    let base = baseOverseasByCand[candIdx];
    if (base === undefined) {
      base = findNearestOverseasCoastalCells(
        rawCells,
        boardWidth,
        c.x,
        c.y,
        params.myFactionId,
        encScanCache,
        undefined,
        boardHeight,
        params.support?.allies[c.targetFactionId]
      );
      baseOverseasByCand[candIdx] = base;
    }

    let eff = syncedOverseasVerByCand[candIdx] >= 0 ? effOverseasByCand[candIdx] : base;
    let scannedLens = scannedVirtualSeaLensByCand[candIdx];
    if (!scannedLens) {
      scannedLens = new Array<number>(targetSeas.length).fill(0);
      scannedVirtualSeaLensByCand[candIdx] = scannedLens;
    }
    if (virtualCoastalVersion > 0) {
      let bestDist = eff ? eff.dist : Number.MAX_SAFE_INTEGER;
      let improved = false;
      let tiedKeys: Set<number> | null = null;
      for (let i = 0; i < targetSeas.length; i++) {
        const list = virtualCoastalCellsBySea.get(targetSeas[i]);
        if (!list) continue;
        const startJ = scannedLens[i];
        if (startJ >= list.length) continue;
        for (let j = startJ; j < list.length; j++) {
          const pIdx = list[j];
          const px = pIdx % boardWidth;
          const py = (pIdx - px) / boardWidth;
          const d = Math.max(Math.abs(px - c.x), Math.abs(py - c.y));
          if (d < bestDist) {
            bestDist = d;
            improved = true;
            tiedKeys = new Set<number>([pIdx]);
          } else if (d === bestDist) {
            if (!tiedKeys) {
              tiedKeys = new Set<number>();
            }
            tiedKeys.add(pIdx);
          }
        }
        scannedLens[i] = list.length;
      }
      if (tiedKeys && tiedKeys.size > 0) {
        const ports: Array<{ x: number; y: number }> = [];
        const mergedKeys = new Set<number>(tiedKeys);
        if (!improved && eff && bestDist === eff.dist) {
          for (let i = 0; i < eff.ports.length; i++) {
            const p = eff.ports[i];
            mergedKeys.add(p.y * boardWidth + p.x);
          }
        }
        for (const pIdx of mergedKeys) {
          const px = pIdx % boardWidth;
          const py = (pIdx - px) / boardWidth;
          ports.push({ x: px, y: py });
        }
        eff = { dist: bestDist, ports };
      }
    }

    effOverseasByCand[candIdx] = eff;
    syncedOverseasVerByCand[candIdx] = virtualCoastalVersion;
    return eff;
  };

  const promoteConnectedVirtualCores = (originX: number, originY: number): void => {
    if (initialNonCores + virtualOwned.size === virtualCore.size) return;
    const originKey = cellKey(originX, originY, boardWidth);
    const visited = new Set<number>([originKey]);
    const queueX: number[] = [originX];
    const queueY: number[] = [originY];
    let head = 0;

    while (head < queueX.length && remainingInitialCore > 0) {
      const cx = queueX[head];
      const cy = queueY[head];
      head += 1;

      const minY = Math.max(0, cy - 1);
      const maxY = Math.min(boardHeight - 1, cy + 1);
      const minX = Math.max(0, cx - 1);
      const maxX = Math.min(boardWidth - 1, cx + 1);

      for (let ny = minY; ny <= maxY; ny++) {
        for (let nx = minX; nx <= maxX; nx++) {
          if (nx === cx && ny === cy) continue;
          const nkey = cellKey(nx, ny, boardWidth);
          if (visited.has(nkey)) continue;
          visited.add(nkey);
          if (!isOwnedCell(nkey)) continue;
          queueX.push(nx);
          queueY.push(ny);
          if (isCoreCell(nkey)) continue;

          const off = nkey * CELL_BYTES;
          const rawFaction = rawCells[off + 4] | (rawCells[off + 5] << 8);
          const rawIsCore = (rawCells[off + 3] & 0x01) !== 0;
          const rawOldCoreFaction = activeOldCoreFaction(off);
          const capturedEnemyCoreInPlan =
            (params.oldCoreTtlTicks ?? 10) > 0 &&
            virtualOwned.has(nkey) &&
            rawFaction !== 0 &&
            rawFaction !== params.myFactionId &&
            !extinct.has(rawFaction) &&
            rawIsCore;
          const hasOtherOldCore =
            capturedEnemyCoreInPlan ||
            (rawOldCoreFaction !== 0 && rawOldCoreFaction !== params.myFactionId);

          if (!hasOtherOldCore) {
            promoteVirtualCore(nx, ny, nkey);
            remainingInitialCore -= 1;
            enqueueAdjacentNeighbors(nx, ny);
            if (remainingInitialCore <= 0) return;
          }
        }
      }
    }
  };

  const updateVirtualStateAfterStep = (chosen: PaintCandidate): void => {
    if (chosen.kind === 'reinforce') return;
    const corePrio = getCorePriorityIfChosen(chosen);
    virtualOwned.add(chosen.key);
    virtualOwnedCoords.push({ x: chosen.x, y: chosen.y });
    if (
      addCoastalCellBySea(
        rawCells,
        boardWidth,
        chosen.x,
        chosen.y,
        encScanCache,
        virtualCoastalCellsBySea,
        boardHeight
      )
    ) {
      virtualCoastalVersion += 1;
    }
    let gainedCore = false;
    if (corePrio === 2) {
      promoteVirtualCore(chosen.x, chosen.y, chosen.key);
      gainedCore = true;
    } else if (corePrio === 1) {
      promoteVirtualCore(chosen.x, chosen.y, chosen.key);
      remainingInitialCore -= 1;
      gainedCore = true;
    }
    if (gainedCore && remainingInitialCore > 0) {
      promoteConnectedVirtualCores(chosen.x, chosen.y);
    }
    // 先行手で非戦争勢力を攻撃した場合は、サーバーと同じ自動参戦条件で仮想戦役・交戦関係・海上補給を更新する
    if (
      chosen.needsWarConfirm &&
      chosen.targetFactionId > 0 &&
      !declaredWars.has(chosen.targetFactionId)
    ) {
      const targetFid = chosen.targetFactionId;
      const autoDefenders: number[] = [targetFid];
      const allianceMembers = allianceMembersByFaction?.get(targetFid);
      if (allianceMembers) {
        const myExistingWars = warAdjMap?.get(params.myFactionId);
        for (const allyFid of allianceMembers) {
          if (
            allyFid <= 0 ||
            allyFid === targetFid ||
            allyFid === params.myFactionId ||
            extinct.has(allyFid)
          ) {
            continue;
          }
          // 停戦中の防衛同盟員は war_wait 扱いとなり即座に交戦・補給参加しない
          if ((params.truceFactionTicks?.get(allyFid) ?? 0) > 0) {
            continue;
          }
          // 既に別戦役で攻撃側と交戦中の勢力は ON CONFLICT DO NOTHING で既存 war_id を維持するため合流しない
          if (params.warFactionIds.has(allyFid) || myExistingWars?.has(allyFid)) {
            continue;
          }
          const allyCount = factionCounts.get(allyFid);
          if (allyCount && allyCount.territory <= 0) {
            continue;
          }
          if (!allyCount && params.getFactionCounts && params.getFactionCounts(allyFid).territory <= 0) {
            continue;
          }
          autoDefenders.push(allyFid);
        }
      }
      for (const defFid of autoDefenders) {
        declaredWars.add(defFid);
        const waiting = protectedIndices.get(defFid);
        if (waiting) {
          protectedIndices.delete(defFid);
          for (const idx of waiting) {
            const c = candidates[idx];
            if (isAdjacentToOwned(c.x, c.y, defFid)) {
              const priority = getCorePriorityIfChosen(c);
              minHeapPush(priority === 2 ? tier2Heap : priority === 1 ? tier1Heap : tier0Heap, idx);
            }
          }
        }
        if (warAdjMap) {
          let myFoes = warAdjMap.get(params.myFactionId);
          if (!myFoes) {
            myFoes = new Set<number>();
            warAdjMap.set(params.myFactionId, myFoes);
          }
          myFoes.add(defFid);
          let defFoes = warAdjMap.get(defFid);
          if (!defFoes) {
            defFoes = new Set<number>();
            warAdjMap.set(defFid, defFoes);
          }
          defFoes.add(params.myFactionId);
        }
      }
      if (autoDefenders.length >= 2) {
        if (!virtualSeaSupplySupport) {
          virtualSeaSupplySupport = { ...(params.seaSupplySupport ?? {}) };
        }
        for (const defFid of autoDefenders) {
          virtualSeaSupplySupport[`${defFid}:${params.myFactionId}`] = autoDefenders;
        }
      }
    }
    // サーバーと同じく、この手の連結昇格を判定してから滅亡勢力の領土と旧中核履歴を消す。
    const defender = factionCounts.get(chosen.targetFactionId);
    if (defender) {
      defender.territory--;
      if (chosen.kind === 'capture_core') defender.cores--;
      if (defender.territory === 0 || (chosen.kind === 'capture_core' && defender.cores === 0)) {
        extinct.add(chosen.targetFactionId);
        if (warAdjMap) {
          const foes = warAdjMap.get(chosen.targetFactionId);
          if (foes) {
            for (const f of foes) {
              warAdjMap.get(f)?.delete(chosen.targetFactionId);
            }
            warAdjMap.delete(chosen.targetFactionId);
          }
        }
        rebuildFrontier();
        return;
      }
    }
    enqueueAdjacentNeighbors(chosen.x, chosen.y);
  };

  let prevOrigIdx = -1;
  let reorderedForAdjacency = false;
  let totalCostAp = 0;
  let totalActionCount = 0;
  let enclaveCount = 0;
  let coreDistancePenaltyCount = 0;
  let encirclementBonusCount = 0;
  let discountRawCostSum = 0;
  const initialDiscountDebtX100 =
    typeof params.initialDiscountDebtX100 === 'number' &&
    Number.isFinite(params.initialDiscountDebtX100) &&
    params.initialDiscountDebtX100 > 0
      ? Math.trunc(params.initialDiscountDebtX100)
      : 0;
  let discountNetCostX100Sum = initialDiscountDebtX100;
  let discountedCostSum = 0;
  const warMap = new Map<number, { cellCount: number; totalCostAp: number }>();

  while (remainingCount > 0) {
    // 1. 重ね塗り、または現在/仮想自勢力に8近傍隣接している候補から選択する
    //    初期中核枠が残っている空き地（中核隣接）や自勢力の旧中核復活マスは非中核隣接より優先し、即時中核化の連鎖を維持する
    const rIdx = peekHeap(reinforceHeap);
    const t2Idx = peekHeap(tier2Heap);
    const t1Idx = peekTier1();
    const t0Idx = peekHeap(tier0Heap);

    let chosenCandIdx = -1;
    if (rIdx < t2Idx && rIdx < t1Idx && rIdx < t0Idx) {
      chosenCandIdx = minHeapPop(reinforceHeap);
    } else if (t2Idx < Number.MAX_SAFE_INTEGER) {
      chosenCandIdx = minHeapPop(tier2Heap);
    } else if (t1Idx < Number.MAX_SAFE_INTEGER) {
      chosenCandIdx = minHeapPop(tier1Heap);
    } else if (t0Idx < Number.MAX_SAFE_INTEGER) {
      chosenCandIdx = minHeapPop(tier0Heap);
    }

    let isEnclave = false;
    let coreDistance = 0;
    let coreDistanceAddedAp = 0;
    let encirclementBonusPct = 0;
    let costBeforeDiscount = 0;
    let costAp = 0;
    let chosen: PaintCandidate;

    if (chosenCandIdx >= 0) {
      processed[chosenCandIdx] = 1;
      remainingCount -= 1;
      chosen = candidates[chosenCandIdx];
      if (chosen.kind === 'reinforce') {
        costAp = chosen.baseCost;
      } else {
        let rawCoreAddedAp = 0;
        if (corePenaltyEnabled) {
          const nearestCoreDist = getEffectiveNearestCoreDist(chosenCandIdx);
          const coreRes = computeCoreDistanceAddedAp(nearestCoreDist, cfg);
          coreDistance = coreRes.distance;
          rawCoreAddedAp = coreRes.addedAp;
        }
        const costWithoutCore = computeActionCost(chosen.baseCost, 0);
        costAp = computeActionCost(chosen.baseCost, rawCoreAddedAp);
        coreDistanceAddedAp = Math.max(0, costAp - costWithoutCore);
      }
    } else {
      // 2. すべて未隣接なら、空き地または同一海域の沿岸から海越え奪取可能な他勢力沿岸のうち
      //    コスト（同率時は中核優先度・最短自勢力距離・基本コスト）が最小の1マスを橋頭堡として選ぶ
      let bestCandIdx = -1;
      let bestCost = Number.MAX_SAFE_INTEGER;
      let bestCorePrio: 0 | 1 | 2 = 0;
      let bestDist = Number.MAX_SAFE_INTEGER;
      let bestBaseCost = Number.MAX_SAFE_INTEGER;
      let bestIsEnclave = false;
      let bestCoreDist = 0;
      let bestCoreAddedAp = 0;
      const evaluateBridgehead = (
        candIdx: number,
        overseasInfo?: { dist: number; ports: Array<{ x: number; y: number }> }
      ): void => {
        const c = candidates[candIdx];
        const effectiveNearest = getEffectiveNearestOwnedDist(candIdx);
        const d = effectiveNearest < 0 ? Number.MAX_SAFE_INTEGER : effectiveNearest;
        const candidateIsEnclave = c.kind === 'claim' ? effectiveNearest >= 0 : true;
        const candCorePrio = getCorePriorityIfChosen(c);
        let coreRes: { addedAp: number; distance: number };
        if (!corePenaltyEnabled) {
          coreRes = { addedAp: 0, distance: 0 };
        } else if (overseasInfo) {
          const portCutoff =
            overseasInfo.dist <= cfg.core_distance_threshold
              ? cfg.core_distance_threshold - overseasInfo.dist
              : 0;
          const totalDist = computeOverseasCoastalCoreDistance(
            overseasInfo.dist,
            overseasInfo.ports,
            (px, py) => {
              const baseDist = sharedCore(px, py, c.targetFactionId);
              return mergePendingCoreDist(baseDist, px, py, virtualCoreCoords) ?? -1;
            },
            portCutoff
          );
          coreRes = computeCoreDistanceAddedAp(totalDist, cfg);
        } else {
          coreRes = computeCoreDistanceAddedAp(getEffectiveNearestCoreDist(candIdx), cfg);
        }
        const candCostWithoutCore = computeActionCost(c.baseCost, 0);
        const candCost = computeActionCost(c.baseCost, coreRes.addedAp);
        const isBetter =
          candCost < bestCost ||
          (candCost === bestCost &&
            (candCorePrio > bestCorePrio ||
              (candCorePrio === bestCorePrio &&
                (d < bestDist || (d === bestDist && c.baseCost < bestBaseCost)))));
        if (isBetter) {
          bestCost = candCost;
          bestCorePrio = candCorePrio;
          bestDist = d;
          bestBaseCost = c.baseCost;
          bestCandIdx = candIdx;
          bestIsEnclave = candidateIsEnclave;
          bestCoreDist = coreRes.distance;
          bestCoreAddedAp = Math.max(0, candCost - candCostWithoutCore);
        }
      };
      let writePos = 0;
      for (let r = 0; r < remainingClaimIndices.length; r++) {
        const candIdx = remainingClaimIndices[r];
        if (processed[candIdx]) continue;
        remainingClaimIndices[writePos++] = candIdx;
        evaluateBridgehead(candIdx);
      }
      remainingClaimIndices.length = writePos;
      for (let i = 0; i < candCount; i++) {
        if (processed[i]) continue;
        const c = candidates[i];
        if (c.kind !== 'capture' && c.kind !== 'capture_core') continue;
        if (protectedIndices.has(c.targetFactionId)) continue;
        const overseasInfo = getEffectiveOverseasInfo(i);
        if (overseasInfo) {
          evaluateBridgehead(i, overseasInfo);
        }
      }
      if (bestCandIdx < 0) {
        // 残っている候補はすべて最後まで隣接・海越え沿岸のいずれでも到達できない他勢力マス
        for (let i = 0; i < candCount; i++) {
          if (processed[i]) continue;
          const unreached = candidates[i];
          skipped.push({
            x: unreached.x,
            y: unreached.y,
            key: unreached.key,
            reason: protectedIndices.has(unreached.targetFactionId)
              ? `設立後保護期間中（残り ${params.protectedFactionTicks?.get(unreached.targetFactionId)} Tick）`
              : ENEMY_REQUIRES_ADJACENCY_REASON,
          });
        }
        break;
      }
      processed[bestCandIdx] = 1;
      remainingCount -= 1;
      chosen = candidates[bestCandIdx];
      isEnclave = bestIsEnclave;
      costAp = bestCost;
      coreDistance = bestCoreDist;
      coreDistanceAddedAp = bestCoreAddedAp;
      if (bestIsEnclave) {
        enclaveCount += 1;
      }
    }

    if (
      (chosen.kind === 'capture' || chosen.kind === 'capture_core') &&
      (!chosen.needsWarConfirm || declaredWars.has(chosen.targetFactionId))
    ) {
      const potentialEncPct =
        chosen.kind === 'capture' && warAdjMap
          ? computeEffectiveEncirclementDiscountPct(
              encirclementDiscountPct,
              getCellEncirclementTicks(
                params.encirclementTicksMap,
                chosen.y * boardWidth + chosen.x,
                chosen.targetFactionId
              ),
              params.encirclementCaptureTicks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS
            )
          : 0;
      const appliedEncPct =
        potentialEncPct > 0 &&
        warAdjMap &&
        isCellEncircled(
          rawCells,
          boardWidth,
          chosen.x,
          chosen.y,
          warAdjMap,
          encScanCache,
          virtualOwned.size > 0 || extinct.size > 0
            ? {
                keys: virtualOwned,
                factionId: params.myFactionId,
                ...(extinct.size > 0 ? { extinctFactions: extinct } : {}),
              }
            : undefined,
          boardHeight,
          virtualSeaSupplySupport ?? params.seaSupplySupport
        )
          ? potentialEncPct
          : 0;
      if (appliedEncPct > 0) {
        costBeforeDiscount = costAp;
        const nextRawSum = discountRawCostSum + costAp;
        const nextNetX100Sum = discountNetCostX100Sum + costAp * (100 - appliedEncPct);
        const nextDiscountedSum = applyWeightedAttackDiscountTotal(
          nextRawSum,
          nextNetX100Sum
        );
        costAp = Math.max(0, nextDiscountedSum - discountedCostSum);
        discountRawCostSum = nextRawSum;
        discountNetCostX100Sum = nextNetX100Sum;
        discountedCostSum = nextDiscountedSum;
        encirclementBonusPct = appliedEncPct;
        encirclementBonusCount += 1;
      }
    }

    if (coreDistanceAddedAp > 0) {
      coreDistancePenaltyCount += 1;
    }

    if (chosen.origIdx < prevOrigIdx) {
      reorderedForAdjacency = true;
    }
    prevOrigIdx = chosen.origIdx;

    const prevCoreLen = virtualCoreCoords.length;
    updateVirtualStateAfterStep(chosen);
    const expectedNewCoreCoords =
      virtualCoreCoords.length > prevCoreLen
        ? virtualCoreCoords.slice(prevCoreLen).map((p) => ({ x: p.x, y: p.y }))
        : undefined;

    const firstStepCostAp = costAp;
    let actionCount = 1;
    let extraReinforceCount = 0;
    let itemTargetLayers = Math.min(maxLayers, chosen.startLayers + 1);
    if (effectiveTargetLayers !== null) {
      if (chosen.kind === 'reinforce') {
        actionCount = Math.max(1, effectiveTargetLayers - chosen.startLayers);
        extraReinforceCount = actionCount - 1;
      } else {
        extraReinforceCount = Math.max(0, effectiveTargetLayers - 1);
        actionCount = 1 + extraReinforceCount;
      }
      itemTargetLayers = effectiveTargetLayers;
    }
    const itemTotalCostAp = firstStepCostAp + extraReinforceCount * cfg.reinforce_cost;

    totalCostAp += itemTotalCostAp;
    totalActionCount += actionCount;
    if (chosen.kind === 'claim') {
      counts.claim += 1;
      counts.reinforce += extraReinforceCount;
    } else if (chosen.kind === 'reinforce') {
      counts.reinforce += actionCount;
    } else {
      counts.capture += 1;
      counts.reinforce += extraReinforceCount;
    }

    if (chosen.needsWarConfirm) {
      const prevWar = warMap.get(chosen.targetFactionId);
      if (prevWar) {
        prevWar.cellCount += 1;
        prevWar.totalCostAp += itemTotalCostAp;
      } else {
        warMap.set(chosen.targetFactionId, { cellCount: 1, totalCostAp: itemTotalCostAp });
      }
    }

    executable.push({
      x: chosen.x,
      y: chosen.y,
      key: chosen.key,
      kind: chosen.kind,
      colorId: chosen.colorId,
      costAp: itemTotalCostAp,
      firstStepCostAp,
      baseCostAp: chosen.baseCost,
      actionCount,
      startLayers: chosen.startLayers,
      targetLayers: itemTargetLayers,
      isEnclave,
      coreDistance,
      coreDistanceAddedAp,
      ...(encirclementBonusPct > 0 ? { encirclementBonusPct } : {}),
      ...(encirclementBonusPct > 0
        ? { costBeforeDiscount }
        : {}),
      ...(expectedNewCoreCoords ? { expectedNewCoreCoords } : {}),
      targetFactionId: chosen.targetFactionId,
      needsWarConfirm: chosen.needsWarConfirm,
      ...(chosen.requiresAutoJoin ? { requiresAutoJoin: true } : {}),
      order: executable.length + 1,
    });
  }

  const warTargets: MultiSelectWarTargetSummary[] = Array.from(warMap.entries()).map(
    ([factionId, info]) => ({
      factionId,
      cellCount: info.cellCount,
      totalCostAp: info.totalCostAp,
    })
  );

  let withoutWar: MultiSelectWithoutWarPlan | undefined;
  if (warTargets.length > 0 && params.canDeclareWar) {
    const memoFindOwned = (x: number, y: number, fid: number): number => {
      const k = cellKey(x, y, boardWidth);
      const cached = baseDistCache.get(k);
      if (cached !== undefined) return cached;
      const d = findNearestOwnedDist(x, y, fid);
      baseDistCache.set(k, d);
      return d;
    };
    const subPlan = planMultiSelectExecution(
      rawCells,
      boardWidth,
      uniqueCells,
      { ...params, canDeclareWar: false },
      memoFindOwned,
      cachedCore,
      boardHeight
    );
    withoutWar = {
      executable: subPlan.executable,
      totalCostAp: subPlan.totalCostAp,
      totalActionCount: subPlan.totalActionCount ?? subPlan.executable.length,
      insufficientAp: subPlan.insufficientAp,
      blockedCount: subPlan.skipped.filter((s) => s.reason !== NON_WAR_NO_PERM_REASON).length,
      enclaveCount: subPlan.enclaveCount,
      coreDistancePenaltyCount: subPlan.coreDistancePenaltyCount,
      counts: subPlan.counts,
    };
  }

  const attackBonusSavedAp = Math.max(0, discountRawCostSum - discountedCostSum);
  const discountEstimateApprox =
    encirclementBonusCount > 0 && params.discountDebtKnown === false;

  return {
    executable,
    alreadySatisfied,
    skipped,
    totalCostAp,
    totalActionCount,
    targetLayers: effectiveTargetLayers,
    insufficientAp: totalCostAp > params.availableAp,
    counts,
    warTargets,
    enclaveCount,
    coreDistancePenaltyCount,
    ...(encirclementBonusCount > 0 ? { encirclementBonusCount } : {}),
    ...(encirclementBonusCount > 0
      ? { attackBonusSavedAp }
      : {}),
    ...(discountEstimateApprox ? { discountEstimateApprox: true } : {}),
    reorderedForAdjacency,
    ...(withoutWar ? { withoutWar } : {}),
  };
}

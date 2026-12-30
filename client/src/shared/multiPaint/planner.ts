import { BridgeIndex, type Bridge } from './bridgeIndex';
import { isProtectorateNonAggression, nonAggressionBlockReason, supportedDistance } from '../diplomacy';
import {
  addCoastalCellBySea,
  applyWeightedAttackDiscountTotal,
  buildWarAdjacencyMap,
  computeEffectiveEncirclementDiscountPct,
  createEncirclementScanCache,
  ensureFactionCoreConnectedCells,
  findNearestOverseasCoastalCells,
  getCellAdjacentSeaRegions,
  getCellEncirclementTicks,
  hasAnyFactionCore,
  hasOwnCoreConnectedSeaSupply,
  isCellCoreConnected,
  isCellEncircled,
  isCellSupplied,
} from '../encirclement';
import {
  CELL_BYTES,
  computeDevelopApCost,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_MAX_DEVELOPMENT,
  MAX_LAYERS,
  PALETTE_SIZE,
  readCellOldCoreTtl,
} from '../protocol';
import {
  computeActionCost,
  computeCoreDistanceAddedAp,
  computeEnemyCaptureCost,
  computeOverseasCoastalCoreDistance, portCoreDistances,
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

interface UniqueSelectedCell {
  x: number;
  y: number;
  key: number;
  colorId: number | null;
}

/** マス色変更モード（mode === 1）の実行計画を組み立てる */
function planRecolorSelection(
  rawCells: Uint8Array<ArrayBufferLike>,
  uniqueCells: readonly UniqueSelectedCell[],
  params: MultiSelectPlanParams,
  executable: MultiSelectPlannedItem[],
  alreadySatisfied: MultiSelectSatisfiedItem[],
  skipped: MultiSelectSkippedItem[],
  counts: MultiSelectPlan['counts']
): MultiSelectPlan {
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

/** 開発モード（mode === 2）の実行計画を組み立てる */
function planDevelopSelection(
  rawCells: Uint8Array<ArrayBufferLike>,
  uniqueCells: readonly UniqueSelectedCell[],
  params: MultiSelectPlanParams,
  maxDevelopment: number,
  effectiveTargetLayers: number | null,
  executable: MultiSelectPlannedItem[],
  alreadySatisfied: MultiSelectSatisfiedItem[],
  skipped: MultiSelectSkippedItem[],
  counts: MultiSelectPlan['counts']
): MultiSelectPlan {
  const devCfg = { ...DEFAULT_COST_CONFIG, ...(params.costConfig ?? {}) };
  const devCells = params.devCells;
  let totalCostAp = 0;
  let totalActionCount = 0;
  let devCount = 0;
  for (const c of uniqueCells) {
    const off = c.key * CELL_BYTES;
    const terrain = rawCells[off] & 0x01;
    const factionId = rawCells[off + 4] | (rawCells[off + 5] << 8);
    const isCoreCell = (rawCells[off + 3] & 0x01) !== 0;
    if (terrain === 0) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: '海域' });
    } else if (factionId !== params.myFactionId) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: '自勢力のマスのみ開発可能です' });
    } else if (!isCoreCell) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: '中核マスのみ開発できます' });
    } else if (maxDevelopment <= 1) {
      skipped.push({ x: c.x, y: c.y, key: c.key, reason: '現在マス開発は無効になっています' });
    } else {
      const rawCurDev = devCells && c.key < devCells.length ? devCells[c.key] : 1;
      const curDev = Math.max(1, rawCurDev);
      const goalDev = effectiveTargetLayers ?? Math.min(maxDevelopment, curDev + 1);
      if (curDev >= maxDevelopment) {
        alreadySatisfied.push({ x: c.x, y: c.y, key: c.key, layers: curDev });
        continue;
      }
      if (curDev >= goalDev) {
        alreadySatisfied.push({ x: c.x, y: c.y, key: c.key, layers: curDev });
        continue;
      }
      const steps = goalDev - curDev;
      let cellCost = 0;
      for (let d = curDev; d < goalDev; d++) {
        cellCost += computeDevelopApCost(d, devCfg);
      }
      const firstStepCost = computeDevelopApCost(curDev, devCfg);
      executable.push({
        x: c.x,
        y: c.y,
        key: c.key,
        kind: 'develop',
        colorId: null,
        costAp: cellCost,
        firstStepCostAp: firstStepCost,
        baseCostAp: firstStepCost,
        actionCount: steps,
        startLayers: curDev,
        targetLayers: goalDev,
        isEnclave: false,
        coreDistance: 0,
        coreDistanceAddedAp: 0,
        targetFactionId: params.myFactionId,
        needsWarConfirm: false,
        order: executable.length + 1,
      });
      totalCostAp += cellCost;
      totalActionCount += steps;
      devCount += 1;
    }
  }
  return {
    executable,
    alreadySatisfied,
    skipped,
    totalCostAp,
    totalActionCount,
    targetLayers: effectiveTargetLayers,
    insufficientAp: totalCostAp > params.availableAp,
    counts: { ...counts, develop: devCount },
    warTargets: [],
    enclaveCount: 0,
    coreDistancePenaltyCount: 0,
    reorderedForAdjacency: false,
  };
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
  const job = planMultiSelectChunks(rawCells, boardWidth, selectedCells, params,
    findNearestOwnedDist, findNearestCoreDist, boardHeight);
  let result = job.next();
  while (!result.done) result = job.next();
  return result.value;
}

export function* planMultiSelectChunks(
  rawCells: Uint8Array<ArrayBufferLike>,
  boardWidth: number,
  selectedCells: readonly MultiSelectCell[],
  params: MultiSelectPlanParams,
  findNearestOwnedDist: (x: number, y: number, myFactionId: number) => number,
  findNearestCoreDist?: (x: number, y: number, myFactionId: number) => number,
  boardHeight: number = boardWidth,
  useIndex = true,
  stats?: { evaluations: number }
): Generator<void, MultiSelectPlan> {
  const executable: MultiSelectPlannedItem[] = [];
  const alreadySatisfied: MultiSelectSatisfiedItem[] = [];
  const skipped: MultiSelectSkippedItem[] = [];
  const counts = { claim: 0, reinforce: 0, capture: 0, recolor: 0 };
  const maxLayers = params.maxLayers ?? MAX_LAYERS;
  const maxDevelopment = params.maxDevelopment ?? DEFAULT_MAX_DEVELOPMENT;
  const effectiveTargetLayers =
    params.mode === 0
      ? normalizeMultiSelectTargetLayers(params.targetLayers, maxLayers)
      : params.mode === 2
        ? normalizeMultiSelectTargetLayers(params.targetLayers, maxDevelopment)
        : null;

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
  const uniqueCells: UniqueSelectedCell[] = [];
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
    return planRecolorSelection(
      rawCells,
      uniqueCells,
      params,
      executable,
      alreadySatisfied,
      skipped,
      counts
    );
  }

  // 開発モード（AP消費のみ）
  if (params.mode === 2) {
    return planDevelopSelection(
      rawCells,
      uniqueCells,
      params,
      maxDevelopment,
      effectiveTargetLayers,
      executable,
      alreadySatisfied,
      skipped,
      counts
    );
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
  let suzerainByProtectorate: Map<number, number> | null = null;
  let suzerainIds: Set<number> | null = null;
  if (params.protectorates && params.protectorates.length > 0) {
    suzerainByProtectorate = new Map<number, number>();
    suzerainIds = new Set<number>();
    for (const p of params.protectorates) {
      if (p.protectorate_faction_id > 0 && p.suzerain_faction_id > 0) {
        suzerainByProtectorate.set(p.protectorate_faction_id, p.suzerain_faction_id);
        suzerainIds.add(p.suzerain_faction_id);
      }
    }
  }
  const diplomacyForProt =
    params.protectorates && params.protectorates.length > 0
      ? ({
          protectorates: params.protectorates,
          alliances: params.allianceGroups?.map((members) => ({ members })),
        } as unknown as Parameters<typeof isProtectorateNonAggression>[0])
      : undefined;
  const encScanCache =
    params.encirclementCache &&
    params.encirclementCache.boardWidth === boardWidth &&
    params.encirclementCache.boardHeight === boardHeight
      ? params.encirclementCache
      : createEncirclementScanCache(boardWidth, boardHeight);
  const virtualCoastalCellsBySea = new Map<number, number[]>();
  // 中核0の仮沿岸は敵地への出撃専用。中立地取得・海上補給の港一覧には加えない。
  const temporaryAttackSeas = new Set<number>();
  let virtualCoastalVersion = 0;
  const virtualCoreConnected = new Set<number>();
  const virtualCorePortSeas = new Set<number>();
  const virtualCorePortSeasByAlly = new Map<number, Set<number>>();
  const recordVirtualPortSeaForAlly = (ally: number, x: number, y: number, added?: Set<number>): boolean => {
    const seas = getCellAdjacentSeaRegions(rawCells, boardWidth, x, y, encScanCache, boardHeight);
    if (seas.length === 0) return false;
    let set = virtualCorePortSeasByAlly.get(ally);
    if (!set) {
      set = new Set<number>();
      virtualCorePortSeasByAlly.set(ally, set);
    }
    let changed = false;
    for (let i = 0; i < seas.length; i++) {
      if (!set.has(seas[i])) {
        set.add(seas[i]);
        added?.add(seas[i]);
        changed = true;
      }
    }
    return changed;
  };
  const virtualSupplied = new Set<number>();
  const virtualUnsupplied = new Set<number>();
  const virtualSuppliedByAlly = new Map<number, Set<number>>();
  const virtualUnsuppliedByAlly = new Map<number, Set<number>>();
  const virtualCoreConnectedByAlly = new Map<number, Set<number>>();
  const resolveNearestCoreDist =
    findNearestCoreDist ??
    ((x: number, y: number, fid: number) =>
      scanNearestCoreChebyshevDist(rawCells, boardWidth, x, y, fid, boardHeight));
  const candidates: PaintCandidate[] = [];
  let alliedReinforcement = false;

  for (let i = 0; i < uniqueCells.length; i++) {
    if (i && i % 4096 === 0) yield;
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
    } else if (factionId === params.myFactionId || params.support?.reinforceAllies?.includes(factionId)) {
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
      if (factionId !== params.myFactionId) alliedReinforcement = true;
      candidates.push({
        x: c.x,
        y: c.y,
        key: c.key,
        origIdx: i,
        kind: 'reinforce',
        colorId: c.colorId,
        baseCost: cfg.reinforce_cost,
        startLayers: layers,
        targetFactionId: factionId,
        needsWarConfirm: false,
      });
    } else {
      const atWar = params.warFactionIds.has(factionId);
      if ((params.support?.members ?? params.support?.allies[0])?.includes(factionId)) {
        skipped.push({x:c.x, y:c.y, key:c.key, reason: nonAggressionBlockReason(params.support, factionId)});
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
      const protRem = !atWar ? (params.protectedFactionTicks?.get(factionId) ?? 0) : 0;
      const canAutoJoinOnOtherDeclare = Boolean(
        allianceMembersByFaction?.has(factionId) || suzerainIds?.has(factionId)
      );
      if (protRem > 0 && (!params.canDeclareWar || !canAutoJoinOnOtherDeclare)) {
        skipped.push({
          x: c.x,
          y: c.y,
          key: c.key,
          reason: `設立後保護期間中（残り ${protRem} Tick）`,
        });
        continue;
      }
      if (!atWar && params.support?.invitations.includes(factionId)) {
        skipped.push({x:c.x, y:c.y, key:c.key, reason:'勢力主・副主が「戦争・停戦」から参戦できます'});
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
  // 包囲・補給路の判定には全取得マスを使い、自国の足場や中核昇格では同盟国分を除く。
  const virtualAcquired = new Set<number>();
  const virtualAllies = new Map<number, number>();
  const virtualOwnedCoords: MultiSelectCell[] = [];
  const virtualCore = new Set<number>();
  const virtualCoreCoords: Array<{ x: number; y: number; owner: number }> = [];
  const nonCoresByOwner: Record<number, number> = {};
  const remainingByOwner: Record<number, number> = {
    ...params.allyInitialCoreRemaining,
    [params.myFactionId]: Math.max(0, Math.floor(params.initialCoreRemaining ?? 0)),
  };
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
    if (cachedHasExistingCore === null) {
      if (virtualOwnedCoords.length === 0 && getBaseNearestDist(c) < 0) {
        cachedHasExistingCore = false;
      } else {
        cachedHasExistingCore = cachedCore(c.x, c.y, params.myFactionId) >= 0;
      }
    }
    return !cachedHasExistingCore;
  };

  const ownerAt = (key: number): number => {
    if (virtualAcquired.has(key)) return virtualAllies.get(key) ?? params.myFactionId;
    const off = key * CELL_BYTES;
    if (!(rawCells[off] & 1)) return 0;
    const fid = rawCells[off + 4] | (rawCells[off + 5] << 8);
    // 未選択の残存領も滅亡時に中立化し、共同港の敵接触として再利用しない。
    return extinct.has(fid) ? 0 : fid;
  };

  const isCoreCell = (key: number): boolean =>
    virtualCore.has(key) || (!virtualAcquired.has(key) && (rawCells[key * CELL_BYTES + 3] & 1) !== 0);

  // 初回の孤立探索で接触海域と待機候補を記録。無関係な新港から領土を逆走査しない。
  type Waiting = { owner: number; cells: readonly number[]; enemies: ReadonlySet<number>; indices: Set<number> };
  const waitingBySea = new Map<number, Waiting[]>();
  const indexIsolation = (owner: number, cells: readonly number[], seas: ReadonlySet<number>, enemies: ReadonlySet<number>) => {
    if (!seas.size) return;
    const indices = new Set<number>();
    for (const key of cells) {
      const x = key % boardWidth;
      const y = (key - x) / boardWidth;
      for (let ny = Math.max(0, y - 1); ny <= Math.min(boardHeight - 1, y + 1); ny++) {
        for (let nx = Math.max(0, x - 1); nx <= Math.min(boardWidth - 1, x + 1); nx++) {
          const i = candIdxByKey.get(cellKey(nx, ny, boardWidth));
          if (i !== undefined && !processed[i]) indices.add(i);
        }
      }
    }
    const entry = { owner, cells, enemies, indices };
    for (const sea of seas) {
      const waiting = waitingBySea.get(sea);
      if (waiting) waiting.push(entry);
      else waitingBySea.set(sea, [entry]);
    }
  };
  virtualCorePortSeasByAlly.set(params.myFactionId, virtualCorePortSeas);
  // 自国港・中核への経路はこの計画内で所有を追加する限り維持される。
  const domestic = new Map<number, Set<number>>();
  const componentKeys = (fid: number) => {
    let keys = domestic.get(fid);
    if (!keys) domestic.set(fid, keys = new Set());
    return keys;
  };
  // 共同敵に依存する補給は仮取得で失われる。候補の解放履歴とは分け、
  // 現在の所有者・中核・敵境界で、選択する成分だけを再確認する。
  const jointOwners = new Set(Object.keys(params.seaSupplySupport ?? {}).map(k => Number(k.split(':')[0])));
  // 取得側の成分は拡大するだけなので、証拠となる敵境界が残る間は再探索不要。
  const jointByCell = new Map<number, { enemy: number; contacts: Set<number> }>();
  const firstCoreOwners = new Set<number>();
  const hasCurrentCore = (fid: number) => firstCoreOwners.has(fid) ||
    hasAnyFactionCore(rawCells, boardWidth, boardHeight, fid, encScanCache);
  const virtualBoard = {
    hasVirtualCore: (fid: number) => firstCoreOwners.has(fid),
    ownerAt, isCoreCell,
    onJointSupply(cells: number[], enemy: number, contacts: Set<number>) {
      const proof = { enemy, contacts };
      for (const key of cells) jointByCell.set(key, proof);
    },
  };
  const recheckJointSupply = (key: number, fid: number): boolean => {
    if (ownerAt(key) !== fid) return false;
    if (domestic.get(fid)?.has(key)) return true;
    const proof = jointByCell.get(key);
    if (proof && !extinct.has(proof.enemy)) {
      for (const contact of proof.contacts) {
        if (ownerAt(contact) === proof.enemy) return true;
        proof.contacts.delete(contact);
      }
    }
    const connected = fid === params.myFactionId ? virtualCoreConnected : virtualCoreConnectedByAlly.get(fid);
    if (connected?.has(key) || encScanCache.coreConnectedCellsByFaction.get(fid)?.has(key)) return true;
    return isCellSupplied(
      rawCells, boardWidth, key % boardWidth, Math.floor(key / boardWidth), fid,
      encScanCache, boardHeight, virtualCorePortSeasByAlly.get(fid), connected,
      fid === params.myFactionId ? virtualUnsupplied : virtualUnsuppliedByAlly.get(fid),
      undefined, virtualSeaSupplySupport ?? params.seaSupplySupport,
      virtualCorePortSeasByAlly, indexIsolation, componentKeys(fid), virtualBoard
    );
  };
  const isOwnCellSuppliedAt = (key: number): boolean => {
    if (jointOwners.has(params.myFactionId) && (virtualAcquired.size || jointByCell.has(key))) {
      return recheckJointSupply(key, params.myFactionId);
    }
    if (virtualSupplied.has(key)) return true;
    if (virtualUnsupplied.has(key)) return false;
    if (ownerAt(key) !== params.myFactionId) return false;
    const x = key % boardWidth;
    const y = (key - x) / boardWidth;
    const baseConnected = encScanCache.coreConnectedCellsByFaction.get(params.myFactionId);
    if (virtualCoreConnected.has(key) || baseConnected?.has(key)) {
      return true;
    }
    const ok = isCellSupplied(
      rawCells,
      boardWidth,
      x,
      y,
      params.myFactionId,
      encScanCache,
      boardHeight,
      virtualCorePortSeas,
      virtualSupplied,
      virtualUnsupplied,
      undefined,
      virtualSeaSupplySupport ?? params.seaSupplySupport,
      virtualCorePortSeasByAlly,
      indexIsolation,
      componentKeys(params.myFactionId), virtualBoard
    );
    if (ok) {
      virtualSupplied.add(key);
    }
    return ok;
  };

  const adjacentOwner = (x: number, y: number, target: number): number => {
    let ally = 0;
    for (let dy = -1; dy <= 1; dy++) {
      const ny = y + dy;
      if (ny < 0 || ny >= boardHeight) continue;
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        if (nx < 0 || nx >= boardWidth) continue;
        const key = cellKey(nx, ny, boardWidth);
        const adjFid = ownerAt(key);
        if (adjFid === params.myFactionId) {
          if (isOwnCellSuppliedAt(key)) return params.myFactionId;
        } else if (
          !extinct.has(adjFid) &&
          params.support?.allies[target]?.includes(adjFid)
        ) {
          let allyUnsupplied = virtualUnsuppliedByAlly.get(adjFid);
          if (!allyUnsupplied) {
            allyUnsupplied = new Set<number>();
            virtualUnsuppliedByAlly.set(adjFid, allyUnsupplied);
          }
          if (
            (virtualAcquired.size || jointByCell.has(key)) && (jointOwners.has(adjFid) || firstCoreOwners.has(adjFid))
              ? recheckJointSupply(key, adjFid)
              : virtualAllies.get(key) === adjFid ||
            virtualSuppliedByAlly.get(adjFid)?.has(key) ||
            (!allyUnsupplied.has(key) &&
              isCellSupplied(
                rawCells,
                boardWidth,
                nx,
                ny,
                adjFid,
                encScanCache,
                boardHeight,
                virtualCorePortSeasByAlly.get(adjFid),
                virtualSuppliedByAlly.get(adjFid),
                allyUnsupplied,
                undefined,
                virtualSeaSupplySupport ?? params.seaSupplySupport,
                virtualCorePortSeasByAlly,
                indexIsolation,
                componentKeys(adjFid), virtualBoard
              ))
          ) {
            if (target === 0) return params.myFactionId;
            if (!ally || adjFid < ally) ally = adjFid;
          }
        }
      }
    }
    return ally;
  };

  const isAdjacentToCore = (x: number, y: number): boolean => {
    for (let dy = -1; dy <= 1; dy++) {
      const ny = y + dy;
      if (ny < 0 || ny >= boardHeight) continue;
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        const nx = x + dx;
        if (nx < 0 || nx >= boardWidth) continue;
        const key = cellKey(nx, ny, boardWidth);
        if (isCoreCell(key) && ownerAt(key) === params.myFactionId) return true;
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

  // 空き地には全同盟国、敵地には同じ相手と共同参戦中の同盟国の中核だけを使う。
  const includeVirtualCores = (
    x: number, y: number, target: number, base: number, start: number, cutoff: number
  ): number => {
    let best = base;
    const allies = params.support?.allies[target];
    for (let v = start; v < virtualCoreCoords.length; v++) {
      const vc = virtualCoreCoords[v];
      if (vc.owner !== params.myFactionId && !allies?.includes(vc.owner)) continue;
      const d = Math.max(Math.abs(x - vc.x), Math.abs(y - vc.y));
      if (best < 0 || d < best) best = d;
      if (best <= cutoff) break;
    }
    return best;
  };

  const portDistance = portCoreDistances(boardWidth, boardHeight,
    () => virtualCoreCoords.length, sharedCore, includeVirtualCores);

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
    const res = includeVirtualCores(c.x, c.y, c.targetFactionId, d, syncedCoreLenByCand[candIdx], 1);
    syncedCoreLenByCand[candIdx] = virtualCoreCoords.length;
    minCoreDistByCand[candIdx] = res;
    return res;
  };

  const openedOwnSeas = new Set<number>();
  const propagateVirtualCoreConnected = (startKey: number): boolean => {
    if (virtualCoreConnected.has(startKey)) return false;
    const baseConnected = encScanCache.coreConnectedCellsByFaction.get(params.myFactionId);
    if (baseConnected?.has(startKey)) return false;
    const queue: number[] = [startKey];
    virtualCoreConnected.add(startKey);
    let addedPortSea = false;
    let head = 0;
    while (head < queue.length) {
      const k = queue[head++];
      const kx = k % boardWidth;
      const ky = (k - kx) / boardWidth;
      if (
        addCoastalCellBySea(
          rawCells,
          boardWidth,
          kx,
          ky,
          encScanCache,
          virtualCoastalCellsBySea,
          boardHeight
        )
      ) {
        virtualCoastalVersion += 1;
      }
      const seas = getCellAdjacentSeaRegions(rawCells, boardWidth, kx, ky, encScanCache, boardHeight);
      for (let i = 0; i < seas.length; i++) {
        if (!virtualCorePortSeas.has(seas[i])) {
          virtualCorePortSeas.add(seas[i]);
          openedOwnSeas.add(seas[i]);
          addedPortSea = true;
        }
      }
      const minY = Math.max(0, ky - 1);
      const maxY = Math.min(boardHeight - 1, ky + 1);
      const minX = Math.max(0, kx - 1);
      const maxX = Math.min(boardWidth - 1, kx + 1);
      for (let ny = minY; ny <= maxY; ny++) {
        for (let nx = minX; nx <= maxX; nx++) {
          if (nx === kx && ny === ky) continue;
          const nk = cellKey(nx, ny, boardWidth);
          if (virtualCoreConnected.has(nk) || baseConnected?.has(nk)) continue;
          if (ownerAt(nk) !== params.myFactionId) continue;
          virtualCoreConnected.add(nk);
          queue.push(nk);
        }
      }
    }
    return addedPortSea;
  };

  const promoteVirtualCore = (x: number, y: number, key: number, owner: number): boolean => {
    if (!virtualCore.has(key)) {
      if (!hasCurrentCore(owner)) {
        // 中核0例外で得た補給判定と最寄り港は初中核の成立時に限り破棄する。
        firstCoreOwners.add(owner);
        domestic.delete(owner);
        if (owner === params.myFactionId) {
          temporaryAttackSeas.clear();
          virtualSupplied.clear();
          virtualUnsupplied.clear();
        } else {
          virtualSuppliedByAlly.delete(owner);
          virtualUnsuppliedByAlly.delete(owner);
        }
        syncedOverseasVerByCand.fill(-1);
        effOverseasByCand.fill(null);
        scannedVirtualSeaLensByCand.fill(undefined);
      }
      virtualCore.add(key);
      virtualCoreCoords.push({ x, y, owner });
      if (owner === params.myFactionId) {
        cachedHasExistingCore = true;
        // 最後に奪還した中核から開く港も、追加層の実行時には利用できる。
        return (remainingCount > 0 || needsFinalSupply()) && propagateVirtualCoreConnected(key);
      }
    }
    return false;
  };

  const canReinforce = (c: PaintCandidate) => c.targetFactionId === params.myFactionId
    ? isOwnCellSuppliedAt(c.key)
    : recheckJointSupply(c.key, c.targetFactionId);

  const getCorePriorityIfChosen = (c: PaintCandidate, owner = params.myFactionId): 0 | 1 | 2 => {
    if (c.kind === 'reinforce') return 0;
    const off = c.key * CELL_BYTES;
    const oldIsCore = (rawCells[off + 3] & 0x01) !== 0;
    const oldCoreFaction = activeOldCoreFaction(off);
    if (!oldIsCore && oldCoreFaction === owner) {
      return 2;
    }
    if (
      remainingByOwner[owner] > 0 &&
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
        if (canReinforce(c)) {
          reinforceHeap.push(i);
        }
      } else {
        const owner = adjacentOwner(c.x, c.y, c.targetFactionId);
        if (!owner) continue;
        const p = getCorePriorityIfChosen(c, owner);
        if (p === 2) tier2Heap.push(i);
        else if (p === 1) tier1Heap.push(i);
        else tier0Heap.push(i);
      }
    }
  };
  rebuildFrontier();
  encScanCache.onInitialSupplyComplete?.();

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
        if (protectedIndices.has(nc.targetFactionId)) continue;
        if (nc.kind === 'reinforce') {
          if (canReinforce(nc)) {
            minHeapPush(reinforceHeap, nIdx);
          }
          continue;
        }
        const owner =
          virtualAllies.size || virtualSuppliedByAlly.size
            ? adjacentOwner(nx, ny, nc.targetFactionId)
            : params.myFactionId;
        if (!owner) continue;
        const p = getCorePriorityIfChosen(nc, owner);
        if (p === 2) minHeapPush(tier2Heap, nIdx);
        else if (p === 1) minHeapPush(tier1Heap, nIdx);
        else minHeapPush(tier0Heap, nIdx);
      }
    }
  };

  /** 自勢力セルが新たに補給可能になったとき、陸続きの既存孤立クラスタ（平時同盟領経由含む）と隣接候補をフロンティアへ解放する */
  const propagateVirtualSupplied = (startKey: number): void => {
    if (virtualSupplied.has(startKey)) return;
    // 実盤面の中核連結成分は初期フロンティアで評価済み。今回開通した成分だけを辿る。
    const baseConnected = encScanCache.coreConnectedCellsByFaction.get(params.myFactionId);
    const transitList = (virtualSeaSupplySupport ?? params.seaSupplySupport)?.[`${params.myFactionId}:0`];
    const transitSet = transitList && transitList.length >= 2 ? new Set(transitList) : null;
    const transitVisited = transitSet ? new Set<number>() : null;
    const queue: number[] = [startKey];
    virtualSupplied.add(startKey);
    let head = 0;
    while (head < queue.length) {
      const k = queue[head++];
      const curOwner = ownerAt(k);
      const isOwn = curOwner === params.myFactionId;
      const kx = k % boardWidth;
      const ky = (k - kx) / boardWidth;
      if (isOwn) {
        virtualUnsupplied.delete(k);
        const selfCandIdx = candIdxByKey.get(k);
        if (selfCandIdx !== undefined && !processed[selfCandIdx] && candidates[selfCandIdx].kind === 'reinforce') {
          minHeapPush(reinforceHeap, selfCandIdx);
        }
      }
      enqueueAdjacentNeighbors(kx, ky);
      const minY = Math.max(0, ky - 1);
      const maxY = Math.min(boardHeight - 1, ky + 1);
      const minX = Math.max(0, kx - 1);
      const maxX = Math.min(boardWidth - 1, kx + 1);
      for (let ny = minY; ny <= maxY; ny++) {
        for (let nx = minX; nx <= maxX; nx++) {
          if (nx === kx && ny === ky) continue;
          const nk = cellKey(nx, ny, boardWidth);
          const nOwner = ownerAt(nk);
          if (nOwner === params.myFactionId) {
            if (virtualSupplied.has(nk) || baseConnected?.has(nk)) continue;
            virtualSupplied.add(nk);
            queue.push(nk);
          } else if (transitSet && transitSet.has(nOwner) && !extinct.has(nOwner)) {
            if (transitVisited!.has(nk)) continue;
            transitVisited!.add(nk);
            queue.push(nk);
          }
        }
      }
    }
  };

  /** 同盟国が支援でマスを取得したとき、陸続きの同盟既存領土を仮補給済みにし隣接候補を解放する */
  const propagateVirtualAlliedSupplied = (startKey: number, allyFid: number): void => {
    let set = virtualSuppliedByAlly.get(allyFid);
    if (!set) {
      set = new Set<number>();
      virtualSuppliedByAlly.set(allyFid, set);
    }
    if (set.has(startKey)) return;
    const baseConnected = encScanCache.coreConnectedCellsByFaction.get(allyFid);
    const queue: number[] = [startKey];
    set.add(startKey);
    let head = 0;
    while (head < queue.length) {
      const k = queue[head++];
      virtualUnsuppliedByAlly.get(allyFid)?.delete(k);
      const kx = k % boardWidth;
      const ky = (k - kx) / boardWidth;
      enqueueAdjacentNeighbors(kx, ky);
      const minY = Math.max(0, ky - 1);
      const maxY = Math.min(boardHeight - 1, ky + 1);
      const minX = Math.max(0, kx - 1);
      const maxX = Math.min(boardWidth - 1, kx + 1);
      for (let ny = minY; ny <= maxY; ny++) {
        for (let nx = minX; nx <= maxX; nx++) {
          if (nx === kx && ny === ky) continue;
          const nk = cellKey(nx, ny, boardWidth);
          if (set.has(nk) || baseConnected?.has(nk)) continue;
          if (ownerAt(nk) !== allyFid) continue;
          set.add(nk);
          queue.push(nk);
        }
      }
    }
  };

  /** 新設された発進港海域が既存の孤立自領候補の補給を回復した場合に、対象成分の負キャッシュのみ失効させて再評価・解放する */
  const reevaluateUnsuppliedCandidatesForNewPortSea = (portOwner: number, addedSeas: ReadonlySet<number>): void => {
    const retry = new Set<number>();
    const support = virtualSeaSupplySupport ?? params.seaSupplySupport;
    for (const sea of addedSeas) {
      for (const entry of waitingBySea.get(sea) ?? []) {
        const { owner, cells, enemies, indices } = entry;
        const negative = owner === params.myFactionId ? virtualUnsupplied : virtualUnsuppliedByAlly.get(owner);
        if (!negative?.has(cells[0])) continue;
        if (owner !== portOwner && !Array.from(enemies).some(enemy =>
          support?.[`${owner}:${enemy}`]?.includes(portOwner))) continue;
        for (const key of cells) negative.delete(key);
        for (const i of indices) retry.add(i);
      }
    }
    for (const i of retry) {
      if (processed[i]) continue;
      const c = candidates[i];
      if (protectedIndices.has(c.targetFactionId)) continue;
      if (c.kind === 'reinforce') {
        if (canReinforce(c)) {
          if (c.targetFactionId === params.myFactionId) propagateVirtualSupplied(c.key);
          minHeapPush(reinforceHeap, i);
        }
      } else {
        const owner = adjacentOwner(c.x, c.y, c.targetFactionId);
        if (!owner) continue;
        const p = getCorePriorityIfChosen(c, owner);
        if (p === 2) minHeapPush(tier2Heap, i);
        else if (p === 1) minHeapPush(tier1Heap, i);
        else minHeapPush(tier0Heap, i);
      }
    }
  };

  const peekHeap = (heap: number[]): number => {
    while (heap.length > 0 && processed[heap[0]]) {
      minHeapPop(heap);
    }
    return heap.length > 0 ? heap[0] : Number.MAX_SAFE_INTEGER;
  };

  const peekTier2 = (): number => {
    let idx = peekHeap(tier2Heap);
    while (idx !== Number.MAX_SAFE_INTEGER) {
      const c = candidates[idx];
      if (!params.support?.allies[c.targetFactionId]?.length) break;
      // 新たに自国や別の同盟国が隣接すると取得先が変わる。新しい優先度では既に再登録済み。
      if (getCorePriorityIfChosen(c, adjacentOwner(c.x, c.y, c.targetFactionId)) === 2) break;
      minHeapPop(tier2Heap);
      idx = peekHeap(tier2Heap);
    }
    return idx;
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

  type OverseasRoute = { dist: number; ports: Array<{ x: number; y: number }>; owner: number };
  // 最寄り港が変わったときだけ取得先を決め、旧中核の優先判定と実行計画で共有する。
  const overseasRoute = (target: number, dist: number, ports: OverseasRoute['ports']): OverseasRoute => {
    let owner = 0;
    if (params.support?.allies[target]?.length) {
      for (const port of ports) {
        const fid = ownerAt(cellKey(port.x, port.y, boardWidth));
        if (fid === params.myFactionId) return { dist, ports, owner: fid };
        if (!owner || fid < owner) owner = fid;
      }
    }
    return { dist, ports, owner: owner || params.myFactionId };
  };

  const targetSeasByCand: Array<number[] | undefined> = new Array(candCount);
  const syncedOverseasVerByCand = new Int32Array(candCount).fill(-1);
  const scannedVirtualSeaLensByCand: Array<number[] | undefined> = new Array(candCount);
  const effOverseasByCand: Array<OverseasRoute | null> = new Array(candCount).fill(null);

  const getEffectiveOverseasInfo = (candIdx: number): OverseasRoute | null => {
    const c = candidates[candIdx];
    let targetSeas = targetSeasByCand[candIdx];
    if (targetSeas === undefined) {
      targetSeas = getCellAdjacentSeaRegions(rawCells, boardWidth, c.x, c.y, encScanCache, boardHeight);
      targetSeasByCand[candIdx] = targetSeas;
    }
    if (targetSeas.length === 0) return null;

    if (!corePenaltyEnabled && !params.support?.allies[c.targetFactionId]) {
      if (targetSeas.some(sea => temporaryAttackSeas.has(sea))) {
        return { dist: 0, ports: [], owner: params.myFactionId };
      }
      // 中核距離ペナルティ無効時は距離・港一覧が不要なため、発進港（または中核0例外の既存沿岸）の到達可否のみ判定する
      if (
        hasOwnCoreConnectedSeaSupply(
          rawCells,
          boardWidth,
          c.x,
          c.y,
          params.myFactionId,
          encScanCache,
          boardHeight,
          virtualCorePortSeas
        )
      ) {
        return { dist: 0, ports: [], owner: params.myFactionId };
      }
      if (
        !hasCurrentCore(params.myFactionId) &&
        findNearestOverseasCoastalCells(
          rawCells,
          boardWidth,
          c.x,
          c.y,
          params.myFactionId,
          encScanCache,
          undefined,
          boardHeight
        )
      ) {
        return { dist: 0, ports: [], owner: params.myFactionId };
      }
      return null;
    }

    if (syncedOverseasVerByCand[candIdx] === virtualCoastalVersion) {
      return effOverseasByCand[candIdx];
    }

    let eff = effOverseasByCand[candIdx];
    if (syncedOverseasVerByCand[candIdx] < 0) {
      const base = findNearestOverseasCoastalCells(
        rawCells,
        boardWidth,
        c.x,
        c.y,
        params.myFactionId,
        encScanCache,
        undefined,
        boardHeight,
        params.support?.allies[c.targetFactionId],
        firstCoreOwners
      );
      if (base) {
        const suppliedPorts = base.ports.filter((p) => {
          const pk = cellKey(p.x, p.y, boardWidth);
          const owner = ownerAt(pk);
          if (!hasCurrentCore(owner)) {
            return true;
          }
          if (owner === params.myFactionId) {
            return (
              virtualCoreConnected.has(pk) ||
              isCellCoreConnected(rawCells, boardWidth, boardHeight, p.x, p.y, owner, encScanCache)
            );
          }
          return (
            virtualCoreConnectedByAlly.get(owner)?.has(pk) ||
            isCellCoreConnected(rawCells, boardWidth, boardHeight, p.x, p.y, owner, encScanCache)
          );
        });
        if (suppliedPorts.length > 0) {
          eff = overseasRoute(c.targetFactionId, base.dist, suppliedPorts);
        }
      }
    }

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
          const portOwner = ownerAt(pIdx);
          // 初中核後は、仮沿岸のうち正規港に昇格したものだけを残す。
          if (portOwner === params.myFactionId && firstCoreOwners.has(portOwner) &&
              !virtualCoreConnected.has(pIdx)) continue;
          if (
            portOwner !== params.myFactionId &&
            !params.support?.allies[c.targetFactionId]?.includes(portOwner)
          ) {
            continue;
          }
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
          const portOwner = ownerAt(pIdx);
          if (
            portOwner !== params.myFactionId &&
            !params.support?.allies[c.targetFactionId]?.includes(portOwner)
          ) {
            continue;
          }
          const px = pIdx % boardWidth;
          const py = (pIdx - px) / boardWidth;
          ports.push({ x: px, y: py });
        }
        eff = overseasRoute(c.targetFactionId, bestDist, ports);
      }
    }

    effOverseasByCand[candIdx] = eff;
    syncedOverseasVerByCand[candIdx] = virtualCoastalVersion;
    return eff;
  };

  const promoteConnectedVirtualCores = (originX: number, originY: number, owner: number): void => {
    const originKey = cellKey(originX, originY, boardWidth);
    const visited = new Set<number>([originKey]);
    const queueX: number[] = [originX];
    const queueY: number[] = [originY];
    let head = 0;

    while (head < queueX.length && remainingByOwner[owner] > 0) {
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
          if (ownerAt(nkey) !== owner) continue;
          queueX.push(nx);
          queueY.push(ny);
          if (isCoreCell(nkey)) continue;

          const off = nkey * CELL_BYTES;
          const rawFaction = rawCells[off + 4] | (rawCells[off + 5] << 8);
          const rawIsCore = (rawCells[off + 3] & 0x01) !== 0;
          const rawOldCoreFaction = activeOldCoreFaction(off);
          const capturedEnemyCoreInPlan =
            (params.oldCoreTtlTicks ?? 10) > 0 &&
            virtualAcquired.has(nkey) &&
            rawFaction !== 0 &&
            rawFaction !== owner &&
            !extinct.has(rawFaction) &&
            rawIsCore;
          const hasOtherOldCore =
            capturedEnemyCoreInPlan ||
            (rawOldCoreFaction !== 0 && rawOldCoreFaction !== owner);

          if (!hasOtherOldCore) {
            promoteVirtualCore(nx, ny, nkey, owner);
            remainingByOwner[owner] -= 1;
            nonCoresByOwner[owner] -= 1;
            if (remainingCount > 0 && owner === params.myFactionId) enqueueAdjacentNeighbors(nx, ny);
            if (remainingByOwner[owner] <= 0 || nonCoresByOwner[owner] === 0) return;
          }
        }
      }
    }
  };

  const needsFinalSupply = () => alliedReinforcement || ((effectiveTargetLayers ?? 0) > 1 &&
    (jointOwners.has(params.myFactionId) || firstCoreOwners.has(params.myFactionId)));
  const updateVirtualStateAfterStep = (chosen: PaintCandidate, ally: number): void => {
    if (chosen.kind === 'reinforce') return;
    // 最終手でも自国の予測中核座標（連結昇格を含む）は実行時に必要。
    if (remainingCount === 0 && ally && !needsFinalSupply()) return;
    const owner = ally || params.myFactionId;
    const corePrio = getCorePriorityIfChosen(chosen, owner);
    virtualAcquired.add(chosen.key);
    if (jointOwners.has(owner)) {
      for (let y = Math.max(0, chosen.y - 1); y <= Math.min(boardHeight - 1, chosen.y + 1); y++) {
        for (let x = Math.max(0, chosen.x - 1); x <= Math.min(boardWidth - 1, chosen.x + 1); x++) {
          const key = cellKey(x, y, boardWidth);
          const proof = jointByCell.get(key);
          if (proof && ownerAt(key) === owner) jointByCell.set(chosen.key, proof);
        }
      }
    }
    let addedNewPortSea = false;
    const addedPortSeas = new Set<number>();
    if (ally) {
      virtualAllies.set(chosen.key, ally);
      // 連結した成分だけ propagateVirtualAlliedSupplied で解放する。
      propagateVirtualAlliedSupplied(chosen.key, ally);
      // 味方が非中核で仮取得した沿岸も、味方の中核へ8近傍陸路接続していれば正規発進港として登録する
      let allyCoreConn = virtualCoreConnectedByAlly.get(ally);
      if (!allyCoreConn) {
        allyCoreConn = new Set<number>();
        virtualCoreConnectedByAlly.set(ally, allyCoreConn);
      }
      const baseAllyConn = ensureFactionCoreConnectedCells(
        rawCells,
        boardWidth,
        boardHeight,
        ally,
        encScanCache
      );
      let touchesAllyCore = corePrio > 0;
      if (!touchesAllyCore) {
        const minY = Math.max(0, chosen.y - 1);
        const maxY = Math.min(boardHeight - 1, chosen.y + 1);
        const minX = Math.max(0, chosen.x - 1);
        const maxX = Math.min(boardWidth - 1, chosen.x + 1);
        for (let ny = minY; ny <= maxY && !touchesAllyCore; ny++) {
          for (let nx = minX; nx <= maxX; nx++) {
            if (nx === chosen.x && ny === chosen.y) continue;
            const nk = cellKey(nx, ny, boardWidth);
            if (
              allyCoreConn.has(nk) ||
              baseAllyConn.has(nk) ||
              (isCoreCell(nk) && ownerAt(nk) === ally)
            ) {
              touchesAllyCore = true;
              break;
            }
          }
        }
      }
      if (touchesAllyCore && !allyCoreConn.has(chosen.key)) {
        const q: number[] = [chosen.key];
        allyCoreConn.add(chosen.key);
        let qHead = 0;
        while (qHead < q.length) {
          const k = q[qHead++];
          const kx = k % boardWidth;
          const ky = (k - kx) / boardWidth;
          if (
            addCoastalCellBySea(
              rawCells,
              boardWidth,
              kx,
              ky,
              encScanCache,
              virtualCoastalCellsBySea,
              boardHeight
            )
          ) {
            virtualCoastalVersion += 1;
          }
          if (recordVirtualPortSeaForAlly(ally, kx, ky, addedPortSeas)) {
            addedNewPortSea = true;
          }
          const minY = Math.max(0, ky - 1);
          const maxY = Math.min(boardHeight - 1, ky + 1);
          const minX = Math.max(0, kx - 1);
          const maxX = Math.min(boardWidth - 1, kx + 1);
          for (let ny = minY; ny <= maxY; ny++) {
            for (let nx = minX; nx <= maxX; nx++) {
              if (nx === kx && ny === ky) continue;
              const nk = cellKey(nx, ny, boardWidth);
              if (allyCoreConn.has(nk) || baseAllyConn.has(nk)) continue;
              if (ownerAt(nk) !== ally) continue;
              allyCoreConn.add(nk);
              q.push(nk);
            }
          }
        }
      }
    } else {
      virtualOwnedCoords.push({ x: chosen.x, y: chosen.y });
    }
    if (corePrio > 0) {
      addedNewPortSea = promoteVirtualCore(chosen.x, chosen.y, chosen.key, owner) || addedNewPortSea;
      if (corePrio === 1) remainingByOwner[owner] -= 1;
      if (owner === params.myFactionId) {
        if (remainingCount > 0) propagateVirtualSupplied(chosen.key);
      } else {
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
        if (recordVirtualPortSeaForAlly(owner, chosen.x, chosen.y, addedPortSeas)) {
          addedNewPortSea = true;
        }
      }
    } else if ((remainingCount > 0 || needsFinalSupply()) && owner === params.myFactionId) {
      // 既に中核連結している自勢力マスに隣接して取得した場合は発進港海域を更新する
      // 冷キャッシュ時でも実盤面の中核連結集合を遅延初期化して判定する（候補ごとの全走査なし）
      const baseConnected = ensureFactionCoreConnectedCells(
        rawCells,
        boardWidth,
        boardHeight,
        params.myFactionId,
        encScanCache
      );
      const minY = Math.max(0, chosen.y - 1);
      const maxY = Math.min(boardHeight - 1, chosen.y + 1);
      const minX = Math.max(0, chosen.x - 1);
      const maxX = Math.min(boardWidth - 1, chosen.x + 1);
      let touchesCoreConnected = false;
      for (let ny = minY; ny <= maxY && !touchesCoreConnected; ny++) {
        for (let nx = minX; nx <= maxX; nx++) {
          if (nx === chosen.x && ny === chosen.y) continue;
          const nk = cellKey(nx, ny, boardWidth);
          if (
            virtualCoreConnected.has(nk) ||
            baseConnected?.has(nk) ||
            (isCoreCell(nk) && ownerAt(nk) === params.myFactionId)
          ) {
            touchesCoreConnected = true;
            break;
          }
        }
      }
      if (touchesCoreConnected) {
        addedNewPortSea = propagateVirtualCoreConnected(chosen.key);
      } else if (remainingCount > 0 && !baseConnected.size && !firstCoreOwners.has(owner)) {
        const seas = getCellAdjacentSeaRegions(rawCells, boardWidth, chosen.x, chosen.y, encScanCache, boardHeight);
        for (const sea of seas) {
          temporaryAttackSeas.add(sea);
          const ports = virtualCoastalCellsBySea.get(sea);
          if (ports) ports.push(chosen.key);
          else virtualCoastalCellsBySea.set(sea, [chosen.key]);
        }
        if (seas.length) virtualCoastalVersion++;
      }
      // 取得したマスが補給可能（中核連結・海上補給・補給済み隣接）なら連結クラスタ全体を解放
      propagateVirtualSupplied(chosen.key);
    }
    if (addedNewPortSea) {
      reevaluateUnsuppliedCandidatesForNewPortSea(owner, ally ? addedPortSeas : openedOwnSeas);
      openedOwnSeas.clear();
    }
    if (remainingByOwner[owner] > 0) {
      // 取得先ごとに非中核数を差分更新し、全領土が中核なら連結探索を省く。
      // 索引がない場合は件数不明のため、常に探索する。
      if (nonCoresByOwner[owner] === undefined) {
        const counts = params.getFactionCounts?.(owner);
        nonCoresByOwner[owner] = counts ? counts.territory - counts.cores : Infinity;
      }
      if (corePrio === 0) nonCoresByOwner[owner] += 1;
      else if (nonCoresByOwner[owner] > 0) promoteConnectedVirtualCores(chosen.x, chosen.y, owner);
    }
    if (openedOwnSeas.size) {
      reevaluateUnsuppliedCandidatesForNewPortSea(params.myFactionId, openedOwnSeas);
      openedOwnSeas.clear();
    }
    if (remainingCount === 0 && !needsFinalSupply()) return;
    // 先行手で非戦争勢力を攻撃した場合は、サーバーと同じ自動参戦条件で仮想戦役・交戦関係・海上補給を更新する
    if (
      remainingCount > 0 && chosen.needsWarConfirm &&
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
      // 保護国への宣戦で、非同盟の宗主国もサーバーと同じ条件で自動防衛参戦する。
      // 宗主国の同盟員は任意参戦(joined=0)のため自動参戦リストには含めない。
      const suzerainFid = suzerainByProtectorate?.get(targetFid);
      if (
        suzerainFid &&
        suzerainFid > 0 &&
        suzerainFid !== targetFid &&
        suzerainFid !== params.myFactionId &&
        !extinct.has(suzerainFid) &&
        !autoDefenders.includes(suzerainFid) &&
        (params.truceFactionTicks?.get(suzerainFid) ?? 0) <= 0 &&
        !params.warFactionIds.has(suzerainFid) &&
        !warAdjMap?.get(params.myFactionId)?.has(suzerainFid) &&
        !isProtectorateNonAggression(diplomacyForProt, params.myFactionId, suzerainFid)
      ) {
        const suzCount = factionCounts.get(suzerainFid);
        const suzAlive = suzCount
          ? suzCount.territory > 0
          : !params.getFactionCounts || params.getFactionCounts(suzerainFid).territory > 0;
        if (suzAlive) {
          autoDefenders.push(suzerainFid);
        }
      }
      for (const defFid of autoDefenders) {
        declaredWars.add(defFid);
        const waiting = protectedIndices.get(defFid);
        if (waiting) {
          protectedIndices.delete(defFid);
          for (const idx of waiting) {
            const c = candidates[idx];
            const owner = adjacentOwner(c.x, c.y, defFid);
            if (owner) {
              const priority = getCorePriorityIfChosen(c, owner);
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
        if (remainingCount > 0) rebuildFrontier();
        return;
      }
    }
    if (remainingCount > 0) enqueueAdjacentNeighbors(chosen.x, chosen.y);
  };

  let prevOrigIdx = -1;
  let reorderedForAdjacency = false;
  let totalCostAp = 0;
  let totalActionCount = 0;
  let enclaveCount = 0;
  let coreDistancePenaltyCount = 0;
  // 補給切れを追跡しない設定では、解囲した時点で同じ成分の経過が消える。
  // 変更境界に接する経過ありの成分だけを辿り、受け取ったマップは変更しない。
  const clearedTicks = new Set<number>();
  // この手の反映後から次の仮取得までだけ有効。分断・外交・港の変更をまたがない。
  const enclosedNow = new Set<number>();
  const clearRelievedTicks = (step: PaintCandidate) => {
    enclosedNow.clear();
    const ticks = params.encirclementTicksMap;
    if (!warAdjMap || !ticks?.size || params.supplyCutAbandonTicks !== 0 ||
        step.kind === 'reinforce' || !remainingCount) return;
    const neighbors = (key: number, visit: (k: number) => void) => {
      const x = key % boardWidth, y = Math.floor(key / boardWidth);
      for (let ny = Math.max(0, y - 1); ny <= Math.min(boardHeight - 1, y + 1); ny++) {
        for (let nx = Math.max(0, x - 1); nx <= Math.min(boardWidth - 1, x + 1); nx++) {
          visit(ny * boardWidth + nx);
        }
      }
    };
    const seen = new Set<number>();
    neighbors(step.key, key => {
      const owner = ticks.get(key)?.ownerFactionId;
      if (!owner || enclosedNow.has(key) || seen.has(key) || clearedTicks.has(key) || ownerAt(key) !== owner) return;
      let component: readonly number[] | undefined;
      const enclosed = isCellEncircled(rawCells, boardWidth, key % boardWidth,
        Math.floor(key / boardWidth), warAdjMap, encScanCache, {
          keys: virtualAcquired, factionId: params.myFactionId, alliedOwners: virtualAllies,
          extinctFactions: extinct,
        }, boardHeight, virtualSeaSupplySupport ?? params.seaSupplySupport, cells => { component = cells; });
      if (enclosed && component) {
        for (const cell of component) enclosedNow.add(cell);
        return;
      }
      const queue = [key];
      seen.add(key);
      for (const cell of queue) {
        encScanCache.onEncirclementVisit?.();
        if (!enclosed) clearedTicks.add(cell);
        neighbors(cell, n => {
          if (seen.has(n) || ticks.get(n)?.ownerFactionId !== owner || ownerAt(n) !== owner) return;
          seen.add(n);
          queue.push(n);
        });
      }
    });
  };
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

  // 敵地を含むと開戦・港・支援国が手ごとに変わるため従来の再判定を使う。
  const indexed = useIndex && remainingClaimIndices.length >= 128 &&
    candidates.every(c => c.kind === 'claim' || c.kind === 'reinforce');
  let bridges: BridgeIndex | undefined;
  let radius = 4;
  let iterations = 0;
  while (remainingCount > 0) {
    if (++iterations % 512 === 0) yield;
    // 1. 重ね塗り、または現在/仮想自勢力に8近傍隣接している候補から選択する
    //    初期中核枠が残っている空き地（中核隣接）や取得勢力の旧中核復活マスを優先し、即時中核化の連鎖を維持する
    const rIdx = peekHeap(reinforceHeap);
    const t2Idx = peekTier2();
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
      chosen = candidates[chosenCandIdx];
      if (virtualAcquired.size && (jointOwners.size || firstCoreOwners.size) &&
          !(chosen.kind === 'reinforce' ? canReinforce(chosen)
            : adjacentOwner(chosen.x, chosen.y, chosen.targetFactionId))) {
        // ヒープ登録時から補給が変化。後の開港や海越え探索には残す。
        continue;
      }
      processed[chosenCandIdx] = 1;
      remainingCount -= 1;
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
      const entries: Bridge[] | undefined = indexed && !bridges ? [] : undefined;
      const evaluateBridgehead = (candIdx: number, overseasInfo?: OverseasRoute, knownDistance?: number): void => {
        const c = candidates[candIdx];
        if (stats) stats.evaluations++;
        // 索引作成時は実盤面だけを読み、先行した仮取得は下で空間索引に一括反映する。
        const effectiveNearest = knownDistance ?? (entries ? getBaseNearestDist(c) : getEffectiveNearestOwnedDist(candIdx));
        const d = effectiveNearest < 0 ? Number.MAX_SAFE_INTEGER : effectiveNearest;
        const candidateIsEnclave = c.kind === 'claim' ? effectiveNearest >= 0 : true;
        const candCorePrio = getCorePriorityIfChosen(c, overseasInfo?.owner);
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
            (px, py) => portDistance(px, py, c.targetFactionId),
            portCutoff
          );
          coreRes = computeCoreDistanceAddedAp(totalDist, cfg);
        } else {
          coreRes = computeCoreDistanceAddedAp(getEffectiveNearestCoreDist(candIdx), cfg);
        }
        const candCostWithoutCore = computeActionCost(c.baseCost, 0);
        const candCost = computeActionCost(c.baseCost, coreRes.addedAp);
        if (entries && knownDistance === undefined) {
          entries.push({ x:c.x, y:c.y, index:candIdx, cost:candCost, priority:candCorePrio,
            distance:d, base:c.baseCost });
          return;
        }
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
      if (!bridges) {
        let writePos = 0;
        for (let r = 0; r < remainingClaimIndices.length; r++) {
          if (r && r % 4096 === 0) yield;
          const candIdx = remainingClaimIndices[r];
          if (processed[candIdx]) continue;
          remainingClaimIndices[writePos++] = candIdx;
          const c = candidates[candIdx];
          const isOwnEmptyBoard = virtualOwnedCoords.length === 0 && getBaseNearestDist(c) < 0;
          let hasClaimSeaSupply =
            isOwnEmptyBoard ||
            hasOwnCoreConnectedSeaSupply(
              rawCells,
              boardWidth,
              c.x,
              c.y,
              params.myFactionId,
              encScanCache,
              boardHeight,
              virtualCorePortSeas
            );
          if (!hasClaimSeaSupply && params.support?.allies[0]?.length) {
            for (const aid of params.support.allies[0]) {
              if (
                aid > 0 &&
                !extinct.has(aid) &&
                hasOwnCoreConnectedSeaSupply(
                  rawCells,
                  boardWidth,
                  c.x,
                  c.y,
                  aid,
                  encScanCache,
                  boardHeight,
                  virtualCorePortSeasByAlly.get(aid)
                )
              ) {
                hasClaimSeaSupply = true;
                break;
              }
            }
          }
          if (hasClaimSeaSupply) {
            evaluateBridgehead(candIdx);
          }
        }
        remainingClaimIndices.length = writePos;
        for (let i = 0; !indexed && i < candCount; i++) {
          if (processed[i]) continue;
          const c = candidates[i];
          if (c.kind !== 'capture' && c.kind !== 'capture_core') continue;
          if (protectedIndices.has(c.targetFactionId)) continue;
          const overseasInfo = getEffectiveOverseasInfo(i);
          if (overseasInfo) {
            evaluateBridgehead(i, overseasInfo);
          }
        }
        if (entries) {
          bridges = new BridgeIndex(entries);
          radius = 4;
          for (let k = 0; k < virtualOwnedCoords.length; k++) {
            if (k % 1024 === 0) yield;
            const p = virtualOwnedCoords[k];
            bridges.acquire(p.x, p.y, radius);
          }
        }
      }
      if (bridges?.best) {
        // 半径内に最優先費用・中核優先度の候補があれば、それより遠い更新は順位に影響しない。
        // なければ半径を倍増し、仮取得した自領を再適用する。
        while (bridges.best.distance > radius && virtualOwnedCoords.length > 0 &&
               radius < Math.max(boardWidth, boardHeight)) {
          radius *= 2;
          for (let k = 0; k < virtualOwnedCoords.length; k++) {
            if (k % 1024 === 0) yield;
            const p = virtualOwnedCoords[k];
            bridges.acquire(p.x, p.y, radius);
          }
        }
        const { index, distance } = bridges.best;
        evaluateBridgehead(index, undefined, distance === Number.MAX_SAFE_INTEGER ? -1 : distance);
      }
      if (bestCandIdx < 0) {
        // 残っている候補はすべて最後まで隣接・海上補給のいずれでも到達できないマス
        for (let i = 0; i < candCount; i++) {
          if (processed[i]) continue;
          const unreached = candidates[i];
          skipped.push({
            x: unreached.x,
            y: unreached.y,
            key: unreached.key,
            reason:
              unreached.kind === 'claim'
                ? '自領・同盟領に隣接または発進港からの海上補給が必要です'
                : unreached.kind === 'reinforce'
                  ? '補給が届いていないため塗れません（中核からの陸路または発進港からの海上補給が必要です）'
                  : protectedIndices.has(unreached.targetFactionId)
                    ? `設立後保護期間中（残り ${params.protectedFactionTicks?.get(unreached.targetFactionId)} Tick）`
                    : ENEMY_REQUIRES_ADJACENCY_REASON,
          });
        }
        break;
      }
      processed[bestCandIdx] = 1;
      remainingCount -= 1;
      chosenCandIdx = bestCandIdx;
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
                clearedTicks.has(chosen.key) ? undefined : params.encirclementTicksMap,
                chosen.y * boardWidth + chosen.x,
                chosen.targetFactionId
              ),
              params.encirclementCaptureTicks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS
            )
          : 0;
      const appliedEncPct =
        potentialEncPct > 0 &&
        warAdjMap &&
        (enclosedNow.has(chosen.key) || isCellEncircled(
          rawCells,
          boardWidth,
          chosen.x,
          chosen.y,
          warAdjMap,
          encScanCache,
          virtualAcquired.size > 0 || extinct.size > 0
            ? {
                keys: virtualAcquired,
                factionId: params.myFactionId,
                alliedOwners: virtualAllies,
                ...(extinct.size > 0 ? { extinctFactions: extinct } : {}),
              }
            : undefined,
          boardHeight,
          virtualSeaSupplySupport ?? params.seaSupplySupport
        ))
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
    // 同盟国の獲得マスは共同参戦先への足場にだけ使い、自国の重ね塗りを計画しない。
    let ally = 0;
    if (chosen.kind === 'reinforce') {
      if (chosen.targetFactionId !== params.myFactionId) ally = chosen.targetFactionId;
    } else if (chosen.targetFactionId && params.support?.allies[chosen.targetFactionId]?.length) {
      const owner = adjacentOwner(chosen.x, chosen.y, chosen.targetFactionId)
        || getEffectiveOverseasInfo(chosenCandIdx)?.owner;
      if (owner && owner !== params.myFactionId) ally = owner;
    }
    const portsBefore = virtualCorePortSeas.size;
    const emptyBefore = virtualOwnedCoords.length === 0 && bridges && getBaseNearestDist(chosen) < 0;
    updateVirtualStateAfterStep(chosen, ally);
    // 重ね塗りは所有者も距離も変えない。同盟領を自領として登録しない。
    if (bridges && chosen.kind === 'claim') {
      if (portsBefore !== virtualCorePortSeas.size || prevCoreLen !== virtualCoreCoords.length || emptyBefore) {
        bridges = undefined;
      } else {
        bridges.acquire(chosen.x, chosen.y, radius);
      }
    }
    clearRelievedTicks(chosen);
    // 実行時に盤面の反映待ちとして補完するのは自国の中核だけ。
    const expectedNewCoreCoords =
      !ally && virtualCoreCoords.length > prevCoreLen
        ? virtualCoreCoords.slice(prevCoreLen).map((p) => ({ x: p.x, y: p.y }))
        : undefined;

    const firstStepCostAp = costAp;
    const reinforce = chosen.kind === 'reinforce';
    const itemTargetLayers = (!ally || reinforce) && effectiveTargetLayers !== null
      ? effectiveTargetLayers
      : Math.min(maxLayers, chosen.startLayers + 1);
    // 初回取得後の強化も、既存領土の強化も、残り全層を1回で送る。
    const extraLayers = Math.max(0, itemTargetLayers - (reinforce ? chosen.startLayers : 0) - 1);
    const itemTotalCostAp = firstStepCostAp + extraLayers * cfg.reinforce_cost;
    const actionCount = !reinforce && extraLayers > 0 ? 2 : 1;

    totalCostAp += itemTotalCostAp;
    totalActionCount += actionCount;
    if (chosen.kind === 'claim') counts.claim++;
    else if (reinforce) counts.reinforce++;
    else counts.capture++;
    counts.reinforce += actionCount - 1;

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
      ...(ally ? { supportOwner: ally } : {}),
      colorId: chosen.colorId,
      costAp: itemTotalCostAp,
      firstStepCostAp: reinforce ? itemTotalCostAp : firstStepCostAp,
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

  // 初回取得をすべて終えてから追加層を実行する。重ね塗り自体は補給を変えない。
  if (needsFinalSupply() && virtualAcquired.size) {
    let keep = 0;
    for (const item of executable) {
      if (item.supportOwner
        ? item.kind !== 'reinforce' || recheckJointSupply(item.key, item.supportOwner)
        : isOwnCellSuppliedAt(item.key)) {
        item.order = keep + 1;
        executable[keep++] = item;
        continue;
      }
      const remove = item.kind === 'reinforce';
      const extra = (item.actionCount ?? 1) - (remove ? 0 : 1);
      const cost = item.costAp - (remove ? 0 : item.firstStepCostAp!);
      counts.reinforce -= extra;
      totalActionCount -= extra;
      totalCostAp -= cost;
      const war = item.needsWarConfirm && warMap.get(item.targetFactionId);
      if (war) war.totalCostAp -= cost;
      if (remove) {
        skipped.push({ x: item.x, y: item.y, key: item.key, reason: '補給切れ' });
      } else {
        item.order = keep + 1;
        executable[keep++] = item;
        item.costAp -= cost;
        item.actionCount = item.targetLayers = 1;
      }
    }
    executable.length = keep;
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
    const subPlan = yield* planMultiSelectChunks(
      rawCells,
      boardWidth,
      uniqueCells,
      { ...params, canDeclareWar: false },
      memoFindOwned,
      cachedCore,
      boardHeight
    );
    // 自動防衛で初めて塗れるマスは、宗主国の同盟所属を問わず非開戦案では意図的に除外する。
    const warDependentKeys = new Set<number>();
    for (const item of executable) {
      if (item.requiresAutoJoin) {
        warDependentKeys.add(item.key);
      }
    }
    withoutWar = {
      executable: subPlan.executable,
      totalCostAp: subPlan.totalCostAp,
      totalActionCount: subPlan.totalActionCount ?? subPlan.executable.length,
      insufficientAp: subPlan.insufficientAp,
      blockedCount: subPlan.skipped.filter(
        (s) => s.reason !== NON_WAR_NO_PERM_REASON && !warDependentKeys.has(s.key)
      ).length,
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

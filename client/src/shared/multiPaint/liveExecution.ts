import {
  computeEffectiveEncirclementDiscountPct,
} from '../encirclement';
import {
  ActionMode,
  computeDevelopApCost,
  CostConfig,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_MAX_DEVELOPMENT,
} from '../protocol';
import {
  computeActionCost,
  computeCoreDistanceAddedAp,
  computeEnemyCaptureCost,
} from './cost';
import {
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  MultiSelectExecutionStep,
  MultiSelectPlannedItem,
} from './types';

/** 一括実行中に先行成功マスの隣接状態を判定する（差分未反映の間は元敵地も仮隣接扱いとする） */
export function classifyBatchOwnedNeighbor(
  isLand: boolean,
  liveFactionId: number,
  myFactionId: number,
  isPendingReflect: boolean
): 'pending_adjacent' | 'stale' | 'ignore' {
  if (isLand && (liveFactionId === 0 || isPendingReflect)) {
    return 'pending_adjacent';
  }
  if (!isLand || (liveFactionId > 0 && liveFactionId !== myFactionId)) {
    return 'stale';
  }
  return 'ignore';
}

/** 差分フレーム未反映に起因し得る一時的なスキップ理由かどうかを判定する */
export function shouldRetryPendingReflectSkip(reason: string): boolean {
  return (
    reason === '状態変化により必要APが増加したためスキップしました' ||
    reason === '先行マス変更により飛び地化するためスキップしました' ||
    reason === '自勢力のマスではなくなりました' ||
    reason === ENEMY_REQUIRES_ADJACENCY_REASON
  );
}

/**
 * 複数選択の実行計画を実際の送信ステップ列へ展開する。
 * targetLayers 指定時は層優先（まず空き地・敵地を占領後、2層→3層→…→N層の順に底上げ）で展開する。
 */
export function* iterateMultiSelectExecutionSteps(
  items: readonly MultiSelectPlannedItem[],
  targetLayers: number | null | undefined,
  costConfig?: CostConfig
): Generator<MultiSelectExecutionStep> {
  if (items.length === 0) return;
  if (items.every((it) => it.kind === 'develop')) {
    if (targetLayers == null || targetLayers <= 0) {
      for (const item of items) {
        const fixedTarget = (item.startLayers ?? 0) + 1;
        yield {
          item,
          x: item.x,
          y: item.y,
          key: item.key,
          kind: 'develop',
          colorId: null,
          stepCostAp: item.firstStepCostAp ?? item.costAp,
          stepBaseCostAp: item.baseCostAp ?? (item.firstStepCostAp ?? item.costAp),
          isFirstStepForCell: true,
          isFinalStepForCell: true,
          stepTargetLayer: fixedTarget,
          finalTargetLayer: fixedTarget,
        };
      }
      return;
    }
    const normalizedTarget = Math.max(1, Math.trunc(targetLayers));
    for (let lv = 1; lv <= normalizedTarget; lv++) {
      for (const item of items) {
        const startDev = item.startLayers ?? 0;
        if (startDev >= lv) continue;
        const stepCost = computeDevelopApCost(lv - 1, costConfig);
        yield {
          item,
          x: item.x,
          y: item.y,
          key: item.key,
          kind: 'develop',
          colorId: null,
          stepCostAp: stepCost,
          stepBaseCostAp: stepCost,
          isFirstStepForCell: lv === startDev + 1,
          isFinalStepForCell: lv === normalizedTarget,
          stepTargetLayer: lv,
          finalTargetLayer: normalizedTarget,
        };
      }
    }
    return;
  }
  if (targetLayers == null || targetLayers <= 0 || items.every((it) => it.kind === 'recolor')) {
    for (const item of items) yield {
      item,
      x: item.x,
      y: item.y,
      key: item.key,
      kind: item.kind,
      colorId: item.colorId,
      stepCostAp: item.firstStepCostAp ?? item.costAp,
      stepBaseCostAp: item.baseCostAp ?? (item.firstStepCostAp ?? item.costAp),
      isFirstStepForCell: true,
      isFinalStepForCell: true,
      stepTargetLayer: item.targetLayers ?? 1,
      finalTargetLayer: null,
    };
    return;
  }

  const normalizedTarget = Math.max(1, Math.trunc(targetLayers));
  const reinforceCost = costConfig?.reinforce_cost ?? DEFAULT_COST_CONFIG.reinforce_cost;

  const goal = (item: typeof items[number]) => item.supportOwner && item.kind !== 'reinforce' ? 1
    : Math.min(normalizedTarget, item.targetLayers ?? normalizedTarget);
  // ラウンド 1: 空き地・敵地の初回占領/奪取（隣接チェーン順）
  for (const item of items) {
    if (item.kind === 'reinforce') continue;
    const firstCost = item.firstStepCostAp ?? item.costAp;
    yield {
      item,
      x: item.x,
      y: item.y,
      key: item.key,
      kind: item.kind,
      colorId: item.colorId,
      stepCostAp: firstCost,
      stepBaseCostAp: item.baseCostAp ?? firstCost,
      isFirstStepForCell: true,
      isFinalStepForCell: goal(item) <= 1,
      stepTargetLayer: 1,
      finalTargetLayer: goal(item),
    };
  }

  // ラウンド 2..N: 低い層から順に重ね塗り
  for (let lv = 2; lv <= normalizedTarget; lv++) {
    for (const item of items) {
      if (lv > goal(item)) continue;
      const startL = item.startLayers ?? (item.kind === 'reinforce' ? 1 : 0);
      if (startL >= lv) continue;
      const isFirst = item.kind === 'reinforce' && startL + 1 === lv;
      const firstCost = isFirst ? (item.firstStepCostAp ?? reinforceCost) : reinforceCost;
      yield {
        item,
        x: item.x,
        y: item.y,
        key: item.key,
        kind: 'reinforce',
        colorId: item.colorId,
        stepCostAp: firstCost,
        stepBaseCostAp: firstCost,
        isFirstStepForCell: isFirst,
        isFinalStepForCell: lv === goal(item),
        stepTargetLayer: lv,
        finalTargetLayer: goal(item),
      };
    }
  }

  return;
}

export function buildMultiSelectExecutionSteps(
  items: readonly MultiSelectPlannedItem[],
  targetLayers: number | null | undefined,
  costConfig?: CostConfig
): MultiSelectExecutionStep[] {
  return Array.from(iterateMultiSelectExecutionSteps(items, targetLayers, costConfig));
}

export interface LiveBatchCellSnapshot {
  terrain: number;
  colorId: number;
  layers: number;
  isCore: boolean;
  factionId: number;
  adjacent: boolean;
  adjacentCore?: boolean;
  nearestCoreDist?: number;
}

export type LiveBatchStepDecision =
  | { action: 'send'; confirmWar: false; expectedCostAp: number }
  | { action: 'send'; confirmWar: true; warTargetFactionId: number; expectedCostAp: number }
  | { action: 'skip'; removeSelection?: boolean; reason: string };

/**
 * 一括実行の送信直前に最新セル状態と計画を照合し、送信可否・開戦確認フラグ・想定コストを判定する
 */
export function evaluateLiveBatchStep(
  item: MultiSelectPlannedItem,
  live: LiveBatchCellSnapshot,
  opts: {
    mode: ActionMode;
    recolorTargetColorId: number;
    myFactionId: number;
    maxLayers: number;
    maxDevelopment?: number;
    liveDev?: number;
    targetLayers?: number | null;
    plannedStepCostAp?: number;
    minExpectedLayers?: number;
    costConfig?: CostConfig;
    warFactionIds: ReadonlySet<number>;
    truceFactionTicks?: ReadonlyMap<number, number>;
    protectedFactionTicks?: ReadonlyMap<number, number>;
    approvedWarFactionIds: ReadonlySet<number>;
    hasPendingBatchAdjacent: boolean;
    hasAnyTerritory?: boolean;
    hasOverseasCoastalAccess?: boolean;
    isEncircled?: boolean;
    encirclementElapsedTicks?: number;
    encirclementCaptureTicks?: number;
  }
): LiveBatchStepDecision {
  if (live.terrain === 0) {
    return { action: 'skip', reason: '海マスは塗れません' };
  }

  if (opts.mode === 1) {
    if (live.factionId !== opts.myFactionId) {
      return { action: 'skip', reason: '自勢力のマスではなくなりました' };
    }
    if (live.colorId === opts.recolorTargetColorId) {
      return { action: 'skip', removeSelection: true, reason: '現在と同じ色です' };
    }
    return { action: 'send', confirmWar: false, expectedCostAp: 0 };
  }

  const cfg: CostConfig = { ...DEFAULT_COST_CONFIG, ...(opts.costConfig ?? {}) };

  if (opts.mode === 2) {
    if (live.factionId !== opts.myFactionId) {
      return { action: 'skip', reason: '自勢力のマスではなくなりました' };
    }
    if (!live.isCore) {
      return { action: 'skip', reason: '中核マスのみ開発できます' };
    }
    const maxDev = opts.maxDevelopment ?? DEFAULT_MAX_DEVELOPMENT;
    if (maxDev <= 1) {
      return { action: 'skip', reason: '現在マス開発は無効になっています' };
    }
    const curDev = Math.max(1, opts.liveDev ?? 1, opts.minExpectedLayers ?? 1);
    if (curDev >= maxDev) {
      return { action: 'skip', removeSelection: true, reason: `最大開発度${maxDev}に到達しています` };
    }
    if (opts.targetLayers != null && opts.targetLayers > 0 && curDev >= opts.targetLayers) {
      return {
        action: 'skip',
        removeSelection: true,
        reason: `目標開発度${opts.targetLayers}に到達済みです`,
      };
    }
    const liveCost = computeDevelopApCost(curDev, cfg);
    const maxApprovedCost = opts.plannedStepCostAp ?? item.firstStepCostAp ?? item.costAp;
    if (liveCost > maxApprovedCost) {
      return { action: 'skip', reason: '状態変化により必要APが増加したためスキップしました' };
    }
    return { action: 'send', confirmWar: false, expectedCostAp: liveCost };
  }

  if (item.kind === 'reinforce') {
    if (live.factionId !== (item.supportOwner ?? opts.myFactionId)) {
      if (item.supportOwner) return { action: 'skip', reason: '領有者が変わりました。再見積もりしてください' };
      return { action: 'skip', reason: '自勢力のマスではなくなりました' };
    }
    const effectiveLayers = Math.max(live.layers, opts.minExpectedLayers ?? 0);
    if (effectiveLayers >= opts.maxLayers) {
      return { action: 'skip', removeSelection: true, reason: `最大${opts.maxLayers}層に到達しています` };
    }
    if (opts.targetLayers != null && opts.targetLayers > 0 && effectiveLayers >= opts.targetLayers) {
      return {
        action: 'skip',
        removeSelection: true,
        reason: `目標${opts.targetLayers}層に到達済みです`,
      };
    }
    const plannedStepCost = item.firstStepCostAp ?? item.costAp;
    if (cfg.reinforce_cost > plannedStepCost) {
      return { action: 'skip', reason: '状態変化により必要APが増加したためスキップしました' };
    }
    return { action: 'send', confirmWar: false, expectedCostAp: cfg.reinforce_cost };
  }

  // 計画時は空き地／敵地だったが既に自勢力化している場合は意図しない重ね塗りを防ぐ
  if (live.factionId === opts.myFactionId) {
    // 予定領有者が別勢力（同盟国）のマスを自勢力が先取りした場合は、旧計画の1層で完了扱いせず再見積もりを促す
    if (item.supportOwner !== undefined && item.supportOwner !== opts.myFactionId) {
      return {
        action: 'skip',
        removeSelection: false,
        reason: '領有者が変わりました。再見積もりしてください',
      };
    }
    if (opts.targetLayers != null && opts.targetLayers > 0 && live.layers < opts.targetLayers) {
      return {
        action: 'skip',
        removeSelection: false,
        reason: 'すでに自勢力の領土です（後続で重ね塗りします）',
      };
    }
    return { action: 'skip', removeSelection: true, reason: 'すでに自勢力の領土です' };
  }

  // 他勢力マスは自勢力マスとの8近傍隣接（または同一バッチ先行獲得マス・同一海域の沿岸同士）が必須
  if (
    live.factionId > 0 &&
    live.factionId !== opts.myFactionId &&
    !live.adjacent &&
    !opts.hasPendingBatchAdjacent &&
    !opts.hasOverseasCoastalAccess
  ) {
    return { action: 'skip', reason: ENEMY_REQUIRES_ADJACENCY_REASON };
  }

  // 領土0勢力の最初の空き地獲得は飛び地扱いにならないため、hasAnyTerritory === false のときはスキップしない
  const isInitialNeutralClaim = live.factionId === 0 && opts.hasAnyTerritory === false;
  if (!item.isEnclave && !live.adjacent && !opts.hasPendingBatchAdjacent && !isInitialNeutralClaim) {
    return { action: 'skip', reason: '先行マス変更により飛び地化するためスキップしました' };
  }

  // 再読待ちや再試行中に交戦関係が変わった場合も、別の開戦には切り替えない。
  if (item.requiresAutoJoin &&
      (live.factionId !== item.targetFactionId || !opts.warFactionIds.has(live.factionId))) {
    return { action: 'skip', reason: '防衛同盟の自動参戦を確認できません' };
  }
  let confirmWar = false;
  if (live.factionId > 0 && live.factionId !== opts.myFactionId) {
    const isWarNow = opts.warFactionIds.has(live.factionId);
    const protRem = !isWarNow ? (opts.protectedFactionTicks?.get(live.factionId) ?? 0) : 0;
    if (protRem > 0) {
      return { action: 'skip', reason: `設立後保護期間中（残り ${protRem} Tick）` };
    }
    const truceRem = !isWarNow ? (opts.truceFactionTicks?.get(live.factionId) ?? 0) : 0;
    if (truceRem > 0) {
      return { action: 'skip', reason: `停戦期間中（残り ${truceRem} Tick）` };
    }
    const isApproved = opts.approvedWarFactionIds.has(live.factionId);
    if (!isWarNow && !isApproved) {
      return { action: 'skip', reason: '未承認の非戦争勢力へ変化したためスキップしました' };
    }
    if (!isWarNow && isApproved) {
      confirmWar = true;
    }
  }

  const liveBaseCost =
    live.factionId === 0
      ? cfg.claim_cost
      : computeEnemyCaptureCost(
          Math.max(1, live.layers),
          cfg.claim_cost,
          live.isCore ? cfg.enemy_core_multiplier : cfg.enemy_normal_multiplier
        );
  const plannedBaseCost = item.baseCostAp ?? item.costAp;

  let liveCoreAddedAp = 0;
  if (cfg.core_distance_rate > 0) {
    if (live.nearestCoreDist !== undefined) {
      liveCoreAddedAp = computeCoreDistanceAddedAp(live.nearestCoreDist, cfg).addedAp;
    } else if (live.adjacentCore && cfg.core_distance_threshold >= 1) {
      liveCoreAddedAp = 0;
    } else if (item.coreDistance > 0) {
      liveCoreAddedAp = computeCoreDistanceAddedAp(item.coreDistance, cfg).addedAp;
    } else {
      liveCoreAddedAp = item.coreDistanceAddedAp;
    }
  }

  const rawExpectedCostAp = computeActionCost(
    liveBaseCost,
    liveCoreAddedAp
  );
  let expectedCostAp = rawExpectedCostAp;
  let liveDiscountPct = 0;
  if (
    live.factionId > 0 &&
    live.factionId !== opts.myFactionId &&
    opts.warFactionIds.has(live.factionId)
  ) {
    const liveEncPct =
      opts.isEncircled && !live.isCore
        ? computeEffectiveEncirclementDiscountPct(
            cfg.encirclement_attack_discount_pct,
            opts.encirclementElapsedTicks ?? 0,
            opts.encirclementCaptureTicks ?? DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS
          )
        : 0;
    if (liveEncPct > 0) {
      liveDiscountPct = liveEncPct;
      // 単独の丸めではなく、端数繰り越し込みで承認したこの手の金額を上限にする。
      expectedCostAp = item.firstStepCostAp ?? item.costAp;
    }
  }
  const plannedFirstCost = item.firstStepCostAp ?? item.costAp;
  const plannedRawFirstCost = item.costBeforeDiscount ?? plannedFirstCost;
  const reducedPlannedAttackBonus = (item.encirclementBonusPct ?? 0) > liveDiscountPct;
  if (
    liveBaseCost > plannedBaseCost ||
    rawExpectedCostAp > plannedRawFirstCost ||
    reducedPlannedAttackBonus ||
    (liveDiscountPct === 0 && expectedCostAp > plannedFirstCost)
  ) {
    return { action: 'skip', reason: '状態変化により必要APが増加したためスキップしました' };
  }

  return confirmWar
    ? { action: 'send', confirmWar: true, warTargetFactionId: live.factionId, expectedCostAp }
    : { action: 'send', confirmWar: false, expectedCostAp };
}

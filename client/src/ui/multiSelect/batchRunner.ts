import { computeWarScopeVersion } from '../../shared/diplomacy';
import { developmentSynced } from '../../renderer/mapDevelopment';
import {
  resolveSeaSupplySupport,
  resolveSupport,
} from '../../shared/diplomacy';
import {
  buildWarAdjacencyMap,
  EncirclementTicksMap,
  getCellEncirclementTicks,
} from '../../shared/encirclement';
import {
  iterateMultiSelectExecutionSteps,
  cellKey,
  computeBatchStepDelayMs,
  computeOverseasCoastalCoreDistance,
  computeRateLimitBackoffMs,
  DEFAULT_COST_CONFIG,
  evaluateLiveBatchStep,
  isApShortageErrorMessage,
  isUnsupportedBatchProtocolErrorMessage,
  isFatalBatchErrorMessage,
  isGlobalRecolorRateLimitMessage,
  isRateLimitErrorMessage,
  isStrictRecolorRateLimitMessage,
  mergePendingCoreDist,
  MultiSelectCell,
  MultiSelectPlan,
  MultiSelectPlannedItem,
  MultiSelectExecutionStep,
  shouldRetryPendingReflectSkip,
} from '../../shared/multiPaint';
import {
  ActionMode,
  CELL_BYTES,
  CostConfig,
  DEFAULT_MAX_DEVELOPMENT,
  MAX_LAYERS,
  WireActionMode,
} from '../../shared/protocol';
import { SharedBoardBuffers } from '../../shared/sab';
import { CHUNK_SIZE, LogicChunkIndex } from '../../workers/logicChunkIndex';
import { BatchActionOutcome } from '../appHelpers';
import { getGlContextBlockedMessage, GlContextStatus } from '../hooks/glContextGuard';
import type { MultiSelectProgressState } from '../MultiSelectControls';
import { type DistanceCache, readLiveCellFromBuffers, readLiveDistancesFromBuffers } from './liveBoardReader';
import {
  BatchEncirclementCacheState,
  checkLiveCellEncircledForBatch,
  checkLiveOverseasCoastalAccessForBatch,
  isSameBatchCostConfig,
  isSameBatchEncirclementCaptureTicks,
  LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS,
} from './liveEncirclement';
import {
  BatchWarActor,
  MultiSelectControllerStateSnapshot,
  PendingBatchWar,
  sameBatchWarActor,
  SentBatchActionQueueItem,
  UnknownOutcomeBatchCell,
} from './types';

export interface MultiSelectBatchRunnerContext {
  buffersRef: { current: SharedBoardBuffers | null };
  encirclementTicksMapRef?: { current: EncirclementTicksMap };
  netWorkerRef: { current: Worker | null };
  glContextStatusRef?: { current: GlContextStatus };
  glContextLossSeqRef?: { current: number };
  stateRef: { current: MultiSelectControllerStateSnapshot };
  wsConnectedRef: { current: boolean };
  boardSyncedRef?: { current: boolean };
  boardSyncConnSeqRef?: { current: number | null };
  wsGenRef: { current: number };
  wsConnIdRef?: { current: number | null };
  wsSessionIdentityRef?: { current: import('../hooks/gameWorkers/types').WsSessionIdentityState | null };
  sentActionQueueRef: { current: SentBatchActionQueueItem[] };
  nextActionIdRef: { current: number };
  nextBatchIdRef: { current: number };
  batchActionWaitersRef: { current: Map<number, (outcome: BatchActionOutcome) => void> };
  timelapseModeRef: { current: boolean };
  unmountedRef: { current: boolean };
  multiSelectActiveRef: { current: boolean };
  multiSelectRunningRef: { current: boolean };
  multiSelectCancelRef: { current: boolean };
  multiSelectCancelWakeRef: { current: ((reason?: string) => void) | null };
  multiSelectCurrentCellRef: { current: MultiSelectCell | null };
  multiSelectCellsRef?: { current: ReadonlyMap<number, MultiSelectCell> };
  multiSelectSelectionGenRef?: { current: number };
  unknownBatchCellsRef?: { current: Map<string, UnknownOutcomeBatchCell> };
  setMultiSelectRunning: (running: boolean) => void;
  setMultiSelectProgress: (progress: MultiSelectProgressState | null) => void;
  setPendingBatchWar: (pending: PendingBatchWar | null) => void;
  addToast: (
    text: string,
    kind?: 'info' | 'success' | 'error' | 'war',
    opts?: { title?: string; clickable?: boolean; sound?: boolean }
  ) => void;
  requestOverlayRedraw: () => void;
  refreshFactionsNow: () => void;
  removeMultiSelectCells: (cells: MultiSelectCell[]) => number;
  scheduleMultiSelectPlan: () => void;
  onEncirclementBatchEnded?: (batchId: number, wsGen: number, wsConnId?: number | null) => void;
}

/** キャンセルまたは切断シグナルで即時起床できるスリープ */
export function sleepCancelable(
  ms: number,
  cancelRef: { current: boolean },
  cancelWakeRef: { current: ((reason?: string) => void) | null },
  abortReasonRef?: { current: string | null }
): Promise<boolean> {
  if (ms <= 0) return Promise.resolve(!cancelRef.current && !abortReasonRef?.current);
  return new Promise<boolean>((resolve) => {
    let settled = false;
    const done = (ok: boolean) => {
      if (settled) return;
      settled = true;
      if (cancelWakeRef.current === onWake) {
        cancelWakeRef.current = null;
      }
      window.clearTimeout(timerId);
      resolve(ok);
    };
    const onWake = (reason?: string) => {
      if (reason && abortReasonRef && !abortReasonRef.current) {
        abortReasonRef.current = reason;
      }
      done(false);
    };
    const timerId = window.setTimeout(() => done(!cancelRef.current && !abortReasonRef?.current), ms);
    cancelWakeRef.current = onWake;
    if (cancelRef.current || abortReasonRef?.current) {
      done(false);
    }
  });
}

/** 一括実行用の単一アクション送信（タイムアウト時は FIFO 墓石を残す） */
export function sendBatchSingleAction(
  ctx: Pick<
    MultiSelectBatchRunnerContext,
    | 'netWorkerRef'
    | 'nextActionIdRef'
    | 'batchActionWaitersRef'
    | 'sentActionQueueRef'
    | 'wsGenRef'
    | 'boardSyncConnSeqRef'
  > &
    Partial<Pick<MultiSelectBatchRunnerContext, 'stateRef'>>,
  x: number,
  y: number,
  mode: WireActionMode,
  colorId: number,
  costAp: number,
  confirmWar: boolean,
  batchId?: number,
  warTargetFactionId?: number,
  batchMeta?: {
    selectionGen?: number;
    targetLayer?: number | null;
    expectedNextLayer?: number;
    maxLayers?: number;
  },
  warActorFactionId?: number,
  warMaxCostAp?: number,
  condition?: { targetLayers?: number | null; reinforceOnly?: boolean; reinforceFrom?: number; expectedOwner?: number },
  warScopeVersion?: bigint
): Promise<BatchActionOutcome> {
  return new Promise<BatchActionOutcome>((resolve) => {
    const actionId = ++ctx.nextActionIdRef.current;
    const batchActionId = actionId;
    let settled = false;
    const timerId = window.setTimeout(() => {
      if (settled) return;
      settled = true;
      ctx.batchActionWaitersRef.current.delete(batchActionId);
      // 遅延応答による後続アクションとの FIFO ズレを防ぐためキューには墓石として残す
      const qItem = ctx.sentActionQueueRef.current.find((item) => item.id === actionId);
      if (qItem) {
        qItem.timedOut = true;
        qItem.batchActionId = undefined;
      }
      resolve({ kind: 'timeout', message: 'サーバー応答がタイムアウトしました' });
    }, 10_000);

    ctx.batchActionWaitersRef.current.set(batchActionId, (outcome) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timerId);
      resolve(outcome);
    });

    const wsConnSeq = ctx.boardSyncConnSeqRef?.current ?? undefined;
    ctx.sentActionQueueRef.current.push({
      id: actionId,
      x,
      y,
      mode,
      colorId,
      costAp,
      costKnown: true,
      ...(warTargetFactionId && warTargetFactionId > 0 ? { warTargetFactionId, warActorFactionId, warScopeVersion, warDiplomacy: ctx.stateRef?.current.diplomacy } : {}),
      batchActionId,
      wasBatch: true,
      batchExpectedOwner: condition?.expectedOwner,
      batchActor: ctx.stateRef?.current.user ? {
        wsGen: ctx.wsGenRef.current,
        userId: ctx.stateRef.current.user?.id,
        logoutId: ctx.stateRef.current.user?.logout_id,
        factionId: warActorFactionId,
      } : undefined,
      ...(wsConnSeq !== undefined ? { wsConnSeq } : {}),
      ...(batchMeta?.selectionGen !== undefined ? { batchSelectionGen: batchMeta.selectionGen } : {}),
      ...(batchMeta && 'targetLayer' in batchMeta ? { batchTargetLayer: batchMeta.targetLayer } : {}),
      ...(batchMeta?.expectedNextLayer !== undefined
        ? { batchExpectedNextLayer: batchMeta.expectedNextLayer }
        : {}),
      ...(batchMeta?.maxLayers !== undefined ? { batchMaxLayers: batchMeta.maxLayers } : {}),
    });

    if (!ctx.netWorkerRef.current) {
      ctx.batchActionWaitersRef.current.delete(batchActionId);
      ctx.sentActionQueueRef.current = ctx.sentActionQueueRef.current.filter(
        (item) => item.id !== actionId
      );
      window.clearTimeout(timerId);
      resolve({ kind: 'send_failed', message: '通信処理が利用できません' });
      return;
    }

    ctx.netWorkerRef.current.postMessage({
      type: 'sendAction',
      ...(ctx.stateRef?.current?.multiSupport === false ? { disableAllianceSupport: true } : {}),
      actionId,
      x,
      y,
      mode,
      colorId,
      confirmWar,
      warTargetFactionId,
      warActorFactionId: confirmWar ? warActorFactionId : undefined,
      expectedFactionId: warActorFactionId,
      warMaxCostAp,
      ...(warScopeVersion !== undefined ? { warScopeVersion } : {}),
      ...(condition?.targetLayers && condition.targetLayers > 0
        ? { targetLayers: condition.targetLayers }
        : {}),
      ...(condition?.expectedOwner ? { expectedOwner: condition.expectedOwner } : {}),
      ...(condition?.reinforceFrom !== undefined ? { reinforceFrom: condition.reinforceFrom } : {}),
      ...(condition?.reinforceOnly ? { reinforceOnly: true } : {}),
      batchId,
      ...(ctx.stateRef?.current?.user
        ? {
            expectedUserId: ctx.stateRef.current.user.id,
            expectedLogoutId: ctx.stateRef.current.user.logout_id,
          }
        : {}),
      wsGen: ctx.wsGenRef.current,
      ...(wsConnSeq !== undefined ? { wsConnSeq } : {}),
    });
  });
}

// 取得後の強化は1層から。味方が先に補強しても計画時の開始層照合を外さない。
function needsBulkReinforce(step: MultiSelectExecutionStep): boolean {
  const start = step.item.kind === 'reinforce' ? (step.item.startLayers ?? 1) : 1;
  return step.kind === 'reinforce' && step.finalTargetLayer !== null && step.finalTargetLayer > start + 1;
}

/** 複数選択プランをレート制御・ライブ盤面再検証付きで順次実行する */
export async function executeMultiSelectBatch(
  ctx: MultiSelectBatchRunnerContext,
  plan: MultiSelectPlan,
  opts: {
    mode: ActionMode;
    colorId: number;
    approvedWarFactionIds: ReadonlySet<number>;
    expectedActor?: BatchWarActor;
    approvedWarScopes?: ReadonlyMap<number, import('../../shared/diplomacy').WarScope>;
  }
): Promise<void> {
  if (ctx.multiSelectRunningRef.current) return;
  // 同じ一括操作で成功応答を受けた宣戦だけを後続の確認範囲から引く。
  const committed = new Set<number>();
  const scopeVersion = (fid: number) => {
    const approved = opts.approvedWarScopes?.get(fid);
    return approved && computeWarScopeVersion(
      approved.immediate.filter(id => !committed.has(id)), approved.waiting
    );
  };
  const curInit = ctx.stateRef.current;
  if (!curInit.user || curInit.user.faction_id <= 0 || curInit.season.phase !== 'active') {
    ctx.addToast('現在の状態では一括実行できません', 'error');
    return;
  }
  if (opts.expectedActor && !sameBatchWarActor(opts.expectedActor, curInit.user)) {
    ctx.setPendingBatchWar(null);
    ctx.addToast('アカウントまたは所属勢力が変更されたため、一括実行を中止しました。再度確認してください', 'info');
    return;
  }
  if (!ctx.wsConnectedRef.current) {
    ctx.addToast('サーバーと接続されていません。再接続後に再度お試しください', 'error');
    return;
  }
  const ready = () => (!ctx.boardSyncedRef || ctx.boardSyncedRef.current) &&
    (opts.mode !== 2 || developmentSynced(ctx.buffersRef.current?.devCells, ctx.wsGenRef.current, ctx.boardSyncConnSeqRef?.current));
  if (!ready()) {
    ctx.addToast('盤面を同期中です。同期完了後に再度お試しください', 'info');
    return;
  }
  if (ctx.glContextStatusRef && ctx.glContextStatusRef.current !== 'ok') {
    ctx.addToast('マップの描画復旧待ちのため操作できません', 'info');
    return;
  }

  const currentSelected = ctx.multiSelectCellsRef?.current;
  const items = plan.executable.filter((item) => {
    if (item.needsWarConfirm && !opts.approvedWarFactionIds.has(item.targetFactionId)) {
      return false;
    }
    if (currentSelected && !currentSelected.has(cellKey(item.x, item.y, curInit.boardWidth))) {
      return false;
    }
    return true;
  });
  if (items.length === 0) {
    ctx.addToast('実行対象のマスがありません', 'info');
    return;
  }

  const requiredAp = items.reduce((sum, it) => sum + it.costAp, 0);
  if ((opts.mode === 0 || opts.mode === 2) && requiredAp > curInit.user.ap) {
    ctx.addToast(
      `APが不足しているため実行できません（必要: ${requiredAp} AP / 保有: ${curInit.user.ap} AP）`,
      'error'
    );
    return;
  }

  const effectiveTargetLayers =
    opts.mode === 0 || opts.mode === 2 ? (plan.targetLayers ?? null) : null;
  const initialCosts = curInit.season.cost_config;
  const steps = () => iterateMultiSelectExecutionSteps(
    items,
    effectiveTargetLayers,
    initialCosts
  );
  // 最新単価で展開した追加層が、確認済みのマス別・全体の上限を超えたら初回送信前に止める。
  let stepCount = items.length;
  if (opts.mode === 2 && effectiveTargetLayers != null && effectiveTargetLayers > 0) {
    const target = Math.max(1, Math.trunc(effectiveTargetLayers));
    stepCount = items.reduce((sum, item) => sum + Math.max(0, target - (item.startLayers ?? 0)), 0);
  } else if (opts.mode === 0) {
    stepCount = 0;
    let requiresBulk = false;
    const costs = new Map<number, number>();
    let total = 0;
    for (const step of steps()) {
      requiresBulk ||= needsBulkReinforce(step);
      stepCount++;
      total += step.stepCostAp;
      const cost = (costs.get(step.key) ?? 0) + step.stepCostAp;
      if (cost > step.item.costAp || total > plan.totalCostAp) {
        ctx.addToast('費用が増加しました。新しい見積もりを確認してください', 'info');
        ctx.scheduleMultiSelectPlan();
        return;
      }
      costs.set(step.key, cost);
    }
    // 占領を先に確定させない。再接続前の対応情報は引き継がない。
    if (requiresBulk) {
      const session = ctx.wsSessionIdentityRef?.current;
      if (!session?.bulkReinforce || session.wsGen !== ctx.wsGenRef.current ||
          session.wsConnSeq == null || session.wsConnSeq !== ctx.boardSyncConnSeqRef?.current) {
        ctx.addToast('この接続では一括重ね塗りの対応を確認できません。ページを再読み込みし、対応版をご利用ください', 'error');
        return;
      }
    }
  }
  if (stepCount === 0) {
    ctx.addToast('実行対象のマスがありません', 'info');
    return;
  }

  const startWsGen = ctx.wsGenRef.current;
  const startWsConnId = ctx.wsConnIdRef?.current ?? null;
  const startUserId = curInit.user.id;
  const startLogoutId = curInit.user.logout_id;
  const startWsConnSeq = ctx.boardSyncConnSeqRef?.current ?? null;
  const batchId = opts.mode === 0 ? ++ctx.nextBatchIdRef.current : undefined;
  const startFactionId = curInit.user.faction_id;
  const startCostConfig = curInit.season.cost_config;
  const startEncirclementCaptureTicks =
    curInit.season.game_rules?.encirclement_capture_ticks;
  const maxLayersLimit = curInit.season.game_rules?.max_layers ?? MAX_LAYERS;
  const batchOwnedKeys = new Set<number>();
  const pendingReflectKeys = new Set<number>();
  const pendingSupportOwners = new Map<number, number>();
  const pendingCount = () => pendingReflectKeys.size + pendingSupportOwners.size;
  const pendingReflectCoresBySource = new Map<number, Array<{ x: number; y: number }>>();
  const batchExpectedLayerByKey = new Map<number, number>();
  const abortedCellKeys = new Set<number>();
  const completedCellKeys = new Set<number>();
  const distanceCache: DistanceCache = { index: new LogicChunkIndex(CHUNK_SIZE) };
  const sharedSnapshot = { boardWidth: 0, boardHeight: 0, seq: -1 };
  distanceCache.sharedSnapshot = sharedSnapshot;
  const batchEncState: BatchEncirclementCacheState = {
    distanceCache,
    sharedSnapshot,
    scratchCopy: undefined,
    cache: undefined,
    cacheSeq: -1,
    minRefreshIntervalMs: LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS,
  };

  ctx.multiSelectCancelRef.current = false;
  ctx.multiSelectRunningRef.current = true;
  ctx.setMultiSelectRunning(true);
  ctx.setPendingBatchWar(null);

  let completed = 0;
  const checkRunPreconditions = (stepColorId?: number | null): string | null => {
    if (
      !ctx.wsConnectedRef.current ||
      ctx.wsGenRef.current !== startWsGen ||
      (startWsConnSeq !== null && ctx.boardSyncConnSeqRef?.current !== startWsConnSeq)
    ) {
      return '通信が切断されたため一括実行を中断しました';
    }
    if (!ready()) {
      return '盤面を再同期中のため一括実行を中断しました';
    }
    if (ctx.glContextStatusRef && ctx.glContextStatusRef.current !== 'ok') {
      return 'マップの描画が中断されたため一括実行を中断しました';
    }
    const curState = ctx.stateRef.current;
    if (
      !curState.user ||
      curState.user.id !== startUserId ||
      (startLogoutId !== undefined && curState.user.logout_id !== startLogoutId) ||
      curState.user.faction_id !== startFactionId ||
      curState.season.phase !== 'active'
    ) {
      return 'フェーズまたは所属勢力が変化したため一括実行を中断しました';
    }
    if (opts.mode === 1 && !curState.user.permissions.can_recolor) {
      return '所属勢力でマス色変更権限が失われたため一括色変更を中断しました';
    }
    if (
      opts.mode === 0 &&
      stepColorId !== undefined &&
      stepColorId !== null &&
      !curState.user.permissions.can_recolor
    ) {
      return '所属勢力でマス色変更権限が失われたため一括塗りを中断しました';
    }
    if (
      opts.mode === 0 &&
      (!isSameBatchCostConfig(curState.season.cost_config, startCostConfig) ||
        !isSameBatchEncirclementCaptureTicks(
          curState.season.game_rules?.encirclement_capture_ticks,
          startEncirclementCaptureTicks
        ))
    ) {
      return 'コストまたは包囲ルール設定が変更されたため一括実行を中断しました';
    }
    return null;
  };
  const isRunInactive = (): boolean =>
    ctx.multiSelectCancelRef.current ||
    ctx.unmountedRef.current ||
    !ctx.multiSelectActiveRef.current ||
    ctx.timelapseModeRef.current;

  let succeeded = 0;
  let skipped = 0;
  let reestimateMessage: string | undefined;
  let failed = 0;
  let unknownOutcomeCount = 0;
  let sentStepCount = 0;
  let inStrictRecolorMode = false;
  let inGlobalRecolorSlowdown = false;
  let globalSlowdownSuccessStreak = 0;
  let abortedMessage: string | null = null;
  let abortedUnsupportedProtocol = false;
  const startGlLossSeq = ctx.glContextLossSeqRef?.current ?? 0;
  const getGlAbortReason = (): string | null => {
    const blockedMsg = getGlContextBlockedMessage(ctx.glContextStatusRef?.current);
    if (blockedMsg) return 'マップの描画が中断されたため一括実行を中断しました';
    if (ctx.glContextLossSeqRef && ctx.glContextLossSeqRef.current !== startGlLossSeq) {
      return 'マップの描画が一時的に中断されたため一括操作を停止しました';
    }
    return null;
  };

  ctx.setMultiSelectProgress({
    total: stepCount,
    completed: 0,
    succeeded: 0,
    skipped: 0,
    failed: 0,
    currentCell: null,
    canceling: false,
  });

  const sleepAbortReasonRef: { current: string | null } = { current: null };
  const sleep = (ms: number) =>
    sleepCancelable(ms, ctx.multiSelectCancelRef, ctx.multiSelectCancelWakeRef, sleepAbortReasonRef);
  const captureWakeAbortReason = () => {
    if (sleepAbortReasonRef.current) {
      abortedMessage = sleepAbortReasonRef.current;
    } else if (!ctx.wsConnectedRef.current || ctx.wsGenRef.current !== startWsGen) {
      abortedMessage = '通信が切断されたため一括実行を中断しました';
    }
  };

  try {
    const waitedForAutoJoin = new Set<number>();
    let pendingRetries = 0;
    // 再試行時は同じ手を保持し、次の層は必要になってから生成する。
    const iterator = steps();
    let current: ReturnType<typeof iterator.next> | undefined;
    stepsLoop: for (let i = 0; i < stepCount; i++) {
      // 既達・除外が連続すると通信待ちがないため、取消イベントを処理できるようにする。
      if (i > 0 && i % 256 === 0 && !pendingRetries && !(await sleep(1))) {
        captureWakeAbortReason();
        break;
      }
      if (!pendingRetries || !current) current = iterator.next();
      const retryCount = pendingRetries;
      pendingRetries = 0;
      if (current.done) break;
      const step = current.value;
      if (isRunInactive()) {
        break;
      }
      if (completedCellKeys.has(step.key)) {
        completed += 1;
        continue;
      }
      if (abortedCellKeys.has(step.key)) {
        skipped += 1;
        completed += 1;
        continue;
      }
      // 開戦操作の応答後も外交更新が遅れる場合がある。参戦未確認のまま開戦要求に切り替えない。
      const defender = step.item.targetFactionId;
      if (step.isFirstStepForCell && step.item.requiresAutoJoin && !ctx.stateRef.current.myWarSet.has(defender)) {
        if (!waitedForAutoJoin.has(defender)) {
          waitedForAutoJoin.add(defender);
          for (let retry = 0; retry < 10 && !ctx.stateRef.current.myWarSet.has(defender); retry++) {
            if (!(await sleep(50)) || isRunInactive()) {
              captureWakeAbortReason();
              break stepsLoop;
            }
          }
        }
        if (!ctx.stateRef.current.myWarSet.has(defender)) {
          abortedCellKeys.add(step.key);
          skipped += 1;
          completed += 1;
          continue;
        }
      }
      const preErr = checkRunPreconditions(step.colorId);
      if (preErr) {
        abortedMessage = preErr;
        break;
      }
      const glAbortBeforeEval = getGlAbortReason();
      if (glAbortBeforeEval) {
        abortedMessage = glAbortBeforeEval;
        break;
      }
      const latest = ctx.stateRef.current;

      ctx.multiSelectCurrentCellRef.current = { x: step.x, y: step.y };
      ctx.setMultiSelectProgress({
        total: stepCount,
        completed,
        succeeded,
        skipped,
        failed,
        currentCell: { x: step.x, y: step.y },
        canceling: ctx.multiSelectCancelRef.current,
      });
      ctx.requestOverlayRedraw();

      // 送信直前にローカル盤面・距離を再確認し、第三者操作による意図しない開戦・飛び地化・中核距離増加を防ぐ
      const curBoardW =
        ctx.buffersRef.current?.boardWidth ?? latest.boardWidth;
      const curBoardH =
        ctx.buffersRef.current?.boardHeight ?? latest.boardHeight;
      const effCfg: CostConfig = {
        ...DEFAULT_COST_CONFIG,
        ...(latest.season.cost_config ?? {}),
      };
      const stepItem: MultiSelectPlannedItem = {
        ...step.item,
        kind: step.kind,
        costAp: step.stepCostAp,
        firstStepCostAp: step.stepCostAp,
        baseCostAp: step.stepBaseCostAp,
      };
      let lastEffectiveLayers = 0;
      const evaluateStepOnce = () => {
        const prevPendingReflectSize = pendingCount();
        const support = resolveSupport(ctx.stateRef.current.diplomacy, startFactionId, ctx.stateRef.current.multiSupport);
        const liveCell = readLiveCellFromBuffers(
          ctx.buffersRef.current,
          step.x,
          step.y,
          startFactionId,
          batchOwnedKeys,
          pendingReflectKeys,
          pendingReflectCoresBySource,
          batchExpectedLayerByKey,
          support,
          pendingSupportOwners
        );
        if (!liveCell) return null;
        const allies = support?.allies[liveCell.factionId];
        // 自国・同盟国の取得反映後は、250ms 以内でも包囲・海路・中核距離を最新盤面で調べる。
        if (pendingCount() < prevPendingReflectSize) {
          batchEncState.capturedAtMs = undefined;
          distanceCache.capturedAt = undefined;
          sharedSnapshot.seq = -1;
        }
        const minExpectedLayers = batchExpectedLayerByKey.get(step.key);
        const liveDevBuf = opts.mode === 2 ? ctx.buffersRef.current?.devCells : undefined;
        const liveDevVal =
          liveDevBuf && step.y * curBoardW + step.x < liveDevBuf.length
            ? liveDevBuf[step.y * curBoardW + step.x]
            : 0;
        lastEffectiveLayers =
          opts.mode === 2
            ? Math.max(liveDevVal, minExpectedLayers ?? 0)
            : Math.max(liveCell.layers, minExpectedLayers ?? 0);
        let liveHasOverseasCoastalAccess = false;
        let liveOverseasSeaDist = 0;
        let liveOverseasPorts: Array<{ x: number; y: number }> = [];
        if (
          opts.mode === 0 &&
          liveCell.factionId > 0 &&
          liveCell.factionId !== startFactionId &&
          step.kind !== 'reinforce' &&
          !liveCell.adjacent &&
          !liveCell.hasPendingBatchAdjacent
        ) {
          const bufs = ctx.buffersRef.current;
          const expectedBytes = curBoardW * curBoardH * CELL_BYTES;
          if (bufs && curBoardW > 0 && curBoardH > 0 && bufs.rawCells.length >= expectedBytes) {
            const pendingCoreKeys = new Set<number>();
            for (const coords of pendingReflectCoresBySource.values()) {
              for (const c of coords) {
                pendingCoreKeys.add(c.y * curBoardW + c.x);
              }
            }
            const seaRes = checkLiveOverseasCoastalAccessForBatch(
              bufs,
              curBoardW,
              step.x,
              step.y,
              startFactionId,
              batchEncState,
              pendingReflectKeys,
              curBoardH,
              allies,
              pendingCoreKeys
            );
            if (!seaRes.ok) {
              return null;
            }
            liveHasOverseasCoastalAccess = seaRes.accessible;
            if (seaRes.accessible) {
              liveOverseasSeaDist = seaRes.seaDist;
              liveOverseasPorts = seaRes.ports;
            }
          }
        }
        let nearestCoreDist: number | undefined;
        if (opts.mode === 0 && step.kind !== 'reinforce' && effCfg.core_distance_rate > 0) {
          const pendingCoreCoords: Array<{ x: number; y: number }> = [];
          for (const coords of pendingReflectCoresBySource.values()) {
            for (const c of coords) {
              pendingCoreCoords.push(c);
            }
          }
          if (liveHasOverseasCoastalAccess && liveOverseasPorts.length > 0) {
            const portCutoff =
              liveOverseasSeaDist <= effCfg.core_distance_threshold
                ? effCfg.core_distance_threshold - liveOverseasSeaDist
                : 0;
            let failedRead = false;
            const totalDist = computeOverseasCoastalCoreDistance(
              liveOverseasSeaDist,
              liveOverseasPorts,
              (px, py) => {
                if (failedRead) return -1;
                const pendingPortDist =
                  pendingCoreCoords.length > 0
                    ? mergePendingCoreDist(undefined, px, py, pendingCoreCoords)
                    : undefined;
                if (
                  pendingPortDist !== undefined &&
                  pendingPortDist >= 0 &&
                  pendingPortDist <= portCutoff
                ) {
                  return pendingPortDist;
                }
                const distRes = readLiveDistancesFromBuffers(
                  ctx.buffersRef.current,
                  px,
                  py,
                  startFactionId,
                  {
                    needCoreDist: true, allies,
                    coreThreshold: portCutoff,
                    cache: distanceCache,
                    minRefreshIntervalMs: LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS,
                  }
                );
                if (!distRes.ok) {
                  failedRead = true;
                  return -1;
                }
                return (
                  mergePendingCoreDist(distRes.nearestCoreDist, px, py, pendingCoreCoords) ?? -1
                );
              },
              portCutoff
            );
            if (failedRead) return null;
            nearestCoreDist = totalDist;
          } else {
            const pendingDist =
              pendingCoreCoords.length > 0
                ? mergePendingCoreDist(undefined, step.x, step.y, pendingCoreCoords)
                : undefined;
            if (
              pendingDist !== undefined &&
              pendingDist >= 0 &&
              pendingDist <= effCfg.core_distance_threshold
            ) {
              nearestCoreDist = pendingDist;
            } else if (!(effCfg.core_distance_threshold >= 1 && liveCell.adjacentCore)) {
              const distRes = readLiveDistancesFromBuffers(
                ctx.buffersRef.current,
                step.x,
                step.y,
                startFactionId,
                {
                  needCoreDist: true, allies,
                  coreThreshold: effCfg.core_distance_threshold,
                  cache: distanceCache,
                  minRefreshIntervalMs: LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS,
                }
              );
              if (!distRes.ok) return null;
              nearestCoreDist = mergePendingCoreDist(
                distRes.nearestCoreDist,
                step.x,
                step.y,
                pendingCoreCoords
              );
            }
          }
        }
        const truceMap = new Map<number, number>();
        for (const t of ctx.stateRef.current.diplomacy.truces ?? []) {
          if (t.remaining_ticks <= 0) continue;
          if (t.faction_a === startFactionId) truceMap.set(t.faction_b, t.remaining_ticks);
          else if (t.faction_b === startFactionId) truceMap.set(t.faction_a, t.remaining_ticks);
        }
        const protectedMap = new Map<number, number>();
        for (const f of ctx.stateRef.current.factions) {
          if ((f.protection_remaining_ticks ?? 0) > 0 && f.id !== startFactionId) {
            protectedMap.set(f.id, f.protection_remaining_ticks ?? 0);
          }
        }
        let liveIsEncircled = false;
        const encDiscountPct =
          effCfg.encirclement_attack_discount_pct;
        if (
          opts.mode === 0 &&
          liveCell.factionId > 0 &&
          liveCell.factionId !== startFactionId &&
          !liveCell.isCore &&
          ctx.stateRef.current.myWarSet.has(liveCell.factionId) &&
          encDiscountPct > 0
        ) {
          const bufs = ctx.buffersRef.current;
          const expectedBytes = curBoardW * curBoardH * CELL_BYTES;
          if (bufs && curBoardW > 0 && curBoardH > 0 && bufs.rawCells.length >= expectedBytes) {
            const warAdj = buildWarAdjacencyMap(
              ctx.stateRef.current.diplomacy.wars.map(
                (w) => [w.faction_a, w.faction_b] as [number, number]
              )
            );
            const virtualOwned =
              pendingReflectKeys.size > 0
                ? { keys: pendingReflectKeys, factionId: startFactionId }
                : undefined;
            const encRes = checkLiveCellEncircledForBatch(
              bufs,
              curBoardW,
              step.x,
              step.y,
              warAdj,
              batchEncState,
              virtualOwned,
              curBoardH,
              resolveSeaSupplySupport(ctx.stateRef.current.diplomacy)
            );
            if (!encRes.ok) {
              return null;
            }
            liveIsEncircled = encRes.encircled;
          }
        }
        const encirclementElapsedTicks = liveIsEncircled
          ? getCellEncirclementTicks(
              ctx.encirclementTicksMapRef?.current,
              step.y * curBoardW + step.x,
              liveCell.factionId
            )
          : 0;
        const encirclementCaptureTicks =
          ctx.stateRef.current.season.game_rules?.encirclement_capture_ticks;
        const myFaction = ctx.stateRef.current.factions.find((f) => f.id === startFactionId);
        const hasAnyTerritory =
          liveCell.adjacent ||
          pendingReflectKeys.size > 0 ||
          (myFaction?.territory_count ?? 0) > 0;
        const liveDevCells = ctx.buffersRef.current?.devCells;
        const liveDev =
          liveDevCells && step.y * curBoardW + step.x < liveDevCells.length
            ? liveDevCells[step.y * curBoardW + step.x]
            : 0;
        const maxDevelopment =
          ctx.stateRef.current.season.game_rules?.max_development ?? DEFAULT_MAX_DEVELOPMENT;
        return evaluateLiveBatchStep(
          stepItem,
          { ...liveCell, nearestCoreDist },
          {
            mode: opts.mode,
            recolorTargetColorId: opts.colorId,
            myFactionId: startFactionId,
            maxLayers: maxLayersLimit,
            maxDevelopment,
            liveDev,
            targetLayers: step.finalTargetLayer,
            plannedStepCostAp: step.stepCostAp,
            minExpectedLayers,
            costConfig: effCfg,
            warFactionIds: ctx.stateRef.current.myWarSet,
            truceFactionTicks: truceMap,
            protectedFactionTicks: protectedMap,
            approvedWarFactionIds: opts.approvedWarFactionIds,
            hasPendingBatchAdjacent: liveCell.hasPendingBatchAdjacent,
            hasAnyTerritory,
            hasOverseasCoastalAccess: liveHasOverseasCoastalAccess,
            isEncircled: liveIsEncircled,
            encirclementElapsedTicks,
            encirclementCaptureTicks,
          }
        );
      };

      let decision = evaluateStepOnce();
      let abortedDuringReadRetry = false;
      if (!decision) {
        for (let readTry = 0; readTry < 3; readTry++) {
          const okWait = await sleep(30);
          if (!okWait) {
            captureWakeAbortReason();
            abortedDuringReadRetry = true;
            break;
          }
          if (isRunInactive()) {
            abortedDuringReadRetry = true;
            break;
          }
          const retryErr = checkRunPreconditions(step.colorId);
          if (retryErr) {
            abortedMessage = retryErr;
            abortedDuringReadRetry = true;
            break;
          }
          decision = evaluateStepOnce();
          if (decision) break;
        }
      }
      // 先行成功マスの差分フレーム未到着による偽陽性スキップを防ぐため短時間待機して再評価
      if (
        !abortedDuringReadRetry &&
        decision?.action === 'skip' &&
        shouldRetryPendingReflectSkip(decision.reason) &&
        pendingCount() > 0
      ) {
        for (let reflectTry = 0; reflectTry < 3; reflectTry++) {
          const okWait = await sleep(30);
          if (!okWait) {
            captureWakeAbortReason();
            abortedDuringReadRetry = true;
            break;
          }
          if (isRunInactive()) {
            abortedDuringReadRetry = true;
            break;
          }
          const retryErr = checkRunPreconditions(step.colorId);
          if (retryErr) {
            abortedMessage = retryErr;
            abortedDuringReadRetry = true;
            break;
          }
          const retried = evaluateStepOnce();
          if (retried) {
            decision = retried;
            if (retried.action === 'send' || pendingCount() === 0) break;
          }
        }
      }
      if (abortedDuringReadRetry) {
        break;
      }
      if (!decision) {
        // SeqLock 競合が解消せず状態確認できない場合は誤開戦等を防ぐため安全スキップする
        abortedCellKeys.add(step.key);
        skipped += 1;
        completed += 1;
        continue;
      }
      if (decision.action === 'skip') {
        if (decision.removeSelection) {
          ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
          completedCellKeys.add(step.key);
        } else if (decision.reason.includes('領有者が変わりました')) {
          abortedCellKeys.add(step.key);
          abortedMessage = decision.reason;
          skipped += 1;
          completed += 1;
          break;
        } else if (
          step.kind !== 'reinforce' &&
          decision.reason === 'すでに自勢力の領土です（後続で重ね塗りします）'
        ) {
          batchOwnedKeys.add(step.key);
        } else {
          abortedCellKeys.add(step.key);
        }
        skipped += 1;
        completed += 1;
        continue;
      }
      const expectedCostAp = decision.expectedCostAp;

      let doneThisCell = false;
      let canceledDuringWait = false;
      let attemptStart = performance.now();

      while (!doneThisCell) {
        const glAbortBeforeSend = getGlAbortReason();
        if (glAbortBeforeSend) {
          abortedMessage = glAbortBeforeSend;
          doneThisCell = true;
          break;
        }
        if (isRunInactive()) {
          canceledDuringWait = true;
          break;
        }
        const preSendErr = checkRunPreconditions(step.colorId);
        if (preSendErr) {
          abortedMessage = preSendErr;
          break;
        }
        attemptStart = performance.now();
        sentStepCount += 1;
        // 指定色（ID 0 を含む）のある手は権限喪失時に通常塗りへ変えず、上の前提検査で停止する
        const wireMode: WireActionMode =
          opts.mode === 2 ? 3 : opts.mode === 1 ? 1 : step.colorId !== null ? 2 : 0;
        const wireColorId = opts.mode === 1 ? opts.colorId : opts.mode === 2 ? 0 : (step.colorId ?? 0);
        const nextExpectedLayer =
          opts.mode === 0
            ? step.kind === 'reinforce'
              ? step.finalTargetLayer ?? Math.min(maxLayersLimit, lastEffectiveLayers + 1)
              : 1
            : opts.mode === 2
              ? lastEffectiveLayers + 1
              : undefined;
        const reinforceOnly = opts.mode === 0 && step.kind === 'reinforce';
        const conditionTargetLayers =
          opts.mode === 0
            ? (step.finalTargetLayer ?? (reinforceOnly ? (nextExpectedLayer ?? 1) : 1))
            : opts.mode === 2
              ? (step.finalTargetLayer ?? nextExpectedLayer ?? 1)
              : undefined;
        const sentActionId = ctx.nextActionIdRef.current + 1;
        const stepSelectionGen = ctx.multiSelectSelectionGenRef?.current;
        const outcome = await sendBatchSingleAction(
          ctx,
          step.x,
          step.y,
          wireMode,
          wireColorId,
          expectedCostAp,
          decision.confirmWar,
          batchId,
          decision.confirmWar ? decision.warTargetFactionId : undefined,
          {
            selectionGen: stepSelectionGen,
            targetLayer: opts.mode === 1 ? null : step.finalTargetLayer,
            expectedNextLayer: nextExpectedLayer,
            maxLayers: opts.mode === 2
              ? (ctx.stateRef.current.season.game_rules?.max_development ?? 100)
              : maxLayersLimit,
          },
          startFactionId,
          expectedCostAp,
          opts.mode === 0
            ? {
                targetLayers: conditionTargetLayers,
                reinforceOnly,
                expectedOwner: step.item.supportOwner ?? startFactionId,
                ...(needsBulkReinforce(step)
                  ? { reinforceFrom: lastEffectiveLayers } : {}),
              }
            : opts.mode === 2
              ? { targetLayers: conditionTargetLayers, reinforceOnly: false }
              : undefined,
          decision.confirmWar && decision.warTargetFactionId !== undefined
            ? scopeVersion(decision.warTargetFactionId)
            : undefined
        );

        if (outcome.kind === 'ok') {
          if (decision.confirmWar && decision.warTargetFactionId !== undefined) {
            const scope = opts.approvedWarScopes?.get(decision.warTargetFactionId);
            for (const id of scope?.immediate ?? []) committed.add(id);
          }
          succeeded += 1;
          if (opts.mode === 0) {
            const okKey = cellKey(step.x, step.y, curBoardW);
            const expectedOwner = step.item.supportOwner ?? startFactionId;
            const hasConfirmedCell =
              typeof outcome.appliedOwner === 'number' &&
              Number.isFinite(outcome.appliedOwner) &&
              typeof outcome.appliedLayers === 'number' &&
              Number.isFinite(outcome.appliedLayers);
            const hasBoardVersion =
              typeof outcome.boardVersion === 'number' && Number.isFinite(outcome.boardVersion);
            const appliedLayer = hasConfirmedCell
              ? outcome.appliedLayers!
              : (nextExpectedLayer ?? 1);
            const ownerMatches = hasConfirmedCell
              ? outcome.appliedOwner === expectedOwner
              : true;
            const effTarget =
              step.finalTargetLayer !== null
                ? Math.min(step.finalTargetLayer, maxLayersLimit)
                : null;
            if (ownerMatches && step.item.supportOwner) {
              pendingSupportOwners.set(okKey, step.item.supportOwner);
              batchExpectedLayerByKey.set(okKey, appliedLayer);
            } else if (ownerMatches) {
              batchOwnedKeys.add(okKey);
              pendingReflectKeys.add(okKey);
              batchExpectedLayerByKey.set(okKey, appliedLayer);
            }
            if (
              step.isFirstStepForCell &&
              step.item.expectedNewCoreCoords &&
              step.item.expectedNewCoreCoords.length > 0
            ) {
              pendingReflectCoresBySource.set(okKey, step.item.expectedNewCoreCoords);
            }
            if (hasConfirmedCell) {
              // 確定時の領有者・層数で目標到達を別々に判定し、未達や領有者不一致なら選択を保持する
              if (ownerMatches && (effTarget === null || outcome.appliedLayers! >= effTarget)) {
                ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
                completedCellKeys.add(okKey);
              }
            } else if (effTarget === null) {
              ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
              completedCellKeys.add(okKey);
            } else if (ctx.unknownBatchCellsRef) {
              // 旧サーバー応答で確定層数が欠落する場合は送信時予測だけで解除せず確定待ちにする
              const coordKey = `${step.x},${step.y}`;
              ctx.unknownBatchCellsRef.current.set(coordKey, {
                recheck: 'success',
                ...(hasBoardVersion
                  ? {
                      successBoardVersion: outcome.boardVersion,
                      successWsConnSeq: ctx.boardSyncConnSeqRef?.current ?? undefined,
                    }
                  : {}),
                actionId: sentActionId,
                wsGen: ctx.wsGenRef.current,
                userId: ctx.stateRef.current.user?.id,
                logoutId: ctx.stateRef.current.user?.logout_id,
                factionId: startFactionId,
                expectedOwner,
                x: step.x,
                y: step.y,
                colorId: step.colorId,
                selectionGen: stepSelectionGen,
                targetLayer: step.finalTargetLayer,
                expectedNextLayer: nextExpectedLayer,
                maxLayers: maxLayersLimit,
              });
            }
          } else if (opts.mode === 2) {
            const okKey = cellKey(step.x, step.y, curBoardW);
            const hasConfirmedDev =
              typeof outcome.appliedLayers === 'number' && Number.isFinite(outcome.appliedLayers);
            const hasConfirmedOwner =
              typeof outcome.appliedOwner === 'number' && Number.isFinite(outcome.appliedOwner);
            const hasBoardVersion =
              typeof outcome.boardVersion === 'number' && Number.isFinite(outcome.boardVersion);
            const appliedDev = hasConfirmedDev
              ? outcome.appliedLayers!
              : (nextExpectedLayer ?? 1);
            const ownerMatches = hasConfirmedOwner
              ? outcome.appliedOwner === startFactionId
              : true;
            if (ownerMatches) {
              batchExpectedLayerByKey.set(okKey, appliedDev);
            }
            const maxDevLim =
              ctx.stateRef.current.season.game_rules?.max_development ?? 100;
            const effTarget =
              step.finalTargetLayer !== null
                ? Math.min(step.finalTargetLayer, maxDevLim)
                : null;
            if (hasConfirmedDev) {
              if (ownerMatches && (effTarget === null || outcome.appliedLayers! >= effTarget)) {
                ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
                completedCellKeys.add(okKey);
              }
            } else if (effTarget === null) {
              ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
              completedCellKeys.add(okKey);
            } else if (ctx.unknownBatchCellsRef) {
              const coordKey = `${step.x},${step.y}`;
              ctx.unknownBatchCellsRef.current.set(coordKey, {
                recheck: 'success',
                ...(hasBoardVersion
                  ? {
                      successBoardVersion: outcome.boardVersion,
                      successWsConnSeq: ctx.boardSyncConnSeqRef?.current ?? undefined,
                    }
                  : {}),
                actionId: sentActionId,
                wsGen: ctx.wsGenRef.current,
                userId: ctx.stateRef.current.user?.id,
                logoutId: ctx.stateRef.current.user?.logout_id,
                factionId: startFactionId,
                expectedOwner: startFactionId,
                x: step.x,
                y: step.y,
                colorId: step.colorId,
                selectionGen: stepSelectionGen,
                targetLayer: step.finalTargetLayer,
                expectedNextLayer: nextExpectedLayer,
                maxLayers: maxDevLim,
                isDevelop: true,
              });
            }
          } else {
            ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
            completedCellKeys.add(step.key);
          }
          if (inGlobalRecolorSlowdown) {
            if (retryCount === 0) {
              globalSlowdownSuccessStreak += 1;
              if (globalSlowdownSuccessStreak >= 3) {
                inGlobalRecolorSlowdown = false;
                globalSlowdownSuccessStreak = 0;
              }
            } else {
              globalSlowdownSuccessStreak = 0;
            }
          }
          doneThisCell = true;
        } else if (outcome.kind === 'war_confirm') {
          // サーバー側判定で未承認の開戦確認が返った場合は安全スキップ
          abortedCellKeys.add(step.key);
          skipped += 1;
          doneThisCell = true;
        } else if (outcome.kind === 'error') {
          if (isRateLimitErrorMessage(outcome.message)) {
            const isStrict =
              opts.mode === 1 && isStrictRecolorRateLimitMessage(outcome.message);
            const isGlobal =
              opts.mode === 1 && isGlobalRecolorRateLimitMessage(outcome.message);
            if (isStrict) {
              inStrictRecolorMode = true;
            } else if (isGlobal) {
              inGlobalRecolorSlowdown = true;
              globalSlowdownSuccessStreak = 0;
            }
            if (retryCount < 2) {
              const glAbortBeforeRetry = getGlAbortReason();
              if (glAbortBeforeRetry) {
                abortedMessage = glAbortBeforeRetry;
                doneThisCell = true;
                continue;
              }
              const backoff = computeRateLimitBackoffMs(opts.mode, retryCount + 1, {
                strictRecolor: inStrictRecolorMode,
                globalCongested: isGlobal || inGlobalRecolorSlowdown,
              });
              const okWait = await sleep(backoff);
              if (!okWait) {
                captureWakeAbortReason();
                canceledDuringWait = true;
                doneThisCell = true;
              } else {
                const glAbortAfterRetryWait = getGlAbortReason();
                if (glAbortAfterRetryWait) {
                  abortedMessage = glAbortAfterRetryWait;
                  doneThisCell = true;
                  continue;
                }
                // 待機中に所有者や接続世代が変わり得るため、開戦許可を含めて再判定する。
                pendingRetries = retryCount + 1;
                i -= 1;
                continue stepsLoop;
              }
              continue;
            }
          }
          if (isUnsupportedBatchProtocolErrorMessage(outcome.message)) {
            abortedUnsupportedProtocol = true;
            abortedMessage =
              'サーバーがこの一括操作形式に対応していません。ページを再読み込みするか、サーバーが対応版か確認してください';
            doneThisCell = true;
          } else if (isApShortageErrorMessage(outcome.message)) {
            abortedMessage = outcome.message;
            doneThisCell = true;
          } else if (isFatalBatchErrorMessage(outcome.message)) {
            abortedMessage = outcome.message;
            doneThisCell = true;
          } else if (outcome.message.includes('領有者が変わりました')) {
            abortedMessage = outcome.message;
            doneThisCell = true;
          } else if (outcome.message.includes('再見積もり')) {
            reestimateMessage ??= outcome.message;
            abortedCellKeys.add(step.key);
            skipped += 1;
            doneThisCell = true;
          } else if (outcome.message.includes('に到達済みです')) {
            // 味方の先行補強等でサーバー確定時に目標層へ到達済みなら無変更スキップとして完了扱い
            ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
            completedCellKeys.add(step.key);
            abortedCellKeys.add(step.key);
            skipped += 1;
            doneThisCell = true;
          } else if (outcome.message.includes('自勢力のマスではなくなりました')) {
            abortedCellKeys.add(step.key);
            skipped += 1;
            doneThisCell = true;
          } else {
            abortedCellKeys.add(step.key);
            failed += 1;
            doneThisCell = true;
          }
        } else {
          // send_failed / disconnected / timeout
          // 送信済みで結果不明になった塗りマスは未送信分から分離し、応答または再同期で照合するまで再実行候補に戻さない。
          // ただしユーザー切替・セッション変更・接続世代変更・選択世代変更で既に失効した操作は新しい選択世代へ登録しない。
          if (
            (opts.mode === 0 || opts.mode === 2) &&
            (outcome.kind === 'timeout' || outcome.kind === 'disconnected')
          ) {
            unknownOutcomeCount += 1;
            const curUserAfterAwait = ctx.stateRef.current.user;
            const stillSameBatchContext =
              ctx.wsGenRef.current === startWsGen &&
              ctx.multiSelectActiveRef.current &&
              curUserAfterAwait !== null &&
              curUserAfterAwait.id === startUserId &&
              (startLogoutId === undefined || curUserAfterAwait.logout_id === startLogoutId) &&
              curUserAfterAwait.faction_id === startFactionId &&
              (stepSelectionGen === undefined ||
                ctx.multiSelectSelectionGenRef?.current === stepSelectionGen);
            if (stillSameBatchContext) {
              const coordKey = `${step.x},${step.y}`;
              const maxCap =
                opts.mode === 2
                  ? (ctx.stateRef.current.season.game_rules?.max_development ?? 100)
                  : maxLayersLimit;
              ctx.unknownBatchCellsRef?.current.set(coordKey, {
                actionId: sentActionId,
                wsGen: startWsGen,
                userId: startUserId,
                ...(startLogoutId !== undefined ? { logoutId: startLogoutId } : {}),
                factionId: startFactionId,
                expectedOwner: opts.mode === 2 ? startFactionId : (step.item.supportOwner ?? startFactionId),
                x: step.x,
                y: step.y,
                colorId: step.colorId,
                selectionGen: stepSelectionGen,
                targetLayer: step.finalTargetLayer,
                expectedNextLayer: nextExpectedLayer,
                maxLayers: maxCap,
                ...(opts.mode === 2 ? { isDevelop: true } : {}),
              });
              ctx.removeMultiSelectCells([{ x: step.x, y: step.y }]);
            }
          }
          abortedMessage = outcome.message;
          doneThisCell = true;
        }
      }

      if (abortedMessage !== null || canceledDuringWait) {
        break;
      }

      completed += 1;
      ctx.setMultiSelectProgress({
        total: stepCount,
        completed,
        succeeded,
        skipped,
        failed,
        currentCell: { x: step.x, y: step.y },
        canceling: ctx.multiSelectCancelRef.current,
      });

      if (i + 1 < stepCount && !ctx.multiSelectCancelRef.current) {
        const glAbortBeforeNext = getGlAbortReason();
        if (glAbortBeforeNext) {
          abortedMessage = glAbortBeforeNext;
          break;
        }
        const latestRules = ctx.stateRef.current.season.game_rules;
        const targetDelay = computeBatchStepDelayMs(opts.mode, Math.max(0, sentStepCount - 1), {
          strictRecolor: inStrictRecolorMode,
          globalRecolorSlowdown: inGlobalRecolorSlowdown,
          paintMaxPerSec: latestRules?.paint_max_per_sec,
          paintBurst: latestRules?.paint_burst,
          recolorMaxPerSec: latestRules?.recolor_max_per_sec,
          recolorBurst: latestRules?.recolor_burst,
        });
        const elapsed = performance.now() - attemptStart;
        const remain = Math.max(0, Math.ceil(targetDelay - elapsed));
        const okNext = await sleep(remain);
        if (!okNext) {
          captureWakeAbortReason();
          break;
        }
        const glAbortAfterNextWait = getGlAbortReason();
        if (glAbortAfterNextWait) {
          abortedMessage = glAbortAfterNextWait;
          break;
        }
      }
    }
  } finally {
    if (batchId !== undefined && sentStepCount > 0 && !(abortedUnsupportedProtocol && succeeded === 0)) {
      // クライアント側の事前見積もりを割引適用の確定情報として扱わず、
      // 塗りバッチで1手以上成功したらサーバーの OP_BATCH_END 確定残高通知を待つ。
      const viewer = ctx.stateRef.current.user;
      const ownsEstimate = viewer?.id === startUserId && viewer.logout_id === startLogoutId &&
        viewer.faction_id === startFactionId && ctx.wsGenRef.current === startWsGen &&
        (ctx.boardSyncConnSeqRef?.current ?? null) === startWsConnSeq &&
        (ctx.wsConnIdRef?.current ?? null) === startWsConnId;
      if (opts.mode === 0 && succeeded > 0 && ownsEstimate) {
        ctx.onEncirclementBatchEnded?.(batchId, startWsGen, startWsConnId);
      }
      ctx.netWorkerRef.current?.postMessage({
        type: 'sendBatchEnd',
        batchId,
        wsGen: startWsGen,
        ...(startWsConnSeq !== null ? { wsConnSeq: startWsConnSeq } : {}),
      });
    }
    const wasCanceled = ctx.multiSelectCancelRef.current;
    if (
      !abortedMessage &&
      !wasCanceled &&
      plan.alreadySatisfied &&
      plan.alreadySatisfied.length > 0 &&
      effectiveTargetLayers !== null &&
      ready()
    ) {
      const latestMyFactionId = ctx.stateRef.current.user?.faction_id ?? 0;
      const buf = ctx.buffersRef.current;
      if (latestMyFactionId > 0 && buf) {
        const stillSatisfied = plan.alreadySatisfied.filter((s) => {
          const live = readLiveCellFromBuffers(buf, s.x, s.y, latestMyFactionId);
          if (live === null || live.terrain !== 1 || live.factionId !== latestMyFactionId) {
            return false;
          }
          if (opts.mode === 2) {
            const devBuf = buf.devCells;
            if (!devBuf) return false;
            const idx = s.y * buf.boardWidth + s.x;
            const isCore = (buf.rawCells[idx * CELL_BYTES + 3] & 1) !== 0;
            const curDev = devBuf[idx] ?? 0;
            return isCore && curDev >= effectiveTargetLayers;
          }
          return live.layers >= effectiveTargetLayers;
        });
        if (stillSatisfied.length > 0) {
          ctx.removeMultiSelectCells(stillSatisfied.map((s) => ({ x: s.x, y: s.y })));
        }
      }
    }
    ctx.multiSelectRunningRef.current = false;
    ctx.multiSelectCurrentCellRef.current = null;
    ctx.setMultiSelectRunning(false);
    ctx.setMultiSelectProgress(null);
    ctx.requestOverlayRedraw();

    if (!ctx.unmountedRef.current) {
      const actionTitle = opts.mode === 1 ? '一括色変更' : '一括塗り';
      const parts = [`成功 ${succeeded}`];
      if (skipped > 0) parts.push(`スキップ ${skipped}`);
      if (failed > 0) parts.push(`失敗 ${failed}`);
      if (unknownOutcomeCount > 0) parts.push(`結果未確定 ${unknownOutcomeCount}`);
      if (reestimateMessage) parts.push(reestimateMessage);
      if (abortedMessage) {
        ctx.addToast(`${actionTitle}を停止しました: ${abortedMessage}（${parts.join(' / ')}）`, 'error');
      } else if (wasCanceled) {
        ctx.addToast(`${actionTitle}を中断しました（${parts.join(' / ')}）`, 'info');
      } else {
        ctx.addToast(
          `${actionTitle}を完了しました（${parts.join(' / ')}）`,
          failed > 0 || reestimateMessage ? 'info' : 'success'
        );
      }
      if (opts.mode === 0 && succeeded > 0) {
        ctx.refreshFactionsNow();
      }
      ctx.scheduleMultiSelectPlan();
    }
  }
}

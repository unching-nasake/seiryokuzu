import { batchRemoval } from './multiSelect/batchRemoval';
import { selectionIntersects } from './multiSelect/selectionIntersects';
import { packSelection } from '../shared/multiPaint/selectionTransfer';
import { developmentSequence } from '../shared/developmentSequence';
import { developmentSynced } from '../renderer/mapDevelopment';
import { BatchWarActor, batchWarTargetIds, sameBatchWarActor, sameBatchWarTargets } from './multiSelect/types';
import { useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { syncSeaSupplySupport } from './hooks/gameWorkers/encirclementSync';
import { guardGlContextAction } from './hooks/glContextGuard';
import {
  resolveSeaSupplySupport,
  pendingSupportQuotas,
  resolveSupport,
} from '../shared/diplomacy';
import {
  cellKey,
  LiveBatchCellSnapshot,
  MultiSelectCell,
  MultiSelectPlan,
  MultiSelectTool,
  normalizeMultiSelectTargetLayers,
  resolveMultiSelectMaxCells,
} from '../shared/multiPaint';
import { ActionMode, CELL_BYTES, DEFAULT_INITIAL_CORE_QUOTA, MAX_LAYERS } from '../shared/protocol';
import { sabLoadSeq, sabTrySnapshotRead } from '../shared/sab';
import { playSelectSound } from '../shared/sound';
import {
  BatchActionOutcome,
  loadMultiSelectTargetLayersPref,
  saveMultiSelectTargetLayersPref,
} from './appHelpers';
import type { MultiSelectProgressState } from './MultiSelectControls';
import { executeMultiSelectBatch } from './multiSelect/batchRunner';
import { readLiveCellFromBuffers } from './multiSelect/liveBoardReader';
import {
  BatchEncirclementCacheState,
  checkLiveOverseasCoastalAccessForBatch,
} from './multiSelect/liveEncirclement';
import {
  MultiSelectCellStrokeState,
  MultiSelectRectDragState,
  PendingBatchWar,
  UnknownOutcomeBatchCell,
  UseMultiSelectControllerDeps,
} from './multiSelect/types';

export {
  LIVE_BATCH_ENCIRCLEMENT_SNAPSHOT_TTL_MS,
  isSameBatchCostConfig,
  isSameBatchEncirclementCaptureTicks,
  checkLiveCellEncircledForBatch,
  checkLiveOverseasCoastalAccessForBatch,
} from './multiSelect/liveEncirclement';
export type { BatchEncirclementCacheState } from './multiSelect/liveEncirclement';
export type {
  BatchDiscountDebtMeta,
  BatchDiscountDebtState,
  PendingBatchWar,
  SentBatchActionQueueItem,
  UnknownOutcomeBatchCell,
  MultiSelectControllerStateSnapshot,
  MultiSelectRectDragState,
  MultiSelectCellStrokeState,
  UseMultiSelectControllerDeps,
} from './multiSelect/types';
import type { BatchDiscountDebtMeta, BatchDiscountDebtState } from './multiSelect/types';

/**
 * プロフィール取得と WS 通知を同一経路で統合し、アカウント・勢力・シーズン・盤面世代と
 * 更新順を照合して包囲割引の端数繰り越し残高を反映する。
 */
export function applyBatchDiscountDebtUpdate(
  current: BatchDiscountDebtState,
  currentVersion: number,
  context: { userId: number | null; factionId: number; seasonId: number; wsGen?: number },
  debtX100: number,
  ttlMs: number,
  nowMs: number,
  meta?: BatchDiscountDebtMeta
): { applied: boolean; nextState: BatchDiscountDebtState; nextVersion: number } {
  if (context.userId === null) {
    return {
      applied: true,
      nextState: { debtX100: 0, expiresAtMs: 0, known: false },
      nextVersion: currentVersion + 1,
    };
  }
  if (meta?.wsGen !== undefined && context.wsGen !== undefined && meta.wsGen !== context.wsGen) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  if (meta?.userId !== undefined && meta.userId !== context.userId) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  if (meta?.factionId !== undefined && meta.factionId !== context.factionId) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  if (meta?.seasonId !== undefined && context.seasonId > 0 && meta.seasonId !== context.seasonId) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  const sameContext =
    current.userId === context.userId &&
    current.factionId === context.factionId &&
    (context.seasonId <= 0 || current.seasonId === undefined || current.seasonId === context.seasonId);
  const sameMapGen =
    sameContext &&
    (meta?.mapGeneration === undefined ||
      current.mapGeneration === undefined ||
      meta.mapGeneration === current.mapGeneration);
  if (
    sameContext &&
    meta?.mapGeneration !== undefined &&
    current.mapGeneration !== undefined &&
    meta.mapGeneration < current.mapGeneration
  ) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  // バッチ終了確認（ACK 一致または /me の未終了バッチ一覧で終了確認済み）と、
  // 残高・期限の新旧判定（サーバー側 debtVersion）を独立して扱う。
  // 通常の /me だけでは終了確定とせず、未終了バッチ一覧で確定を確認できない間は概算（known: false）のままにする。
  const confirmsPendingBatch = current.pendingBatchEnd
    ? meta?.source === 'ws'
      ? meta.batchId !== undefined &&
        meta.batchId === current.pendingBatchEnd.batchId &&
        (meta.wsGen === undefined || meta.wsGen === current.pendingBatchEnd.wsGen)
      : meta?.source === 'profile'
        ? (current.pendingBatchEnd.versionAtEnd === undefined ||
            meta.versionAtStart === undefined ||
            meta.versionAtStart >= current.pendingBatchEnd.versionAtEnd) &&
          meta.activeBatches !== undefined &&
          !meta.activeBatches.some(([connId, batchId]) =>
            current.pendingBatchEnd!.wsConnId != null
              ? connId === current.pendingBatchEnd!.wsConnId &&
                batchId === current.pendingBatchEnd!.batchId
              : batchId === current.pendingBatchEnd!.batchId
          )
        : false
    : false;
  if (
    meta?.source === 'profile' &&
    meta.versionAtStart !== undefined &&
    meta.versionAtStart !== currentVersion &&
    !confirmsPendingBatch
  ) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  const cleanDebt = Math.max(0, Math.trunc(debtX100));
  const cleanTtlMs = Math.max(0, Math.trunc(ttlMs));
  const active = cleanDebt > 0 && cleanTtlMs > 0;
  const isStaleDebtVersion =
    sameMapGen &&
    meta?.debtVersion !== undefined &&
    current.debtVersion !== undefined &&
    meta.debtVersion < current.debtVersion;
  const isSameDebtVersion =
    sameMapGen &&
    meta?.debtVersion !== undefined &&
    current.debtVersion !== undefined &&
    meta.debtVersion === current.debtVersion;
  const currentExpiredByClock = current.debtX100 > 0 && current.expiresAtMs > 0 && current.expiresAtMs <= nowMs;
  // 同一サーバー版では新規加算や期限延長は起こらないため、期限切れ(0)または時刻超過後に
  // 同版の遅延通知で残高・期限を復活させない。バッチ終了確認(confirmsPendingBatch)とは独立に判定する。
  const sameVersionWouldResurrect =
    isSameDebtVersion && active && (current.debtX100 === 0 || currentExpiredByClock);
  const shouldUpdateDebt = !isStaleDebtVersion && !sameVersionWouldResurrect;
  if (!shouldUpdateDebt && !confirmsPendingBatch) {
    return { applied: false, nextState: current, nextVersion: currentVersion };
  }
  const nextSeasonId = meta?.seasonId ?? (context.seasonId > 0 ? context.seasonId : current.seasonId);
  const nextMapGen =
    meta?.mapGeneration ?? (sameContext ? current.mapGeneration : undefined);
  const baseDebtX100 = currentExpiredByClock ? 0 : current.debtX100;
  const baseExpiresAtMs = currentExpiredByClock ? 0 : current.expiresAtMs;
  const nextDebtX100 = shouldUpdateDebt
    ? active
      ? isSameDebtVersion && baseDebtX100 > 0
        ? Math.min(baseDebtX100, cleanDebt)
        : cleanDebt
      : 0
    : baseDebtX100;
  const nextExpiresAtMs = shouldUpdateDebt
    ? active
      ? isSameDebtVersion && baseExpiresAtMs > 0
        ? Math.min(baseExpiresAtMs, nowMs + cleanTtlMs)
        : nowMs + cleanTtlMs
      : 0
    : baseExpiresAtMs;
  const nextDebtVersion = shouldUpdateDebt
    ? (meta?.debtVersion ?? (sameMapGen ? current.debtVersion : undefined))
    : current.debtVersion;
  const nextPendingBatchEnd = current.pendingBatchEnd
    ? confirmsPendingBatch
      ? null
      : current.pendingBatchEnd
    : null;
  const nextKnown = nextPendingBatchEnd === null;
  return {
    applied: true,
    nextState: {
      debtX100: nextDebtX100,
      expiresAtMs: nextExpiresAtMs,
      known: nextKnown,
      pendingBatchEnd: nextPendingBatchEnd,
      userId: context.userId,
      factionId: context.factionId,
      seasonId: nextSeasonId,
      mapGeneration: nextMapGen,
      debtVersion: nextDebtVersion,
    },
    nextVersion: currentVersion + 1,
  };
}

const MULTI_SELECT_PLAN_DEBOUNCE_MS = 50;
const MULTI_SELECT_PLAN_MAX_WAIT_MS = 150;
/** 即時照合フェーズの最大試行回数（送信失敗直後の回復・一時失敗のリトライ用） */
export const BATCH_END_RECOVERY_IMMEDIATE_MAX_ATTEMPTS = 2;
/** サーバー無操作終了（15秒）後フェーズの最大試行回数 */
export const BATCH_END_RECOVERY_POST_IDLE_MAX_ATTEMPTS = 2;
export const BATCH_END_RECOVERY_MAX_ATTEMPTS =
  BATCH_END_RECOVERY_IMMEDIATE_MAX_ATTEMPTS + BATCH_END_RECOVERY_POST_IDLE_MAX_ATTEMPTS;
export const BATCH_END_RECOVERY_IMMEDIATE_RETRY_DELAY_MS = 2_500;
/** サーバー側 BATCH_FLUSH_IDLE_TIMEOUT(15s) 経過後に確実に1回照合するための基準オフセット */
export const BATCH_END_RECOVERY_POST_IDLE_OFFSET_MS = 16_000;
export const BATCH_END_RECOVERY_POST_IDLE_RETRY_DELAY_MS = 3_000;

/** 連続する盤面・状態更新でも見積計算が飢餓にならないよう遅延時間（maxWait付きデバウンス）を算出する */
export function computeMultiSelectPlanDelayMs(
  queuedAtMs: number | null,
  nowMs: number,
  debounceMs = MULTI_SELECT_PLAN_DEBOUNCE_MS,
  maxWaitMs = MULTI_SELECT_PLAN_MAX_WAIT_MS
): number {
  if (queuedAtMs === null) return debounceMs;
  const elapsed = Math.max(0, nowMs - queuedAtMs);
  return Math.min(debounceMs, Math.max(0, maxWaitMs - elapsed));
}

// Worker に渡す費用・ルールを値で固定し、再描画前の設定変更も開始時に検出する。
function planRulesKey(season: UseMultiSelectControllerDeps['stateRef']['current']['season']) {
  const rules = season.game_rules;
  return JSON.stringify([
    season.season_id, season.map_generation, season.phase, season.cost_config, rules?.max_layers,
    rules?.max_development, rules?.initial_core_quota, rules?.old_core_ttl_ticks,
    rules?.encirclement_capture_ticks, rules?.supply_cut_abandon_ticks,
  ]);
}

/** 複数マス選択状態・プラン計算・レート制御付き一括実行を管理するフック */
export function useMultiSelectController(deps: UseMultiSelectControllerDeps) {
  const {
    buffersRef,
    encirclementTicksMapRef,
    logicWorkerRef,
    netWorkerRef,
    glContextStatusRef,
    glContextLossSeqRef,
    discountDebtVersionRef: externalDiscountDebtVersionRef,
    stateRef,
    wsConnectedRef,
    boardSyncedRef,
    boardSyncConnSeqRef,
    wsGenRef,
    wsConnIdRef,
    wsSessionIdentityRef,
    sentActionQueueRef,
    nextActionIdRef,
    timelapseModeRef,
    autoPaintEditActiveRef,
    unmountedRef,
    selectedInfoRef,
    addToast,
    notifyInspectListeners,
    requestOverlayRedraw,
    resetAutoPaintEditSession,
    refreshFactionsNow,
    scheduleUserRefreshRef,
    refreshUserOnlyRef,
    setModal,
    setSelectedCell,
    setPaintPaletteOpen,
    setEyedropperActive,
    actionMode,
    selectedColorId,
    user,
    factions,
    diplomacyWars,
    diplomacyAlliances,
    campaigns,
    diplomacyTruces,
    seasonPhase,
    seasonCostConfig,
    maxLayers,
    oldCoreTtlTicks,
    encirclementCaptureTicks,
    initialCoreQuota,
    timelapseMode,
  } = deps;

  const [multiSelectActive, setMultiSelectActive] = useState<boolean>(false);
  const multiSelectActiveRef = useRef<boolean>(false);
  multiSelectActiveRef.current = multiSelectActive;
  const [multiSelectTool, setToolState] = useState<MultiSelectTool>('cell');
  const multiSelectToolRef = useRef<MultiSelectTool>('cell');
  multiSelectToolRef.current = multiSelectTool;
  const [multiSelectTargetPaintLayers, setMultiSelectTargetPaintLayersState] = useState<
    number | null
  >(() => loadMultiSelectTargetLayersPref());
  const [multiSelectTargetDevLevel, setMultiSelectTargetDevLevelState] = useState<number | null>(
    null
  );
  const multiSelectTargetLayers =
    actionMode === 2
      ? multiSelectTargetDevLevel
      : actionMode === 0
        ? multiSelectTargetPaintLayers
        : null;
  const multiSelectTargetLayersRef = useRef<number | null>(multiSelectTargetLayers);
  multiSelectTargetLayersRef.current = multiSelectTargetLayers;
  const maxDevelopment = stateRef.current.season.game_rules?.max_development;
  const [multiSelectCells, setMultiSelectCells] = useState<Map<number, MultiSelectCell>>(
    () => new Map()
  );
  const multiSelectCellsRef = useRef<Map<number, MultiSelectCell>>(multiSelectCells);
  // ドラッグ中の作業用 Map は描画時にも確定済みの選択で上書きしない。
  const strokeFrame = useRef<number | null>(null);
  const [strokeRevision, setStrokeRevision] = useState(0);
  useEffect(() => () => {
    if (strokeFrame.current !== null) cancelAnimationFrame(strokeFrame.current);
  }, []);
  const [pricedPlan, setMultiSelectPlan] = useState<MultiSelectPlan | null>(null);
  // AP は候補や料金に影響しない。応答待ちに残高が変わっても最新値で判定する。
  const availableAp = user?.ap ?? 0;
  const multiSelectPlan = useMemo(() => {
    if (!pricedPlan || actionMode === 1) return pricedPlan;
    const insufficientAp = pricedPlan.totalCostAp > availableAp;
    const sub = pricedPlan.withoutWar;
    const withoutWar = sub && sub.insufficientAp !== (sub.totalCostAp > availableAp)
      ? { ...sub, insufficientAp: sub.totalCostAp > availableAp }
      : sub;
    return insufficientAp === pricedPlan.insufficientAp && withoutWar === sub
      ? pricedPlan
      : { ...pricedPlan, insufficientAp, withoutWar };
  }, [pricedPlan, actionMode, availableAp]);
  const multiSelectPlanRef = useRef<MultiSelectPlan | null>(null);
  multiSelectPlanRef.current = multiSelectPlan;
  const renderedPlanRef = useRef(multiSelectPlan);
  renderedPlanRef.current = multiSelectPlan;
  const [multiSelectPlanPending, setMultiSelectPlanPending] = useState<boolean>(false);
  const multiSelectPlanPendingRef = useRef<boolean>(false);
  multiSelectPlanPendingRef.current = multiSelectPlanPending;
  const multiSelectPlanReqIdRef = useRef<number>(0);
  // 表示用の pending と、全選択の検証が完了した世代を分ける。
  const validatedRequestRef = useRef(-1);
  const pendingStartRef = useRef<((latest: MultiSelectPlan) => void) | null>(null);
  // 同じ要求に対して連続した無関係差分だけを反映する。旧要求や実行保留の版は進めない。
  const requestedBoard = useRef<{ board: typeof buffersRef.current; seq: number | undefined } | null>(null);
  const captureGeneration = useCallback((checkPlanInputs = true) => {
    const board = buffersRef.current;
    const captured = { board, seq: board?.ctrl ? sabLoadSeq(board.ctrl) : board?.fallbackRev };
    if (checkPlanInputs) requestedBoard.current = captured;
    const wsGen = wsGenRef?.current;
    const conn = wsConnIdRef?.current;
    const sync = boardSyncConnSeqRef?.current;
    const cur = stateRef.current;
    const actor = cur.user;
    const rules = planRulesKey(cur.season);
    return () => {
      const now = stateRef.current;
      const { seq } = captured;
      return board === buffersRef.current &&
        (board?.ctrl ? (seq! & 1) === 0 && seq === sabLoadSeq(board.ctrl) : seq === board?.fallbackRev) &&
        wsGen === wsGenRef?.current && conn === wsConnIdRef?.current && sync === boardSyncConnSeqRef?.current &&
        actor?.id === now.user?.id && actor?.logout_id === now.user?.logout_id &&
        actor?.faction_id === now.user?.faction_id && rules === planRulesKey(now.season) &&
        (!checkPlanInputs || (cur.factions === now.factions &&
          cur.diplomacy.wars === now.diplomacy.wars && cur.diplomacy.truces === now.diplomacy.truces &&
          cur.diplomacy.alliances === now.diplomacy.alliances &&
          cur.diplomacy.protectorates === now.diplomacy.protectorates &&
          cur.diplomacy.campaigns === now.diplomacy.campaigns &&
          actor?.permissions.can_declare_war === now.user?.permissions.can_declare_war &&
          actor?.permissions.can_recolor === now.user?.permissions.can_recolor)) &&
        cur.multiSupport === now.multiSupport && cur.actionMode === now.actionMode &&
        cur.selectedColorId === now.selectedColorId;
    };
  }, [buffersRef, stateRef, wsGenRef, wsConnIdRef, boardSyncConnSeqRef]);
  const requestedGenerationRef = useRef<() => boolean>(() => false);
  const validatedGenerationRef = useRef<() => boolean>(() => false);
  const multiSelectInputVersionRef = useRef<number>(0);
  const multiSelectSelectionGenRef = useRef<number>(0);
  const multiSelectPlanReqInputVersionRef = useRef<number>(-1);
  const multiSelectPlanVersionRef = useRef<number>(-1);
  const multiSelectPlanTimerRef = useRef<number | null>(null);

  const rulesKey = planRulesKey(stateRef.current.season);
  const requestedRulesRef = useRef(rulesKey);
  const approvedRulesRef = useRef(rulesKey);
  const planInputs = {
    rulesKey,
    actionMode,
    selectedColorId,
    targetLayers: multiSelectTargetLayers,
    support: stateRef.current.multiSupport,
    userId: user?.id,
    logoutId: user?.logout_id,
    factionId: user?.faction_id,
    seasonPhase,
  };
  const prevRenderPlanInputsRef = useRef(planInputs);
  const prevInputs = prevRenderPlanInputsRef.current;
  if (
    prevInputs.rulesKey !== rulesKey ||
    prevInputs.actionMode !== actionMode ||
    prevInputs.selectedColorId !== selectedColorId ||
    prevInputs.targetLayers !== multiSelectTargetLayers ||
    prevInputs.support !== planInputs.support ||
    prevInputs.userId !== planInputs.userId ||
    prevInputs.logoutId !== planInputs.logoutId ||
    prevInputs.factionId !== planInputs.factionId ||
    prevInputs.seasonPhase !== seasonPhase
  ) {
    prevRenderPlanInputsRef.current = planInputs;
    multiSelectInputVersionRef.current += 1;
    multiSelectSelectionGenRef.current += 1;
    multiSelectPlanVersionRef.current = -1;
    pendingStartRef.current = null;
    multiSelectPlanReqIdRef.current += 1;
    multiSelectPlanRef.current = null;
    if (multiSelectCellsRef.current.size > 0) {
      multiSelectPlanPendingRef.current = true;
    }
  }

  const invalidateMultiSelectPlan = useCallback((bumpSelectionGen = true) => {
    multiSelectInputVersionRef.current += 1;
    if (bumpSelectionGen && !multiSelectRunningRef.current) {
      multiSelectSelectionGenRef.current += 1;
    }
    multiSelectPlanVersionRef.current = -1;
    pendingStartRef.current = null;
    multiSelectPlanReqIdRef.current += 1;
    multiSelectPlanRef.current = null;
    if (!multiSelectRunningRef.current && multiSelectCellsRef.current.size > 0) {
      multiSelectPlanPendingRef.current = true;
      setMultiSelectPlanPending(true);
    } else if (multiSelectCellsRef.current.size === 0) {
      multiSelectPlanPendingRef.current = false;
      setMultiSelectPlanPending(false);
    }
  }, []);

  const setMultiSelectTargetLayers = useCallback(
    (next: number | null) => {
      const curMode = stateRef.current.actionMode;
      const effMax =
        curMode === 2
          ? Math.max(1, stateRef.current.season.game_rules?.max_development ?? 100)
          : Math.max(1, stateRef.current.season.game_rules?.max_layers ?? MAX_LAYERS);
      const normalized = normalizeMultiSelectTargetLayers(next, effMax);
      if (multiSelectTargetLayersRef.current !== normalized) {
        multiSelectTargetLayersRef.current = normalized;
        invalidateMultiSelectPlan();
      }
      if (curMode === 2) {
        setMultiSelectTargetDevLevelState(normalized);
      } else {
        setMultiSelectTargetPaintLayersState(normalized);
        saveMultiSelectTargetLayersPref(normalized);
      }
    },
    [invalidateMultiSelectPlan, stateRef]
  );
  const multiSelectPlanQueuedAtRef = useRef<number | null>(null);
  const multiSelectRectDragRef = useRef<MultiSelectRectDragState | null>(null);
  // pointerup 以外にもピンチ、ツール切替、入力取消で ref がクリアされる。
  const strokeChanged = useRef(false);
  const multiSelectCellStrokeRef = useMemo(() => {
    let stroke: MultiSelectCellStrokeState | null = null;
    return {
      get current() { return stroke; },
      set current(value: MultiSelectCellStrokeState | null) {
        stroke = value;
        if (!value && strokeChanged.current) {
          strokeChanged.current = false;
          setMultiSelectCells(multiSelectCellsRef.current);
          // ピンチ取消では元と同じ Map に戻るが見積は失効済み。
          setStrokeRevision(n => n + 1);
        }
      },
    };
  }, []);
  const [multiSelectSpacePan, setSpacePanState] = useState<boolean>(false);
  const multiSelectSpacePanRef = useRef<boolean>(false);
  multiSelectSpacePanRef.current = multiSelectSpacePan;

  // 描画前に元のツールへ戻っても押下中のブラシを再開しない。確定済みの選択は残す。
  const setMultiSelectTool = useCallback((next: MultiSelectTool) => {
    if (next !== 'cell') multiSelectCellStrokeRef.current = null;
    multiSelectToolRef.current = next;
    setToolState(next);
  }, []);
  const setMultiSelectSpacePan = useCallback((active: boolean) => {
    if (active) multiSelectCellStrokeRef.current = null;
    multiSelectSpacePanRef.current = active;
    setSpacePanState(active);
  }, []);
  const [multiSelectRunning, setMultiSelectRunning] = useState<boolean>(false);
  const multiSelectRunningRef = useRef<boolean>(false);
  multiSelectRunningRef.current = multiSelectRunning;
  const multiSelectCancelRef = useRef<boolean>(false);
  const multiSelectCancelWakeRef = useRef<((reason?: string) => void) | null>(null);
  const [multiSelectProgress, setMultiSelectProgress] = useState<MultiSelectProgressState | null>(
    null
  );
  const multiSelectCurrentCellRef = useRef<MultiSelectCell | null>(null);
  const [pendingBatchWar, setPendingBatchWar] = useState<PendingBatchWar | null>(null);
  const nextBatchIdRef = useRef<number>(0);
  const batchActionWaitersRef = useRef<Map<number, (outcome: BatchActionOutcome) => void>>(
    new Map()
  );
  const rejectAllBatchWaitersRef = useRef<(reason: string) => void>(() => {});
  const scheduleMultiSelectPlanRef = useRef<() => void>(() => {});
  const internalDiscountDebtVersionRef = useRef<number>(0);
  const discountDebtVersionRef = externalDiscountDebtVersionRef ?? internalDiscountDebtVersionRef;
  const updateBatchDiscountDebtRef = useRef<
    (debtX100: number, ttlMs: number, meta?: BatchDiscountDebtMeta) => void
  >(() => {});
  const resetBatchDiscountDebtRef = useRef<(opts?: { preserveDebt?: boolean }) => void>(() => {});
  const batchDiscountDebtRef = useRef<BatchDiscountDebtState>({
    debtX100: 0,
    expiresAtMs: 0,
    known: false,
  });
  const batchDiscountDebtTimerRef = useRef<number | null>(null);
  const batchDiscountPendingRecoveryTimerRef = useRef<number | null>(null);
  const batchEndRecoveryStateRef = useRef<{ wsGen: number; batchId: number; attempts: number } | null>(null);
  const onBatchEndSendFailedRef = useRef<(batchId: number, wsGen: number) => void>(() => {});
  const removeMultiSelectCellsRef = useRef<(cells: MultiSelectCell[]) => number>(() => 0);
  const restoreMultiSelectCellsRef = useRef<(cells: MultiSelectCell[]) => number>(() => 0);
  const unknownBatchCellsRef = useRef<Map<string, UnknownOutcomeBatchCell>>(new Map());
  const exitMultiSelectModeRef = useRef<() => void>(() => {});

  const resetBatchDiscountDebt = useCallback(
    (opts?: { preserveDebt?: boolean }) => {
      if (opts?.preserveDebt) {
        // 初回接続確立時は取得済み残高や飛行中初回 /me の version を失効させず、
        // 接続前の盤面世代・残高版だけクリアして再起動後の新世代受理を妨げないようにする
        if (
          batchDiscountDebtRef.current.mapGeneration !== undefined ||
          batchDiscountDebtRef.current.debtVersion !== undefined
        ) {
          batchDiscountDebtRef.current = {
            ...batchDiscountDebtRef.current,
            mapGeneration: undefined,
            debtVersion: undefined,
          };
        }
        return;
      }
      if (batchDiscountDebtTimerRef.current !== null) {
        window.clearTimeout(batchDiscountDebtTimerRef.current);
        batchDiscountDebtTimerRef.current = null;
      }
      if (batchDiscountPendingRecoveryTimerRef.current !== null) {
        window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
        batchDiscountPendingRecoveryTimerRef.current = null;
      }
      batchEndRecoveryStateRef.current = null;
      discountDebtVersionRef.current += 1;
      batchDiscountDebtRef.current = { debtX100: 0, expiresAtMs: 0, known: false, pendingBatchEnd: null };
      scheduleMultiSelectPlanRef.current();
    },
    [discountDebtVersionRef]
  );
  resetBatchDiscountDebtRef.current = resetBatchDiscountDebt;

  const updateBatchDiscountDebt = useCallback(
    (debtX100: number, ttlMs: number, meta?: BatchDiscountDebtMeta) => {
      const curState = stateRef.current;
      const curUser = curState.user;
      const nowMs = Date.now();
      const res = applyBatchDiscountDebtUpdate(
        batchDiscountDebtRef.current,
        discountDebtVersionRef.current,
        {
          userId: curUser ? curUser.id : null,
          factionId: curUser?.faction_id ?? 0,
          seasonId: curState.season.season_id ?? 0,
          wsGen: wsGenRef.current,
        },
        debtX100,
        ttlMs,
        nowMs,
        meta
      );
      if (!res.applied) return;
      discountDebtVersionRef.current = res.nextVersion;
      if (batchDiscountDebtTimerRef.current !== null) {
        window.clearTimeout(batchDiscountDebtTimerRef.current);
        batchDiscountDebtTimerRef.current = null;
      }
      if (
        res.nextState.pendingBatchEnd == null &&
        batchDiscountPendingRecoveryTimerRef.current !== null
      ) {
        window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
        batchDiscountPendingRecoveryTimerRef.current = null;
      }
      if (res.nextState.pendingBatchEnd == null) {
        batchEndRecoveryStateRef.current = null;
      }
      batchDiscountDebtRef.current = res.nextState;
      const remainingMs = Math.max(0, res.nextState.expiresAtMs - nowMs);
      if (res.nextState.debtX100 > 0 && remainingMs > 0) {
        const expectedVer = res.nextVersion;
        batchDiscountDebtTimerRef.current = window.setTimeout(() => {
          batchDiscountDebtTimerRef.current = null;
          if (
            discountDebtVersionRef.current === expectedVer &&
            batchDiscountDebtRef.current.expiresAtMs <= Date.now()
          ) {
            discountDebtVersionRef.current += 1;
            batchDiscountDebtRef.current = {
              ...batchDiscountDebtRef.current,
              debtX100: 0,
              expiresAtMs: 0,
            };
            scheduleMultiSelectPlanRef.current();
          }
        }, remainingMs + 50);
      }
      scheduleMultiSelectPlanRef.current();
    },
    [discountDebtVersionRef, stateRef, wsGenRef]
  );
  updateBatchDiscountDebtRef.current = updateBatchDiscountDebt;

  useEffect(() => {
    const curDebt = batchDiscountDebtRef.current;
    const curSeasonId = stateRef.current.season.season_id ?? 0;
    const hasStoredDebtState =
      curDebt.known ||
      curDebt.pendingBatchEnd != null ||
      curDebt.userId !== undefined ||
      curDebt.debtX100 > 0 ||
      batchDiscountDebtTimerRef.current !== null ||
      batchDiscountPendingRecoveryTimerRef.current !== null;
    const mismatch =
      (!user && hasStoredDebtState) ||
      (user !== null &&
        ((curDebt.userId !== undefined && curDebt.userId !== user.id) ||
          (curDebt.factionId !== undefined && curDebt.factionId !== user.faction_id) ||
          (curDebt.seasonId !== undefined && curSeasonId > 0 && curDebt.seasonId !== curSeasonId)));
    if (mismatch) {
      if (batchDiscountDebtTimerRef.current !== null) {
        window.clearTimeout(batchDiscountDebtTimerRef.current);
        batchDiscountDebtTimerRef.current = null;
      }
      if (batchDiscountPendingRecoveryTimerRef.current !== null) {
        window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
        batchDiscountPendingRecoveryTimerRef.current = null;
      }
      batchEndRecoveryStateRef.current = null;
      discountDebtVersionRef.current += 1;
      batchDiscountDebtRef.current = { debtX100: 0, expiresAtMs: 0, known: false, pendingBatchEnd: null };
    }
  }, [user?.id, user?.faction_id, seasonPhase, discountDebtVersionRef, stateRef]);

  const scheduleBatchEndRecovery = useCallback(
    (endedBatchId: number, endedWsGen: number, delayMs: number) => {
      const pending = batchDiscountDebtRef.current.pendingBatchEnd;
      if (!pending || pending.batchId !== endedBatchId || pending.wsGen !== endedWsGen) {
        return;
      }
      const existing = batchEndRecoveryStateRef.current;
      const state =
        existing && existing.batchId === endedBatchId && existing.wsGen === endedWsGen
          ? existing
          : { wsGen: endedWsGen, batchId: endedBatchId, attempts: 0 };
      batchEndRecoveryStateRef.current = state;
      if (state.attempts >= BATCH_END_RECOVERY_MAX_ATTEMPTS) {
        return;
      }
      if (batchDiscountPendingRecoveryTimerRef.current !== null) {
        window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
        batchDiscountPendingRecoveryTimerRef.current = null;
      }
      batchDiscountPendingRecoveryTimerRef.current = window.setTimeout(() => {
        batchDiscountPendingRecoveryTimerRef.current = null;
        if (unmountedRef.current) return;
        const curPending = batchDiscountDebtRef.current.pendingBatchEnd;
        if (!curPending || curPending.batchId !== endedBatchId || curPending.wsGen !== endedWsGen) {
          return;
        }
        const curState = batchEndRecoveryStateRef.current;
        if (
          !curState ||
          curState.batchId !== endedBatchId ||
          curState.wsGen !== endedWsGen ||
          curState.attempts >= BATCH_END_RECOVERY_MAX_ATTEMPTS
        ) {
          return;
        }
        curState.attempts += 1;
        const attemptNum = curState.attempts;
        const runFetch = refreshUserOnlyRef?.current
          ? refreshUserOnlyRef.current().catch(() => null)
          : Promise.resolve(scheduleUserRefreshRef?.current()).then(() => null);
        void runFetch.finally(() => {
          if (unmountedRef.current) return;
          const afterPending = batchDiscountDebtRef.current.pendingBatchEnd;
          if (
            !afterPending ||
            afterPending.batchId !== endedBatchId ||
            afterPending.wsGen !== endedWsGen
          ) {
            return;
          }
          if (attemptNum < BATCH_END_RECOVERY_IMMEDIATE_MAX_ATTEMPTS) {
            scheduleBatchEndRecovery(
              endedBatchId,
              endedWsGen,
              BATCH_END_RECOVERY_IMMEDIATE_RETRY_DELAY_MS
            );
          } else if (attemptNum === BATCH_END_RECOVERY_IMMEDIATE_MAX_ATTEMPTS) {
            // 即時フェーズで確定しなかった場合は、サーバーの15秒無操作終了を待ってから再照合する
            const postIdleAtMs =
              (afterPending.endedAtMs ?? Date.now()) + BATCH_END_RECOVERY_POST_IDLE_OFFSET_MS;
            const nextDelay = Math.max(
              BATCH_END_RECOVERY_IMMEDIATE_RETRY_DELAY_MS,
              postIdleAtMs - Date.now()
            );
            scheduleBatchEndRecovery(endedBatchId, endedWsGen, nextDelay);
          } else if (attemptNum < BATCH_END_RECOVERY_MAX_ATTEMPTS) {
            scheduleBatchEndRecovery(
              endedBatchId,
              endedWsGen,
              BATCH_END_RECOVERY_POST_IDLE_RETRY_DELAY_MS
            );
          }
        });
      }, delayMs);
    },
    [refreshUserOnlyRef, scheduleUserRefreshRef, unmountedRef]
  );
  onBatchEndSendFailedRef.current = (failedBatchId: number, failedWsGen: number) => {
    scheduleBatchEndRecovery(failedBatchId, failedWsGen, 0);
  };

  useEffect(() => {
    return () => {
      pendingStartRef.current = null;
      if (multiSelectPlanTimerRef.current !== null) {
        window.clearTimeout(multiSelectPlanTimerRef.current);
        multiSelectPlanTimerRef.current = null;
      }
      if (batchDiscountDebtTimerRef.current !== null) {
        window.clearTimeout(batchDiscountDebtTimerRef.current);
        batchDiscountDebtTimerRef.current = null;
      }
      if (batchDiscountPendingRecoveryTimerRef.current !== null) {
        window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
        batchDiscountPendingRecoveryTimerRef.current = null;
      }
      multiSelectPlanQueuedAtRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (maxLayers === undefined) return;
    const effMax = Math.max(1, maxLayers);
    setMultiSelectTargetPaintLayersState((prev) => (prev !== null && prev > effMax ? effMax : prev));
  }, [maxLayers]);

  useEffect(() => {
    if (maxDevelopment === undefined) return;
    const effMax = Math.max(1, maxDevelopment);
    setMultiSelectTargetDevLevelState((prev) => (prev !== null && prev > effMax ? effMax : prev));
  }, [maxDevelopment]);

  const rejectAllBatchWaiters = useCallback((reason: string) => {
    const waiters = batchActionWaitersRef.current;
    if (waiters.size > 0) {
      for (const resolve of waiters.values()) {
        resolve({ kind: 'disconnected', message: reason });
      }
      waiters.clear();
    }
    if (multiSelectCancelWakeRef.current) {
      multiSelectCancelWakeRef.current(reason);
      multiSelectCancelWakeRef.current = null;
    }
  }, []);
  rejectAllBatchWaitersRef.current = rejectAllBatchWaiters;

  const currentDevelopmentPlan = (plan: MultiSelectPlan) => {
    const cells = buffersRef.current?.devCells;
    const sequence = cells && developmentSequence(cells);
    return sequence ? Atomics.load(sequence, 0) === plan.developmentSeq : plan.developmentSeq === undefined;
  };

  const readyForPlan = (mode: ActionMode) => mode !== 2 ||
    (boardSyncedRef?.current && developmentSynced(buffersRef.current?.devCells, wsGenRef.current, boardSyncConnSeqRef?.current));

  const scheduleMultiSelectPlan = useCallback((
    dirtyRects?: ReadonlyArray<{ minX: number; minY: number; maxX: number; maxY: number }> | null,
    local?: { revision: number; recolorOnly: boolean }
  ) => {
    // 色変更(1)・開発(2)モードでは差分矩形と選択マスが交差しない場合、既存の見積・待機中リクエストを保持する
    const curMode = stateRef.current.actionMode;
    // 領有・中核・補給などの変化は遠隔でも失効。色は全域、層は選択外だけ無関係。
    if (curMode === 0 && local && dirtyRects && (local.recolorOnly || !selectionIntersects(
      multiSelectCellsRef.current, stateRef.current.boardWidth, dirtyRects,
      multiSelectActiveRef.current, multiSelectRunningRef.current
    ))) {
      const tracked = requestedBoard.current;
      const board = buffersRef.current;
      if (board && tracked?.board === board && tracked.seq !== undefined) {
        const expected = board.ctrl ? (tracked.seq + 2) | 0 : tracked.seq + 1;
        if (local.revision === expected) tracked.seq = expected;
      }
      return;
    }
    if (dirtyRects && (curMode === 1 || curMode === 2) && !selectionIntersects(
      multiSelectCellsRef.current, stateRef.current.boardWidth, dirtyRects,
      multiSelectActiveRef.current, multiSelectRunningRef.current
    )) return;
    if (multiSelectPlanTimerRef.current !== null) {
      window.clearTimeout(multiSelectPlanTimerRef.current);
      multiSelectPlanTimerRef.current = null;
    }
    if (!multiSelectActiveRef.current || multiSelectRunningRef.current || strokeChanged.current) {
      multiSelectPlanQueuedAtRef.current = null;
      return;
    }
    // 予約時に旧リクエストを無効化し、待機中に届いた応答で操作が再開されるのを防ぐ。
    const reqId = ++multiSelectPlanReqIdRef.current;
    if (multiSelectCellsRef.current.size === 0) {
      multiSelectPlanQueuedAtRef.current = null;
      const curMaxLayers = stateRef.current.season.game_rules?.max_layers ?? MAX_LAYERS;
      const curMaxDev = stateRef.current.season.game_rules?.max_development ?? 100;
      const emptyPlan: MultiSelectPlan = {
        executable: [],
        alreadySatisfied: [],
        skipped: [],
        totalCostAp: 0,
        totalActionCount: 0,
        targetLayers:
          stateRef.current.actionMode === 0
            ? normalizeMultiSelectTargetLayers(multiSelectTargetLayersRef.current, curMaxLayers)
            : stateRef.current.actionMode === 2
              ? normalizeMultiSelectTargetLayers(multiSelectTargetLayersRef.current, curMaxDev)
              : null,
        insufficientAp: false,
        counts: { claim: 0, reinforce: 0, capture: 0, recolor: 0 },
        warTargets: [],
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        reorderedForAdjacency: false,
      };
      multiSelectPlanRef.current = emptyPlan;
      multiSelectPlanVersionRef.current = multiSelectInputVersionRef.current;
      setMultiSelectPlan(emptyPlan);
      multiSelectPlanPendingRef.current = false;
      setMultiSelectPlanPending(false);
      requestOverlayRedraw();
      return;
    }
    // 同じ入力の通常塗りは盤面更新のたびに実行を止めない。
    // 送信前に各マスの可否・AP・開戦対象を batchRunner で再判定する。
    const plan = multiSelectPlanRef.current;
    const canKeepExecuting = curMode === 0 &&
      multiSelectPlanVersionRef.current === multiSelectInputVersionRef.current &&
      plan !== null && plan.executable.length > 0 && plan.skipped.length === 0;
    multiSelectPlanPendingRef.current = !canKeepExecuting;
    setMultiSelectPlanPending(!canKeepExecuting);
    if (!readyForPlan(curMode)) {
      multiSelectPlanRef.current = null;
      setMultiSelectPlan(null);
      multiSelectPlanQueuedAtRef.current = null;
      return;
    }
    const now = Date.now();
    const delayMs = computeMultiSelectPlanDelayMs(multiSelectPlanQueuedAtRef.current, now);
    if (multiSelectPlanQueuedAtRef.current === null) {
      multiSelectPlanQueuedAtRef.current = now;
    }
    multiSelectPlanTimerRef.current = window.setTimeout(() => {
      multiSelectPlanTimerRef.current = null;
      multiSelectPlanQueuedAtRef.current = null;
      if (strokeChanged.current || !readyForPlan(stateRef.current.actionMode)) return;
      const worker = logicWorkerRef.current;
      if (!worker || !multiSelectActiveRef.current || multiSelectRunningRef.current) {
        pendingStartRef.current = null;
        if (!worker) {
          multiSelectPlanRef.current = null;
          setMultiSelectPlan(null);
        }
        multiSelectPlanPendingRef.current = false;
        setMultiSelectPlanPending(false);
        return;
      }
      const cur = stateRef.current;
      const myFid = cur.user?.faction_id ?? 0;
      const myFaction = myFid > 0 ? cur.factions.find((f) => f.id === myFid) : undefined;
      const quota = cur.season.game_rules?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA;
      const initialCoreRemaining = myFaction
        ? Math.max(0, quota - (myFaction.initial_core_used ?? 0))
        : 0;
      const support = resolveSupport(cur.diplomacy, myFid, cur.multiSupport);
      const allyInitialCoreRemaining: Record<number, number> = {};
      const warIds: number[] = [];
      const truceFactions: Array<{ factionId: number; remainingTicks: number }> = [];
      const protectedFactions: Array<{ factionId: number; remainingTicks: number }> = [];
      for (const f of cur.factions) {
        if (support?.allies[0]?.includes(f.id) && f.initial_core_used >= 0) {
          allyInitialCoreRemaining[f.id] = pendingSupportQuotas.get(stateRef)?.has(f.id)
            ? 0 : Math.max(0, quota - f.initial_core_used);
        }
        if ((f.protection_remaining_ticks ?? 0) > 0 && f.id !== myFid) {
          protectedFactions.push({
            factionId: f.id,
            remainingTicks: f.protection_remaining_ticks ?? 0,
          });
        }
      }
      if (myFid > 0) {
        for (const w of cur.diplomacy.wars) {
          if (w.faction_a === myFid) warIds.push(w.faction_b);
          if (w.faction_b === myFid) warIds.push(w.faction_a);
        }
        for (const t of cur.diplomacy.truces ?? []) {
          if (t.remaining_ticks <= 0) continue;
          if (t.faction_a === myFid) {
            truceFactions.push({ factionId: t.faction_b, remainingTicks: t.remaining_ticks });
          } else if (t.faction_b === myFid) {
            truceFactions.push({ factionId: t.faction_a, remainingTicks: t.remaining_ticks });
          }
        }
      }
      syncSeaSupplySupport(worker, resolveSeaSupplySupport(cur.diplomacy));
      multiSelectPlanReqInputVersionRef.current = multiSelectInputVersionRef.current;
      const debtState = batchDiscountDebtRef.current;
      const nowDebtMs = Date.now();
      const activeDiscountDebtX100 =
        debtState.known && debtState.debtX100 > 0 && debtState.expiresAtMs > nowDebtMs
          ? debtState.debtX100
          : 0;
      requestedGenerationRef.current = captureGeneration();
      requestedRulesRef.current = planRulesKey(cur.season);
      const selection = multiSelectCellsRef.current;
      const packed = selection.size >= 4096 ? packSelection(selection) : null;
      worker.postMessage({
        type: 'planMultiSelect',
        requestId: reqId,
        cells: packed ?? Array.from(selection.values()),
        myFactionId: myFid,
        isLoggedIn: Boolean(cur.user),
        mode: cur.actionMode,
        selectedColorId: cur.selectedColorId,
        support,
        allianceGroups: cur.diplomacy.alliances?.map((a) => a.members),
        protectorates: cur.diplomacy.protectorates?.map((p) => ({
          suzerain_faction_id: p.suzerain_faction_id,
          protectorate_faction_id: p.protectorate_faction_id,
        })),
        warFactionIds: warIds,
        allWarPairs: cur.diplomacy.wars.map((w) => [w.faction_a, w.faction_b] as [number, number]),
        encirclementCaptureTicks: cur.season.game_rules?.encirclement_capture_ticks,
        supplyCutAbandonTicks: cur.season.game_rules?.supply_cut_abandon_ticks,
        truceFactions,
        protectedFactions,
        canDeclareWar: Boolean(cur.user?.permissions.can_declare_war),
        canRecolor: Boolean(cur.user?.permissions.can_recolor),
        phase: cur.season.phase,
        costConfig: cur.season.cost_config,
        maxLayers: cur.season.game_rules?.max_layers,
        maxDevelopment: cur.season.game_rules?.max_development,
        targetLayers: multiSelectTargetLayersRef.current,
        initialCoreRemaining,
        allyInitialCoreRemaining,
        oldCoreTtlTicks: cur.season.game_rules?.old_core_ttl_ticks,
        availableAp: cur.user?.ap ?? 0,
        initialDiscountDebtX100: activeDiscountDebtX100,
        discountDebtKnown: debtState.known,
      }, packed ? [packed.buffer] : []);
    }, delayMs);
  }, [buffersRef, captureGeneration, logicWorkerRef, requestOverlayRedraw, stateRef]);
  scheduleMultiSelectPlanRef.current = scheduleMultiSelectPlan;

  const applyMultiSelectPlanResult = useCallback(
    (requestId: number, plan: MultiSelectPlan): boolean => {
      if (requestId !== multiSelectPlanReqIdRef.current) return false;
      if (multiSelectPlanReqInputVersionRef.current !== multiSelectInputVersionRef.current) {
        return false;
      }
      if (validatedRequestRef.current === requestId) return false;
      if ((stateRef.current.actionMode === 2 && (!readyForPlan(2) || !currentDevelopmentPlan(plan))) ||
          (stateRef.current.actionMode === 0 && !requestedGenerationRef.current())) {
        pendingStartRef.current = null;
        scheduleMultiSelectPlanRef.current();
        return false;
      }
      validatedRequestRef.current = requestId;
      validatedGenerationRef.current = requestedGenerationRef.current;
      approvedRulesRef.current = requestedRulesRef.current;
      multiSelectPlanRef.current = plan;
      multiSelectPlanVersionRef.current = multiSelectPlanReqInputVersionRef.current;
      setMultiSelectPlan(plan);
      multiSelectPlanPendingRef.current = false;
      setMultiSelectPlanPending(false);
      const resume = pendingStartRef.current;
      pendingStartRef.current = null;
      resume?.(plan);
      return true;
    },
    [stateRef]
  );

  const applyMultiSelectPlanFailed = useCallback(
    (requestId: number): boolean => {
      if (requestId !== multiSelectPlanReqIdRef.current || validatedRequestRef.current === requestId) return false;
      pendingStartRef.current = null;
      multiSelectPlanReqIdRef.current += 1;
      multiSelectPlanRef.current = null;
      setMultiSelectPlan(null);
      multiSelectPlanPendingRef.current = false;
      setMultiSelectPlanPending(false);
      addToast(
        '盤面更新が集中しているため見積計算を完了できませんでした。少し待って再度お試しください',
        'info'
      );
      return true;
    },
    [addToast]
  );

  useEffect(() => {
    if (!multiSelectActive) return;
    scheduleMultiSelectPlan();
  }, [
    multiSelectActive,
    multiSelectCells,
    strokeRevision,
    actionMode,
    selectedColorId,
    multiSelectTargetLayers,
    user?.id,
    user?.logout_id,
    user?.faction_id,
    user?.permissions.can_declare_war,
    user?.permissions.can_recolor,
    factions,
    stateRef.current.multiSupport,
    diplomacyWars,
    diplomacyAlliances,
    campaigns,
    diplomacyTruces,
    stateRef.current.diplomacy.protectorates,
    seasonPhase,
    seasonCostConfig,
    rulesKey,
    maxLayers,
    oldCoreTtlTicks,
    encirclementCaptureTicks,
    // 自国が枠を使い切っていても、支援先の残り枠は上限変更で変わる。
    initialCoreQuota,
    scheduleMultiSelectPlan,
  ]);

  // 開始前の Map はピンチ取消用にそのまま保持し、同じストローク内だけ作業用を再利用する。
  const editableSelection = useCallback((prev: Map<number, MultiSelectCell>) => {
    const stroke = multiSelectCellStrokeRef.current;
    return stroke && stroke.snapshotBefore !== prev &&
      stroke.selectionGen === multiSelectSelectionGenRef.current ? prev : new Map(prev);
  }, []);

  const publishSelection = useCallback((next: Map<number, MultiSelectCell>) => {
    multiSelectCellsRef.current = next;
    invalidateMultiSelectPlan();
    if (!multiSelectCellStrokeRef.current) {
      setMultiSelectCells(next);
      requestOverlayRedraw();
      return;
    }
    strokeChanged.current = true;
    if (strokeFrame.current !== null) return;
    strokeFrame.current = requestAnimationFrame(() => {
      strokeFrame.current = null;
      requestOverlayRedraw();
    });
  }, [invalidateMultiSelectPlan, requestOverlayRedraw]);

  const addMultiSelectCells = useCallback(
    (cells: MultiSelectCell[], notifyLimit = true): number => {
      const cur = stateRef.current;
      const bw = cur.boardWidth;
      const bh = cur.boardHeight;
      const maxCells = resolveMultiSelectMaxCells(cur.season, cur.user);
      const allowColorUpdate = cur.actionMode === 0;
      const buf = buffersRef.current;
      // 海マスは塗る・色変更とも対象外のため選択段階から自動除外する
      const filteredCells =
        buf && buf.rawCells.length >= bw * bh * CELL_BYTES
          ? (() => {
              const snap = sabTrySnapshotRead(buf.ctrl, () =>
                cells.filter((c) => {
                  if (c.x < 0 || c.y < 0 || c.x >= bw || c.y >= bh) return false;
                  const off = (c.y * bw + c.x) * CELL_BYTES;
                  return (buf.rawCells[off] & 1) === 1;
                })
              );
              if (snap.ok) return snap.value;
              return cells.filter((c) => {
                if (c.x < 0 || c.y < 0 || c.x >= bw || c.y >= bh) return false;
                const off = (c.y * bw + c.x) * CELL_BYTES;
                return (buf.rawCells[off] & 1) === 1;
              });
            })()
          : cells;
      const prev = multiSelectCellsRef.current;
      let next: Map<number, MultiSelectCell> | null = null;
      let changed = 0;
      let hitLimit = false;
      for (const c of filteredCells) {
        if (c.x < 0 || c.y < 0 || c.x >= bw || c.y >= bh) continue;
        const k = cellKey(c.x, c.y, bw);
        const curMap = next ?? prev;
        const existing = curMap.get(k);
        const normColor = typeof c.colorId === 'number' ? c.colorId : null;
        if (existing) {
          const prevColor = typeof existing.colorId === 'number' ? existing.colorId : null;
          if (allowColorUpdate && prevColor !== normColor) {
            if (!next) next = editableSelection(prev);
            next.set(k, { x: c.x, y: c.y, colorId: normColor });
            changed += 1;
          }
          continue;
        }
        if (curMap.size >= maxCells) {
          hitLimit = true;
          break;
        }
        if (!next) next = editableSelection(prev);
        next.set(k, { x: c.x, y: c.y, colorId: normColor });
        changed += 1;
      }
      if (next) {
        publishSelection(next);
      }
      if (hitLimit && notifyLimit) {
        addToast(`複数選択は最大 ${maxCells} マスまでです`, 'info');
      }
      return changed;
    },
    [addToast, buffersRef, editableSelection, publishSelection, stateRef]
  );

  const runningRemoval = useRef<ReturnType<typeof batchRemoval> | null>(null);
  const removeMultiSelectCells = useCallback(
    (cells: MultiSelectCell[]): number => {
      if (multiSelectRunningRef.current && runningRemoval.current) {
        const removed = runningRemoval.current(cells);
        if (removed) requestOverlayRedraw();
        return removed;
      }
      const bw = stateRef.current.boardWidth;
      const bh = stateRef.current.boardHeight;
      const prev = multiSelectCellsRef.current;
      if (prev.size === 0) return 0;
      let next: Map<number, MultiSelectCell> | null = null;
      let removed = 0;
      for (const c of cells) {
        if (c.x < 0 || c.y < 0 || c.x >= bw || c.y >= bh) continue;
        const k = cellKey(c.x, c.y, bw);
        if (!(next ?? prev).has(k)) continue;
        if (!next) next = editableSelection(prev);
        next.delete(k);
        removed += 1;
      }
      if (next) {
        publishSelection(next);
      }
      return removed;
    },
    [editableSelection, publishSelection, stateRef]
  );
  removeMultiSelectCellsRef.current = removeMultiSelectCells;

  const restoreMultiSelectCells = useCallback(
    (cells: MultiSelectCell[]): number => {
      if (cells.length === 0) return 0;
      const bw = stateRef.current.boardWidth;
      const bh = stateRef.current.boardHeight;
      const prev = multiSelectCellsRef.current;
      let next: Map<number, MultiSelectCell> | null = null;
      let restored = 0;
      for (const c of cells) {
        if (c.x < 0 || c.y < 0 || c.x >= bw || c.y >= bh) continue;
        const k = cellKey(c.x, c.y, bw);
        if ((next ?? prev).has(k)) continue;
        if (!next) next = new Map(prev);
        next.set(k, {
          x: c.x,
          y: c.y,
          ...(c.colorId !== undefined ? { colorId: c.colorId } : {}),
        });
        restored += 1;
      }
      if (next) {
        multiSelectCellsRef.current = next;
        invalidateMultiSelectPlan();
        setMultiSelectCells(next);
        requestOverlayRedraw();
      }
      return restored;
    },
    [invalidateMultiSelectPlan, requestOverlayRedraw, stateRef]
  );
  restoreMultiSelectCellsRef.current = restoreMultiSelectCells;

  const removeSkippedFromMultiSelect = useCallback(() => {
    if (multiSelectPlanPendingRef.current || multiSelectRunningRef.current) return;
    const skipped = multiSelectPlanRef.current?.skipped;
    if (!skipped || skipped.length === 0) return;
    const removed = removeMultiSelectCells(skipped.map((s) => ({ x: s.x, y: s.y })));
    if (removed > 0) {
      addToast(`塗れないマス ${removed} 件を選択から解除しました`, 'info');
    }
  }, [addToast, removeMultiSelectCells]);

  const applyCurrentPaintColorToAllMultiSelect = useCallback(() => {
    if (multiSelectRunningRef.current) return;
    const cur = stateRef.current;
    if (cur.actionMode !== 0 || !cur.user?.permissions.can_recolor) return;
    const prev = multiSelectCellsRef.current;
    if (prev.size === 0) return;
    const effColor = cur.paintColorId;
    let next: Map<number, MultiSelectCell> | null = null;
    for (const [k, cell] of prev.entries()) {
      const prevColor = typeof cell.colorId === 'number' ? cell.colorId : null;
      if (prevColor !== effColor) {
        if (!next) next = new Map(prev);
        next.set(k, { x: cell.x, y: cell.y, colorId: effColor });
      }
    }
    if (next) {
      multiSelectCellsRef.current = next;
      invalidateMultiSelectPlan();
      setMultiSelectCells(next);
      requestOverlayRedraw();
      playSelectSound();
      addToast(
        effColor !== null
          ? `選択中の ${next.size} マスに色 #${effColor} を反映しました`
          : `選択中の ${next.size} マスを勢力色に戻しました`,
        'info'
      );
    } else {
      addToast('すべての選択中マスはすでに同じ色です', 'info');
    }
  }, [addToast, invalidateMultiSelectPlan, requestOverlayRedraw, stateRef]);

  const clearMultiSelectCells = useCallback(() => {
    if (multiSelectRunningRef.current) return;
    if (multiSelectPlanTimerRef.current !== null) {
      window.clearTimeout(multiSelectPlanTimerRef.current);
      multiSelectPlanTimerRef.current = null;
    }
    multiSelectPlanQueuedAtRef.current = null;
    multiSelectInputVersionRef.current += 1;
    multiSelectSelectionGenRef.current += 1;
    unknownBatchCellsRef.current.clear();
    multiSelectPlanVersionRef.current = -1;
    pendingStartRef.current = null;
    multiSelectPlanReqIdRef.current += 1;
    multiSelectRectDragRef.current = null;
    multiSelectCellStrokeRef.current = null;
    logicWorkerRef.current?.postMessage({ type: 'cancelMultiSelectPlan' });
    const empty = new Map<number, MultiSelectCell>();
    multiSelectCellsRef.current = empty;
    setMultiSelectCells(empty);
    multiSelectPlanRef.current = null;
    setMultiSelectPlan(null);
    multiSelectPlanPendingRef.current = false;
    setMultiSelectPlanPending(false);
    setPendingBatchWar(null);
    requestOverlayRedraw();
  }, [logicWorkerRef, requestOverlayRedraw]);

  const exitMultiSelectMode = useCallback(() => {
    multiSelectCancelRef.current = true;
    if (multiSelectCancelWakeRef.current) {
      multiSelectCancelWakeRef.current();
      multiSelectCancelWakeRef.current = null;
    }
    if (multiSelectPlanTimerRef.current !== null) {
      window.clearTimeout(multiSelectPlanTimerRef.current);
      multiSelectPlanTimerRef.current = null;
    }
    multiSelectPlanQueuedAtRef.current = null;
    multiSelectInputVersionRef.current += 1;
    multiSelectSelectionGenRef.current += 1;
    unknownBatchCellsRef.current.clear();
    multiSelectPlanVersionRef.current = -1;
    pendingStartRef.current = null;
    multiSelectPlanReqIdRef.current += 1;
    multiSelectRectDragRef.current = null;
    multiSelectCellStrokeRef.current = null;
    multiSelectSpacePanRef.current = false;
    setMultiSelectSpacePan(false);
    multiSelectActiveRef.current = false;
    setMultiSelectActive(false);
    logicWorkerRef.current?.postMessage({ type: 'cancelMultiSelectPlan' });
    const empty = new Map<number, MultiSelectCell>();
    multiSelectCellsRef.current = empty;
    setMultiSelectCells(empty);
    multiSelectPlanRef.current = null;
    setMultiSelectPlan(null);
    multiSelectPlanPendingRef.current = false;
    setMultiSelectPlanPending(false);
    setPendingBatchWar(null);
    multiSelectCurrentCellRef.current = null;
    setMultiSelectProgress(null);
    setPaintPaletteOpen(false);
    requestOverlayRedraw();
  }, [logicWorkerRef, requestOverlayRedraw, setPaintPaletteOpen]);
  exitMultiSelectModeRef.current = exitMultiSelectMode;

  const enterMultiSelectMode = useCallback(() => {
    const cur = stateRef.current;
    if (!cur.user) {
      addToast('複数選択を使うにはログインが必要です', 'info');
      setModal('auth');
      return;
    }
    if (cur.user.faction_id <= 0) {
      addToast('先に勢力を設立または勢力へ参加してください', 'info');
      setModal('faction');
      return;
    }
    if (cur.season.phase !== 'active') {
      addToast(
        cur.season.phase === 'preparation'
          ? '準備フェーズ中は複数選択を実行できません'
          : '凍結フェーズ中は複数選択を実行できません',
        'info'
      );
      return;
    }
    if (timelapseModeRef.current) return;
    if (autoPaintEditActiveRef.current) {
      resetAutoPaintEditSession();
    }
    setSelectedCell(null);
    selectedInfoRef.current = null;
    notifyInspectListeners();
    setEyedropperActive(false);
    setPaintPaletteOpen(false);
    if (multiSelectToolRef.current === 'pan' || multiSelectToolRef.current === 'rect-remove') {
      multiSelectToolRef.current = 'cell';
      setMultiSelectTool('cell');
    }
    multiSelectActiveRef.current = true;
    setMultiSelectActive(true);
    requestOverlayRedraw();
  }, [
    addToast,
    autoPaintEditActiveRef,
    notifyInspectListeners,
    requestOverlayRedraw,
    resetAutoPaintEditSession,
    selectedInfoRef,
    setEyedropperActive,
    setModal,
    setPaintPaletteOpen,
    setSelectedCell,
    stateRef,
    timelapseModeRef,
  ]);

  useEffect(() => {
    if (!multiSelectActive) return;
    if (!user || user.faction_id <= 0 || seasonPhase !== 'active') {
      exitMultiSelectMode();
    }
  }, [multiSelectActive, user, seasonPhase, exitMultiSelectMode]);

  useEffect(() => {
    if (actionMode !== 0 || multiSelectRunning || !user?.permissions.can_recolor) {
      setPaintPaletteOpen(false);
    }
    if (actionMode === 0 && !user?.permissions.can_recolor) {
      setEyedropperActive(false);
    }
    if (!user?.permissions.can_recolor && !multiSelectRunningRef.current) {
      const prev = multiSelectCellsRef.current;
      if (prev.size > 0) {
        let next: Map<number, MultiSelectCell> | null = null;
        for (const [k, cell] of prev.entries()) {
          if (typeof cell.colorId === 'number') {
            if (!next) next = new Map(prev);
            next.set(k, { x: cell.x, y: cell.y, colorId: null });
          }
        }
        if (next) {
          multiSelectCellsRef.current = next;
          setMultiSelectCells(next);
          requestOverlayRedraw();
        }
      }
    }
  }, [
    actionMode,
    multiSelectRunning,
    user?.permissions.can_recolor,
    requestOverlayRedraw,
    setEyedropperActive,
    setPaintPaletteOpen,
  ]);

  const readLiveCellForBatch = useCallback(
    (
      x: number,
      y: number,
      myFactionId: number,
      batchOwnedKeys?: Set<number>,
      pendingReflectKeys?: Set<number>,
      pendingReflectCoresBySource?: Map<number, Array<{ x: number; y: number }>>,
      batchExpectedLayerByKey?: Map<number, number>
    ): (LiveBatchCellSnapshot & { hasPendingBatchAdjacent: boolean }) | null =>
      readLiveCellFromBuffers(
        buffersRef.current,
        x,
        y,
        myFactionId,
        batchOwnedKeys,
        pendingReflectKeys,
        pendingReflectCoresBySource,
        batchExpectedLayerByKey,
        resolveSupport(stateRef.current.diplomacy, myFactionId, stateRef.current.singleSupport)
      ),
    [buffersRef, stateRef]
  );

  const runMultiSelectBatch = useCallback(
    function start(
      plan: MultiSelectPlan,
      opts: {
        mode: ActionMode;
        colorId: number;
        approvedWarFactionIds: ReadonlySet<number>;
        expectedActor?: BatchWarActor;
        approvedWarScopes?: ReadonlyMap<number, import('../shared/diplomacy').WarScope>;
      }
    ): Promise<void> {
      if (guardGlContextAction(glContextStatusRef?.current, addToast)) return Promise.resolve();
      if ((boardSyncedRef && !boardSyncedRef.current) || !readyForPlan(opts.mode)) {
        addToast('盤面を同期中です。同期完了後に再度お試しください', 'info');
        return Promise.resolve();
      }
      if (
        multiSelectRectDragRef.current?.active ||
        multiSelectCellStrokeRef.current?.active ||
        multiSelectPlanPendingRef.current ||
        multiSelectPlanVersionRef.current !== multiSelectInputVersionRef.current
      ) {
        return Promise.resolve();
      }
      if (opts.mode === 2 && !currentDevelopmentPlan(plan)) {
        scheduleMultiSelectPlan();
        return Promise.resolve();
      }
      if (approvedRulesRef.current !== planRulesKey(stateRef.current.season)) {
        invalidateMultiSelectPlan(false);
        scheduleMultiSelectPlan();
        addToast('設定が変更されました。新しい見積もりを確認してください', 'info');
        return Promise.resolve();
      }
      if (opts.mode === 0) {
        const displayed = multiSelectPlanRef.current;
        if (!displayed || displayed.skipped.length || !multiSelectActiveRef.current ||
            multiSelectRunningRef.current || timelapseModeRef.current) return Promise.resolve();
        const withoutWar = displayed.warTargets.length > 0 && opts.approvedWarFactionIds.size === 0;
        const approved = withoutWar ? displayed.withoutWar : displayed;
        if (!approved || approved.executable !== plan.executable || approved.totalCostAp !== plan.totalCostAp ||
            (withoutWar && displayed.withoutWar?.blockedCount) ||
            (!withoutWar && !sameBatchWarTargets(opts.approvedWarFactionIds, displayed.warTargets))) {
          return Promise.resolve();
        }
        const waiting = validatedRequestRef.current !== multiSelectPlanReqIdRef.current;
        if (wsConnectedRef.current && (waiting || !validatedGenerationRef.current())) {
          if (!waiting) scheduleMultiSelectPlan();
          // 実行経路を問わず一度だけ保留。選択変更・失敗時は破棄し、旧応答では再開しない。
          const stillCurrent = captureGeneration(false);
          pendingStartRef.current = latest => {
            if (!stillCurrent() || !wsConnectedRef.current || !validatedGenerationRef.current()) return;
            const next = withoutWar ? latest.withoutWar : latest;
            if (!next || latest.skipped.length || (withoutWar && latest.withoutWar?.blockedCount) ||
                latest.targetLayers !== displayed.targetLayers ||
                next.totalCostAp !== plan.totalCostAp ||
                JSON.stringify(latest.warTargets) !== JSON.stringify(displayed.warTargets) ||
                JSON.stringify(next.executable) !== JSON.stringify(plan.executable)) {
              addToast('塗れるマスや費用が変わりました。新しい見積もりを確認してください', 'info');
              return;
            }
            void start(withoutWar ? { ...latest, ...next, warTargets: [] } : latest, opts);
          };
          return Promise.resolve();
        }
      }
      if (multiSelectRunningRef.current) return Promise.resolve();
      const removeConfirmed = batchRemoval(
        multiSelectCellsRef, multiSelectSelectionGenRef, stateRef.current.boardWidth,
        setMultiSelectCells, invalidateMultiSelectPlan
      );
      runningRemoval.current = removeConfirmed;
      return executeMultiSelectBatch(
        {
          buffersRef,
          encirclementTicksMapRef,
          netWorkerRef,
          glContextStatusRef,
          glContextLossSeqRef,
          stateRef,
          wsConnectedRef,
          boardSyncedRef,
          boardSyncConnSeqRef,
          wsGenRef,
          wsConnIdRef,
          wsSessionIdentityRef,
          sentActionQueueRef,
          nextActionIdRef,
          nextBatchIdRef,
          batchActionWaitersRef,
          timelapseModeRef,
          unmountedRef,
          multiSelectActiveRef,
          multiSelectRunningRef,
          multiSelectCancelRef,
          multiSelectCancelWakeRef,
          multiSelectCurrentCellRef,
          multiSelectCellsRef,
          multiSelectSelectionGenRef,
          unknownBatchCellsRef,
          setMultiSelectRunning,
          setMultiSelectProgress,
          setPendingBatchWar,
          addToast,
          requestOverlayRedraw,
          refreshFactionsNow,
          removeMultiSelectCells: removeConfirmed,
          scheduleMultiSelectPlan,
          onEncirclementBatchEnded: (endedBatchId, endedWsGen, endedWsConnId) => {
            if (batchDiscountDebtTimerRef.current !== null) {
              window.clearTimeout(batchDiscountDebtTimerRef.current);
              batchDiscountDebtTimerRef.current = null;
            }
            if (batchDiscountPendingRecoveryTimerRef.current !== null) {
              window.clearTimeout(batchDiscountPendingRecoveryTimerRef.current);
              batchDiscountPendingRecoveryTimerRef.current = null;
            }
            batchEndRecoveryStateRef.current = null;
            discountDebtVersionRef.current += 1;
            batchDiscountDebtRef.current = {
              ...batchDiscountDebtRef.current,
              known: false,
              pendingBatchEnd: {
                wsGen: endedWsGen,
                batchId: endedBatchId,
                wsConnId: endedWsConnId ?? null,
                versionAtEnd: discountDebtVersionRef.current,
                endedAtMs: Date.now(),
              },
            };
            scheduleBatchEndRecovery(endedBatchId, endedWsGen, 3_000);
          },
        },
        plan,
        opts
      ).finally(() => {
        if (runningRemoval.current === removeConfirmed) runningRemoval.current = null;
      });
    },
    [
      addToast,
      buffersRef,
      encirclementTicksMapRef,
      glContextStatusRef,
      glContextLossSeqRef,
      netWorkerRef,
      nextActionIdRef,
      refreshFactionsNow,
      requestOverlayRedraw,
      scheduleMultiSelectPlan,
      invalidateMultiSelectPlan,
      captureGeneration,
      scheduleBatchEndRecovery,
      sentActionQueueRef,
      stateRef,
      timelapseModeRef,
      unmountedRef,
      wsConnectedRef,
      boardSyncedRef,
      boardSyncConnSeqRef,
      wsGenRef,
      wsConnIdRef,
      wsSessionIdentityRef,
    ]
  );

  const handleRequestExecuteMultiSelect = useCallback(() => {
    if (guardGlContextAction(glContextStatusRef?.current, addToast)) return;
    if ((boardSyncedRef && !boardSyncedRef.current) || !readyForPlan(stateRef.current.actionMode)) {
      addToast('盤面を同期中です。同期完了後に再度お試しください', 'info');
      return;
    }
    if (multiSelectRectDragRef.current?.active || multiSelectCellStrokeRef.current?.active) {
      return;
    }
    if (multiSelectRunningRef.current || multiSelectPlanPendingRef.current) return;
    if (multiSelectPlanVersionRef.current !== multiSelectInputVersionRef.current) {
      return;
    }
    const plan = multiSelectPlanRef.current;
    // Worker 応答から再描画までの間に、新しい金額を未表示のまま承認しない。
    if (plan !== renderedPlanRef.current) return;
    const cur = stateRef.current;
    if (!plan || plan.executable.length === 0) {
      addToast('実行可能なマスがありません', 'info');
      return;
    }
    if (cur.actionMode === 0 || cur.actionMode === 2) {
      const hasUnknownOutcomeCell = plan.executable.some((item) => {
        const coordKey = `${item.x},${item.y}`;
        if (unknownBatchCellsRef.current.has(coordKey)) return true;
        return sentActionQueueRef.current.some(
          (q) =>
            q.wasBatch &&
            q.mode !== 1 &&
            (q.timedOut || q.batchActionId === undefined) &&
            q.x === item.x &&
            q.y === item.y
        );
      });
      if (hasUnknownOutcomeCell) {
        addToast(
          '送信済みで結果未確定のマスが含まれています。応答または盤面再同期後に再実行してください',
          'info'
        );
        return;
      }
    }
    if (cur.actionMode === 0 && plan.skipped.length > 0) {
      const reasons = Array.from(new Set(plan.skipped.map((s) => s.reason)))
        .slice(0, 2)
        .join(' / ');
      addToast(
        `塗れないマスが ${plan.skipped.length} 件含まれているため実行できません（${reasons}）`,
        'error'
      );
      return;
    }
    const available = cur.user?.ap ?? 0;
    const canRunWithoutWarOnly =
      cur.actionMode === 0 &&
      plan.warTargets.length > 0 &&
      Boolean(
        plan.withoutWar &&
          plan.withoutWar.executable.length > 0 &&
          (plan.withoutWar.blockedCount ?? 0) === 0 &&
          plan.withoutWar.totalCostAp <= available
      );
    if (
      (cur.actionMode === 0 || cur.actionMode === 2) &&
      plan.totalCostAp > available &&
      !canRunWithoutWarOnly
    ) {
      addToast(
        `APが不足しているため実行できません（必要: ${plan.totalCostAp} AP / 保有: ${available} AP）`,
        'error'
      );
      return;
    }
    if (cur.actionMode === 0 && plan.warTargets.length > 0) {
      if (!cur.user || cur.user.faction_id <= 0) return;
      setPendingBatchWar({
        factionIds: batchWarTargetIds(plan.warTargets),
        revision: 0,
        mode: cur.actionMode,
        colorId: cur.selectedColorId,
        userId: cur.user.id,
        logoutId: cur.user.logout_id,
        factionId: cur.user.faction_id,
      });
      return;
    }
    void runMultiSelectBatch(plan, {
      mode: cur.actionMode,
      colorId: cur.selectedColorId,
      approvedWarFactionIds: new Set(),
      ...(cur.user
        ? {
            expectedActor: {
              userId: cur.user.id,
              logoutId: cur.user.logout_id,
              factionId: cur.user.faction_id,
            },
          }
        : {}),
    });
  }, [addToast, boardSyncedRef, glContextStatusRef, runMultiSelectBatch, stateRef]);

  useEffect(() => {
    if (!pendingBatchWar) return;
    if (
      !multiSelectActive ||
      multiSelectRunning ||
      timelapseMode ||
      actionMode !== pendingBatchWar.mode ||
      !sameBatchWarActor(pendingBatchWar, user) ||
      (!multiSelectPlanPending && (!multiSelectPlan || multiSelectPlan.skipped.length > 0 || multiSelectPlan.warTargets.length === 0))
    ) {
      setPendingBatchWar(null);
    } else if (!multiSelectPlanPending && multiSelectPlan &&
        !sameBatchWarTargets(pendingBatchWar.factionIds, multiSelectPlan.warTargets)) {
      const factionIds = batchWarTargetIds(multiSelectPlan.warTargets);
      setPendingBatchWar(prev => prev === pendingBatchWar
        ? { ...prev, factionIds, revision: prev.revision + 1 }
        : prev);
    }
  }, [
    pendingBatchWar,
    multiSelectActive,
    multiSelectRunning,
    timelapseMode,
    actionMode,
    user,
    multiSelectPlanPending,
    multiSelectPlan,
  ]);

  const handleCancelMultiSelectRun = useCallback(() => {
    if (!multiSelectRunningRef.current) return;
    multiSelectCancelRef.current = true;
    setMultiSelectProgress((prev) => (prev ? { ...prev, canceling: true } : prev));
    if (multiSelectCancelWakeRef.current) {
      multiSelectCancelWakeRef.current();
      multiSelectCancelWakeRef.current = null;
    }
  }, []);

  const singleClickEncStateRef = useRef<BatchEncirclementCacheState>({
    scratchCopy: undefined,
    cache: undefined,
    cacheSeq: -1,
  });

  const idleTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const releaseClickCache = useCallback(() => {
    clearTimeout(idleTimer.current);
    singleClickEncStateRef.current = { cacheSeq: -1, cache: undefined, scratchCopy: undefined };
  }, []);
  useEffect(() => releaseClickCache, [
    releaseClickCache, timelapseMode, stateRef.current.boardWidth, stateRef.current.boardHeight,
  ]);

  const checkLiveOverseasCoastalAccess = useCallback(
    (x: number, y: number, myFactionId: number, targetFactionId: number): boolean | null => {
      const bufs = buffersRef.current;
      if (!bufs || myFactionId <= 0) return false;
      const bw = bufs.boardWidth;
      const bh = bufs.boardHeight;
      if (bw <= 0 || bh <= 0 || x < 0 || y < 0 || x >= bw || y >= bh) return false;
      clearTimeout(idleTimer.current);
      idleTimer.current = setTimeout(releaseClickCache, 30_000);
      const res = checkLiveOverseasCoastalAccessForBatch(
        bufs,
        bw,
        x,
        y,
        myFactionId,
        singleClickEncStateRef.current,
        undefined,
        bh,
        resolveSupport(stateRef.current.diplomacy, myFactionId, stateRef.current.singleSupport)?.allies[targetFactionId]
      );
      return res.ok ? res.accessible : null;
    },
    [buffersRef, stateRef, releaseClickCache]
  );

  return {
    multiSelectActive,
    multiSelectActiveRef,
    multiSelectTool,
    setMultiSelectTool,
    multiSelectToolRef,
    multiSelectTargetLayers,
    setMultiSelectTargetLayers,
    multiSelectTargetLayersRef,
    multiSelectCells,
    setMultiSelectCells,
    multiSelectCellsRef,
    multiSelectSelectionGenRef,
    multiSelectPlan,
    multiSelectPlanRef,
    multiSelectPlanPending,
    multiSelectPlanPendingRef,
    multiSelectRectDragRef,
    multiSelectCellStrokeRef,
    multiSelectSpacePan,
    setMultiSelectSpacePan,
    multiSelectSpacePanRef,
    multiSelectRunning,
    multiSelectRunningRef,
    multiSelectProgress,
    multiSelectCurrentCellRef,
    pendingBatchWar,
    setPendingBatchWar,
    batchActionWaitersRef,
    rejectAllBatchWaitersRef,
    scheduleMultiSelectPlanRef,
    updateBatchDiscountDebtRef,
    resetBatchDiscountDebtRef,
    onBatchEndSendFailedRef,
    removeMultiSelectCellsRef,
    restoreMultiSelectCellsRef,
    unknownBatchCellsRef,
    exitMultiSelectModeRef,
    applyMultiSelectPlanResult,
    applyMultiSelectPlanFailed,
    invalidateMultiSelectPlan,
    addMultiSelectCells,
    removeMultiSelectCells,
    removeSkippedFromMultiSelect,
    applyCurrentPaintColorToAllMultiSelect,
    clearMultiSelectCells,
    exitMultiSelectMode,
    enterMultiSelectMode,
    readLiveCellForBatch,
    checkLiveOverseasCoastalAccess,
    runMultiSelectBatch,
    handleRequestExecuteMultiSelect,
    handleCancelMultiSelectRun,
  };
}

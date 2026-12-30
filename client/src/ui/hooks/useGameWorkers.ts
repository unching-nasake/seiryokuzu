import { inspectContexts } from './gameWorkers/inspectSync';
import { level, restoreSupply, watchLevel } from '../mapEffects';
import { useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { BoardGLRenderer, subscribeReducedMotion } from '../../renderer/glRenderer';
import {
  DEFAULT_BOARD_SIZE,
  CELL_BYTES,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  MAX_LAYERS,
  OverlayMode,
} from '../../shared/protocol';
import { sabTrySnapshotRead, captureBoardId, createBoardBuffers, isLiveBoardBufferReady, MAX_BOARD_SIZE } from '../../shared/sab';
import {
  buildSiegeSoundKey,
  playEncirclementSound,
  playSharedEffectSound,
} from '../../shared/sound';
import {
  resolveTimelapseAlliancesForFrame,
  resolveTimelapseFactionsForFrame,
} from '../../shared/timelapse';
import { loadBoolPref, resolveEffectiveOverlayMode } from '../appHelpers';
import {
  areSpansVisibleInCamera,
  diffActiveEncirclementTransitions,
  diffEncirclementTransitions,
  getCachedActiveSiegeClusters,
  getCachedSiegeClusters,
  SiegeFxItem,
} from '../siegeEffects';
import { createEncirclementSyncController } from './gameWorkers/encirclementSync';
import {
  createLogicWorkerMessageHandler,
  createScheduleLabelRecompute,
} from './gameWorkers/logicWorkerHandler';
import {
  createNetWorkerMessageHandler,
  createServerEventDispatcher,
} from './gameWorkers/netWorkerHandler';
import { attachOverlayBridge } from './gameWorkers/overlayBridge';
import { GlContextStatus } from './glContextGuard';
import { UseGameWorkersParams } from './gameWorkers/types';
import {
  buildFactionNamesMap,
  syncRendererFactionMetadata,
  useRendererDisplaySync,
} from './gameWorkers/useRendererDisplaySync';

export { reconcileSabDirtyRectEncirclement } from './gameWorkers/encirclementSync';
export type { UseGameWorkersParams } from './gameWorkers/types';

const EMPTY_WAR_SET = new Set<number>();

/**
 * WebGL2 レンダラー・Network/Logic Worker 初期化、盤面再確保、ラベル再計算、2D オーバーレイ描画を統合管理するフック
 */
export function useGameWorkers(params: UseGameWorkersParams) {
  const {
    canvasRef,
    labelCanvasRef,
    labelCtxRef,
    rendererRef,
    glContextStatusRef: externalGlContextStatusRef,
    glContextLossSeqRef,
    liveViewGenRef,
    onGlContextLostRef,
    buffersRef,
    encirclementTicksMapRef,
    encirclementActiveMapRef: externalEncirclementActiveMapRef,
    encirclementVersionRef: externalEncirclementVersionRef,
    netWorkerRef,
    logicWorkerRef,
    stateRef,
    user,
    factions,
    myWarSet,
    myTruceSet,
    alliances,
    protectorates,
    pinnedFactionId,
    modal,
    unmountedRef,
    wsGenRef,
    bufferGenRef,
    labelGenRef,
    nextInspectReqIdRef,
    hoverInspectReqIdRef,
    hoverInspectFailedRef,
    selectInspectReqIdRef,
    pendingWarInspectReqIdRef,
    pendingWarRef,
    hoverInfoRef,
    selectedInfoRef,
    factionLabelsRef,
    labelDirtyRef,
    boardLabelVersionRef,
    labelRecomputeInFlightRef,
    labelFailRetryCountRef,
    pendingFocusFactionRef,
    focusFactionAnchorRef,
    refreshActiveInspectRef,
    clearScheduledLabelRecomputeRef,
    clearLabelFailRetryRef,
    reallocateForBoardSizeRef,
    onBeforeEnterTimelapseRef,
    requestOverlayRedrawRef,
    fxListRef,
    siegeFxListRef: externalSiegeFxListRef,
    reducedMotionRef,
    boardSummaryTimerRef,
    pendingUserEventsRef,
    processServerEventRef,
    rejectAllBatchWaitersRef,
    scheduleMultiSelectPlanRef,
    exitMultiSelectModeRef,
    multiSelectActiveRef,
    multiSelectCellsRef,
    multiSelectPlanRef,
    multiSelectCurrentCellRef,
    multiSelectRectDragRef,
    applyMultiSelectPlanResult,
    applyMultiSelectPlanFailed,
    timelapseMode,
    timelapseFactions,
    timelapseAllianceHistory = [],
    timelapseDiplomacySnapshots = [],
    showTimelapseWarLines = false,
    timelapseWars,
    timelapseProtectorates,
    timelapseDisplayedFrameId,
    timelapseModeRef,
    timelapseCacheRef,
    lastTimelapseFrameIdRef,
    inFlightTimelapseLabelsRef,
    lastTimelapseGpuRef,
    resolveTimelapseLabelWaiter,
    requestTimelapseLabels,
    cleanupTimelapseOnUnmount,
    setGlPlaybackReady,
    showAutoPaintTargets,
    showAutoPaintTargetsRef,
    autoPaintEditActive,
    autoPaintEditActiveRef,
    autoPaintEditTool,
    autoPaintEditToolRef,
    autoPaintDraft,
    autoPaintDraftRef,
    autoPaintBrushColorRef,
    autoPaintSelectedRectIndex,
    autoPaintSelectedRectIndexRef,
    autoPaintRectTransformRef,
    autoPaintRectDragRef,
    autoPaintCellStrokeRef,
    autoPaintEditFromModalRef,
    autoPaintSpacePanRef,
    setAutoPaintSpacePan,
    setAutoPaintHoverHandle,
    setAutoPaintEditActive,
    showFactionNamesRef,
    resetAutoPaintEditSession,
    cessionEditActiveRef,
    cessionEditDirectionRef,
    cessionTargetFactionIdRef,
    cessionSelectedSpansRef,
    cessionIsAnnexationRef,
    cessionRectDragRef,
    cessionPreviewRef,
    ceasefirePreviewRef,
    abandonEditActiveRef,
    abandonSelectedSpansRef,
    abandonRectDragRef,
    resetCessionStateRef,
    highlightedLogArea,
    highlightedLogAreaRef,
    factionSpawnPickActiveRef,
    setFactionSpawnPickActive,
    setFactionSpawnCell,
    setFactionCreateDraft,
    seasonMaxLayers,
    seasonMaxDevelopment,
    seasonAssimilationRequiredTicks,
    closeActiveBrowserNotifs,
    clearSelfAcceptCeasefireEntries,
    clearNotifReconnectTimer,
    refreshMetadata,
    cancelPendingMetadataRefresh,
    clearUserInitRetry,
    cleanupMetadataRetryTimer,
    buildWsUrl,
    clearHoverState,
    notifyInspectListeners,
    notifyMinimapListeners,
    addToast,
    setBoardWidth,
    setBoardHeight,
    setBoardLoaded,
    setSelectedCell,
    setPendingWar,
    setPendingBatchWar,
    setPendingJoinFactionId,
    setPinnedFactionId,
  } = params;

  const [overlayMode, setOverlayMode] = useState<OverlayMode>(0);
  const [showCoreMarker, setShowCoreMarker] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_show_core_marker', true)
  );
  const [showBorders, setShowBorders] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_show_borders', true)
  );
  const [showFactionNames, setShowFactionNames] = useState<boolean>(() =>
    loadBoolPref('seiryokuzu_show_faction_names', true)
  );
  showFactionNamesRef.current = showFactionNames;
  const [showGrid, setShowGrid] = useState<boolean>(() => loadBoolPref('seiryokuzu_show_grid', true));

  const [glError, setGlError] = useState<string | null>(null);
  const [workerStartupError, setWorkerStartupError] = useState<string | null>(null);
  const [glContextStatus, setGlContextStatus] = useState<GlContextStatus>('ok');
  const internalGlContextStatusRef = useRef<GlContextStatus>('ok');
  const glContextStatusRef = externalGlContextStatusRef ?? internalGlContextStatusRef;

  const labelsStaleRef = useRef(false);
  const acceptedLabelVersionRef = useRef<number | null>(null);
  const inFlightLabelBoardVersionRef = useRef(0);
  const recomputeTimerRef = useRef<number | null>(null);
  const recomputeFirstPendingAtRef = useRef<number | null>(null);
  const labelFailRetryTimerRef = useRef<number | null>(null);
  const initialUrlFocusedRef = useRef(false);
  const inspectRefreshTimerRef = useRef<number | null>(null);
  const inspectRefreshLastAtRef = useRef(0);
  const inspectFailRetryTimersRef = useRef<{ hover: number | null; selected: number | null }>({
    hover: null,
    selected: null,
  });
  const inspectFailRetryCountsRef = useRef<{ hover: number; selected: number }>({
    hover: 0,
    selected: 0,
  });

  const clearInspectFailRetries = useCallback(() => {
    const timers = inspectFailRetryTimersRef.current;
    if (timers.hover !== null) {
      window.clearTimeout(timers.hover);
      timers.hover = null;
    }
    if (timers.selected !== null) {
      window.clearTimeout(timers.selected);
      timers.selected = null;
    }
    inspectFailRetryCountsRef.current.hover = 0;
    inspectFailRetryCountsRef.current.selected = 0;
  }, []);

  const clearScheduledInspectRefresh = useCallback(() => {
    if (inspectRefreshTimerRef.current !== null) {
      window.clearTimeout(inspectRefreshTimerRef.current);
      inspectRefreshTimerRef.current = null;
    }
  }, []);

  const scheduleActiveInspectRefresh = useCallback(() => {
    const now = Date.now();
    const elapsed = now - inspectRefreshLastAtRef.current;
    if (elapsed >= 100 && inspectRefreshTimerRef.current === null) {
      inspectRefreshLastAtRef.current = now;
      refreshActiveInspectRef.current();
      return;
    }
    if (inspectRefreshTimerRef.current !== null) return;
    const waitMs = Math.max(16, 100 - elapsed);
    inspectRefreshTimerRef.current = window.setTimeout(() => {
      inspectRefreshTimerRef.current = null;
      if (unmountedRef.current) return;
      inspectRefreshLastAtRef.current = Date.now();
      refreshActiveInspectRef.current();
    }, waitMs);
  }, [refreshActiveInspectRef, unmountedRef]);

  const fallbackEncirclementVersionRef = useRef(0);
  const encirclementVersionRef = externalEncirclementVersionRef ?? fallbackEncirclementVersionRef;
  const fallbackEncirclementActiveMapRef = useRef<Map<number, number>>(new Map());
  const encirclementActiveMapRef =
    externalEncirclementActiveMapRef ?? fallbackEncirclementActiveMapRef;
  const supplyCutTicksMapRef = useRef<Map<number, { ownerFactionId: number; ticks: number }>>(
    new Map()
  );
  const supplyCutAbandonTicksRef = useRef<number>(10);
  const fallbackSiegeFxListRef = useRef<SiegeFxItem[]>([]);
  const siegeFxListRef = externalSiegeFxListRef ?? fallbackSiegeFxListRef;

  const encirclementSyncRef = useRef<ReturnType<typeof createEncirclementSyncController> | null>(
    null
  );
  if (!encirclementSyncRef.current) {
    encirclementSyncRef.current = createEncirclementSyncController({
      encirclementTicksMapRef,
      supplyCutTicksMapRef,
      supplyCutAbandonTicksRef,
      encirclementActiveMapRef,
      encirclementVersionRef,
      logicWorkerRef,
      refreshActiveInspectRef,
      scheduleMultiSelectPlanRef,
      ownsSupplyCell: (idx, owner) => {
        const raw = buffersRef.current?.rawCells;
        const off = idx * CELL_BYTES;
        return !!raw && !!(raw[off] & 1) && (raw[off + 4] | (raw[off + 5] << 8)) === owner;
      },
      onSupplyRestored: (prev, next, showLabel) => {
        if (!timelapseModeRef.current && buffersRef.current) {
          restoreSupply(fxListRef.current, prev, next, buffersRef.current, performance.now(), showLabel);
          rendererRef.current?.requestRender();
        }
      },
      onEncirclementUpdated: (prevMap, nextMap, isTransition, prevActiveMap, nextActiveMap) => {
        if (isTransition && !timelapseModeRef.current) {
          const cur = stateRef.current;
          const captureTicks =
            cur.season.game_rules?.encirclement_capture_ticks ??
            DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS;
          const useTickMode = nextMap.size > 0 || captureTicks > 0;
          const existingClusters = useTickMode
            ? getCachedSiegeClusters(
                nextMap,
                encirclementVersionRef.current,
                cur.boardWidth,
                cur.boardHeight,
                captureTicks
              )
            : getCachedActiveSiegeClusters(
                nextActiveMap,
                encirclementVersionRef.current,
                cur.boardWidth,
                cur.boardHeight
              );
          const candidates = useTickMode
            ? diffEncirclementTransitions(
                prevMap,
                nextMap,
                cur.boardWidth,
                cur.boardHeight,
                captureTicks,
                performance.now(),
                existingClusters
              )
            : diffActiveEncirclementTransitions(
                prevActiveMap,
                nextActiveMap,
                cur.boardWidth,
                cur.boardHeight,
                performance.now(),
                existingClusters
              );
          // 先行分類の領域が現在の確定盤面でも同じ所有者・形状のときだけ演出する。
          const buf = buffersRef.current;
          const valid = buf && candidates.length && sabTrySnapshotRead(buf.ctrl, () =>
            candidates.filter(item => item.spans.every(([y, left, right]) => {
              for (let x = left; x <= right; x++) {
                const idx = y * buf.boardWidth + x;
                const owner = useTickMode ? nextMap.get(idx)?.ownerFactionId : nextActiveMap?.get(idx);
                const offset = idx * CELL_BYTES;
                if (owner !== item.ownerFactionId || !(buf.rawCells[offset] & 1) ||
                    (buf.rawCells[offset + 4] | (buf.rawCells[offset + 5] << 8)) !== owner) return false;
              }
              return true;
            })), 2);
          const fxItems = valid && valid.ok ? valid.value : [];
          if (fxItems.length > 0) {
            siegeFxListRef.current.push(...fxItems);
            const myFid = cur.user?.faction_id ?? 0;
            const involvesMine = myFid > 0 && fxItems.some(item => item.ownerFactionId === myFid);
            const renderer = rendererRef.current;
            const visibleInCam =
              renderer !== null &&
              (() => {
                const { width, height } = renderer.getCssSize();
                return fxItems.some((item) =>
                  areSpansVisibleInCamera(item.spans, renderer.camera, width, height)
                );
              })();
            if (involvesMine || visibleInCam) {
              const userKey = cur.user?.logout_id ?? cur.user?.id ?? 'guest';
              const seasonId = cur.season?.season_id ?? 0;
              const tickNum = cur.season?.tick_number ?? 'none';
              const fingerprint = JSON.stringify([
                'encirclement',
                userKey,
                seasonId,
                tickNum,
                buildSiegeSoundKey(fxItems),
              ]);
              const wsGen = wsGenRef.current;
              const conn = params.boardSyncConnSeqRef?.current;
              const classification = encirclementVersionRef.current;
              void playSharedEffectSound(
                fingerprint,
                () => playEncirclementSound(),
                {
                  canPlay: () =>
                    !unmountedRef.current && !timelapseModeRef.current && buffersRef.current === buf &&
                    wsGenRef.current === wsGen && params.boardSyncConnSeqRef?.current === conn &&
                    encirclementVersionRef.current === classification &&
                    encirclementTicksMapRef.current === nextMap,
                }
              );
            }
          }
        }
        labelDirtyRef.current = true;
        rendererRef.current?.requestRender();
      },
      unmountedRef,
    });
  }

  const clearScheduledLabelRecompute = useCallback(() => {
    if (recomputeTimerRef.current !== null) {
      window.clearTimeout(recomputeTimerRef.current);
      recomputeTimerRef.current = null;
    }
    recomputeFirstPendingAtRef.current = null;
  }, []);

  const clearLabelFailRetry = useCallback(() => {
    if (labelFailRetryTimerRef.current !== null) {
      window.clearTimeout(labelFailRetryTimerRef.current);
      labelFailRetryTimerRef.current = null;
    }
  }, []);
  clearScheduledLabelRecomputeRef.current = clearScheduledLabelRecompute;
  clearLabelFailRetryRef.current = clearLabelFailRetry;

  /** 指定サイズで共有バッファ・WebGLテクスチャ・Workerを再構成してスナップショット再取得 */
  const reallocateForBoardSize = useCallback(
    (nextWidth: number, nextHeight = nextWidth) => {
      if (
        !Number.isInteger(nextWidth) ||
        !Number.isInteger(nextHeight) ||
        nextWidth < 16 ||
        nextHeight < 16 ||
        nextWidth > MAX_BOARD_SIZE ||
        nextHeight > MAX_BOARD_SIZE
      ) {
        addToast(`不正な盤面サイズを受信しました: ${String(nextWidth)}×${String(nextHeight)}`, 'error');
        return;
      }
      const resetInteractiveState = (reason: string) => {
        clearScheduledLabelRecompute();
        clearLabelFailRetry();
        clearScheduledInspectRefresh();
        clearInspectFailRetries();
        if (hoverInspectFailedRef) hoverInspectFailedRef.current = false;
        labelFailRetryCountRef.current = 0;
        resetAutoPaintEditSession();
        rejectAllBatchWaitersRef.current(reason);
        exitMultiSelectModeRef.current();
        resetCessionStateRef.current();
        factionSpawnPickActiveRef.current = false;
        setFactionSpawnPickActive(false);
        setFactionSpawnCell(null);
        setFactionCreateDraft(null);
        if (params.boardSyncedRef) params.boardSyncedRef.current = false;
        if (params.boardSyncConnSeqRef) params.boardSyncConnSeqRef.current = null;
      };
      // バッファ確保を先に試み、共有/非共有ともに失敗した場合は旧バッファを混ぜず操作を停止して復旧を案内する
      let buffers: ReturnType<typeof createBoardBuffers>;
      try {
        buffers = createBoardBuffers(nextWidth, nextHeight);
      } catch {
        resetInteractiveState('盤面バッファの確保に失敗しました');
        setBoardLoaded(false);
        clearHoverState();
        setSelectedCell(null);
        selectedInfoRef.current = null;
        notifyInspectListeners();
        setPendingWar(null);
        setPendingJoinFactionId(null);
        bufferGenRef.current += 1;
        addToast(
          `盤面サイズ ${nextWidth}×${nextHeight} のメモリ確保に失敗しました。ページを再読み込みしてください。`,
          'error'
        );
        return;
      }
      resetInteractiveState('盤面が再構成されました');
      buffersRef.current = buffers;
      setBoardWidth(nextWidth);
      setBoardHeight(nextHeight);
      setBoardLoaded(false);
      clearHoverState();
      setSelectedCell(null);
      selectedInfoRef.current = null;
      notifyInspectListeners();
      setPendingWar(null);
      setPendingJoinFactionId(null);
      factionLabelsRef.current = [];
      labelDirtyRef.current = true;
      labelsStaleRef.current = false;
      boardLabelVersionRef.current += 1;
      inFlightLabelBoardVersionRef.current = boardLabelVersionRef.current;
      labelRecomputeInFlightRef.current = false;
      pendingFocusFactionRef.current = null;
      rendererRef.current?.requestRender();

      if (logicWorkerRef.current) inspectContexts.delete(logicWorkerRef.current);
      // 再確保前に送信された旧 inspect 応答を無効化する
      const invalidatedReqId = ++nextInspectReqIdRef.current;
      hoverInspectReqIdRef.current = invalidatedReqId;
      selectInspectReqIdRef.current = invalidatedReqId;

      // 同サイズ再確保時でも保留アップロード・復旧済み転送フラグ・選択状態を確実にリセットする
      rendererRef.current?.invalidateRestoreUpload();
      rendererRef.current?.resizeBoard(nextWidth, nextHeight, true);

      if (buffers.sabEnabled) {
        logicWorkerRef.current?.postMessage({
          type: 'init',
          boardWidth: nextWidth,
          boardHeight: nextHeight,
          rawCellsBuffer: buffers.rawCellsBuffer,
          captureId: captureBoardId(buffers),
          devCellsBuffer: buffers.devCellsBuffer,
          ctrlBuffer: buffers.ctrlBuffer,
          skipInitialLabels: true,
        });
      } else {
        // 非 SAB モードでも旧盤面での誤インスペクトを防ぐためバッファ参照をリセットする
        logicWorkerRef.current?.postMessage({
          type: 'init',
          boardWidth: nextWidth,
          boardHeight: nextHeight,
          skipInitialLabels: true,
        });
      }

      const bufferGen = ++bufferGenRef.current;
      encirclementSyncRef.current?.resetForBoardSwap(bufferGen);
      labelGenRef.current++;
      netWorkerRef.current?.postMessage({
        type: 'resizeBuffers',
        boardWidth: nextWidth,
        boardHeight: nextHeight,
        sabEnabled: buffers.sabEnabled,
        rawCellsBuffer: buffers.sabEnabled ? buffers.rawCellsBuffer : undefined,
        gpuTexBuffer: buffers.sabEnabled ? buffers.gpuTexBuffer : undefined,
        devCellsBuffer: buffers.sabEnabled ? buffers.devCellsBuffer : undefined,
        ctrlBuffer: buffers.ctrlBuffer,
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        bufferGen,
      });
      notifyMinimapListeners();
    },
    [
      addToast,
      boardLabelVersionRef,
      bufferGenRef,
      buffersRef,
      clearHoverState,
      clearLabelFailRetry,
      clearScheduledInspectRefresh,
      clearScheduledLabelRecompute,
      exitMultiSelectModeRef,
      factionLabelsRef,
      factionSpawnPickActiveRef,
      hoverInspectReqIdRef,
      labelDirtyRef,
      labelFailRetryCountRef,
      labelGenRef,
      labelRecomputeInFlightRef,
      logicWorkerRef,
      netWorkerRef,
      nextInspectReqIdRef,
      notifyInspectListeners,
      notifyMinimapListeners,
      pendingFocusFactionRef,
      rejectAllBatchWaitersRef,
      rendererRef,
      resetAutoPaintEditSession,
      resetCessionStateRef,
      selectedInfoRef,
      selectInspectReqIdRef,
      setBoardHeight,
      setBoardLoaded,
      setBoardWidth,
      setFactionCreateDraft,
      setFactionSpawnCell,
      setFactionSpawnPickActive,
      setPendingJoinFactionId,
      setPendingWar,
      setSelectedCell,
    ]
  );
  reallocateForBoardSizeRef.current = reallocateForBoardSize;

  const timelapseFactionsRef = useRef(timelapseFactions);
  timelapseFactionsRef.current = timelapseFactions;
  const timelapseAllianceHistoryRef = useRef(timelapseAllianceHistory);
  timelapseAllianceHistoryRef.current = timelapseAllianceHistory;
  const timelapseDiplomacySnapshotsRef = useRef(timelapseDiplomacySnapshots);
  timelapseDiplomacySnapshotsRef.current = timelapseDiplomacySnapshots;
  const liveFactions = params.displayFactions ?? factions;
  const liveFactionsRef = useRef(liveFactions);
  liveFactionsRef.current = liveFactions;
  const liveMapRef = useRef(params.displayMap);
  liveMapRef.current = params.displayMap;

  const effectiveFactionsForRender = useMemo(
    () =>
      timelapseMode
        ? resolveTimelapseFactionsForFrame(
            timelapseFactions,
            timelapseDisplayedFrameId ?? lastTimelapseFrameIdRef.current
          )
        : liveFactions,
    [timelapseMode, timelapseFactions, timelapseDisplayedFrameId, liveFactions, lastTimelapseFrameIdRef]
  );

  const effectiveAlliancesForRender = useMemo(
    () =>
      timelapseMode
        ? resolveTimelapseAlliancesForFrame(
            timelapseAllianceHistory,
            timelapseDisplayedFrameId ?? lastTimelapseFrameIdRef.current,
            timelapseDiplomacySnapshots
          )
        : alliances,
    [
      timelapseMode,
      timelapseAllianceHistory,
      timelapseDiplomacySnapshots,
      timelapseDisplayedFrameId,
      alliances,
      lastTimelapseFrameIdRef,
    ]
  );

  const timelapseFactionMap = useMemo(
    () => new Map(timelapseFactions.map((f) => [f.id, f])),
    [timelapseFactions]
  );
  const timelapseFactionMapRef = useRef(timelapseFactionMap);
  timelapseFactionMapRef.current = timelapseFactionMap;
  const showTimelapseWarLinesRef = useRef(showTimelapseWarLines);
  showTimelapseWarLinesRef.current = showTimelapseWarLines;
  const timelapseWarsRef = useRef(timelapseWars ?? []);
  timelapseWarsRef.current = timelapseWars ?? [];
  const effectiveProtectoratesForRender = useMemo(
    () => (timelapseMode ? (timelapseProtectorates ?? []) : (protectorates ?? [])),
    [timelapseMode, timelapseProtectorates, protectorates]
  );
  const protectoratesRef = useRef(effectiveProtectoratesForRender);
  protectoratesRef.current = effectiveProtectoratesForRender;
  const effectiveFactionNamesForRender = useMemo(() => {
    if (timelapseMode) {
      return buildFactionNamesMap(
        timelapseFactions,
        timelapseDisplayedFrameId ?? lastTimelapseFrameIdRef.current
      );
    }
    return buildFactionNamesMap(liveFactions);
  }, [timelapseMode, timelapseFactions, timelapseDisplayedFrameId, lastTimelapseFrameIdRef, liveFactions]);
  const timelapseFrameFactionsRef = useRef<ReadonlyArray<{ id: number; color_id: number }>>([]);
  timelapseFrameFactionsRef.current = timelapseMode ? effectiveFactionsForRender : [];

  useEffect(() => {
    if (!timelapseMode) return;
    const needsLabels =
      showTimelapseWarLines ||
      (overlayMode === 6 && (timelapseProtectorates?.length ?? 0) > 0);
    if (needsLabels && lastTimelapseFrameIdRef.current !== null) {
      const frameId = lastTimelapseFrameIdRef.current;
      const cached = timelapseCacheRef.current.get(frameId);
      const entry = cached ?? lastTimelapseGpuRef.current;
      if (entry) {
        if (cached?.labels) {
          factionLabelsRef.current = cached.labels;
        } else {
          void requestTimelapseLabels(frameId, entry, 0);
        }
      }
    }
    labelDirtyRef.current = true;
    rendererRef.current?.requestRender();
  }, [
    timelapseMode,
    showTimelapseWarLines,
    overlayMode,
    timelapseProtectorates,
    timelapseWars,
    factionLabelsRef,
    labelDirtyRef,
    lastTimelapseFrameIdRef,
    lastTimelapseGpuRef,
    rendererRef,
    requestTimelapseLabels,
    timelapseCacheRef,
  ]);

  const requestOverlayRedraw = useCallback(() => {
    labelDirtyRef.current = true;
    rendererRef.current?.requestRender();
  }, [labelDirtyRef, rendererRef]);
  requestOverlayRedrawRef.current = requestOverlayRedraw;

  // WebGL2 レンダラー + Network Worker + Logic Worker 初期化
  useEffect(() => {
    unmountedRef.current = false;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const buffers = createBoardBuffers(DEFAULT_BOARD_SIZE);
    buffersRef.current = buffers;

    let renderer: BoardGLRenderer;
    try {
      renderer = new BoardGLRenderer(canvas, DEFAULT_BOARD_SIZE);
    } catch (err) {
      buffersRef.current = null;
      setGlError(err instanceof Error ? err.message : 'お使いのブラウザは WebGL2 に対応していません');
      return;
    }
    rendererRef.current = renderer;
    const unsubscribeReducedMotion = subscribeReducedMotion((reduced) => {
      renderer.reducedMotion = !level || reduced;
      reducedMotionRef.current = reduced;
      labelDirtyRef.current = true;
    });

    const unwatchLevel = watchLevel(() => {
      renderer.reducedMotion = !level || reducedMotionRef.current;
      if (level < 2) renderer.showTerritoryWave(0, 0);
      labelDirtyRef.current = true;
      renderer.requestRender();
    });

    let pendingRestoreRender = false;
    renderer.onContextLost = () => {
      pendingRestoreRender = false;
      setGlPlaybackReady?.(false);
      glContextStatusRef.current = 'lost';
      if (glContextLossSeqRef) glContextLossSeqRef.current += 1;
      setGlContextStatus('lost');
      setPendingWar(null);
      setPendingBatchWar?.(null);
      rejectAllBatchWaitersRef.current('マップの描画が中断されたため一括実行を中断しました');
      onGlContextLostRef?.current();
    };

    renderer.onContextRestoreFailed = () => {
      pendingRestoreRender = false;
      setGlPlaybackReady?.(false);
      glContextStatusRef.current = 'failed';
      if (glContextLossSeqRef) glContextLossSeqRef.current += 1;
      setGlContextStatus('failed');
      setPendingWar(null);
      setPendingBatchWar?.(null);
      rejectAllBatchWaitersRef.current('マップの描画を復元できないため一括実行を中断しました');
      onGlContextLostRef?.current();
    };

    renderer.onContextRestored = () => {
      // 最新盤面の全量転送と初回描画が完了するまで操作ガードを維持する
      if (timelapseModeRef.current) {
        const tl = lastTimelapseGpuRef.current;
        if (tl) {
          renderer.uploadFullBoard(tl.gpu, tl.boardWidth, undefined, tl.boardHeight);
        }
      } else {
        const curBuf = buffersRef.current;
        if (isLiveBoardBufferReady(curBuf)) {
          renderer.uploadFullBoard(
            curBuf.gpuTex,
            curBuf.boardWidth,
            curBuf.ctrl,
            curBuf.boardHeight
          );
        }
        if (
          curBuf &&
          curBuf.devCells &&
          curBuf.devCells.byteLength === curBuf.boardWidth * curBuf.boardHeight &&
          (renderer.getDevCommittedBufferGen() !== bufferGenRef.current ||
            !renderer.isDevTextureReady(curBuf.boardWidth, curBuf.boardHeight))
        ) {
          renderer.uploadDevFull(
            curBuf.devCells,
            curBuf.boardWidth,
            curBuf.boardHeight,
            bufferGenRef.current
          );
        }
      }
      const cur = stateRef.current;
      const isTimelapse = timelapseModeRef.current;
      const tlFrameId = lastTimelapseFrameIdRef.current;
      const restoredFactions = isTimelapse
        ? resolveTimelapseFactionsForFrame(timelapseFactionsRef.current, tlFrameId)
        : liveFactionsRef.current;
      syncRendererFactionMetadata(renderer, {
        factions: restoredFactions,
        myFactionId: isTimelapse ? 0 : (cur.user?.faction_id ?? 0),
        myWarSet: isTimelapse ? EMPTY_WAR_SET : cur.myWarSet,
        alliances: isTimelapse
          ? resolveTimelapseAlliancesForFrame(
              timelapseAllianceHistoryRef.current,
              tlFrameId,
              timelapseDiplomacySnapshotsRef.current
            )
          : cur.diplomacy.alliances,
        myTruceSet: isTimelapse ? undefined : cur.myTruceSet,
        protectorates: protectoratesRef.current,
        factionNames: isTimelapse
          ? buildFactionNamesMap(timelapseFactionsRef.current, tlFrameId)
          : buildFactionNamesMap(liveFactionsRef.current),
      });
      pendingRestoreRender = true;
      renderer.requestRender();
      labelDirtyRef.current = true;
    };

    renderer.onContextRestoreRendered = () => {
      glContextStatusRef.current = 'ok';
      setGlContextStatus('ok');
    };

    attachOverlayBridge({
      renderer,
      onViewportChange: () => notifyMinimapListeners('viewport'),
      labelCanvasRef,
      labelCtxRef,
      labelDirtyRef,
      stateRef,
      buffersRef,
      bufferGenRef,
      timelapseModeRef,
      showAutoPaintTargetsRef,
      autoPaintEditActiveRef,
      autoPaintEditToolRef,
      autoPaintDraftRef,
      autoPaintBrushColorRef,
      autoPaintSelectedRectIndexRef,
      autoPaintRectTransformRef,
      autoPaintRectDragRef,
      multiSelectActiveRef,
      multiSelectCellsRef,
      multiSelectPlanRef,
      multiSelectCurrentCellRef,
      multiSelectRectDragRef,
      highlightedLogAreaRef,
      cessionEditActiveRef,
      cessionEditDirectionRef,
      cessionTargetFactionIdRef,
      cessionSelectedSpansRef,
      cessionIsAnnexationRef,
      cessionRectDragRef,
      cessionPreviewRef,
      ceasefirePreviewRef,
      abandonEditActiveRef,
      abandonSelectedSpansRef,
      abandonRectDragRef,
      reducedMotionRef,
      showFactionNamesRef,
      factionLabelsRef,
      factionMapRef: liveMapRef,
      timelapseFactionMapRef,
      timelapseFrameFactionsRef,
      showTimelapseWarLinesRef,
      timelapseWarsRef,
      protectoratesRef,
      lastTimelapseFrameIdRef,
      lastTimelapseGpuRef,
      fxListRef,
      siegeFxListRef,
      encirclementTicksMapRef,
      encirclementActiveMapRef,
      supplyCutTicksMapRef,
      supplyCutAbandonTicksRef,
      encirclementVersionRef,
    });
    const baseAfterRender = renderer.onAfterRender;
    renderer.onAfterRender = () => {
      if (pendingRestoreRender) {
        pendingRestoreRender = false;
        setGlPlaybackReady?.(true);
      }
      baseAfterRender?.();
    };

    const encSync = encirclementSyncRef.current!;
    let netWorker: Worker | null = null;
    let logicWorker: Worker | null = null;
    let netWorkerStarted = false;
    let logicWorkerStarted = false;
    let resizeListenerAttached = false;
    let lifecycleListenersAttached = false;
    let cleanedUp = false;

    const onResize = () => renderer.resize();
    const requestWsResume = () => {
      netWorker?.postMessage({ type: 'resume' });
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === 'visible') {
        requestWsResume();
      }
    };
    const onPageShow = (ev: PageTransitionEvent) => {
      if (ev.persisted) {
        requestWsResume();
      }
    };

    // 起動失敗時とアンマウント時の両方で重複実行に耐える共通解放処理
    const cleanupResources = (reason: string) => {
      if (cleanedUp) return;
      cleanedUp = true;
      rejectAllBatchWaitersRef.current(reason);
      params.sentActionQueueRef.current = [];
      if (params.boardSyncedRef) params.boardSyncedRef.current = false;
      if (params.boardSyncConnSeqRef) params.boardSyncConnSeqRef.current = null;
      if (params.wsConnIdRef) params.wsConnIdRef.current = null;
      params.setWsConnected(false);
      setPendingWar(null);
      setPendingBatchWar?.(null);
      if (boardSummaryTimerRef.current !== null) {
        window.clearTimeout(boardSummaryTimerRef.current);
        boardSummaryTimerRef.current = null;
      }
      processServerEventRef.current = () => {};
      pendingUserEventsRef.current = [];
      closeActiveBrowserNotifs();
      clearSelfAcceptCeasefireEntries();
      if (resizeListenerAttached) {
        window.removeEventListener('resize', onResize);
        resizeListenerAttached = false;
      }
      if (lifecycleListenersAttached) {
        document.removeEventListener('visibilitychange', onVisibilityChange);
        window.removeEventListener('pageshow', onPageShow);
        window.removeEventListener('online', requestWsResume);
        lifecycleListenersAttached = false;
      }
      clearScheduledLabelRecompute();
      clearLabelFailRetry();
      clearScheduledInspectRefresh();
      clearInspectFailRetries();
      if (hoverInspectFailedRef) hoverInspectFailedRef.current = false;
      encSync.resetAdoptedBoardVersion();
      cleanupTimelapseOnUnmount();
      cancelPendingMetadataRefresh();
      clearUserInitRetry();
      cleanupMetadataRetryTimer();
      clearNotifReconnectTimer();
      renderer.onContextLost = undefined;
      renderer.onContextRestoreFailed = undefined;
      renderer.onContextRestored = undefined;
      renderer.onAfterRender = undefined;
      renderer.hasExternalAnimation = undefined;
      if (netWorker) {
        netWorker.onmessage = null;
        netWorker.onerror = null;
        netWorker.terminate();
        netWorker = null;
      }
      netWorkerRef.current = null;
      if (logicWorker) {
        logicWorker.onmessage = null;
        logicWorker.onerror = null;
        logicWorker.terminate();
        logicWorker = null;
      }
      logicWorkerRef.current = null;
      rendererRef.current = null;
      buffersRef.current = null;
      unwatchLevel();
      unsubscribeReducedMotion();
      renderer.dispose();
    };

    const failWorkerStartup = (kind: 'network' | 'logic', detail?: string) => {
      if (cleanedUp || unmountedRef.current) return;
      const label = kind === 'network' ? '通信 Worker' : '盤面計算 Worker';
      const trimmed = detail?.trim();
      const message = trimmed
        ? `${label}の起動に失敗しました（${trimmed}）。ページを再読み込みしてください。`
        : `${label}の起動に失敗しました。ページを再読み込みしてください。`;
      cleanupResources(`${label}の起動に失敗しました`);
      setWorkerStartupError(message);
    };

    const cleanupOnUnmount = () => {
      unmountedRef.current = true;
      cleanupResources('画面が閉じられました');
    };

    window.addEventListener('resize', onResize);
    resizeListenerAttached = true;

    try {
      netWorker = new Worker(new URL('../../workers/network.worker.ts', import.meta.url), {
        type: 'module',
      });
    } catch (err) {
      failWorkerStartup('network', err instanceof Error ? err.message : String(err));
      return cleanupOnUnmount;
    }
    netWorkerRef.current = netWorker;

    try {
      logicWorker = new Worker(new URL('../../workers/logic.worker.ts', import.meta.url), {
        type: 'module',
      });
    } catch (err) {
      failWorkerStartup('logic', err instanceof Error ? err.message : String(err));
      return cleanupOnUnmount;
    }
    logicWorkerRef.current = logicWorker;

    // スマホ等のバックグラウンド復帰・bfcache 復帰・回線復帰時に WS 接続確認／即時再接続を促す
    document.addEventListener('visibilitychange', onVisibilityChange);
    window.addEventListener('pageshow', onPageShow);
    window.addEventListener('online', requestWsResume);
    lifecycleListenersAttached = true;

    netWorker.onerror = (ev) => {
      if (cleanedUp || unmountedRef.current) return;
      const detail = ev.message?.trim();
      if (!netWorkerStarted) {
        failWorkerStartup('network', detail || '通信モジュールの読み込みに失敗しました');
        return;
      }
      addToast(`通信処理エラー: ${detail || '不明なエラー'}`, 'error');
    };
    logicWorker.onerror = (ev) => {
      if (cleanedUp || unmountedRef.current) return;
      const detail = ev.message?.trim();
      if (!logicWorkerStarted) {
        failWorkerStartup('logic', detail || '盤面計算モジュールの読み込みに失敗しました');
        return;
      }
      addToast(`画面処理エラー: ${detail || '不明なエラー'}`, 'error');
    };

    if (buffers.sabEnabled) {
      try {
        logicWorker.postMessage({
          type: 'init',
          boardWidth: DEFAULT_BOARD_SIZE,
          boardHeight: DEFAULT_BOARD_SIZE,
          rawCellsBuffer: buffers.rawCellsBuffer,
          captureId: captureBoardId(buffers),
          devCellsBuffer: buffers.devCellsBuffer,
          ctrlBuffer: buffers.ctrlBuffer,
          skipInitialLabels: true,
        });
      } catch (err) {
        failWorkerStartup('logic', err instanceof Error ? err.message : String(err));
        return cleanupOnUnmount;
      }
    }

    const logicHandlerDeps = {
      renderer,
      logicWorkerRef,
      stateRef,
      unmountedRef,
      hoverInspectReqIdRef,
      hoverInspectFailedRef,
      selectInspectReqIdRef,
      pendingWarInspectReqIdRef,
      pendingWarRef,
      hoverInfoRef,
      selectedInfoRef,
      refreshActiveInspectRef,
      inspectFailRetryTimersRef,
      inspectFailRetryCountsRef,
      factionLabelsRef,
      labelDirtyRef,
      labelGenRef,
      boardLabelVersionRef,
      acceptedLabelVersionRef,
      inFlightLabelBoardVersionRef,
      labelRecomputeInFlightRef,
      labelsStaleRef,
      labelFailRetryCountRef,
      recomputeTimerRef,
      recomputeFirstPendingAtRef,
      labelFailRetryTimerRef,
      pendingFocusFactionRef,
      focusFactionAnchorRef,
      showFactionNamesRef,
      rendererRef,
      timelapseModeRef,
      timelapseCacheRef,
      lastTimelapseFrameIdRef,
      inFlightTimelapseLabelsRef,
      applyMultiSelectPlanResult,
      applyMultiSelectPlanFailed,
      resolveTimelapseLabelWaiter,
      clearScheduledLabelRecompute,
      clearLabelFailRetry,
      notifyInspectListeners,
      setPendingWar,
      addToast,
    };

    const handleLogicMessage = createLogicWorkerMessageHandler(logicHandlerDeps);
    logicWorker.onmessage = (ev) => {
      if (cleanedUp || unmountedRef.current) return;
      logicWorkerStarted = true;
      handleLogicMessage(ev);
    };
    const scheduleLabelRecompute = createScheduleLabelRecompute(logicWorker, logicHandlerDeps);

    const netHandlerDeps = {
      params: {
        ...params,
        siegeFxListRef,
        encirclementActiveMapRef,
        supplyCutTicksMapRef,
        supplyCutAbandonTicksRef,
        encirclementVersionRef,
      },
      renderer,
      netWorker,
      logicWorker,
      labelsStaleRef,
      inFlightLabelBoardVersionRef,
      initialUrlFocusedRef,
      clearScheduledLabelRecompute,
      clearLabelFailRetry,
      scheduleLabelRecompute,
      scheduleActiveInspectRefresh,
      scheduleJitteredEncirclementTicksRefresh: encSync.scheduleJitteredEncirclementTicksRefresh,
      noteEncirclementSnapshotVersion: encSync.noteSnapshotBoardVersion,
      noteCoreLabel: encSync.noteCoreLabel,
      noteEncirclementDiffVersion: encSync.noteDiffBoardVersion,
      shouldSkipEncirclementPruning: encSync.shouldSkipEncirclementPruning,
      resetEncirclementAdoptedBoardVersion: encSync.resetAdoptedBoardVersion,
      reallocateForBoardSize,
    };
    const processServerEvent = createServerEventDispatcher(netHandlerDeps);
    processServerEventRef.current = processServerEvent;
    const handleNetMessage = createNetWorkerMessageHandler(netHandlerDeps, processServerEvent);
    netWorker.onmessage = (ev) => {
      if (cleanedUp || unmountedRef.current) return;
      netWorkerStarted = true;
      handleNetMessage(ev);
    };

    const initBufferGen = ++bufferGenRef.current;
    try {
      netWorker.postMessage({
        type: 'init',
        boardWidth: DEFAULT_BOARD_SIZE,
        boardHeight: DEFAULT_BOARD_SIZE,
        sabEnabled: buffers.sabEnabled,
        rawCellsBuffer: buffers.sabEnabled ? buffers.rawCellsBuffer : undefined,
        gpuTexBuffer: buffers.sabEnabled ? buffers.gpuTexBuffer : undefined,
        devCellsBuffer: buffers.sabEnabled ? buffers.devCellsBuffer : undefined,
        ctrlBuffer: buffers.ctrlBuffer,
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        wsUrl: buildWsUrl(),
        bufferGen: initBufferGen,
        wsGen: wsGenRef.current,
        assimilationRequiredTicks: stateRef.current.season.game_rules?.assimilation_required_ticks ?? 10,
        maxLayers: stateRef.current.season.game_rules?.max_layers ?? MAX_LAYERS,
      });
      netWorker.postMessage({
        type: 'syncScreenIdentity',
        initialized: params.userInitializedRef.current,
        userId: stateRef.current.user?.id ?? null,
        logoutId: stateRef.current.user?.logout_id ?? null,
      });
    } catch (err) {
      failWorkerStartup('network', err instanceof Error ? err.message : String(err));
      return cleanupOnUnmount;
    }

    void refreshMetadata();

    return cleanupOnUnmount;
    // Worker / WebGL2 コンテキストの意図しない再生成を防ぐためマウント時 1 回のみ初期化する
  }, []);

  onBeforeEnterTimelapseRef.current = () => {
    if (liveViewGenRef) liveViewGenRef.current += 1;
    // ライブ盤面の一時演出をタイムラプスに持ち込まない
    fxListRef.current = [];
    siegeFxListRef.current = [];
    setPendingWar(null);
    autoPaintEditFromModalRef.current = false;
    autoPaintRectDragRef.current = null;
    autoPaintRectTransformRef.current = null;
    autoPaintCellStrokeRef.current = null;
    autoPaintSpacePanRef.current = false;
    setAutoPaintSpacePan(false);
    setAutoPaintHoverHandle(null);
    autoPaintEditActiveRef.current = false;
    setAutoPaintEditActive(false);
    resetCessionStateRef.current();
    rejectAllBatchWaitersRef.current('タイムラプス再生に切り替わりました');
    exitMultiSelectModeRef.current();
    factionSpawnPickActiveRef.current = false;
    setFactionSpawnPickActive(false);
    clearHoverState();
    setSelectedCell(null);
    selectedInfoRef.current = null;
    notifyInspectListeners();
  };

  const effectiveOverlayMode = resolveEffectiveOverlayMode(overlayMode, timelapseMode);

  useRendererDisplaySync({
    rendererRef,
    buffersRef,
    netWorkerRef,
    logicWorkerRef,
    labelDirtyRef,
    labelsStaleRef,
    boardLabelVersionRef,
    inFlightLabelBoardVersionRef,
    labelRecomputeInFlightRef,
    labelFailRetryCountRef,
    labelGenRef,
    recomputeTimerRef,
    labelFailRetryTimerRef,
    factionLabelsRef,
    timelapseModeRef,
    timelapseCacheRef,
    lastTimelapseFrameIdRef,
    lastTimelapseGpuRef,
    effectiveFactionsForRender,
    displayConfirmed: params.displayConfirmed,
    factions,
    timelapseMode,
    user,
    myWarSet,
    myTruceSet,
    alliances: effectiveAlliancesForRender,
    protectorates: effectiveProtectoratesForRender,
    effectiveFactionNamesForRender,
    pinnedFactionId,
    setPinnedFactionId,
    modal,
    showFactionNames,
    effectiveOverlayMode,
    showCoreMarker,
    showBorders,
    showGrid,
    showAutoPaintTargets,
    autoPaintEditActive,
    autoPaintEditTool,
    autoPaintDraft,
    autoPaintSelectedRectIndex,
    highlightedLogArea,
    seasonMaxLayers,
    seasonMaxDevelopment,
    seasonAssimilationRequiredTicks,
    clearScheduledLabelRecompute,
    clearLabelFailRetry,
    requestTimelapseLabels,
    requestOverlayRedraw,
  });

  return {
    overlayMode,
    effectiveOverlayMode,
    setOverlayMode,
    showCoreMarker,
    setShowCoreMarker,
    showBorders,
    setShowBorders,
    showFactionNames,
    setShowFactionNames,
    showFactionNamesRef,
    showGrid,
    setShowGrid,
    glError,
    workerStartupError,
    glContextStatus,
    acceptedLabelVersionRef,
    labelsStaleRef,
    inFlightLabelBoardVersionRef,
    recomputeTimerRef,
    clearScheduledLabelRecompute,
    clearLabelFailRetry,
    reallocateForBoardSize,
    requestOverlayRedraw,
  };
}

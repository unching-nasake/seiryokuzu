import { useState } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { createMockCanvas, createMockGl } from '../../renderer/testWebGL';
import { api } from '../../shared/api';
import { useTimelapseController } from './useTimelapseController';
import { describe, expect, it, vi } from 'vitest';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import * as encirclement from './gameWorkers/encirclementSync';
import * as sound from '../../shared/sound';
import { syncSeaSupplySupport } from './gameWorkers/encirclementSync';
import { buildEncirclementTicksMap } from '../../shared/encirclement';
import { resolveTimelapseFactionsForFrame } from '../../shared/timelapse';
import { loadBoolPref, USER_DEPENDENT_EVENT_TYPES } from '../appHelpers';
import { BoardViewportOverlays } from '../BoardViewportOverlays';
import { FakeDocument } from '../testFakeDom';
import { useRendererDisplaySync, type UseRendererDisplaySyncParams } from './gameWorkers/useRendererDisplaySync';
import { reconcileSabDirtyRectEncirclement, useGameWorkers } from './useGameWorkers';
import type { UseGameWorkersParams } from './gameWorkers/types';

const mockRendererInstances: Array<{
  resize: ReturnType<typeof vi.fn>;
  dispose: ReturnType<typeof vi.fn>;
  requestRender: ReturnType<typeof vi.fn>;
  updateFactionMetadata: ReturnType<typeof vi.fn>;
  onContextLost?: () => void;
  onContextRestoreFailed?: () => void;
  onContextRestored?: () => void;
  onAfterRender?: () => void;
  hasExternalAnimation?: () => boolean;
}> = [];

vi.mock('../../renderer/glRenderer', () => ({
  subscribeReducedMotion: () => () => {},
  BoardGLRenderer: vi.fn(function () {
    const inst = {
      resize: vi.fn(),
      dispose: vi.fn(),
      requestRender: vi.fn(),
      updateFactionMetadata: vi.fn(),
      uploadFullBoard: vi.fn(),
      uploadSubRect: vi.fn(),
      invalidateRestoreUpload: vi.fn(),
      resizeBoard: vi.fn(),
      reducedMotion: false,
      maxLayers: 10,
      assimilationRequiredTicks: 10,
      overlayMode: 0,
      highlightFactionId: 0,
      showGrid: false,
      showCoreMarker: true,
      camera: { x: 0, y: 0, zoom: 1 },
    };
    mockRendererInstances.push(inst);
    return inst;
  }),
}));

describe('useGameWorkers 統合ヘルパ', () => {
  it('海上補給の変更だけを送り、Worker 交換時は同じ情報でも再送する', () => {
    const worker = { postMessage: vi.fn() } as unknown as Worker;
    const replacement = { postMessage: vi.fn() } as unknown as Worker;
    const support = { '2:1': [2, 3] };
    const updated = { '2:1': [2, 4] };
    syncSeaSupplySupport(worker, undefined);
    syncSeaSupplySupport(worker, support);
    syncSeaSupplySupport(worker, support);
    syncSeaSupplySupport(replacement, support);
    syncSeaSupplySupport(worker, updated);
    syncSeaSupplySupport(worker, undefined);
    syncSeaSupplySupport(worker, undefined);
    expect(worker.postMessage).toHaveBeenCalledTimes(3);
    expect(worker.postMessage).toHaveBeenNthCalledWith(1, { type: 'setSeaSupplySupport', support });
    expect(worker.postMessage).toHaveBeenNthCalledWith(2, { type: 'setSeaSupplySupport', support: updated });
    expect(worker.postMessage).toHaveBeenNthCalledWith(3, { type: 'setSeaSupplySupport', support: undefined });
    expect(replacement.postMessage).toHaveBeenCalledWith({ type: 'setSeaSupplySupport', support });
  });

  it('SAB で dirtyCells が省略された大差分時は包囲経過 Tick を破棄して再同期と空 patchSabDirty を返す', () => {
    const ticksMap = buildEncirclementTicksMap([[42, 2, 3]]);
    const res = reconcileSabDirtyRectEncirclement(ticksMap, true, 20, undefined, 10);

    expect(res.nextTicksMap.size).toBe(0);
    expect(res.needsEncirclementRefresh).toBe(true);
    expect(res.logicMessage?.type).toBe('patchSabDirty');
    if (res.logicMessage?.type === 'patchSabDirty') {
      expect(res.logicMessage.dirtyCells.byteLength).toBe(0);
      expect(res.logicMessage.writtenSeq).toBeUndefined();
    }
  });

  it('SAB で dirtyCells 付き小差分時は変更セルのみ枝刈りし patchSabDirty を返す', () => {
    const boardSize = 20;
    const targetIdx = 3 * boardSize + 5;
    const ticksMap = buildEncirclementTicksMap([
      [targetIdx, 2, 3],
      [targetIdx + 1, 2, 3],
    ]);

    // 1レコード = 12B (x:u16, y:u16, cell:8B)。所有勢力を 2 -> 1 へ変更
    const dirtyBuf = new ArrayBuffer(12);
    const dv = new DataView(dirtyBuf);
    dv.setUint16(0, 5, true);
    dv.setUint16(2, 3, true);
    dv.setUint8(4, 1); // terrain = land
    dv.setUint8(7, 0); // is_core = false
    dv.setUint16(8, 1, true); // faction_id = 1 (旧2から変化)

    const res = reconcileSabDirtyRectEncirclement(ticksMap, true, boardSize, dirtyBuf, 12);
    expect(res.needsEncirclementRefresh).toBe(false);
    expect(res.nextTicksMap.has(targetIdx)).toBe(false);
    expect(res.nextTicksMap.has(targetIdx + 1)).toBe(true);
    expect(res.logicMessage?.type).toBe('patchSabDirty');
  });

  it('SAB で repackOnly=true（GPU再パックのみ）時は包囲経過 Tick と logicWorker キャッシュを破棄しない', () => {
    const ticksMap = buildEncirclementTicksMap([[42, 2, 3]]);
    const res = reconcileSabDirtyRectEncirclement(ticksMap, true, 20, undefined, undefined, true);

    expect(res.nextTicksMap).toBe(ticksMap);
    expect(res.nextTicksMap.size).toBe(1);
    expect(res.needsEncirclementRefresh).toBe(false);
    expect(res.logicMessage).toBeNull();
  });

  it('USER_DEPENDENT_EVENT_TYPES に起動直後ドロップ防止対象イベントが含まれ、通知不要な auto_paint_executed は含まれない', () => {
    for (const ev of [
      'encirclement_captured',
      'core_attacked',
      'war_declared',
      'cession_proposed',
      'faction_join_request_created',
    ]) {
      expect(USER_DEPENDENT_EVENT_TYPES.has(ev)).toBe(true);
    }
    expect(USER_DEPENDENT_EVENT_TYPES.has('auto_paint_executed')).toBe(false);
  });

  it('タイムラプス表示中はライブ勢力更新が来ても撮影当時の勢力代表色を維持する', () => {
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    const container = doc.body as unknown as Element;
    const updateFactionMetadata = vi.fn();
    const requestRender = vi.fn();
    const timelapseFactions = [
      {
        id: 1,
        name: '蒼',
        color_id: 12,
        color_history: [
          { from_frame_id: 1, color_id: 3 },
          { from_frame_id: 5, color_id: 12 },
        ],
      },
    ];
    const resolvedAtFrame1 = resolveTimelapseFactionsForFrame(timelapseFactions, 1);
    expect(resolvedAtFrame1).toEqual([{ id: 1, color_id: 3 }]);

    let liveFactions = [{ id: 1, color_id: 12 }] as UseRendererDisplaySyncParams['factions'];
    const baseParams: UseRendererDisplaySyncParams = {
      rendererRef: {
        current: {
          updateFactionMetadata,
          requestRender,
          maxLayers: 10,
          assimilationRequiredTicks: 10,
          overlayMode: 0,
          highlightFactionId: 0,
          showGrid: false,
          showCoreMarker: true,
        } as unknown as UseRendererDisplaySyncParams['rendererRef']['current'],
      },
      buffersRef: { current: null },
      netWorkerRef: { current: null },
      logicWorkerRef: { current: null },
      boardLabelVersionRef: { current: 0 },
      inFlightLabelBoardVersionRef: { current: 0 },
      labelRecomputeInFlightRef: { current: false },
      labelFailRetryCountRef: { current: 0 },
      labelGenRef: { current: 0 },
      recomputeTimerRef: { current: null },
      labelFailRetryTimerRef: { current: null },
      labelsStaleRef: { current: false },
      labelDirtyRef: { current: false },
      factionLabelsRef: { current: [] },
      timelapseModeRef: { current: true },
      timelapseCacheRef: { current: new Map() },
      lastTimelapseFrameIdRef: { current: 1 },
      lastTimelapseGpuRef: { current: null },
      effectiveFactionsForRender: resolvedAtFrame1,
      factions: liveFactions,
      timelapseMode: true,
      user: null,
      myWarSet: new Set(),
      alliances: [],
      pinnedFactionId: 0,
      setPinnedFactionId: vi.fn(),
      modal: null,
      showFactionNames: false,
      showGrid: false,
      showCoreMarker: true,
      showBorders: true,
      effectiveOverlayMode: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintEditTool: 'pan',
      autoPaintDraft: null,
      autoPaintSelectedRectIndex: null,
      highlightedLogArea: null,
      seasonMaxLayers: 10,
      seasonAssimilationRequiredTicks: 10,
      clearScheduledLabelRecompute: vi.fn(),
      clearLabelFailRetry: vi.fn(),
      requestTimelapseLabels: vi.fn(),
      requestOverlayRedraw: vi.fn(),
    };

    function Host({ factions }: { factions: UseRendererDisplaySyncParams['factions'] }) {
      useRendererDisplaySync({ ...baseParams, factions });
      return null;
    }

    try {
      act(() => render(h(Host, { factions: liveFactions }), container));
      // ライブ側で勢力一覧が更新されても、表示中フレーム1の撮影時色 (color_id: 3) が維持される
      liveFactions = [{ id: 1, color_id: 9 }] as UseRendererDisplaySyncParams['factions'];
      act(() => render(h(Host, { factions: liveFactions }), container));

      expect(updateFactionMetadata).toHaveBeenCalled();
      for (const call of updateFactionMetadata.mock.calls) {
        expect(call[0]).toEqual([{ id: 1, color_id: 3 }]);
      }
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });
});

interface MockWorkerInstance {
  url: string;
  onmessage: ((ev: MessageEvent) => void) | null;
  onerror: ((ev: ErrorEvent) => void) | null;
  postMessage: ReturnType<typeof vi.fn>;
  terminate: ReturnType<typeof vi.fn>;
}

function createUseGameWorkersTestParams(overrides: Partial<UseGameWorkersParams> = {}): UseGameWorkersParams {
  const noop = vi.fn();
  return {
    canvasRef: { current: {} as HTMLCanvasElement },
    labelCanvasRef: { current: null },
    labelCtxRef: { current: null },
    rendererRef: { current: null },
    glContextStatusRef: { current: 'ok' },
    glContextLossSeqRef: { current: 0 },
    onGlContextLostRef: { current: noop },
    buffersRef: { current: null },
    encirclementTicksMapRef: { current: new Map() },
    netWorkerRef: { current: null },
    logicWorkerRef: { current: null },
    stateRef: {
      current: {
        boardWidth: 16,
        boardHeight: 16,
        boardLoaded: false,
        user: null,
        factions: [],
        diplomacy: { wars: [], truces: [], ceasefire_offers: [], alliances: [], alliance_offers: [] } as unknown as UseGameWorkersParams['stateRef']['current']['diplomacy'],
        myWarSet: new Set(),
        season: {
          season_id: 1,
          phase: 'active',
          tick_number: 1,
          next_tick_unix: 0,
          cost_config: {
            paint_base: 1,
            paint_enemy_extra: 1,
            paint_core_extra: 1,
            recolor_cost: 1,
            encirclement_discount_percent: 0,
            max_layers: 10,
          },
          game_rules: { assimilation_required_ticks: 10, max_layers: 10 },
        } as unknown as UseGameWorkersParams['stateRef']['current']['season'],
        actionMode: 0,
        selectedColorId: 1,
        paintColorId: null,
        selectedCell: null,
        pinnedFactionId: 0,
      },
    },
    user: null,
    factions: [],
    myWarSet: new Set(),
    alliances: [],
    pinnedFactionId: 0,
    modal: null,
    modalRef: { current: null },
    unmountedRef: { current: false },
    seasonInitializedRef: { current: false },
    userInitializedRef: { current: false },
    appliedDiplomacySeqRef: { current: 0 },
    authGenRef: { current: 0 },
    apVersionRef: { current: 0 },
    autoPaintVersionRef: { current: 0 },
    factionRoleVersionRef: { current: 0 },
    clientInstanceIdRef: { current: 'test-client' },
    autoPaintModalDirtyRef: { current: false },
    wsGenRef: { current: 1 },
    wsConnIdRef: { current: null },
    boardSyncedRef: { current: true },
    boardSyncConnSeqRef: { current: 1 },
    bufferGenRef: { current: 0 },
    labelGenRef: { current: 0 },
    nextInspectReqIdRef: { current: 0 },
    hoverInspectReqIdRef: { current: 0 },
    selectInspectReqIdRef: { current: 0 },
    pendingWarInspectReqIdRef: { current: 0 },
    pendingWarRef: { current: null },
    hoverInfoRef: { current: null },
    selectedInfoRef: { current: null },
    factionLabelsRef: { current: [] },
    labelDirtyRef: { current: false },
    boardLabelVersionRef: { current: 0 },
    labelRecomputeInFlightRef: { current: false },
    labelFailRetryCountRef: { current: 0 },
    pendingFocusFactionRef: { current: null },
    focusFactionAnchorRef: { current: noop },
    refreshActiveInspectRef: { current: noop },
    clearScheduledLabelRecomputeRef: { current: noop },
    clearLabelFailRetryRef: { current: noop },
    reallocateForBoardSizeRef: { current: noop },
    onBeforeEnterTimelapseRef: { current: noop },
    requestOverlayRedrawRef: { current: noop },
    fxListRef: { current: [] },
    reducedMotionRef: { current: false },
    receivedInitialTickSyncWsGenRef: { current: null },
    boardSummaryTimerRef: { current: null },
    scheduleAutoPaintSummaryRefreshRef: { current: noop },
    hasWsConnectedOnceRef: { current: false },
    onlineCountFromWsRef: { current: false },
    sentActionQueueRef: { current: [] },
    pendingUserEventsRef: { current: [] },
    processServerEventRef: { current: noop },
    batchActionWaitersRef: { current: new Map() },
    rejectAllBatchWaitersRef: { current: vi.fn() },
    removeMultiSelectCellsRef: { current: vi.fn(() => 0) },
    scheduleMultiSelectPlanRef: { current: noop },
    exitMultiSelectModeRef: { current: noop },
    multiSelectActiveRef: { current: false },
    multiSelectCellsRef: { current: new Map() },
    multiSelectPlanRef: { current: null },
    multiSelectCurrentCellRef: { current: null },
    multiSelectRectDragRef: { current: null },
    applyMultiSelectPlanResult: vi.fn(() => false),
    applyMultiSelectPlanFailed: vi.fn(() => false),
    timelapseMode: false,
    timelapseFactions: [],
    timelapseDisplayedFrameId: null,
    timelapseModeRef: { current: false },
    timelapseCacheRef: { current: new Map() },
    lastTimelapseFrameIdRef: { current: null },
    inFlightTimelapseLabelsRef: { current: new Map() },
    timelapsePendingBoardSizeRef: { current: null },
    lastTimelapseGpuRef: { current: null },
    resolveTimelapseLabelWaiter: noop,
    requestTimelapseLabels: vi.fn(async () => {}),
    resetTimelapseOnLifecycleReset: noop,
    cleanupTimelapseOnUnmount: vi.fn(),
    setGlPlaybackReady: noop,
    showAutoPaintTargets: false,
    showAutoPaintTargetsRef: { current: false },
    autoPaintEditActive: false,
    autoPaintEditActiveRef: { current: false },
    autoPaintEditTool: 'rect',
    autoPaintEditToolRef: { current: 'rect' },
    autoPaintDraft: null,
    autoPaintDraftRef: { current: null },
    autoPaintBrushColorRef: { current: null },
    autoPaintSelectedRectIndex: null,
    autoPaintSelectedRectIndexRef: { current: null },
    autoPaintRectTransformRef: { current: null },
    autoPaintRectDragRef: { current: null },
    autoPaintCellStrokeRef: { current: null },
    autoPaintEditFromModalRef: { current: false },
    autoPaintSpacePanRef: { current: false },
    setAutoPaintSpacePan: noop,
    setAutoPaintHoverHandle: noop,
    setAutoPaintEditActive: noop,
    showFactionNamesRef: { current: false },
    resetAutoPaintEditSession: noop,
    cessionEditActiveRef: { current: false },
    cessionEditDirectionRef: { current: 'offer' },
    cessionTargetFactionIdRef: { current: 0 },
    cessionSelectedSpansRef: { current: [] },
    cessionIsAnnexationRef: { current: false },
    cessionRectDragRef: { current: null },
    cessionPreviewRef: { current: null },
    resetCessionStateRef: { current: noop },
    setCessionPreview: noop,
    setCessionConfirm: noop,
    displayFactions: null,
    displayMap: new Map(),
    factionMapRef: { current: new Map() },
    highlightedLogArea: null,
    highlightedLogAreaRef: { current: null },
    setHighlightedLogArea: noop,
    factionSpawnPickActiveRef: { current: false },
    setFactionSpawnPickActive: noop,
    setFactionSpawnCell: noop,
    setFactionCreateDraft: noop,
    notifSeqRef: { current: 0 },
    resolvedJoinReqSeqRef: { current: new Map() },
    joinPermRevokedSeqRef: { current: 0 },
    recentSelfAcceptedCeasefireRef: { current: [] },
    onNotificationsRead: noop,
    knownPhaseRef: { current: null },
    knownSeasonIdRef: { current: null },
    knownEndgameBoostRef: { current: null },
    knownEndgameSeasonIdRef: { current: null },
    pushNotification: noop,
    markActionNotificationsRead: noop,
    reconcileJoinRequestNotifications: noop,
    closeActiveBrowserNotifs: vi.fn(),
    clearSelfAcceptCeasefireEntries: vi.fn(),
    clearNotifications: noop,
    clearNotifReconnectTimer: vi.fn(),
    scheduleNotifReconnectFetch: noop,
    resetNotifOnMapRegenerated: noop,
    hydrateNotificationsIfReady: noop,
    syncPhaseAndNotify: noop,
    syncEndgameBoostAndNotify: noop,
    clearSeasonNotificationsState: noop,
    replayContextRef: { current: null },
    replayItemQueuedAtRef: { current: 0 },
    lastRefreshAtRef: { current: 0 },
    seasonStatusGenRef: { current: 0 },
    userGenRef: { current: 0 },
    appliedUserGenRef: { current: 0 },
    joinCheckGenRef: { current: 0 },
    listFactionsGenRef: { current: 0 },
    diplomacyGenRef: { current: 0 },
    inFlightRefreshRef: { current: null },
    updateSeasonState: noop,
    applyFetchedUserProfile: (me) => me,
    syncUserAp: noop,
    syncUserAutoPaint: () => null,
    clearAutoPaintDraft: noop,
    resetPrivateStateOnAuthLoss: noop,
    refreshMetadata: vi.fn(async () => {}),
    scheduleJitteredMetadataRefresh: noop,
    scheduleListFactions: noop,
    scheduleUserRefresh: noop,
    scheduleDiplomacyRefreshNow: noop,
    scheduleJitteredDiplomacyRefresh: noop,
    cancelPendingMetadataRefresh: vi.fn(),
    clearUserInitRetry: vi.fn(),
    cleanupMetadataRetryTimer: vi.fn(),
    buildWsUrl: () => 'ws://localhost/ws',
    resetWsDisconnectState: noop,
    clearHoverState: noop,
    notifyInspectListeners: noop,
    notifyMinimapListeners: noop,
    recordRecentColor: noop,
    addToast: vi.fn(),
    clearToasts: noop,
    setWsConnected: vi.fn(),
    setOnlineUserCount: noop,
    setBoardWidth: noop,
    setBoardHeight: noop,
    setBoardLoaded: noop,
    setSelectedCell: noop,
    setPendingWar: vi.fn(),
    setPendingBatchWar: vi.fn(),
    setPendingJoinFactionId: noop,
    onActionApplied: noop,
    setUser: noop,
    setFactions: noop,
    setDiplomacy: noop,
    setSeason: noop,
    setNotifications: noop,
    setPinnedFactionId: noop,
    setFactionRefreshSeq: noop,
    setLogsLiveSignal: noop,
    setLogsResetSignal: noop,
    setOnlineUsersLiveSignal: noop,
    ...overrides,
  };
}

describe('useGameWorkers Worker 起動失敗と解放', () => {
  function setupDomAndWorkerMock(workerFactory: (url: string, index: number) => MockWorkerInstance) {
    mockRendererInstances.length = 0;
    const doc = new FakeDocument();
    const docListeners = new Map<string, Set<EventListenerOrEventListenerObject>>();
    const winListeners = new Map<string, Set<EventListenerOrEventListenerObject>>();
    const addListener = (map: Map<string, Set<EventListenerOrEventListenerObject>>, type: string, fn: EventListenerOrEventListenerObject) => {
      let set = map.get(type);
      if (!set) {
        set = new Set();
        map.set(type, set);
      }
      set.add(fn);
    };
    const removeListener = (map: Map<string, Set<EventListenerOrEventListenerObject>>, type: string, fn: EventListenerOrEventListenerObject) => {
      map.get(type)?.delete(fn);
    };
    Object.assign(doc, {
      visibilityState: 'visible',
      addEventListener: vi.fn((type: string, fn: EventListenerOrEventListenerObject) => addListener(docListeners, type, fn)),
      removeEventListener: vi.fn((type: string, fn: EventListenerOrEventListenerObject) => removeListener(docListeners, type, fn)),
    });
    const fakeWindow = {
      addEventListener: vi.fn((type: string, fn: EventListenerOrEventListenerObject) => addListener(winListeners, type, fn)),
      removeEventListener: vi.fn((type: string, fn: EventListenerOrEventListenerObject) => removeListener(winListeners, type, fn)),
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      location: { reload: vi.fn() },
    };
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', fakeWindow);
    vi.stubGlobal('localStorage', {
      getItem: () => null,
      setItem: () => {},
      removeItem: () => {},
    });

    const workers: MockWorkerInstance[] = [];
    let count = 0;
    class FakeWorker {
      constructor(url: URL | string) {
        const inst = workerFactory(String(url), count++);
        workers.push(inst);
        return inst as unknown as FakeWorker;
      }
    }
    vi.stubGlobal('Worker', FakeWorker);
    return { doc, fakeWindow, workers, winListeners, docListeners };
  }

  it.each(['lost', 'restored', 'timeout', 'season', 'switch', 'close'])('先頭コマ復旧 %s', async order => {
    const actual = await vi.importActual<typeof import('../../renderer/glRenderer')>('../../renderer/glRenderer');
    vi.useFakeTimers();
    const { doc } = setupDomAndWorkerMock(url => ({
      url, onmessage: null, onerror: null, postMessage: vi.fn(), terminate: vi.fn(),
    }));
    const root = doc.body as unknown as Element;
    const mock = createMockGl();
    const { canvas, emit } = createMockCanvas(mock.gl);
    const params = createUseGameWorkersTestParams({ canvasRef: { current: canvas } });
    const queue = new Map<number, FrameRequestCallback>();
    let id = 0;
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { queue.set(++id, cb); return id; });
    vi.stubGlobal('cancelAnimationFrame', (key: number) => queue.delete(key));
    const draw = () => act(() => {
      const frames = [...queue.values()];
      queue.clear();
      frames.forEach(cb => cb(performance.now()));
    });
    vi.mocked(BoardGLRenderer).mockImplementationOnce(function () {
      return new actual.BoardGLRenderer(canvas, 4);
    });
    const seasons = [1, 2].map(season_id => ({
      season_id, season_number: season_id, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
    }));
    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons });
    vi.spyOn(api, 'listTimelapseFrames').mockImplementation(async sid => ({
      season: seasons[sid - 1], factions: [], frames: (sid === 1 ? [1, 2] : [3]).map(frame => ({
        id: frame, board_width: 4, board_height: 4, tick_number: frame, created_at: '',
      })),
    }));
    let release!: (r: Response) => void;
    const first = new Promise<Response>(resolve => { release = resolve; });
    const response = () => new Response(new Uint8Array(128));
    const fetchFrame = vi.fn(async () => response()).mockReturnValueOnce(first);
    let tl!: ReturnType<typeof useTimelapseController>;
    let ready = true;
    function Host() {
      const [allowed, setReady] = useState(true);
      ready = allowed;
      tl = useTimelapseController({ ...params, glPlaybackReady: allowed, showTimelapseLeaderboard: false,
        setMobileMenuOpen: vi.fn() });
      useGameWorkers({ ...params, ...tl, setGlPlaybackReady: setReady });
      return null;
    }
    const flush = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });
    try {
      act(() => render(h(Host, {}), root));
      params.logicWorkerRef.current = null;
      vi.stubGlobal('Worker', undefined);
      if (order === 'season') {
        vi.stubGlobal('fetch', async () => response());
        await act(() => tl.openTimelapse(2));
        await flush();
        expect(tl.lastTimelapseFrameIdRef.current).toBe(3);
      }
      vi.stubGlobal('fetch', fetchFrame);
      void tl.openTimelapse(1);
      await flush();
      expect(fetchFrame).toHaveBeenCalledOnce();
      act(() => { emit('webglcontextlost'); });
      if (order === 'restored') {
        act(() => { emit('webglcontextrestored'); });
        draw();
        expect(ready).toBe(false);
      }
      if (order === 'switch') await act(() => tl.openTimelapse(2));
      if (order === 'close') act(() => tl.closeTimelapse());
      release(response());
      await flush();
      if (order === 'close') {
        expect(tl.lastTimelapseGpuRef.current).toBeNull();
        expect(tl.timelapseMode).toBe(false);
        return;
      }
      if (order === 'timeout') await act(async () => { await vi.advanceTimersByTimeAsync(15001); });
      if (order !== 'restored') act(() => { emit('webglcontextrestored'); });
      expect(ready).toBe(false);
      const playing = tl.timelapsePlaying;
      act(() => {
        tl.timelapseControls.bar.onTogglePlay();
        tl.timelapseControls.bar.onSeekIndex(1);
      });
      expect(tl.timelapsePlaying).toBe(playing);
      expect(tl.timelapseIndex).toBe(0);
      draw();
      await flush();
      expect(ready).toBe(true);
      expect(tl.lastTimelapseFrameIdRef.current).toBe(order === 'switch' ? 3 : 1);
      if (order !== 'switch') {
        await act(async () => { await vi.advanceTimersByTimeAsync(901); });
        await flush();
        expect(tl.timelapseDisplayedIndex).toBe(1);
      }
    } finally {
      act(() => render(null, root));
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });
  it('復旧待ちの期限後も盤面描画が完了したら再生可能に戻す', () => {
    const { doc } = setupDomAndWorkerMock(url => ({
      url, onmessage: null, onerror: null, postMessage: vi.fn(), terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const ready = vi.fn();
    const params = createUseGameWorkersTestParams({ setGlPlaybackReady: ready });
    function Host() { useGameWorkers(params); return null; }
    try {
      act(() => render(h(Host, {}), container));
      const renderer = params.rendererRef.current!;
      act(() => renderer.onContextLost?.());
      act(() => renderer.onContextRestoreFailed?.(new Error('timeout')));
      expect(ready).toHaveBeenLastCalledWith(false);
      act(() => renderer.onContextRestoreRendered?.());
      expect(ready).toHaveBeenLastCalledWith(true);
    } finally {
      act(() => render(null, container));
      vi.unstubAllGlobals();
    }
  });
  it.each(['http', 'ws', 'lost'])('包囲の成立と陥落間近のFX・SEは現行盤面で一度ずつ %s', async order => {
    const { doc } = setupDomAndWorkerMock(url => ({
      url, onmessage: null, onerror: null, postMessage: vi.fn(), terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const params = createUseGameWorkersTestParams({ siegeFxListRef: { current: [] } });
    const create = vi.spyOn(encirclement, 'createEncirclementSyncController');
    const play = vi.spyOn(sound, 'playEncirclementSound').mockImplementation(() => {});
    vi.spyOn(sound, 'playSharedEffectSound').mockImplementation(async (_, run, options) => {
      if (!options?.canPlay?.()) return false;
      run();
      return true;
    });
    let version = 1;
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, json: async () => ({
      board_version: version, cells: version === 1 ? [] : [[5, 2, version - 1]],
    }) })));
    function Host() { useGameWorkers(params); return null; }
    try {
      act(() => render(h(Host, {}), container));
      const ctrl = create.mock.results[0].value as ReturnType<typeof encirclement.createEncirclementSyncController>;
      const raw = params.buffersRef.current!.rawCells;
      raw[40] = 1;
      raw[44] = 2;
      Object.assign(params.rendererRef.current!, {
        getCssSize: () => ({ width: 800, height: 600 }), camera: { cx: 5, cy: 0, zoom: 10 },
      });
      Object.assign(params.stateRef.current.season.game_rules!, { encirclement_capture_ticks: 3 });
      ctrl.noteSnapshotBoardVersion(1, 1, true, 1);
      await ctrl.refreshEncirclementTicks();
      for (version = 2; version <= 3; version++) {
        const before = play.mock.calls.length;
        if (order === 'ws') ctrl.noteDiffBoardVersion(version);
        await ctrl.refreshEncirclementTicks();
        if (order !== 'ws') {
          expect(params.siegeFxListRef!.current).toHaveLength(before);
          expect(play).toHaveBeenCalledTimes(before);
        }
        if (order === 'lost') raw[44] = 3;
        ctrl.noteDiffBoardVersion(version);
        ctrl.noteDiffBoardVersion(version);
        const expected = order === 'lost' ? 0 : version - 1;
        expect(params.siegeFxListRef!.current).toHaveLength(expected);
        expect(play).toHaveBeenCalledTimes(expected);
      }
      if (order !== 'lost') expect(params.siegeFxListRef!.current.map(fx => fx.label)).toEqual(['包囲!', '陥落間近!']);
    } finally {
      render(null, container);
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('2体目の Worker 生成例外時に生成済みリソースを解放し、アンマウント重複でも二重解放しない', () => {
    const { doc, workers, winListeners } = setupDomAndWorkerMock((url, idx) => {
      if (idx === 1) {
        throw new Error('SecurityError: logic worker blocked');
      }
      return { url, onmessage: null, onerror: null, postMessage: vi.fn(), terminate: vi.fn() };
    });
    const container = doc.body as unknown as Element;
    const params = createUseGameWorkersTestParams();
    let latestStartupError: string | null = null;

    function Host() {
      const res = useGameWorkers(params);
      latestStartupError = res.workerStartupError;
      return h(BoardViewportOverlays, {
        glContextStatus: res.glContextStatus,
        workerStartupError: res.workerStartupError,
        boardLoaded: false,
        timelapseMode: false,
        metadataError: null,
        onRetryMetadata: vi.fn(),
      });
    }

    try {
      act(() => render(h(Host, {}), container));

      expect(latestStartupError).toContain('盤面計算 Worker');
      expect(latestStartupError).toContain('SecurityError: logic worker blocked');
      expect(doc.body.textContent).toContain('盤面計算 Worker');
      expect(doc.body.textContent).toContain('ページを再読み込み');
      expect(doc.body.textContent).not.toContain('盤面を読み込み中');
      expect(workers).toHaveLength(1);
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(mockRendererInstances[0].dispose).toHaveBeenCalledTimes(1);
      expect(winListeners.get('resize')?.size ?? 0).toBe(0);
      expect(params.netWorkerRef.current).toBeNull();
      expect(params.logicWorkerRef.current).toBeNull();
      expect(params.rendererRef.current).toBeNull();
      expect(params.boardSyncedRef?.current).toBe(false);
      expect(params.rejectAllBatchWaitersRef.current).toHaveBeenCalledTimes(1);
      expect(params.refreshMetadata).not.toHaveBeenCalled();

      // アンマウントが重複しても二重解放されない
      act(() => render(null, container));
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(mockRendererInstances[0].dispose).toHaveBeenCalledTimes(1);
      expect(params.rejectAllBatchWaitersRef.current).toHaveBeenCalledTimes(1);
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });

  it('通信側の非同期 404（モジュール読込失敗）＋メタデータ成功でも読み込み中のままにせずエラー表示と解放を行う', async () => {
    const { doc, workers, winListeners, docListeners } = setupDomAndWorkerMock((url) => ({
      url,
      onmessage: null,
      onerror: null,
      postMessage: vi.fn(),
      terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const params = createUseGameWorkersTestParams({
      refreshMetadata: vi.fn(async () => {
        // メタデータ取得自体は成功して metadataError は null のまま
      }),
    });
    let latestStartupError: string | null = null;

    function Host() {
      const res = useGameWorkers(params);
      latestStartupError = res.workerStartupError;
      return h(BoardViewportOverlays, {
        glContextStatus: res.glContextStatus,
        workerStartupError: res.workerStartupError,
        boardLoaded: false,
        timelapseMode: false,
        metadataError: null,
        onRetryMetadata: vi.fn(),
      });
    }

    try {
      act(() => render(h(Host, {}), container));
      expect(params.refreshMetadata).toHaveBeenCalledTimes(1);
      expect(latestStartupError).toBeNull();
      expect(doc.body.textContent).toContain('盤面を読み込み中');

      // 通信 Worker のモジュール読込が 404 で失敗（メッセージ未受信のまま onerror 発火）
      act(() => {
        workers[0].onerror?.({ message: '' } as ErrorEvent);
      });

      expect(latestStartupError).toContain('通信 Worker');
      expect(doc.body.textContent).toContain('通信 Worker');
      expect(doc.body.textContent).toContain('ページを再読み込み');
      expect(doc.body.textContent).not.toContain('盤面を読み込み中');
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(workers[1].terminate).toHaveBeenCalledTimes(1);
      expect(mockRendererInstances[0].dispose).toHaveBeenCalledTimes(1);
      expect(winListeners.get('resize')?.size ?? 0).toBe(0);
      expect(winListeners.get('online')?.size ?? 0).toBe(0);
      expect(docListeners.get('visibilitychange')?.size ?? 0).toBe(0);
      expect(params.cancelPendingMetadataRefresh).toHaveBeenCalledTimes(1);

      // アンマウント重複でも二重解放されない
      act(() => render(null, container));
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(workers[1].terminate).toHaveBeenCalledTimes(1);
      expect(mockRendererInstances[0].dispose).toHaveBeenCalledTimes(1);
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });

  it('Logic 側の非同期起動失敗を処理し、正常起動後の一時エラーとは区別する', () => {
    const { doc, workers } = setupDomAndWorkerMock((url) => ({
      url,
      onmessage: null,
      onerror: null,
      postMessage: vi.fn(),
      terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const params1 = createUseGameWorkersTestParams();
    let error1: string | null = null;

    function Host1() {
      const res = useGameWorkers(params1);
      error1 = res.workerStartupError;
      return null;
    }

    try {
      act(() => render(h(Host1, {}), container));
      // 通信側は正常起動済みだが、Logic 側が初回応答前に onerror で起動失敗
      act(() => {
        workers[0].onmessage?.({ data: { type: 'wsStatus', connected: true, wsGen: 1 } } as MessageEvent);
        workers[1].onerror?.({ message: 'Failed to load module' } as ErrorEvent);
      });
      expect(error1).toContain('盤面計算 Worker');
      expect(error1).toContain('Failed to load module');
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(workers[1].terminate).toHaveBeenCalledTimes(1);
      act(() => render(null, container));

      // 正常起動後に発生した一時エラーは起動失敗扱いにせずトースト通知のみ
      const params2 = createUseGameWorkersTestParams();
      let error2: string | null = null;
      function Host2() {
        const res = useGameWorkers(params2);
        error2 = res.workerStartupError;
        return null;
      }
      act(() => render(h(Host2, {}), container));
      const net2 = workers[2];
      const logic2 = workers[3];
      act(() => {
        net2.onmessage?.({ data: { type: 'wsStatus', connected: true, wsGen: 1 } } as MessageEvent);
        logic2.onmessage?.({ data: { type: 'labelsComputed', labelGen: 1, labels: [] } } as MessageEvent);
        net2.onerror?.({ message: 'temporary net error' } as ErrorEvent);
        logic2.onerror?.({ message: 'temporary logic error' } as ErrorEvent);
      });
      expect(error2).toBeNull();
      expect(net2.terminate).not.toHaveBeenCalled();
      expect(logic2.terminate).not.toHaveBeenCalled();
      expect(params2.addToast).toHaveBeenCalledWith('通信処理エラー: temporary net error', 'error');
      expect(params2.addToast).toHaveBeenCalledWith('画面処理エラー: temporary logic error', 'error');
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });

  it('初期メッセージ送出失敗時も生成済み Worker とレンダラーを解放してエラー表示する', () => {
    const { doc, workers } = setupDomAndWorkerMock((url, idx) => ({
      url,
      onmessage: null,
      onerror: null,
      postMessage:
        idx === 0
          ? vi.fn(() => {
              throw new Error('DataCloneError: init failed');
            })
          : vi.fn(),
      terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const params = createUseGameWorkersTestParams();
    let startupErr: string | null = null;

    function Host() {
      const res = useGameWorkers(params);
      startupErr = res.workerStartupError;
      return null;
    }

    try {
      act(() => render(h(Host, {}), container));
      expect(startupErr).toContain('通信 Worker');
      expect(startupErr).toContain('DataCloneError: init failed');
      expect(workers[0].terminate).toHaveBeenCalledTimes(1);
      expect(workers[1].terminate).toHaveBeenCalledTimes(1);
      expect(mockRendererInstances[0].dispose).toHaveBeenCalledTimes(1);
      expect(params.refreshMetadata).not.toHaveBeenCalled();
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });

  it('盤面サイズ変更時のバッファ確保失敗では操作を停止して復旧案内し、SABのみ失敗時は非共有へフォールバックして新サイズで再同期する', () => {
    const origSab = globalThis.SharedArrayBuffer;
    const origAb = globalThis.ArrayBuffer;
    const { doc, workers } = setupDomAndWorkerMock((url) => ({
      url,
      onmessage: null,
      onerror: null,
      postMessage: vi.fn(),
      terminate: vi.fn(),
    }));
    const container = doc.body as unknown as Element;
    const params = createUseGameWorkersTestParams();
    params.boardSyncedRef = { current: true };
    params.boardSyncConnSeqRef = { current: 7 };

    function Host() {
      useGameWorkers(params);
      return null;
    }

    try {
      act(() => render(h(Host, {}), container));
      const net = workers[0];
      const origBuf = params.buffersRef.current;
      const origBufGen = params.bufferGenRef.current;
      vi.mocked(net.postMessage).mockClear();
      vi.mocked(params.setBoardLoaded).mockClear();
      vi.mocked(params.addToast).mockClear();

      // 1. SAB と ArrayBuffer の両方が失敗 → 旧バッファを混ぜず、操作停止・同期解除・復旧案内
      vi.stubGlobal('self', { crossOriginIsolated: true });
      vi.stubGlobal(
        'SharedArrayBuffer',
        class FailingSab {
          constructor() {
            throw new RangeError('SAB fail');
          }
        }
      );
      vi.stubGlobal(
        'ArrayBuffer',
        class FailingAb {
          constructor() {
            throw new RangeError('AB fail');
          }
        }
      );
      act(() => {
        net.onmessage?.({ data: { type: 'sizeMismatch', boardWidth: 32, boardHeight: 24 } } as MessageEvent);
      });
      expect(params.buffersRef.current).toBe(origBuf);
      expect(params.bufferGenRef.current).toBe(origBufGen + 1);
      expect(params.boardSyncedRef.current).toBe(false);
      expect(params.boardSyncConnSeqRef.current).toBeNull();
      expect(params.setBoardLoaded).toHaveBeenCalledWith(false);
      expect(net.postMessage).not.toHaveBeenCalled();
      expect(params.addToast).toHaveBeenCalledWith(
        expect.stringContaining('再読み込み'),
        'error'
      );

      // 2. SAB のみ失敗・ArrayBuffer は成功 → 非共有へフォールバックし新サイズで resizeBuffers を送信
      vi.stubGlobal('ArrayBuffer', origAb);
      params.boardSyncedRef.current = true;
      params.boardSyncConnSeqRef.current = 7;
      act(() => {
        net.onmessage?.({ data: { type: 'sizeMismatch', boardWidth: 32, boardHeight: 24 } } as MessageEvent);
      });
      expect(params.buffersRef.current?.sabEnabled).toBe(false);
      expect(params.buffersRef.current?.boardWidth).toBe(32);
      expect(params.buffersRef.current?.boardHeight).toBe(24);
      expect(params.boardSyncedRef.current).toBe(false);
      expect(params.boardSyncConnSeqRef.current).toBeNull();
      expect(net.postMessage).toHaveBeenCalledWith(
        expect.objectContaining({
          type: 'resizeBuffers',
          boardWidth: 32,
          boardHeight: 24,
          sabEnabled: false,
        })
      );
    } finally {
      vi.stubGlobal('SharedArrayBuffer', origSab);
      vi.stubGlobal('ArrayBuffer', origAb);
      render(null, container);
      vi.unstubAllGlobals();
    }
  });

  it('showBorders の変更を保存しレンダラーへ反映しつつ他設定と独立して復元する', () => {
    const store = new Map<string, string>();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => { store.set(key, value); },
    });
    vi.stubGlobal('document', new FakeDocument());
    const container = document.createElement('div');
    const renderer = {
      overlayMode: 0,
      showCoreMarker: true,
      showBorders: true,
      showGrid: true,
      maxLayers: 10,
      maxDevelopment: 5,
      assimilationRequiredTicks: 10,
      requestRender: vi.fn(),
      updateFactionMetadata: vi.fn(),
    };
    const makeParams = (overrides: Partial<UseRendererDisplaySyncParams> = {}): UseRendererDisplaySyncParams => ({
      rendererRef: { current: renderer as unknown as UseRendererDisplaySyncParams['rendererRef']['current'] },
      buffersRef: { current: null },
      netWorkerRef: { current: null },
      logicWorkerRef: { current: null },
      boardLabelVersionRef: { current: 0 },
      inFlightLabelBoardVersionRef: { current: 0 },
      labelRecomputeInFlightRef: { current: false },
      labelFailRetryCountRef: { current: 0 },
      labelGenRef: { current: 0 },
      recomputeTimerRef: { current: null },
      labelFailRetryTimerRef: { current: null },
      labelsStaleRef: { current: false },
      labelDirtyRef: { current: false },
      factionLabelsRef: { current: [] },
      timelapseModeRef: { current: false },
      timelapseCacheRef: { current: new Map() },
      lastTimelapseFrameIdRef: { current: null },
      lastTimelapseGpuRef: { current: null },
      effectiveFactionsForRender: [],
      factions: [],
      timelapseMode: false,
      user: null,
      myWarSet: new Set(),
      alliances: [],
      pinnedFactionId: 0,
      setPinnedFactionId: vi.fn(),
      modal: null,
      showFactionNames: false,
      showGrid: true,
      showCoreMarker: true,
      showBorders: true,
      effectiveOverlayMode: 0,
      showAutoPaintTargets: false,
      autoPaintEditActive: false,
      autoPaintEditTool: 'pan',
      autoPaintDraft: null,
      autoPaintSelectedRectIndex: null,
      highlightedLogArea: null,
      seasonMaxLayers: 10,
      seasonAssimilationRequiredTicks: 10,
      clearScheduledLabelRecompute: vi.fn(),
      clearLabelFailRetry: vi.fn(),
      requestTimelapseLabels: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      ...overrides,
    });
    function Harness(props: { showBorders: boolean; showGrid?: boolean; showCoreMarker?: boolean }) {
      useRendererDisplaySync(makeParams(props));
      return null;
    }

    try {
      // 未保存・破損時の既定ONを確認
      expect(loadBoolPref('seiryokuzu_show_borders', true)).toBe(true);
      store.set('seiryokuzu_show_borders', 'corrupt');
      expect(loadBoolPref('seiryokuzu_show_borders', true)).toBe(true);
      store.delete('seiryokuzu_show_borders');

      act(() => render(h(Harness, { showBorders: false, showGrid: true, showCoreMarker: true }), container));
      expect(store.get('seiryokuzu_show_borders')).toBe('0');
      expect(renderer.showBorders).toBe(false);
      expect(renderer.showGrid).toBe(true);
      expect(renderer.showCoreMarker).toBe(true);

      // 再マウント時に保存値から false を復元する
      act(() => render(null, container));
      const restoredOff = loadBoolPref('seiryokuzu_show_borders', true);
      expect(restoredOff).toBe(false);

      act(() => render(h(Harness, { showBorders: true, showGrid: false, showCoreMarker: false }), container));
      expect(store.get('seiryokuzu_show_borders')).toBe('1');
      expect(renderer.showBorders).toBe(true);
      expect(renderer.showGrid).toBe(false);
      expect(renderer.showCoreMarker).toBe(false);
      expect(loadBoolPref('seiryokuzu_show_borders', true)).toBe(true);
    } finally {
      render(null, container);
      vi.unstubAllGlobals();
    }
  });
});

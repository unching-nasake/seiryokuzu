import { loadFinalLeader } from './finalLeader';
import type { ActionHelpTopic } from '../shared/protocol';
import { level, diplomacyChanges, emit, tint } from './mapEffects';
import { buildAutoPaintHud, buildCessionHud } from './editorHud';
import { useBoardViewState } from './hooks/useBoardViewState';
import { useMapPreferences } from './hooks/useMapPreferences';
import { createGeographySignal } from './hooks/useProtectorateConnectivity';
import { useLiveSignal } from './hooks/useLiveSignal';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import {
  pendingSupportQuotas,
  campaignStats,
  groupWarsByCampaignId,
} from '../shared/diplomacy';
import { isIosNonStandaloneBrowser } from '../shared/notifications';
import {
  ActionMode,
  AutoPaintTargets,
  CessionSpan,
  DEFAULT_ASSIMILATION_MAX_DISTANCE,
  DiplomacyState,
  FactionSummary,
  MAX_LAYERS,
  UserProfile,
  WireActionMode,
} from '../shared/protocol';
import { resolveTimelapseFrameRenderRules } from '../shared/timelapse';
import { isSoundMuted } from '../shared/sound';
import { setPreloadReloadBlocker } from '../shared/preloadRecovery';
import { LazyAdminPage, LazyDebugPanel } from './HudSubcomponents';
import type { FactionModalTab } from './FactionModal';
import { BoardViewportOverlays, WebGlUnsupportedView } from './BoardViewportOverlays';
import { BottomHudHost } from './BottomHudHost';
import { GameModalsHost } from './GameModalsHost';
import { Minimap } from './Minimap';
import { TimelapseLeaderboard } from './lazyControls';
import { HighlightedLogArea, TopBannerStack } from './TopBannerStack';
import {
  isAdminPath,
  loadRecentColorsPref,
  PendingWarAction,
  resolveNextOverlayMode,
} from './appHelpers';
import { ToastStack } from './ToastStack';
import { retryMapLabels } from './hooks/gameWorkers/logicWorkerHandler';
import { needsFactionColors } from '../renderer/glRenderer';
import { mapAnchorsReady, mapDisplayReady, mapDiplomacyReady, saveLiveMapImage } from './liveMapImage';
import { TopNavBar } from './TopNavBar';
import { useCompactViewport } from './useCompactViewport';
import { useMultiSelectController } from './useMultiSelectController';
import { useToastManager } from './useToastManager';
import { useNotificationController } from './hooks/useNotificationController';
import { useAutoPaintEditor } from './hooks/useAutoPaintEditor';
import { useBoardNavigation } from './hooks/useBoardNavigation';
import { useCanvasInteraction } from './hooks/useCanvasInteraction';
import { AppModal, useGameSessionActions } from './hooks/useGameSessionActions';
import { useKeyboardShortcuts } from './hooks/useKeyboardShortcuts';
import { useMetadataSync } from './hooks/useMetadataSync';
import { api, ApiError } from '../shared/api';
import { executeRespondCeasefire } from './modals/ceasefireActions';
import { useCeasefireTermsController } from './hooks/useCeasefireTermsController';
import { useCessionController } from './hooks/useCessionController';
import { useAbandonController } from './hooks/useAbandonController';
import { useGameWorkers } from './hooks/useGameWorkers';
import type { WsAuthIdentity, WsSessionIdentityState } from './hooks/gameWorkers/types';
import { GlContextStatus } from './hooks/glContextGuard';
import { useAppDiplomacySets } from './hooks/useAppDiplomacySets';
import { useTimelapseController } from './hooks/useTimelapseController';
import { useTimelapseDerivedState } from './hooks/useTimelapseDerivedState';
import { useInspectBridge } from './hooks/useInspectBridge';
import {
  getBoardCanvasClassName,
  handleBoardContextMenu,
} from './hooks/canvasInteraction/boardContextMenu';
import { useAppViewCallbacks } from './hooks/useAppViewCallbacks';
import { PendingAdminOperationsContext, usePendingAdminOperations } from './admin/pendingAdminOperations';

export function App() {
  const [routeAdmin, setRouteAdmin] = useState<boolean>(isAdminPath);
  const pendingAdminOperations = usePendingAdminOperations();

  useEffect(() => {
    const onPop = () => setRouteAdmin(isAdminPath());
    window.addEventListener('popstate', onPop);
    return () => window.removeEventListener('popstate', onPop);
  }, []);

  const navigateTo = useCallback((path: '/' | '/admin') => {
    if (window.location.pathname !== path) {
      window.history.pushState({}, '', path);
    }
    setRouteAdmin(path === '/admin');
  }, []);

  return (
    <PendingAdminOperationsContext.Provider value={pendingAdminOperations}>
      {routeAdmin
        ? <LazyAdminPage onBackToMap={() => navigateTo('/')} />
        : <GameView onOpenAdmin={() => navigateTo('/admin')} />}
    </PendingAdminOperationsContext.Provider>
  );
}

function GameView({ onOpenAdmin }: { onOpenAdmin: () => void }) {
  // マップ画面の起動後は追加モーダル・編集バーの読込失敗を各UIの再試行・戻るで扱い、自動再読込で編集状態を消さない
  useEffect(() => {
    setPreloadReloadBlocker('game-view', true);
    return () => setPreloadReloadBlocker('game-view', false);
  }, []);
  const { isMobile, isTouchUi } = useCompactViewport();
  const {
    canvasRef, labelCanvasRef, labelCtxRef, rendererRef, buffersRef,
    encirclementTicksMapRef, encirclementActiveMapRef, encirclementVersionRef, netWorkerRef, logicWorkerRef, nextInspectReqIdRef,
    hoverInspectReqIdRef, hoverInspectFailedRef, selectInspectReqIdRef, pendingWarInspectReqIdRef,
    nextActionIdRef, bufferGenRef, labelGenRef, refreshActiveInspectRef,
    refreshHoverFromLastMouseRef, factionLabelsRef, labelDirtyRef, boardLabelVersionRef,
    labelRecomputeInFlightRef, pendingFocusFactionRef, focusFactionAnchorRef,
    labelFailRetryCountRef, fxListRef, siegeFxListRef, hoverInfoRef, selectedInfoRef, season, setSeason,
    boardWidth, setBoardWidth, boardHeight, setBoardHeight,
  } = useBoardViewState();
  const [user, setUser] = useState<UserProfile | null>(null);
  const [factions, setFactions] = useState<FactionSummary[]>([]);
  const [pointRefreshSeq, setPointRefreshSeq] = useState(0);
  const [factionRefreshSeq, setFactionRefreshSeq] = useState<number>(0);
  const [diplomacy, setDiplomacy] = useState<DiplomacyState>({
    wars: [],
    ceasefire_proposals: [],
    truces: [],
    cession_proposals: [],
  });
  const [factionInitialTab, setFactionInitialTab] = useState<FactionModalTab | undefined>(
    undefined
  );
  const showFactionNamesRef = useRef(true);
  const [mapSettingsOpen, setMapSettingsOpen] = useState<boolean>(false);
  const mapMenuRef = useRef<HTMLDivElement | null>(null);
  const headerRef = useRef<HTMLElement | null>(null);
  const [actionMode, setActionMode] = useState<ActionMode>(0);
  const [selectedColorId, setSelectedColorId] = useState<number>(0);
  const [singleSupport, setSingleSupport] = useState(true);
  const [paintColorId, setPaintColorId] = useState<number | null>(null);
  const [paintPaletteOpen, setPaintPaletteOpen] = useState<boolean>(false);
  const [eyedropperActive, setEyedropperActive] = useState<boolean>(false);
  const [recentColors, setRecentColors] = useState<number[]>(loadRecentColorsPref);
  const [boardLoaded, setBoardLoaded] = useState<boolean>(false);
  const [onboardingDismissed, setOnboardingDismissed] = useState<boolean>(false);
  const [selectedCell, setSelectedCell] = useState<{ x: number; y: number } | null>(null);
  const [factionSpawnCell, setFactionSpawnCell] = useState<{ x: number; y: number } | null>(null);
  const [factionSpawnPickActive, setFactionSpawnPickActive] = useState<boolean>(false);
  const factionSpawnPickActiveRef = useRef<boolean>(false);
  factionSpawnPickActiveRef.current = factionSpawnPickActive;
  const [factionCreateDraft, setFactionCreateDraft] = useState<{
    name: string;
    colorId: number;
  } | null>(null);
  const [pinnedFactionId, setPinnedFactionId] = useState<number>(0);
  const [highlightedLogArea, setHighlightedLogArea] = useState<HighlightedLogArea | null>(null);
  const highlightedLogAreaRef = useRef<HighlightedLogArea | null>(null);
  highlightedLogAreaRef.current = highlightedLogArea;
  const reducedMotionRef = useRef<boolean>(
    typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia('(prefers-reduced-motion: reduce)').matches
      : false
  );
  const {
    multiSupport, handleToggleMultiSupport,
    confirmTapMode, setConfirmTapMode, showMinimap, handleToggleShowMinimap,
    showTimelapseLeaderboard, handleToggleTimelapseLeaderboard, toggleTimelapseLeaderboard,
  } = useMapPreferences();
  const [timelapseShortcutsOpen, setTimelapseShortcutsOpen] = useState<boolean>(false);
  const [soundMuted, setSoundMutedState] = useState<boolean>(isSoundMuted);
  const iosPwaHint = isIosNonStandaloneBrowser();
  const [mobileMenuOpen, setMobileMenuOpen] = useState<boolean>(false);
  const [geography] = useState(createGeographySignal);
  const [subscribeSummary, notifySummary] = useLiveSignal();
  const [cessionActionSeq, setCessionActionSeq] = useState(0);
  const [boardSummarySeq, setBoardSummarySeq] = useState(0);
  const boardSummaryTimerRef = useRef<number | null>(null);
  const scheduleAutoPaintSummaryRefreshRef = useRef<() => void>(() => {});
  const autoPaintModalTargetsRef = useRef<AutoPaintTargets | null>(null);
  const rankingFactionsRef = useRef(false);
  const protectorateTabOpenRef = useRef(false);
  const ceasefireModalOpenRef = useRef(false);
  const [subscribeLogsLive, setLogsLiveSignal] = useLiveSignal();
  const [logsResetSignal, setLogsResetSignal] = useState(0);
  const [subscribeOnlineUsersLive, setOnlineUsersLiveSignal] = useLiveSignal();
  const [wsConnected, setWsConnected] = useState(false);
  const wsConnectedRef = useRef(false);
  wsConnectedRef.current = wsConnected;
  const glContextStatusRef = useRef<GlContextStatus>('ok');
  const glContextLossSeqRef = useRef<number>(0);
  const liveViewGenRef = useRef<number>(0);
  const [onlineUserCount, setOnlineUserCount] = useState<number | null>(null);
  const onlineCountFromWsRef = useRef(false);
  const onlineCountWsGenRef = useRef(0);
  const hasWsConnectedOnceRef = useRef(false);
  const appliedDiplomacySeqRef = useRef(-1);
  const appliedUserSeqRef = useRef(-1);
  const onNeedActionableListRefreshRef = useRef<
    ((kinds: { joinRequest: boolean; diplomacy: boolean; pointRequest?: boolean }) => void) | null
  >(null);
  const onBrowserNotifClickRef = useRef<() => void>(() => {});
  const unmountedRef = useRef(false);
  const [logoutBusy, setLogoutBusy] = useState(false);
  const [logoutUnconfirmed, setLogoutUnconfirmed] = useState(false);
  const logoutBusyRef = useRef(false);
  const pendingLogoutIdRef = useRef<string | null>(null);
  const authGenRef = useRef(0);
  const userInitializedRef = useRef(false);
  const apVersionRef = useRef(0);
  const discountDebtVersionRef = useRef(0);
  const autoPaintVersionRef = useRef(0);
  const factionRoleVersionRef = useRef(0);
  const autoPaintModalDirtyRef = useRef(false);
  const authModalBusyRef = useRef(false);
  const clientInstanceIdRef = useRef<string>(
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
  );
  const syncUserAutoPaintRef = useRef<(payload: unknown) => UserProfile | null>(() => null);
  const syncUserAutoPaintStable = useCallback(
    (payload: unknown) => syncUserAutoPaintRef.current(payload),
    []
  );
  const resetPrivateStateOnAuthLossRef = useRef<() => void>(() => {});
  const preReloadFactionIdRef = useRef<number>(0);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const pendingUserEventsRef = useRef<Array<{ event: any; wsGen?: number; queuedAtMs: number }>>([]);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const processServerEventRef = useRef<(e: any, wsGen?: number) => void>(() => {});
  const seasonInitializedRef = useRef(false);
  const wsGenRef = useRef(1);

  const [modal, setModal] = useState<AppModal>(null);
  const [helpTopic, setHelpTopic] = useState<ActionHelpTopic>();
  useLayoutEffect(() => {
    if (modal !== 'help') setHelpTopic(undefined);
  }, [modal]);
  const modalRef = useRef(modal);
  modalRef.current = modal;
  const autoPaintModalCloseRef = useRef<(() => void) | null>(null);
  const receivedInitialTickSyncWsGenRef = useRef<number | null>(null);
  const [pendingWar, setPendingWar] = useState<PendingWarAction | null>(null);
  const pendingWarRef = useRef<PendingWarAction | null>(null);
  pendingWarRef.current = pendingWar;
  const [pendingJoinFactionId, setPendingJoinFactionId] = useState<number | null>(null);
  // 送信アクションとサーバー応答 (STATUS_WAR_CONFIRM / OK / ERROR) のレースを防ぐ FIFO キュー
  const sentActionQueueRef = useRef<
    Array<{
      id: number;
      x: number;
      y: number;
      mode: WireActionMode;
      colorId: number;
      costAp: number;
      costKnown: boolean;
      warTargetFactionId?: number;
      batchActionId?: number;
      wasBatch?: boolean;
      timedOut?: boolean;
      batchSelectionGen?: number;
      batchTargetLayer?: number | null;
      batchExpectedNextLayer?: number;
      batchMaxLayers?: number;
    }>
  >([]);

  const {
    activeWarCount,
    myWarSet,
    myTruceSet,
    factionMap,
    factionMapRef,
  } = useAppDiplomacySets({
    diplomacy,
    userFactionId: user?.faction_id,
    factions,
  });

  const stateRef = useRef({
    boardWidth,
    boardHeight,
    boardLoaded,
    user,
    factions,
    diplomacy,
    myWarSet,
    myTruceSet,
    season,
    actionMode,
    selectedColorId,
    paintColorId,
    singleSupport,
    multiSupport,
    eyedropperActive,
    selectedCell,
    pinnedFactionId,
    confirmTapMode,
  });
  stateRef.current = {
    boardWidth,
    boardHeight,
    boardLoaded,
    user,
    factions,
    diplomacy,
    myWarSet,
    myTruceSet,
    season,
    actionMode,
    selectedColorId,
    paintColorId,
    singleSupport,
    multiSupport,
    eyedropperActive,
    selectedCell,
    pinnedFactionId,
    confirmTapMode,
  };

  const viewingArchiveRef = useRef(false);
  const {
    subscribeInspect,
    subscribeBoardChange,
    notifyMinimapListeners,
    getActiveInfo,
    syncRendererHoverVisuals,
    notifyInspectListeners,
    clearHoverState,
  } = useInspectBridge({
    rendererRef,
    viewingArchiveRef,
    stateRef,
    hoverInfoRef,
    selectedInfoRef,
    nextInspectReqIdRef,
    hoverInspectReqIdRef,
  });

  const {
    toasts,
    addToast,
    dismissToast,
    clearToasts,
    pauseToastTimer,
    resumeToastTimer,
    pauseAllToastTimersForHidden,
    resumeAllToastTimersFromHidden,
  } = useToastManager(unmountedRef);

  const requestOverlayRedrawRef = useRef<() => void>(() => {});
  const onGlContextLostRef = useRef<() => void>(() => {});
  const boardSyncedRef = useRef<boolean>(false);
  const developmentGenRef = useRef(0);
  const boardSyncConnSeqRef = useRef<number | null>(null);
  const autoPaintEditActiveRef = useRef<boolean>(false);
  const resetAutoPaintEditSessionRef = useRef<() => void>(() => {});
  const resetCessionStateRef = useRef<() => void>(() => {});
  const forceRefreshMetadataRef = useRef<() => Promise<void>>(async () => {});
  const focusLogAreaSpansRef = useRef<(spans: ReadonlyArray<CessionSpan>) => boolean>(() => false);
  const focusFactionRef = useRef<(fid: number) => void>(() => {});

  const myFaction = user && user.faction_id > 0 ? factionMap.get(user.faction_id) : undefined;
  const maxLayers = season.game_rules?.max_layers ?? MAX_LAYERS;

  const recordRecentColor = useCallback((cid: number) => {
    const clean = cid & 0xff;
    setRecentColors((prev) => [clean, ...prev.filter((c) => c !== clean)].slice(0, 8));
  }, []);
  const clearScheduledLabelRecomputeRef = useRef<() => void>(() => {});
  const clearLabelFailRetryRef = useRef<() => void>(() => {});
  const reallocateForBoardSizeRef = useRef<(nextWidth: number, nextHeight?: number) => void>(() => {});
  const onBeforeEnterTimelapseRef = useRef<() => void>(() => {});
  const closeNotificationsModalIfOpen = useCallback(() => {
    if (modalRef.current === 'notifications') {
      setModal(null);
    }
  }, []);
  const clearPendingUserEvents = useCallback(() => {
    pendingUserEventsRef.current = [];
  }, []);

  const buildWsUrl = useCallback(() => {
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${proto}//${location.host}/ws`;
  }, []);

  // 意図的な再接続・認証切替前に WS 過去接続フラグをリセットする
  const resetWsDisconnectState = useCallback(() => {
    hasWsConnectedOnceRef.current = false;
    onlineCountFromWsRef.current = false;
  }, []);

  const {
    notifications,
    setNotifications,
    onNotificationsRead,
    browserNotifEnabled,
    browserNotifEnabledRef,
    browserNotifPermission,
    browserNotifUnsupported,
    browserNotifFeedback,
    webPushSubscribed,
    webPushSyncedUserIdRef,
    incomingJoinRequestCount,
    ceasefireOfferCount,
    allianceActionCount,
    cessionOfferCount,
    notificationBadgeCount,
    notifSeqRef,
    notifServerSyncedKeyRef,
    resolvedJoinReqSeqRef,
    joinPermRevokedSeqRef,
    notifModalBusyRef,
    recentSelfAcceptedCeasefireRef,
    knownPhaseRef,
    knownSeasonIdRef,
    knownEndgameBoostRef,
    knownEndgameSeasonIdRef,
    syncWebPushSubscriptionRef,
    fetchServerNotificationsRef,
    closeActiveBrowserNotifs,
    clearNotifReconnectTimer,
    scheduleNotifReconnectFetch,
    clearNotifications,
    handleClearNotificationHistory,
    hydrateNotificationsIfReady,
    syncBrowserNotifPermission,
    markActionNotificationsRead,
    markAllNotificationsRead,
    markNotificationsReadByIds,
    reconcileJoinRequestNotifications,
    reconcileCeasefireNotifications,
    reconcileCessionNotifications,
    clearSelfAcceptCeasefireEntries,
    beginSelfAcceptCeasefire,
    cancelSelfAcceptCeasefire,
    confirmSelfAcceptCeasefire,
    pushNotification,
    handleCeasefireResponded,
    handleJoinRequestResolved,
    preparePushLogout,
    toggleBrowserNotif,
    syncPhaseAndNotify,
    syncEndgameBoostAndNotify,
    clearSeasonNotificationsState,
    resetNotifOnAuthLossStart,
    restoreBrowserNotifOnAuth,
    resetNotifOnLoggedOut,
    resetNotifOnAuthSuccess,
    resetNotifOnMapRegenerated,
  } = useNotificationController({
    setLogoutUnconfirmed,
    pendingLogoutIdRef,
    logoutBusyRef,
    stateRef,
    user,
    seasonId: season.season_id,
    seasonPhase: season.phase,
    diplomacy,
    unmountedRef,
    seasonInitializedRef,
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
    onNeedActionableListRefreshRef,
    preReloadFactionIdRef,
    addToast,
    pauseAllToastTimersForHidden,
    resumeAllToastTimersFromHidden,
    resetPrivateStateOnAuthLossRef,
    onBrowserNotifClickRef,
    closeNotificationsModalIfOpen,
    onClearPendingUserEvents: clearPendingUserEvents,
  });

  const requestOverlayRedrawStable = useCallback(() => requestOverlayRedrawRef.current(), []);
  const resetAutoPaintEditSessionStable = useCallback(
    () => resetAutoPaintEditSessionRef.current(),
    []
  );

  const [glPlaybackReady, setGlPlaybackReady] = useState(true);
  const [showTimelapseWarLines, setShowTimelapseWarLines] = useState(false);
  const showTimelapseWarLinesRef = useRef(showTimelapseWarLines);
  showTimelapseWarLinesRef.current = showTimelapseWarLines;

  const isMultiSelectRunningForTimelapseRef = useRef<() => boolean>(() => false);
  const {
    timelapseMode,
    timelapseSeasonControls,
    timelapseFrames,
    timelapseFactions,
    timelapseAllianceHistory,
    timelapseDiplomacySnapshots,
    timelapseEvents,
    timelapseDisplayedIndex,
    timelapsePlaying,
    timelapseControls,
    timelapseSpeed,
    setTimelapseSpeed,
    timelapseLoading,
    timelapseLoadFailed,
    timelapseOpenError,
    clearTimelapseOpenError,
    timelapseDownloading,
    timelapseDownloadError,
    timelapseDownloadProgress,
    timelapseLeaderboard,
    timelapseModeRef,
    timelapseCacheRef,
    lastTimelapseFrameIdRef,
    inFlightTimelapseLabelsRef,
    timelapsePendingBoardSizeRef,
    lastTimelapseGpuRef,
    resolveTimelapseLabelWaiter,
    requestTimelapseLabels,
    openTimelapse,
    closeTimelapse,
    resetTimelapseOnLifecycleReset,
    cleanupTimelapseOnUnmount,
    downloadTimelapseHtml,
    cancelTimelapseDownload,
  } = useTimelapseController({
    rendererRef,
    logicWorkerRef,
    stateRef,
    showFactionNamesRef,
    showTimelapseWarLinesRef,
    showTimelapseLeaderboard,
    factionLabelsRef,
    labelDirtyRef,
    labelGenRef,
    labelRecomputeInFlightRef,
    labelFailRetryCountRef,
    pendingFocusFactionRef,
    clearScheduledLabelRecomputeRef,
    clearLabelFailRetryRef,
    reallocateForBoardSizeRef,
    onBeforeEnterTimelapseRef,
    isMultiSelectRunningRef: isMultiSelectRunningForTimelapseRef,
    setMobileMenuOpen,
    setHighlightedLogArea,
    addToast,
    glPlaybackReady,
  });

  const viewingArchive = timelapseMode &&
    timelapseSeasonControls.selectedSeasonId !== timelapseSeasonControls.seasons[0]?.season_id;
  viewingArchiveRef.current = viewingArchive;
  useEffect(() => {
    syncRendererHoverVisuals();
  }, [viewingArchive, syncRendererHoverVisuals]);

  const {
    timelapseFactionMap,
    timelapseDisplayedFrameId,
    effectiveTopBannerAlliances,
    hasTimelapseDiplomacyData,
    hasTimelapseAllianceData,
    currentTimelapseDiplomacySnapshot,
    currentTimelapseRankingAlliances,
    prevTimelapseRankingAlliances,
    currentTimelapseWars,
    currentTimelapseProtectorates,
    timelapseFrameEvents,
    timelapseEventMarkers,
    timelapseEventFrameIdMap,
    toggleTimelapseWarLines,
    handleSeekToTimelapseEvent,
  } = useTimelapseDerivedState({
    timelapseMode,
    timelapseFrames,
    timelapseFactions,
    timelapseAllianceHistory,
    timelapseDiplomacySnapshots,
    timelapseEvents,
    timelapseDisplayedIndex,
    timelapseControls,
    diplomacyAlliances: diplomacy.alliances,
    setShowTimelapseWarLines,
  });

  const refreshFactionsNowRef = useRef<() => void>(() => {});
  const refreshFactionsNowStable = useCallback(() => {
    refreshFactionsNowRef.current();
  }, []);
  const scheduleUserRefreshRef = useRef<() => void>(() => {});
  const refreshUserOnlyRef = useRef<() => Promise<UserProfile | null>>(async () => null);
  const wsConnIdRef = useRef<number | null>(null);
  const wsAuthIdentityRef = useRef<WsAuthIdentity | null>(null);
  const wsSessionIdentityRef = useRef<WsSessionIdentityState | null>(null);
  const wsSubscribedKeyRef = useRef<string | null>(null);
  const lastRefreshStartedSubscribedKeyRef = useRef<string | null>(null);

  const {
    multiSelectActive,
    multiSelectActiveRef,
    multiSelectTool,
    setMultiSelectTool,
    multiSelectToolRef,
    multiSelectTargetLayers,
    setMultiSelectTargetLayers,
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
  } = useMultiSelectController({
    buffersRef,
    encirclementTicksMapRef,
    logicWorkerRef,
    netWorkerRef,
    glContextStatusRef,
    glContextLossSeqRef,
    discountDebtVersionRef,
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
    requestOverlayRedraw: requestOverlayRedrawStable,
    resetAutoPaintEditSession: resetAutoPaintEditSessionStable,
    refreshFactionsNow: refreshFactionsNowStable,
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
    diplomacyWars: diplomacy.wars,
    diplomacyAlliances: diplomacy.alliances,
    campaigns: diplomacy.campaigns,
    diplomacyTruces: diplomacy.truces,
    seasonPhase: season.phase,
    seasonCostConfig: season.cost_config,
    maxLayers: season.game_rules?.max_layers,
    oldCoreTtlTicks: season.game_rules?.old_core_ttl_ticks,
    encirclementCaptureTicks: season.game_rules?.encirclement_capture_ticks,
    initialCoreQuota: season.game_rules?.initial_core_quota,
    timelapseMode,
  });
  isMultiSelectRunningForTimelapseRef.current = () => multiSelectRunningRef.current;

  const closeModalCallback = useCallback(() => setModal(null), []);
  useEffect(() => {
    if (modal !== 'faction' && factionInitialTab !== undefined) {
      setFactionInitialTab(undefined);
    }
  }, [modal, factionInitialTab]);
  const openAutoPaintModalCallback = useCallback(() => setModal('autopaint'), []);
  const openFactionCessionModalCallback = useCallback(() => {
    setFactionInitialTab('cession');
    setModal('faction');
  }, []);

  const autoPaintEditor = useAutoPaintEditor({
    stateRef,
    buffersRef,
    canvasRef,
    rendererRef,
    user,
    seasonPhase: season.phase,
    boardWidth,
    boardHeight,
    boardLoaded,
    myWarSet,
    maxLayers,
    autoPaintEditActiveRef,
    timelapseModeRef,
    resetAutoPaintEditSessionRef,
    resetCessionStateRef,
    exitMultiSelectModeRef,
    multiSelectRunningRef,
    scheduleAutoPaintSummaryRefreshRef,
    forceRefreshMetadataRef,
    clientInstanceIdRef,
    syncUserAutoPaint: syncUserAutoPaintStable,
    requestOverlayRedraw: requestOverlayRedrawStable,
    closeModal: closeModalCallback,
    openAutoPaintModal: openAutoPaintModalCallback,
    addToast,
    recordRecentColor,
  });
  const {
    showAutoPaintTargets,
    setShowAutoPaintTargets,
    showAutoPaintTargetsRef,
    autoPaintEditActive,
    setAutoPaintEditActive,
    autoPaintEditTool,
    setAutoPaintEditTool,
    autoPaintEditToolRef,
    autoPaintPrevDrawToolRef,
    autoPaintBrushColorRef,
    autoPaintCaptureColorModeRef,
    autoPaintCaptureMergeModeRef,
    autoPaintCaptureSelectModeRef,
    autoPaintDraft,
    setAutoPaintDraft,
    autoPaintDraftRef,
    autoPaintDraftFactionIdRef,
    autoPaintDraftRevRef,
    autoPaintModalSaveIdRef,
    autoPaintSavingRef,
    autoPaintEditFromModalRef,
    autoPaintUndoStackRef,
    autoPaintRedoStackRef,
    autoPaintSelectedRectIndex,
    setAutoPaintSelectedRectIndex,
    autoPaintSelectedRectIndexRef,
    autoPaintSpacePan,
    setAutoPaintSpacePan,
    autoPaintSpacePanRef,
    autoPaintHoverHandle,
    setAutoPaintHoverHandle,
    autoPaintRectDragRef,
    autoPaintRectTransformRef,
    autoPaintCellStrokeRef,
    syncAutoPaintHistoryCounts,
    commitAutoPaintTargetsChange,
    handleAutoPaintUndo,
    handleAutoPaintRedo,
    resetAutoPaintEditSession,
    exitAutoPaintEditMode,
    startAutoPaintEditFromModal,
    hitTestSelectedAutoPaintRectHandle,
    computeTransformedAutoPaintRect,
    applyAutoPaintCellStrokeBatch,
    finishAutoPaintCellStroke,
    pickAutoPaintBrushAt,
    applyAutoPaintEraseAt,
    summarizeAutoPaintTargetsSafely,
    changeEditorTool,
  } = autoPaintEditor;

  const cessionController = useCessionController({
    modal,
    stateRef,
    buffersRef,
    factionMapRef,
    user,
    factions,
    diplomacy,
    myFaction,
    seasonPhase: season.phase,
    boardLoaded,
    boardSummarySeq,
    actionSeq: cessionActionSeq,
    unmountedRef,
    timelapseModeRef,
    multiSelectRunningRef,
    autoPaintEditActiveRef,
    selectedInfoRef,
    resetCessionStateRef,
    exitMultiSelectModeRef,
    focusLogAreaSpansRef,
    focusFactionRef,
    forceRefreshMetadataRef,
    notifyInspectListeners,
    exitAutoPaintEditMode,
    requestOverlayRedraw: requestOverlayRedrawStable,
    closeModal: closeModalCallback,
    openFactionCessionModal: openFactionCessionModalCallback,
    setPinnedFactionId,
    setSelectedCell,
    addToast,
  });
  const {
    cessionEditActive,
    cessionEditActiveRef,
    cessionEditDirectionRef,
    setCessionTargetFactionId,
    cessionTargetFactionIdRef,
    ceasefirePickActiveRef,
    requestAdjacentFactionIdSetRef,
    cessionEditTool,
    setCessionEditTool,
    cessionEditToolRef,
    cessionSpacePan,
    setCessionSpacePan,
    cessionSpacePanRef,
    cessionSelectedKeysRef,
    cessionSelectedSpansRef,
    cessionRectDragRef,
    cessionCellStrokeRef,
    cessionEditEpochRef,
    cessionPreview,
    setCessionPreview,
    cessionPreviewRef,
    cessionBusy,
    cessionResponseId,
    cessionFeedback,
    cessionBusyRef,
    cessionConfirm,
    setCessionConfirm,
    invalidateCessionProposal,
    cessionIsAnnexationRef,
    readRawCellsSnapshot,
    syncCessionSelectedKeys,
    resetCessionState,
    exitCessionMode,
    startCessionEdit,
    startCeasefireCessionPick,
    inspectCessionProposal,
    cancelPendingCessionPreview,
    handleRespondCessionDirect,
    handleCancelCession,
    confirmCessionAction,
  } = cessionController;

  const abandonController = useAbandonController({
    stateRef,
    buffersRef,
    user,
    seasonPhase: season.phase,
    boardGeneration: diplomacy.map_generation ?? 0,
    timelapseMode,
    timelapseModeRef,
    autoPaintEditActiveRef,
    exitAutoPaintEditMode,
    exitMultiSelectModeRef,
    resetCessionState,
    clearSelectedCell: () => {
      setSelectedCell(null);
      selectedInfoRef.current = null;
      clearHoverState();
      notifyInspectListeners();
    },
    requestOverlayRedraw: requestOverlayRedrawStable,
    closeModal: closeModalCallback,
    openFactionModal: () => openFactionModalCallback(),
    forceRefreshMetadataRef,
    addToast,
  });
  const {
    abandonEditActive,
    abandonEditActiveRef,
    abandonEditTool,
    setAbandonEditTool,
    abandonEditToolRef,
    abandonSpacePan,
    abandonSpacePanRef,
    abandonSelectedKeysRef,
    abandonSelectedSpansRef,
    abandonRectDragRef,
    abandonCellStrokeRef,
    abandonEditEpochRef,
    abandonSelectedCount,
    abandonSpanCount,
    abandonBusy,
    abandonBusyRef,
    abandonPreview,
    abandonPreviewOpen,
    abandonPreviewOpenRef,
    setAbandonPreviewOpen,
    abandonPreviewChangedNotice,
    syncAbandonSelectedKeys,
    clearAbandonSelection,
    resetAbandonState,
    exitAbandonMode,
    startAbandonEdit,
    requestAbandonPreview,
    confirmAbandon,
  } = abandonController;

  useEffect(() => {
    if (
      (cessionEditActive || autoPaintEditActive || multiSelectActive) &&
      abandonEditActiveRef.current &&
      !abandonBusyRef.current
    ) {
      resetAbandonState();
    }
  }, [abandonBusyRef, abandonEditActiveRef, autoPaintEditActive, cessionEditActive, multiSelectActive, resetAbandonState]);

  const ceasefireTermsController = useCeasefireTermsController({
    modal,
    stateRef,
    user,
    diplomacy,
    boardSyncSeq: boardSummarySeq + cessionActionSeq,
    factionMapRef,
    seasonPhase: season.phase,
    ceasefireProposalTicks: season.game_rules?.ceasefire_proposal_ticks ?? 20,
    ceasefireGraceTicks: season.game_rules?.ceasefire_grace_ticks ?? 10,
    unmountedRef,
    timelapseModeRef,
    autoPaintEditActiveRef,
    exitAutoPaintEditMode,
    exitMultiSelectModeRef,
    resetCessionState,
    startCeasefireCessionPick,
    focusLogAreaSpansRef,
    focusFactionRef,
    forceRefreshMetadataRef,
    setModal,
    setPinnedFactionId,
    setSelectedCell,
    selectedInfoRef,
    notifyInspectListeners,
    requestOverlayRedraw: requestOverlayRedrawStable,
    addToast,
  });
  const {
    ceasefireModalDraft,
    pickingCessionForDraft,
    ceasefirePreview,
    ceasefirePreviewRef,
    ceasefireTermsBusy,
    ceasefireTermsBusyRef,
    capturePreviewAction,
    previewSession,
    openProposeModal: openCeasefireModal,
    openCounterModal: openCeasefireCounterModal,
    updateDraft: updateCeasefireDraft,
    startPickCessionForDraft: startPickCeasefireCession,
    closeCeasefireModal,
    closeCeasefirePreview,
    resetCeasefireTermsState,
    cancelPendingDetail,
    inspectCeasefireProposal,
    inspectScheduledCeasefire,
    inspectJointCeasefire,
    handleFocusCeasefirePreview,
    submitDraft: submitCeasefireDraft,
  } = ceasefireTermsController;
  ceasefireModalOpenRef.current =
    !timelapseMode && modal === null && ceasefireModalDraft !== null && !pickingCessionForDraft;
  // 既存のライフサイクルリセット（map_regenerated / season_reset / タイムラプス開始 / ログアウト等）で停戦条件状態も同時に掃除する
  resetCessionStateRef.current = () => {
    resetCessionState();
    resetCeasefireTermsState();
  };
  const ceasefirePreviewMountedRef = useRef(true);
  useEffect(() => {
    ceasefirePreviewMountedRef.current = true;
    return () => {
      ceasefirePreviewMountedRef.current = false;
    };
  }, []);
  const [, redrawPreviewBusy] = useState(0);
  const setCeasefirePreviewActionBusy = (_busy: boolean) => redrawPreviewBusy(n => n + 1);
  const answerJointCeasefire = async (choice: 'accept' | 'reject' | 'cancel') => {
    const detail = ceasefirePreview;
    if (!user || !detail?.jointWarId || !detail.id || detail.is_scheduled ||
        previewSession.current.current || season.phase !== 'active') return;
    const action = capturePreviewAction(detail.id);
    if (!action.current()) return;
    if (choice === 'accept' && (!detail.can_accept || !detail.terms_version ||
        !window.confirm('この条件で一括停戦を承認しますか？承認後は取り消せません。承認時の交戦・待機のうち発効時も有効な組が対象です。条件が不成立なら交戦を継続します。'))) return;
    action.busyRef.current = true;
    setCeasefirePreviewActionBusy(true);
    try {
      await api.changeCampaign(detail.jointWarId, choice === 'cancel'
        ? { action: 'cancel', offer_id: detail.id }
        : { action: 'respond', offer_id: detail.id, accept: choice === 'accept', expected_terms_version:
            detail.terms.some(t => t.kind === 'disband_alliance' || t.kind === 'alliance_ban')
              ? `v3:${detail.terms_version}` : detail.terms_version }, user);
      if (action.current()) {
        addToast(choice === 'accept' ? '一括停戦を承認しました。発効まで交戦は続きます' :
          choice === 'reject' ? '一括停戦を拒否しました' : '一括停戦を取り下げました', 'success');
        action.close();
      }
    } catch (err) {
      if (action.current()) addToast((err as Error).message, 'error');
      if (choice === 'accept' && err instanceof ApiError && err.status === 409) await action.reloadJoint();
    } finally {
      action.busyRef.current = false;
      if (action.current()) setCeasefirePreviewActionBusy(false);
      await forceRefreshMetadata().catch(() => addToast('戦況の再取得に失敗しました', 'error'));
    }
  };


  const canPollCampaignWar = useMemo(() => {
    const fid = user?.faction_id ?? 0;
    if (fid <= 0 || myWarSet.size > 0) return false;
    const campaigns = diplomacy.campaigns;
    if (!campaigns?.length) return false;
    const warsByCampaign = groupWarsByCampaignId(diplomacy.wars);
    return campaigns.some((c) => {
      const matching = warsByCampaign.get(c.id);
      if (!matching?.length) return false;
      const { roster, leaders } = campaignStats(c, matching);
      return roster.has(fid) || leaders.has(fid);
    });
  }, [user?.faction_id, myWarSet, diplomacy.campaigns, diplomacy.wars]);

  const {
    confirmedSettings,
    metadataError,
    registrationPolicyStatus,
    diplomacyLoaded, acceptedFactions, failedDiplomacy, failedFactions,
    refreshAlliance,
    acceptedDiplomacyGenRef,
    boardGenerationRef,
    refreshMetadata,
    forceRefreshMetadata,
    cancelPendingMetadataRefresh,
    clearPrivateDiplomacy,
    syncFactionViewer,
    clearUserInitRetry,
    updateSeasonState,
    resetPrivateStateOnAuthLoss,
    applyFetchedUserProfile,
    syncUserAp,
    isAutoPaintSessionCurrent,
    syncUserAutoPaint,
    refreshUserOnly,
    clearMetadataRetry,
    cleanupMetadataRetryTimer,
    scheduleJitteredMetadataRefresh,
    refreshFactionsNow,
    scheduleListFactions,
    scheduleUserRefresh,
    scheduleDiplomacyRefreshNow,
    scheduleJitteredDiplomacyRefresh,
    replayContextRef,
    replayItemQueuedAtRef,
    lastRefreshAtRef,
    seasonStatusGenRef,
    userGenRef,
    appliedUserGenRef,
    joinCheckGenRef,
    listFactionsGenRef,
    noteFactionBoard,
    displayFactions, displayReady, ensureMapMetadata,
    changeFactionDisplay,
    pendingFactionsRef,
    listFactionsFailedRef,
    inFlightListFactionsCountRef,
    diplomacyGenRef,
    inFlightRefreshRef,
  } = useMetadataSync({
    stateRef,
    modal,
    diplomacyWarsCount: diplomacy.wars.length,
    canViewFactionDiplomacy: Boolean(
      user &&
        user.faction_id > 0 &&
        (user.permissions.can_ceasefire ||
          user.permissions.is_leader ||
          user.permissions.is_vice_leader)
    ),
    canPollFactionWar: Boolean(
      user &&
        user.faction_id > 0 &&
        (user.permissions.can_ceasefire ||
          user.permissions.is_leader ||
          user.permissions.is_vice_leader) &&
        (myWarSet.size > 0 || canPollCampaignWar)
    ),
    unmountedRef,
    seasonInitializedRef,
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
    userInitializedRef,
    apVersionRef,
    autoPaintVersionRef,
    factionRoleVersionRef,
    discountDebtVersionRef,
    hasWsConnectedOnceRef,
    updateBatchDiscountDebtRef,
    authGenRef,
    wsGenRef,
    wsAuthIdentityRef,
    wsSessionIdentityRef,
    wsSubscribedKeyRef,
    lastRefreshStartedSubscribedKeyRef,
    onlineCountFromWsRef,
    onlineCountWsGenRef,
    preReloadFactionIdRef,
    processServerEventRef,
    pendingUserEventsRef,
    sentActionQueueRef,
    nextInspectReqIdRef,
    hoverInspectReqIdRef,
    selectInspectReqIdRef,
    netWorkerRef,
    resetCessionStateRef,
    resetAutoPaintEditSession,
    rejectAllBatchWaitersRef,
    exitMultiSelectModeRef,
    resetPrivateStateOnAuthLossRef,
    forceRefreshMetadataRef,
    notifSeqRef,
    notifServerSyncedKeyRef,
    webPushSyncedUserIdRef,
    browserNotifEnabledRef,
    knownEndgameBoostRef,
    knownEndgameSeasonIdRef,
    knownSeasonIdRef,
    syncWebPushSubscriptionRef,
    fetchServerNotificationsRef,
    hydrateNotificationsIfReady,
    reconcileJoinRequestNotifications,
    reconcileCeasefireNotifications,
    reconcileCessionNotifications,
    syncPhaseAndNotify,
    syncEndgameBoostAndNotify,
    clearSeasonNotificationsState,
    resetNotifOnAuthLossStart,
    restoreBrowserNotifOnAuth,
    resetNotifOnLoggedOut,
    resetWsDisconnectState,
    clearToasts,
    addToast,
    buildWsUrl,
    setUser,
    setSeason,
    setFactions,
    setDiplomacy,
    setPendingWar,
    setPendingJoinFactionId,
    setPinnedFactionId,
    setOnlineUserCount,
  });
  // WSで先に所属が変わった場合も、描画前に旧勢力の案と外交情報を破棄する。
  useLayoutEffect(syncFactionViewer, [syncFactionViewer, user?.id, user?.logout_id, user?.faction_id]);
  useLayoutEffect(() => {
    if (!userInitializedRef.current) return;
    netWorkerRef.current?.postMessage({
      type: 'syncScreenIdentity',
      initialized: true,
      userId: user?.id ?? null,
      logoutId: user?.logout_id ?? null,
    });
  }, [user?.id, user?.logout_id]);
  syncUserAutoPaintRef.current = syncUserAutoPaint;
  refreshFactionsNowRef.current = refreshFactionsNow;
  scheduleUserRefreshRef.current = scheduleUserRefresh;
  refreshUserOnlyRef.current = refreshUserOnly;
  const onFactionSubscription = useCallback((active: boolean) => {
    rankingFactionsRef.current = active && !timelapseMode;
    if (rankingFactionsRef.current) scheduleListFactions(true, rankingFactionsRef);
  }, [timelapseMode, scheduleListFactions]);
  const handleProtectorateTabOpen = useCallback(() => {
    if (!timelapseModeRef.current) {
      scheduleListFactions(true);
    }
  }, [scheduleListFactions]);
  onNeedActionableListRefreshRef.current = (kinds) => {
    if (kinds.pointRequest) {
      if (kinds.joinRequest) scheduleUserRefresh();
      scheduleJitteredDiplomacyRefresh(true);
    } else if (kinds.joinRequest || kinds.diplomacy) {
      void refreshMetadata();
    }
  };

  const clearAutoPaintDraft = useCallback(() => {
    autoPaintDraftFactionIdRef.current = null;
    autoPaintDraftRef.current = null;
    setAutoPaintDraft(null);
    requestOverlayRedrawRef.current();
  }, [autoPaintDraftFactionIdRef, autoPaintDraftRef, setAutoPaintDraft]);

  // 凍結前に開始した一覧取得は最終順位の根拠にしない。
  const previousPhase = useRef<{ board: string; phase: string; ws: number; conn: number | null } | null>(null);
  useEffect(() => {
    const board = `${season.season_id}:${season.map_generation}`;
    const ws = wsGenRef.current;
    const conn = boardSyncConnSeqRef.current;
    const prev = previousPhase.current;
    previousPhase.current = timelapseMode || !wsConnected ? null : { board, phase: season.phase, ws, conn };
    if (!previousPhase.current || prev?.board !== board || prev.phase !== 'active' ||
        prev.ws !== ws || (prev.conn !== null && prev.conn !== conn) || season.phase !== 'frozen' || season.map_generation == null) return;
    let cancelled = false;
    const view = liveViewGenRef.current;
    void loadFinalLeader(board, () => {
      const current = stateRef.current.season;
      return !cancelled && !unmountedRef.current && view === liveViewGenRef.current && ws === wsGenRef.current &&
        conn === boardSyncConnSeqRef.current && wsConnectedRef.current && current.phase === 'frozen' &&
        current.season_id === season.season_id && current.map_generation === season.map_generation;
    }, first => {
      const list = fxListRef.current;
      const now = performance.now();
      if (level >= 2) rendererRef.current?.showTerritoryWave(first.id, 0);
      const anchor = factionLabelsRef.current.find((a) => a.isPrimary && a.factionId === first.id);
      emit(list, {
        kind: 'victory',
        banner: true,
        x: anchor?.centerX ?? -100000,
        y: anchor?.centerY ?? -100000,
        startedAt: now,
        duration: 3500,
        text: 'シーズン終了　領土首位 ' + first.name,
        color: tint(first.color_id),
      });
      rendererRef.current?.requestRender();
    });
    return () => { cancelled = true; };
  }, [season.phase, season.season_id, season.map_generation, timelapseMode, wsConnected]);

  const previousView = useRef<{
    seasonId: number;
    diplomacy: DiplomacyState | null;
  } | null>(null);
  useEffect(() => {
    const prev = previousView.current;
    previousView.current = {
      seasonId: season.season_id,
      diplomacy: diplomacyLoaded && !timelapseMode ? diplomacy : null,
    };
    if (timelapseMode || prev?.seasonId !== season.season_id) {
      rendererRef.current?.showTerritoryWave(0, 0);
      return;
    }
    const list = fxListRef.current;
    const now = performance.now();
    if (prev.diplomacy && diplomacyLoaded && prev.diplomacy !== diplomacy) {
      const peace = diplomacyChanges(list, prev.diplomacy, diplomacy, factions, now);
      if (peace && level >= 2) rendererRef.current?.showTerritoryWave(...peace);
    }
    if (list.length) rendererRef.current?.requestRender();
  }, [season.phase, season.season_id, diplomacy, diplomacyLoaded, timelapseMode]);

  const displayMap = useMemo(() => displayFactions
    ? new Map(displayFactions.map(f => [f.id, f]))
    : factionMap, [displayFactions, factionMap]);

  const {
    effectiveOverlayMode,
    setOverlayMode,
    showCoreMarker,
    setShowCoreMarker,
    showBorders,
    setShowBorders,
    showFactionNames,
    setShowFactionNames,
    showGrid,
    setShowGrid,
    glError,
    workerStartupError,
    glContextStatus,
    labelsStaleRef,
    acceptedLabelVersionRef,
    inFlightLabelBoardVersionRef,
    recomputeTimerRef,
    clearScheduledLabelRecompute,
    clearLabelFailRetry,
    requestOverlayRedraw,
  } = useGameWorkers({
    displayMap,
    displayConfirmed: displayReady(boardGenerationRef.current, displayMap),
    canvasRef,
    labelCanvasRef,
    labelCtxRef,
    rendererRef,
    glContextStatusRef,
    glContextLossSeqRef,
    liveViewGenRef,
    onGlContextLostRef,
    buffersRef,
    encirclementTicksMapRef,
    encirclementActiveMapRef,
    encirclementVersionRef,
    netWorkerRef,
    logicWorkerRef,
    stateRef,
    user,
    factions,
    myWarSet,
    myTruceSet,
    alliances: diplomacy.alliances,
    protectorates: diplomacy.protectorates,
    pinnedFactionId,
    modal,
    modalRef,
    rankingFactionsRef,
    protectorateTabOpenRef,
    ceasefireModalOpenRef,
    unmountedRef,
    seasonInitializedRef,
    userInitializedRef,
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
    authGenRef,
    apVersionRef,
    autoPaintVersionRef,
    factionRoleVersionRef,
    clientInstanceIdRef,
    autoPaintModalDirtyRef,
    wsGenRef,
    wsConnIdRef,
    wsAuthIdentityRef,
    wsSessionIdentityRef,
    wsSubscribedKeyRef,
    lastRefreshStartedSubscribedKeyRef,
    boardSyncedRef,
    developmentGenRef,
    boardSyncConnSeqRef,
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
    siegeFxListRef,
    reducedMotionRef,
    receivedInitialTickSyncWsGenRef,
    boardSummaryTimerRef,
    scheduleAutoPaintSummaryRefreshRef,
    hasWsConnectedOnceRef,
    onlineCountFromWsRef,
    onlineCountWsGenRef,
    sentActionQueueRef,
    pendingUserEventsRef,
    processServerEventRef,
    batchActionWaitersRef,
    rejectAllBatchWaitersRef,
    removeMultiSelectCellsRef,
    restoreMultiSelectCellsRef,
    unknownBatchCellsRef,
    scheduleMultiSelectPlanRef,
    updateBatchDiscountDebtRef,
    resetBatchDiscountDebtRef,
    onBatchEndSendFailedRef,
    exitMultiSelectModeRef,
    multiSelectActiveRef,
    multiSelectCellsRef,
    multiSelectSelectionGenRef,
    multiSelectPlanRef,
    multiSelectCurrentCellRef,
    multiSelectRectDragRef,
    applyMultiSelectPlanResult,
    applyMultiSelectPlanFailed,
    timelapseMode,
    timelapseFactions,
    timelapseAllianceHistory,
    timelapseDiplomacySnapshots,
    showTimelapseWarLines: hasTimelapseDiplomacyData && showTimelapseWarLines,
    timelapseWars: currentTimelapseWars,
    timelapseProtectorates: currentTimelapseProtectorates,
    timelapseDisplayedFrameId,
    timelapseModeRef,
    timelapseCacheRef,
    lastTimelapseFrameIdRef,
    inFlightTimelapseLabelsRef,
    timelapsePendingBoardSizeRef,
    lastTimelapseGpuRef,
    resolveTimelapseLabelWaiter,
    requestTimelapseLabels,
    resetTimelapseOnLifecycleReset,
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
    autoPaintModalTargetsRef,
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
    closeCeasefirePreview,
    cancelPendingDetail,
    resetCessionStateRef,
    setCessionPreview,
    setCessionConfirm,
    invalidateCessionProposal,
    factionMapRef,
    highlightedLogArea,
    highlightedLogAreaRef,
    setHighlightedLogArea,
    factionSpawnPickActiveRef,
    setFactionSpawnPickActive,
    setFactionSpawnCell,
    setFactionCreateDraft,
    seasonMaxLayers: season.game_rules?.max_layers,
    seasonMaxDevelopment: season.game_rules?.max_development,
    seasonAssimilationRequiredTicks: season.game_rules?.assimilation_required_ticks,
    notifSeqRef,
    resolvedJoinReqSeqRef,
    joinPermRevokedSeqRef,
    recentSelfAcceptedCeasefireRef,
    onNotificationsRead,
    knownPhaseRef,
    knownSeasonIdRef,
    knownEndgameBoostRef,
    knownEndgameSeasonIdRef,
    pushNotification,
    markActionNotificationsRead,
    reconcileJoinRequestNotifications,
    closeActiveBrowserNotifs,
    clearSelfAcceptCeasefireEntries,
    clearNotifications,
    clearNotifReconnectTimer,
    scheduleNotifReconnectFetch,
    resetNotifOnMapRegenerated,
    hydrateNotificationsIfReady,
    syncPhaseAndNotify,
    syncEndgameBoostAndNotify,
    clearSeasonNotificationsState,
    replayContextRef,
    replayItemQueuedAtRef,
    lastRefreshAtRef,
    seasonStatusGenRef,
    userGenRef,
    appliedUserGenRef,
    joinCheckGenRef,
    listFactionsGenRef,
    noteFactionBoard,
    displayFactions,
    changeFactionDisplay,
    pendingFactionsRef,
    listFactionsFailedRef,
    inFlightListFactionsCountRef,
    diplomacyGenRef,
    inFlightRefreshRef,
    updateSeasonState,
    applyFetchedUserProfile,
    syncUserAp,
    syncUserAutoPaint,
    clearAutoPaintDraft,
    resetPrivateStateOnAuthLoss,
    refreshMetadata,
    scheduleJitteredMetadataRefresh,
    scheduleListFactions,
    scheduleUserRefresh,
    scheduleDiplomacyRefreshNow,
    scheduleJitteredDiplomacyRefresh,
    cancelPendingMetadataRefresh,
    clearUserInitRetry,
    cleanupMetadataRetryTimer,
    buildWsUrl,
    resetWsDisconnectState,
    clearHoverState,
    notifyInspectListeners,
    notifyMinimapListeners,
    recordRecentColor,
    addToast,
    clearToasts,
    setWsConnected,
    setOnlineUserCount,
    setBoardWidth,
    setBoardHeight,
    setBoardLoaded,
    setSelectedCell,
    setPendingWar,
    setPendingBatchWar,
    setPendingJoinFactionId,
    onActionApplied: () => {
      refreshActiveInspectRef.current();
      if (cessionEditActiveRef.current) setCessionActionSeq(n => n + 1);
      if (
        (modalRef.current === 'faction' && protectorateTabOpenRef.current) ||
        ceasefireModalOpenRef.current ||
        ceasefirePreviewRef.current?.terms.some(t => t.kind === 'cession' || t.kind === 'protectorate')
      ) {
        scheduleAutoPaintSummaryRefreshRef.current();
      }
      if (autoPaintEditActiveRef.current || modalRef.current === 'autopaint') notifySummary(0);
    },
    setUser,
    setFactions,
    setDiplomacy,
    setSeason,
    setNotifications,
    setPinnedFactionId,
    setFactionRefreshSeq,
    setPointRefreshSeq,
    notifyGeography: geography.notify,
    setLogsLiveSignal,
    setLogsResetSignal,
    setOnlineUsersLiveSignal,
  });

  const {
    focusFaction,
    focusLogAreaCells,
    focusLogAreaSpans,
    readCellOwnerAndTerrain,
    pickColorAt,
    copyCoordLink,
    getMinimapGpuTex,
    getMinimapCtrl,
    getMinimapViewport,
    handleMinimapJumpTo,
  } = useBoardNavigation({
    rendererRef,
    buffersRef,
    logicWorkerRef,
    stateRef,
    timelapseModeRef,
    factionLabelsRef,
    labelsStaleRef,
    labelRecomputeInFlightRef,
    recomputeTimerRef,
    pendingFocusFactionRef,
    focusFactionAnchorRef,
    focusFactionRef,
    focusLogAreaSpansRef,
    labelFailRetryCountRef,
    boardLabelVersionRef,
    inFlightLabelBoardVersionRef,
    labelGenRef,
    refreshHoverFromLastMouseRef,
    clearScheduledLabelRecompute,
    clearLabelFailRetry,
    setPaintColorId,
    setPaintPaletteOpen,
    setSelectedColorId,
    setEyedropperActive,
    addToast,
  });

  const enterMultiSelectWithReset = useCallback(() => {
    if (
      abandonEditActiveRef.current ||
      abandonPreviewOpenRef.current ||
      abandonBusyRef.current
    ) {
      return;
    }
    resetCessionState();
    resetCeasefireTermsState();
    enterMultiSelectMode();
  }, [abandonBusyRef, abandonEditActiveRef, abandonPreviewOpenRef, enterMultiSelectMode, resetCeasefireTermsState, resetCessionState]);

  const openAuthModalCallback = useCallback(() => setModal('auth'), []);
  const openFactionModalCallback = useCallback(() => setModal('faction'), []);
  const clearHighlightedLogAreaCallback = useCallback(() => setHighlightedLogArea(null), []);

  const {
    isDragging,
    cancelAllGestures,
    refreshHoverFromLastMouse,
    executeActionAt,
    handlePointerDown,
    handlePointerMove,
    handlePointerUp,
    handlePointerCancel,
    handlePointerLeave,
    handleWheel,
  } = useCanvasInteraction({
    canvasRef,
    rendererRef,
    buffersRef,
    logicWorkerRef,
    netWorkerRef,
    glContextStatus,
    glContextStatusRef,
    glContextLossSeqRef,
    liveViewGenRef,
    modalOpen: modal !== null,
    modalRef,
    boardSyncedRef,
    developmentGenRef,
    boardSyncConnSeqRef,
    stateRef,
    user,
    factions,
    diplomacy,
    season,
    actionMode,
    selectedColorId,
    selectedCell,
    pinnedFactionId,
    pendingWar,
    pendingWarRef,
    hoverInfoRef,
    selectedInfoRef,
    nextInspectReqIdRef,
    hoverInspectReqIdRef,
    hoverInspectFailedRef,
    selectInspectReqIdRef,
    pendingWarInspectReqIdRef,
    nextActionIdRef,
    wsGenRef,
    sentActionQueueRef,
    refreshHoverFromLastMouseRef,
    refreshActiveInspectRef,
    timelapseModeRef,
    autoPaintEditActiveRef,
    autoPaintSavingRef,
    autoPaintEditToolRef,
    autoPaintSpacePanRef,
    autoPaintDraftRef,
    autoPaintBrushColorRef,
    autoPaintCaptureColorModeRef,
    autoPaintCaptureMergeModeRef,
    autoPaintCaptureSelectModeRef,
    autoPaintSelectedRectIndexRef,
    autoPaintRectDragRef,
    autoPaintRectTransformRef,
    autoPaintCellStrokeRef,
    autoPaintUndoStackRef,
    autoPaintRedoStackRef,
    setAutoPaintSelectedRectIndex,
    setAutoPaintHoverHandle,
    syncAutoPaintHistoryCounts,
    commitAutoPaintTargetsChange,
    hitTestSelectedAutoPaintRectHandle,
    computeTransformedAutoPaintRect,
    applyAutoPaintCellStrokeBatch,
    finishAutoPaintCellStroke,
    pickAutoPaintBrushAt,
    applyAutoPaintEraseAt,
    cessionEditActiveRef,
    cessionEditDirectionRef,
    cessionTargetFactionIdRef,
    cessionTargetLockedRef: ceasefirePickActiveRef,
    requestAdjacentFactionIdSetRef,
    cessionEditToolRef,
    cessionSpacePanRef,
    cessionSelectedKeysRef,
    cessionRectDragRef,
    cessionCellStrokeRef,
    cessionEditEpochRef,
    cessionPreviewRef,
    ceasefirePreviewRef,
    abandonEditActiveRef,
    abandonBusyRef,
    abandonPreviewOpenRef,
    abandonEditToolRef,
    abandonSpacePanRef,
    abandonSelectedKeysRef,
    abandonRectDragRef,
    abandonCellStrokeRef,
    abandonEditEpochRef,
    syncAbandonSelectedKeys,
    readRawCellsSnapshot,
    syncCessionSelectedKeys,
    onAutoSelectRequestSourceFaction: (fid) => {
      cessionTargetFactionIdRef.current = fid;
      setCessionTargetFactionId(fid);
      requestOverlayRedraw();
    },
    multiSelectActiveRef,
    multiSelectRunningRef,
    multiSelectToolRef,
    multiSelectSpacePanRef,
    multiSelectCellsRef,
    multiSelectSelectionGenRef,
    multiSelectRectDragRef,
    multiSelectCellStrokeRef,
    setMultiSelectCells,
    invalidateMultiSelectPlan,
    addMultiSelectCells,
    removeMultiSelectCells,
    readLiveCellForBatch,
    checkLiveOverseasCoastalAccess,
    factionSpawnPickActiveRef,
    setFactionSpawnPickActive,
    setFactionSpawnCell,
    readCellOwnerAndTerrain,
    pickColorAt,
    clearHoverState,
    notifyInspectListeners,
    syncRendererHoverVisuals,
    requestOverlayRedraw,
    openAuthModal: openAuthModalCallback,
    openFactionModal: () => openFactionModalCallback(),
    setPendingJoinFactionId,
    setPendingWar,
    setSelectedCell,
    setPinnedFactionId,
    addToast,
  });
  onGlContextLostRef.current = cancelAllGestures;

  const { openModalSafely, handleLogout, handleAuthSuccess } = useGameSessionActions({
    user,
    seasonPhase: season.phase,
    factionMap,
    timelapseMode,
    pinnedFactionId,
    pendingJoinFactionId,
    pendingWar,
    factionSpawnPickActive,
    factionSpawnCell,
    factionCreateDraft,
    confirmTapMode,
    recentColors,
    mobileMenuOpen,
    mapSettingsOpen,
    modal,
    modalRef,
    headerRef,
    mapMenuRef,
    unmountedRef,
    logoutBusyRef,
    authGenRef,
    apVersionRef,
    autoPaintVersionRef,
    userInitializedRef,
    pendingUserEventsRef,
    selectedInfoRef,
    sentActionQueueRef,
    nextInspectReqIdRef,
    hoverInspectReqIdRef,
    selectInspectReqIdRef,
    wsGenRef,
    wsAuthIdentityRef,
    netWorkerRef,
    autoPaintEditActiveRef,
    cessionEditActiveRef,
    cessionPreviewRef,
    factionSpawnPickActiveRef,
    highlightedLogAreaRef,
    resetCessionStateRef,
    rejectAllBatchWaitersRef,
    exitMultiSelectModeRef,
    fetchServerNotificationsRef,
    stateRef,
    setSoundMutedState,
    setHighlightedLogArea,
    setPendingJoinFactionId,
    setPendingWar,
    setModal,
    setLogoutBusy,
    pendingLogoutIdRef,
    setLogoutUnconfirmed,
    setMobileMenuOpen,
    setMapSettingsOpen,
    setFactionSpawnPickActive,
    setFactionSpawnCell,
    setFactionCreateDraft,
    setUser,
    setSelectedCell,
    setPinnedFactionId,
    exitAutoPaintEditMode,
    onBeforeOpenModal: cancelAllGestures,
    resetAutoPaintEditSession,
    resetCessionState,
    resetPrivateStateOnAuthLoss,
    cancelPendingMetadataRefresh,
    clearPrivateDiplomacy,
    clearUserInitRetry,
    clearToasts,
    resetNotifOnAuthSuccess,
    clearHoverState,
    notifyInspectListeners,
    resetWsDisconnectState,
    preparePushLogout,
    buildWsUrl,
    refreshMetadata,
    addToast,
  });

  const canRecolor = Boolean(user?.permissions.can_recolor);
  const effectivePaintColorId = canRecolor ? paintColorId : null;
  const myFactionColorId = myFaction ? myFaction.color_id : null;
  const assimilationReq = season.game_rules?.assimilation_required_ticks ?? 10;
  const assimilationMaxDist = season.game_rules?.assimilation_max_distance ?? DEFAULT_ASSIMILATION_MAX_DISTANCE;
  const overseasAssimilationMaxDist = season.game_rules?.overseas_assimilation_max_distance ?? 150;
  const tickIntervalMin = Math.max(1, season.game_rules?.tick_interval_minutes ?? 5);
  const tickUnit = tickIntervalMin === 60 ? '時間' : ' Tick';
  const tickShortUnit = tickIntervalMin === 60 ? 'h' : ' Tick';
  const enemyNormalMult = season.cost_config?.enemy_normal_multiplier ?? 1;
  const enemyCoreMult = season.cost_config?.enemy_core_multiplier ?? 1.5;
  const pinnedFaction = pinnedFactionId > 0 ? displayMap.get(pinnedFactionId) : undefined;
  const availableAp = user?.ap ?? 0;
  const scheduleAutoPaintSummaryRefresh = useCallback(() => {
    if (boardSummaryTimerRef.current !== null) return;
    boardSummaryTimerRef.current = window.setTimeout(() => {
      boardSummaryTimerRef.current = null;
      if (!unmountedRef.current) {
        notifySummary(0);
        if (
          cessionEditActiveRef.current ||
          (modalRef.current === 'faction' && protectorateTabOpenRef.current) ||
          ceasefireModalOpenRef.current || ceasefirePreviewRef.current
        ) {
          setBoardSummarySeq((n) => n + 1);
        }
      }
    }, 150);
  }, []);
  scheduleAutoPaintSummaryRefreshRef.current = scheduleAutoPaintSummaryRefresh;

  const {
    isAutoPaintRunning,
    hasAutoPaintDraft,
    autoPaintButtonTitle,
    zoomInCenter,
    zoomOutCenter,
    hasConfirmModal,
    openNotificationsModal,
    openModalByShortcut,
    toggleTimelapse,
    toggleShowBorders,
    toggleShowCoreMarker,
    toggleShowFactionNames,
    toggleShowGrid,
    toggleShowMinimap,
    toggleSoundMuted,
    executeSelectedCellByShortcut,
    clearCessionSelection,
    togglePaintPalette,
    closePaintPalette,
  } = useAppViewCallbacks({
    user,
    factionMap,
    isTouchUi,
    autoPaintDraft,
    pendingWar,
    pendingBatchWar,
    cessionConfirm,
    pendingJoinFactionId,
    timelapseMode,
    showBorders,
    showCoreMarker,
    showFactionNames,
    showGrid,
    showMinimap,
    soundMuted,
    rendererRef,
    stateRef,
    modalRef,
    notifModalBusyRef,
    multiSelectRunningRef,
    abandonEditActiveRef,
    abandonPreviewOpenRef,
    abandonBusyRef,
    selectedInfoRef,
    fetchServerNotificationsRef,
    onBrowserNotifClickRef,
    setShowBorders,
    setShowCoreMarker,
    setShowFactionNames,
    setShowGrid,
    setSoundMutedState,
    setMobileMenuOpen,
    setTimelapseShortcutsOpen,
    setPaintPaletteOpen,
    handleToggleShowMinimap,
    refreshHoverFromLastMouse,
    syncBrowserNotifPermission,
    closeActiveBrowserNotifs,
    openModalSafely,
    refreshMetadata,
    openTimelapse,
    closeTimelapse,
    executeActionAt,
    syncCessionSelectedKeys,
  });

  useKeyboardShortcuts({
    rendererRef,
    glContextStatusRef,
    reducedMotionRef,
    stateRef,
    user,
    modal,
    pendingWar,
    pendingJoinFactionId,
    pendingBatchWar,
    cessionConfirm,
    mapSettingsOpen,
    mobileMenuOpen,
    paintPaletteOpen,
    eyedropperActive,
    selectedCell,
    pinnedFactionId,
    timelapseMode,
    timelapseShortcutsOpen,
    timelapseControls,
    notifModalBusyRef,
    authModalBusyRef,
    autoPaintModalCloseRef,
    multiSelectActiveRef,
    multiSelectRunningRef,
    multiSelectSpacePanRef,
    multiSelectCellsRef,
    multiSelectRectDragRef,
    multiSelectCellStrokeRef,
    multiSelectPlanRef,
    multiSelectPlanPendingRef,
    autoPaintEditActiveRef,
    autoPaintSavingRef,
    autoPaintEditToolRef,
    autoPaintPrevDrawToolRef,
    autoPaintSpacePanRef,
    autoPaintSelectedRectIndexRef,
    autoPaintDraftRef,
    cessionEditActiveRef,
    cessionSpacePanRef,
    cessionBusyRef,
    cessionPreviewRef,
    ceasefirePreviewRef,
    closeCeasefirePreview,
    ceasefireModalOpen: ceasefireModalDraft !== null && !pickingCessionForDraft,
    ceasefireTermsBusyRef,
    closeCeasefireModal: () => {
      if (!ceasefireTermsBusyRef.current) {
        closeCeasefireModal(true);
      }
    },
    cessionSelectedKeysRef,
    abandonEditActiveRef,
    abandonPreviewOpenRef,
    abandonBusyRef,
    factionSpawnPickActiveRef,
    highlightedLogAreaRef,
    selectedInfoRef,
    pendingFocusFactionRef,
    refreshHoverFromLastMouseRef,
    setCessionConfirm,
    setPendingBatchWar,
    setAutoPaintEditTool,
    changeAutoPaintEditorTool: changeEditorTool,
    closeModal: closeModalCallback,
    openFactionModal: () => openFactionModalCallback(),
    openModalByShortcut,
    toggleTimelapse,
    toggleShowBorders,
    toggleShowCoreMarker,
    toggleShowFactionNames,
    toggleShowGrid,
    toggleShowMinimap,
    toggleSoundMuted,
    executeSelectedCell: executeSelectedCellByShortcut,
    setPendingWar,
    setPendingJoinFactionId,
    setMapSettingsOpen,
    setMobileMenuOpen,
    setEyedropperActive,
    setFactionSpawnPickActive,
    setSelectedCell,
    setPinnedFactionId,
    clearHighlightedLogArea: clearHighlightedLogAreaCallback,
    setTimelapseSpeed,
    toggleTimelapseLeaderboard,
    toggleTimelapseWarLines,
    setTimelapseShortcutsOpen,
    setShowFactionNames,
    setAutoPaintSpacePan,
    setAutoPaintSelectedRectIndex,
    setCessionEditTool,
    setCessionSpacePan,
    setMultiSelectTool,
    setMultiSelectSpacePan,
    setOverlayMode,
    setPaintPaletteOpen,
    setActionMode,
    setConfirmTapMode,
    clearHoverState,
    notifyInspectListeners,
    requestOverlayRedraw,
    closeTimelapse,
    focusFaction,
    exitAutoPaintEditMode,
    handleAutoPaintUndo,
    handleAutoPaintRedo,
    commitAutoPaintTargetsChange,
    enterMultiSelectWithReset,
    exitMultiSelectMode,
    clearMultiSelectCells,
    removeSkippedFromMultiSelect,
    handleRequestExecuteMultiSelect,
    handleCancelMultiSelectRun,
    exitCessionMode,
    clearCessionSelection,
    resetCessionState,
    addToast,
  });

  const [savingMap, setSavingMap] = useState(false);
  const [mapSaveError, setMapSaveError] = useState('');
  const mapSavePending = useRef(false);
  async function handleSaveMap() {
    if (mapSavePending.current || timelapseModeRef.current) return;
    const renderer = rendererRef.current;
    if (!renderer || !boardLoaded || !boardSyncedRef.current || renderer.hasPendingBoardUpload ||
        renderer.overlayMode !== effectiveOverlayMode) {
      setMapSaveError('盤面の同期が完了していません。同期後に再試行してください。');
      return;
    }
    const version = boardLabelVersionRef.current;
    const wsGen = wsGenRef.current;
    const conn = boardSyncConnSeqRef.current;
    let missingRows = false;
    const metadataReady = () => {
      const needColors = needsFactionColors(effectiveOverlayMode, showBorders);
      missingRows = (showFactionNames || needColors) &&
        !renderer.hasBoardFactionMetadata(displayMap, showFactionNames);
      if (missingRows) return false;
      if (!mapDisplayReady(effectiveOverlayMode, showFactionNames,
          displayReady(boardGenerationRef.current, displayMap), displayMap, renderer, showBorders)) return false;
      if (effectiveOverlayMode !== 4 && effectiveOverlayMode !== 6) return true;
      const current = stateRef.current.diplomacy;
      return current.alliances === diplomacy.alliances && current.protectorates === diplomacy.protectorates &&
        boardGenerationRef.current === `${season.season_id}:${season.map_generation}` &&
        mapDiplomacyReady(effectiveOverlayMode, diplomacy, boardGenerationRef.current,
          acceptedDiplomacyGenRef.current, diplomacyGenRef.current, displayFactions ?? factions, renderer);
    };
    if (!metadataReady()) {
      setMapSaveError('勢力名・配色・外交情報を同期中です。描画の更新後にもう一度保存してください。');
      renderer.retryFailedFactionMetadata();
      ensureMapMetadata(effectiveOverlayMode, missingRows);
      return;
    }
    if (!mapAnchorsReady(showFactionNames, effectiveOverlayMode, diplomacy.protectorates?.length ?? 0,
        version, acceptedLabelVersionRef.current)) {
      retryMapLabels({ logicWorkerRef, timelapseModeRef, labelRecomputeInFlightRef, labelFailRetryCountRef,
        boardLabelVersionRef, acceptedLabelVersionRef, inFlightLabelBoardVersionRef, labelGenRef,
        labelsStaleRef, clearScheduledLabelRecompute, clearLabelFailRetry });
      setMapSaveError('勢力名・保護国線の位置を計算中です。少し待って再試行してください。');
      return;
    }
    const cells = buffersRef.current?.devCells;
    const bufferGen = bufferGenRef.current;
    mapSavePending.current = true;
    setSavingMap(true);
    setMapSaveError('');
    try {
      await saveLiveMapImage(renderer, factionLabelsRef.current, displayMap,
        diplomacy.protectorates ?? [], showFactionNames,
        () => !unmountedRef.current && !timelapseModeRef.current && boardSyncedRef.current &&
          rendererRef.current === renderer && bufferGenRef.current === bufferGen &&
          wsGenRef.current === wsGen && boardSyncConnSeqRef.current === conn &&
          boardLabelVersionRef.current === version && metadataReady(),
        cells ? { cells, bufferGen, wsGen, conn } : undefined);
      setMapSettingsOpen(false);
    } catch (error) {
      const reason = error instanceof Error ? error.message : '盤面画像を作成できませんでした';
      setMapSaveError(reason + '。少し待って再試行してください。');
    } finally {
      mapSavePending.current = false;
      setSavingMap(false);
    }
  }

  const [mapOnly, setMapOnly] = useState(false);
  const viewingMap = mapOnly && !user && !timelapseMode;
  const previousMapOnly = useRef(false);
  useLayoutEffect(() => {
    if (previousMapOnly.current !== viewingMap) rendererRef.current?.fitBoard();
    previousMapOnly.current = viewingMap;
    if (!viewingMap && mapOnly) setMapOnly(false);
  }, [viewingMap, mapOnly]);

  if (glError) {
    return <WebGlUnsupportedView glError={glError} />;
  }

  return (
    <div class={viewingMap ? 'viewport map-only' : 'viewport'}>
      {viewingMap && <button class="btn restore-hud" onClick={() => setMapOnly(false)}>操作を表示</button>}
      <canvas
        ref={canvasRef}
        class={getBoardCanvasClassName({
          isDragging,
          actionMode,
          canRecolor,
          eyedropperActive,
          timelapseMode,
          autoPaintEditActive,
          autoPaintEditTool,
          autoPaintSpacePan,
          autoPaintHoverHandle,
          cessionEditActive,
          cessionEditTool,
          cessionSpacePan,
          cessionPreview,
          ceasefirePreview,
          multiSelectActive,
          multiSelectTool,
          multiSelectSpacePan,
          multiSelectRunning,
        })}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onLostPointerCapture={handlePointerCancel}
        onPointerLeave={handlePointerLeave}
        onWheel={handleWheel}
        onContextMenu={(e) =>
          handleBoardContextMenu(e, {
            timelapseModeRef,
            cessionEditActiveRef,
            cessionPreviewRef,
            ceasefirePreviewRef,
            rendererRef,
            autoPaintEditActiveRef,
            autoPaintSavingRef,
            multiSelectActiveRef,
            multiSelectRunningRef,
            multiSelectCellsRef,
            stateRef,
            applyAutoPaintEraseAt,
            removeMultiSelectCells,
            pickColorAt,
          })
        }
      />
      <canvas ref={labelCanvasRef} class="label-canvas" />
      <BoardViewportOverlays
        glContextStatus={glContextStatus}
        workerStartupError={workerStartupError}
        boardLoaded={boardLoaded}
        timelapseMode={timelapseMode}
        metadataError={metadataError}
        onRetryMetadata={() => {
          clearMetadataRetry();
          void refreshMetadata(true);
        }}
      />

      {/* トップ HUD バー（PCは1行、スマホはコンパクトヘッダー＋開閉メニュー） */}
      <TopNavBar
        onSaveMap={handleSaveMap}
        savingMap={savingMap}
        mapSaveError={mapSaveError}
        onViewMap={!user && !timelapseMode ? () => { setMobileMenuOpen(false); setMapOnly(true); } : undefined}
        headerRef={headerRef}
        mapMenuRef={mapMenuRef}
        season={season}
        tickIntervalMin={tickIntervalMin}
        wsConnected={wsConnected}
        onlineUserCount={onlineUserCount}
        user={user}
        myFaction={myFaction}
        diplomacy={diplomacy}
        factions={factions}
        diplomacyWarCount={activeWarCount}
        incomingJoinRequestCount={incomingJoinRequestCount}
        ceasefireOfferCount={ceasefireOfferCount}
        allianceActionCount={allianceActionCount}
        cessionOfferCount={cessionOfferCount}
        notificationBadgeCount={notificationBadgeCount}
        isAutoPaintRunning={isAutoPaintRunning}
        multiSelectRunning={multiSelectRunning}
        timelapseMode={timelapseMode}
        soundMuted={soundMuted}
        logoutBusy={logoutBusy}
        logoutUnconfirmed={logoutUnconfirmed}
        isMobile={isMobile}
        mobileMenuOpen={mobileMenuOpen}
        mapSettingsOpen={mapSettingsOpen}
        overlayMode={effectiveOverlayMode}
        showCoreMarker={showCoreMarker}
        showBorders={showBorders}
        showFactionNames={showFactionNames}
        showGrid={showGrid}
        showMinimap={showMinimap}
        onOpenOnlineModal={() => {
          openModalSafely('online');
          setMobileMenuOpen(false);
        }}
        onScheduleJitteredMetadataRefresh={scheduleJitteredMetadataRefresh}
        onOpenAutoPaintModal={() => {
          if (multiSelectRunningRef.current) return;
          openModalSafely('autopaint');
          setMobileMenuOpen(false);
        }}
        onOpenHelpModal={() => {
          openModalSafely('help');
          setMobileMenuOpen(false);
        }}
        onToggleMobileMenu={() => setMobileMenuOpen((prev) => !prev)}
        onToggleMapSettings={() => {
          setMapSaveError('');
          setMapSettingsOpen((prev) => !prev);
        }}
        onSelectOverlayMode={(mode) => {
          setOverlayMode((prev) => resolveNextOverlayMode(prev, mode, timelapseMode));
          setMapSettingsOpen(false);
        }}
        onToggleShowCoreMarker={setShowCoreMarker}
        onToggleShowBorders={setShowBorders}
        onToggleShowFactionNames={setShowFactionNames}
        onToggleShowGrid={setShowGrid}
        onToggleShowMinimap={handleToggleShowMinimap}
        onOpenFactionModal={() => {
          openModalSafely('faction');
          setMobileMenuOpen(false);
        }}
        onOpenDiplomacyModal={() => {
          openModalSafely('diplomacy');
          setMobileMenuOpen(false);
        }}
        onOpenRankingModal={() => {
          openModalSafely('ranking');
          setMobileMenuOpen(false);
        }}
        onOpenLogsModal={() => {
          openModalSafely('logs');
          setMobileMenuOpen(false);
        }}
        onOpenNotificationsModal={openNotificationsModal}
        onToggleTimelapse={toggleTimelapse}
        onToggleSoundMuted={toggleSoundMuted}
        onOpenAuthModal={() => {
          openModalSafely('auth');
          setMobileMenuOpen(false);
        }}
        onLogout={() => void handleLogout()}
      />

      <div class="hud-messages">
        <TopBannerStack
          alliances={effectiveTopBannerAlliances}
          isTouchUi={isTouchUi}
          timelapseMode={timelapseMode}
          season={season}
          user={user}
          actionMode={actionMode}
          canRecolor={canRecolor}
          overlayMode={effectiveOverlayMode}
          maxLayers={
            timelapseMode && timelapseDisplayedIndex !== null && timelapseFrames[timelapseDisplayedIndex]
              ? resolveTimelapseFrameRenderRules(timelapseFrames[timelapseDisplayedIndex], {
                  max_layers: maxLayers,
                  assimilation_required_ticks:
                    season.game_rules?.assimilation_required_ticks ?? 10,
                }).maxLayers
              : maxLayers
          }
          eyedropperActive={eyedropperActive}
          autoPaintEditActive={autoPaintEditActive}
          autoPaintEditTool={autoPaintEditTool}
          factionSpawnPickActive={factionSpawnPickActive}
          onboardingDismissed={onboardingDismissed}
          pinnedFaction={pinnedFaction}
          highlightedLogArea={highlightedLogArea}
          onDisableEyedropper={() => setEyedropperActive(false)}
          onDisableAutoPaintEyedropper={() => setAutoPaintEditTool(autoPaintPrevDrawToolRef.current)}
          onBackToFactionModalFromSpawnPick={() => {
            factionSpawnPickActiveRef.current = false;
            setFactionSpawnPickActive(false);
            setModal('faction');
          }}
          onCancelSpawnPick={() => {
            factionSpawnPickActiveRef.current = false;
            setFactionSpawnPickActive(false);
          }}
          onFocusPinnedFaction={focusFaction}
          onClearPinnedFaction={() => setPinnedFactionId(0)}
          onFocusLogArea={(area) => {
            if (area.spans) {
              focusLogAreaSpans(area.spans);
            } else if (area.cells) {
              focusLogAreaCells(area.cells);
            }
          }}
          onClearLogArea={() => setHighlightedLogArea(null)}
          onOpenRankingModal={() => setModal('ranking')}
          onOpenHelpModal={() => setModal('help')}
          onOpenFactionModal={() => setModal('faction')}
          onDismissOnboarding={() => setOnboardingDismissed(true)}
        />
        {!timelapseMode && timelapseOpenError && (
          <div
            role="alert"
            class="hud-banner"
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: '8px',
              flexWrap: 'wrap',
              background: 'rgba(127, 29, 29, 0.92)',
              border: '1px solid rgba(248, 113, 113, 0.5)',
              color: '#fecaca',
              pointerEvents: 'auto',
            }}
          >
            <span>{timelapseOpenError.message}</span>
            {timelapseSeasonControls.seasons.some(s => s.season_id !== timelapseOpenError.seasonId) && (
              <select
                aria-label="別のシーズンを再生"
                value=""
                onChange={event => {
                  const id = event.currentTarget.value;
                  if (id) void openTimelapse(Number(id));
                }}
              >
                <option value="">別のシーズンを再生</option>
                {timelapseSeasonControls.seasons.filter(s => s.season_id !== timelapseOpenError.seasonId)
                  .map(s => <option key={s.season_id} value={s.season_id}>シーズン #{s.season_number}</option>)}
              </select>
            )}
            <span style={{ display: 'inline-flex', gap: '6px' }}>
              <button
                type="button"
                class="btn btn-sm btn-gold"
                onClick={() => void openTimelapse(timelapseOpenError.seasonId)}
              >
                再試行
              </button>
              <button
                type="button"
                class="btn btn-sm"
                onClick={clearTimelapseOpenError}
              >
                閉じる
              </button>
            </span>
          </div>
        )}
        <ToastStack
          toasts={toasts}
          canOpenNotifications={modal === null && !hasConfirmModal}
          onPauseTimer={pauseToastTimer}
          onResumeTimer={resumeToastTimer}
          onDismiss={dismissToast}
          onOpenNotifications={openNotificationsModal}
        />
      </div>

      {/* ミニマップ */}
      {!timelapseMode && showMinimap && (
        <Minimap
          boardWidth={boardWidth}
          boardHeight={boardHeight}
          getGpuTex={getMinimapGpuTex}
          getCtrl={getMinimapCtrl}
          getViewport={getMinimapViewport}
          onJumpTo={handleMinimapJumpTo}
          subscribeBoardChange={subscribeBoardChange}
        />
      )}

      {/* タイムラプス用 勢力リーダーボード・情勢 */}
      {timelapseMode && showTimelapseLeaderboard && (
        <TimelapseLeaderboard
          state={timelapseLeaderboard}
          displayedFrameId={timelapseDisplayedFrameId}
          factionMap={timelapseFactionMap}
          diplomacySnapshot={currentTimelapseDiplomacySnapshot}
          hasDiplomacyData={hasTimelapseDiplomacyData}
          alliances={currentTimelapseRankingAlliances}
          prevAlliances={prevTimelapseRankingAlliances}
          hasAllianceData={hasTimelapseAllianceData}
          frameEvents={timelapseFrameEvents}
          cumulativeEvents={timelapseEvents}
          lastEventId={timelapseDisplayedIndex === null ? 0 : timelapseFrames[timelapseDisplayedIndex]?.last_event_id ?? 0}
          eventFrameIdMap={timelapseEventFrameIdMap}
          onSeekToEvent={handleSeekToTimelapseEvent}
          onClose={() => handleToggleTimelapseLeaderboard(false)}
        />
      )}

      {season.dev_mode && (
        <LazyDebugPanel
          currentUser={user}
          seasonId={season.season_id}
          currentPhase={season.phase}
          tickNumber={season.tick_number}
          maxTicks={season.max_ticks}
          devMode={season.dev_mode}
          maxAp={season.effective_max_ap ?? season.ap_config?.max_ap}
          wsConnected={wsConnected}
          onSwitchUser={handleAuthSuccess}
          onRefresh={forceRefreshMetadata}
          onOpenAdmin={onOpenAdmin}
          onToast={addToast}
        />
      )}

      {/* 下部 HUD（タイムラプス中は再生バー、通常時はセル情報＋ツール） */}
      <BottomHudHost
        singleSupport={{ checked: singleSupport, onChange: setSingleSupport }}
        multiSupport={{ checked: multiSupport, onChange: enabled => {
          if (enabled && pendingSupportQuotas.has(stateRef)) scheduleListFactions(true);
          handleToggleMultiSupport(enabled);
        } }}
        onOpenAuthModal={() => setModal('auth')}
        onOpenHelpModal={(topic) => {
          setHelpTopic(topic);
          openModalSafely('help');
        }}
        user={user}
        season={season}
        factions={factions}
        factionMap={factionMap}
        myFaction={myFaction}
        diplomacy={diplomacy}
        availableAp={availableAp}
        maxLayers={maxLayers}
        canRecolor={canRecolor}
        recentColors={recentColors}
        selectedCell={selectedCell}
        subscribeInspect={subscribeInspect}
        getActiveInfo={getActiveInfo}
        onZoomIn={zoomInCenter}
        onZoomOut={zoomOutCenter}
        timelapse={{
          timelapseMode,
          timelapseSeasonControls,
          timelapseFrames,
          timelapseIndex: timelapseDisplayedIndex,
          timelapsePlaying,
          timelapseSpeed,
          timelapseLoading,
          timelapseLoadFailed,
          timelapseOpenError,
          onRetryOpenTimelapse: (seasonId) => void openTimelapse(seasonId),
          onDismissTimelapseOpenError: clearTimelapseOpenError,
          timelapseDownloading,
          timelapseDownloadError,
          timelapseDownloadProgress,
          showTimelapseLeaderboard,
          onToggleTimelapseLeaderboard: handleToggleTimelapseLeaderboard,
          showTimelapseWarLines,
          hasTimelapseDiplomacyData,
          onToggleTimelapseWarLines: setShowTimelapseWarLines,
          timelapseEventMarkers,
          timelapseShortcutsOpen,
          onToggleTimelapseShortcuts: setTimelapseShortcutsOpen,
          onCloseTimelapse: closeTimelapse,
          timelapseControls,
          onSetTimelapseSpeed: setTimelapseSpeed,
          onDownloadTimelapse: () =>
            void downloadTimelapseHtml({
              overlayMode: effectiveOverlayMode,
              showFactionNames,
              showBorders,
              showLeaderboard: showTimelapseLeaderboard,
              showWarLines: showTimelapseWarLines,
            }),
          onCancelTimelapseDownload: cancelTimelapseDownload,
        }}
        autoPaint={buildAutoPaintHud(autoPaintEditor, subscribeSummary)}
        cession={buildCessionHud(cessionController, requestOverlayRedraw, clearCessionSelection, focusLogAreaSpans)}
        abandon={{
          active: abandonEditActive,
          tool: abandonEditTool,
          spacePanning: abandonSpacePan,
          selectedCount: abandonSelectedCount,
          spanCount: abandonSpanCount,
          busy: abandonBusy,
          onChangeTool: setAbandonEditTool,
          onClear: clearAbandonSelection,
          onBackToFaction: () => exitAbandonMode(true),
          onExit: () => exitAbandonMode(false),
          onPreviewClick: () => void requestAbandonPreview(),
        }}
        ceasefire={{
          preview: ceasefirePreview,
          busy: ceasefireTermsBusy || previewSession.current.current,
          onFocusRange: handleFocusCeasefirePreview,
          onAccept: () => {
            if (!ceasefirePreviewRef.current?.can_accept) return;
            if (ceasefirePreview?.jointWarId) return void answerJointCeasefire('accept');
            if (!user || !ceasefirePreview || ceasefirePreview.id == null || ceasefirePreview.is_scheduled) return;
            const fromName = factionMap.get(ceasefirePreview.from_faction_id)?.name ?? `勢力 #${ceasefirePreview.from_faction_id}`;
            if (
              ceasefirePreview.terms.length > 0 &&
              !window.confirm(`「${fromName}」からの条件付き停戦提案（${ceasefirePreview.terms.length}件の条件）を承認しますか？\n承認後は取り消せず、発効時点で条件が1つでも不成立なら停戦自体が不成立となります。`)
            ) {
              return;
            }
            const targetId = ceasefirePreview.id;
            const action = capturePreviewAction(targetId);
            const targetFrom = ceasefirePreview.from_faction_id;
            const targetTo = ceasefirePreview.to_faction_id;
            const targetCreated = ceasefirePreview.created_at ?? '';
            void executeRespondCeasefire({
              actor: user,
              proposalId: targetId,
              accept: true,
              incomingProposals: [{ id: targetId, from_faction_id: targetFrom, to_faction_id: targetTo, created_at: targetCreated }],
              expectedHasTerms: ceasefirePreview.terms.length > 0,
              expectedTermsVersion: ceasefirePreview.terms_version,
              isPhaseLocked: season.phase !== 'active',
              wsConnected,
              acceptedMessage: '停戦を承認しました。発効まで交戦は続きます',
              busyRef: action.busyRef,
              mountedRef: ceasefirePreviewMountedRef,
              setBusy: busy => { if (action.current()) setCeasefirePreviewActionBusy(busy); },
              onRefresh: forceRefreshMetadata,
              onToast: addToast,
              onCeasefireAcceptStart: beginSelfAcceptCeasefire,
              onCeasefireAcceptConfirmed: confirmSelfAcceptCeasefire,
              onCeasefireAcceptCancel: cancelSelfAcceptCeasefire,
              onPendingDetail: action.refresh,
              onCeasefireResponded: (fromFid, accepted, id) => {
                handleCeasefireResponded(fromFid, accepted, id);
                action.close();
              },
            });
          },
          onCounter: () => {
            if (ceasefirePreview?.jointWarId) return;
            if (!ceasefirePreview || ceasefirePreview.id == null || ceasefirePreview.is_scheduled) return;
            void openCeasefireCounterModal(
              {
                id: ceasefirePreview.id,
                from_faction_id: ceasefirePreview.from_faction_id,
                to_faction_id: ceasefirePreview.to_faction_id,
              },
              'faction'
            );
          },
          onReject: () => {
            if (ceasefirePreview?.jointWarId) return void answerJointCeasefire('reject');
            if (!user || !ceasefirePreview || ceasefirePreview.id == null || ceasefirePreview.is_scheduled) return;
            const targetId = ceasefirePreview.id;
            const action = capturePreviewAction(targetId);
            const targetFrom = ceasefirePreview.from_faction_id;
            const targetTo = ceasefirePreview.to_faction_id;
            const targetCreated = ceasefirePreview.created_at ?? '';
            void executeRespondCeasefire({
              actor: user,
              proposalId: targetId,
              accept: false,
              incomingProposals: [{ id: targetId, from_faction_id: targetFrom, to_faction_id: targetTo, created_at: targetCreated }],
              isPhaseLocked: season.phase !== 'active',
              wsConnected,
              acceptedMessage: '停戦提案を却下しました',
              busyRef: action.busyRef,
              mountedRef: ceasefirePreviewMountedRef,
              setBusy: busy => { if (action.current()) setCeasefirePreviewActionBusy(busy); },
              onRefresh: forceRefreshMetadata,
              onToast: addToast,
              onPendingDetail: action.refresh,
              onCeasefireResponded: (fromFid, accepted, id) => {
                handleCeasefireResponded(fromFid, accepted, id);
                action.close();
              },
            });
          },
          onCancel: () => {
            if (ceasefirePreview?.jointWarId) return void answerJointCeasefire('cancel');
            if (!user || !ceasefirePreview || ceasefirePreview.id == null || ceasefirePreview.is_scheduled || previewSession.current.current) return;
            const targetId = ceasefirePreview.id;
            const action = capturePreviewAction(targetId);
            action.busyRef.current = true;
            setCeasefirePreviewActionBusy(true);
            void api
              .cancelCeasefire(targetId, user)
              .then(async () => {
                addToast('停戦提案を取り下げました', 'info');
                action.close();
                await forceRefreshMetadata();
              })
              .catch((err) => {
                addToast((err as Error).message, 'error');
                void forceRefreshMetadata().catch(() => {});
              })
              .finally(() => {
                action.busyRef.current = false;
                if (action.current()) setCeasefirePreviewActionBusy(false);
              });
          },
          onBackToFaction: () => {
            closeCeasefirePreview();
            setFactionInitialTab('war');
            setModal('faction');
          },
          onClose: closeCeasefirePreview,
        }}
        multiSelect={{
          multiSelectActive,
          multiSelectTool,
          multiSelectTargetLayers,
          multiSelectSpacePan,
          multiSelectCount: multiSelectCells.size,
          multiSelectPlan,
          multiSelectPlanPending,
          multiSelectRunning,
          multiSelectProgress,
          onApplyPaintColorToAllMultiSelect: applyCurrentPaintColorToAllMultiSelect,
          onChangeMultiSelectTool: setMultiSelectTool,
          onChangeMultiSelectTargetLayers: setMultiSelectTargetLayers,
          onClearMultiSelectCells: clearMultiSelectCells,
          onExitMultiSelectMode: exitMultiSelectMode,
          onExecuteMultiSelect: handleRequestExecuteMultiSelect,
          onCancelMultiSelectRun: handleCancelMultiSelectRun,
          onRemoveSkippedMultiSelect: removeSkippedFromMultiSelect,
        }}
        tools={{
          actionMode,
          selectedColorId,
          paintColorId,
          effectivePaintColorId,
          myFactionColorId,
          paintPaletteOpen,
          eyedropperActive,
          isAutoPaintRunning,
          hasAutoPaintDraft,
          autoPaintButtonTitle,
          confirmTapMode,
          assimilationReq,
          assimilationMaxDist,
          overseasAssimilationMaxDist,
          tickUnit,
          tickShortUnit,
          enemyNormalMult,
          enemyCoreMult,
          onChangeActionMode: setActionMode,
          onSelectColorId: setSelectedColorId,
          onSelectPaintColorId: setPaintColorId,
          onTogglePaintPalette: togglePaintPalette,
          onClosePaintPalette: closePaintPalette,
          onSetEyedropperActive: setEyedropperActive,
          onCopyCoordLink: copyCoordLink,
          onClearSelectedCell: () => {
            setSelectedCell(null);
            selectedInfoRef.current = null;
            clearHoverState();
            notifyInspectListeners();
          },
          onTogglePinFaction: (fid) => setPinnedFactionId((prev) => (prev === fid ? 0 : fid)),
          onExecuteSelectedCell: executeActionAt,
          onOpenAutoPaintModal: () => setModal('autopaint'),
          onToggleConfirmTapMode: (checked) => {
            setConfirmTapMode(checked);
            if (!checked) {
              setSelectedCell(null);
              selectedInfoRef.current = null;
              notifyInspectListeners();
            }
          },
          onEnterMultiSelect: enterMultiSelectWithReset,
        }}
      />

      <GameModalsHost
        onFactionSubscription={onFactionSubscription}
        helpTopic={helpTopic}
        key={user?.id ?? 0}
        modal={modal}
        setModal={setModal}
        user={user}
        season={season}
        confirmedSettings={confirmedSettings}
        registrationPolicyStatus={registrationPolicyStatus}
        factions={factions}
        factionMap={factionMap}
        myFaction={myFaction}
        diplomacy={diplomacy}
        diplomacyLoaded={diplomacyLoaded}
        acceptedFactions={acceptedFactions}
        failedDiplomacy={failedDiplomacy}
        failedFactions={failedFactions}
        onOpenAlliance={() => {
          setFactionInitialTab('alliance');
          setModal('faction');
        }}
        onOpenPoints={() => {
          setFactionInitialTab('points');
          setModal('faction');
        }}
        factionInitialTab={factionInitialTab}
        wsConnected={wsConnected}
        boardWidth={boardWidth}
        boardHeight={boardHeight}
        maxLayers={maxLayers}
        availableAp={availableAp}
        onlineUserCount={onlineUserCount}
        onlineCountWsGenRef={onlineCountWsGenRef}
        setOnlineUserCount={setOnlineUserCount}
        factionRefreshSeq={factionRefreshSeq}
        pointRefreshSeq={pointRefreshSeq}
        subscribeGeography={geography.subscribe}
        subscribeLogsLive={subscribeLogsLive}
        logsResetSignal={logsResetSignal}
        subscribeOnlineUsersLive={subscribeOnlineUsersLive}
        factionSpawnCell={factionSpawnCell}
        setFactionSpawnCell={setFactionSpawnCell}
        selectedCell={selectedCell}
        setSelectedCell={setSelectedCell}
        factionCreateDraft={factionCreateDraft}
        setFactionCreateDraft={setFactionCreateDraft}
        factionSpawnPickActiveRef={factionSpawnPickActiveRef}
        setFactionSpawnPickActive={setFactionSpawnPickActive}
        selectedInfoRef={selectedInfoRef}
        buffersRef={buffersRef}
        rendererRef={rendererRef}
        glContextStatusRef={glContextStatusRef}
        glContextLossSeqRef={glContextLossSeqRef}
        liveViewGenRef={liveViewGenRef}
        netWorkerRef={netWorkerRef}
        boardSyncedRef={boardSyncedRef}
        boardSyncConnSeqRef={boardSyncConnSeqRef}
        stateRef={stateRef}
        timelapseMode={timelapseMode}
        timelapseModeRef={timelapseModeRef}
        refreshHoverFromLastMouseRef={refreshHoverFromLastMouseRef}
        nextActionIdRef={nextActionIdRef}
        wsGenRef={wsGenRef}
        sentActionQueueRef={sentActionQueueRef}
        showAutoPaintTargets={showAutoPaintTargets}
        setShowAutoPaintTargets={setShowAutoPaintTargets}
        autoPaintDraft={autoPaintDraft}
        setAutoPaintDraft={setAutoPaintDraft}
        autoPaintDraftRef={autoPaintDraftRef}
        autoPaintModalTargetsRef={autoPaintModalTargetsRef}
        protectorateTabOpenRef={protectorateTabOpenRef}
        onProtectorateTabOpen={handleProtectorateTabOpen}
        autoPaintDraftFactionIdRef={autoPaintDraftFactionIdRef}
        autoPaintDraftRevRef={autoPaintDraftRevRef}
        autoPaintModalSaveIdRef={autoPaintModalSaveIdRef}
        autoPaintEditActiveRef={autoPaintEditActiveRef}
        autoPaintModalCloseRef={autoPaintModalCloseRef}
        autoPaintModalDirtyRef={autoPaintModalDirtyRef}
        clientInstanceId={clientInstanceIdRef.current}
        recentColors={recentColors}
        notifications={notifications}
        browserNotifEnabled={browserNotifEnabled}
        browserNotifPermission={browserNotifPermission}
        browserNotifUnsupported={browserNotifUnsupported}
        browserNotifFeedback={browserNotifFeedback}
        webPushSubscribed={webPushSubscribed}
        iosPwaHint={iosPwaHint}
        notifModalBusyRef={notifModalBusyRef}
        authModalBusyRef={authModalBusyRef}
        pendingJoinFactionId={pendingJoinFactionId}
        setPendingJoinFactionId={setPendingJoinFactionId}
        pendingWar={pendingWar}
        setPendingWar={setPendingWar}
        pendingBatchWar={pendingBatchWar}
        setPendingBatchWar={setPendingBatchWar}
        multiSelectPlan={multiSelectPlan}
        multiSelectPlanRef={multiSelectPlanRef}
        multiSelectPlanPendingRef={multiSelectPlanPendingRef}
        multiSelectPlanPending={multiSelectPlanPending}
        cessionConfirm={cessionConfirm}
        setCessionConfirm={setCessionConfirm}
        cessionBusy={cessionBusy}
        cessionResponseId={cessionResponseId}
        cessionFeedback={cessionFeedback}
        abandon={{
          confirmOpen: abandonPreviewOpen,
          preview: abandonPreview,
          previewChangedNotice: abandonPreviewChangedNotice,
          busy: abandonBusy,
          onStartEdit: startAbandonEdit,
          onCancel: () => setAbandonPreviewOpen(false),
          onRePreview: () => void requestAbandonPreview(),
          onConfirm: () => void confirmAbandon(),
        }}
        readCellOwnerAndTerrain={readCellOwnerAndTerrain}
        notifyInspectListeners={notifyInspectListeners}
        requestOverlayRedraw={requestOverlayRedraw}
        addToast={addToast}
        handleAuthSuccess={handleAuthSuccess}
        authGenRef={authGenRef}
        isAutoPaintSessionCurrent={isAutoPaintSessionCurrent}
        onAutoPaintSaved={syncUserAutoPaint}
        refreshAlliance={refreshAlliance}
        refreshPointHistory={() => fetchServerNotificationsRef.current({ force: true })}
        forceRefreshMetadata={forceRefreshMetadata}
        handleJoinRequestResolved={handleJoinRequestResolved}
        startAutoPaintEditFromModal={startAutoPaintEditFromModal}
        recordRecentColor={recordRecentColor}
        subscribeSummary={subscribeSummary}
        summarizeAutoPaintTargetsSafely={summarizeAutoPaintTargetsSafely}
        startCessionEdit={startCessionEdit}
        inspectCessionProposal={inspectCessionProposal}
        cancelPendingCessionPreview={cancelPendingCessionPreview}
        handleRespondCessionDirect={handleRespondCessionDirect}
        handleCancelCession={handleCancelCession}
        confirmCessionAction={confirmCessionAction}
        ceasefireModalDraft={ceasefireModalDraft}
        pickingCessionForDraft={pickingCessionForDraft}
        ceasefireTermsBusy={ceasefireTermsBusy}
        onOpenCeasefireModal={openCeasefireModal}
        onCounterCeasefire={(p, ret) => void openCeasefireCounterModal(p, ret)}
        cancelPendingDetail={cancelPendingDetail}
        onInspectCeasefire={(proposalId, partnerId) =>
          void inspectCeasefireProposal(proposalId, partnerId)
        }
        onInspectJointCeasefire={inspectJointCeasefire}
        onInspectScheduledCeasefire={(targetFid) => void inspectScheduledCeasefire(targetFid)}
        onUpdateCeasefireDraft={updateCeasefireDraft}
        onPickCeasefireCession={startPickCeasefireCession}
        onSubmitCeasefireDraft={() => void submitCeasefireDraft()}
        onCloseCeasefireModal={() => closeCeasefireModal(true)}
        beginSelfAcceptCeasefire={beginSelfAcceptCeasefire}
        cancelSelfAcceptCeasefire={cancelSelfAcceptCeasefire}
        confirmSelfAcceptCeasefire={confirmSelfAcceptCeasefire}
        handleCeasefireResponded={handleCeasefireResponded}
        setPinnedFactionId={setPinnedFactionId}
        focusFaction={focusFaction}
        setHighlightedLogArea={setHighlightedLogArea}
        focusLogAreaCells={focusLogAreaCells}
        focusLogAreaSpans={focusLogAreaSpans}
        toggleBrowserNotif={toggleBrowserNotif}
        markAllNotificationsRead={markAllNotificationsRead}
        markNotificationsReadByIds={markNotificationsReadByIds}
        handleClearNotificationHistory={handleClearNotificationHistory}
        runMultiSelectBatch={runMultiSelectBatch}
      />
    </div>
  );
}

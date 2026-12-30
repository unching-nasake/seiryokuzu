import { Dispatch, StateUpdater } from 'preact/hooks';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { AutoPaintEditTool, AutoPaintRectHandle } from '../../../shared/autoPaint';
import { EncirclementActiveMap, EncirclementTicksMap } from '../../../shared/encirclement';
import { MultiSelectCell, MultiSelectPlan } from '../../../shared/multiPaint';
import type { BatchDiscountDebtMeta } from '../../multiSelect/types';
import {
  ActionMode,
  AutoPaintDraft,
  AutoPaintTargets,
  CeasefireProposalDetail,
  CessionDirection,
  CessionProposalDetail,
  CessionSpan,
  DiplomacyState,
  FactionClusterAnchor,
  FactionDisplay,
  FactionSummary,
  HoverInfo,
  NotificationItem,
  SeasonPhase,
  SeasonStatus,
  TimelapseAllianceHistoryEntry,
  TimelapseDiplomacySnapshotEntry,
  TimelapseFactionMeta,
  TimelapseWarSnapshotEntry,
  UserProfile,
} from '../../../shared/protocol';
import { SharedBoardBuffers } from '../../../shared/sab';
import { BatchActionOutcome, PendingWarAction } from '../../appHelpers';
import { ClickFxItem } from '../../overlayRenderer';
import type { SiegeFxItem } from '../../siegeEffects';
import type { HighlightedLogArea } from '../../TopBannerStack';
import {
  MultiSelectRectDragState,
  PendingBatchWar,
  SentBatchActionQueueItem,
  UnknownOutcomeBatchCell,
} from '../../useMultiSelectController';
import {
  AutoPaintCellStrokeState,
  AutoPaintRectDragState,
  AutoPaintRectTransformState,
} from '../useAutoPaintEditor';
import { CessionConfirmState, CessionRectDragState } from '../useCessionController';
import { AbandonRectDragState } from '../useAbandonController';
import { GlContextStatus } from '../glContextGuard';
import { PendingUserEventItem, ReplayContext } from '../useMetadataSync';
import {
  AddToastFn,
  PushNotificationFn,
  RefBox,
  SelfAcceptedCeasefireEntry,
} from '../useNotificationController';
import { TimelapseCacheEntry } from '../useTimelapseController';

export interface WsAuthIdentity {
  wsGen: number;
  userId: number | null;
  logoutId: string | null;
  /** 旧サーバーなど本人情報項目が欠落した未確認の ws_session_ready か */
  unverifiedLegacy?: boolean;
}

export interface WsSessionIdentityState {
  bulkReinforce?: boolean;
  wsGen: number;
  wsConnSeq: number | null;
  userId: number | null;
  logoutId: string | null;
}

/** 一括塗りの結果照合（batchCellReconciler）に必要な最小限の依存 */
export interface BatchCellReconcilerDeps {
  buffersRef: RefBox<SharedBoardBuffers | null>;
  bufferGenRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  unmountedRef?: RefBox<boolean>;
  timelapseModeRef: RefBox<boolean>;
  stateRef: RefBox<{
    user: { id?: number; logout_id?: string; faction_id: number } | null;
  }>;
  unknownBatchCellsRef?: RefBox<Map<string, UnknownOutcomeBatchCell>>;
  multiSelectSelectionGenRef?: RefBox<number>;
  removeMultiSelectCellsRef: RefBox<(cells: MultiSelectCell[]) => number>;
  restoreMultiSelectCellsRef?: RefBox<(cells: MultiSelectCell[]) => number>;
  scheduleMultiSelectPlanRef: RefBox<() => void>;
}

export interface UseGameWorkersParams {
  canvasRef: RefBox<HTMLCanvasElement | null>;
  labelCanvasRef: RefBox<HTMLCanvasElement | null>;
  labelCtxRef: RefBox<CanvasRenderingContext2D | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  glContextStatusRef?: RefBox<GlContextStatus>;
  glContextLossSeqRef?: RefBox<number>;
  liveViewGenRef?: RefBox<number>;
  onGlContextLostRef?: RefBox<() => void>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  encirclementTicksMapRef: RefBox<EncirclementTicksMap>;
  supplyCutTicksMapRef?: RefBox<EncirclementTicksMap>;
  supplyCutAbandonTicksRef?: RefBox<number>;
  encirclementActiveMapRef?: RefBox<EncirclementActiveMap>;
  encirclementVersionRef?: RefBox<number>;
  netWorkerRef: RefBox<Worker | null>;
  logicWorkerRef: RefBox<Worker | null>;
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    boardLoaded?: boolean;
    user: UserProfile | null;
    factions: FactionSummary[];
    diplomacy: DiplomacyState;
    myWarSet: Set<number>;
    myTruceSet?: ReadonlySet<number>;
    season: SeasonStatus;
    actionMode: ActionMode;
    selectedColorId: number;
    paintColorId: number | null;
    selectedCell: { x: number; y: number } | null;
    pinnedFactionId: number;
    multiSupport?: boolean;
  }>;
  user: UserProfile | null;
  factions: FactionSummary[];
  myWarSet: Set<number>;
  myTruceSet?: ReadonlySet<number>;
  alliances?: DiplomacyState['alliances'];
  protectorates?: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  pinnedFactionId: number;
  modal: string | null;
  modalRef: RefBox<string | null>;
  rankingFactionsRef?: RefBox<boolean>;
  protectorateTabOpenRef?: RefBox<boolean>;
  ceasefireModalOpenRef?: RefBox<boolean>;
  unmountedRef: RefBox<boolean>;
  seasonInitializedRef: RefBox<boolean>;
  userInitializedRef: RefBox<boolean>;
  appliedDiplomacySeqRef: RefBox<number>;
  appliedUserSeqRef?: RefBox<number>;
  authGenRef: RefBox<number>;
  apVersionRef: RefBox<number>;
  autoPaintVersionRef: RefBox<number>;
  factionRoleVersionRef?: RefBox<number>;
  clientInstanceIdRef: RefBox<string>;
  autoPaintModalDirtyRef: RefBox<boolean>;
  wsGenRef: RefBox<number>;
  wsConnIdRef?: RefBox<number | null>;
  wsAuthIdentityRef?: RefBox<WsAuthIdentity | null>;
  wsSessionIdentityRef?: RefBox<WsSessionIdentityState | null>;
  wsSubscribedKeyRef?: RefBox<string | null>;
  lastRefreshStartedSubscribedKeyRef?: RefBox<string | null>;
  boardSyncedRef?: RefBox<boolean>;
  developmentGenRef?: RefBox<number>;
  boardSyncConnSeqRef?: RefBox<number | null>;
  bufferGenRef: RefBox<number>;
  labelGenRef: RefBox<number>;
  nextInspectReqIdRef: RefBox<number>;
  hoverInspectReqIdRef: RefBox<number>;
  hoverInspectFailedRef?: RefBox<boolean>;
  selectInspectReqIdRef: RefBox<number>;
  pendingWarInspectReqIdRef: RefBox<number>;
  pendingWarRef: RefBox<PendingWarAction | null>;
  hoverInfoRef: RefBox<HoverInfo | null>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  factionLabelsRef: RefBox<FactionClusterAnchor[]>;
  labelDirtyRef: RefBox<boolean>;
  boardLabelVersionRef: RefBox<number>;
  labelRecomputeInFlightRef: RefBox<boolean>;
  labelFailRetryCountRef: RefBox<number>;
  pendingFocusFactionRef: RefBox<number | null>;
  focusFactionAnchorRef: RefBox<(fid: number) => void>;
  refreshActiveInspectRef: RefBox<(slot?: 'hover' | 'selected' | 'pendingWar') => void>;
  clearScheduledLabelRecomputeRef: RefBox<() => void>;
  clearLabelFailRetryRef: RefBox<() => void>;
  reallocateForBoardSizeRef: RefBox<(nextWidth: number, nextHeight?: number) => void>;
  onBeforeEnterTimelapseRef: RefBox<() => void>;
  requestOverlayRedrawRef: RefBox<() => void>;
  fxListRef: RefBox<ClickFxItem[]>;
  siegeFxListRef?: RefBox<SiegeFxItem[]>;
  reducedMotionRef: RefBox<boolean>;
  receivedInitialTickSyncWsGenRef: RefBox<number | null>;
  boardSummaryTimerRef: RefBox<number | null>;
  scheduleAutoPaintSummaryRefreshRef: RefBox<() => void>;
  hasWsConnectedOnceRef: RefBox<boolean>;
  onlineCountFromWsRef: RefBox<boolean>;
  onlineCountWsGenRef?: RefBox<number>;
  sentActionQueueRef: RefBox<SentBatchActionQueueItem[]>;
  pendingUserEventsRef: RefBox<PendingUserEventItem[]>;
  processServerEventRef: RefBox<(e: unknown, wsGen?: number) => void>;
  batchActionWaitersRef: RefBox<Map<number, (result: BatchActionOutcome) => void>>;
  rejectAllBatchWaitersRef: RefBox<(reason: string) => void>;
  removeMultiSelectCellsRef: RefBox<(cells: MultiSelectCell[]) => number>;
  restoreMultiSelectCellsRef?: RefBox<(cells: MultiSelectCell[]) => number>;
  unknownBatchCellsRef?: RefBox<Map<string, UnknownOutcomeBatchCell>>;
  scheduleMultiSelectPlanRef: RefBox<() => void>;
  updateBatchDiscountDebtRef?: RefBox<
    (debtX100: number, ttlMs: number, meta?: BatchDiscountDebtMeta) => void
  >;
  resetBatchDiscountDebtRef?: RefBox<(opts?: { preserveDebt?: boolean }) => void>;
  onBatchEndSendFailedRef?: RefBox<(batchId: number, wsGen: number) => void>;
  exitMultiSelectModeRef: RefBox<() => void>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectCellsRef: RefBox<Map<number, MultiSelectCell>>;
  multiSelectSelectionGenRef?: RefBox<number>;
  multiSelectPlanRef: RefBox<MultiSelectPlan | null>;
  multiSelectCurrentCellRef: RefBox<{ x: number; y: number } | null>;
  multiSelectRectDragRef: RefBox<MultiSelectRectDragState | null>;
  applyMultiSelectPlanResult: (reqId: number, plan: MultiSelectPlan) => boolean;
  applyMultiSelectPlanFailed: (reqId: number) => boolean;
  timelapseMode: boolean;
  timelapseFactions: TimelapseFactionMeta[];
  timelapseAllianceHistory?: TimelapseAllianceHistoryEntry[];
  timelapseDiplomacySnapshots?: TimelapseDiplomacySnapshotEntry[];
  showTimelapseWarLines?: boolean;
  timelapseWars?: readonly TimelapseWarSnapshotEntry[];
  timelapseProtectorates?: ReadonlyArray<{ suzerain_faction_id: number; protectorate_faction_id: number }>;
  timelapseDisplayedFrameId?: number | null;
  timelapseModeRef: RefBox<boolean>;
  timelapseCacheRef: RefBox<Map<number, TimelapseCacheEntry>>;
  lastTimelapseFrameIdRef: RefBox<number | null>;
  inFlightTimelapseLabelsRef: RefBox<
    Map<number, { frameId: number; deferApply: boolean }>
  >;
  timelapsePendingBoardSizeRef: RefBox<{ width: number; height: number } | null>;
  lastTimelapseGpuRef: RefBox<{
    gpu: Uint8Array;
    raw?: Uint8Array;
    boardWidth: number;
    boardHeight: number;
  } | null>;
  resolveTimelapseLabelWaiter: (labelGen: number | undefined) => void;
  requestTimelapseLabels: (
    frameId: number,
    entry: TimelapseCacheEntry,
    waitMaxMs?: number
  ) => Promise<void>;
  resetTimelapseOnLifecycleReset: () => void;
  cleanupTimelapseOnUnmount: () => void;
  setGlPlaybackReady?: (ready: boolean) => void;
  showAutoPaintTargets: boolean;
  showAutoPaintTargetsRef: RefBox<boolean>;
  autoPaintEditActive: boolean;
  autoPaintEditActiveRef: RefBox<boolean>;
  autoPaintEditTool: AutoPaintEditTool;
  autoPaintEditToolRef: RefBox<AutoPaintEditTool>;
  autoPaintDraft: AutoPaintDraft | null;
  autoPaintDraftRef: RefBox<AutoPaintDraft | null>;
  autoPaintModalTargetsRef?: RefBox<AutoPaintTargets | null>;
  autoPaintBrushColorRef: RefBox<number | null>;
  autoPaintSelectedRectIndex: number | null;
  autoPaintSelectedRectIndexRef: RefBox<number | null>;
  autoPaintRectTransformRef: RefBox<AutoPaintRectTransformState | null>;
  autoPaintRectDragRef: RefBox<AutoPaintRectDragState | null>;
  autoPaintCellStrokeRef: RefBox<AutoPaintCellStrokeState | null>;
  autoPaintEditFromModalRef: RefBox<boolean>;
  autoPaintSpacePanRef: RefBox<boolean>;
  setAutoPaintSpacePan: Dispatch<StateUpdater<boolean>>;
  setAutoPaintHoverHandle: Dispatch<StateUpdater<AutoPaintRectHandle | null>>;
  setAutoPaintEditActive: Dispatch<StateUpdater<boolean>>;
  showFactionNamesRef: RefBox<boolean>;
  resetAutoPaintEditSession: () => void;
  cessionEditActiveRef: RefBox<boolean>;
  cessionEditDirectionRef: RefBox<CessionDirection>;
  cessionTargetFactionIdRef: RefBox<number>;
  cessionSelectedSpansRef: RefBox<CessionSpan[]>;
  cessionIsAnnexationRef: RefBox<boolean>;
  cessionRectDragRef: RefBox<CessionRectDragState | null>;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  ceasefirePreviewRef?: RefBox<CeasefireProposalDetail | null>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonSelectedSpansRef?: RefBox<CessionSpan[]>;
  abandonRectDragRef?: RefBox<AbandonRectDragState | null>;
  closeCeasefirePreview?: () => void;
  cancelPendingDetail?: (proposalId?: number, from?: number, to?: number) => void;
  resetCessionStateRef: RefBox<() => void>;
  setCessionPreview: Dispatch<StateUpdater<CessionProposalDetail | null>>;
  setCessionConfirm: Dispatch<StateUpdater<CessionConfirmState>>;
  invalidateCessionProposal?: (proposalId: number, extinctFactionId?: number) => void;
  factionMapRef: RefBox<Map<number, FactionSummary>>;
  highlightedLogArea: unknown;
  highlightedLogAreaRef: RefBox<HighlightedLogArea | null>;
  setHighlightedLogArea: Dispatch<StateUpdater<HighlightedLogArea | null>>;
  factionSpawnPickActiveRef: RefBox<boolean>;
  setFactionSpawnPickActive: Dispatch<StateUpdater<boolean>>;
  setFactionSpawnCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  setFactionCreateDraft: Dispatch<StateUpdater<{ name: string; colorId: number } | null>>;
  seasonMaxLayers?: number;
  seasonMaxDevelopment?: number;
  seasonAssimilationRequiredTicks?: number;
  notifSeqRef: RefBox<number>;
  resolvedJoinReqSeqRef: RefBox<Map<string, number>>;
  joinPermRevokedSeqRef: RefBox<number>;
  recentSelfAcceptedCeasefireRef: RefBox<SelfAcceptedCeasefireEntry[]>;
  onNotificationsRead: (event: { all?: unknown; ids?: unknown }) => void;
  knownPhaseRef: RefBox<SeasonPhase | null>;
  knownSeasonIdRef: RefBox<number | null>;
  knownEndgameBoostRef: RefBox<boolean | null>;
  knownEndgameSeasonIdRef: RefBox<number | null>;
  pushNotification: PushNotificationFn;
  markActionNotificationsRead: (
    actionKind: NonNullable<NotificationItem['actionKind']>,
    targetId?: number,
    proposalId?: number
  ) => void;
  reconcileJoinRequestNotifications: (me: UserProfile, seqAtStart: number) => void;
  closeActiveBrowserNotifs: (opts?: { includeTest?: boolean }) => void;
  clearSelfAcceptCeasefireEntries: () => void;
  clearNotifications: () => void;
  clearNotifReconnectTimer: () => void;
  scheduleNotifReconnectFetch: (reason?: 'refresh') => void;
  resetNotifOnMapRegenerated: () => void;
  hydrateNotificationsIfReady: (userId: number | null, seasonId: number) => void;
  syncPhaseAndNotify: (nextPhase: SeasonPhase, nextSeasonId: number) => void;
  syncEndgameBoostAndNotify: (
    nextBoost: boolean | undefined,
    nextSeasonId: number,
    nextMultiplier?: number
  ) => void;
  clearSeasonNotificationsState: () => void;
  replayContextRef: RefBox<ReplayContext | null>;
  replayItemQueuedAtRef: RefBox<number>;
  lastRefreshAtRef: RefBox<number>;
  seasonStatusGenRef: RefBox<number>;
  userGenRef: RefBox<number>;
  appliedUserGenRef: RefBox<number>;
  joinCheckGenRef: RefBox<number>;
  changeFactionDisplay?: import('../factionDisplay').DisplayChange;
  listFactionsGenRef: RefBox<number>;
  displayFactions: FactionDisplay[] | null;
  displayConfirmed?: boolean;
  displayMap: ReadonlyMap<number, FactionDisplay>;
  noteFactionBoard?: (generation: string | null | undefined) => void;
  pendingFactionsRef?: RefBox<{ gen: number } | null>;
  listFactionsFailedRef?: RefBox<boolean>;
  inFlightListFactionsCountRef?: RefBox<number>;
  diplomacyGenRef: RefBox<number>;
  inFlightRefreshRef: RefBox<Promise<void> | null>;
  updateSeasonState: (updater: (prev: SeasonStatus) => SeasonStatus) => void;
  applyFetchedUserProfile: (
    me: UserProfile,
    apVerAtStart: number,
    autoPaintVerAtStart?: number,
    factionRoleVerAtStart?: number
  ) => UserProfile;
  syncUserAp: (nextAp: number) => void;
  syncUserAutoPaint: (payload: unknown) => UserProfile | null;
  clearAutoPaintDraft: () => void;
  resetPrivateStateOnAuthLoss: () => void;
  refreshMetadata: (force?: boolean) => Promise<void>;
  scheduleJitteredMetadataRefresh: (userOnly?: boolean) => void;
  scheduleListFactions: (fast?: boolean, subscription?: RefBox<boolean>) => void;
  scheduleUserRefresh: () => void;
  scheduleDiplomacyRefreshNow: () => void;
  scheduleJitteredDiplomacyRefresh: () => void;
  cancelPendingMetadataRefresh: () => void;
  clearUserInitRetry: () => void;
  cleanupMetadataRetryTimer: () => void;
  buildWsUrl: () => string;
  resetWsDisconnectState: () => void;
  clearHoverState: () => void;
  notifyInspectListeners: () => void;
  notifyMinimapListeners: (change?: import('../../Minimap').MinimapChange) => void;
  recordRecentColor: (colorId: number) => void;
  addToast: AddToastFn;
  clearToasts: () => void;
  setWsConnected: Dispatch<StateUpdater<boolean>>;
  setOnlineUserCount: Dispatch<StateUpdater<number | null>>;
  setBoardWidth: Dispatch<StateUpdater<number>>;
  setBoardHeight: Dispatch<StateUpdater<number>>;
  setBoardLoaded: Dispatch<StateUpdater<boolean>>;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  setPendingBatchWar?: Dispatch<StateUpdater<PendingBatchWar | null>>;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  onActionApplied: () => void;
  setUser: Dispatch<StateUpdater<UserProfile | null>>;
  setFactions: Dispatch<StateUpdater<FactionSummary[]>>;
  setDiplomacy: Dispatch<StateUpdater<DiplomacyState>>;
  setSeason: Dispatch<StateUpdater<SeasonStatus>>;
  setNotifications: Dispatch<StateUpdater<NotificationItem[]>>;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  setFactionRefreshSeq: Dispatch<StateUpdater<number>>;
  notifyGeography?: (ids: readonly number[] | null) => void;
  setPointRefreshSeq?: Dispatch<StateUpdater<number>>;
  setLogsLiveSignal: Dispatch<StateUpdater<number>>;
  setLogsResetSignal: Dispatch<StateUpdater<number>>;
  setOnlineUsersLiveSignal: Dispatch<StateUpdater<number>>;
}

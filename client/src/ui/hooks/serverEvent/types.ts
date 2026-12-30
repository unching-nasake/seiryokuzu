import { Dispatch, StateUpdater } from 'preact/hooks';
import {
  AutoPaintDraft,
  CeasefireProposalDetail,
  CessionProposalDetail,
  DiplomacyState,
  FactionSummary,
  NotificationItem,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
} from '../../../shared/protocol';
import { PendingWarAction } from '../../appHelpers';
import type { BatchDiscountDebtMeta } from '../../multiSelect/types';
import type { EncirclementCollapsedBatchPayload } from '../../siegeEffects';
import { CessionConfirmState } from '../useCessionController';
import { ReplayContext } from '../useMetadataSync';
import {
  AddToastFn,
  PushNotificationFn,
  RefBox,
  SelfAcceptedCeasefireEntry,
} from '../useNotificationController';

export interface RecentExtinctMyFaction {
  factionId: number;
  userId: number | null;
  logoutId: string | null;
  seasonId: number;
  tickNumber: number | null;
}

export interface ServerEventDeps {
  stateRef: RefBox<{
    boardWidth: number;
    boardHeight: number;
    user: UserProfile | null;
    factions: FactionSummary[];
    diplomacy: DiplomacyState;
    season: SeasonStatus;
  }>;
  modalRef: RefBox<string | null>;
  unmountedRef: RefBox<boolean>;
  seasonInitializedRef: RefBox<boolean>;
  appliedDiplomacySeqRef: RefBox<number>;
  appliedUserSeqRef?: RefBox<number>;
  authGenRef: RefBox<number>;
  apVersionRef: RefBox<number>;
  autoPaintVersionRef?: RefBox<number>;
  factionRoleVersionRef?: RefBox<number>;
  clientInstanceIdRef?: RefBox<string>;
  autoPaintEditActiveRef?: RefBox<boolean>;
  autoPaintDraftRef?: RefBox<AutoPaintDraft | null>;
  autoPaintModalDirtyRef?: RefBox<boolean>;
  wsGenRef: RefBox<number>;
  seasonStatusGenRef: RefBox<number>;
  userGenRef: RefBox<number>;
  appliedUserGenRef: RefBox<number>;
  joinCheckGenRef: RefBox<number>;
  changeFactionDisplay?: import('../factionDisplay').DisplayChange;
  listFactionsGenRef: RefBox<number>;
  pendingFactionsRef?: RefBox<{ gen: number } | null>;
  listFactionsFailedRef?: RefBox<boolean>;
  inFlightListFactionsCountRef?: RefBox<number>;
  diplomacyGenRef: RefBox<number>;
  replayContextRef: RefBox<ReplayContext | null>;
  replayItemQueuedAtRef: RefBox<number>;
  notifSeqRef: RefBox<number>;
  resolvedJoinReqSeqRef: RefBox<Map<string, number>>;
  joinPermRevokedSeqRef: RefBox<number>;
  recentSelfAcceptedCeasefireRef: RefBox<SelfAcceptedCeasefireEntry[]>;
  onNotificationsRead: (event: { all?: unknown; ids?: unknown }) => void;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  ceasefirePreviewRef?: RefBox<CeasefireProposalDetail | null>;
  closeCeasefirePreview?: () => void;
  cancelPendingDetail?: (proposalId?: number, from?: number, to?: number) => void;
  knownPhaseRef: RefBox<SeasonPhase | null>;
  knownSeasonIdRef: RefBox<number | null>;
  knownEndgameBoostRef: RefBox<boolean | null>;
  knownEndgameSeasonIdRef: RefBox<number | null>;
  labelDirtyRef: RefBox<boolean>;
  onlineCountFromWsRef: RefBox<boolean>;
  onlineCountWsGenRef?: RefBox<number>;
  pendingUserEventsRef: RefBox<unknown[]>;
  sentActionQueueRef: RefBox<unknown[]>;
  netWorkerPostMessage: (msg: unknown) => void;
  requestRender: () => void;
  requestOverlayRedraw: () => void;
  buildWsUrl: () => string;
  addToast: AddToastFn;
  clearToasts: () => void;
  pushNotification: PushNotificationFn;
  markActionNotificationsRead: (
    actionKind: NonNullable<NotificationItem['actionKind']>,
    targetId?: number,
    proposalId?: number
  ) => void;
  reconcileJoinRequestNotifications: (me: UserProfile, seqAtStart: number) => void;
  closeActiveBrowserNotifs: (opts?: { includeTest?: boolean }) => void;
  clearNotifications: (event?: { up_to_id?: unknown }) => void;
  resetNotifOnMapRegenerated: () => void;
  syncEndgameBoostAndNotify: (
    nextBoost: boolean | undefined,
    nextSeasonId: number,
    nextMultiplier?: number
  ) => void;
  updateSeasonState: (updater: (prev: SeasonStatus) => SeasonStatus) => void;
  applyFetchedUserProfile: (
    me: UserProfile,
    apVerAtStart: number,
    autoPaintVerAtStart?: number,
    factionRoleVerAtStart?: number
  ) => UserProfile;
  syncUserAutoPaint?: (payload: unknown) => UserProfile | null;
  syncUserAp?: (nextAp: number) => void;
  lastServerApSyncVersionRef?: RefBox<number>;
  clearAutoPaintDraft?: () => void;
  resetPrivateStateOnAuthLoss: () => void;
  refreshMetadata: (force?: boolean) => Promise<void>;
  refreshEncirclementTicks?: (reset?: boolean, urgent?: boolean, boardVersion?: number) => void;
  refreshActiveInspect?: () => void;
  scheduleMultiSelectPlan?: () => void;
  updateBatchDiscountDebt?: (
    debtX100: number,
    ttlMs: number,
    meta?: BatchDiscountDebtMeta
  ) => void;
  scheduleJitteredMetadataRefresh: (userOnly?: boolean) => void;
  scheduleNotifReconnectFetch: (reason?: 'refresh') => void;
  scheduleListFactions: () => void;
  scheduleUserRefresh: () => void;
  scheduleDiplomacyRefreshNow: () => void;
  scheduleJitteredDiplomacyRefresh: () => void;
  cancelPendingMetadataRefresh: () => void;
  resetTimelapseOnLifecycleReset: () => void;
  resetAutoPaintOnLifecycleReset: () => void;
  resetCessionState: () => void;
  clearSpawnPickAndDraft: () => void;
  clearHoverAndSelectedCell: () => void;
  clearHighlightedLogArea: () => void;
  recentExtinctMyFactionRef?: RefBox<RecentExtinctMyFaction | null>;
  onEncirclementCollapsed?: (
    batches: ReadonlyArray<EncirclementCollapsedBatchPayload>,
    tickNumber?: number | null
  ) => void;
  clearSiegeFx?: () => void;
  rejectAllBatchWaiters: (reason: string) => void;
  exitMultiSelectMode: () => void;
  resetWsDisconnectState: () => void;
  reallocateForBoardSize: (nextWidth: number, nextHeight?: number) => void;
  setUser: Dispatch<StateUpdater<UserProfile | null>>;
  setFactions: Dispatch<StateUpdater<FactionSummary[]>>;
  setDiplomacy: Dispatch<StateUpdater<DiplomacyState>>;
  setSeason: Dispatch<StateUpdater<SeasonStatus>>;
  setNotifications: Dispatch<StateUpdater<NotificationItem[]>>;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  setCessionPreview: Dispatch<StateUpdater<CessionProposalDetail | null>>;
  setCessionConfirm: Dispatch<StateUpdater<CessionConfirmState>>;
  invalidateCessionProposal?: (proposalId: number, extinctFactionId?: number) => void;
  setFactionRefreshSeq: Dispatch<StateUpdater<number>>;
  setPointRefreshSeq?: Dispatch<StateUpdater<number>>;
  setLogsLiveSignal: Dispatch<StateUpdater<number>>;
  setLogsResetSignal: Dispatch<StateUpdater<number>>;
  setOnlineUsersLiveSignal: Dispatch<StateUpdater<number>>;
  setOnlineUserCount: Dispatch<StateUpdater<number | null>>;
}

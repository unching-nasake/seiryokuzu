import { createFactionDisplaySync } from './factionDisplay';
import { Dispatch, StateUpdater, useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { pendingSupportQuotas, compareDiplomacyClock, extractDiplomacyClock } from '../../shared/diplomacy';
import { api, ApiError } from '../../shared/api';
import { applyAutoPaintSyncToUser } from '../../shared/autoPaint';
import { isWebPushSupported, notificationHistoryKey } from '../../shared/notifications';
import {
  AP_UNCHANGED,
  DiplomacyState,
  FactionDisplay,
  FactionSummary,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
} from '../../shared/protocol';
import {
  PendingWarAction,
  PUBLIC_DIPLOMACY_REFRESH_EVENT_TYPES,
  PUBLIC_FACTION_REFRESH_EVENT_TYPES,
} from '../appHelpers';
import type { BatchDiscountDebtMeta } from '../multiSelect/types';
import {
  decideMetadataRefresh,
  decideTrailingRefreshAfterComplete,
} from './metadataThrottle';
import { RefBox } from './useNotificationController';
import type { WsAuthIdentity, WsSessionIdentityState } from './gameWorkers/types';
import { matchesScreenIdentity } from './gameWorkers/netWorkerHandler';
import {
  evaluateUserSyncDecision,
  isUserFetchContextCurrent,
  mergeFetchedUserProfile,
  resolveAuthoritativeDiplomacySeq,
  type UserFetchContext,
} from './userSyncHelpers';

export type { UserFetchContext } from './userSyncHelpers';

// HTTP 待機中に tickSync が進めた時刻と、その間に WS が変更した設定を優先する。
export function mergeSeasonAfterSync(
  start: SeasonStatus,
  current: SeasonStatus,
  response: SeasonStatus
): SeasonStatus {
  if (response.season_id !== current.season_id) return current;
  const merged = { ...current };
  for (const key of Object.keys(response) as (keyof SeasonStatus)[]) {
    if (key === 'phase' || key === 'tick_number' || key === 'next_tick_unix' || key === 'season_id') continue;
    if (response.phase !== current.phase && (key === 'season_end_unix' || key === 'next_season_start_unix')) continue;
    // 再接続の tickSync でシーズンだけ先に切り替わった場合は新しい盤面世代を補う。
    if ((current[key] === start[key] || (key === 'map_generation' && current[key] == null)) &&
      response[key] !== undefined) {
      Object.assign(merged, { [key]: response[key] });
    }
  }
  return merged;
}

export interface ReplayContext {
  seqOverride: number;
  userSeqAtStart?: number;
  diplomacySeqAtStart?: number;
  hasItemSeq?: boolean;
  userFetchStartMs: number;
  diplomacyFetchStartMs: number;
  preReloadFactionId: number;
}

export interface PendingUserEventItem {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  event: any;
  wsGen?: number;
  wsConnSeq?: number;
  queuedAtMs: number;
  queuedSeq?: number;
  recipient?: WsSessionIdentityState;
}

/**
 * 保留中のユーザー依存 WS イベントを初期ユーザー状態確定後に順番に再生する純粋ヘルパ。
 * wsGen 不一致の古いイベントをスキップし、unmount 中断やハンドラ例外時でも
 * replayContext / replayItemQueuedAt / preReloadFactionId を確実にリセットする。
 */
export function replayPendingUserEvents(params: {
  clearUserInitRetry: () => void;
  stateRef?: RefBox<{ user: Pick<UserProfile, 'id' | 'logout_id'> | null }>;
  userInitializedRef: RefBox<boolean>;
  pendingUserEventsRef: RefBox<PendingUserEventItem[]>;
  replayContextRef: RefBox<ReplayContext | null>;
  replayItemQueuedAtRef: RefBox<number>;
  preReloadFactionIdRef: RefBox<number>;
  unmountedRef: RefBox<boolean>;
  wsGenRef: RefBox<number>;
  wsConnSeq?: number | null;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  processServerEvent: (event: any, wsGen?: number) => void;
  ctx?: {
    seqOverride: number;
    userSeqAtStart?: number;
    diplomacySeqAtStart?: number;
    userFetchStartMs: number;
    diplomacyFetchStartMs: number;
  };
}): void {
  params.clearUserInitRetry();
  params.userInitializedRef.current = true;
  const queued = params.pendingUserEventsRef.current;
  if (queued.length === 0) {
    params.preReloadFactionIdRef.current = 0;
    return;
  }
  params.pendingUserEventsRef.current = [];
  const baseSeqOverride = params.ctx?.seqOverride ?? 0;
  params.replayContextRef.current = params.ctx
    ? {
        seqOverride: baseSeqOverride,
        userSeqAtStart: params.ctx.userSeqAtStart ?? baseSeqOverride,
        diplomacySeqAtStart: params.ctx.diplomacySeqAtStart ?? baseSeqOverride,
        hasItemSeq: false,
        userFetchStartMs: params.ctx.userFetchStartMs,
        diplomacyFetchStartMs: params.ctx.diplomacyFetchStartMs,
        preReloadFactionId: params.preReloadFactionIdRef.current,
      }
    : null;
  try {
    for (const item of queued) {
      if (params.unmountedRef.current) break;
      if (item.wsGen !== undefined && item.wsGen !== params.wsGenRef.current) continue;
      if (item.wsConnSeq !== undefined && item.wsConnSeq !== params.wsConnSeq) continue;
      // 同じ wsGen でも再接続中にログイン先が変わることがある。
      if (item.recipient && !matchesScreenIdentity(item.recipient, true, params.stateRef?.current.user ?? null)) continue;
      params.replayItemQueuedAtRef.current = item.queuedAtMs;
      if (params.replayContextRef.current) {
        params.replayContextRef.current.hasItemSeq = item.queuedSeq !== undefined;
        params.replayContextRef.current.seqOverride = item.queuedSeq ?? baseSeqOverride;
      }
      params.processServerEvent(item.event, item.wsGen);
    }
  } finally {
    params.replayContextRef.current = null;
    params.replayItemQueuedAtRef.current = 0;
    params.preReloadFactionIdRef.current = 0;
  }
}

function publicDiplomacy(data: DiplomacyState): DiplomacyState {
  const { alliance_requests, alliance_generation, ...publicData } = data;
  return {
    ...publicData,
    viewer_user_id: null,
    points_generation: null,
    viewer_faction_id: 0,
    alliance_invites: [],
    alliance_rejoin_remaining_ticks: 0,
    protectorate_proposals: [],
    protectorate_rejoin_remaining_ticks: 0,
    point_proposals: [],
    ceasefire_schedules: [],
    ceasefire_proposals: (data.ceasefire_proposals ?? []).map(
      ({ terms, terms_version, ...proposal }) => proposal
    ),
    cession_proposals: [],
  };
}

export type RegistrationPolicyStatus = 'loading' | 'ready' | 'error';

export interface AutoPaintSyncExpectation {
  maxSettingsVersion?: number;
  userId: number;
  logoutId?: string;
  factionId: number;
  authGen?: number;
}

export interface UseMetadataSyncParams {
  stateRef: RefBox<{
    user: UserProfile | null;
    season: SeasonStatus;
    diplomacy: DiplomacyState;
  }>;
  modal: string | null;
  diplomacyWarsCount: number;
  canViewFactionDiplomacy: boolean;
  canPollFactionWar: boolean;
  unmountedRef: RefBox<boolean>;
  seasonInitializedRef: RefBox<boolean>;
  appliedDiplomacySeqRef: RefBox<number>;
  appliedUserSeqRef?: RefBox<number>;
  userInitializedRef: RefBox<boolean>;
  apVersionRef: RefBox<number>;
  autoPaintVersionRef: RefBox<number>;
  factionRoleVersionRef?: RefBox<number>;
  discountDebtVersionRef?: RefBox<number>;
  hasWsConnectedOnceRef?: RefBox<boolean>;
  updateBatchDiscountDebtRef?: RefBox<
    (debtX100: number, ttlMs: number, meta?: BatchDiscountDebtMeta) => void
  >;
  authGenRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  wsAuthIdentityRef?: RefBox<WsAuthIdentity | null>;
  wsSessionIdentityRef?: RefBox<WsSessionIdentityState | null>;
  wsSubscribedKeyRef?: RefBox<string | null>;
  lastRefreshStartedSubscribedKeyRef?: RefBox<string | null>;
  onlineCountFromWsRef: RefBox<boolean>;
  onlineCountWsGenRef?: RefBox<number>;
  preReloadFactionIdRef: RefBox<number>;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  processServerEventRef: RefBox<(e: any, wsGen?: number) => void>;
  pendingUserEventsRef: RefBox<PendingUserEventItem[]>;
  sentActionQueueRef: RefBox<unknown[]>;
  nextInspectReqIdRef: RefBox<number>;
  hoverInspectReqIdRef: RefBox<number>;
  selectInspectReqIdRef: RefBox<number>;
  netWorkerRef: RefBox<Worker | null>;
  resetCessionStateRef: RefBox<() => void>;
  resetAutoPaintEditSession?: () => void;
  rejectAllBatchWaitersRef: RefBox<(reason: string) => void>;
  exitMultiSelectModeRef: RefBox<() => void>;
  resetPrivateStateOnAuthLossRef: RefBox<() => void>;
  forceRefreshMetadataRef: RefBox<() => Promise<void>>;
  notifSeqRef: RefBox<number>;
  notifServerSyncedKeyRef: RefBox<string | null>;
  webPushSyncedUserIdRef: RefBox<number | null>;
  browserNotifEnabledRef: RefBox<boolean>;
  knownEndgameBoostRef: RefBox<boolean | null>;
  knownEndgameSeasonIdRef: RefBox<number | null>;
  knownSeasonIdRef: RefBox<number | null>;
  syncWebPushSubscriptionRef: RefBox<
    (createIfMissing: boolean, force?: boolean) => Promise<boolean>
  >;
  fetchServerNotificationsRef: RefBox<(opts?: { force?: boolean }) => Promise<void>>;
  hydrateNotificationsIfReady: (userId: number | null, seasonId: number) => void;
  reconcileJoinRequestNotifications: (me: UserProfile, seqAtStart: number) => void;
  reconcileCeasefireNotifications: (
    d: DiplomacyState,
    myFactionId: number,
    canCeasefire: boolean,
    diplomacySeqAtStart: number,
    permSeqAtStart?: number
  ) => void;
  reconcileCessionNotifications: (
    d: DiplomacyState,
    myFactionId: number,
    canManageCession: boolean,
    diplomacySeqAtStart: number,
    permSeqAtStart?: number
  ) => void;
  syncPhaseAndNotify: (nextPhase: SeasonPhase, nextSeasonId: number) => void;
  syncEndgameBoostAndNotify: (
    nextBoost: boolean | undefined,
    nextSeasonId: number,
    nextMultiplier?: number
  ) => void;
  clearSeasonNotificationsState: () => void;
  resetNotifOnAuthLossStart: () => void;
  restoreBrowserNotifOnAuth: () => void;
  resetNotifOnLoggedOut: () => void;
  resetWsDisconnectState: () => void;
  clearToasts: () => void;
  addToast?: (text: string, kind?: 'info' | 'error' | 'success') => void;
  buildWsUrl: () => string;
  setUser: Dispatch<StateUpdater<UserProfile | null>>;
  setSeason: Dispatch<StateUpdater<SeasonStatus>>;
  setFactions: Dispatch<StateUpdater<FactionSummary[]>>;
  setDiplomacy: Dispatch<StateUpdater<DiplomacyState>>;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  setOnlineUserCount: Dispatch<StateUpdater<number | null>>;
}

/**
 * シーズン・勢力・外交・ユーザー情報の同期、スロットル、リトライ、保留WSイベント再生を担うフック
 */
export function useMetadataSync({
  stateRef,
  modal,
  diplomacyWarsCount,
  canViewFactionDiplomacy,
  canPollFactionWar,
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
}: UseMetadataSyncParams) {
  // tickSync だけでは盤面・経済設定は確定しない。公開 API で確認した世代を記録する。
  const [confirmedSettings, setConfirmedSettings] =
    useState<Pick<SeasonStatus, 'season_id' | 'map_generation'> | null>(null);
  const [metadataError, setMetadataError] = useState<string | null>(null);
  const [registrationPolicyStatus, setRegistrationPolicyStatus] =
    useState<RegistrationPolicyStatus>('loading');
  const registrationPolicyReadyRef = useRef(false);
  const [diplomacyLoaded, setDiplomacyLoaded] = useState(false);
  const diplomacyLoadedRef = useRef(false);
  const [diplomacyBoard, setDiplomacyBoard] = useState<string | null>(null);
  const [acceptedFactions, setAcceptedFactions] = useState<string | null>(null);
  const [failedDiplomacy, setFailedDiplomacy] = useState<string | null>(null);
  const [failedFactions, setFailedFactions] = useState<string | null>(null);
  const currentBoardKey = () => {
    if (!stateRef.current.season) return null;
    const { season_id, map_generation } = stateRef.current.season;
    return String(season_id) + ':' + map_generation;
  };
  const metadataRetryTimerRef = useRef<number | null>(null);
  const metadataRetryCountRef = useRef(0);
  const userInitRetryTimerRef = useRef<number | null>(null);
  const refreshUserOnlyRef = useRef<() => Promise<UserProfile | null>>(async () => null);
  const executeRefreshMetadataRef = useRef<() => Promise<void>>(async () => {});

  const replayContextRef = useRef<ReplayContext | null>(null);
  const replayItemQueuedAtRef = useRef<number>(0);

  const refreshTimerRef = useRef<number | null>(null);
  const lastRefreshAtRef = useRef(0);
  const refreshGenRef = useRef(0);
  const seasonStatusGenRef = useRef(0);
  const userGenRef = useRef(0);
  const appliedUserGenRef = useRef(0);
  const joinCheckGenRef = useRef(0);
  const [displayFactions, setDisplayFactions] = useState<FactionDisplay[] | null>(null);
  const displayRef = useRef<ReturnType<typeof createFactionDisplaySync> | null>(null);
  const display = (displayRef.current ??= createFactionDisplaySync(setDisplayFactions));
  const listFactionsGenRef = useRef(0);
  const listFactionsFailedRef = useRef(false);
  // undefined は初回取得開始前。再試行回数とは独立に盤面ごとの確定を記録する。
  const detailsAppliedRef = useRef<boolean | undefined>(undefined);
  const factionRetryCountRef = useRef(0);
  const factionRetryTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const clearFactionRetry = useCallback(() => {
    clearTimeout(factionRetryTimerRef.current);
    factionRetryTimerRef.current = undefined;
  }, []);
  const inFlightListFactionsCountRef = useRef(0);
  const diplomacyGenRef = useRef(0);
  // 空配列を含む、実際に受理した公開外交のみを画像保存に使用する。
  const acceptedDiplomacyGenRef = useRef(-1);
  const pendingDiplomacy = useRef(-1);
  const pointRequestRetries = useRef(0);
  const refreshDiplomacyRef = useRef<() => Promise<void>>(async () => {});
  const refreshFactionsNowLocalRef = useRef<() => void>(() => {});
  const inFlightRefreshRef = useRef<Promise<void> | null>(null);
  const pendingRefreshRef = useRef<{ promise: Promise<void>; resolve: () => void } | null>(null);
  const listFactionsTimerRef = useRef<number | null>(null);
  const diplomacyTimerRef = useRef<number | null>(null);
  const userRefreshTimerRef = useRef<number | null>(null);
  const diplomacyNowTimerRef = useRef<number | null>(null);
  const wsIdentityMismatchReconnectCountRef = useRef(0);
  const wsIdentityMismatchNoticeShownRef = useRef(false);
  const MAX_WS_IDENTITY_MISMATCH_RECONNECTS = 2;
  const jitteredTickRefreshTimerRef = useRef<number | null>(null);

  const cancelPendingMetadataRefresh = useCallback(() => {
    clearFactionRetry();
    refreshGenRef.current += 1;
    seasonStatusGenRef.current += 1;
    userGenRef.current += 1;
    joinCheckGenRef.current += 1;
    listFactionsGenRef.current += 1;
    diplomacyGenRef.current += 1;
    if (refreshTimerRef.current !== null) {
      window.clearTimeout(refreshTimerRef.current);
      refreshTimerRef.current = null;
    }
    if (listFactionsTimerRef.current !== null) {
      window.clearTimeout(listFactionsTimerRef.current);
      listFactionsTimerRef.current = null;
    }
    if (diplomacyTimerRef.current !== null) {
      window.clearTimeout(diplomacyTimerRef.current);
      diplomacyTimerRef.current = null;
    }
    if (userRefreshTimerRef.current !== null) {
      window.clearTimeout(userRefreshTimerRef.current);
      userRefreshTimerRef.current = null;
    }
    if (diplomacyNowTimerRef.current !== null) {
      window.clearTimeout(diplomacyNowTimerRef.current);
      diplomacyNowTimerRef.current = null;
    }
    if (jitteredTickRefreshTimerRef.current !== null) {
      window.clearTimeout(jitteredTickRefreshTimerRef.current);
      jitteredTickRefreshTimerRef.current = null;
    }
    pointRequestRetries.current = 0;
    pendingRefreshRef.current?.resolve();
    pendingRefreshRef.current = null;
  }, [clearFactionRetry]);

  const clearUserInitRetry = useCallback(() => {
    if (userInitRetryTimerRef.current !== null) {
      window.clearTimeout(userInitRetryTimerRef.current);
      userInitRetryTimerRef.current = null;
    }
  }, []);

  const scheduleUserInitRetry = useCallback((retryInitialized = false) => {
    if (
      unmountedRef.current ||
      (userInitializedRef.current && !retryInitialized) ||
      userInitRetryTimerRef.current !== null
    ) {
      return;
    }
    const generation = userGenRef.current;
    userInitRetryTimerRef.current = window.setTimeout(() => {
      userInitRetryTimerRef.current = null;
      if (!unmountedRef.current && (!userInitializedRef.current || (retryInitialized && generation === userGenRef.current))) {
        void refreshUserOnlyRef.current();
      }
    }, 3000);
  }, [unmountedRef, userInitializedRef]);

  const updateSeasonState = useCallback(
    (updater: (prev: SeasonStatus) => SeasonStatus) => {
      const next = updater(stateRef.current.season);
      stateRef.current = { ...stateRef.current, season: next };
      setSeason(next);
    },
    [setSeason, stateRef]
  );

  // 保留中のユーザー依存 WS イベントを初期ユーザー状態確定後に順番に再生する
  const flushPendingUserEvents = useCallback(
    (ctx?: {
      seqOverride: number;
      userSeqAtStart?: number;
      diplomacySeqAtStart?: number;
      userFetchStartMs: number;
      diplomacyFetchStartMs: number;
    }) => {
      replayPendingUserEvents({
        clearUserInitRetry,
        stateRef,
        userInitializedRef,
        pendingUserEventsRef,
        replayContextRef,
        replayItemQueuedAtRef,
        preReloadFactionIdRef,
        unmountedRef,
        wsGenRef,
        wsConnSeq: wsSessionIdentityRef?.current?.wsConnSeq,
        processServerEvent: (event, wsGen) => processServerEventRef.current(event, wsGen),
        ctx,
      });
    },
    [
      clearUserInitRetry,
      pendingUserEventsRef,
      preReloadFactionIdRef,
      processServerEventRef,
      stateRef,
      unmountedRef,
      userInitializedRef,
      wsGenRef,
      wsSessionIdentityRef,
    ]
  );

  const clearPrivateDiplomacy = useCallback(() => {
    diplomacyGenRef.current++;
    if (appliedDiplomacySeqRef) appliedDiplomacySeqRef.current = -1;
    const diplomacy = publicDiplomacy(stateRef.current.diplomacy);
    stateRef.current = { ...stateRef.current, diplomacy };
    setDiplomacy(diplomacy);
  }, [appliedDiplomacySeqRef, stateRef, setDiplomacy]);

  const lastViewer = useRef(stateRef.current.user);
  const syncFactionViewer = useCallback(() => {
    const prev = lastViewer.current;
    const next = stateRef.current.user;
    lastViewer.current = next;
    if (!prev || !next || prev.id !== next.id || prev.logout_id !== next.logout_id ||
        prev.faction_id === next.faction_id) return;
    resetCessionStateRef.current();
    clearPrivateDiplomacy();
    void refreshDiplomacyRef.current();
  }, [stateRef, resetCessionStateRef, clearPrivateDiplomacy]);

  const syncScreenIdentityToWorker = useCallback(() => {
    const curUser = stateRef.current.user;
    netWorkerRef?.current?.postMessage({
      type: 'syncScreenIdentity',
      initialized: userInitializedRef.current,
      userId: curUser?.id ?? null,
      logoutId: curUser?.logout_id ?? null,
    });
  }, [netWorkerRef, stateRef, userInitializedRef]);

  // ゲスト（未ログイン）の 401 確定時: 進行中の公開情報取得（勢力一覧・公開外交・シーズン設定）は破棄せず、
  // ユーザー固有の未確定状態と予約タイマーだけをクリアする。
  const confirmUnauthenticatedGuest = useCallback(() => {
    userGenRef.current += 1;
    joinCheckGenRef.current += 1;
    if (userRefreshTimerRef.current !== null) {
      window.clearTimeout(userRefreshTimerRef.current);
      userRefreshTimerRef.current = null;
    }
    resetNotifOnAuthLossStart();
    clearUserInitRetry();
    apVersionRef.current += 1;
    autoPaintVersionRef.current += 1;
    if (discountDebtVersionRef) {
      discountDebtVersionRef.current += 1;
    }
    stateRef.current = { ...stateRef.current, user: null };
    if (appliedUserSeqRef) appliedUserSeqRef.current = -1;
    if (appliedDiplomacySeqRef) appliedDiplomacySeqRef.current = -1;
    userInitializedRef.current = true;
    const queued = pendingUserEventsRef.current;
    pendingUserEventsRef.current = [];
    let needsPublicFactions = false;
    let needsPublicDiplomacy = false;
    for (const item of queued) {
      if (item.wsGen !== undefined && item.wsGen !== wsGenRef.current) continue;
      const t = item.event?.type;
      if (typeof t !== 'string') continue;
      if (PUBLIC_FACTION_REFRESH_EVENT_TYPES.has(t)) needsPublicFactions = true;
      if (PUBLIC_DIPLOMACY_REFRESH_EVENT_TYPES.has(t)) needsPublicDiplomacy = true;
    }
    setUser(null);
    setPendingWar(null);
    setPendingJoinFactionId(null);
    resetCessionStateRef.current();
    syncScreenIdentityToWorker();
    if (needsPublicFactions) {
      refreshFactionsNowLocalRef.current();
    }
    if (needsPublicDiplomacy) {
      void refreshDiplomacyRef.current();
    }
  }, [
    apVersionRef,
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
    autoPaintVersionRef,
    clearUserInitRetry,
    discountDebtVersionRef,
    pendingUserEventsRef,
    resetCessionStateRef,
    resetNotifOnAuthLossStart,
    setPendingJoinFactionId,
    setPendingWar,
    setUser,
    stateRef,
    syncScreenIdentityToWorker,
    userInitializedRef,
    wsGenRef,
  ]);

  // 失効とアカウント切替の両方で、旧セッションの応答を無効化する。
  const resetPrivateStateOnAuthLoss = useCallback(() => {
    cancelPendingMetadataRefresh();
    clearPrivateDiplomacy();
    const wasLoggedIn = stateRef.current.user !== null;
    // 並列リクエストの連続 401 で二重リセットが走らないよう即座に同期クリアする
    resetNotifOnAuthLossStart();
    clearUserInitRetry();
    apVersionRef.current += 1;
    autoPaintVersionRef.current += 1;
    if (discountDebtVersionRef) {
      discountDebtVersionRef.current += 1;
    }
    stateRef.current = { ...stateRef.current, user: null };
    if (appliedUserSeqRef) appliedUserSeqRef.current = -1;
    if (appliedDiplomacySeqRef) appliedDiplomacySeqRef.current = -1;
    userInitializedRef.current = true;
    pendingUserEventsRef.current = [];
    setUser(null);
    setPendingWar(null);
    setPendingJoinFactionId(null);
    resetCessionStateRef.current();
    syncScreenIdentityToWorker();
    if (wasLoggedIn) {
      authGenRef.current += 1;
      resetAutoPaintEditSession?.();
      clearToasts();
      resetNotifOnLoggedOut();
      setPinnedFactionId(0);
      rejectAllBatchWaitersRef.current('セッションが終了しました');
      exitMultiSelectModeRef.current();
      sentActionQueueRef.current = [];
      const inv = ++nextInspectReqIdRef.current;
      hoverInspectReqIdRef.current = inv;
      selectInspectReqIdRef.current = inv;
      resetWsDisconnectState();
      wsIdentityMismatchReconnectCountRef.current = 0;
      wsIdentityMismatchNoticeShownRef.current = false;
      const nextWsGen = ++wsGenRef.current;
      if (wsAuthIdentityRef) {
        wsAuthIdentityRef.current = { wsGen: nextWsGen, userId: null, logoutId: null };
      }
      netWorkerRef.current?.postMessage({
        type: 'reconnect',
        wsUrl: buildWsUrl(),
        wsGen: nextWsGen,
      });
    }
  }, [
    cancelPendingMetadataRefresh,
    clearPrivateDiplomacy,
    apVersionRef,
    authGenRef,
    autoPaintVersionRef,
    buildWsUrl,
    clearToasts,
    clearUserInitRetry,
    exitMultiSelectModeRef,
    hoverInspectReqIdRef,
    netWorkerRef,
    nextInspectReqIdRef,
    pendingUserEventsRef,
    rejectAllBatchWaitersRef,
    resetCessionStateRef,
    resetAutoPaintEditSession,
    resetNotifOnAuthLossStart,
    resetNotifOnLoggedOut,
    resetWsDisconnectState,
    selectInspectReqIdRef,
    sentActionQueueRef,
    setPendingJoinFactionId,
    setPendingWar,
    setPinnedFactionId,
    setUser,
    stateRef,
    syncScreenIdentityToWorker,
    userInitializedRef,
    wsGenRef,
  ]);
  resetPrivateStateOnAuthLossRef.current = resetPrivateStateOnAuthLoss;

  const applyFetchedUserProfile = useCallback(
    (
      me: UserProfile,
      apVerAtStart: number,
      autoPaintVerAtStart?: number,
      factionRoleVerAtStart?: number
    ): UserProfile =>
      mergeFetchedUserProfile(
        me,
        {
          apVerAtStart,
          autoPaintVerAtStart: autoPaintVerAtStart ?? autoPaintVersionRef.current,
          factionRoleVerAtStart,
        },
        {
          currentUser: stateRef.current.user,
          apVersion: apVersionRef.current,
          autoPaintVersion: autoPaintVersionRef.current,
          factionRoleVersion: factionRoleVersionRef?.current,
        }
      ),
    [apVersionRef, autoPaintVersionRef, factionRoleVersionRef, stateRef]
  );

  const isAutoPaintSessionCurrent = useCallback(
    (expected: AutoPaintSyncExpectation): boolean => {
      const curUser = stateRef.current.user;
      if (!curUser) return false;
      if (expected.maxSettingsVersion !== undefined &&
          (curUser.auto_paint_version ?? 0) > expected.maxSettingsVersion) return false;
      if (curUser.id !== expected.userId || curUser.faction_id !== expected.factionId) {
        return false;
      }
      if (expected.logoutId !== undefined && curUser.logout_id !== expected.logoutId) {
        return false;
      }
      if (expected.authGen !== undefined && authGenRef.current !== expected.authGen) {
        return false;
      }
      return true;
    },
    [authGenRef, stateRef]
  );

  const syncUserAutoPaint = useCallback(
    (payload: unknown, expected?: AutoPaintSyncExpectation): UserProfile | null => {
      const curUser = stateRef.current.user;
      if (!curUser) return null;
      if (expected && !isAutoPaintSessionCurrent(expected)) {
        return null;
      }
      const next = applyAutoPaintSyncToUser(curUser, payload);
      if (!next) return null;
      autoPaintVersionRef.current += 1;
      stateRef.current = { ...stateRef.current, user: next };
      setUser((prev) => {
        if (!prev || prev.id !== curUser.id || prev.faction_id !== curUser.faction_id) {
          return prev;
        }
        if (expected?.logoutId !== undefined && prev.logout_id !== expected.logoutId) {
          return prev;
        }
        return applyAutoPaintSyncToUser(prev, payload) ?? prev;
      });
      return next;
    },
    [autoPaintVersionRef, isAutoPaintSessionCurrent, setUser, stateRef]
  );

  const syncUserAp = useCallback(
    (nextAp: number) => {
      if (
        typeof nextAp !== 'number' ||
        !Number.isFinite(nextAp) ||
        nextAp < 0 ||
        nextAp === AP_UNCHANGED
      ) {
        return;
      }
      const val = Math.round(nextAp);
      apVersionRef.current += 1;
      if (stateRef.current.user) {
        stateRef.current = {
          ...stateRef.current,
          user: { ...stateRef.current.user, ap: val },
        };
      }
      setUser((prev) => (prev ? { ...prev, ap: val } : prev));
    },
    [apVersionRef, setUser, stateRef]
  );

  const captureUserFetchContext = useCallback(
    (opts: {
      userGen: number;
      refreshGen?: number;
      seqAtStart?: number;
      diplomacySeqAtStart?: number;
      userFetchStartMs?: number;
      diplomacyFetchStartMs?: number;
    }): UserFetchContext => {
      const nowMs = opts.userFetchStartMs ?? Date.now();
      return {
        userGen: opts.userGen,
        ...(opts.refreshGen !== undefined ? { refreshGen: opts.refreshGen } : {}),
        apVerAtStart: apVersionRef.current,
        seasonStatusGenAtStart: seasonStatusGenRef?.current,
        autoPaintVerAtStart: autoPaintVersionRef.current,
        factionRoleVerAtStart: factionRoleVersionRef?.current,
        discountDebtVerAtStart: discountDebtVersionRef?.current,
        startedBeforeWsConnect: hasWsConnectedOnceRef ? !hasWsConnectedOnceRef.current : false,
        seqAtStart: opts.seqAtStart ?? notifSeqRef.current,
        ...(opts.diplomacySeqAtStart !== undefined
          ? { diplomacySeqAtStart: opts.diplomacySeqAtStart }
          : {}),
        userFetchStartMs: nowMs,
        diplomacyFetchStartMs: opts.diplomacyFetchStartMs ?? 0,
      };
    },
    [
      apVersionRef,
      autoPaintVersionRef,
      discountDebtVersionRef,
      factionRoleVersionRef,
      hasWsConnectedOnceRef,
      notifSeqRef,
      seasonStatusGenRef,
    ]
  );

  const applyUserSyncResponse = useCallback(
    (me: UserProfile, ctx: UserFetchContext): UserProfile | null => {
      const previous = stateRef.current.user;
      const decision = evaluateUserSyncDecision(me, ctx, {
        userGen: userGenRef.current,
        refreshGen: refreshGenRef.current,
        currentUser: previous,
        apVersion: apVersionRef.current,
        seasonStatusGen: seasonStatusGenRef?.current,
        latestEffectiveMaxAp: stateRef.current.season?.effective_max_ap,
        autoPaintVersion: autoPaintVersionRef.current,
        factionRoleVersion: factionRoleVersionRef?.current,
        wsGen: wsGenRef?.current ?? 0,
        wsAuthIdentity: wsAuthIdentityRef?.current,
        wsIdentityMismatchReconnectCount: wsIdentityMismatchReconnectCountRef.current,
        wsIdentityMismatchNoticeShown: wsIdentityMismatchNoticeShownRef.current,
        maxWsIdentityMismatchReconnects: MAX_WS_IDENTITY_MISMATCH_RECONNECTS,
      });
      if (!decision.valid) return null;

      clearUserInitRetry();
      const { switched, wasGuest, nextUser, wsIdentityAction, discountDebtUpdate } = decision;
      if (switched) resetPrivateStateOnAuthLoss();
      appliedUserGenRef.current = userGenRef.current;
      stateRef.current = { ...stateRef.current, user: nextUser };
      setUser(nextUser);

      if (wsIdentityAction === 'reset_to_new_user') {
        wsIdentityMismatchReconnectCountRef.current = 0;
        wsIdentityMismatchNoticeShownRef.current = false;
        if (wsAuthIdentityRef) {
          wsAuthIdentityRef.current = {
            wsGen: wsGenRef.current,
            userId: nextUser.id,
            logoutId: nextUser.logout_id ?? null,
          };
        }
      } else if (wsIdentityAction === 'reconnect') {
        wsIdentityMismatchReconnectCountRef.current += 1;
        const nextWsGen = ++wsGenRef.current;
        if (wsAuthIdentityRef) {
          wsAuthIdentityRef.current = {
            wsGen: nextWsGen,
            userId: nextUser.id,
            logoutId: nextUser.logout_id ?? null,
          };
        }
        resetWsDisconnectState();
        netWorkerRef.current?.postMessage({
          type: 'reconnect',
          wsUrl: buildWsUrl(),
          wsGen: nextWsGen,
        });
      } else if (wsIdentityAction === 'show_mismatch_notice') {
        wsIdentityMismatchNoticeShownRef.current = true;
        addToast?.(
          'セッションの同期を完了できませんでした。ページを再読み込みしてください',
          'error'
        );
      } else if (wsIdentityAction === 'clear_mismatch') {
        wsIdentityMismatchReconnectCountRef.current = 0;
        wsIdentityMismatchNoticeShownRef.current = false;
      }

      if (discountDebtUpdate) {
        updateBatchDiscountDebtRef?.current(
          discountDebtUpdate.debtX100,
          discountDebtUpdate.ttlMs,
          discountDebtUpdate.meta
        );
      }
      syncFactionViewer();
      if (wasGuest) {
        restoreBrowserNotifOnAuth();
        if (switched || (previous === null && userInitializedRef.current)) {
          void refreshDiplomacyRef.current();
        }
      } else if (!browserNotifEnabledRef.current) {
        void syncWebPushSubscriptionRef.current(false);
      } else if (
        isWebPushSupported() &&
        Notification.permission === 'granted' &&
        webPushSyncedUserIdRef.current !== nextUser.id
      ) {
        void syncWebPushSubscriptionRef.current(true);
      }
      if (appliedUserSeqRef) {
        appliedUserSeqRef.current = switched
          ? ctx.seqAtStart
          : Math.max(appliedUserSeqRef.current, ctx.seqAtStart);
      }
      if (seasonInitializedRef.current) {
        hydrateNotificationsIfReady(nextUser.id, stateRef.current.season.season_id);
        const syncKey = notificationHistoryKey(nextUser, stateRef.current.season.season_id);
        if (notifServerSyncedKeyRef.current !== syncKey) {
          void fetchServerNotificationsRef.current();
        }
      }
      if (!userInitializedRef.current) {
        flushPendingUserEvents({
          seqOverride: ctx.seqAtStart,
          userSeqAtStart: ctx.seqAtStart,
          diplomacySeqAtStart: ctx.diplomacySeqAtStart ?? -1,
          userFetchStartMs: ctx.userFetchStartMs,
          diplomacyFetchStartMs: ctx.diplomacyFetchStartMs,
        });
      }
      syncScreenIdentityToWorker();
      reconcileJoinRequestNotifications(nextUser, ctx.seqAtStart);
      // 所属変更時の初期化（clearPrivateDiplomacy）や保留イベント再生後の最新外交一覧と適用済み版番号を一緒に取得して照合する
      const dip = stateRef.current.diplomacy;
      const dipSeq = resolveAuthoritativeDiplomacySeq(
        dip,
        nextUser,
        ctx.seqAtStart,
        appliedDiplomacySeqRef?.current ?? -1
      );
      reconcileCeasefireNotifications(
        dip,
        nextUser.faction_id,
        Boolean(nextUser.permissions.can_ceasefire),
        dipSeq,
        ctx.seqAtStart
      );
      reconcileCessionNotifications(
        dip,
        nextUser.faction_id,
        Boolean(nextUser.permissions.is_leader || nextUser.permissions.is_vice_leader),
        dipSeq,
        ctx.seqAtStart
      );
      return nextUser;
    },
    [
      addToast,
      apVersionRef,
      appliedDiplomacySeqRef,
      appliedUserGenRef,
      appliedUserSeqRef,
      autoPaintVersionRef,
      browserNotifEnabledRef,
      buildWsUrl,
      clearUserInitRetry,
      factionRoleVersionRef,
      fetchServerNotificationsRef,
      flushPendingUserEvents,
      hydrateNotificationsIfReady,
      netWorkerRef,
      notifServerSyncedKeyRef,
      reconcileCeasefireNotifications,
      reconcileCessionNotifications,
      reconcileJoinRequestNotifications,
      resetPrivateStateOnAuthLoss,
      resetWsDisconnectState,
      restoreBrowserNotifOnAuth,
      seasonInitializedRef,
      setUser,
      stateRef,
      syncFactionViewer,
      syncScreenIdentityToWorker,
      syncWebPushSubscriptionRef,
      updateBatchDiscountDebtRef,
      userGenRef,
      userInitializedRef,
      webPushSyncedUserIdRef,
      wsAuthIdentityRef,
      wsGenRef,
    ]
  );

  const applyUserSyncError = useCallback(
    (err: unknown, ctx: UserFetchContext): null => {
      if (
        !isUserFetchContextCurrent(ctx, {
          userGen: userGenRef.current,
          refreshGen: refreshGenRef.current,
        })
      ) {
        return null;
      }
      if (err instanceof ApiError && err.status === 401) {
        clearUserInitRetry();
        const wasLoggedIn = stateRef.current.user !== null;
        if (wasLoggedIn) {
          resetPrivateStateOnAuthLoss();
        } else {
          confirmUnauthenticatedGuest();
          if (seasonInitializedRef.current) {
            hydrateNotificationsIfReady(null, stateRef.current.season.season_id);
          }
        }
      } else if (err instanceof ApiError && err.status === 503) {
        clearUserInitRetry();
        scheduleUserInitRetry(true);
      } else if (
        !userInitializedRef.current ||
        (wsSessionIdentityRef?.current &&
          !matchesScreenIdentity(wsSessionIdentityRef.current, true, stateRef.current.user))
      ) {
        scheduleUserInitRetry(userInitializedRef.current);
      }
      return null;
    },
    [
      clearUserInitRetry,
      confirmUnauthenticatedGuest,
      hydrateNotificationsIfReady,
      resetPrivateStateOnAuthLoss,
      scheduleUserInitRetry,
      seasonInitializedRef,
      stateRef,
      userGenRef,
      userInitializedRef,
      wsSessionIdentityRef,
    ]
  );

  const applyUserRequest = useCallback(
    async (
      request: ReturnType<typeof api.getMe>,
      ctx: UserFetchContext
    ): Promise<UserProfile | null> => {
      try {
        const me = await request;
        return applyUserSyncResponse(me, ctx);
      } catch (err) {
        return applyUserSyncError(err, ctx);
      }
    },
    [applyUserSyncError, applyUserSyncResponse]
  );
  const refreshUserOnly = useCallback(async (): Promise<UserProfile | null> => {
    const ctx = captureUserFetchContext({ userGen: ++userGenRef.current });
    return applyUserRequest(api.getMe(), ctx);
  }, [applyUserRequest, captureUserFetchContext, userGenRef]);
  refreshUserOnlyRef.current = refreshUserOnly;

  // 取得した外交レスポンスの任意配列を正規化し、世代一致時のみ state・通知整合へ反映する
  const applyDiplomacyResponse = useCallback(
    (raw: DiplomacyState, gen: number, seqAtStart: number, publicPreviewOnly = false) => {
      if (gen !== diplomacyGenRef.current) return;
      const season = stateRef.current.season;
      if (season?.map_generation != null && raw.map_generation != null &&
          (season.season_id !== raw.season_id || season.map_generation !== raw.map_generation)) return;
      const incomingClock = extractDiplomacyClock(raw);
      const currentClock = extractDiplomacyClock(stateRef.current.diplomacy);
      if (incomingClock && compareDiplomacyClock(currentClock, incomingClock) === 'stale') {
        return;
      }
      const viewer = stateRef.current.user;
      const isAuthoritativeForViewer = Boolean(
        !publicPreviewOnly &&
          viewer &&
          (raw.viewer_user_id === undefined || raw.viewer_user_id === viewer.id) &&
          (raw.viewer_faction_id === undefined || raw.viewer_faction_id === viewer.faction_id)
      );
      if (!isAuthoritativeForViewer) {
        raw = publicDiplomacy(raw);
      }
      const d: DiplomacyState = {
        ...raw,
        truces: raw.truces ?? [],
        cession_proposals: raw.cession_proposals ?? [],
      };
      appliedDiplomacySeqRef.current = isAuthoritativeForViewer ? seqAtStart : -1;
      stateRef.current = { ...stateRef.current, diplomacy: d };
      acceptedDiplomacyGenRef.current = gen;
      setDiplomacy(d);
      setDiplomacyBoard(String(d.season_id) + ':' + d.map_generation);
      setFailedDiplomacy(null);
      if (!diplomacyLoadedRef.current) {
        diplomacyLoadedRef.current = true;
        setDiplomacyLoaded(true);
      }
      if (!isAuthoritativeForViewer || !viewer) return;
      const permSeqAtStart = appliedUserSeqRef
        ? Math.min(seqAtStart, appliedUserSeqRef.current)
        : seqAtStart;
      reconcileCeasefireNotifications(
        d,
        viewer.faction_id,
        Boolean(viewer.permissions.can_ceasefire),
        seqAtStart,
        permSeqAtStart
      );
      reconcileCessionNotifications(
        d,
        viewer.faction_id,
        Boolean(viewer.permissions.is_leader || viewer.permissions.is_vice_leader),
        seqAtStart,
        permSeqAtStart
      );
    },
    [
      appliedDiplomacySeqRef,
      appliedUserSeqRef,
      reconcileCeasefireNotifications,
      reconcileCessionNotifications,
      setDiplomacy,
      stateRef,
    ]
  );

  const clearMetadataRetry = useCallback(() => {
    if (metadataRetryTimerRef.current !== null) {
      window.clearTimeout(metadataRetryTimerRef.current);
      metadataRetryTimerRef.current = null;
    }
    metadataRetryCountRef.current = 0;
    setMetadataError(null);
  }, []);

  const scheduleMetadataRetry = useCallback(() => {
    if (
      unmountedRef.current ||
      (seasonInitializedRef.current && registrationPolicyReadyRef.current) ||
      metadataRetryTimerRef.current !== null ||
      metadataRetryCountRef.current >= 4
    ) {
      return;
    }
    const attempt = metadataRetryCountRef.current;
    metadataRetryCountRef.current += 1;
    const baseMs = Math.min(16_000, 1_500 * 2 ** attempt);
    const delayMs = Math.floor(baseMs / 2 + Math.random() * (baseMs / 2));
    metadataRetryTimerRef.current = window.setTimeout(() => {
      metadataRetryTimerRef.current = null;
      if (!unmountedRef.current && (!seasonInitializedRef.current || !registrationPolicyReadyRef.current)) {
        void executeRefreshMetadataRef.current();
      }
    }, delayMs);
  }, [seasonInitializedRef, unmountedRef]);

  // 一覧・シーズン・実際にアップロードした盤面の到着順は一定でない。
  const boardGenerationRef = useRef<string | null | undefined>(undefined);
  const pendingFactionsRef = useRef<{
    gen: number;
    rows: Awaited<ReturnType<typeof api.listFactions>>;
  } | null>(null);
  const applyPendingFactions = useCallback(() => {
    const pending = pendingFactionsRef.current;
    if (!pending) return;
    if (pending.gen !== listFactionsGenRef.current) {
      pendingFactionsRef.current = null;
      return;
    }
    const { rows } = pending;
    const first = rows[0];
    const rowKey = first?.map_generation != null && first.season_id != null
      ? `${first.season_id}:${first.map_generation}` : null;
    if (rows.boardGeneration && rowKey && rows.boardGeneration !== rowKey) return;
    const key = rows.boardGeneration ?? rowKey;
    const season = stateRef.current.season;
    if (key !== null) {
      // 旧サーバーはスナップショットに世代を付けないため、公開外交の世代でも照合する。
      const legacy = boardGenerationRef.current === null && season.map_generation == null && !rows.boardGeneration;
      const diplomacy = stateRef.current.diplomacy;
      if (legacy) {
        if (season.season_id !== diplomacy.season_id ||
          key !== `${diplomacy.season_id}:${diplomacy.map_generation}`) return;
      } else if (key !== boardGenerationRef.current || key !== `${season.season_id}:${season.map_generation}`) {
        return;
      }
    } else if (!rows.length || boardGenerationRef.current != null || season.map_generation != null ||
      (first.season_id != null && first.season_id !== season.season_id)) {
      // 世代情報がない旧形式の空配列では表示中の一覧を消さない。
      return;
    }
    pendingFactionsRef.current = null;
    setAcceptedFactions(key);
    setFailedFactions(null);
    detailsAppliedRef.current = true;
    listFactionsFailedRef.current = false;
    factionRetryCountRef.current = 0;
    clearFactionRetry();
    display.acceptDetails(rows);
    pendingSupportQuotas.delete(stateRef);
    setFactions(rows);
  }, [clearFactionRetry, display, setFactions, stateRef]);

  const noteFactionBoard = useCallback((generation: string | null | undefined) => {
    if (generation === undefined || (boardGenerationRef.current !== undefined &&
        generation !== boardGenerationRef.current)) {
      setAcceptedFactions(null);
      detailsAppliedRef.current = false;
      factionRetryCountRef.current = 0;
    }
    if (generation != null && boardGenerationRef.current != null && generation !== boardGenerationRef.current) {
      onlineCountFromWsRef.current = false;
      if (onlineCountWsGenRef) onlineCountWsGenRef.current++;
      setOnlineUserCount(null);
    }
    display.acceptBoard(generation);
    boardGenerationRef.current = generation;
    applyPendingFactions();
  }, [applyPendingFactions, display, onlineCountFromWsRef, onlineCountWsGenRef, setOnlineUserCount]);

  // シーズン取得が成功しても詳細一覧だけが失敗することがある。WS 由来の予約と集約する。
  const retryFactionDetails = useCallback(() => {
    setFailedFactions(currentBoardKey());
    listFactionsFailedRef.current = true;
    if (detailsAppliedRef.current !== false || unmountedRef.current || listFactionsTimerRef.current !== null ||
        factionRetryTimerRef.current !== undefined || factionRetryCountRef.current >= 4) return;
    const delay = 750 * 2 ** factionRetryCountRef.current++;
    factionRetryTimerRef.current = setTimeout(() => {
      factionRetryTimerRef.current = undefined;
      // 新しい要求は開始時にこの予約を解除する。失効済み要求の完了は待たない。
      if (detailsAppliedRef.current === false && !unmountedRef.current) refreshFactionsNowLocalRef.current();
    }, delay);
  }, [unmountedRef]);

  const executeRefreshMetadata = useCallback(
    async (forceMe = false) => {
      const gen = ++refreshGenRef.current;
      const sGen = ++seasonStatusGenRef.current;
      const seasonAtStart = stateRef.current.season;
      const shouldFetchMe = forceMe || !userInitializedRef.current || stateRef.current.user !== null;
      const uGen = shouldFetchMe ? ++userGenRef.current : userGenRef.current;
      clearFactionRetry();
      detailsAppliedRef.current ??= false;
      const fGen = ++listFactionsGenRef.current;
      const dGen = ++diplomacyGenRef.current;
      pendingDiplomacy.current = dGen;
      const seqAtStart = notifSeqRef.current;
      const diplomacyFetchStartMs = Date.now();
      const userFetchContext = captureUserFetchContext({
        userGen: uGen,
        refreshGen: gen,
        seqAtStart,
        diplomacySeqAtStart: seqAtStart,
        userFetchStartMs: diplomacyFetchStartMs,
        diplomacyFetchStartMs,
      });
      const startedSubscribedKey = wsSubscribedKeyRef?.current ?? null;
      if (lastRefreshStartedSubscribedKeyRef) {
        lastRefreshStartedSubscribedKeyRef.current = startedSubscribedKey;
      }
      lastRefreshAtRef.current = diplomacyFetchStartMs;
      // WS 先行到着時のユーザー通知欠落を防ぐため、公開メタデータ取得と並列で /api/me を開始する（未ログイン確定済み通常更新時は省略）
      const authAtStart = authGenRef.current;
      const mePromise = shouldFetchMe ? api.getMe() : null;
      mePromise?.catch(() => {});
      inFlightListFactionsCountRef.current += 1;
      let listFactionsTracked = true;
      const releaseListFactionsTracking = () => {
        if (!listFactionsTracked) return;
        listFactionsTracked = false;
        inFlightListFactionsCountRef.current = Math.max(0, inFlightListFactionsCountRef.current - 1);
      };
      try {
      const onlineGen = onlineCountWsGenRef?.current;
      display.refreshForMetadata();
      const seasonRequest = api.getSeasonStatus();
      const factionsResult = Promise.allSettled([
        api.listFactions().then((list) => {
          if (gen === refreshGenRef.current && fGen === listFactionsGenRef.current) {
            pendingFactionsRef.current = { gen: fGen, rows: list };
            applyPendingFactions();
          }
        }, error => {
          if (gen === refreshGenRef.current && fGen === listFactionsGenRef.current) {
            retryFactionDetails();
          }
          throw error;
        }).finally(releaseListFactionsTracking),
      ]);
      const diplomacyResult = Promise.allSettled([api.getDiplomacy()]);
      const [seasonRes] = await Promise.allSettled([seasonRequest]);
      if (gen !== refreshGenRef.current) return;

      let anyCriticalFailure = false;
      if (seasonRes.status === 'fulfilled') {
        const s = seasonRes.value;
        const currentSeason = stateRef.current.season;
        if (sGen === seasonStatusGenRef.current ||
          (s.season_id === currentSeason.season_id &&
            (currentSeason.map_generation == null || currentSeason.map_generation === s.map_generation))) {
          setConfirmedSettings({ season_id: s.season_id, map_generation: s.map_generation });
        }
        registrationPolicyReadyRef.current = true;
        setRegistrationPolicyStatus('ready');
        if (
          sGen === seasonStatusGenRef.current && !onlineCountFromWsRef.current && onlineGen === onlineCountWsGenRef?.current &&
          typeof s.online_user_count === 'number' &&
          Number.isFinite(s.online_user_count)
        ) {
          setOnlineUserCount(Math.max(0, Math.floor(s.online_user_count)));
        }
        if (sGen === seasonStatusGenRef.current) {
          const seasonChanged =
            knownSeasonIdRef.current !== null && knownSeasonIdRef.current !== s.season_id;
          if (seasonChanged) {
            clearSeasonNotificationsState();
            diplomacyLoadedRef.current = false;
            setDiplomacyLoaded(false);
          }
          seasonInitializedRef.current = true;
          stateRef.current = { ...stateRef.current, season: s };
          setSeason(s);
          if (userInitializedRef.current) {
            hydrateNotificationsIfReady(stateRef.current.user?.id ?? null, s.season_id);
            const curUser = stateRef.current.user;
            if (curUser) {
              const syncKey = notificationHistoryKey(curUser, s.season_id);
              if (notifServerSyncedKeyRef.current !== syncKey) {
                void fetchServerNotificationsRef.current();
              }
            }
          }
          syncPhaseAndNotify(s.phase, s.season_id);
          syncEndgameBoostAndNotify(
            s.endgame_boost_active,
            s.season_id,
            s.ap_config?.endgame_ap_multiplier
          );
        } else {
          // 同一シーズンで後着した設定を補完する。
          if (
            knownEndgameBoostRef.current === null &&
            typeof s.endgame_boost_active === 'boolean' &&
            (knownSeasonIdRef.current === null || knownSeasonIdRef.current === s.season_id)
          ) {
            knownEndgameBoostRef.current = s.endgame_boost_active;
            knownEndgameSeasonIdRef.current = s.season_id;
          }
          updateSeasonState((prev) => mergeSeasonAfterSync(seasonAtStart, prev, s));
        }
      } else {
        anyCriticalFailure = true;
        if (!registrationPolicyReadyRef.current) {
          setRegistrationPolicyStatus('error');
        }
      }

      applyPendingFactions();
      // シーズン確定後は、収支・本人・公開外交をそれぞれ到着順に反映する。
      const matchesBoard = (id?: number, map?: number) => {
        const live = stateRef.current.season;
        return gen === refreshGenRef.current && !unmountedRef.current &&
          (id == null || id === live.season_id) &&
          (map == null || live.map_generation == null || map === live.map_generation) &&
          (id == null || map == null || boardGenerationRef.current == null ||
            boardGenerationRef.current === `${id}:${map}`);
      };
      const meReady = (async () => {
        if (!mePromise) return stateRef.current.user;
        const [result] = await Promise.allSettled([mePromise]);
        if (authAtStart !== authGenRef.current || !matchesBoard()) return null;
        if (result.status === 'rejected') return applyUserSyncError(result.reason, userFetchContext);
        const me = result.value;
        if (!matchesBoard(me.batch_discount_debt_season_id, me.batch_discount_debt_map_generation)) {
          if (uGen === userGenRef.current) scheduleUserInitRetry(true);
          return null;
        }
        return applyUserSyncResponse(me, userFetchContext);
      })();
      const diplomacyReady = diplomacyResult.then(async ([result]) => {
        if (result.status === 'fulfilled') {
          const raw = result.value;
          const valid = () => matchesBoard(raw.season_id, raw.map_generation) && dGen === diplomacyGenRef.current;
          if (valid() && !stateRef.current.user) applyDiplomacyResponse(raw, dGen, seqAtStart, true);
          const me = await meReady;
          if (valid()) {
            const live = stateRef.current.user;
            const personal = me && live && live.id === me.id && live.logout_id === me.logout_id &&
              live.faction_id === me.faction_id && authAtStart === authGenRef.current &&
              uGen === userGenRef.current;
            if (personal || live) applyDiplomacyResponse(raw, dGen, seqAtStart, !personal);
            applyPendingFactions();
          }
        }
        if (result.status === 'rejected' && dGen === diplomacyGenRef.current) setFailedDiplomacy(currentBoardKey());
        if (pendingDiplomacy.current === dGen) pendingDiplomacy.current = -1;
        return result;
      });
      const [[factionsRes], diplomacyRes] = await Promise.all([factionsResult, diplomacyReady, meReady]);
      if (gen !== refreshGenRef.current) return;
      if (factionsRes.status === 'rejected') {
        if (fGen === listFactionsGenRef.current) setFailedFactions(currentBoardKey());
        anyCriticalFailure = true;
      }

      if (anyCriticalFailure && (!seasonInitializedRef.current || !registrationPolicyReadyRef.current)) {
        if (!seasonInitializedRef.current) {
          const errReason =
            seasonRes.status === 'rejected'
              ? seasonRes.reason
              : factionsRes.status === 'rejected'
                ? factionsRes.reason
                : null;
          const msg =
            errReason instanceof Error && errReason.message
              ? errReason.message
              : 'サーバー情報の取得に失敗しました';
          setMetadataError(msg);
        }
        scheduleMetadataRetry();
      } else if (seasonRes.status === 'fulfilled' && factionsRes.status === 'fulfilled') {
        clearMetadataRetry();
      }

      if (anyCriticalFailure || diplomacyRes.status !== 'fulfilled') {
        if (
          lastRefreshStartedSubscribedKeyRef &&
          lastRefreshStartedSubscribedKeyRef.current === startedSubscribedKey
        ) {
          lastRefreshStartedSubscribedKeyRef.current = null;
        }
      }
      } finally {
        if (pendingDiplomacy.current === dGen) pendingDiplomacy.current = -1;
        releaseListFactionsTracking();
      }
    },
    [
      applyUserSyncResponse, applyUserSyncError, authGenRef, scheduleUserInitRetry,
      captureUserFetchContext,
      apVersionRef,
      appliedDiplomacySeqRef,
      applyFetchedUserProfile,
      autoPaintVersionRef,
      browserNotifEnabledRef,
      clearMetadataRetry,
      clearSeasonNotificationsState,
      clearUserInitRetry,
      fetchServerNotificationsRef,
      flushPendingUserEvents,
      hydrateNotificationsIfReady,
      knownEndgameBoostRef,
      knownEndgameSeasonIdRef,
      knownSeasonIdRef,
      lastRefreshStartedSubscribedKeyRef,
      notifSeqRef,
      notifServerSyncedKeyRef,
      onlineCountFromWsRef,
      onlineCountWsGenRef,
      reconcileCeasefireNotifications,
      reconcileCessionNotifications,
      reconcileJoinRequestNotifications,
      resetPrivateStateOnAuthLoss,
      scheduleMetadataRetry,
      scheduleUserInitRetry,
      seasonInitializedRef,
      setDiplomacy,
      applyPendingFactions,
      clearFactionRetry,
      display,
      retryFactionDetails,
      setOnlineUserCount,
      setSeason,
      setUser,
      stateRef,
      syncEndgameBoostAndNotify,
      syncPhaseAndNotify,
      syncWebPushSubscriptionRef,
      updateSeasonState,
      userInitializedRef,
      webPushSyncedUserIdRef,
      wsSubscribedKeyRef,
    ]
  );
  executeRefreshMetadataRef.current = executeRefreshMetadata;

  // 連続イベント受信時の過剰リクエストを防ぐ 300ms スロットル（force=true で即時実行、通信中の要求は trailing で再取得）
  const refreshMetadata = useCallback(
    async (force = false): Promise<void> => {
      const runNow = (forceMe: boolean): Promise<void> => {
        const p = executeRefreshMetadata(forceMe).finally(() => {
          const trailing = decideTrailingRefreshAfterComplete({
            isLatestInFlight: inFlightRefreshRef.current === p,
            hasPending: Boolean(pendingRefreshRef.current),
            hasTimer: refreshTimerRef.current !== null,
            nowMs: Date.now(),
            lastRefreshAtMs: lastRefreshAtRef.current,
          });
          if (trailing.kind === 'ignore') return;
          inFlightRefreshRef.current = null;
          if (trailing.kind === 'idle') return;
          if (trailing.kind === 'run_now') {
            const nextPending = pendingRefreshRef.current;
            pendingRefreshRef.current = null;
            void runNow(false).finally(() => {
              nextPending?.resolve();
            });
            return;
          }
          refreshTimerRef.current = window.setTimeout(() => {
            refreshTimerRef.current = null;
            const nextPending = pendingRefreshRef.current;
            pendingRefreshRef.current = null;
            void runNow(false).finally(() => {
              nextPending?.resolve();
            });
          }, trailing.delayMs);
        });
        inFlightRefreshRef.current = p;
        return p;
      };

      const decision = decideMetadataRefresh({
        force,
        nowMs: Date.now(),
        lastRefreshAtMs: lastRefreshAtRef.current,
        hasInFlight: inFlightRefreshRef.current !== null,
        hasPending: pendingRefreshRef.current !== null,
        hasTimer: refreshTimerRef.current !== null,
      });

      if (decision.kind === 'run_now') {
        if (refreshTimerRef.current !== null) {
          window.clearTimeout(refreshTimerRef.current);
          refreshTimerRef.current = null;
        }
        const pending = pendingRefreshRef.current;
        pendingRefreshRef.current = null;
        try {
          await runNow(decision.forceMe);
        } finally {
          pending?.resolve();
        }
        return;
      }

      if (decision.kind === 'reuse_pending') {
        return pendingRefreshRef.current!.promise;
      }

      let resolveFn!: () => void;
      const promise = new Promise<void>((resolve) => {
        resolveFn = resolve;
      });
      pendingRefreshRef.current = { promise, resolve: resolveFn };

      if (decision.scheduleDelayMs !== null) {
        refreshTimerRef.current = window.setTimeout(() => {
          refreshTimerRef.current = null;
          const pending = pendingRefreshRef.current;
          pendingRefreshRef.current = null;
          void runNow(false).finally(() => {
            pending?.resolve();
          });
        }, decision.scheduleDelayMs);
      }

      return promise;
    },
    [executeRefreshMetadata]
  );

  const forceRefreshMetadata = useCallback(() => refreshMetadata(true), [refreshMetadata]);
  const refreshAlliance = useCallback(async (resolved?: { id: number; generation?: string | null }) => {
    const current = stateRef.current.diplomacy;
    if (resolved && resolved.generation && current.alliance_generation === resolved.generation) {
      // 確定済み申請は一覧の再取得やモーダルの開き直しを待たず除外する。
      const next = { ...current,
        alliance_requests: current.alliance_requests?.filter(r => r.id !== resolved.id) };
      stateRef.current = { ...stateRef.current, diplomacy: next };
      setDiplomacy(next);
    }
    const start = diplomacyGenRef.current;
    const viewer = stateRef.current.user;
    await forceRefreshMetadata();
    const latest = stateRef.current.diplomacy;
    if (acceptedDiplomacyGenRef.current <= start ||
        acceptedDiplomacyGenRef.current !== diplomacyGenRef.current ||
        latest.viewer_user_id !== viewer?.id || latest.viewer_faction_id !== viewer?.faction_id ||
        !latest.alliance_generation) {
      throw new Error('同盟情報の再取得に失敗しました');
    }
  }, [forceRefreshMetadata, stateRef, setDiplomacy]);
  forceRefreshMetadataRef.current = forceRefreshMetadata;

  // ティック同期・定期補充時の Thundering Herd を防ぐため 0〜2,000ms のジッター付きで 1 回に統合して再取得する
  const tickUserOnly = useRef(false);
  const scheduleJitteredMetadataRefresh = useCallback((userOnly = false) => {
    if (jitteredTickRefreshTimerRef.current !== null) {
      // 先行する再接続・外交変更等の全体同期を狭めない。
      if (!userOnly) tickUserOnly.current = false;
      return;
    }
    tickUserOnly.current = userOnly;
    const delay = Math.floor(Math.random() * 2000);
    jitteredTickRefreshTimerRef.current = window.setTimeout(() => {
      jitteredTickRefreshTimerRef.current = null;
      if (!tickUserOnly.current) void refreshMetadata();
      else if (stateRef.current.user) void refreshUserOnly();
    }, delay);
  }, [refreshMetadata, refreshUserOnly, stateRef]);

  const refreshFactionsNow = useCallback(() => {
    clearFactionRetry();
    if (listFactionsTimerRef.current !== null) {
      window.clearTimeout(listFactionsTimerRef.current);
      listFactionsTimerRef.current = null;
    }
    const gen = ++listFactionsGenRef.current;
    inFlightListFactionsCountRef.current += 1;
    return api
      .listFactions()
      .then((list) => {
        if (gen === listFactionsGenRef.current) {
          pendingFactionsRef.current = { gen, rows: list };
          applyPendingFactions();
        }
      })
      .catch(() => {
        if (gen !== listFactionsGenRef.current) return;
        retryFactionDetails();
      })
      .finally(() => {
        inFlightListFactionsCountRef.current = Math.max(0, inFlightListFactionsCountRef.current - 1);
      });
  }, [applyPendingFactions, clearFactionRetry, retryFactionDetails]);
  refreshFactionsNowLocalRef.current = refreshFactionsNow;

  // 中核枠などの独立した要求が合流した場合はタブを離れても実行する。
  const listSubscription = useRef<{ current: boolean } | undefined>(undefined);
  const scheduleListFactions = useCallback(
    (fast = false, subscription?: { current: boolean }) => {
      clearFactionRetry();
      if (listFactionsTimerRef.current !== null) {
        if (!subscription) listSubscription.current = undefined;
        if (!fast) return;
        window.clearTimeout(listFactionsTimerRef.current);
      } else {
        listSubscription.current = subscription;
      }
      const delay = fast ? 150 : 300 + Math.floor(Math.random() * 1700);
      listFactionsTimerRef.current = window.setTimeout(() => {
        listFactionsTimerRef.current = null;
        if (listSubscription.current?.current !== false ||
            (listFactionsFailedRef.current && detailsAppliedRef.current === false)) {
          refreshFactionsNow();
        }
      }, delay);
    },
    [clearFactionRetry, refreshFactionsNow]
  );

  // 短時間に連続したイベント（権限変更＋faction_updated 等）による /api/auth/me の二重発行を抑止する
  const scheduleUserRefresh = useCallback(() => {
    if (userRefreshTimerRef.current !== null) return;
    userRefreshTimerRef.current = window.setTimeout(() => {
      userRefreshTimerRef.current = null;
      void refreshUserOnly();
    }, 80);
  }, [refreshUserOnly]);

  // 当事者限定の停戦提案・却下はトースト即クリック時に空表示にならないよう即時再取得する
  const refreshDiplomacyNow = useCallback(async () => {
    if (diplomacyTimerRef.current !== null) {
      window.clearTimeout(diplomacyTimerRef.current);
      diplomacyTimerRef.current = null;
    }
    const gen = ++diplomacyGenRef.current;
    pendingDiplomacy.current = gen;
    const seqAtStart = notifSeqRef.current;
    try {
      const d = await api.getDiplomacy();
      applyDiplomacyResponse(d, gen, seqAtStart);
      if (gen === diplomacyGenRef.current) pointRequestRetries.current = 0;
    } catch (error) {
      if (gen === diplomacyGenRef.current) setFailedDiplomacy(currentBoardKey());
      if (error instanceof ApiError && error.status > 0 && error.status < 500 && ![408, 429].includes(error.status)) return;
      if (pointRequestRetries.current > 0 && gen === diplomacyGenRef.current &&
          !unmountedRef.current && diplomacyTimerRef.current === null) {
        const auth = authGenRef.current;
        const delay = 1000 * 2 ** (3 - pointRequestRetries.current);
        pointRequestRetries.current--;
        diplomacyTimerRef.current = window.setTimeout(() => {
          diplomacyTimerRef.current = null;
          if (!unmountedRef.current && auth === authGenRef.current && gen === diplomacyGenRef.current) {
            void refreshDiplomacyRef.current();
          }
        }, delay);
      }
    } finally {
      if (pendingDiplomacy.current === gen) pendingDiplomacy.current = -1;
    }
  }, [applyDiplomacyResponse, notifSeqRef]);
  refreshDiplomacyRef.current = refreshDiplomacyNow;

  // 短時間内の連続外交イベントによる /api/diplomacy の二重発行を抑止する
  const scheduleDiplomacyRefreshNow = useCallback(() => {
    diplomacyGenRef.current += 1;
    acceptedDiplomacyGenRef.current = -1;
    if (diplomacyTimerRef.current !== null) {
      window.clearTimeout(diplomacyTimerRef.current);
      diplomacyTimerRef.current = null;
    }
    if (diplomacyNowTimerRef.current !== null) return;
    diplomacyNowTimerRef.current = window.setTimeout(() => {
      diplomacyNowTimerRef.current = null;
      void refreshDiplomacyNow();
    }, 80);
  }, [refreshDiplomacyNow]);

  // 外交イベント集中時の Thundering Herd を防ぐため 0〜2,000ms のジッター付きで /api/diplomacy のみ再取得する
  const scheduleJitteredDiplomacyRefresh = useCallback((pointRequest = false) => {
    // 支払要求の操作先を確認する場合だけ、通常の外交取得に最大3回の再試行を付ける。
    if (pointRequest) pointRequestRetries.current = 3;
    if (diplomacyTimerRef.current !== null) return;
    diplomacyGenRef.current += 1;
    acceptedDiplomacyGenRef.current = -1;
    const delay = Math.floor(Math.random() * 2000);
    diplomacyTimerRef.current = window.setTimeout(() => {
      diplomacyTimerRef.current = null;
      void refreshDiplomacyNow();
    }, delay);
  }, [refreshDiplomacyNow]);

  // 世界情勢モーダル、外交・割譲タブを表示可能な勢力モーダル、または自動塗り設定モーダルを開いた直後に最新戦況を取得する
  const shouldFetchDiplomacyOnOpen =
    modal === 'diplomacy' ||
    modal === 'autopaint' ||
    (modal === 'faction' && canViewFactionDiplomacy);
  useEffect(() => {
    if (!shouldFetchDiplomacyOnOpen) return;
    void refreshDiplomacyNow();
  }, [shouldFetchDiplomacyOnOpen, refreshDiplomacyNow]);

  // 上記モーダル表示中かつ該当戦争が進行中のみ 15 秒間隔で戦況を自動同期する
  const shouldPollDiplomacy =
    (modal === 'diplomacy' && diplomacyWarsCount > 0) ||
    (modal === 'faction' && canPollFactionWar);
  useEffect(() => {
    if (!shouldPollDiplomacy) return;
    const id = window.setInterval(() => {
      if (!document.hidden) {
        void refreshDiplomacyNow();
      }
    }, 15_000);
    return () => window.clearInterval(id);
  }, [shouldPollDiplomacy, refreshDiplomacyNow]);

  const cleanupMetadataRetryTimer = useCallback(() => {
    display.cancel();
    clearFactionRetry();
    if (metadataRetryTimerRef.current !== null) {
      window.clearTimeout(metadataRetryTimerRef.current);
      metadataRetryTimerRef.current = null;
    }
  }, [clearFactionRetry, display]);

  return {
    confirmedSettings,
    metadataError,
    registrationPolicyStatus,
    diplomacyLoaded: diplomacyLoaded && diplomacyBoard === currentBoardKey(),
    acceptedFactions, failedDiplomacy, failedFactions,
    refreshMetadata,
    forceRefreshMetadata,
    cancelPendingMetadataRefresh,
    clearUserInitRetry,
    scheduleUserInitRetry,
    updateSeasonState,
    flushPendingUserEvents,
    resetPrivateStateOnAuthLoss,
    clearPrivateDiplomacy,
    syncFactionViewer,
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
    refreshDiplomacyNow,
    refreshAlliance,
    acceptedDiplomacyGenRef,
    boardGenerationRef,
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
    displayFactions,
    changeFactionDisplay: display.change,
    displayReady: display.ready,
    ensureMapMetadata(mode: number, missingRows = false) {
      if (missingRows) display.refresh();
      else display.ensure();
      if (mode !== 4 && mode !== 6) return;
      const d = stateRef.current.diplomacy;
      if (pendingDiplomacy.current !== diplomacyGenRef.current && diplomacyTimerRef.current === null &&
          (acceptedDiplomacyGenRef.current !== diplomacyGenRef.current ||
           boardGenerationRef.current !== `${d.season_id}:${d.map_generation}` ||
           !Array.isArray(mode === 4 ? d.alliances : d.protectorates))) void refreshDiplomacyNow();
    },
    pendingFactionsRef,
    listFactionsFailedRef,
    inFlightListFactionsCountRef,
    diplomacyGenRef,
    inFlightRefreshRef,
  };
}

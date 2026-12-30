import { useBrowserNotificationTest } from './notification/useBrowserNotificationTest';
import { Dispatch, StateUpdater, useCallback, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { api, ApiError } from '../../shared/api';
import {
  AUTH_LOGOUT_SYNC_KEY,
  BG_SOUND_DEDUP_KEY,
  applyNotificationsReadEvent,
  claimBrowserNotifSlotAsync,
  clearBrowserNotifDedupStorage,
  clearStoredNotifications,
  computeNotificationBadgeCount,
  computeNotifTag,
  computeReadSyncPlan,
  hasAnyVisibleTab,
  isWebPushSupported,
  mergeServerNotifications,
  NOTIF_MERGE_WINDOW_MS,
  notificationHistoryKey,
  reconcileCeasefireItems,
  reconcileCessionItems,
  reconcileJoinRequestItems,
  sameNotificationEvent,
  saveStoredLastFaction,
  saveStoredNotifications,
  setTabVisiblePresence,
  setTabVisiblePresenceAsync,
  trimNotificationsByCategory,
  VISIBLE_TAB_HEARTBEAT_MS,
} from '../../shared/notifications';
import {
  DiplomacyState,
  NotificationItem,
  SeasonPhase,
  SeasonStatus,
  UserProfile,
} from '../../shared/protocol';
import { isSoundMuted, playErrorSound, playNoticeSound } from '../../shared/sound';
import { isAdminPath } from '../appHelpers';
import {
  AddToastFn,
  BROWSER_NOTIF_PREF_KEY,
  PUSH_RECHECK_KEY,
  clearNotificationStorageState,
  ensureActiveServiceWorkerRegistration,
  loadBrowserNotifPreference,
  PhaseTransitionNotice,
  pruneSelfAcceptedCeasefireEntries,
  PushNotificationFn,
  PushNotificationOptions,
  RefBox,
  resolveEndgameBoostNotice,
  resolvePhaseTransitionNotice,
  restoreHydratedNotificationsState,
  runNotificationMutationWithResync,
  showLocalWorkerNotice,
  SELF_ACCEPT_CEASEFIRE_TTL_MS,
  SelfAcceptedCeasefireEntry,
  ToastKind,
} from './notification/notificationHelpers';
import { useSeasonNotices } from './notification/useSeasonNotices';
import { type BrowserNotifFeedback, pushCheckFresh, useExistingPushCheck, useWebPushController } from './notification/useWebPushController';

export {
  clearNotificationStorageState,
  ensureActiveServiceWorkerRegistration,
  pruneSelfAcceptedCeasefireEntries,
  resolveEndgameBoostNotice,
  resolvePhaseTransitionNotice,
  restoreHydratedNotificationsState,
  runNotificationMutationWithResync,
  SELF_ACCEPT_CEASEFIRE_TTL_MS,
};
export type {
  AddToastFn,
  PhaseTransitionNotice,
  PushNotificationFn,
  PushNotificationOptions,
  RefBox,
  SelfAcceptedCeasefireEntry,
  ToastKind,
};

export interface UseNotificationControllerParams {
  stateRef: RefBox<{
    user: UserProfile | null;
    season: SeasonStatus;
    diplomacy: DiplomacyState;
  }>;
  user: UserProfile | null;
  seasonId: number;
  seasonPhase: SeasonPhase;
  diplomacy: DiplomacyState;
  logoutBusyRef: RefBox<boolean>;
  pendingLogoutIdRef: RefBox<string | null>;
  setLogoutUnconfirmed: (value: boolean) => void;
  unmountedRef: RefBox<boolean>;
  seasonInitializedRef: RefBox<boolean>;
  appliedDiplomacySeqRef: RefBox<number>;
  appliedUserSeqRef?: RefBox<number>;
  onNeedActionableListRefreshRef?: RefBox<
    ((kinds: { joinRequest: boolean; diplomacy: boolean; pointRequest?: boolean }) => void) | null
  >;
  preReloadFactionIdRef: RefBox<number>;
  addToast: AddToastFn;
  pauseAllToastTimersForHidden: () => void;
  resumeAllToastTimersFromHidden: () => void;
  resetPrivateStateOnAuthLossRef: RefBox<() => void>;
  onBrowserNotifClickRef: RefBox<() => void>;
  closeNotificationsModalIfOpen: () => void;
  onClearPendingUserEvents: () => void;
}

export interface UseNotificationControllerReturn {
  notifications: NotificationItem[];
  setNotifications: Dispatch<StateUpdater<NotificationItem[]>>;
  onNotificationsRead: (event: { all?: unknown; ids?: unknown; up_to_id?: unknown }) => void;
  browserNotifEnabled: boolean;
  browserNotifEnabledRef: RefBox<boolean>;
  browserNotifPermission: NotificationPermission;
  browserNotifUnsupported: boolean;
  browserNotifFeedback: BrowserNotifFeedback | null;
  webPushSubscribed: boolean;
  webPushSyncedUserIdRef: RefBox<number | null>;
  incomingJoinRequestCount: number;
  ceasefireOfferCount: number;
  allianceActionCount: number;
  cessionOfferCount: number;
  notificationBadgeCount: number;
  isFrozenPhase: boolean;
  notifSeqRef: RefBox<number>;
  notifServerSyncedKeyRef: RefBox<string | null>;
  resolvedJoinReqSeqRef: RefBox<Map<string, number>>;
  joinPermRevokedSeqRef: RefBox<number>;
  notifHydratedRef: RefBox<boolean>;
  notifModalBusyRef: RefBox<boolean>;
  notificationsRef: RefBox<NotificationItem[]>;
  recentSelfAcceptedCeasefireRef: RefBox<SelfAcceptedCeasefireEntry[]>;
  knownPhaseRef: RefBox<SeasonPhase | null>;
  knownSeasonIdRef: RefBox<number | null>;
  knownEndgameBoostRef: RefBox<boolean | null>;
  knownEndgameSeasonIdRef: RefBox<number | null>;
  syncWebPushSubscriptionRef: RefBox<
    (createIfMissing: boolean, force?: boolean) => Promise<boolean>
  >;
  fetchServerNotificationsRef: RefBox<(opts?: { force?: boolean }) => Promise<void>>;
  pushNotificationRef: RefBox<PushNotificationFn>;
  closeActiveBrowserNotifs: (opts?: { includeTest?: boolean }) => void;
  clearNotifReconnectTimer: () => void;
  scheduleNotifReconnectFetch: (reason?: 'refresh') => void;
  clearNotifications: (event?: { up_to_id?: unknown }) => void;
  handleClearNotificationHistory: () => void;
  hydrateNotificationsIfReady: (userId: number | null, seasonId: number) => void;
  syncBrowserNotifPermission: () => void;
  markActionNotificationsRead: (
    actionKind: NonNullable<NotificationItem['actionKind']>,
    targetId?: number,
    proposalId?: number
  ) => void;
  markAllNotificationsRead: () => void;
  markNotificationsReadByIds: (ids: ReadonlySet<string>) => void;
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
  clearSelfAcceptCeasefireEntries: () => void;
  beginSelfAcceptCeasefire: (fromFactionId: number) => number | null;
  cancelSelfAcceptCeasefire: (token: number | null) => void;
  confirmSelfAcceptCeasefire: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  pushNotification: PushNotificationFn;
  handleCeasefireResponded: (fromFactionId: number, accept: boolean, proposalId: number) => void;
  handleJoinRequestResolved: (applicantUserId: number, requestId: number) => void;
  syncWebPushSubscription: (createIfMissing: boolean, force?: boolean) => Promise<boolean>;
  preparePushLogout: (logoutId: string, retry: boolean) => Promise<string[]>;
  toggleBrowserNotif: () => Promise<void>;
  syncPhaseAndNotify: (nextPhase: SeasonPhase, nextSeasonId: number) => void;
  syncEndgameBoostAndNotify: (
    nextBoost: boolean | undefined,
    nextSeasonId: number,
    nextMultiplier?: number
  ) => void;
  clearSeasonNotificationsState: () => void;
  fetchServerNotifications: (opts?: { force?: boolean }) => Promise<void>;
  resetNotifOnAuthLossStart: () => void;
  resetNotifOnLoggedOut: () => void;
  restoreBrowserNotifOnAuth: () => void;
  resetNotifOnAuthSuccess: () => void;
  resetNotifOnMapRegenerated: () => void;
}

const GUEST_NOTIF_OFF_KEY = 'seiryokuzu_guest_notif_off';

interface BrowserDelivery {
  id: string;
  allowRead: boolean;
  close?: () => void;
}

function isAllianceRequestNotice(n: { kind: string; title: string }) {
  return n.kind === 'faction' && n.title.startsWith('同盟加盟申請');
}

/**
 * 通知履歴・ブラウザ通知・Web Push・要対応通知バッジを一元管理するフック
 */
export function useNotificationController({
  logoutBusyRef,
  pendingLogoutIdRef,
  setLogoutUnconfirmed,
  stateRef,
  user,
  seasonId,
  seasonPhase,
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
  onClearPendingUserEvents,
}: UseNotificationControllerParams): UseNotificationControllerReturn {
  const guestNotifOffRef = useRef<boolean | null>(null);
  const setGuestNotifOff = useCallback((off: boolean | null) => {
    guestNotifOffRef.current = off;
    try {
      if (off === null) sessionStorage.removeItem(GUEST_NOTIF_OFF_KEY);
      else sessionStorage.setItem(GUEST_NOTIF_OFF_KEY, off ? '1' : '0');
    } catch {
      // ストレージが使えない場合も、このタブのメモリ内では維持する。
    }
  }, []);
  const [browserNotifEnabled, setBrowserNotifEnabled] = useState<boolean>(() => {
    try {
      const stored = !user ? sessionStorage.getItem(GUEST_NOTIF_OFF_KEY) : null;
      guestNotifOffRef.current = stored === null ? null : stored === '1';
    } catch {
      // 保存されたタブ内設定がなければ共有設定に従う。
    }
    return guestNotifOffRef.current === null ? loadBrowserNotifPreference(false).enabled : !guestNotifOffRef.current;
  });
  const browserNotifEnabledRef = useRef<boolean>(browserNotifEnabled);
  browserNotifEnabledRef.current = browserNotifEnabled;

  const [browserNotifPermission, setBrowserNotifPermission] = useState<NotificationPermission>(() =>
    typeof window !== 'undefined' && 'Notification' in window && typeof Notification === 'function'
      ? Notification.permission
      : 'denied'
  );
  const [browserNotifFeedback, setBrowserNotifFeedback] = useState<BrowserNotifFeedback | null>(null);
  const [browserNotifUnsupported, setBrowserNotifUnsupported] = useState<boolean>(false);
  const browserNotifUnsupportedRef = useRef<boolean>(false);

  const [webPushSubscribed, setWebPushSubscribed] = useState<boolean>(false);
  const webPushSubscribedRef = useRef<boolean>(false);
  const webPushSyncedUserIdRef = useRef<number | null>(null);
  const webPushLastAttemptAtRef = useRef<number>(0);
  const webPushExpiresAtRef = useRef<number | null>(null);
  const webPushOffVersionRef = useRef<number | null>(null);

  const nextNotifIdRef = useRef(0);
  const notifSeqRef = useRef(0);
  const notifSeqMapRef = useRef<Map<string, number>>(new Map());
  // 解決済み参加申請の通知シーケンスを記録し、遅延 getMe() による幽霊通知を防ぐ
  const resolvedJoinReqSeqRef = useRef<Map<string, number>>(new Map());
  const joinPermRevokedSeqRef = useRef(0);
  const nextSelfAcceptTokenRef = useRef(0);

  const browserNotifBusyRef = useRef(false);
  // OFF の保存が拒否されたセッションでは、復帰時に古い共有設定を採用しない。
  const unsavedOffSessionRef = useRef<string | null>(null);
  const cancelBrowserNotifTestRef = useRef<(() => void) | null>(null);
  const reconcilePushRef = useRef<() => Promise<void>>(async () => {});
  const syncWebPushSubscriptionRef = useRef<
    (createIfMissing: boolean, force?: boolean) => Promise<boolean>
  >(async () => false);
  const notifHydratedRef = useRef(false);

  const browserDeliveriesRef = useRef(new Set<BrowserDelivery>());
  const activeTestBrowserNotifRef = useRef<Notification | null>(null);
  const visCloseBrowserNotifsTimerRef = useRef<number | null>(null);
  const tabIdRef = useRef<string>(
    `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
  );

  const recentSelfAcceptedCeasefireRef = useRef<SelfAcceptedCeasefireEntry[]>([]);
  const prevUserFactionIdRef = useRef(user?.faction_id ?? 0);

  const notifModalBusyRef = useRef(false);
  const [history, setHistory] = useState<NotificationItem[]>([]);
  const historyOwner = useRef<string | null>(null);
  const historyOnlyIds = useRef(new Set<string>());
  const ownerKey = user?.logout_id ? notificationHistoryKey(user, seasonId) : null;
  const notifications = (ownerKey && historyOwner.current === ownerKey) || !history.some(isAllianceRequestNotice) ? history
    : history.filter(n => !isAllianceRequestNotice(n));
  const notificationsRef = useRef<NotificationItem[]>(notifications);
  notificationsRef.current = notifications;
  // 再描画前に届く WS や履歴応答にも、直前の既読・削除を反映した一覧を渡す。
  const setNotifications = useCallback<Dispatch<StateUpdater<NotificationItem[]>>>((update) => {
    const next = typeof update === 'function' ? update(notificationsRef.current) : update;
    notificationsRef.current = next;
    // 対象が消えたら表示待ちと表示中の両方を取り消す。設定確認用の通知は別管理。
    for (const delivery of browserDeliveriesRef.current) {
      if (next.some(n => n.id === delivery.id && (delivery.allowRead || !n.read))) continue;
      browserDeliveriesRef.current.delete(delivery);
      delivery.close?.();
    }
    setHistory(next);
  }, []);

  const notifFetchGenRef = useRef(0);
  const historyRetry = useRef<{ timer: number; key: string; attempt: number; map?: number } | null>(null);
  const cancelHistoryRetry = useCallback(() => {
    if (historyRetry.current) window.clearTimeout(historyRetry.current.timer);
    historyRetry.current = null;
  }, []);
  const pendingWrites = useRef(new Set<Promise<unknown>>());
  const notifServerSyncedKeyRef = useRef<string | null>(null);
  const notifFetchInFlightKeyRef = useRef<string | null>(null);
  const notifLastFetchAtRef = useRef(0);
  const notifReconnectTimerRef = useRef<{ timer: number; unlinkedOnly: boolean } | null>(null);
  const lastResyncSeqRef = useRef(0);
  const lastLookupSeqRef = useRef(0);
  const fetchServerNotificationsRef = useRef<(opts?: { force?: boolean }) => Promise<void>>(
    async () => {}
  );

  const closeActiveBrowserNotifs = useCallback((opts?: { includeTest?: boolean }) => {
    if (visCloseBrowserNotifsTimerRef.current !== null) {
      window.clearTimeout(visCloseBrowserNotifsTimerRef.current);
      visCloseBrowserNotifsTimerRef.current = null;
    }
    if (opts?.includeTest !== false) {
      cancelBrowserNotifTestRef.current?.();
      const testNotif = activeTestBrowserNotifRef.current;
      if (testNotif) {
        testNotif.onshow = null;
        testNotif.onclick = null;
        testNotif.onclose = null;
        testNotif.onerror = null;
        try {
          testNotif.close();
        } catch {
          // ignore
        }
        activeTestBrowserNotifRef.current = null;
      }
    }
    for (const delivery of browserDeliveriesRef.current) delivery.close?.();
    browserDeliveriesRef.current.clear();
  }, []);

  const clearNotifReconnectTimer = useCallback(() => {
    cancelHistoryRetry();
    if (notifReconnectTimerRef.current !== null) {
      window.clearTimeout(notifReconnectTimerRef.current.timer);
      notifReconnectTimerRef.current = null;
    }
  }, []);

  const refreshAfterFetch = useRef<number | null>(null);
  const fetchingMap = useRef<number | undefined>(undefined);
  const scheduleNotifReconnectFetch = useCallback((reason: 'reconnect' | 'refresh' | 'link' = 'reconnect') => {
    // 切断中に別タブが削除した通知は、再接続より前の受信分だけ履歴に従う。
    if (reason === 'reconnect') {
      lastResyncSeqRef.current = notifSeqRef.current;
      historyOnlyIds.current.clear();
    }
    const unlinkedOnly = reason === 'link';
    if (!unlinkedOnly) {
      notifServerSyncedKeyRef.current = null;
      const { user, season } = stateRef.current;
      if (reason === 'refresh' && user && historyRetry.current?.map === season.map_generation &&
          historyRetry.current?.key === notificationHistoryKey(user, season.season_id)) return;
      if (reason === 'refresh' && user && fetchingMap.current === season.map_generation &&
          notifFetchInFlightKeyRef.current === notificationHistoryKey(user, season.season_id)) {
        // 本文なしの追加通知は進行中の一覧を採用した後にまとめて取得する。
        refreshAfterFetch.current = notifFetchGenRef.current;
        return;
      }
      cancelHistoryRetry();
    }
    if (!unlinkedOnly && notifFetchInFlightKeyRef.current !== null) {
      notifFetchGenRef.current++;
      notifFetchInFlightKeyRef.current = null;
    }
    if (notifReconnectTimerRef.current !== null) {
      if (!unlinkedOnly) notifReconnectTimerRef.current.unlinkedOnly = false;
      return;
    }
    const jitterMs = 300 + Math.floor(Math.random() * 1200);
    const timer = window.setTimeout(() => {
      const pending = notifReconnectTimerRef.current;
      notifReconnectTimerRef.current = null;
      // 先行する取得で照合済み、または削除済みなら、ID 照合だけの再取得は省く。
      if (pending?.unlinkedOnly && !notificationsRef.current.some(n =>
        !n.localOnly && n.serverId === undefined
      )) return;
      if (!unmountedRef.current && stateRef.current.user !== null) {
        const { user, season } = stateRef.current;
        if (fetchingMap.current === season.map_generation &&
            notifFetchInFlightKeyRef.current === notificationHistoryKey(user, season.season_id)) {
          refreshAfterFetch.current = notifFetchGenRef.current;
        } else {
          void fetchServerNotificationsRef.current({ force: true });
        }
      }
    }, jitterMs);
    notifReconnectTimerRef.current = { timer, unlinkedOnly };
  }, [stateRef, unmountedRef]);

  const clearNotifications = useCallback(() => {
    historyOnlyIds.current.clear();
    clearNotificationStorageState({
      notifSeqMapRef,
      setNotifications,
      preReloadFactionIdRef,
    });
  }, [preReloadFactionIdRef]);

  // 更新前の一覧を破棄し、取得途中だった場合だけ取り直す。
  const interruptNotificationFetch = useCallback(() => {
    if (notifFetchInFlightKeyRef.current === null) return;
    notifFetchGenRef.current++;
    notifFetchInFlightKeyRef.current = null;
    scheduleNotifReconnectFetch('refresh');
  }, [scheduleNotifReconnectFetch]);

  const onNotificationsRead = useCallback((event: { all?: unknown; ids?: unknown; up_to_id?: unknown }) => {
    interruptNotificationFetch();
    const result = applyNotificationsReadEvent(notificationsRef.current, event);
    if (result.changed) {
      setNotifications(result.next);
    }
    if (result.needsRefetch) {
      scheduleNotifReconnectFetch('refresh');
    }
  }, [interruptNotificationFetch, scheduleNotifReconnectFetch]);

  const onNotificationsCleared = useCallback((event?: { up_to_id?: unknown; clearLocalIds?: ReadonlySet<string> }) => {
    interruptNotificationFetch();
    const rawUpTo = event?.up_to_id;
    const clearLocalIds = event?.clearLocalIds;
    const upToId =
      typeof rawUpTo === 'number' && Number.isInteger(rawUpTo) && rawUpTo >= 0
        ? rawUpTo
        : null;
    if (upToId === null) {
      historyOnlyIds.current.clear();
    }
    let needsRefetch = false;
    const kept: NotificationItem[] = [];
    for (const item of notificationsRef.current) {
      if (item.localOnly === true) {
        if (clearLocalIds?.has(item.id)) {
          notifSeqMapRef.current.delete(item.id);
          historyOnlyIds.current.delete(item.id);
        } else {
          kept.push(item);
        }
        continue;
      }
      if (upToId !== null) {
        if (typeof item.serverId === 'number' && item.serverId > 0) {
          if (item.serverId > upToId) {
            kept.push(item);
          } else {
            notifSeqMapRef.current.delete(item.id);
            historyOnlyIds.current.delete(item.id);
          }
        } else {
          // 共通IDを持たない通知は削除対象か判断できないため残して履歴照合する
          kept.push(item);
          needsRefetch = true;
        }
      } else {
        notifSeqMapRef.current.delete(item.id);
      }
    }
    if (kept.length === 0) {
      clearStoredNotifications();
      setNotifications([]);
    } else {
      setNotifications(kept);
    }
    if (needsRefetch) {
      scheduleNotifReconnectFetch('refresh');
    }
  }, [interruptNotificationFetch, scheduleNotifReconnectFetch]);

  const trackWrite = useCallback(async <T,>(write: Promise<T>): Promise<T> => {
    const writes = pendingWrites.current;
    writes.add(write);
    try {
      return await write;
    } finally {
      writes.delete(write);
    }
  }, []);

  // Cookie が別タブで変わった場合、古い操作は再送せず WS も含めて本人情報を取り直す。
  const resyncSession = useCallback((err: unknown, id: string) => {
    if (!(err instanceof ApiError) || (err.status !== 409 && err.status !== 401)) return false;
    if (!unmountedRef.current && stateRef.current.user?.logout_id === id) window.location.reload();
    return true;
  }, [stateRef, unmountedRef]);

  const writeHistory = useCallback(<T,>(
    id: string, request: (id: string) => Promise<T>, apply?: (result: T) => void
  ) => {
    const writes = pendingWrites.current;
    const season = stateRef.current.season.season_id;
    const current = () => !unmountedRef.current && writes === pendingWrites.current &&
      stateRef.current.user?.logout_id === id && stateRef.current.season.season_id === season;
    void runNotificationMutationWithResync({
      request: async () => {
        try {
          const result = await trackWrite(request(id));
          if (current()) apply?.(result);
        } catch (err) {
          if (current() && !resyncSession(err, id)) throw err;
        }
      },
      unmountedRef,
      addToast,
      resync: () => fetchServerNotificationsRef.current({ force: true }),
    });
  }, [trackWrite, unmountedRef, addToast, stateRef, resyncSession]);

  const mutateNotifications = useCallback(<T,>(
    request: (id: string) => Promise<T>, apply: (result?: T) => void
  ) => {
    const id = user?.logout_id;
    if (!user && !stateRef.current.user) return apply();
    if (!id || stateRef.current.user?.logout_id !== id) return;
    interruptNotificationFetch();
    writeHistory(id, request, apply);
  }, [interruptNotificationFetch, writeHistory, user, stateRef]);

  const handleClearNotificationHistory = useCallback(() => {
    const before = notificationsRef.current;
    const localIdsAtStart = new Set(
      before.filter((item) => item.localOnly === true).map((item) => item.id)
    );
    mutateNotifications(api.clearNotifications, (res) => {
      const rawUpTo = res?.up_to_id;
      const hasBoundary =
        typeof rawUpTo === 'number' && Number.isInteger(rawUpTo) && rawUpTo >= 0;
      if (hasBoundary) {
        onNotificationsCleared({ up_to_id: rawUpTo, clearLocalIds: localIdsAtStart });
        return;
      }
      // WS で削除済みなら、その後に届いた通知を遅い HTTP 応答で消さない。
      if (before === notificationsRef.current) return clearNotifications();
      const ids = new Set(before.map(item => item.id));
      for (const id of ids) notifSeqMapRef.current.delete(id);
      setNotifications(prev => prev.filter(item => !ids.has(item.id)));
    });
  }, [clearNotifications, mutateNotifications, onNotificationsCleared]);

  const hydrateNotificationsIfReady = useCallback(
    (userId: number | null, nextSeasonId: number) => {
      const current = stateRef.current.user;
      if ((current?.id ?? null) !== userId) return;
      restoreHydratedNotificationsState({
        notifHydratedRef,
        preReloadFactionIdRef,
        notifSeqMapRef,
        setNotifications,
        userId,
        logoutId: current?.logout_id,
        seasonId: nextSeasonId,
      });
    },
    [preReloadFactionIdRef, stateRef]
  );

  useEffect(() => {
    if (!notifHydratedRef.current || !seasonInitializedRef.current) return;
    if ((user && !user.logout_id) || user?.logout_id !== stateRef.current.user?.logout_id) return;
    saveStoredNotifications({
      userId: user?.id ?? null,
      seasonId,
      // 所属に依存する本文は認証済み履歴だけから復元する。
      items: notifications.filter(n => !isAllianceRequestNotice(n)),
    }, user?.logout_id);
    saveStoredLastFaction(user?.id ?? null, seasonId, user?.faction_id ?? 0, user?.logout_id);
  }, [notifications, seasonId, seasonInitializedRef, stateRef, user?.id, user?.faction_id, user?.logout_id]);

  const resetWebPush = useCallback(() => {
    webPushSubscribedRef.current = false;
    webPushSyncedUserIdRef.current = null;
    webPushLastAttemptAtRef.current = 0;
    webPushExpiresAtRef.current = null;
    webPushOffVersionRef.current = null;
    setWebPushSubscribed(false);
  }, []);

  /** ブラウザ側で通知権限が取り消された場合、ローカル設定の ON 残留を同期解除する */
  const syncBrowserNotifPermission = useCallback(() => {
    const perm: NotificationPermission =
      typeof window !== 'undefined' &&
      'Notification' in window &&
      typeof Notification === 'function'
        ? Notification.permission
        : 'denied';
    setBrowserNotifPermission(perm);
    const granted = perm === 'granted';
    if (!granted && browserNotifEnabledRef.current) {
      browserNotifEnabledRef.current = false;
      setBrowserNotifEnabled(false);
      if (!stateRef.current.user) setGuestNotifOff(true);
      resetWebPush();
      closeActiveBrowserNotifs();
    }
  }, [closeActiveBrowserNotifs, resetWebPush, setGuestNotifOff, stateRef]);

  useEffect(() => {
    syncBrowserNotifPermission();
    const syncPresence = () => {
      const visible = typeof document !== 'undefined' ? !document.hidden : true;
      setTabVisiblePresenceAsync(tabIdRef.current, visible);
    };
    syncPresence();
    const presenceHeartbeatId = window.setInterval(() => {
      if (typeof document !== 'undefined' && !document.hidden) {
        setTabVisiblePresenceAsync(tabIdRef.current, true);
      }
    }, VISIBLE_TAB_HEARTBEAT_MS);
    let alive = true;
    let permStatus: PermissionStatus | null = null;
    if (
      typeof navigator !== 'undefined' &&
      navigator.permissions &&
      typeof navigator.permissions.query === 'function'
    ) {
      void navigator.permissions
        .query({ name: 'notifications' as PermissionName })
        .then((status) => {
          if (!alive) return;
          permStatus = status;
          status.onchange = () => {
            if (alive && !unmountedRef.current) {
              syncBrowserNotifPermission();
            }
          };
        })
        .catch(() => {});
    }
    const syncSharedPreference = (fallback: boolean) => {
      // 遅れて届いた OFF の時点で既に ON に戻っていても、解除前の購読は無効。
      const pref = loadBrowserNotifPreference(fallback);
      const enabled = unsavedOffSessionRef.current !== stateRef.current.user?.logout_id &&
        (guestNotifOffRef.current === null ? pref.enabled : !guestNotifOffRef.current);
      const turnedOff = browserNotifEnabledRef.current && !enabled;
      browserNotifEnabledRef.current = enabled;
      setBrowserNotifEnabled(enabled);
      if (!enabled || webPushOffVersionRef.current !== pref.offVersion) {
        resetWebPush();
      }
      if (turnedOff) closeActiveBrowserNotifs();
      syncBrowserNotifPermission();
      if (browserNotifEnabledRef.current && stateRef.current.user) {
        void syncWebPushSubscriptionRef.current(true);
      }
    };
    const onVis = () => {
      syncPresence();
      if (document.hidden) {
        pauseAllToastTimersForHidden();
        if (visCloseBrowserNotifsTimerRef.current !== null) {
          window.clearTimeout(visCloseBrowserNotifsTimerRef.current);
          visCloseBrowserNotifsTimerRef.current = null;
        }
        return;
      }
      resumeAllToastTimersFromHidden();
      // ゲストがこのタブだけで OFF にした設定は認証まで維持する。
      if (stateRef.current.user) syncSharedPreference(browserNotifEnabledRef.current);
      else syncBrowserNotifPermission();
      // 通知クリック時は OS/ブラウザにより visibilitychange が onclick より先に発火することがあるため遅延クローズする
      if (visCloseBrowserNotifsTimerRef.current !== null) {
        window.clearTimeout(visCloseBrowserNotifsTimerRef.current);
      }
      visCloseBrowserNotifsTimerRef.current = window.setTimeout(() => {
        visCloseBrowserNotifsTimerRef.current = null;
        if (!unmountedRef.current && !document.hidden) {
          closeActiveBrowserNotifs({ includeTest: false });
        }
      }, 300);
    };
    const onPageClose = () => {
      // pagehide / beforeunload はタブ終了前に確実に書き切る必要があるため同期版を使用する
      setTabVisiblePresence(tabIdRef.current, false);
      closeActiveBrowserNotifs();
    };
    const onStorage = (ev: StorageEvent) => {
      if (ev.key === PUSH_RECHECK_KEY) {
        void reconcilePushRef.current();
        return;
      }
      if (ev.key === AUTH_LOGOUT_SYNC_KEY && ev.newValue) {
        const [, logoutId] = ev.newValue.split('|');
        if (!logoutId) return;
        if (pendingLogoutIdRef.current === logoutId) {
          pendingLogoutIdRef.current = null;
          setLogoutUnconfirmed(false);
        }
        if (stateRef.current.user?.logout_id !== logoutId) return;
        resetPrivateStateOnAuthLossRef.current();
        return;
      }
      // 旧形式の更新番号だけのイベントでは、残っている ON で再購読しない。
      if (ev.key === BROWSER_NOTIF_PREF_KEY || ev.key === null) {
        syncSharedPreference(ev.key === BROWSER_NOTIF_PREF_KEY && ev.newValue === '1');
      }
    };
    document.addEventListener('visibilitychange', onVis);
    window.addEventListener('pagehide', onPageClose);
    window.addEventListener('beforeunload', onPageClose);
    window.addEventListener('storage', onStorage);
    return () => {
      alive = false;
      window.clearInterval(presenceHeartbeatId);
      // unmount cleanup も即座に状態を確定させるため同期版を使用する
      setTabVisiblePresence(tabIdRef.current, false);
      if (permStatus) {
        permStatus.onchange = null;
      }
      if (visCloseBrowserNotifsTimerRef.current !== null) {
        window.clearTimeout(visCloseBrowserNotifsTimerRef.current);
        visCloseBrowserNotifsTimerRef.current = null;
      }
      document.removeEventListener('visibilitychange', onVis);
      window.removeEventListener('pagehide', onPageClose);
      window.removeEventListener('beforeunload', onPageClose);
      window.removeEventListener('storage', onStorage);
    };
  }, [
    closeActiveBrowserNotifs,
    pauseAllToastTimersForHidden,
    resetPrivateStateOnAuthLossRef,
    setLogoutUnconfirmed,
    pendingLogoutIdRef,
    stateRef,
    resumeAllToastTimersFromHidden,
    syncBrowserNotifPermission,
    resetWebPush,
    unmountedRef,
  ]);

  useEffect(() => {
    const onSwMessage = (ev: MessageEvent) => {
      if (unmountedRef.current || (window.location?.pathname && isAdminPath())) return;
      if (ev.data?.type === 'check_notification_client') {
        ev.ports?.[0]?.postMessage('game');
      } else if (ev.data?.type === 'open_notifications') {
        onBrowserNotifClickRef.current();
      } else if (ev.data?.type === 'push_subscription_changed') {
        syncBrowserNotifPermission();
        if (browserNotifEnabledRef.current && stateRef.current.user?.logout_id) {
          webPushLastAttemptAtRef.current = 0;
          void syncWebPushSubscriptionRef.current(true, true);
        }
      }
    };
    const sw = typeof navigator !== 'undefined' ? navigator.serviceWorker : undefined;
    sw?.addEventListener('message', onSwMessage);
    // 新規タブでは SW からのメッセージに頼らず、起動時に一度だけ通知一覧を開く。
    if (window.location?.pathname === '/' && window.location.search) {
      const url = new URL(window.location.href);
      if (url.searchParams.get('tab') === 'notifications') {
        url.searchParams.delete('tab');
        try {
          window.history.replaceState(window.history.state, '', url.pathname + url.search + url.hash);
        } catch {
          // 履歴を書き換えられない場合も通知一覧は表示する。
        }
        onBrowserNotifClickRef.current();
      }
    }
    return () => {
      sw?.removeEventListener('message', onSwMessage);
    };
  }, [onBrowserNotifClickRef, stateRef, syncBrowserNotifPermission, unmountedRef]);

  const markActionNotificationsRead = useCallback(
    (actionKind: NonNullable<NotificationItem['actionKind']>, targetId?: number, proposalId?: number) => {
      setNotifications((prev) => {
        let changed = false;
        const next = prev.map((n) => {
          if (
            !n.read &&
            n.actionKind === actionKind &&
            (proposalId === undefined || n.ceasefireProposalId === proposalId) &&
            (targetId === undefined || n.actionTargetId === undefined || n.actionTargetId === targetId)
          ) {
            changed = true;
            return { ...n, read: true };
          }
          return n;
        });
        return changed ? next : prev;
      });
    },
    []
  );

  /** リクエスト開始時点以前に生成された未読参加申請通知のうち、権限喪失またはサーバー上でもう存在しないものを既読化する */
  const reconcileJoinRequestNotifications = useCallback((me: UserProfile, seqAtStart: number) => {
    setNotifications((prev) =>
      reconcileJoinRequestItems(prev, notifSeqMapRef.current, me, seqAtStart)
    );
  }, []);

  /** リクエスト開始時点以前に生成された未読停戦提案通知のうち、無所属化・停戦権限喪失・またはサーバー上でもう存在しないものを既読化する */
  const reconcileCeasefireNotifications = useCallback(
    (
      d: DiplomacyState,
      myFactionId: number,
      canCeasefire: boolean,
      diplomacySeqAtStart: number,
      permSeqAtStart: number = diplomacySeqAtStart
    ) => {
      setNotifications((prev) =>
        reconcileCeasefireItems(
          prev,
          notifSeqMapRef.current,
          d,
          myFactionId,
          canCeasefire,
          diplomacySeqAtStart,
          permSeqAtStart
        )
      );
    },
    []
  );

  /** 未読割譲提案通知のうち、権限喪失または解決済みのものを自動既読化する */
  const reconcileCessionNotifications = useCallback(
    (
      d: DiplomacyState,
      myFactionId: number,
      canManageCession: boolean,
      diplomacySeqAtStart: number,
      permSeqAtStart: number = diplomacySeqAtStart
    ) => {
      setNotifications((prev) =>
        reconcileCessionItems(
          prev,
          notifSeqMapRef.current,
          d,
          myFactionId,
          canManageCession,
          diplomacySeqAtStart,
          permSeqAtStart
        )
      );
    },
    []
  );

  const clearSelfAcceptCeasefireEntries = useCallback(() => {
    for (const item of recentSelfAcceptedCeasefireRef.current) {
      if (item.fallbackTimerId !== undefined) {
        window.clearTimeout(item.fallbackTimerId);
      }
    }
    recentSelfAcceptedCeasefireRef.current = [];
  }, []);

  const beginSelfAcceptCeasefire = useCallback(
    (fromFactionId: number): number | null => {
      const myFid = stateRef.current.user?.faction_id ?? 0;
      if (myFid <= 0) return null;
      const token = ++nextSelfAcceptTokenRef.current;
      const { kept, expired } = pruneSelfAcceptedCeasefireEntries(
        recentSelfAcceptedCeasefireRef.current,
        Date.now()
      );
      for (const item of expired) {
        if (item.fallbackTimerId !== undefined) {
          window.clearTimeout(item.fallbackTimerId);
        }
      }
      kept.push({ token, fromFactionId, toFactionId: myFid, at: Date.now() });
      recentSelfAcceptedCeasefireRef.current = kept;
      return token;
    },
    [stateRef]
  );

  const cancelSelfAcceptCeasefire = useCallback((token: number | null) => {
    if (token === null) return;
    recentSelfAcceptedCeasefireRef.current = recentSelfAcceptedCeasefireRef.current.filter(
      (item) => {
        if (item.token === token) {
          if (item.fallbackTimerId !== undefined) {
            window.clearTimeout(item.fallbackTimerId);
          }
          return false;
        }
        return true;
      }
    );
  }, []);

  const checkExistingPush = useExistingPushCheck();
  const pushNotificationRef = useRef<PushNotificationFn>(() => null);

  const pushNotification = useCallback<PushNotificationFn>(
    (
      kind,
      title,
      message,
      toastKind = 'info',
      opts
    ): string | null => {
      if (unmountedRef.current) return null;
      const seq = opts?.seqOverride ?? ++notifSeqRef.current;
      const validServerId =
        typeof opts?.serverId === 'number' &&
        Number.isInteger(opts.serverId) &&
        opts.serverId > 0
          ? opts.serverId
          : undefined;
      if (title === '講和会議' && validServerId !== undefined) {
        const previous = notificationsRef.current.find(n => n.serverId === validServerId);
        if (previous) return previous.id;
      }
      const item: NotificationItem = {
        id:
          validServerId !== undefined
            ? `srv:${validServerId}`
            : `${Date.now()}-${++nextNotifIdRef.current}`,
        ...(validServerId !== undefined ? { serverId: validServerId } : {}),
        ...(opts?.localOnly === true ? { localOnly: true } : {}),
        kind,
        title,
        message,
        createdAt: new Date().toISOString(),
        read: opts?.read ?? false,
        ...(opts?.actionKind ? { actionKind: opts.actionKind } : {}),
        ...(opts?.ceasefireProposalId !== undefined ? { ceasefireProposalId: opts.ceasefireProposalId } : {}),
        ...(opts?.actionTargetId !== undefined ? { actionTargetId: opts.actionTargetId } : {}),
        ...(opts?.highlightCells && opts.highlightCells.length > 0
          ? { highlightCells: opts.highlightCells }
          : {}),
      };
      const { user: recipient, season: { season_id: season } } = stateRef.current;
      // ID付きの履歴は既読・作成時刻を含む確定値。遅着・重複配信で置き換えない。
      if (validServerId !== undefined && notificationsRef.current.some(n => n.serverId === validServerId)) {
        return item.id;
      }
      // 履歴から先に追加された行は一度だけ使う。照合済みの同文通知は別の新着として扱う。
      const prior = !item.localOnly && validServerId === undefined && historyOnlyIds.current.size &&
        recipient?.logout_id && historyOwner.current === notificationHistoryKey(recipient, season)
        ? notificationsRef.current.find(n => historyOnlyIds.current.has(n.id) &&
          (!item.read || n.read) && sameNotificationEvent(item, n))
        : undefined;
      if (prior) {
        item.id = prior.id;
        // 実際に同文の別通知が発生した場合は、サーバー側の件数で補う。
        scheduleNotifReconnectFetch('refresh');
      }
      historyOnlyIds.current.delete(item.id);
      if (prior?.read && !item.read) return prior.id;
      notifSeqMapRef.current.set(item.id, Math.max(seq, notifSeqMapRef.current.get(item.id) ?? 0));
      const applyPush = (prev: NotificationItem[]): NotificationItem[] => {
        const deduped =
          validServerId !== undefined
            ? prev.filter((n) => n.serverId !== validServerId && n.id !== item.id)
            : prev;
        const merged = [item, ...deduped];
        const { kept, dropped } = trimNotificationsByCategory(merged);
        for (const d of dropped) {
          notifSeqMapRef.current.delete(d.id);
        }
        return kept;
      };
      if (!prior) setNotifications(applyPush);
      const isHidden = typeof document !== 'undefined' && document.hidden;
      const session = recipient?.logout_id;
      const handledByPush = () => opts?.pushTarget && webPushSubscribedRef.current &&
        webPushOffVersionRef.current === loadBrowserNotifPreference(true).offVersion &&
        pushCheckFresh(webPushLastAttemptAtRef.current, webPushExpiresAtRef.current);
      const needsFallback = () => {
        if (stateRef.current.user?.logout_id !== session || !browserNotifEnabledRef.current) return false;
        return !handledByPush() && (guestNotifOffRef.current === false || loadBrowserNotifPreference(true).enabled);
      };
      const canAttemptBrowserNotif =
        !opts?.read &&
        isHidden &&
        needsFallback() &&
        (!browserNotifUnsupportedRef.current || (session && isWebPushSupported())) &&
        typeof window !== 'undefined' &&
        'Notification' in window &&
        typeof Notification === 'function' &&
        Notification.permission === 'granted';

      const wantsSound =
        opts?.sound === false ? false : opts?.sound === true ? true : !opts?.read;
      const fingerprint = JSON.stringify([
        session, season, validServerId, kind, title, message, item.actionKind, item.actionTargetId, item.ceasefireProposalId, item.highlightCells,
      ]);

      // 同時に見えているゲーム画面が複数ある時だけ、前面の音もタブ間で調整する。
      const sharedVisibleSound = !isHidden && !opts?.skipToast && wantsSound && hasAnyVisibleTab(tabIdRef.current);
      if (!opts?.skipToast) {
        const shouldPlaySyncSound = !isHidden && wantsSound && !sharedVisibleSound;
        addToast(message, toastKind, {
          title, clickable: true, sound: shouldPlaySyncSound, periodic: opts?.periodic,
        });
      }

      if (!isHidden && !sharedVisibleSound) {
        // 可視タブで処理済みのイベントは直後に他タブの裏通知が重ならないようスロットを占有する
        if (!opts?.read) void claimBrowserNotifSlotAsync(fingerprint);
        return item.id;
      }

      if (isHidden && !canAttemptBrowserNotif && (opts?.skipToast || !wantsSound || handledByPush())) return item.id;
      const deliveries = browserDeliveriesRef.current;
      const delivery: BrowserDelivery = { id: item.id, allowRead: item.read };
      deliveries.add(delivery);
      const current = () => deliveries.has(delivery) && !unmountedRef.current && !logoutBusyRef.current &&
        stateRef.current.user?.logout_id === session && stateRef.current.season.season_id === season &&
        typeof document !== 'undefined' &&
        (isHidden ? document.hidden && !hasAnyVisibleTab(tabIdRef.current) : !document.hidden);
      if (canAttemptBrowserNotif) {
        const shouldPlayFallbackSound = !opts?.skipToast && wantsSound;
        void claimBrowserNotifSlotAsync(fingerprint, {
          requireNoVisibleTab: true,
          excludeTabId: tabIdRef.current,
        }).then(async (claimed) => {
          if (!claimed || !current() || !needsFallback()) return;
          if (opts?.pushTarget && session && isWebPushSupported()) {
            try {
              if (await checkExistingPush(session)) return;
            } catch (err) {
              // セッションが変わった場合は旧通知を表示しない。通信失敗時は代替通知を残す。
              if (err instanceof ApiError && (err.status === 401 || err.status === 409)) return;
            }
          }
          if (
            !current() ||
            !needsFallback() ||
            typeof window === 'undefined' ||
            !('Notification' in window) ||
            typeof Notification !== 'function' ||
            Notification.permission !== 'granted'
          ) {
            return;
          }
          const heading = `勢力図 - ${title}`;
          const options = { body: message, tag: computeNotifTag(fingerprint), silent: !wantsSound || isSoundMuted() };
          const trackDisplay = (close: () => void) => {
            const active = Array.from(deliveries).filter(d => d.close);
            if (active.length >= 3) {
              deliveries.delete(active[0]);
              active[0].close?.();
            }
            delivery.close = close;
          };
          const onFailure = async (unsupported: boolean) => {
            const valid = () => current() && needsFallback() && Notification.permission === 'granted';
            if (!valid()) {
              deliveries.delete(delivery);
              return;
            }
            if (unsupported) {
              browserNotifUnsupportedRef.current = true;
              setBrowserNotifUnsupported(true);
            }
            if (session && isWebPushSupported()) {
              // デスクトップ通知の成否で共有購読の ON/OFF を変えない。
              const close = await showLocalWorkerNotice(heading, options, `${tabIdRef.current}:${item.id}`, valid)
                .catch(() => null);
              if (close && valid()) return trackDisplay(close);
              close?.();
              if (valid() && shouldPlayFallbackSound) {
                if (toastKind === 'error') playErrorSound();
                else playNoticeSound();
              }
              deliveries.delete(delivery);
              return;
            }
            deliveries.delete(delivery);
            browserNotifEnabledRef.current = false;
            setBrowserNotifEnabled(false);
            if (!stateRef.current.user) setGuestNotifOff(true);
            if (!unsupported) {
              pushNotificationRef.current(
                'info', 'ブラウザ通知エラー',
                'デスクトップ通知を表示できませんでした。OSやブラウザの通知設定を確認してください',
                'error', { localOnly: true }
              );
            } else if (shouldPlayFallbackSound) {
              if (toastKind === 'error') playErrorSound();
              else playNoticeSound();
            }
          };
          if (browserNotifUnsupportedRef.current) return onFailure(true);
          try {
            const n = new Notification(heading, options);
            trackDisplay(() => {
              n.onshow = n.onclick = n.onclose = n.onerror = null;
              try { n.close(); } catch { /* 既に閉じた通知 */ }
            });
            n.onclose = () => { deliveries.delete(delivery); };
            n.onerror = () => {
              delivery.close?.();
              delivery.close = undefined;
              void onFailure(false);
            };
            n.onclick = () => {
              if (!deliveries.delete(delivery) || unmountedRef.current || stateRef.current.user?.logout_id !== session) {
                n.close();
                return;
              }
              window.focus();
              onBrowserNotifClickRef.current();
              n.close();
            };
          } catch {
            return onFailure(true);
          }
        }).finally(() => {
          if (!delivery.close) deliveries.delete(delivery);
        });
      } else {
        // 前面では表示の重複防止と同じ記録を使い、裏タブの音だけの場合は別枠を使う。
        void claimBrowserNotifSlotAsync(fingerprint, isHidden ? {
          storageKey: BG_SOUND_DEDUP_KEY,
          requireNoVisibleTab: true,
          excludeTabId: tabIdRef.current,
        } : undefined).then((claimed) => {
          const play = claimed && current() && (!isHidden || !handledByPush());
          deliveries.delete(delivery);
          if (!play) return;
          if (toastKind === 'error') {
            playErrorSound();
          } else {
            playNoticeSound();
          }
        });
      }
      return item.id;
    },
    [addToast, checkExistingPush, logoutBusyRef, onBrowserNotifClickRef, scheduleNotifReconnectFetch, stateRef, unmountedRef]
  );
  pushNotificationRef.current = pushNotification;

  /** WS の ceasefire_scheduled が遅延・欠落した場合に備え、一定時間後（または即時）にフォールバックトーストと通知履歴を補完する */
  const confirmSelfAcceptCeasefire = useCallback(
    (token: number | null, fallbackMessage?: string, immediate = false) => {
      if (token === null || unmountedRef.current) return;
      const entry = recentSelfAcceptedCeasefireRef.current.find((item) => item.token === token);
      if (!entry || entry.fallbackShown) return;
      const showFallback = () => {
        if (unmountedRef.current || entry.fallbackShown || !recentSelfAcceptedCeasefireRef.current.includes(entry)) return;
        entry.fallbackTimerId = undefined;
        entry.fallbackShown = true;
        if (fallbackMessage) {
          entry.fallbackNotifId = pushNotification('ceasefire', '停戦予定', fallbackMessage, 'success', { read: true });
        } else {
          // 旧サーバーの応答には本文がない。照合できない仮の履歴を作らず保存分を取得する。
          addToast('停戦を承認しました。発効まで交戦は続きます', 'success', {
            title: '停戦予定', clickable: true, sound: false,
          });
          scheduleNotifReconnectFetch('refresh');
        }
      };
      if (immediate) {
        if (entry.fallbackTimerId !== undefined) window.clearTimeout(entry.fallbackTimerId);
        showFallback();
      } else if (entry.fallbackTimerId === undefined) {
        entry.fallbackTimerId = window.setTimeout(showFallback, 1500);
      }
    },
    [addToast, pushNotification, scheduleNotifReconnectFetch, unmountedRef]
  );

  const handleCeasefireResponded = useCallback(
    (fromFactionId: number, _accept: boolean, proposalId: number) => {
      const current = stateRef.current.user;
      if (!current || current.id !== user?.id || current.faction_id !== user.faction_id ||
          current.logout_id !== user.logout_id) return;
      // 提案IDのない旧履歴はサーバーで確定した既読状態を取り込む。
      setNotifications(prev => prev.map(n =>
        !n.read && n.actionKind === 'ceasefire_offer' && n.actionTargetId === fromFactionId &&
        n.ceasefireProposalId === proposalId ? { ...n, read: true } : n
      ));
      void fetchServerNotificationsRef.current({ force: true }).catch(() => {});
    },
    [stateRef, user]
  );

  // 操作を開始した画面の本人・盤面・申請をクロージャに残す。
  const requestMapGeneration = stateRef.current.season?.map_generation;
  const handleJoinRequestResolved = useCallback(
    (applicantUserId: number, requestId: number) => {
      const { user: current, season } = stateRef.current;
      const request = user?.incoming_join_requests?.find(r => r.user_id === applicantUserId);
      if (!request || request.id !== requestId || !user?.logout_id || !current || current.id !== user.id ||
          current.logout_id !== user.logout_id || current.faction_id !== user.faction_id ||
          season.season_id !== seasonId || season.map_generation !== requestMapGeneration ||
          current.incoming_join_requests?.some(r => r.user_id === applicantUserId && r.id !== request.id)) return;
      const fid = current.faction_id;
      if (fid > 0) {
        const key = `${fid}:${applicantUserId}`;
        resolvedJoinReqSeqRef.current.set(key, ++notifSeqRef.current);
        if (resolvedJoinReqSeqRef.current.size > 200) {
          const oldestKey = resolvedJoinReqSeqRef.current.keys().next().value;
          if (oldestKey !== undefined) {
            resolvedJoinReqSeqRef.current.delete(oldestKey);
          }
        }
      }
      markActionNotificationsRead('join_request', applicantUserId);
    },
    [markActionNotificationsRead, stateRef, user, seasonId, requestMapGeneration]
  );

  /** new Notification() コンストラクタが実際に動作するかテスト発火してブラウザ通知を有効化する */
  const tryEnableBrowserNotifWithTest = useBrowserNotificationTest({
    unmountedRef,
    addToast,
    browserNotifEnabledRef,
    browserNotifUnsupportedRef,
    cancelBrowserNotifTestRef,
    activeTestBrowserNotifRef,
    setBrowserNotifEnabled,
    setBrowserNotifUnsupported,
  });

  const { reconcilePush, syncWebPushSubscription, preparePushLogout, cancelPendingPush, toggleBrowserNotif } = useWebPushController({
    resyncSession,
    logoutBusyRef,
    stateRef,
    unmountedRef,
    addToast,
    setBrowserNotifFeedback,
    browserNotifEnabledRef,
    browserNotifUnsupportedRef,
    browserNotifBusyRef,
    cancelBrowserNotifTestRef,
    unsavedOffSessionRef,
    setGuestNotifOff,
    setBrowserNotifEnabled,
    setBrowserNotifUnsupported,
    setBrowserNotifPermission,
    setWebPushSubscribed,
    webPushSubscribedRef,
    webPushSyncedUserIdRef,
    webPushLastAttemptAtRef,
    webPushExpiresAtRef,
    webPushOffVersionRef,
    syncWebPushSubscriptionRef,
    syncBrowserNotifPermission,
    closeActiveBrowserNotifs,
    tryEnableBrowserNotifWithTest,
  });

  const {
    knownPhaseRef, knownSeasonIdRef, knownEndgameBoostRef, knownEndgameSeasonIdRef,
    syncPhaseAndNotify, syncEndgameBoostAndNotify,
  } = useSeasonNotices(stateRef, pushNotification);

  // シーズン切替・リセット時に前シーズンの通知と保留イベントをまとめてクリアする
  const invalidateNotificationFetch = useCallback(() => {
    pendingWrites.current = new Set();
    notifFetchGenRef.current += 1;
    notifServerSyncedKeyRef.current = null;
    notifFetchInFlightKeyRef.current = null;
    notifLastFetchAtRef.current = 0;
    clearNotifReconnectTimer();
  }, [clearNotifReconnectTimer]);

  const clearSeasonNotificationsState = useCallback(() => {
    invalidateNotificationFetch();
    notifHydratedRef.current = true;
    clearNotifications();
    closeActiveBrowserNotifs();
    clearSelfAcceptCeasefireEntries();
    resolvedJoinReqSeqRef.current.clear();
    joinPermRevokedSeqRef.current = 0;
    onClearPendingUserEvents();
    knownEndgameBoostRef.current = null;
    knownEndgameSeasonIdRef.current = null;
  }, [
    invalidateNotificationFetch,
    clearNotifications,
    clearSelfAcceptCeasefireEntries,
    closeActiveBrowserNotifs,
    onClearPendingUserEvents,
  ]);

  const resetNotifOnAuthLossStart = useCallback(() => {
    invalidateNotificationFetch();
    clearBrowserNotifDedupStorage();
  }, [invalidateNotificationFetch]);

  reconcilePushRef.current = reconcilePush;
  useEffect(() => cancelPendingPush, [cancelPendingPush]);

  const resetNotifOnLoggedOut = useCallback(() => {
    notifHydratedRef.current = true;
    cancelPendingPush();
    resetWebPush();
    clearNotifications();
    closeActiveBrowserNotifs();
    clearSelfAcceptCeasefireEntries();
    resolvedJoinReqSeqRef.current.clear();
    joinPermRevokedSeqRef.current = 0;
    closeNotificationsModalIfOpen();
  }, [
    clearNotifications,
    clearSelfAcceptCeasefireEntries,
    closeActiveBrowserNotifs,
    closeNotificationsModalIfOpen,
    cancelPendingPush,
    resetWebPush,
  ]);

  const resetNotifOnMapRegenerated = useCallback(() => {
    invalidateNotificationFetch();
    resetNotifOnLoggedOut();
  }, [invalidateNotificationFetch, resetNotifOnLoggedOut]);

  const restoreBrowserNotifOnAuth = useCallback(() => {
    // ゲスト時のタブ内設定 を引き継がず、ログイン後は共有設定を表示と同期へ反映する。
    setGuestNotifOff(null);
    const sharedEnabled = unsavedOffSessionRef.current !== stateRef.current.user?.logout_id &&
      loadBrowserNotifPreference(false).enabled;
    browserNotifEnabledRef.current = sharedEnabled;
    setBrowserNotifEnabled(sharedEnabled);
    syncBrowserNotifPermission();
    if (
      browserNotifEnabledRef.current &&
      isWebPushSupported() &&
      Notification.permission === 'granted'
    ) {
      void syncWebPushSubscriptionRef.current(true, true);
    }
  }, [setGuestNotifOff, syncBrowserNotifPermission, stateRef]);

  const resetNotifOnAuthSuccess = useCallback(() => {
    resetNotifOnMapRegenerated();
    restoreBrowserNotifOnAuth();
  }, [resetNotifOnMapRegenerated, restoreBrowserNotifOnAuth]);

  /** サーバー側永続化通知を取得し、既存ローカル通知と重複排除マージする */
  const fetchServerNotifications = useCallback(
    async (opts?: { force?: boolean }): Promise<void> => {
      const curUser = stateRef.current.user;
      if (!curUser?.logout_id || !seasonInitializedRef.current || unmountedRef.current) return;
      const expectedUid = curUser.id;
      const expectedFid = curUser.faction_id;
      const id = curUser.logout_id;
      const expectedSeasonId = stateRef.current.season.season_id;
      const syncKey = notificationHistoryKey(curUser, expectedSeasonId);
      const map = stateRef.current.season.map_generation;
      const retry = historyRetry.current;
      if (!opts?.force && retry?.key === syncKey && retry.map === map) return;
      const attempt = retry?.key === syncKey && retry.map === map ? retry.attempt : 0;
      cancelHistoryRetry();
      const nowMs = Date.now();
      if (
        !opts?.force &&
        notifServerSyncedKeyRef.current === syncKey &&
        nowMs - notifLastFetchAtRef.current < 3000
      ) {
        return;
      }
      if (!opts?.force && notifFetchInFlightKeyRef.current === syncKey) {
        return;
      }
      const gen = ++notifFetchGenRef.current;
      notifServerSyncedKeyRef.current = null;
      fetchingMap.current = map;
      notifFetchInFlightKeyRef.current = syncKey;
      notifLastFetchAtRef.current = nowMs;
      try {
        // 操作中に要求された一覧は、既読・削除の確定後に取得する。
        if (pendingWrites.current.size) {
          await Promise.allSettled(pendingWrites.current);
          if (gen !== notifFetchGenRef.current || unmountedRef.current) return;
        }
        const fetchStartSeq = notifSeqRef.current;
        const fetchStartedAt = Date.now();
        const res = await api.listNotifications(id);
        if (
          unmountedRef.current ||
          gen !== notifFetchGenRef.current ||
          stateRef.current.user?.id !== expectedUid ||
          stateRef.current.user.logout_id !== id ||
          stateRef.current.user.faction_id !== expectedFid ||
          stateRef.current.season.season_id !== expectedSeasonId ||
          stateRef.current.season.map_generation !== map ||
          res.season_id !== expectedSeasonId
        ) {
          return;
        }

        const preserveUnmatchedIds = new Set<string>();
        for (const item of notificationsRef.current) {
          const seq = notifSeqMapRef.current.get(item.id) ?? 0;
          if (item.serverId !== undefined && seq > fetchStartSeq) {
            preserveUnmatchedIds.add(item.id);
          } else if (item.serverId === undefined && item.localOnly !== true) {
            // 参加承認などは WS 配信後に履歴を保存する。直後の取得で削除済みとみなさない。
            const age = fetchStartedAt - Date.parse(item.createdAt);
            if (seq > fetchStartSeq || (seq > lastResyncSeqRef.current && age >= 0 && age <= NOTIF_MERGE_WINDOW_MS)) {
              preserveUnmatchedIds.add(item.id);
            }
          }
        }
        const { merged, removedIds, addedServerIds, syncReadIds, matchedPairs } = mergeServerNotifications(
          notificationsRef.current,
          // サーバーだけ所属が切り替わった時点では、新所属向けの本文も取り込まない。
          res.items.filter(n => !isAllianceRequestNotice(n) ||
            (expectedFid > 0 && n.action_target_id === expectedFid)),
          { pruneMissingPersisted: true, preserveUnmatchedIds }
        );
        const mergedIdSet = new Set(merged.map((m) => m.id));
        if (historyOwner.current !== syncKey) historyOnlyIds.current.clear();
        for (const id of historyOnlyIds.current) {
          if (!mergedIdSet.has(id)) historyOnlyIds.current.delete(id);
        }
        // ローカル通知がサーバーIDへ統合されても元の受信世代を引き継ぐ
        for (const { localId, serverId } of matchedPairs) {
          for (const delivery of browserDeliveriesRef.current) {
            if (delivery.id === localId) delivery.id = serverId;
          }
          const prevLocalSeq = notifSeqMapRef.current.get(localId);
          if (prevLocalSeq !== undefined) {
            const prevSrvSeq = notifSeqMapRef.current.get(serverId);
            notifSeqMapRef.current.set(
              serverId,
              prevSrvSeq !== undefined ? Math.max(prevSrvSeq, prevLocalSeq) : prevLocalSeq
            );
          }
        }
        for (const id of removedIds) {
          if (!mergedIdSet.has(id)) {
            notifSeqMapRef.current.delete(id);
          }
        }
        let fetchSeq: number | null = null;
        let needJoinRefresh = false;
        let needDiplomacyRefresh = false;
        let pointRequest = false;
        const mergedById = new Map(merged.map((m) => [m.id, m]));
        for (const id of addedServerIds) {
          if (!notifSeqMapRef.current.has(id)) {
            if (fetchSeq === null) {
              fetchSeq = ++notifSeqRef.current;
            }
            notifSeqMapRef.current.set(id, fetchSeq);
            historyOnlyIds.current.add(id);
            const item = mergedById.get(id);
            if (item && !item.read) {
              if (item.actionKind === 'join_request') {
                needJoinRefresh = true;
              } else if (
                item.actionKind === 'ceasefire_offer' ||
                item.actionKind === 'point_request' ||
                item.actionKind === 'cession_offer'
              ) {
                needDiplomacyRefresh = true;
                if (item.actionKind === 'point_request') pointRequest = true;
              }
            }
          }
        }

        historyOwner.current = syncKey;
        setNotifications(merged);
        notifServerSyncedKeyRef.current = syncKey;
        // 保存待ちの新着を一度だけまとめて再照合する。未保存のままでも再取得を繰り返さない。
        if (merged.some(n => preserveUnmatchedIds.has(n.id) &&
          (notifSeqMapRef.current.get(n.id) ?? 0) > lastLookupSeqRef.current)) {
          scheduleNotifReconnectFetch('link');
        }
        lastLookupSeqRef.current = notifSeqRef.current;
        if (syncReadIds.length > 0) {
          writeHistory(id, owner => api.markNotificationsRead(owner, { all: false, ids: syncReadIds }));
        }
        const latestUser = stateRef.current.user;
        if (latestUser) {
          const userSeq = appliedUserSeqRef ? appliedUserSeqRef.current : -1;
          if (userSeq >= 0) {
            reconcileJoinRequestNotifications(latestUser, userSeq);
          }
          const dip = stateRef.current.diplomacy;
          const dipMatchesViewer =
            (dip.viewer_user_id === undefined || dip.viewer_user_id === latestUser.id) &&
            (dip.viewer_faction_id === undefined || dip.viewer_faction_id === latestUser.faction_id);
          const dipSeq =
            dipMatchesViewer && userSeq >= 0
              ? Math.min(userSeq, appliedDiplomacySeqRef.current)
              : -1;
          reconcileCeasefireNotifications(
            dip,
            latestUser.faction_id,
            Boolean(latestUser.permissions.can_ceasefire),
            dipSeq,
            userSeq
          );
          reconcileCessionNotifications(
            dip,
            latestUser.faction_id,
            Boolean(latestUser.permissions.is_leader || latestUser.permissions.is_vice_leader),
            dipSeq,
            userSeq
          );
          if (needJoinRefresh || needDiplomacyRefresh) {
            onNeedActionableListRefreshRef?.current?.({
              joinRequest: needJoinRefresh,
              diplomacy: needDiplomacyRefresh,
              ...(pointRequest ? { pointRequest: true } : {}),
            });
          }
        }
      } catch (err) {
        if (gen !== notifFetchGenRef.current || resyncSession(err, id)) return;
        const current = () => !unmountedRef.current && gen === notifFetchGenRef.current &&
          stateRef.current.season.map_generation === map && !!stateRef.current.user &&
          notificationHistoryKey(stateRef.current.user, stateRef.current.season.season_id) === syncKey;
        if (current() && attempt < 6 && (!(err instanceof ApiError) || err.status === 0 ||
            err.status === 408 || err.status === 429 || err.status >= 500)) {
          const timer = window.setTimeout(() => {
            if (historyRetry.current?.timer !== timer) return;
            if (current()) void fetchServerNotificationsRef.current({ force: true });
            else cancelHistoryRetry();
          }, Math.min(30000, 1000 * 2 ** attempt));
          historyRetry.current = { timer, map, key: syncKey, attempt: attempt + 1 };
        }
        // 一時的な通信失敗・レート制限時は既存のローカル履歴を維持する
      } finally {
        if (gen === notifFetchGenRef.current && notifFetchInFlightKeyRef.current === syncKey) {
          notifFetchInFlightKeyRef.current = null;
          if (refreshAfterFetch.current === gen && !unmountedRef.current && stateRef.current.user &&
              stateRef.current.season.map_generation === map &&
              notificationHistoryKey(stateRef.current.user, stateRef.current.season.season_id) === syncKey) {
            refreshAfterFetch.current = null;
            scheduleNotifReconnectFetch('refresh');
          }
        }
      }
    },
    [
      appliedDiplomacySeqRef,
  appliedUserSeqRef,
  onNeedActionableListRefreshRef,
      reconcileCeasefireNotifications,
      reconcileCessionNotifications,
      reconcileJoinRequestNotifications,
      seasonInitializedRef,
      stateRef,
      scheduleNotifReconnectFetch,
      writeHistory,
      resyncSession,
      unmountedRef,
    ]
  );
  fetchServerNotificationsRef.current = fetchServerNotifications;

  // 所属勢力が変わった場合、旧勢力に紐づく要対応通知（参加申請・停戦提案）の未読を既読化する
  useEffect(() => {
    const curFid = user?.faction_id ?? 0;
    const prevFid = prevUserFactionIdRef.current;
    prevUserFactionIdRef.current = curFid;
    if (curFid !== prevFid && user?.logout_id) void fetchServerNotificationsRef.current();
    if (prevFid > 0 && curFid !== prevFid) {
      markActionNotificationsRead('join_request');
      markActionNotificationsRead('ceasefire_offer');
      markActionNotificationsRead('cession_offer');
    }
  }, [user?.faction_id, user?.logout_id, markActionNotificationsRead]);

  const isFrozenPhase = seasonPhase === 'frozen';
  const {
    incomingJoinRequestCount,
    ceasefireOfferCount,
    allianceActionCount,
    cessionOfferCount,
    badgeCount: notificationBadgeCount,
  } = useMemo(
    () =>
      computeNotificationBadgeCount({
        phase: seasonPhase,
        user,
        diplomacy,
        notifications,
      }),
    [diplomacy, notifications, seasonPhase, user]
  );

  useEffect(() => {
    if (isFrozenPhase) {
      markActionNotificationsRead('join_request');
      markActionNotificationsRead('ceasefire_offer');
      markActionNotificationsRead('cession_offer');
    }
  }, [isFrozenPhase, markActionNotificationsRead]);

  const markAllNotificationsRead = useCallback(() => {
    const localIds = new Set(
      notificationsRef.current.filter(item => item.localOnly === true).map(item => item.id)
    );
    const allIds = new Set(notificationsRef.current.map(item => item.id));
    mutateNotifications(id => api.markNotificationsRead(id, { all: true }), (res) => {
      const rawUpTo = res?.up_to_id;
      const hasBoundary =
        typeof rawUpTo === 'number' && Number.isInteger(rawUpTo) && rawUpTo >= 0;
      if (hasBoundary) {
        const result = applyNotificationsReadEvent(notificationsRef.current, {
          all: true,
          up_to_id: rawUpTo,
        });
        let changed = result.changed;
        const next = result.next.map((item) => {
          if (item.localOnly === true && localIds.has(item.id) && !item.read) {
            changed = true;
            return { ...item, read: true };
          }
          return item;
        });
        if (changed) setNotifications(next);
        if (result.needsRefetch) scheduleNotifReconnectFetch('refresh');
        return;
      }
      setNotifications(prev => computeReadSyncPlan(prev, allIds).next);
    });
  }, [mutateNotifications, scheduleNotifReconnectFetch]);

  const markNotificationsReadByIds = useCallback(
    (ids: ReadonlySet<string>) => {
      const plan = computeReadSyncPlan(notificationsRef.current, ids);
      if (!plan.changed) return;
      const apply = () => {
        const update = computeReadSyncPlan(notificationsRef.current, ids);
        setNotifications(update.next);
        if (update.needsRefetch && stateRef.current.user?.logout_id) {
          scheduleNotifReconnectFetch('link');
        }
      };
      if (plan.syncIds.length === 0) apply();
      else mutateNotifications(id => api.markNotificationsRead(id, { all: false, ids: plan.syncIds }), apply);
    },
    [mutateNotifications, scheduleNotifReconnectFetch, stateRef]
  );

  return {
    notifications,
    setNotifications,
    onNotificationsRead,
    browserNotifEnabled,
    browserNotifEnabledRef,
    browserNotifPermission,
    browserNotifUnsupported,
    webPushSubscribed,
    webPushSyncedUserIdRef,
    incomingJoinRequestCount,
    ceasefireOfferCount,
    allianceActionCount,
    cessionOfferCount,
    notificationBadgeCount,
    isFrozenPhase,
    notifSeqRef,
    notifServerSyncedKeyRef,
    resolvedJoinReqSeqRef,
    joinPermRevokedSeqRef,
    notifHydratedRef,
    notifModalBusyRef,
    notificationsRef,
    recentSelfAcceptedCeasefireRef,
    knownPhaseRef,
    knownSeasonIdRef,
    knownEndgameBoostRef,
    knownEndgameSeasonIdRef,
    syncWebPushSubscriptionRef,
    fetchServerNotificationsRef,
    pushNotificationRef,
    closeActiveBrowserNotifs,
    clearNotifReconnectTimer,
    scheduleNotifReconnectFetch,
    clearNotifications: onNotificationsCleared,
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
    syncWebPushSubscription,
    preparePushLogout,
    toggleBrowserNotif,
    browserNotifFeedback,
    syncPhaseAndNotify,
    syncEndgameBoostAndNotify,
    clearSeasonNotificationsState,
    fetchServerNotifications,
    resetNotifOnAuthLossStart,
    resetNotifOnLoggedOut,
    restoreBrowserNotifOnAuth,
    resetNotifOnAuthSuccess,
    resetNotifOnMapRegenerated,
  };
}

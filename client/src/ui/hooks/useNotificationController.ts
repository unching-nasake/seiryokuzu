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
  hasPushLock,
  isWebPushSupported,
  mergeServerNotifications,
  reconcileCeasefireItems,
  reconcileCessionItems,
  reconcileJoinRequestItems,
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
import {
  AddToastFn,
  BROWSER_NOTIF_PREF_KEY,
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
  SELF_ACCEPT_CEASEFIRE_TTL_MS,
  SelfAcceptedCeasefireEntry,
  ToastKind,
} from './notification/notificationHelpers';
import { useSeasonNotices } from './notification/useSeasonNotices';
import { useExistingPushCheck, useWebPushController } from './notification/useWebPushController';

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
    ((kinds: { joinRequest: boolean; diplomacy: boolean }) => void) | null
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
  onNotificationsRead: (event: { all?: unknown; ids?: unknown }) => void;
  browserNotifEnabled: boolean;
  browserNotifEnabledRef: RefBox<boolean>;
  browserNotifPermission: NotificationPermission;
  browserNotifUnsupported: boolean;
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
  scheduleNotifReconnectFetch: () => void;
  clearNotifications: () => void;
  handleClearNotificationHistory: () => void;
  hydrateNotificationsIfReady: (userId: number | null, seasonId: number) => void;
  syncBrowserNotifPermission: () => void;
  markActionNotificationsRead: (
    actionKind: NonNullable<NotificationItem['actionKind']>,
    targetId?: number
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
  handleCeasefireResponded: (fromFactionId: number, accept: boolean) => void;
  handleJoinRequestResolved: (applicantUserId: number) => void;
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
  const [browserNotifUnsupported, setBrowserNotifUnsupported] = useState<boolean>(false);
  const browserNotifUnsupportedRef = useRef<boolean>(false);

  const [webPushSubscribed, setWebPushSubscribed] = useState<boolean>(false);
  const webPushSubscribedRef = useRef<boolean>(false);
  const webPushSyncedUserIdRef = useRef<number | null>(null);
  const webPushLastAttemptAtRef = useRef<number>(0);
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
  const syncWebPushSubscriptionRef = useRef<
    (createIfMissing: boolean, force?: boolean) => Promise<boolean>
  >(async () => false);
  const notifHydratedRef = useRef(false);

  const activeBrowserNotifsRef = useRef<Set<Notification>>(new Set());
  const activeTestBrowserNotifRef = useRef<Notification | null>(null);
  const visCloseBrowserNotifsTimerRef = useRef<number | null>(null);
  const tabIdRef = useRef<string>(
    `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
  );

  const recentSelfAcceptedCeasefireRef = useRef<SelfAcceptedCeasefireEntry[]>([]);
  const prevUserFactionIdRef = useRef<number>(0);

  const notifModalBusyRef = useRef(false);
  const [history, setNotifications] = useState<NotificationItem[]>([]);
  const historyOwner = useRef<string | null>(null);
  const ownerKey = user?.logout_id ? JSON.stringify([user.id, user.logout_id, user.faction_id, seasonId]) : null;
  const notifications = (ownerKey && historyOwner.current === ownerKey) || !history.some(isAllianceRequestNotice) ? history
    : history.filter(n => !isAllianceRequestNotice(n));
  const notificationsRef = useRef<NotificationItem[]>(notifications);
  notificationsRef.current = notifications;

  const notifFetchGenRef = useRef(0);
  const pendingWrites = useRef(new Set<Promise<unknown>>());
  const notifServerSyncedKeyRef = useRef<string | null>(null);
  const notifFetchInFlightKeyRef = useRef<string | null>(null);
  const notifLastFetchAtRef = useRef(0);
  const notifReconnectTimerRef = useRef<number | null>(null);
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
    for (const n of activeBrowserNotifsRef.current) {
      n.onshow = null;
      n.onclick = null;
      n.onclose = null;
      n.onerror = null;
      try {
        n.close();
      } catch {
        // ignore
      }
    }
    activeBrowserNotifsRef.current.clear();
  }, []);

  const clearNotifReconnectTimer = useCallback(() => {
    if (notifReconnectTimerRef.current !== null) {
      window.clearTimeout(notifReconnectTimerRef.current);
      notifReconnectTimerRef.current = null;
    }
  }, []);

  const scheduleNotifReconnectFetch = useCallback(() => {
    if (notifFetchInFlightKeyRef.current !== null) {
      notifFetchGenRef.current++;
      notifFetchInFlightKeyRef.current = null;
    }
    if (notifReconnectTimerRef.current !== null) return;
    const jitterMs = 300 + Math.floor(Math.random() * 1200);
    notifReconnectTimerRef.current = window.setTimeout(() => {
      notifReconnectTimerRef.current = null;
      if (!unmountedRef.current && stateRef.current.user !== null) {
        void fetchServerNotificationsRef.current({ force: true });
      }
    }, jitterMs);
  }, [stateRef, unmountedRef]);

  const clearNotifications = useCallback(() => {
    notificationsRef.current = [];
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
    scheduleNotifReconnectFetch();
  }, [scheduleNotifReconnectFetch]);

  const onNotificationsRead = useCallback((event: { all?: unknown; ids?: unknown }) => {
    interruptNotificationFetch();
    const result = applyNotificationsReadEvent(notificationsRef.current, event);
    if (result.changed) {
      notificationsRef.current = result.next;
      setNotifications(result.next);
    }
    if (result.needsRefetch) {
      scheduleNotifReconnectFetch();
    }
    if (result.remainingUnread === 0) closeActiveBrowserNotifs();
  }, [interruptNotificationFetch, scheduleNotifReconnectFetch, closeActiveBrowserNotifs]);

  const onNotificationsCleared = useCallback(() => {
    interruptNotificationFetch();
    const kept: NotificationItem[] = [];
    for (const item of notificationsRef.current) {
      if (item.localOnly === true) {
        kept.push(item);
      } else {
        notifSeqMapRef.current.delete(item.id);
      }
    }
    notificationsRef.current = kept;
    if (kept.length === 0) {
      clearStoredNotifications();
      setNotifications([]);
    } else {
      setNotifications(kept);
    }
    if (kept.every((item) => item.read)) {
      closeActiveBrowserNotifs();
    }
  }, [interruptNotificationFetch, closeActiveBrowserNotifs]);

  const trackWrite = useCallback(async (write: Promise<unknown>) => {
    const writes = pendingWrites.current;
    writes.add(write);
    try {
      await write;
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

  const mutateNotifications = useCallback((
    request: (id: string) => Promise<unknown>, apply: () => void
  ) => {
    interruptNotificationFetch();
    const id = user?.logout_id;
    if (!user && !stateRef.current.user) {
      apply();
      return;
    }
    if (!id || stateRef.current.user?.logout_id !== id) return;
    void runNotificationMutationWithResync({
      request: async () => {
        try {
          await trackWrite(request(id));
          if (!unmountedRef.current && stateRef.current.user?.logout_id === id) apply();
        } catch (err) {
          if (!resyncSession(err, id)) throw err;
        }
      },
      unmountedRef,
      addToast,
      resync: () => fetchServerNotificationsRef.current({ force: true }),
    });
  }, [interruptNotificationFetch, trackWrite, unmountedRef, addToast, user, stateRef, resyncSession]);

  const handleClearNotificationHistory = useCallback(() => {
    const before = notificationsRef.current;
    mutateNotifications(api.clearNotifications, () => {
      // WS で削除済みなら、その後に届いた通知を遅い HTTP 応答で消さない。
      if (before === notificationsRef.current) return clearNotifications();
      const ids = new Set(before.map(item => item.id));
      for (const id of ids) notifSeqMapRef.current.delete(id);
      setNotifications(prev => prev.filter(item => !ids.has(item.id)));
    });
  }, [clearNotifications, mutateNotifications]);

  const hydrateNotificationsIfReady = useCallback(
    (userId: number | null, nextSeasonId: number) => {
      restoreHydratedNotificationsState({
        notifHydratedRef,
        preReloadFactionIdRef,
        notifSeqMapRef,
        setNotifications,
        userId,
        seasonId: nextSeasonId,
      });
    },
    [preReloadFactionIdRef]
  );

  useEffect(() => {
    if (!notifHydratedRef.current || !seasonInitializedRef.current) return;
    saveStoredNotifications({
      userId: user?.id ?? null,
      seasonId,
      // 所属に依存する本文は認証済み履歴だけから復元する。
      items: notifications.filter(n => !isAllianceRequestNotice(n)),
    });
    saveStoredLastFaction(user?.id ?? null, seasonId, user?.faction_id ?? 0);
  }, [notifications, seasonId, seasonInitializedRef, user?.id, user?.faction_id]);

  const resetWebPush = useCallback(() => {
    webPushSubscribedRef.current = false;
    webPushSyncedUserIdRef.current = null;
    webPushLastAttemptAtRef.current = 0;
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
      if (ev.data && typeof ev.data === 'object' && ev.data.type === 'open_notifications') {
        onBrowserNotifClickRef.current();
      }
    };
    const sw = typeof navigator !== 'undefined' ? navigator.serviceWorker : undefined;
    sw?.addEventListener('message', onSwMessage);
    return () => {
      sw?.removeEventListener('message', onSwMessage);
    };
  }, [onBrowserNotifClickRef]);

  const markActionNotificationsRead = useCallback(
    (actionKind: NonNullable<NotificationItem['actionKind']>, targetId?: number) => {
      setNotifications((prev) => {
        let changed = false;
        const next = prev.map((n) => {
          if (
            !n.read &&
            n.actionKind === actionKind &&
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
        ...(opts?.actionTargetId !== undefined ? { actionTargetId: opts.actionTargetId } : {}),
        ...(opts?.highlightCells && opts.highlightCells.length > 0
          ? { highlightCells: opts.highlightCells }
          : {}),
      };
      notifSeqMapRef.current.set(item.id, seq);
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
      notificationsRef.current = applyPush(notificationsRef.current);
      setNotifications(applyPush);
      const isHidden = typeof document !== 'undefined' && document.hidden;
      const session = stateRef.current.user?.logout_id;
      const season = stateRef.current.season.season_id;
      const needsFallback = () => {
        if (stateRef.current.user?.logout_id !== session || !browserNotifEnabledRef.current) return false;
        const pref = loadBrowserNotifPreference(true);
        return (!opts?.pushTarget || !webPushSubscribedRef.current || webPushOffVersionRef.current !== pref.offVersion) &&
          (guestNotifOffRef.current === false || pref.enabled);
      };
      const canAttemptBrowserNotif =
        !opts?.read &&
        isHidden &&
        needsFallback() &&
        !browserNotifUnsupportedRef.current &&
        typeof window !== 'undefined' &&
        'Notification' in window &&
        typeof Notification === 'function' &&
        Notification.permission === 'granted';

      const wantsSound =
        opts?.sound === false ? false : opts?.sound === true ? true : !opts?.read;
      const hlKey =
        opts?.highlightCells && opts.highlightCells.length > 0
          ? opts.highlightCells.map(([x, y]) => `${x},${y}`).join(';')
          : '';
      const fingerprint = `${stateRef.current.season.season_id}:${kind}:${title}:${message}:${hlKey}`;

      if (!opts?.skipToast) {
        // 非表示タブではバックグラウンド重複音を抑止するため、同期再生は可視タブのみで行う
        const shouldPlaySyncSound = !isHidden && wantsSound;
        addToast(message, toastKind, {
          title, clickable: true, sound: shouldPlaySyncSound, periodic: opts?.periodic,
        });
      }

      if (!isHidden && !opts?.read) {
        // 可視タブで処理済みのイベントは直後に他タブの裏通知が重ならないようスロットを占有する
        void claimBrowserNotifSlotAsync(fingerprint);
      }

      if (canAttemptBrowserNotif) {
        const shouldPlayFallbackSound = !opts?.skipToast && wantsSound;
        void claimBrowserNotifSlotAsync(fingerprint, {
          requireNoVisibleTab: true,
          excludeTabId: tabIdRef.current,
        }).then(async (claimed) => {
          if (!claimed || unmountedRef.current || !needsFallback()) return;
          if (opts?.pushTarget && session && !hasPushLock() && isWebPushSupported()) {
            if (logoutBusyRef.current) return;
            try {
              if (await checkExistingPush(session)) return;
            } catch (err) {
              // セッションが変わった場合は旧通知を表示しない。通信失敗時は代替通知を残す。
              if (err instanceof ApiError && (err.status === 401 || err.status === 409)) return;
            }
          }
          if (
            unmountedRef.current ||
            logoutBusyRef.current ||
            stateRef.current.season.season_id !== season ||
            !needsFallback() ||
            browserNotifUnsupportedRef.current ||
            typeof window === 'undefined' ||
            !('Notification' in window) ||
            typeof Notification !== 'function' ||
            Notification.permission !== 'granted' ||
            typeof document === 'undefined' ||
            !document.hidden ||
            hasAnyVisibleTab(tabIdRef.current)
          ) {
            return;
          }
          try {
            while (activeBrowserNotifsRef.current.size >= 3) {
              const oldest = activeBrowserNotifsRef.current.values().next().value;
              if (!oldest) break;
              oldest.onshow = null;
              oldest.onclick = null;
              oldest.onclose = null;
              oldest.onerror = null;
              try {
                oldest.close();
              } catch {
                // ignore
              }
              activeBrowserNotifsRef.current.delete(oldest);
            }
            const n = new Notification(`勢力図 - ${title}`, {
              body: message,
              tag: computeNotifTag(fingerprint),
              silent: isSoundMuted(),
            });
            activeBrowserNotifsRef.current.add(n);
            n.onclose = () => {
              activeBrowserNotifsRef.current.delete(n);
            };
            n.onerror = () => {
              activeBrowserNotifsRef.current.delete(n);
              if (unmountedRef.current || !browserNotifEnabledRef.current) return;
              browserNotifEnabledRef.current = false;
              setBrowserNotifEnabled(false);
              if (!stateRef.current.user) setGuestNotifOff(true);
              pushNotificationRef.current(
                'info',
                'ブラウザ通知エラー',
                'デスクトップ通知を表示できませんでした。OSやブラウザの通知設定を確認してください',
                'error',
                { localOnly: true }
              );
            };
            n.onclick = () => {
              activeBrowserNotifsRef.current.delete(n);
              if (unmountedRef.current) {
                n.close();
                return;
              }
              window.focus();
              onBrowserNotifClickRef.current();
              n.close();
            };
          } catch {
            // Android Chrome 等 new Notification 非対応環境で ON 張り付きにならないよう即時 ref も同期無効化する
            browserNotifUnsupportedRef.current = true;
            setBrowserNotifUnsupported(true);
            browserNotifEnabledRef.current = false;
            setBrowserNotifEnabled(false);
            if (!stateRef.current.user) setGuestNotifOff(true);
            if (shouldPlayFallbackSound) {
              if (toastKind === 'error') {
                playErrorSound();
              } else {
                playNoticeSound();
              }
            }
          }
        });
      } else if (isHidden && !opts?.skipToast && wantsSound) {
        // ブラウザ通知 OFF の複数裏タブ間で同じ通知音が同時多重再生されないよう 1 タブのみ鳴らす
        void claimBrowserNotifSlotAsync(fingerprint, {
          storageKey: BG_SOUND_DEDUP_KEY,
          requireNoVisibleTab: true,
          excludeTabId: tabIdRef.current,
        }).then((claimed) => {
          if (!claimed || unmountedRef.current || !document.hidden) return;
          if (toastKind === 'error') {
            playErrorSound();
          } else {
            playNoticeSound();
          }
        });
      }
      return item.id;
    },
    [addToast, checkExistingPush, logoutBusyRef, onBrowserNotifClickRef, stateRef, unmountedRef]
  );
  pushNotificationRef.current = pushNotification;

  /** WS の ceasefire_scheduled が遅延・欠落した場合に備え、一定時間後（または即時）にフォールバックトーストと通知履歴を補完する */
  const confirmSelfAcceptCeasefire = useCallback(
    (token: number | null, fallbackMessage = '停戦を承認しました。発効まで交戦は続きます', immediate = false) => {
      if (token === null || unmountedRef.current) return;
      const entry = recentSelfAcceptedCeasefireRef.current.find((item) => item.token === token);
      if (!entry) return;
      if (immediate) {
        if (entry.fallbackTimerId !== undefined) {
          window.clearTimeout(entry.fallbackTimerId);
          entry.fallbackTimerId = undefined;
        }
        if (!entry.fallbackShown) {
          entry.fallbackShown = true;
          entry.fallbackNotifId = pushNotification('ceasefire', '停戦予定', fallbackMessage, 'success', {
            read: true,
          });
        }
        return;
      }
      if (entry.fallbackTimerId !== undefined || entry.fallbackShown) return;
      entry.fallbackTimerId = window.setTimeout(() => {
        if (unmountedRef.current) return;
        const target = recentSelfAcceptedCeasefireRef.current.find(
          (item) => item.token === token
        );
        if (!target) return;
        target.fallbackTimerId = undefined;
        if (target.fallbackShown) return;
        target.fallbackShown = true;
        target.fallbackNotifId = pushNotification('ceasefire', '停戦予定', fallbackMessage, 'success', {
          read: true,
        });
      }, 1500);
    },
    [pushNotification, unmountedRef]
  );

  const handleCeasefireResponded = useCallback(
    (fromFactionId: number, _accept: boolean) => {
      markActionNotificationsRead('ceasefire_offer', fromFactionId);
    },
    [markActionNotificationsRead]
  );

  const handleJoinRequestResolved = useCallback(
    (applicantUserId: number) => {
      const fid = stateRef.current.user?.faction_id ?? 0;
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
    [markActionNotificationsRead, stateRef]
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

  const { syncWebPushSubscription, preparePushLogout, toggleBrowserNotif } = useWebPushController({
    resyncSession,
    logoutBusyRef,
    stateRef,
    unmountedRef,
    addToast,
    browserNotifEnabledRef,
    browserNotifUnsupportedRef,
    browserNotifBusyRef,
    unsavedOffSessionRef,
    setGuestNotifOff,
    setBrowserNotifEnabled,
    setBrowserNotifUnsupported,
    setBrowserNotifPermission,
    setWebPushSubscribed,
    webPushSubscribedRef,
    webPushSyncedUserIdRef,
    webPushLastAttemptAtRef,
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

  const resetNotifOnLoggedOut = useCallback(() => {
    notifHydratedRef.current = true;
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
      const syncKey = `${expectedUid}:${expectedSeasonId}`;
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
      notifFetchInFlightKeyRef.current = syncKey;
      notifLastFetchAtRef.current = nowMs;
      try {
        // 操作中に要求された一覧は、既読・削除の確定後に取得する。
        if (pendingWrites.current.size) {
          await Promise.allSettled(pendingWrites.current);
          if (gen !== notifFetchGenRef.current || unmountedRef.current) return;
        }
        const fetchStartSeq = notifSeqRef.current;
        const res = await api.listNotifications(id);
        if (
          unmountedRef.current ||
          gen !== notifFetchGenRef.current ||
          stateRef.current.user?.id !== expectedUid ||
          stateRef.current.user.logout_id !== id ||
          stateRef.current.user.faction_id !== expectedFid ||
          stateRef.current.season.season_id !== expectedSeasonId ||
          res.season_id !== expectedSeasonId
        ) {
          return;
        }
        notifServerSyncedKeyRef.current = syncKey;

        const preserveUnmatchedIds = new Set<string>();
        for (const item of notificationsRef.current) {
          if (item.serverId === undefined && item.localOnly !== true) {
            const seq = notifSeqMapRef.current.get(item.id) ?? 0;
            if (seq > fetchStartSeq) {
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
        // ローカル通知がサーバーIDへ統合されても元の受信世代を引き継ぐ
        for (const { localId, serverId } of matchedPairs) {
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
        const mergedById = new Map(merged.map((m) => [m.id, m]));
        for (const id of addedServerIds) {
          if (!notifSeqMapRef.current.has(id)) {
            if (fetchSeq === null) {
              fetchSeq = ++notifSeqRef.current;
            }
            notifSeqMapRef.current.set(id, fetchSeq);
            const item = mergedById.get(id);
            if (item && !item.read) {
              if (item.actionKind === 'join_request') {
                needJoinRefresh = true;
              } else if (
                item.actionKind === 'ceasefire_offer' ||
                item.actionKind === 'cession_offer'
              ) {
                needDiplomacyRefresh = true;
              }
            }
          }
        }

        historyOwner.current = JSON.stringify([expectedUid, id, expectedFid, expectedSeasonId]);
        notificationsRef.current = merged;
        setNotifications(merged);
        if (syncReadIds.length > 0) {
          void trackWrite(api.markNotificationsRead(id, { all: false, ids: syncReadIds })).catch((err) => {
            if (resyncSession(err, id)) return;
            console.warn('[notifications] failed to sync read state:', err);
          });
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
            });
          }
        }
      } catch (err) {
        if (gen === notifFetchGenRef.current) resyncSession(err, id);
        // 一時的な通信失敗・レート制限時は既存のローカル履歴を維持する
      } finally {
        if (gen === notifFetchGenRef.current && notifFetchInFlightKeyRef.current === syncKey) {
          notifFetchInFlightKeyRef.current = null;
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
      trackWrite,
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
    if (prevFid > 0 && curFid !== prevFid) {
      if (curFid > 0) void fetchServerNotificationsRef.current({ force: true });
      markActionNotificationsRead('join_request');
      markActionNotificationsRead('ceasefire_offer');
      markActionNotificationsRead('cession_offer');
    }
  }, [user?.faction_id, markActionNotificationsRead]);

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
    const ids = new Set(notificationsRef.current.map(item => item.id));
    mutateNotifications(id => api.markNotificationsRead(id, { all: true }), () => {
      setNotifications(prev => computeReadSyncPlan(prev, ids).next);
    });
  }, [mutateNotifications]);

  const markNotificationsReadByIds = useCallback(
    (ids: ReadonlySet<string>) => {
      const plan = computeReadSyncPlan(notificationsRef.current, ids);
      if (!plan.changed) return;
      const apply = () => setNotifications(prev => computeReadSyncPlan(prev, ids).next);
      if (plan.syncIds.length === 0) apply();
      else mutateNotifications(id => api.markNotificationsRead(id, { all: false, ids: plan.syncIds }), apply);
    },
    [mutateNotifications]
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

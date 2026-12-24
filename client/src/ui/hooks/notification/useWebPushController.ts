import { Dispatch, StateUpdater, useCallback, useRef } from 'preact/hooks';
import { api, ApiError } from '../../../shared/api';
import {
  arrayBufferToBase64Url,
  extractPushSubscriptionKeys,
  hasPushLock,
  isWebPushSupported,
  urlBase64ToUint8Array,
} from '../../../shared/notifications';
import type { UserProfile } from '../../../shared/protocol';
import { isSoundMuted } from '../../../shared/sound';
import { requestBrowserNotifPermission } from '../../appHelpers';
import {
  AddToastFn,
  PUSH_RECHECK_KEY,
  ensureActiveServiceWorkerRegistration,
  loadBrowserNotifPreference,
  RefBox,
  saveBrowserNotifPreference,
  showLocalWorkerNotice,
  waitForWorker,
} from './notificationHelpers';

export interface BrowserNotifFeedback {
  text: string;
  tone: 'info' | 'success' | 'error';
}

export interface UseWebPushControllerParams {
  resyncSession: (err: unknown, id: string) => boolean;
  stateRef: RefBox<{ user: UserProfile | null }>;
  logoutBusyRef: RefBox<boolean>;
  unmountedRef: RefBox<boolean>;
  addToast: AddToastFn;
  setBrowserNotifFeedback?: Dispatch<StateUpdater<BrowserNotifFeedback | null>>;
  browserNotifEnabledRef: RefBox<boolean>;
  browserNotifUnsupportedRef: RefBox<boolean>;
  browserNotifBusyRef: RefBox<boolean>;
  cancelBrowserNotifTestRef: RefBox<(() => void) | null>;
  unsavedOffSessionRef: RefBox<string | null>;
  setGuestNotifOff: (off: boolean) => void;
  setBrowserNotifEnabled: Dispatch<StateUpdater<boolean>>;
  setBrowserNotifUnsupported: Dispatch<StateUpdater<boolean>>;
  setBrowserNotifPermission: Dispatch<StateUpdater<NotificationPermission>>;
  setWebPushSubscribed: Dispatch<StateUpdater<boolean>>;
  webPushSubscribedRef: RefBox<boolean>;
  webPushSyncedUserIdRef: RefBox<number | null>;
  webPushLastAttemptAtRef: RefBox<number>;
  webPushExpiresAtRef: RefBox<number | null>;
  webPushOffVersionRef: RefBox<number | null>;
  syncWebPushSubscriptionRef: RefBox<(createIfMissing: boolean, force?: boolean) => Promise<boolean>>;
  syncBrowserNotifPermission: () => void;
  closeActiveBrowserNotifs: (opts?: { includeTest?: boolean }) => void;
  tryEnableBrowserNotifWithTest: (current: () => boolean, confirm?: (pending: () => boolean) => Promise<boolean>) => Promise<void>;
}

// 同一オリジンの別タブでも、サーバー照合からブラウザ解除までを直列化する。
async function withPushLock<T>(action: () => Promise<T>, signal: AbortSignal, cancelled: T): Promise<T> {
  if (signal.aborted) return cancelled;
  if (!hasPushLock()) return action();
  return navigator.locks.request('seiryokuzu-push', { signal }, async () => {
    if (signal.aborted) return cancelled;
    // 期限切れのブラウザAPIが応答しなくても次のセッションにロックを渡す。
    let release!: () => void;
    const aborted = new Promise<T>(resolve => { release = () => resolve(cancelled); });
    signal.addEventListener('abort', release, { once: true });
    try {
      return await Promise.race([action(), aborted]);
    } finally {
      signal.removeEventListener('abort', release);
    }
  });
}

async function findSubscription() {
  if (typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return null;
  const reg = await navigator.serviceWorker.getRegistration('/');
  return await reg?.pushManager?.getSubscription() ?? null;
}

function expired(sub: PushSubscription): boolean {
  return sub.expirationTime != null && sub.expirationTime <= Date.now();
}

export function pushCheckFresh(at: number, expiresAt: number | null): boolean {
  const now = Date.now();
  return at > 0 && at <= now && now - at < 300_000 && (expiresAt === null || expiresAt > now);
}

// 代替通知の直前だけ照合する。他タブの解除を見落とさないよう結果は保存しない。
export function useExistingPushCheck() {
  const pending = useRef<{ id: string; promise: Promise<boolean> } | null>(null);
  return useCallback((id: string) => {
    if (pending.current?.id === id) return pending.current.promise;
    const controller = new AbortController();
    const check = async () => {
      const sub = await findSubscription();
      if (!sub || controller.signal.aborted || expired(sub)) {
        return false;
      }
      const key = sub.options?.applicationServerKey;
      const keys = extractPushSubscriptionKeys(sub);
      if (!key || !keys) return false;
      const result = await api.checkPushSubscription(keys, arrayBufferToBase64Url(key), id, controller.signal);
      return result.active === true;
    };
    // ブラウザの購読取得も含め、応答がない場合は代替通知を長時間待たせない。
    let timer: ReturnType<typeof setTimeout>;
    const timeout = new Promise<boolean>(resolve => {
      timer = setTimeout(() => {
        controller.abort();
        resolve(false);
      }, 2000);
    });
    // 同じターンの通知だけをまとめ、購読取得開始後の通知は別の照合に回す。
    const promise = Promise.resolve().then(() => {
      if (pending.current?.promise === promise) pending.current = null;
      return Promise.race([check(), timeout]);
    }).finally(() => clearTimeout(timer));
    pending.current = { id, promise };
    return promise;
  }, []);
}

/** Web Push 購読・解除・Service Worker テスト通知・ブラウザ通知トグルを管理するフック */
export function useWebPushController(params: UseWebPushControllerParams) {
  const {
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
  } = params;

  const handlePushError = useCallback((err: unknown, id: string) => {
    // 旧サーバーの理由不明な 409 でも自動再読込を繰り返さない。
    if (err instanceof ApiError && err.status === 409 && err.code !== 'session_changed') {
      if (!unmountedRef.current && stateRef.current.user?.logout_id === id) {
        addToast('通知先の所有者を確認できないため、バックグラウンド通知の変更を中止しました', 'error');
      }
      return true;
    }
    return resyncSession(err, id);
  }, [addToast, resyncSession, stateRef, unmountedRef]);
  const syncedSession = useRef<string | null>(null);
  const webPushSyncInFlightRef = useRef<{
    id: string;
    offVersion: number;
    endpoints: Set<string>;
    promise: Promise<boolean | null>;
  } | null>(null);

  // 解除できなかった配信先は同一セッションの再操作までメモリ内だけに保持する。
  const pendingOff = useRef<{ id: string; endpoints: Set<string> } | null>(null);
  const pushGeneration = useRef(0);
  const lockController = useRef<AbortController | null>(null);
  const lockSignal = () => (lockController.current ??= new AbortController()).signal;
  const removing = useRef<Promise<boolean> | null>(null);
  const clearSubscriptionStatus = useCallback(() => {
    webPushSubscribedRef.current = false;
    webPushSyncedUserIdRef.current = null;
    webPushExpiresAtRef.current = null;
    setWebPushSubscribed(false);
  }, [setWebPushSubscribed, webPushSubscribedRef, webPushSyncedUserIdRef, webPushExpiresAtRef]);
  const resetSubscriptionState = useCallback(() => {
    clearSubscriptionStatus();
    webPushLastAttemptAtRef.current = 0;
  }, [clearSubscriptionStatus, webPushLastAttemptAtRef]);

  // セッション失効や画面破棄でも待機中のロックを解放し、古い応答からの書き込みを止める。
  const cancelPendingPush = useCallback(() => {
    pushGeneration.current++;
    lockController.current?.abort();
    lockController.current = null;
    browserNotifBusyRef.current = false;
    removing.current = null;
    webPushSyncInFlightRef.current = null;
    pendingOff.current = null;
    syncedSession.current = null;
  }, [browserNotifBusyRef]);

  // ブラウザ購読は別タブと共有する。ログアウトでは移行前の配信先だけを補足し、解除はサーバーに任せる。
  const pendingLogout = useRef<{ id: string; endpoints: string[] } | null>(null);
  const preparePushLogout = useCallback(async (logoutId: string, retry: boolean) => {
    const previous = retry && pendingLogout.current?.id === logoutId ? pendingLogout.current : null;
    const endpoints = new Set(previous?.endpoints);
    const syncing = webPushSyncInFlightRef.current;
    // 同期完了で参照が外れても、準備中に判明した配信先を最後に回収する。
    const removingForLogout = pendingOff.current;
    // 解除・同期・購読取得を合わせて1秒。期限後に完了した処理からは状態を更新しない。
    let expired = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<undefined>(resolve => {
      timer = setTimeout(() => {
        expired = true;
        resolve(undefined);
      }, 1000);
    });
    const collect = async () => {
      await removing.current;
      if (expired) return;
      await webPushSyncInFlightRef.current?.promise;
      if (expired) return;
      // 失効後の共有購読は別セッションのものかもしれない。既知の宛先だけ使う。
      if (stateRef.current.user?.logout_id !== logoutId) return null;
      return findSubscription();
    };
    const sub = await Promise.race([collect().catch(() => undefined), timeout]);
    clearTimeout(timer);
    if (stateRef.current.user && stateRef.current.user.logout_id !== logoutId) return [];
    for (const source of [syncing, removingForLogout, pendingOff.current]) {
      if (source?.id === logoutId) {
        for (const endpoint of source.endpoints) endpoints.add(endpoint);
      }
    }
    // 権限ダイアログや本人照合は購読待ちに含まれないため、正常終了時も世代を切る。
    cancelPendingPush();
    if (sub && stateRef.current.user?.logout_id === logoutId) endpoints.add(sub.endpoint);
    resetSubscriptionState();
    const snapshot = Array.from(endpoints);
    pendingLogout.current = { id: logoutId, endpoints: snapshot };
    if (sub === undefined) addToast('ブラウザの通知先を取得できませんでした。旧形式の通知が残る場合があります', 'error');
    return snapshot;
  }, [addToast, cancelPendingPush, resetSubscriptionState, stateRef]);

  const stopBrowserNotifications = useCallback(() => {
    browserNotifEnabledRef.current = false;
    setBrowserNotifEnabled(false);
    closeActiveBrowserNotifs();
  }, [browserNotifEnabledRef, setBrowserNotifEnabled, closeActiveBrowserNotifs]);

  // ネイティブ処理そのものは中断できない。期限後は元の処理を再開せず、
  // 現在のタブで同種の処理を重ねないまま、完了時に実状態を再照合する。
  const syncedEndpoint = useRef<{ id: string; endpoint: string } | null>(null);
  const recovering = useRef(false);
  const nativePending = useRef(new Set<'subscribe' | 'unsubscribe'>());
  const reconcileRef = useRef<() => Promise<void>>(async () => {});
  const nativeChange = useCallback(async <T,>(
    kind: 'subscribe' | 'unsubscribe', start: () => Promise<T>,
  ): Promise<T> => {
    if (nativePending.current.has(kind)) throw new Error('購読操作の完了待ちです');
    nativePending.current.add(kind);
    const signal = lockSignal();
    const retryFailure = !recovering.current;
    const owner = stateRef.current.user?.logout_id;
    let settled = false;
    const task = Promise.resolve().then(() => {
      signal.throwIfAborted();
      return start();
    }).finally(() => {
      settled = true;
      nativePending.current.delete(kind);
    });
    let completed = false;
    try {
      const value = await waitForWorker(task);
      completed = !signal.aborted;
      signal.throwIfAborted();
      return value;
    } finally {
      if (!completed) {
        const recheck = () => {
          // 他タブには再照合の合図だけ渡す。セッションや購読情報を共有しない。
          try { localStorage.setItem(PUSH_RECHECK_KEY, String(Math.random())); } catch { /* 保存不可 */ }
          // storage は書込元に届かない。旧操作の資格は渡さず、現行の本人を改めて確認する。
          void reconcileRef.current();
        };
        // 解除前にサーバー側を削除済み。解除が終わらない間も、設定が ON なら復旧する。
        if (!settled && kind === 'unsubscribe' && !signal.aborted &&
            owner === stateRef.current.user?.logout_id && loadBrowserNotifPreference(true).enabled) {
          void reconcileRef.current();
        }
        // 即時失敗・復旧処理自身の失敗では再帰せず、次回の通常同期に任せる。
        void task.then(recheck, !settled && retryFailure ? recheck : () => {});
      }
    }
  }, [stateRef]);

  const unsubscribeWebPush = useCallback(async (confirmOff = false): Promise<boolean> => {
    if (removing.current) return removing.current;
    const id = stateRef.current.user?.logout_id;
    if (!id) return false;
    const generation = pushGeneration.current;
    const current = () => generation === pushGeneration.current && !unmountedRef.current && stateRef.current.user?.logout_id === id;
    const endpoints = pendingOff.current?.id === id ? pendingOff.current.endpoints : new Set<string>();
    pendingOff.current = { id, endpoints };
    const remove = async () => {
      const sub = await waitForWorker(findSubscription()).catch(() => undefined);
      if (!current()) return false;
      if (sub === undefined) return false;
      if (sub) endpoints.add(sub.endpoint);
      // 購読解除 API を通らない場合も、共有設定の変更前に画面と Cookie を照合する。
      if (confirmOff && !sub) {
        try {
          const me = await api.getMe();
          if (!current()) return false;
          if (me.logout_id !== id) {
            resyncSession(new ApiError(409, 'セッションが変わりました', 'session_changed'), id);
            return false;
          }
        } catch (err) {
          if (current()) resyncSession(err, id);
          return false;
        }
      }
      for (const endpoint of endpoints) {
        if (!current()) return false;
        try {
          const result = await api.unsubscribePush(endpoint, id);
          if (!current()) return false;
          if (result.ok) endpoints.delete(endpoint);
        } catch (err) {
          if (!current()) return false;
          // 所有者が変わった旧配信先は再試行不要。現購読や理由不明の競合は解除しない。
          if (endpoint !== sub?.endpoint && err instanceof ApiError &&
              err.status === 409 && err.code === 'push_owner_changed') {
            endpoints.delete(endpoint);
            continue;
          }
          if (handlePushError(err, id)) return false;
        }
      }
      if (!current() || endpoints.size) return false;
      // サーバーの確認前に共有設定を変えると、拒否された旧タブが他タブまで OFF にしてしまう。
      resetSubscriptionState();
      if (sub && !(await nativeChange('unsubscribe', () => sub.unsubscribe())) && (!expired(sub) || await waitForWorker(findSubscription()))) return false;
      if (!current()) return false;
      pendingOff.current = null;
      if (confirmOff) {
        stopBrowserNotifications();
        // 解除処理が既にロックを保持している。排他非対応時はタブ内の停止にとどめる。
        unsavedOffSessionRef.current = hasPushLock() && saveBrowserNotifPreference(false) ? null : id;
      }
      return true;
    };
    const signal = lockSignal();
    removing.current = Promise.resolve(webPushSyncInFlightRef.current?.promise)
      .then(() => withPushLock(remove, signal, false)).catch(() => false);
    try {
      return await removing.current;
    } finally {
      if (generation === pushGeneration.current) removing.current = null;
    }
  }, [nativeChange, resetSubscriptionState, stateRef, handlePushError, unmountedRef, resyncSession, stopBrowserNotifications, unsavedOffSessionRef]);

  // Service Worker と Web Push 購読を現在のログインユーザーへ同期・登録する。
  // null は操作の中止。通常の失敗 (false) のときだけデスクトップ通知を試す。
  const runPushSync = useCallback(
    async (createIfMissing: boolean, force = false): Promise<boolean | null> => {
      const generation = pushGeneration.current;
      const targetUid = stateRef.current.user?.id ?? null;
      const id = stateRef.current.user?.logout_id;
      // 排他非対応では別タブの OFF が共有設定に残らないため、保存済み ON で購読を復活させない。
      if (!id || !hasPushLock() || !isWebPushSupported() || targetUid === null || logoutBusyRef.current) {
        return null;
      }
      if (!browserNotifEnabledRef.current) return null;
      const { offVersion: offVerAtStart } = loadBrowserNotifPreference(true);
      const stillEnabled = () => {
        const pref = loadBrowserNotifPreference(true);
        return pref.enabled && pref.offVersion === offVerAtStart;
      };
      const current = () =>
        generation === pushGeneration.current && !unmountedRef.current && !logoutBusyRef.current && !removing.current && browserNotifEnabledRef.current &&
        Notification.permission === 'granted' && stateRef.current.user?.id === targetUid &&
        stateRef.current.user.logout_id === id &&
        hasPushLock() && stillEnabled();
      if (removing.current) await removing.current;
      if (!current()) return null;
      // 購読変更より前に開始した照合は旧配信先を見ている可能性がある。
      // 同じ照合の完了を待つ複数の変更通知は、その後の1回にまとめる。
      const beforeChange = force ? webPushSyncInFlightRef.current : null;
      while (webPushSyncInFlightRef.current) {
        const active = webPushSyncInFlightRef.current;
        if (active !== beforeChange && active.id === id && active.offVersion === offVerAtStart) {
          return active.promise;
        }
        await active.promise;
        if (!current()) return null;
      }
      // storage 到着前の同期でも、解除前の購読と再試行制限を引き継がない。
      if (syncedSession.current !== id || webPushOffVersionRef.current !== offVerAtStart) {
        resetSubscriptionState();
      }
      if (!force && pushCheckFresh(webPushLastAttemptAtRef.current, webPushExpiresAtRef.current)) {
        return webPushSubscribedRef.current;
      }

      syncedSession.current = id;
      webPushOffVersionRef.current = offVerAtStart;
      const endpoints = new Set<string>();
      const remember = (sub: PushSubscription | null) => {
        if (sub && generation === pushGeneration.current && stateRef.current.user?.logout_id === id) {
          endpoints.add(sub.endpoint);
        }
      };
      const sync = async () => {
        // ロック待ち中に他タブで解除された場合、storage イベントより先に再登録しない。
        if (!current()) return null;
        const reg = await ensureActiveServiceWorkerRegistration();
        if (!current()) return null;
        let sub = await waitForWorker(reg.pushManager.getSubscription());
        remember(sub);
        if (!current()) return null;
        if (!sub && !createIfMissing) return false;
        const vapid = await api.getPushVapidPublicKey();
        if (!current()) return null;
        if (!vapid.enabled || !vapid.public_key) return false;
        const applicationServerKey = urlBase64ToUint8Array(vapid.public_key);
        if (applicationServerKey.length !== 65 || applicationServerKey[0] !== 4) return false;
        const previousKey = sub?.options?.applicationServerKey;
        // 鍵を取得できない旧ブラウザでは既存購読を維持する。
        if (sub && (expired(sub) || (previousKey && arrayBufferToBase64Url(previousKey) !== vapid.public_key))) {
          if (!createIfMissing || nativePending.current.has('unsubscribe')) return false;
          const serverRemoved = await api.unsubscribePush(sub.endpoint, id);
          if (!current()) return null;
          if (!serverRemoved.ok) return false;
          // サーバー側の旧購読は削除済みのため、以降の解除・再購読失敗でも購読済み扱いを残さない。
          clearSubscriptionStatus();
          const oldSub = sub;
          const browserRemoved = await nativeChange('unsubscribe', () => oldSub.unsubscribe());
          if (!current()) return null;
          // 期限切れで既に無効の場合も unsubscribe は false になる。別の購読は上書きしない。
          if (!browserRemoved && (!expired(sub) || await waitForWorker(reg.pushManager.getSubscription()))) return false;
          if (!current()) return null;
          sub = null;
        }
        const existing = sub !== null;
        if (!sub) {
          sub = await nativeChange('subscribe', () => reg.pushManager.subscribe({
            userVisibleOnly: true,
            applicationServerKey: applicationServerKey as BufferSource,
          }));
          remember(sub);
        }
        if (!current()) return null;
        if (!sub || expired(sub)) return false;
        const keys = extractPushSubscriptionKeys(sub);
        if (!keys) {
          return false;
        }
        // 再確認だけで購読 ID を更新すると、サーバーの送信待ち通知が破棄される。
        // 同じ購読でも再登録で ID が変わると、配信待ちの旧 ID は無効になる。
        // 新しいタブでも既存の購読はまず照合し、未登録の場合だけ書き込む。
        let active = false;
        if (existing) {
          try {
            active = (await api.checkPushSubscription(keys, vapid.public_key, id, lockSignal())).active;
          } catch (err) {
            // 照合 API のない旧サーバーでは従来の登録処理に進む。
            if (!(err instanceof ApiError) || (err.status !== 404 && err.status !== 405)) throw err;
          }
        }
        if (!current()) return null;
        if (!active) {
          if (webPushSubscribedRef.current) clearSubscriptionStatus();
          const subscribed = await api.subscribePush(keys, id);
          if (!current()) return null;
          if (!subscribed.ok) return false;
        }
        if (expired(sub)) return false;
        // 再登録した配信先だけ解除対象から外し、旧配信先の再試行は残す。
        const pending = pendingOff.current;
        if (pending?.id === id) pending.endpoints.delete(keys.endpoint);
        if (pending?.id !== id || !pending.endpoints.size) pendingOff.current = null;
        syncedEndpoint.current = { id, endpoint: keys.endpoint };
        webPushSubscribedRef.current = true;
        webPushSyncedUserIdRef.current = targetUid;
        webPushExpiresAtRef.current = sub.expirationTime ?? null;
        setWebPushSubscribed(true);
        return true;
      };
      const promise = withPushLock(sync, lockSignal(), null)
        .catch(err => !current() || handlePushError(err, id) ? null : false);
      webPushSyncInFlightRef.current = { id, offVersion: offVerAtStart, endpoints, promise };
      try {
        const result = await promise;
        if (current()) {
          webPushLastAttemptAtRef.current = Date.now();
          if (result !== true && webPushSubscribedRef.current) clearSubscriptionStatus();
        }
        return result;
      } finally {
        if (generation === pushGeneration.current) webPushSyncInFlightRef.current = null;
      }
    },
    [nativeChange, browserNotifEnabledRef, logoutBusyRef, stateRef, unmountedRef, handlePushError, resetSubscriptionState, clearSubscriptionStatus, webPushExpiresAtRef]
  );
  const syncWebPushSubscription = useCallback(
    async (createIfMissing: boolean, force = false) => (await runPushSync(createIfMissing, force)) === true,
    [runPushSync]
  );
  syncWebPushSubscriptionRef.current = syncWebPushSubscription;

  // 遅着時の再照合は独立した新しい操作。旧 Promise の戻り値では登録・解除しない。
  const reconcilePush = useCallback(async () => {
    const id = stateRef.current.user?.logout_id;
    if (!id || unmountedRef.current || logoutBusyRef.current || !hasPushLock()) return;
    const signal = lockSignal();
    const current = () => !signal.aborted && !unmountedRef.current && !logoutBusyRef.current &&
      stateRef.current.user?.logout_id === id;
    try {
      const enable = await withPushLock(async () => {
        if (!current() || (await api.getMe()).logout_id !== id || !current()) return false;
        const pref = loadBrowserNotifPreference(browserNotifEnabledRef.current);
        if (pref.enabled) {
          // 別タブが再登録した直後に旧 unsubscribe が成功した場合、消えた宛先も整理する。
          const previous = syncedEndpoint.current;
          if (previous?.id === id) {
            const actual = await waitForWorker(findSubscription());
            if (!current()) return false;
            if (actual?.endpoint !== previous.endpoint) {
              clearSubscriptionStatus();
              await api.unsubscribePush(previous.endpoint, id);
              syncedEndpoint.current = null;
            }
          }
          return true;
        }
        const stillOff = () => {
          const next = loadBrowserNotifPreference(true);
          return current() && !next.enabled && next.offVersion === pref.offVersion;
        };
        const sub = await waitForWorker(findSubscription());
        if (!sub || !stillOff()) return false;
        // 所有者が異なる配信先はサーバーが拒否する。拒否時はブラウザにも触れない。
        const removed = await api.unsubscribePush(sub.endpoint, id);
        if (!removed.ok || !stillOff()) return false;
        const actual = await waitForWorker(findSubscription());
        if (actual?.endpoint === sub.endpoint && stillOff()) {
          await nativeChange('unsubscribe', () => actual.unsubscribe());
        }
        return false;
      }, signal, false);
      if (enable && current()) {
        recovering.current = true;
        try {
          await runPushSync(true, true);
        } finally {
          recovering.current = false;
        }
      }
    } catch {
      // 本人・所有者・設定が確認できなければ次の通常同期に委ねる。
    }
  }, [browserNotifEnabledRef, clearSubscriptionStatus, logoutBusyRef, nativeChange, runPushSync, stateRef, unmountedRef]);
  reconcileRef.current = reconcilePush;

  /** Web Push 有効化時のテスト通知を Service Worker 経由で表示する */
  const showServiceWorkerTestNotification = useCallback(async (current: () => boolean) => {
    if (!isWebPushSupported()) return;
    cancelBrowserNotifTestRef.current?.();
    let close: (() => void) | null = null;
    const cancel = () => {
      if (cancelBrowserNotifTestRef.current === cancel) cancelBrowserNotifTestRef.current = null;
      close?.();
    };
    cancelBrowserNotifTestRef.current = cancel;
    const active = () => cancelBrowserNotifTestRef.current === cancel && current();
    try {
      const reg = await ensureActiveServiceWorkerRegistration();
      if (!active()) return;
      // タイムアウトや OFF の後に表示されても、他タブのテスト通知は閉じない。
      const deliveryId = `test:${Date.now()}:${Math.random()}`;
      close = await waitForWorker(showLocalWorkerNotice('勢力図', {
        body: 'バックグラウンド通知を有効にしました（アプリを閉じても通知します）',
        tag: 'seiryokuzu-browser-notif-test',
        silent: isSoundMuted(),
      }, deliveryId, active, reg));
    } catch {
      // showNotification 非対応時でも購読登録自体は有効なため無視
    } finally {
      if (!close || !active()) cancel();
    }
  }, [cancelBrowserNotifTestRef]);

  const toggleBrowserNotif = useCallback(async () => {
    if (browserNotifBusyRef.current || logoutBusyRef.current) return;
    const reportFeedback = (text: string, tone: 'info' | 'success' | 'error') => {
      setBrowserNotifFeedback?.({ text, tone });
      addToast(text, tone);
    };
    const generation = pushGeneration.current;
    // 未ログインのタブには共有購読や他タブの設定を変更する権限がない。
    if (!stateRef.current.user && browserNotifEnabledRef.current) {
      setGuestNotifOff(true);
      stopBrowserNotifications();
      reportFeedback('このタブのブラウザ通知を OFF にしました', 'info');
      return;
    }
    if (
      (browserNotifUnsupportedRef.current && !isWebPushSupported()) ||
      typeof window === 'undefined' ||
      !('Notification' in window) ||
      typeof Notification !== 'function'
    ) {
      syncBrowserNotifPermission();
      reportFeedback('このブラウザはデスクトップ通知に対応していません', 'error');
      return;
    }
    if (browserNotifEnabledRef.current && Notification.permission === 'granted') {
      browserNotifBusyRef.current = true;
      try {
        const owner = stateRef.current.user?.logout_id;
        const ok = await unsubscribeWebPush(true);
        if (!unmountedRef.current && generation === pushGeneration.current && stateRef.current.user?.logout_id === owner) {
          if (!ok) reportFeedback('通知の解除が未完了のため設定は ON のままです。再試行してください', 'error');
          else if (!hasPushLock()) {
            reportFeedback('このブラウザのPush購読を解除し、このタブの通知を停止しました。他のタブのブラウザ通知は変わりません', 'info');
          } else if (unsavedOffSessionRef.current === owner) {
            reportFeedback('通知設定を保存できませんでした。このタブでは通知を停止しましたが、再読み込みすると戻る場合があります', 'error');
          } else reportFeedback('ブラウザ・バックグラウンド通知を OFF にしました', 'info');
        }
      } finally {
        if (generation === pushGeneration.current) browserNotifBusyRef.current = false;
      }
      return;
    }

    const uid = stateRef.current.user?.id;
    const id = stateRef.current.user?.logout_id;
    const checkPushLock = () => {
      if (hasPushLock()) return true;
      reportFeedback('このブラウザではタブ間の排他制御が使えないため、通知を ON にできません', 'error');
      return false;
    };
    // ログイン中は共有設定を保存できる場合だけ権限要求・テスト通知へ進む。
    if (uid !== undefined && !checkPushLock()) return;
    const cancelled = () =>
      generation !== pushGeneration.current || stateRef.current.user?.logout_id !== id ||
      unmountedRef.current || logoutBusyRef.current || stateRef.current.user?.id !== uid;
    const initial = loadBrowserNotifPreference(true);
    const enableAfterPermission = async () => {
      if (uid === undefined) {
        const current = () => !cancelled() && Notification.permission === 'granted';
        if (current()) await tryEnableBrowserNotifWithTest(current);
        if (current()) {
          setGuestNotifOff(!browserNotifEnabledRef.current);
          if (browserNotifEnabledRef.current) setBrowserNotifFeedback?.(null);
        }
        return;
      }
      const valid = (requireEnabled = initial.enabled) => {
        if (cancelled() || Notification.permission !== 'granted') return false;
        const pref = loadBrowserNotifPreference(true);
        return pref.offVersion === initial.offVersion && (!requireEnabled || pref.enabled);
      };
      if (!id || !valid()) return;
      // Cookie は別タブのログインで変わり得る。共有設定への書き込み直前に照合する。
      const verify = async () => {
        try {
          const me = await api.getMe();
          if (!valid()) return false;
          if (me.id === uid && me.logout_id === id) return true;
          resyncSession(new ApiError(409, 'セッションが変わりました', 'session_changed'), id);
        } catch (err) {
          if (valid()) resyncSession(err, id);
        }
        return false;
      };
      const push = stateRef.current.user !== null && isWebPushSupported();
      // storage イベント到着前でも、別タブが確定した OFF（更新番号の増加を含む）を優先する。
      const current = () => push ? browserNotifEnabledRef.current && valid(true) : valid();
      const confirm = async (pending?: () => boolean) => {
        if (!valid() || (pending && !pending())) return false;
        if (!checkPushLock()) return false;
        // OFF と同じロック内で本人と更新番号を再確認し、購読同期の前に解放する。
        try {
          return await withPushLock(async () => {
            if (!valid() || (pending && !pending())) return false;
            if (!(await verify()) || !valid() || (pending && !pending())) return false;
            if (saveBrowserNotifPreference(true, initial.offVersion)) {
              unsavedOffSessionRef.current = null;
              return true;
            }
            addToast('通知設定を保存できませんでした', 'error');
            return false;
          }, lockSignal(), false);
        } catch {
          if (valid() && (!pending || pending())) addToast('通知設定を保存できませんでした', 'error');
          return false;
        }
      };
      if (push) {
        if (!(await confirm()) || !valid()) return;
        browserNotifUnsupportedRef.current = false;
        setBrowserNotifUnsupported(false);
        browserNotifEnabledRef.current = true;
        setBrowserNotifEnabled(true);
        const ok = await runPushSync(true, true);
        if (ok === null || !current()) return;
        if (ok) {
          await showServiceWorkerTestNotification(current);
          if (!current()) return;
          reportFeedback('バックグラウンド通知を ON にしました', 'success');
          return;
        }
      }
      if (current() && checkPushLock()) {
        // 別タブの通知設定同期などで Push が先に復旧したら、代替テストの遅い結果を採用しない。
        await tryEnableBrowserNotifWithTest(() => current() && !webPushSubscribedRef.current, push ? undefined : confirm);
        if (current() && browserNotifEnabledRef.current) {
          setBrowserNotifFeedback?.(null);
        }
      }
    };

    if (Notification.permission === 'granted') {
      browserNotifBusyRef.current = true;
      try {
        await enableAfterPermission();
      } finally {
        if (generation === pushGeneration.current) browserNotifBusyRef.current = false;
      }
      return;
    }
    if (Notification.permission === 'denied') {
      syncBrowserNotifPermission();
      reportFeedback(
        'ブラウザの通知権限がブロックされています。ブラウザの設定から許可してください',
        'error'
      );
      return;
    }
    browserNotifBusyRef.current = true;
    try {
      const perm = await requestBrowserNotifPermission();
      if (cancelled()) return;
      setBrowserNotifPermission(perm);
      if (perm === 'granted') {
        await enableAfterPermission();
      } else {
        syncBrowserNotifPermission();
        reportFeedback('ブラウザ通知の許可が得られませんでした', 'info');
      }
    } catch {
      if (cancelled()) return;
      syncBrowserNotifPermission();
      reportFeedback('ブラウザ通知の許可リクエストに失敗しました', 'error');
    } finally {
      if (generation === pushGeneration.current) browserNotifBusyRef.current = false;
    }
  }, [
    addToast,
    setBrowserNotifFeedback,
    browserNotifBusyRef,
    unsavedOffSessionRef,
    browserNotifEnabledRef,
    browserNotifUnsupportedRef,
    logoutBusyRef,
    setGuestNotifOff,
    resyncSession,
    setBrowserNotifEnabled,
    setBrowserNotifPermission,
    setBrowserNotifUnsupported,
    showServiceWorkerTestNotification,
    webPushSubscribedRef,
    stopBrowserNotifications,
    stateRef,
    syncBrowserNotifPermission,
    runPushSync,
    tryEnableBrowserNotifWithTest,
    unmountedRef,
    unsubscribeWebPush,
  ]);

  return {
    reconcilePush,
    cancelPendingPush,
    syncWebPushSubscription,
    preparePushLogout,
    unsubscribeWebPush,
    toggleBrowserNotif,
  };
}

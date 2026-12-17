import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  loadStoredLastFaction,
  saveStoredLastFaction,
  saveStoredNotifications,
} from '../../shared/notifications';
import { NotificationItem } from '../../shared/protocol';
import {
  clearNotificationStorageState,
  ensureActiveServiceWorkerRegistration,
  pruneSelfAcceptedCeasefireEntries,
  resolveEndgameBoostNotice,
  resolvePhaseTransitionNotice,
  restoreHydratedNotificationsState,
  runNotificationMutationWithResync,
  SelfAcceptedCeasefireEntry,
  SELF_ACCEPT_CEASEFIRE_TTL_MS,
} from './useNotificationController';

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.has(key) ? (map.get(key) ?? null) : null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

describe('resolvePhaseTransitionNotice', () => {
  it('初回ロード時は通知を出さず基準フェーズとシーズンIDだけ記録する', () => {
    const res = resolvePhaseTransitionNotice(null, null, 'active', 3);
    expect(res).toEqual({
      nextKnownPhase: 'active',
      nextKnownSeasonId: 3,
      notice: null,
    });
  });

  it('シーズン切替直後はフェーズが変わっても通知を出さない', () => {
    const res = resolvePhaseTransitionNotice('frozen', 2, 'preparation', 3);
    expect(res).toEqual({
      nextKnownPhase: 'preparation',
      nextKnownSeasonId: 3,
      notice: null,
    });
  });

  it('同一シーズン内でフェーズが変化しない場合は通知を出さない', () => {
    const res = resolvePhaseTransitionNotice('active', 5, 'active', 5);
    expect(res.notice).toBeNull();
  });

  it('同一シーズン内で preparation / active / frozen へ遷移したら対応通知を返す', () => {
    expect(resolvePhaseTransitionNotice('frozen', 5, 'preparation', 5).notice).toMatchObject({
      title: '準備フェーズ',
      toastKind: 'info',
    });
    expect(resolvePhaseTransitionNotice('preparation', 5, 'active', 5).notice).toMatchObject({
      title: '開催フェーズ開始',
      toastKind: 'success',
    });
    expect(resolvePhaseTransitionNotice('active', 5, 'frozen', 5).notice).toMatchObject({
      title: '凍結フェーズ移行',
      toastKind: 'war',
    });
  });
});

describe('resolveEndgameBoostNotice', () => {
  it('boost フラグが未定義の場合は状態を変更せず通知しない', () => {
    expect(resolveEndgameBoostNotice(false, 4, undefined, 4, 2)).toEqual({
      nextKnownBoost: false,
      nextKnownSeasonId: 4,
      notice: null,
    });
  });

  it('初回ロードやシーズン切替直後は true でも通知しない', () => {
    expect(resolveEndgameBoostNotice(null, null, true, 4, 2)).toEqual({
      nextKnownBoost: true,
      nextKnownSeasonId: 4,
      notice: null,
    });
    expect(resolveEndgameBoostNotice(false, 3, true, 4, 3)).toEqual({
      nextKnownBoost: true,
      nextKnownSeasonId: 4,
      notice: null,
    });
  });

  it('同一シーズン内で false -> true に遷移した瞬間だけ倍率付き通知を返す', () => {
    const first = resolveEndgameBoostNotice(false, 4, true, 4, 3);
    expect(first.nextKnownBoost).toBe(true);
    expect(first.notice).toEqual({
      title: '終盤ブースト開始！',
      message: 'シーズン終盤に突入しました！AP補充量が 3 倍になります',
      toastKind: 'war',
    });

    const repeat = resolveEndgameBoostNotice(true, 4, true, 4, 3);
    expect(repeat.notice).toBeNull();

    const turnedOff = resolveEndgameBoostNotice(true, 4, false, 4, 3);
    expect(turnedOff.nextKnownBoost).toBe(false);
    expect(turnedOff.notice).toBeNull();
  });
});

describe('pruneSelfAcceptedCeasefireEntries', () => {
  it('TTL 未満のエントリを残し期限切れエントリを分離する', () => {
    const now = 100_000;
    const fresh: SelfAcceptedCeasefireEntry = {
      token: 1,
      fromFactionId: 2,
      toFactionId: 3,
      at: now - SELF_ACCEPT_CEASEFIRE_TTL_MS + 1,
    };
    const boundaryExpired: SelfAcceptedCeasefireEntry = {
      token: 2,
      fromFactionId: 4,
      toFactionId: 3,
      at: now - SELF_ACCEPT_CEASEFIRE_TTL_MS,
      fallbackTimerId: 42,
    };
    const { kept, expired } = pruneSelfAcceptedCeasefireEntries([fresh, boundaryExpired], now);
    expect(kept).toEqual([fresh]);
    expect(expired).toEqual([boundaryExpired]);
  });
});

describe('restoreHydratedNotificationsState / clearNotificationStorageState', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('restoreHydratedNotificationsState は1度だけ preReloadFactionIdRef と通知履歴を復元する', () => {
    vi.stubGlobal('sessionStorage', createMemoryStorage());
    vi.stubGlobal('localStorage', createMemoryStorage());

    const storedItem: NotificationItem = {
      id: 'n1',
      kind: 'info',
      title: 'テスト通知',
      message: '本文',
      createdAt: '2026-12-03T00:00:00Z',
      read: false,
    };
    saveStoredLastFaction(7, 3, 12);
    saveStoredNotifications({ userId: 7, seasonId: 3, items: [storedItem] });

    const notifHydratedRef = { current: false };
    const preReloadFactionIdRef = { current: 0 };
    const notifSeqMapRef = { current: new Map<string, number>() };
    let notifications: NotificationItem[] = [];
    const setNotifications = (
      updater: NotificationItem[] | ((prev: NotificationItem[]) => NotificationItem[])
    ) => {
      notifications = typeof updater === 'function' ? updater(notifications) : updater;
    };

    restoreHydratedNotificationsState({
      notifHydratedRef,
      preReloadFactionIdRef,
      notifSeqMapRef,
      setNotifications,
      userId: 7,
      seasonId: 3,
    });

    expect(notifHydratedRef.current).toBe(true);
    expect(preReloadFactionIdRef.current).toBe(12);
    expect(notifications).toEqual([storedItem]);
    expect(notifSeqMapRef.current.get('n1')).toBe(0);

    // 2回目以降は notifHydratedRef.current === true のため再実行しない
    preReloadFactionIdRef.current = 0;
    restoreHydratedNotificationsState({
      notifHydratedRef,
      preReloadFactionIdRef,
      notifSeqMapRef,
      setNotifications,
      userId: 7,
      seasonId: 3,
    });
    expect(preReloadFactionIdRef.current).toBe(0);
  });

  it('clearNotificationStorageState は通知状態・lastFaction ストレージ・preReloadFactionIdRef を初期化する', () => {
    const session = createMemoryStorage();
    const local = createMemoryStorage();
    vi.stubGlobal('sessionStorage', session);
    vi.stubGlobal('localStorage', local);

    saveStoredLastFaction(7, 3, 12);
    saveStoredNotifications({
      userId: 7,
      seasonId: 3,
      items: [
        {
          id: 'n1',
          kind: 'info',
          title: 'テスト通知',
          message: '本文',
          createdAt: '2026-12-03T00:00:00Z',
          read: false,
        },
      ],
    });
    const notifSeqMapRef = { current: new Map<string, number>([['n1', 5]]) };
    const preReloadFactionIdRef = { current: 12 };
    let notifications: NotificationItem[] = [
      {
        id: 'n1',
        kind: 'info',
        title: 'テスト通知',
        message: '本文',
        createdAt: '2026-12-03T00:00:00Z',
        read: false,
      },
    ];
    const setNotifications = (
      updater: NotificationItem[] | ((prev: NotificationItem[]) => NotificationItem[])
    ) => {
      notifications = typeof updater === 'function' ? updater(notifications) : updater;
    };

    clearNotificationStorageState({
      notifSeqMapRef,
      setNotifications,
      preReloadFactionIdRef,
    });

    expect(notifications).toEqual([]);
    expect(notifSeqMapRef.current.size).toBe(0);
    expect(preReloadFactionIdRef.current).toBe(0);
    expect(loadStoredLastFaction(7, 3)).toBe(0);
  });

  it('runNotificationMutationWithResync は API 成功時に再取得せず、失敗時にエラー通知と再同期を実行する', async () => {
    const addToast = vi.fn();
    const resync = vi.fn(async () => {});
    const unmountedRef = { current: false };

    const ok = await runNotificationMutationWithResync({
      request: async () => ({ ok: true }),
      unmountedRef,
      addToast,
      resync,
    });
    expect(ok).toBe(true);
    expect(addToast).not.toHaveBeenCalled();
    expect(resync).not.toHaveBeenCalled();

    const fail = await runNotificationMutationWithResync({
      request: async () => {
        throw new Error('500');
      },
      unmountedRef,
      addToast,
      resync,
    });
    expect(fail).toBe(false);
    expect(addToast).toHaveBeenCalledWith(
      '通知状態の同期に失敗しました。最新状態を再取得します',
      'error'
    );
    expect(resync).toHaveBeenCalledTimes(1);

    // アンマウント済みならトーストや再同期を行わない
    addToast.mockClear();
    resync.mockClear();
    unmountedRef.current = true;
    const failUnmounted = await runNotificationMutationWithResync({
      request: async () => {
        throw new Error('offline');
      },
      unmountedRef,
      addToast,
      resync,
    });
    expect(failUnmounted).toBe(false);
    expect(addToast).not.toHaveBeenCalled();
    expect(resync).not.toHaveBeenCalled();
  });
});

describe('ensureActiveServiceWorkerRegistration', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('register 時点で active が無ければ navigator.serviceWorker.ready の完了を待つ', async () => {
    const activeReg = { active: { state: 'activated' } } as unknown as ServiceWorkerRegistration;
    const installingReg = { active: null } as unknown as ServiceWorkerRegistration;
    const register = vi.fn(async () => installingReg);
    vi.stubGlobal('navigator', {
      serviceWorker: {
        register,
        ready: Promise.resolve(activeReg),
      },
    });

    const resolved = await ensureActiveServiceWorkerRegistration(1000);
    expect(register).toHaveBeenCalledWith('/sw.js', { scope: '/' });
    expect(resolved).toBe(activeReg);
  });

  it('ready がタイムアウト時間内に完了しない場合はエラーで拒否する', async () => {
    const installingReg = { active: null } as unknown as ServiceWorkerRegistration;
    vi.stubGlobal('navigator', {
      serviceWorker: {
        register: vi.fn(async () => installingReg),
        ready: new Promise<ServiceWorkerRegistration>(() => {}),
      },
    });

    await expect(ensureActiveServiceWorkerRegistration(20)).rejects.toThrow(
      'Service Worker activation timed out'
    );
  });
});

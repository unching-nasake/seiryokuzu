import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument, FakeEventTarget } from '../testFakeDom';
import { api } from '../../shared/api';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  LAST_FACTION_STORAGE_KEY,
  NOTIF_STORAGE_KEY,
  hasAnyVisibleTab,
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
  useNotificationController,
  type UseNotificationControllerParams,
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

describe('ゲーム画面の通知フック', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it.each(['表示中', '終了後'])('権限照会の完了が%sでも、所属変更と画面終了をまたいで通知を残さない', async mode => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    const container = doc.body as unknown as Element;
    const win = Object.assign(new FakeEventTarget(), { setTimeout, clearTimeout, setInterval, clearInterval });
    const sw = new FakeEventTarget();
    const status = { onchange: null };
    let grant!: () => void;
    const query = () => new Promise(resolve => { grant = () => resolve(status); });
    const queued: Array<() => void> = [];
    const request = (_name: string, run: () => void) => new Promise<void>(resolve => {
      queued.push(() => { run(); resolve(); });
    });
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', win);
    vi.stubGlobal('navigator', { serviceWorker: sw, permissions: { query }, locks: { request } });
    vi.stubGlobal('localStorage', createMemoryStorage());
    vi.stubGlobal('sessionStorage', createMemoryStorage());
    const user = { id: 1, faction_id: 2, logout_id: 'current', permissions: {}, incoming_join_requests: [{ id: 10, user_id: 9 }] };
    const state = { user, diplomacy: {}, season: { season_id: 1 } };
    const props = {
      user, stateRef: { current: state }, seasonPhase: 'active', seasonId: 1, diplomacy: state.diplomacy,
      seasonInitializedRef: { current: true }, appliedDiplomacySeqRef: { current: 0 },
      preReloadFactionIdRef: { current: 0 }, unmountedRef: { current: false },
    };
    let controller!: ReturnType<typeof useNotificationController>;
    function Host() {
      controller = useNotificationController(props as unknown as UseNotificationControllerParams);
      return null;
    }
    const history = (faction: number) => ({
      season_id: 1, unread_count: 1, items: [{
        id: faction, kind: 'faction', title: '同盟加盟申請', message: `所属${faction}`, created_at: new Date().toISOString(),
        read: false, action_kind: null, action_target_id: faction,
      }],
    });
    let respond!: () => void;
    const list = vi.spyOn(api, 'listNotifications').mockResolvedValueOnce(history(2))
      .mockImplementationOnce(() => new Promise(resolve => { respond = () => resolve(history(3)); }));
    try {
      act(() => render(h(Host, {}), container));
      queued.shift()!();
      expect(hasAnyVisibleTab()).toBe(true);
      if (mode === '表示中') {
        grant();
        await Promise.resolve();
        expect(status.onchange).toBeTypeOf('function');
      }
      controller.hydrateNotificationsIfReady(1, 1);
      await act(() => controller.fetchServerNotifications());
      expect(controller.notifications.map(n => n.message)).toEqual(['所属2']);
      expect(sessionStorage.getItem(NOTIF_STORAGE_KEY) ?? '').not.toContain('所属2');
      const oldResponse = controller.handleJoinRequestResolved;
      props.user = state.user = { ...user, faction_id: 3, incoming_join_requests: [{ id: 11, user_id: 9 }] };
      act(() => render(h(Host, {}), container));
      expect(controller.notifications).toEqual([]);
      expect(list).toHaveBeenCalledTimes(2);
      await act(async () => { respond(); await Promise.resolve(); });
      expect(controller.notifications.map(n => n.message)).toEqual(['所属3']);
      act(() => controller.setNotifications(prev => prev.map(n => ({
        ...n, actionKind: 'join_request', actionTargetId: 9, read: false,
      }))));
      act(() => oldResponse(9, 10));
      expect(controller.notifications[0].read).toBe(false);
      expect(controller.resolvedJoinReqSeqRef.current.has('3:9')).toBe(false);
      const currentResponse = controller.handleJoinRequestResolved;
      state.user = { ...props.user, id: 2, logout_id: 'other' };
      act(() => currentResponse(9, 11));
      expect(controller.notifications[0].read).toBe(false);
      state.user = props.user;
      act(() => currentResponse(9, 11));
      expect(controller.notifications[0].read).toBe(true);
      expect(sw.getListeners('message')).toHaveLength(1);
      expect(win.getListeners('storage')).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(queued).toHaveLength(1);
    } finally {
      props.unmountedRef.current = true;
      render(null, container);
    }
    if (mode === '終了後') grant();
    for (const update of queued) update();
    await Promise.resolve();
    expect(status.onchange).toBeNull();
    expect(hasAnyVisibleTab()).toBe(false);
    expect(sw.getListeners('message')).toHaveLength(0);
    expect(doc.getListeners('visibilitychange')).toHaveLength(0);
    for (const event of ['storage', 'beforeunload', 'pagehide']) expect(win.getListeners(event)).toHaveLength(0);
    expect(vi.getTimerCount()).toBe(0);
  });
});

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
    saveStoredLastFaction(7, 3, 12, 'same-login');
    saveStoredNotifications({ userId: 7, seasonId: 3, items: [storedItem] }, 'same-login');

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
      logoutId: 'same-login',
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
      logoutId: 'same-login',
      seasonId: 3,
    });
    expect(preReloadFactionIdRef.current).toBe(0);
  });

  it.each([
    ['別のログイン', 'old-login', 'new-login'],
    ['旧形式のキャッシュ', undefined, 'new-login'],
    ['本人未確認', undefined, undefined],
  ])('%sでは同一シーズンで番号が再利用されても以前の通知と所属を復元しない', (_, saved, current) => {
    vi.stubGlobal('sessionStorage', createMemoryStorage());
    saveStoredLastFaction(7, 3, 12, saved);
    saveStoredNotifications({ userId: 7, seasonId: 3, items: [{
      id: 'old', kind: 'war', title: '旧通知', message: '本文', createdAt: '2026-12-03T00:00:00Z', read: false,
    }] }, saved);
    for (const key of [NOTIF_STORAGE_KEY, LAST_FACTION_STORAGE_KEY]) {
      expect(sessionStorage.getItem(key)).not.toContain('old-login');
    }
    const setNotifications = vi.fn();
    const preReloadFactionIdRef = { current: 0 };
    const notifSeqMapRef = { current: new Map<string, number>() };
    restoreHydratedNotificationsState({
      notifHydratedRef: { current: false }, preReloadFactionIdRef, notifSeqMapRef, setNotifications,
      userId: 7, logoutId: current, seasonId: 3,
    });
    expect(preReloadFactionIdRef.current).toBe(0);
    expect(notifSeqMapRef.current.size).toBe(0);
    expect(setNotifications).not.toHaveBeenCalled();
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

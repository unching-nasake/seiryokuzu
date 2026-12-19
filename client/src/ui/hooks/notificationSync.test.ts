import { afterEach, expect, it, vi } from 'vitest';
import { AUTH_LOGOUT_SYNC_KEY, setTabVisiblePresence } from '../../shared/notifications';
import { api, ApiError } from '../../shared/api';
import { BROWSER_NOTIF_OFF_VER_KEY, BROWSER_NOTIF_PREF_KEY, loadBrowserNotifPreference, saveBrowserNotifPreference } from './notification/notificationHelpers';
import { useMetadataSync, type ReplayContext } from './useMetadataSync';
import { useNotificationController, type UseNotificationControllerParams } from './useNotificationController';
import { createNetWorkerMessageHandler } from './gameWorkers/netWorkerHandler';

const testLocks = {
  request: (_name: string, options: LockOptions | (() => unknown), run?: () => unknown) =>
    Promise.resolve(typeof options === 'function' ? options() : run?.()),
};

const effects = vi.hoisted(() => vi.fn());
const stateSetters = vi.hoisted(() => [] as Array<ReturnType<typeof vi.fn>>);

vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useEffect: effects,
  useMemo: () => ({}),
  useRef: (current: unknown) => ({ current }),
  useState: (value: unknown) => {
    const setter = vi.fn();
    stateSetters.push(setter);
    return [typeof value === 'function' ? value() : value, setter];
  },
}));

afterEach(() => {
  effects.mockClear();
  stateSetters.length = 0;
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function setup(overrides: Partial<UseNotificationControllerParams> = {}) {
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  vi.spyOn(api, 'listNotifications').mockResolvedValue({
    season_id: 1, unread_count: 1,
    items: [{
      id: 1, kind: 'info', title: '旧通知', message: '', created_at: '2026-01-01T00:00:00Z',
      read: false, action_kind: null, action_target_id: null,
    }],
  });
  vi.spyOn(api, 'markNotificationsRead').mockResolvedValue({ ok: true, updated: 1 });
  vi.spyOn(api, 'clearNotifications').mockResolvedValue({ ok: true, deleted: 1 });
  const user = { id: 1, permissions: {}, logout_id: "displayed" };
  return useNotificationController({
    user,
    stateRef: { current: { user, season: { season_id: 1 }, diplomacy: {} } },
    unmountedRef: { current: false }, seasonInitializedRef: { current: true },
    preReloadFactionIdRef: { current: 0 }, appliedDiplomacySeqRef: { current: 0 },
    ...overrides,
  } as UseNotificationControllerParams);
}

it.each(['WS既読', 'WS削除', '全件既読', '履歴削除'])('%s より前に開始した一覧を適用しない', async mode => {
  const c = setup();
  let resolveList!: () => void;
  vi.mocked(api.listNotifications).mockImplementationOnce(() => new Promise(resolve => {
    resolveList = () => resolve({
      season_id: 1, unread_count: 1,
      items: [{ id: 1, kind: 'info', title: '旧通知', message: '', created_at: '2026-01-01T00:00:00Z',
        read: false, action_kind: null, action_target_id: null }],
    });
  }));
  const old = c.fetchServerNotifications();
  if (mode === 'WS既読') c.onNotificationsRead({ all: true });
  if (mode === 'WS削除') c.clearNotifications();
  if (mode === '全件既読') c.markAllNotificationsRead();
  if (mode === '履歴削除') c.handleClearNotificationHistory();
  await vi.advanceTimersByTimeAsync(0);
  vi.mocked(c.setNotifications).mockClear();
  resolveList();
  await old;
  expect(c.setNotifications).not.toHaveBeenCalled();
  vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 0, items: [] });
  await vi.advanceTimersByTimeAsync(1500);
  expect(api.listNotifications).toHaveBeenCalledTimes(2);
  expect(c.setNotifications).toHaveBeenCalledWith([]);
});

it('削除リクエスト中の強制取得は書き込み完了を待つ', async () => {
  const c = setup();
  let finish!: () => void;
  vi.mocked(api.clearNotifications).mockImplementation(() => new Promise(resolve => {
    finish = () => resolve({ ok: true, deleted: 1 });
  }));
  c.handleClearNotificationHistory();
  const refresh = c.fetchServerNotifications({ force: true });
  expect(api.listNotifications).not.toHaveBeenCalled();
  expect(c.setNotifications).not.toHaveBeenCalled();
  finish();
  await refresh;
  expect(api.listNotifications).toHaveBeenCalledTimes(1);
});

it.each(['削除', '既読', '取得'])('セッション不一致で%sを反映せず再同期する', async mode => {
  const c = setup();
  const reload = vi.fn();
  vi.stubGlobal('location', { reload });
  const conflict = new ApiError(409, 'changed');
  vi.mocked(api.clearNotifications).mockRejectedValue(conflict);
  vi.mocked(api.markNotificationsRead).mockRejectedValue(conflict);
  vi.mocked(api.listNotifications).mockRejectedValue(conflict);
  if (mode === '削除') c.handleClearNotificationHistory();
  if (mode === '既読') c.markAllNotificationsRead();
  if (mode === '取得') await c.fetchServerNotifications();
  await vi.advanceTimersByTimeAsync(1);
  expect(c.setNotifications).not.toHaveBeenCalled();
  expect(reload).toHaveBeenCalledOnce();
});

it('別タブのログアウトは識別子が一致するセッションだけに反映する', () => {
  const reset = vi.fn();
  const pending = { current: 'retry' as string | null };
  const setLogoutUnconfirmed = vi.fn();
  setup({
    resetPrivateStateOnAuthLossRef: { current: reset },
    pendingLogoutIdRef: pending,
    setLogoutUnconfirmed,
  });
  const listen = vi.fn();
  vi.stubGlobal('addEventListener', listen);
  vi.stubGlobal('removeEventListener', vi.fn());
  vi.stubGlobal('document', { addEventListener: vi.fn(), removeEventListener: vi.fn() });
  const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(pending))!;
  const cleanup = mount();
  const [, onStorage] = listen.mock.calls.find(([event]) => event === 'storage')!;
  const send = (newValue: string) => onStorage({ key: AUTH_LOGOUT_SYNC_KEY, newValue });
  send('123');
  send('124|other');
  expect(reset).not.toHaveBeenCalled();
  expect(pending.current).toBe('retry');
  send('125|retry');
  expect(pending.current).toBeNull();
  expect(setLogoutUnconfirmed).toHaveBeenCalledWith(false);
  expect(reset).not.toHaveBeenCalled();
  send('126|displayed');
  expect(reset).toHaveBeenCalledOnce();
  cleanup();
});

it.each(['設定', 'タブ復帰', '直接同期'])(
  '別タブのOFF→ON後に%sで古い購読と再試行制限を破棄し、再登録まで代替通知する',
  async route => {
    const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    });
    const shown = vi.fn();
    vi.stubGlobal('Notification', class {
      static permission = 'granted';
      constructor(title: string) { shown(title); }
      close() {}
    });
    vi.stubGlobal('PushManager', class {});
    const sub = { endpoint: 'https://example.invalid/push', getKey: () => new Uint8Array([1]).buffer };
    vi.stubGlobal('navigator', { locks: testLocks, serviceWorker: {
      register: async () => ({ active: true, pushManager: { getSubscription: async () => sub } }),
    } });
    vi.spyOn(api, 'getPushVapidPublicKey').mockResolvedValue({
      enabled: true, public_key: btoa('\x04' + '\0'.repeat(64)).replace(/=+$/, ''),
    });
    const subscribe = vi.spyOn(api, 'subscribePush').mockResolvedValue({ ok: true });
    const listen = vi.fn();
    vi.stubGlobal('addEventListener', listen);
    vi.stubGlobal('removeEventListener', vi.fn());
    const doc = { hidden: true, addEventListener: listen, removeEventListener: vi.fn() };
    vi.stubGlobal('document', doc);
    const pending = { current: null };
    const c = setup({
      pendingLogoutIdRef: pending, logoutBusyRef: { current: false },
      resumeAllToastTimersFromHidden: vi.fn(), addToast: vi.fn(),
    });
    const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(pending))!;
    const cleanup = mount();
    const [, storage] = listen.mock.calls.find(([event]) => event === 'storage')!;
    const [, visible] = listen.mock.calls.find(([event]) => event === 'visibilitychange')!;
    expect(await c.syncWebPushSubscription(true)).toBe(true);
    saveBrowserNotifPreference(false);
    const offRecord = values.get(BROWSER_NOTIF_PREF_KEY);
    saveBrowserNotifPreference(true);
    subscribe.mockResolvedValueOnce({ ok: false });
    const notify = (title: string) => c.pushNotification('join_request', title, '', 'info', { skipToast: true, pushTarget: true });
    notify('イベント到着前');
    await vi.advanceTimersByTimeAsync(0);
    expect(shown).toHaveBeenCalledOnce();
    if (route === 'タブ復帰') {
      doc.hidden = false;
      visible();
      doc.hidden = true;
    } else if (route === '直接同期') {
      await c.syncWebPushSubscription(true);
    } else {
      storage({ key: BROWSER_NOTIF_PREF_KEY, newValue: offRecord });
    }
    await vi.advanceTimersByTimeAsync(0);
    expect(subscribe).toHaveBeenCalledTimes(2);
    expect(c.webPushSyncedUserIdRef.current).toBeNull();
    storage({ key: BROWSER_NOTIF_PREF_KEY, newValue: '1' });
    notify('再登録失敗後');
    await vi.advanceTimersByTimeAsync(0);
    expect(subscribe).toHaveBeenCalledTimes(2);
    expect(shown).toHaveBeenCalledTimes(2);
    saveBrowserNotifPreference(false);
    saveBrowserNotifPreference(true);
    storage({ key: BROWSER_NOTIF_PREF_KEY, newValue: values.get(BROWSER_NOTIF_PREF_KEY) });
    await vi.advanceTimersByTimeAsync(0);
    expect(subscribe).toHaveBeenCalledTimes(3);
    expect(c.webPushSyncedUserIdRef.current).toBe(1);
    notify('再登録成功後');
    await vi.advanceTimersByTimeAsync(0);
    expect(shown).toHaveBeenCalledTimes(2);
    cleanup();
  }
);

it.each(['ログイン', 'このタブでON'])(
  'ゲストのタブ内OFFは遅れたOFF更新番号や設定変更を受けても%sまで維持する',
  async route => {
    const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    });
    vi.stubGlobal('Notification', class { static permission = 'granted'; close() {} });
    const tab = new Map<string, string>();
    vi.stubGlobal('sessionStorage', {
      getItem: (key: string) => tab.get(key) ?? null,
      setItem: (key: string, value: string) => tab.set(key, value),
      removeItem: (key: string) => tab.delete(key),
    });
    vi.stubGlobal('navigator', { serviceWorker: {} });
    vi.stubGlobal('PushManager', class {});
    const listen = vi.fn();
    vi.stubGlobal('addEventListener', listen);
    vi.stubGlobal('removeEventListener', vi.fn());
    vi.stubGlobal('document', { hidden: true, addEventListener: vi.fn(), removeEventListener: vi.fn() });
    const pending = { current: null };
    const stateRef = { current: { user: null } } as unknown as UseNotificationControllerParams['stateRef'];
    const c = setup({
      user: null, stateRef, pendingLogoutIdRef: pending, addToast: vi.fn(),
      logoutBusyRef: { current: false }, closeNotificationsModalIfOpen: vi.fn(),
    });
    const sync = vi.fn().mockResolvedValue(true);
    c.syncWebPushSubscriptionRef.current = sync;
    const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(pending))!;
    const cleanup = mount();
    const [, storage] = listen.mock.calls.find(([event]) => event === 'storage')!;
    await c.toggleBrowserNotif();
    expect(c.browserNotifEnabledRef.current).toBe(false);
    expect(values.get(BROWSER_NOTIF_PREF_KEY)).toBe('1');
    // 同じタブで再読み込みしても、共有設定よりタブ内 OFF を優先する。
    expect(setup({ user: null, stateRef }).browserNotifEnabled).toBe(false);
    // 別タブは既に ON に戻っており、まず更新番号だけが届く。
    values.set(BROWSER_NOTIF_OFF_VER_KEY, '1');
    storage({ key: BROWSER_NOTIF_OFF_VER_KEY, newValue: '1' });
    expect(c.browserNotifEnabledRef.current).toBe(false);
    const change = (value: string) => {
      values.set(BROWSER_NOTIF_PREF_KEY, value);
      storage({ key: BROWSER_NOTIF_PREF_KEY, newValue: value });
    };
    change('0');
    change('1');
    expect(c.browserNotifEnabledRef.current).toBe(false);
    expect(sync).not.toHaveBeenCalled();
    if (route === 'ログイン') {
      stateRef.current.user = { id: 1, logout_id: 'logged-in' } as NonNullable<typeof stateRef.current.user>;
      c.resetNotifOnAuthSuccess();
      expect(sync).toHaveBeenCalledWith(true, true);
    } else {
      change('0');
      const offVersion = values.get(BROWSER_NOTIF_OFF_VER_KEY);
      const enabled = c.toggleBrowserNotif();
      await vi.advanceTimersByTimeAsync(300);
      await enabled;
      expect(values.get(BROWSER_NOTIF_PREF_KEY)).toBe('0');
      expect(values.get(BROWSER_NOTIF_OFF_VER_KEY)).toBe(offVersion);
      expect(setup({ user: null, stateRef }).browserNotifEnabled).toBe(true);
      expect(sync).not.toHaveBeenCalled();
    }
    expect(c.browserNotifEnabledRef.current).toBe(true);
    change('0');
    expect(c.browserNotifEnabledRef.current).toBe(route !== 'ログイン');
    change('1');
    expect(c.browserNotifEnabledRef.current).toBe(true);
    stateRef.current.user = null;
    expect(setup({ user: null, stateRef }).browserNotifEnabled).toBe(true);
    cleanup();
  }
);

it.each([
  ['1', 'login'], ['0', 'login'], ['1', 'me'], ['0', 'me'],
])('ゲストのタブ内OFFは共有設定(%s)を変えず、認証時だけ復元する (%s)', async (sharedValue, route) => {
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, sharedValue]]);
  const setItem = vi.fn((key: string, next: string) => { values.set(key, next); });
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem,
    removeItem: (key: string) => { values.delete(key); },
  });
  class Notification { static permission = 'granted'; }
  vi.stubGlobal('Notification', Notification);
  vi.stubGlobal('window', { PushManager: class {}, Notification });
  vi.stubGlobal('navigator', { serviceWorker: {} });

  const stateRef = { current: { user: null as { id: number; logout_id: string; permissions: Record<string, unknown> } | null, season: { season_id: 1 }, diplomacy: {} } };
  const addToast = vi.fn();
  const c = setup({
    user: null,
    stateRef: stateRef as unknown as UseNotificationControllerParams['stateRef'],
    addToast,
    logoutBusyRef: { current: false },
    closeNotificationsModalIfOpen: vi.fn(),
  });
  vi.stubGlobal('window', { PushManager: class {}, Notification });
  const syncMock = vi.fn().mockResolvedValue(true);
  c.syncWebPushSubscriptionRef.current = syncMock;

  // 共有設定が ON の場合、ゲストでこのタブだけ OFF にする。
  if (sharedValue === '1') {
    expect(c.browserNotifEnabledRef.current).toBe(true);
    await c.toggleBrowserNotif();
    expect(c.browserNotifEnabledRef.current).toBe(false);
    expect(values.get(BROWSER_NOTIF_PREF_KEY)).toBe('1');
    expect(setItem).not.toHaveBeenCalledWith(BROWSER_NOTIF_PREF_KEY, '0');
  } else {
    expect(c.browserNotifEnabledRef.current).toBe(false);
  }

  const me = { id: 1, logout_id: 'logged-in', permissions: {} };
  if (route === 'login') {
    stateRef.current.user = me;
    c.resetNotifOnAuthSuccess();
  } else {
    vi.spyOn(api, 'getMe').mockResolvedValue(me as Awaited<ReturnType<typeof api.getMe>>);
    const { refreshUserOnly } = useMetadataSync({
      ...c, stateRef, setUser: vi.fn(), userInitializedRef: { current: true },
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      apVersionRef: { current: 0 }, autoPaintVersionRef: { current: 0 },
      seasonInitializedRef: { current: false }, appliedDiplomacySeqRef: { current: 0 },
      reconcileJoinRequestNotifications: vi.fn(), reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    expect(await refreshUserOnly()).toBe(me);
    expect(c.browserNotifEnabledRef.current).toBe(sharedValue === '1');
    expect(syncMock).toHaveBeenCalledTimes(sharedValue === '1' ? 1 : 0);
    // 通常の /me では共有設定を読み直してタブの状態を上書きしない。
    values.set(BROWSER_NOTIF_PREF_KEY, sharedValue === '1' ? '0' : '1');
    c.webPushSyncedUserIdRef.current = me.id;
    expect(await refreshUserOnly()).toBe(me);
    expect(c.browserNotifEnabledRef.current).toBe(sharedValue === '1');
    if (sharedValue === '0') expect(syncMock).toHaveBeenCalledWith(false);
  }

  if (sharedValue === '1') {
    expect(c.browserNotifEnabledRef.current).toBe(true);
    expect(stateSetters.some(fn => fn.mock.calls.some(([arg]) => arg === true))).toBe(true);
    expect(syncMock).toHaveBeenCalledWith(true, true);
  } else {
    expect(c.browserNotifEnabledRef.current).toBe(false);
    expect(syncMock).toHaveBeenCalledTimes(route === 'login' ? 0 : 1);
  }
});

it('設定値だけ保存を拒否されても更新番号は進まず、別タブと操作元の復帰で再購読しない', async () => {
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1'], [BROWSER_NOTIF_OFF_VER_KEY, '7']]);
  const otherTab = vi.fn();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (key === BROWSER_NOTIF_PREF_KEY) throw new Error('denied');
      values.set(key, value);
      otherTab({ key, newValue: value });
    },
    removeItem: vi.fn(),
  });
  vi.stubGlobal('Notification', class { static permission = 'granted'; });
  vi.stubGlobal('PushManager', class {});
  const sub = { endpoint: 'https://example.invalid/push', unsubscribe: vi.fn().mockResolvedValue(true) };
  const register = vi.fn();
  vi.stubGlobal('navigator', { locks: testLocks, serviceWorker: {
    getRegistration: async () => ({ pushManager: { getSubscription: async () => sub } }), register,
  } });
  vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
  const subscribe = vi.spyOn(api, 'subscribePush').mockResolvedValue({ ok: true });
  const listen = vi.fn();
  vi.stubGlobal('addEventListener', listen);
  vi.stubGlobal('removeEventListener', vi.fn());
  const doc = { hidden: true, addEventListener: listen, removeEventListener: vi.fn() };
  vi.stubGlobal('document', doc);
  const pending = { current: null };
  const addToast = vi.fn();
  const c = setup({
    pendingLogoutIdRef: pending, logoutBusyRef: { current: false },
    resumeAllToastTimersFromHidden: vi.fn(), addToast,
  });
  const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(pending))!;
  const cleanup = mount();
  const otherPending = { current: null };
  const other = setup({ pendingLogoutIdRef: otherPending, logoutBusyRef: { current: false } });
  const [mountOther] = effects.mock.calls.find(([, deps]) => deps?.includes(otherPending))!;
  const cleanupOther = mountOther();
  otherTab.mockImplementation(listen.mock.calls.filter(([event]) => event === 'storage')[1][1]);
  expect(other.browserNotifEnabledRef.current).toBe(true);
  await c.toggleBrowserNotif();
  expect(loadBrowserNotifPreference(false)).toEqual({ enabled: true, offVersion: 7 });
  expect(otherTab).not.toHaveBeenCalledWith(expect.objectContaining({ key: BROWSER_NOTIF_OFF_VER_KEY }));
  otherTab({ key: BROWSER_NOTIF_OFF_VER_KEY, newValue: '8' });
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(addToast).toHaveBeenCalledExactlyOnceWith(expect.stringContaining('保存できません'), 'error');
  doc.hidden = false;
  listen.mock.calls.find(([event]) => event === 'visibilitychange')![1]();
  listen.mock.calls.find(([event]) => event === 'storage')![1]({ key: BROWSER_NOTIF_PREF_KEY, newValue: '1' });
  await vi.advanceTimersByTimeAsync(0);
  expect(c.browserNotifEnabledRef.current).toBe(false);
  expect(register).not.toHaveBeenCalled();
  expect(subscribe).not.toHaveBeenCalled();
  cleanupOther();
  cleanup();
});

it('旧設定を読み、OFFと再ONをそれぞれ一度の書き込みで確定する', () => {
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1'], [BROWSER_NOTIF_OFF_VER_KEY, '7']]);
  const setItem = vi.fn((key: string, value: string) => values.set(key, value));
  vi.stubGlobal('localStorage', { getItem: (key: string) => values.get(key) ?? null, setItem });
  expect(loadBrowserNotifPreference(false)).toEqual({ enabled: true, offVersion: 7 });
  expect(saveBrowserNotifPreference(false)).toBe(true);
  expect(setItem).toHaveBeenCalledTimes(1);
  expect(loadBrowserNotifPreference(true)).toEqual({ enabled: false, offVersion: 8 });
  values.set(BROWSER_NOTIF_OFF_VER_KEY, '10');
  expect(saveBrowserNotifPreference(true, 7)).toBe(false);
  expect(saveBrowserNotifPreference(true, 8)).toBe(true);
  expect(setItem).toHaveBeenCalledTimes(2);
  expect(loadBrowserNotifPreference(false)).toEqual({ enabled: true, offVersion: 8 });
});

it.each(['{', '{"enabled":true}', '{"offVersion":8}'])('壊れた通知設定から片方だけを採用しない (%s)', raw => {
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, raw], [BROWSER_NOTIF_OFF_VER_KEY, '7']]);
  vi.stubGlobal('localStorage', { getItem: (key: string) => values.get(key) ?? null });
  expect(loadBrowserNotifPreference(true)).toEqual({ enabled: false, offVersion: 0 });
});

it.each(['1', JSON.stringify({ enabled: true, offVersion: 4 })])(
  '排他非対応で保存済みON（%s）の2タブの一方をOFFにすると他方の復帰・再読込・ログインで再購読しない',
  async saved => {
    const write = vi.fn();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => key === BROWSER_NOTIF_PREF_KEY ? saved : null,
      setItem: write, removeItem: vi.fn(),
    });
    vi.stubGlobal('Notification', class { static permission = 'granted'; });
    vi.stubGlobal('PushManager', class {});
    const sub = { endpoint: 'https://example.invalid/push', unsubscribe: vi.fn().mockResolvedValue(true) };
    const manager = { getSubscription: vi.fn().mockResolvedValue(sub), subscribe: vi.fn() };
    const reg = { active: true, pushManager: manager };
    const register = vi.fn().mockResolvedValue(reg);
    vi.stubGlobal('navigator', { serviceWorker: { getRegistration: async () => reg, register } });
    const remove = vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
    const subscribe = vi.spyOn(api, 'subscribePush').mockResolvedValue({ ok: true });
    const listen = vi.fn();
    vi.stubGlobal('addEventListener', listen);
    vi.stubGlobal('removeEventListener', vi.fn());
    const doc = { hidden: true, addEventListener: listen, removeEventListener: vi.fn() };
    vi.stubGlobal('document', doc);
    const pending = { current: null };
    const tab = (pendingLogoutIdRef = { current: null }) => setup({
      logoutBusyRef: { current: false }, addToast: vi.fn(), closeNotificationsModalIfOpen: vi.fn(),
      resumeAllToastTimersFromHidden: vi.fn(), pendingLogoutIdRef,
    });
    const first = tab();
    const second = tab(pending);
    expect(first.browserNotifEnabled).toBe(true);
    expect(second.browserNotifEnabled).toBe(true);
    const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(pending))!;
    const cleanup = mount();
    await first.toggleBrowserNotif();
    expect(remove).toHaveBeenCalledExactlyOnceWith(sub.endpoint, 'displayed');
    expect(sub.unsubscribe).toHaveBeenCalledOnce();
    expect(write).not.toHaveBeenCalledWith(BROWSER_NOTIF_PREF_KEY, expect.anything());
    manager.getSubscription.mockResolvedValue(null);
    doc.hidden = false;
    listen.mock.calls.find(([event]) => event === 'visibilitychange')![1]();
    await vi.advanceTimersByTimeAsync(0);
    cleanup();
    const reloaded = tab();
    reloaded.resetNotifOnAuthSuccess();
    expect(await reloaded.syncWebPushSubscription(true, true)).toBe(false);
    expect(await reloaded.syncWebPushSubscription(false)).toBe(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(register).not.toHaveBeenCalled();
    expect(manager.subscribe).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();
    // ログアウト時には既存の宛先を引き続きサーバーへ渡せる。
    manager.getSubscription.mockResolvedValue(sub);
    expect(await reloaded.preparePushLogout('displayed', false)).toEqual([sub.endpoint]);
  }
);

it.each(['active', 'absent', 'unregistered', 'expired', 'offline', 'timeout', 'changed', 'revoked', 'during', 'visible'])(
  '排他非対応では現在のセッションの既存Pushを読み取りだけで照合する（%s）', async mode => {
    const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
    const save = vi.fn((key: string, value: string) => values.set(key, value));
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: save, removeItem: vi.fn(),
    });
    const shown = vi.fn();
    vi.stubGlobal('Notification', class {
      static permission = 'granted';
      constructor(title: string) { shown(title); }
      close() {}
    });
    vi.stubGlobal('document', { hidden: true });
    vi.stubGlobal('PushManager', class {});
    const sub = {
      endpoint: 'https://example.invalid/push',
      options: { applicationServerKey: new Uint8Array([4]).buffer },
      getKey: () => new Uint8Array([1]).buffer,
      expirationTime: mode === 'expired' ? Date.now() - 1 : null,
      unsubscribe: vi.fn(),
    };
    const manager = {
      getSubscription: vi.fn().mockResolvedValue(mode === 'absent' ? null : sub),
      subscribe: vi.fn(),
    };
    const register = vi.fn();
    vi.stubGlobal('navigator', { serviceWorker: {
      getRegistration: async () => ({ pushManager: manager }), register,
    } });
    const subscribe = vi.spyOn(api, 'subscribePush').mockResolvedValue({ ok: true });
    const remove = vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
    const check = vi.spyOn(api, 'checkPushSubscription').mockResolvedValue({ active: mode === 'active' });
    if (mode === 'offline') check.mockRejectedValue(new Error('offline'));
    if (mode === 'revoked') check.mockRejectedValue(new ApiError(409, 'changed'));
    if (mode === 'timeout') check.mockReturnValue(new Promise(() => {}));
    const user = { id: 1, permissions: {}, logout_id: 'displayed' };
    const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
    const controller = setup({
      stateRef: stateRef as unknown as UseNotificationControllerParams['stateRef'],
      logoutBusyRef: { current: false }, addToast: vi.fn(),
    });
    if (mode === 'changed') check.mockImplementation(async () => {
      user.logout_id = 'next';
      return { active: false };
    });
    const notify = (title: string) => controller.pushNotification('join_request', title, '', 'info', { skipToast: true, pushTarget: true });
    let finish!: (value: { active: boolean }) => void;
    if (mode === 'during' || mode === 'visible') check.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    notify('通知1');
    notify('通知2');
    await vi.advanceTimersByTimeAsync(0);
    if (mode === 'timeout') {
      expect(shown).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(2000);
    }
    expect(manager.getSubscription).toHaveBeenCalledOnce();
    if (mode === 'absent' || mode === 'expired') expect(check).not.toHaveBeenCalled();
    else expect(check).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ endpoint: sub.endpoint }), expect.any(String), 'displayed', expect.any(AbortSignal)
    );
    expect(shown).toHaveBeenCalledTimes(['active', 'changed', 'revoked', 'during', 'visible'].includes(mode) ? 0 : 2);
    if (mode === 'visible') {
      // 通知枠を取得した後、購読照合の応答を待つ間に他タブが前面に戻る。
      setTabVisiblePresence('other', true);
      finish({ active: false });
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).not.toHaveBeenCalled();
    }
    if (mode === 'during') {
      // 先発の応答を保留したまま別タブで解除。後着分は次の照合で購読なしになる。
      manager.getSubscription.mockResolvedValue(null);
      notify('解除後');
      await vi.advanceTimersByTimeAsync(0);
      expect(manager.getSubscription).toHaveBeenCalledTimes(2);
      expect(check).toHaveBeenCalledOnce();
      finish({ active: true });
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).toHaveBeenCalledOnce();
      expect(shown.mock.calls[0][0]).toContain('解除後');
    }
    if (mode === 'active') {
      // WebSocket のみの通知は、購読が有効でも照合せず表示する。
      controller.syncEndgameBoostAndNotify(false, 1);
      controller.syncEndgameBoostAndNotify(true, 1);
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).toHaveBeenCalledOnce();
      expect(shown.mock.calls[0][0]).toContain('終盤ブースト');
      expect(manager.getSubscription).toHaveBeenCalledOnce();
      shown.mockClear();
      // 別タブで解除した後は以前の照合結果を使わない。
      manager.getSubscription.mockResolvedValue(null);
      notify('解除後');
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).toHaveBeenCalledOnce();
    }
    expect(register).not.toHaveBeenCalled();
    expect(manager.subscribe).not.toHaveBeenCalled();
    expect(sub.unsubscribe).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();
    expect(remove).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalledWith(BROWSER_NOTIF_PREF_KEY, expect.anything());
    expect(save).not.toHaveBeenCalledWith(BROWSER_NOTIF_OFF_VER_KEY, expect.anything());
  }
);

it('本人情報の取得中に届いた参加申請は旧応答→通知履歴の順に返っても既読化・既読送信されない', async () => {
  const appliedUserSeqRef = { current: -1 };
  const appliedDiplomacySeqRef = { current: -1 };
  const pendingUserEventsRef: { current: Array<{ event: unknown; wsGen?: number; queuedAtMs: number; queuedSeq?: number }> } = {
    current: [],
  };
  const replayContextRef: { current: ReplayContext | null } = { current: null };
  const replayItemQueuedAtRef = { current: 0 };
  const stateRef = {
    current: {
      user: null as unknown,
      season: { season_id: 1, phase: 'active' },
      diplomacy: {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [],
        alliance_invites: [],
        cession_proposals: [],
      },
    },
  };
  const c = setup({
    stateRef: stateRef as never,
    addToast: vi.fn(),
    seasonInitializedRef: { current: true },
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
  });
  const markRead = vi.spyOn(api, 'markNotificationsRead').mockResolvedValue({ ok: true, updated: 0 });
  const listNotifs = vi.spyOn(api, 'listNotifications').mockResolvedValue({
    season_id: 1,
    items: [
      {
        id: 901,
        kind: 'join_request',
        title: '参加申請',
        message: 'bob から参加申請が届きました',
        read: false,
        action_kind: 'join_request',
        action_target_id: 77,
        created_at: new Date().toISOString(),
      },
    ],
  } as unknown as Awaited<ReturnType<typeof api.listNotifications>>);

  // 1) /me 開始時点の seq を記録
  const seqAtMeStart = c.notifSeqRef.current;
  const userFetchStartMs = Date.now();

  // 2) /me 進行中に参加申請 WS イベントが到着し、実際の受信順でキューに入る
  const queuedSeq = ++c.notifSeqRef.current;
  pendingUserEventsRef.current.push({
    event: { type: 'faction_join_request_created', faction_id: 10, user_id: 77, username: 'bob' },
    queuedAtMs: userFetchStartMs,
    queuedSeq,
  });

  // 3) 旧 /me 応答（申請者 77 が含まれない）が返り、保留イベントを再生する
  const staleMe = {
    id: 1,
    username: 'leader',
    logout_id: 'sess-1',
    faction_id: 10,
    permissions: { can_manage_members: true, can_ceasefire: true, is_leader: true, is_vice_leader: false },
    incoming_join_requests: [],
  };
  stateRef.current.user = staleMe;
  appliedUserSeqRef.current = seqAtMeStart;

  const { replayPendingUserEvents } = await import('./useMetadataSync');
  const { processServerEvent } = await import('./processServerEvent');
  const scheduleUserRefresh = vi.fn();
  replayPendingUserEvents({
    clearUserInitRetry: vi.fn(),
    userInitializedRef: { current: false },
    pendingUserEventsRef,
    replayContextRef,
    replayItemQueuedAtRef,
    preReloadFactionIdRef: { current: 0 },
    unmountedRef: { current: false },
    wsGenRef: { current: 1 },
    ctx: {
      seqOverride: seqAtMeStart,
      userSeqAtStart: seqAtMeStart,
      diplomacySeqAtStart: -1,
      userFetchStartMs,
      diplomacyFetchStartMs: 0,
    },
    processServerEvent: (ev) => {
      processServerEvent(ev, {
        stateRef,
        modalRef: { current: null },
        replayContextRef,
        replayItemQueuedAtRef,
        pushNotification: c.pushNotification,
        setFactionRefreshSeq: vi.fn(),
        scheduleUserRefresh,
      } as unknown as Parameters<typeof processServerEvent>[1]);
    },
  });

  // 旧 /me 応答での照合では未読のまま保たれ、再取得が予約される
  c.reconcileJoinRequestNotifications(staleMe as never, seqAtMeStart);
  expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);

  // 4) 続いて通知履歴が返りローカル通知がサーバーID(901)へ統合される
  await c.fetchServerNotificationsRef.current({ force: true });
  expect(listNotifs).toHaveBeenCalledTimes(1);
  // 未対応通知が誤って既読送信されていないこと
  expect(markRead).not.toHaveBeenCalled();

  let latestNotifs: Array<{ serverId?: number; read: boolean }> = [];
  for (const setter of stateSetters) {
    for (const [arg] of setter.mock.calls) {
      if (Array.isArray(arg) && arg.some((x) => x?.serverId === 901)) {
        latestNotifs = arg;
      } else if (typeof arg === 'function' && latestNotifs.length > 0) {
        const next = arg(latestNotifs);
        if (Array.isArray(next) && next.some((x) => x?.serverId === 901)) {
          latestNotifs = next;
        }
      }
    }
  }
  expect(latestNotifs.find((n) => n.serverId === 901)?.read).toBe(false);
});

it('通知履歴が先に返り一覧更新が遅延・失敗しても未対応通知を既読にせず、受信後の正式一覧でだけ解決判定する', async () => {
  const appliedUserSeqRef = { current: 2 };
  const appliedDiplomacySeqRef = { current: 2 };
  const onNeedActionableListRefresh = vi.fn();
  const stateRef = {
    current: {
      user: {
        id: 1,
        username: 'leader',
        logout_id: 'sess-2',
        faction_id: 10,
        permissions: { can_manage_members: true, can_ceasefire: true, is_leader: true, is_vice_leader: false },
        incoming_join_requests: [],
      },
      season: { season_id: 1, phase: 'active' },
      diplomacy: {
        viewer_user_id: 1,
        viewer_faction_id: 10,
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [],
        alliance_invites: [],
        cession_proposals: [],
      },
    },
  };
  const c = setup({
    stateRef: stateRef as never,
    seasonInitializedRef: { current: true },
    appliedDiplomacySeqRef,
    appliedUserSeqRef,
    onNeedActionableListRefreshRef: { current: onNeedActionableListRefresh },
  });
  c.notifSeqRef.current = 2;

  const markRead = vi.spyOn(api, 'markNotificationsRead').mockResolvedValue({ ok: true, updated: 0 });
  vi.spyOn(api, 'listNotifications').mockResolvedValue({
    season_id: 1,
    items: [
      {
        id: 951,
        kind: 'join_request',
        title: '参加申請',
        message: 'carol から参加申請が届きました',
        read: false,
        action_kind: 'join_request',
        action_target_id: 88,
        created_at: new Date().toISOString(),
      },
      {
        id: 952,
        kind: 'ceasefire',
        title: '停戦提案',
        message: '「青国」から停戦提案が届きました',
        read: false,
        action_kind: 'ceasefire_offer',
        action_target_id: 20,
        created_at: new Date().toISOString(),
      },
    ],
  } as unknown as Awaited<ReturnType<typeof api.listNotifications>>);

  // 1) 一覧更新が完了する前（古い appliedUserSeq=2 / appliedDiplomacySeq=2）に通知履歴が先に返る
  await c.fetchServerNotificationsRef.current({ force: true });
  expect(markRead).not.toHaveBeenCalled();
  expect(onNeedActionableListRefresh).toHaveBeenCalledWith({
    joinRequest: true,
    diplomacy: true,
  });

  // 2) 通知受信前に開始していた旧一覧応答（seq=2）が遅着しても既読化されない
  c.reconcileJoinRequestNotifications(stateRef.current.user as never, 2);
  c.reconcileCeasefireNotifications(stateRef.current.diplomacy as never, 10, true, 2, 2);

  // 最新の通知リストを確認（両方とも未読のまま）
  const readStatesAfterStale = ((): Array<{ serverId?: number; read: boolean }> => {
    let items: Array<{ serverId?: number; read: boolean }> = [];
    for (const setter of stateSetters) {
      for (const [arg] of setter.mock.calls) {
        if (Array.isArray(arg) && arg.some((x) => x?.serverId === 951)) {
          items = arg;
        } else if (typeof arg === 'function' && items.length > 0) {
          const next = arg(items);
          if (Array.isArray(next) && next.some((x) => x?.serverId === 951)) {
            items = next;
          }
        }
      }
    }
    return items;
  })();
  expect(readStatesAfterStale.find((n) => n.serverId === 951)?.read).toBe(false);
  expect(readStatesAfterStale.find((n) => n.serverId === 952)?.read).toBe(false);

  // 3) 通知受信後に開始した正式な一覧（seqAfter >= notifSeqRef.current）で不在なら解決判定される
  const seqAfter = c.notifSeqRef.current;
  c.reconcileJoinRequestNotifications(stateRef.current.user as never, seqAfter);
  c.reconcileCeasefireNotifications(stateRef.current.diplomacy as never, 10, true, seqAfter, seqAfter);
  const readStatesAfterFresh = ((): Array<{ serverId?: number; read: boolean }> => {
    let items: Array<{ serverId?: number; read: boolean }> = [];
    for (const setter of stateSetters) {
      for (const [arg] of setter.mock.calls) {
        if (Array.isArray(arg) && arg.some((x) => x?.serverId === 951)) {
          items = arg;
        } else if (typeof arg === 'function' && items.length > 0) {
          const next = arg(items);
          if (Array.isArray(next) && next.some((x) => x?.serverId === 951)) {
            items = next;
          }
        }
      }
    }
    return items;
  })();
  expect(readStatesAfterFresh.find((n) => n.serverId === 951)?.read).toBe(true);
  expect(readStatesAfterFresh.find((n) => n.serverId === 952)?.read).toBe(true);
});

it('取り下げ済みの旧割譲提案が既読でも、同文・近い時刻の別ID再提案は未読のまま維持され DB へ誤って既読同期されない', async () => {
  const c = setup({ addToast: vi.fn() });
  const nowIso = new Date().toISOString();
  // ローカルに取り下げ済み・既読の旧割譲提案 (#101) がある状態
  c.notificationsRef.current = [
    {
      id: 'loc-cession-101',
      kind: 'cession',
      title: '割譲提案',
      message: '青国から領土割譲の提案が届きました',
      createdAt: nowIso,
      read: true,
      actionKind: 'cession_offer',
      actionTargetId: 101,
    },
  ];

  vi.mocked(api.listNotifications).mockResolvedValueOnce({
    season_id: 1,
    unread_count: 2,
    items: [
      {
        id: 701,
        kind: 'cession',
        title: '割譲提案',
        message: '青国から領土割譲の提案が届きました',
        created_at: nowIso,
        read: false,
        action_kind: 'cession_offer',
        action_target_id: 101,
      },
      {
        id: 702,
        kind: 'cession',
        title: '割譲提案',
        message: '青国から領土割譲の提案が届きました',
        created_at: nowIso,
        read: false,
        action_kind: 'cession_offer',
        action_target_id: 102,
      },
    ],
  });
  vi.mocked(api.markNotificationsRead).mockClear();

  await c.fetchServerNotifications({ force: true });

  // DB 既読同期は旧提案 (701) のみ送信され、別ID再提案 (702) は含まれない
  expect(api.markNotificationsRead).toHaveBeenCalledTimes(1);
  expect(api.markNotificationsRead).toHaveBeenCalledWith('displayed', {
    all: false,
    ids: [701],
  });
  const latestMerged = vi
    .mocked(c.setNotifications)
    .mock.calls.find((args) => Array.isArray(args[0]))?.[0] as Array<{
    serverId?: number;
    read: boolean;
  }>;
  expect(latestMerged.find((n) => n.serverId === 701)?.read).toBe(true);
  expect(latestMerged.find((n) => n.serverId === 702)?.read).toBe(false);
});

it('共通IDのWS通知は別タブ既読で即時反映し、照合不能時は再取得を1回にまとめて予約して同期する', async () => {
  const c = setup({ addToast: vi.fn() });
  const nowIso = new Date().toISOString();

  // 1) 共通ID付きWS通知(501)は別タブ既読で即座に既読化され、不要な再取得を予約しない
  c.pushNotification('war', '共通ID通知', 'm1', 'war', { skipToast: true, serverId: 501 });
  vi.mocked(api.listNotifications).mockClear();
  c.onNotificationsRead({ all: false, ids: [501] });
  expect(c.notificationsRef.current.find((n) => n.serverId === 501)?.read).toBe(true);
  await vi.advanceTimersByTimeAsync(2000);
  expect(api.listNotifications).not.toHaveBeenCalled();

  // 2) serverId 未紐付けの永続WS通知がある状態で照合不能な別タブ既読を連続受信 -> 再取得は1回に集約
  c.pushNotification('war', '未紐付け通知', 'm2', 'war', { skipToast: true });
  vi.mocked(api.listNotifications).mockResolvedValueOnce({
    season_id: 1,
    unread_count: 0,
    items: [
      {
        id: 501,
        kind: 'war',
        title: '共通ID通知',
        message: 'm1',
        created_at: nowIso,
        read: true,
        action_kind: null,
        action_target_id: null,
      },
      {
        id: 502,
        kind: 'war',
        title: '未紐付け通知',
        message: 'm2',
        created_at: nowIso,
        read: true,
        action_kind: null,
        action_target_id: null,
      },
    ],
  });
  c.onNotificationsRead({ all: false, ids: [502] });
  c.onNotificationsRead({ all: false, ids: [503] });
  await vi.advanceTimersByTimeAsync(1500);
  expect(api.listNotifications).toHaveBeenCalledTimes(1);
  expect(c.notificationsRef.current.find((n) => n.serverId === 502)?.read).toBe(true);
});

it('別タブ削除ではローカル専用通知と削除後の新着を維持し、切断中の削除と再接続後の復元も照合する', async () => {
  const user = { id: 1, permissions: {}, logout_id: 'displayed' };
  const stateRef = {
    current: { user, season: { season_id: 1 }, diplomacy: {} },
  };
  const seasonInitializedRef = { current: true };
  const c = setup({
    user: user as never,
    stateRef: stateRef as never,
    seasonInitializedRef,
    addToast: vi.fn(),
  });

  // 1) ローカル専用通知 + 永続WS通知を積んだ状態で別タブ削除を受信
  c.pushNotification('info', '開催フェーズ開始', 'ローカル専用', 'success', {
    skipToast: true,
    localOnly: true,
  });
  c.pushNotification('war', '削除対象通知', 'm1', 'war', { skipToast: true, serverId: 801 });
  c.clearNotifications(); // onNotificationsCleared
  expect(c.notificationsRef.current.map((n) => n.title)).toEqual(['開催フェーズ開始']);

  // 2) 削除後に届いた新着WS通知（共通IDあり・未紐付け）は維持される
  c.pushNotification('war', '切断前・共通ID通知', 'm2', 'war', { skipToast: true, serverId: 802 });
  c.pushNotification('war', '切断前・未紐付け通知', 'm3', 'war', { skipToast: true });
  expect(c.notificationsRef.current).toHaveLength(3);

  // 3) WS 切断中に別タブで全削除され、さらに新しいサーバー通知(803)が発生した想定
  let resolveReconnectList!: () => void;
  const nowIso = new Date().toISOString();
  vi.mocked(api.listNotifications).mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        resolveReconnectList = () =>
          resolve({
            season_id: 1,
            unread_count: 1,
            items: [
              {
                id: 803,
                kind: 'war',
                title: '切断中に発生した新着',
                message: 'm4',
                created_at: nowIso,
                read: false,
                action_kind: null,
                action_target_id: null,
              },
            ],
          });
      })
  );

  const handler = createNetWorkerMessageHandler(
    {
      params: {
        buffersRef: { current: null },
        bufferGenRef: { current: 1 },
        wsGenRef: { current: 1 },
        stateRef: stateRef as never,
        seasonInitializedRef,
        hasWsConnectedOnceRef: { current: true },
        wsDisconnectTimerRef: { current: null },
        wsDisconnectToastShownRef: { current: false },
        onlineCountFromWsRef: { current: false },
        rejectAllBatchWaitersRef: { current: vi.fn() },
        sentActionQueueRef: { current: [] },
        addToast: vi.fn(),
        setWsConnected: vi.fn(),
        scheduleNotifReconnectFetch: c.scheduleNotifReconnectFetch,
      } as never,
      renderer: {} as never,
      logicWorker: { postMessage: vi.fn() } as never,
    } as never,
    vi.fn()
  );

  // 切断 -> 再接続で履歴再取得が予約される
  handler({ data: { type: 'wsStatus', connected: false } } as MessageEvent);
  handler({ data: { type: 'wsStatus', connected: true } } as MessageEvent);
  await vi.advanceTimersByTimeAsync(1500);
  expect(api.listNotifications).toHaveBeenCalledTimes(1);

  // 履歴取得の応答待ち中に届いた新着WS通知は、応答適用後も消されず維持される
  c.pushNotification('war', '再接続フェッチ中の新着WS', 'm5', 'war', { skipToast: true });
  resolveReconnectList();
  await Promise.resolve();
  await Promise.resolve();

  const titles = c.notificationsRef.current.map((n) => n.title);
  expect(titles).toContain('開催フェーズ開始'); // ローカル専用は維持
  expect(titles).toContain('再接続フェッチ中の新着WS'); // フェッチ開始後の新着は維持
  expect(titles).toContain('切断中に発生した新着'); // サーバー側の新着は復元
  expect(titles).not.toContain('切断前・共通ID通知'); // 切断中の別タブ削除を反映
  expect(titles).not.toContain('切断前・未紐付け通知'); // 切断中の別タブ削除を反映
});

it.each(['本人', 'アカウント変更', '所属変更', '再ログイン', '宛先違い'])('申請履歴は取得時の本人と所属が一致したときだけ反映する %s', async mode => {
  const user = { id: 1, faction_id: 2, logout_id: 'session', permissions: {} };
  const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
  const c = setup({ stateRef: stateRef as UseNotificationControllerParams['stateRef'] });
  let release!: () => void;
  vi.mocked(api.listNotifications).mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve({ season_id: 1, unread_count: 1, items: [{
      id: 3, kind: 'faction', title: '同盟加盟申請', message: '申請元', created_at: '2026-01-01T00:00:00Z',
      read: false, action_kind: null, action_target_id: mode === '宛先違い' ? 3 : 2,
    }] });
  }));
  const pending = c.fetchServerNotifications();
  if (mode === 'アカウント変更') user.id++;
  if (mode === '所属変更') user.faction_id++;
  if (mode === '再ログイン') user.logout_id = 'new';
  release();
  await pending;
  if (mode === '本人') expect(c.setNotifications).toHaveBeenCalledWith([expect.objectContaining({ message: '申請元' })]);
  else if (mode === '宛先違い') expect(c.setNotifications).toHaveBeenCalledWith([]);
  else expect(c.setNotifications).not.toHaveBeenCalled();
});

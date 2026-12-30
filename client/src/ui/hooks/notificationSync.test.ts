import { afterEach, expect, it, vi } from 'vitest';
import { AUTH_LOGOUT_SYNC_KEY, setTabVisiblePresence } from '../../shared/notifications';
import { api, ApiError } from '../../shared/api';
import * as sound from '../../shared/sound';
import { isToastDisabled, setToastDisabled } from '../../shared/toast';
import { executeRespondCeasefire } from '../modals/ceasefireActions';
import { useToastManager } from '../useToastManager';
import { BROWSER_NOTIF_OFF_VER_KEY, BROWSER_NOTIF_PREF_KEY, loadBrowserNotifPreference, saveBrowserNotifPreference } from './notification/notificationHelpers';
import { useMetadataSync, type ReplayContext } from './useMetadataSync';
import { useAppViewCallbacks, type UseAppViewCallbacksParams } from './useAppViewCallbacks';
import { useNotificationController, type UseNotificationControllerParams } from './useNotificationController';
import { createNetWorkerMessageHandler } from './gameWorkers/netWorkerHandler';

const testLocks = {
  request: (_name: string, options: LockOptions | (() => unknown), run?: () => unknown) =>
    Promise.resolve(typeof options === 'function' ? options() : run?.()),
};

const effects = vi.hoisted(() => vi.fn());
const stateSetters = vi.hoisted(() => [] as Array<ReturnType<typeof vi.fn>>);

vi.mock('preact/hooks', () => ({
  useCallback: (fn: (...args: unknown[]) => unknown) => vi.fn(fn),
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
  setToastDisabled(false);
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

it.each(['新着のみ', '一覧取得中の新着', '既存と混在', 'タブ内限定', '削除済み', '再接続'])(
  '一覧を開いたまま読んだ通知はIDが分かり次第まとめて既読にする（%s）', async mode => {
    const c = setup();
    const early = mode === '一覧取得中の新着' ? c.fetchServerNotifications() : null;
    const localOnly = mode === 'タブ内限定';
    const ids = new Set<string>();
    if (mode === '既存と混在') {
      ids.add(c.pushNotification('info', '旧通知', '', 'info', { skipToast: true, serverId: 1 })!);
    }
    for (const title of ['新着A', '新着B']) {
      ids.add(c.pushNotification('info', title, '', 'info', { skipToast: true, localOnly })!);
    }
    c.markNotificationsReadByIds(ids);
    await early;
    await vi.advanceTimersByTimeAsync(0);
    if (mode === '削除済み' || mode === '再接続') c.clearNotifications();
    if (mode === '再接続') c.scheduleNotifReconnectFetch();
    vi.mocked(api.listNotifications).mockClear().mockResolvedValue({
      season_id: 1, unread_count: 2, items: ['新着A', '新着B'].map((title, index) => ({
        id: index + 2, title, message: '', kind: 'info', created_at: new Date().toISOString(),
        read: false, action_kind: null, action_target_id: null,
      })),
    });
    await vi.advanceTimersByTimeAsync(1500);
    if (localOnly || mode === '削除済み') {
      expect(api.listNotifications).not.toHaveBeenCalled();
      expect(api.markNotificationsRead).not.toHaveBeenCalled();
      return;
    }
    expect(api.listNotifications).toHaveBeenCalledOnce();
    if (mode === '再接続') {
      expect(api.markNotificationsRead).not.toHaveBeenCalled();
      return;
    }
    expect(api.markNotificationsRead).toHaveBeenCalledTimes(mode === '既存と混在' ? 2 : 1);
    expect(api.markNotificationsRead).toHaveBeenLastCalledWith('displayed', {
      all: false, ids: expect.arrayContaining([2, 3]),
    });
    expect(c.notificationsRef.current.map(n => n.read)).toEqual([true, true]);
  }
);

it.each(['成功', '通信失敗'])('一覧取得中に既読にしたWS通知を統合後のIDにも同期する（%s）', async mode => {
  const addToast = vi.fn();
  const c = setup({ addToast });
  const itemId = c.pushNotification('info', '結果', '確定', 'info', { skipToast: true })!;
  vi.mocked(api.listNotifications).mockResolvedValue({
    season_id: 1, unread_count: 1,
    items: [{ id: 67, kind: 'info', title: '結果', message: '確定', created_at: new Date().toISOString(),
      read: false, action_kind: null, action_target_id: null }],
  });
  if (mode === '通信失敗') vi.mocked(api.markNotificationsRead).mockRejectedValueOnce(new Error('offline'));
  const refresh = c.fetchServerNotifications();
  c.markNotificationsReadByIds(new Set([itemId]));
  await refresh;
  await vi.advanceTimersByTimeAsync(0);
  expect(api.markNotificationsRead).toHaveBeenCalledExactlyOnceWith('displayed', { all: false, ids: [67] });
  expect(c.notificationsRef.current).toMatchObject([{ serverId: 67, read: mode === '成功' }]);
  expect(api.listNotifications).toHaveBeenCalledTimes(mode === '成功' ? 1 : 2);
  if (mode === '通信失敗') expect(addToast).toHaveBeenCalledWith(expect.any(String), 'error');
});

it.each(['成功', '通信失敗'])('履歴削除の応答をシーズン切替後に反映しない（%s）', async mode => {
  const addToast = vi.fn();
  const stateRef = { current: { user: { id: 1, logout_id: 'displayed' }, season: { season_id: 1 } } };
  const c = setup({ addToast, stateRef: stateRef as UseNotificationControllerParams['stateRef'] });
  c.pushNotification('info', '前期', '', 'info', { skipToast: true, serverId: 1 });
  if (mode === '通信失敗') vi.mocked(api.clearNotifications).mockRejectedValueOnce(new Error('offline'));
  c.handleClearNotificationHistory();
  stateRef.current.season.season_id++;
  c.clearNotifications();
  c.pushNotification('info', '今期', '', 'info', { skipToast: true, serverId: 1 });
  await vi.advanceTimersByTimeAsync(0);
  expect(c.notificationsRef.current).toMatchObject([{ title: '今期' }]);
  expect(addToast).not.toHaveBeenCalled();
  expect(api.listNotifications).not.toHaveBeenCalled();
});

it('履歴削除の確定前に届いた新着だけを直後の操作対象に残す', async () => {
  const c = setup();
  c.pushNotification('info', '旧通知', '', 'info', { skipToast: true });
  c.handleClearNotificationHistory();
  c.pushNotification('info', '新着', '', 'info', { skipToast: true });
  await vi.advanceTimersByTimeAsync(0);
  expect(c.notificationsRef.current).toMatchObject([{ title: '新着' }]);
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

function setupHiddenTab() {
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
  });
  vi.stubGlobal('navigator', { locks: testLocks });
  vi.stubGlobal('document', { hidden: true });
  const shown = vi.fn();
  vi.stubGlobal('Notification', class {
    static permission = 'granted';
    close = vi.fn();
    constructor(title: string) { shown(title, this); }
  });
  const notice = vi.spyOn(sound, 'playNoticeSound').mockImplementation(() => {});
  const stateRef = { current: {
    user: { id: 1, permissions: {}, logout_id: 'displayed' }, season: { season_id: 1 }, diplomacy: {},
  } };
  const c = setup({
    stateRef: stateRef as UseNotificationControllerParams['stateRef'],
    logoutBusyRef: { current: false }, addToast: vi.fn(),
    closeNotificationsModalIfOpen: vi.fn(),
  });
  return { c, shown, notice, stateRef, values };
}

it.each(['既読', '削除', 'タブ復帰', 'ログイン変更', 'シーズン変更'])(
  '非表示中に発火待ちになった表示・音声を取り消す（%s）', async mode => {
    const { c, shown, notice, stateRef } = setupHiddenTab();
    c.pushNotification('info', '表示待ち', '', 'info', { serverId: 1 });
    c.browserNotifEnabledRef.current = false;
    c.pushNotification('info', '音声待ち', '', 'info', { serverId: 2 });
    c.browserNotifEnabledRef.current = true;
    c.pushNotification('info', '未読', '', 'info', { read: false, skipToast: true });
    if (mode === '既読') c.onNotificationsRead({ ids: [1, 2] });
    if (mode === '削除') c.clearNotifications();
    if (mode === 'タブ復帰') c.closeActiveBrowserNotifs({ includeTest: false });
    if (mode === 'ログイン変更') stateRef.current.user.logout_id = 'new';
    if (mode === 'シーズン変更') stateRef.current.season.season_id++;
    await vi.advanceTimersByTimeAsync(0);
    expect(notice).not.toHaveBeenCalled();
    expect(shown.mock.calls.map(([title]) => title)).toEqual(mode === '既読' ? ['勢力図 - 未読'] : []);
  }
);

it('同文の別提案は区別し、部分既読と削除で対象の表示だけを閉じる', async () => {
  const { c, shown } = setupHiddenTab();
  for (const actionTargetId of [1, 2, 2]) {
    c.pushNotification('cession', '割譲提案', '同じ本文', 'info', {
      actionKind: 'cession_offer', actionTargetId, serverId: actionTargetId,
    });
  }
  await vi.advanceTimersByTimeAsync(0);
  expect(shown).toHaveBeenCalledTimes(2);
  const first = shown.mock.calls[0][1];
  const second = shown.mock.calls[1][1];
  c.onNotificationsRead({ ids: [1] });
  expect(first.close).toHaveBeenCalledOnce();
  expect(first.onclick).toBeNull();
  expect(second.close).not.toHaveBeenCalled();
  c.clearNotifications();
  expect(second.close).toHaveBeenCalledOnce();
});

it('履歴のID統合後も未読なら表示し、そのIDで既読になったら閉じる', async () => {
  const { c, shown } = setupHiddenTab();
  vi.mocked(api.listNotifications).mockResolvedValue({
    season_id: 1, unread_count: 1,
    items: [{ id: 89, kind: 'info', title: '統合', message: '', created_at: new Date().toISOString(),
      read: false, action_kind: null, action_target_id: null }],
  });
  const refresh = c.fetchServerNotifications();
  c.pushNotification('info', '統合', '', 'info');
  await refresh;
  await vi.advanceTimersByTimeAsync(0);
  expect(shown).toHaveBeenCalledOnce();
  c.onNotificationsRead({ ids: [89] });
  expect(shown.mock.calls[0][1].close).toHaveBeenCalledOnce();
});

async function setupSubscribedTab() {
  const tab = setupHiddenTab();
  const { c } = tab;
  vi.stubGlobal('PushManager', class {});
  const sub = {
    endpoint: 'https://example.invalid/push', getKey: () => new Uint8Array([1]).buffer,
    unsubscribe: vi.fn().mockResolvedValue(true),
  };
  const reg = {
    active: true, pushManager: { getSubscription: async () => sub },
    showNotification: vi.fn().mockResolvedValue(undefined), getNotifications: vi.fn().mockResolvedValue([]),
  };
  const serviceWorker = { register: async () => reg, getRegistration: vi.fn().mockResolvedValue(reg) };
  vi.stubGlobal('navigator', { locks: testLocks, serviceWorker });
  vi.spyOn(api, 'getPushVapidPublicKey').mockResolvedValue({
    enabled: true, public_key: btoa('\x04' + '\0'.repeat(64)).replace(/=+$/, ''),
  });
  vi.spyOn(api, 'subscribePush').mockResolvedValue({ ok: true });
  vi.spyOn(api, 'checkPushSubscription').mockResolvedValue({ active: false });
  expect(await c.syncWebPushSubscription(true)).toBe(true);
  return { ...tab, reg, serviceWorker, sub };
}

it('セッション失効で旧購読の待ちを解除し、新ログインの同期を妨げない', async () => {
  const { c, stateRef, reg, sub } = await setupSubscribedTab();
  let release!: () => void;
  vi.spyOn(reg.pushManager, 'getSubscription').mockReturnValueOnce(new Promise(resolve => {
    release = () => resolve(sub);
  }));
  const old = c.syncWebPushSubscription(true, true);
  await vi.advanceTimersByTimeAsync(0);
  expect(reg.pushManager.getSubscription).toHaveBeenCalledOnce();
  c.resetNotifOnLoggedOut();
  stateRef.current.user.logout_id = 'next';
  const synced = vi.fn();
  void c.syncWebPushSubscription(true, true).then(synced);
  await vi.advanceTimersByTimeAsync(0);
  expect(synced).toHaveBeenCalledExactlyOnceWith(true);
  release();
  expect(await old).toBe(false);
  expect(api.subscribePush).toHaveBeenCalledTimes(2);
  expect(api.subscribePush).toHaveBeenLastCalledWith(expect.anything(), 'next');
});

it('表示に失敗した後も次のOFF操作でブラウザとサーバーの購読を解除できる', async () => {
  const { c, sub, reg } = await setupSubscribedTab();
  vi.stubGlobal('Notification', class {
    static permission = 'granted';
    constructor() { throw new TypeError('use showNotification'); }
  });
  reg.showNotification.mockRejectedValueOnce(new Error('unavailable'));
  vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
  c.pushNotification('info', '終盤', 'ブースト', 'info', { localOnly: true });
  await vi.advanceTimersByTimeAsync(0);
  await c.toggleBrowserNotif();
  expect(api.unsubscribePush).toHaveBeenCalledExactlyOnceWith(sub.endpoint, 'displayed');
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(c.browserNotifEnabledRef.current).toBe(false);
  expect(loadBrowserNotifPreference(true).enabled).toBe(false);
});

it.each(['表示後', '表示応答なし'])('OFFにしたら自身の購読テストだけを閉じる（%s）', async mode => {
  const { c, reg } = await setupSubscribedTab();
  vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
  await c.toggleBrowserNotif();
  vi.spyOn(api, 'getMe').mockResolvedValue({ id: 1, logout_id: 'displayed' } as Awaited<ReturnType<typeof api.getMe>>);
  let shown = () => {};
  if (mode === '表示応答なし') {
    reg.showNotification.mockReturnValueOnce(new Promise<void>(resolve => { shown = resolve; }));
  }
  const enable = c.toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(reg.showNotification).toHaveBeenCalledOnce();
  const { data, tag } = reg.showNotification.mock.calls[0][1];
  const close = vi.fn(), other = vi.fn();
  reg.getNotifications.mockResolvedValue([{ data, close }, { data: { deliveryId: 'another' }, close: other }]);
  await c.toggleBrowserNotif();
  expect(c.browserNotifEnabledRef.current).toBe(false);
  shown();
  await enable;
  await vi.advanceTimersByTimeAsync(0);
  expect(reg.getNotifications).toHaveBeenCalledWith({ tag });
  expect(close).toHaveBeenCalledOnce();
  expect(other).not.toHaveBeenCalled();
});

it.each(['コンストラクタ例外', '表示エラー'])('購読と代替テストが両方失敗しても保存済みの通知を解除できる（%s）', async mode => {
  const { c, shown, sub } = await setupSubscribedTab();
  vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
  await c.toggleBrowserNotif();
  vi.mocked(api.unsubscribePush).mockClear();
  sub.unsubscribe.mockClear();
  vi.spyOn(api, 'getMe').mockResolvedValue({ id: 1, logout_id: 'displayed' } as Awaited<ReturnType<typeof api.getMe>>);
  vi.mocked(api.subscribePush).mockRejectedValueOnce(new Error('offline'));
  if (mode === 'コンストラクタ例外') vi.stubGlobal('Notification', class {
    static permission = 'granted';
    constructor() { throw new TypeError('use showNotification'); }
  });
  const enable = c.toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  if (mode === '表示エラー') shown.mock.calls[0][1].onerror();
  await enable;
  expect(loadBrowserNotifPreference(false).enabled).toBe(true);
  expect(c.browserNotifEnabledRef.current).toBe(true);
  expect(c.webPushSyncedUserIdRef.current).toBeNull();
  await c.toggleBrowserNotif();
  expect(api.unsubscribePush).toHaveBeenCalledExactlyOnceWith(sub.endpoint, 'displayed');
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(loadBrowserNotifPreference(true).enabled).toBe(false);
});

it('代替通知テスト中にPushが復旧したらテストの遅延エラーでOFFにしない', async () => {
  const { c, shown } = await setupSubscribedTab();
  vi.spyOn(api, 'unsubscribePush').mockResolvedValue({ ok: true });
  await c.toggleBrowserNotif();
  vi.spyOn(api, 'getMe').mockResolvedValue({ id: 1, logout_id: 'displayed' } as Awaited<ReturnType<typeof api.getMe>>);
  vi.mocked(api.subscribePush).mockRejectedValueOnce(new Error('offline'));
  const enable = c.toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  expect(shown).toHaveBeenCalledOnce();
  expect(await c.syncWebPushSubscription(true, true)).toBe(true);
  shown.mock.calls[0][1].onerror();
  await enable;
  expect(c.browserNotifEnabledRef.current).toBe(true);
  expect(c.webPushSyncedUserIdRef.current).toBe(1);
});

it.each(['コンストラクタ例外', '表示エラー', '代替失敗', '待機中に既読', '待機中にログアウト'])(
  'デスクトップ通知の失敗でPushの設定を変えず、未読の間だけSWで表示する（%s）', async mode => {
    const { c, shown, reg, serviceWorker, stateRef, notice } = await setupSubscribedTab();
    if (mode !== '表示エラー') vi.stubGlobal('Notification', class {
      static permission = 'granted';
      constructor() { throw new TypeError('use showNotification'); }
    });
    if (mode === '代替失敗') reg.showNotification.mockRejectedValueOnce(new Error('unavailable'));
    let resume!: () => void;
    if (mode.startsWith('待機中')) {
      serviceWorker.getRegistration.mockReturnValueOnce(new Promise(resolve => { resume = () => resolve(reg); }));
    }
    const id = c.pushNotification('info', '終盤', 'ブースト', 'info', { localOnly: true })!;
    await vi.advanceTimersByTimeAsync(0);
    if (mode === '表示エラー') shown.mock.calls[0][1].onerror();
    expect(c.browserNotifEnabledRef.current).toBe(true);
    expect(c.webPushSyncedUserIdRef.current).toBe(1);
    if (mode.startsWith('待機中')) {
      if (mode === '待機中に既読') c.markNotificationsReadByIds(new Set([id]));
      else stateRef.current.user.logout_id = 'next';
      resume();
    }
    await vi.advanceTimersByTimeAsync(0);
    expect(notice).toHaveBeenCalledTimes(mode === '代替失敗' ? 1 : 0);
    if (mode.startsWith('待機中')) return expect(reg.showNotification).not.toHaveBeenCalled();
    expect(reg.showNotification).toHaveBeenCalledExactlyOnceWith('勢力図 - 終盤',
      expect.objectContaining({ body: 'ブースト', silent: false, data: expect.objectContaining({ url: '/' }) }));
    if (mode === '代替失敗') return;
    const { tag, data } = reg.showNotification.mock.calls[0][1];
    const close = vi.fn();
    const other = vi.fn();
    reg.getNotifications.mockResolvedValueOnce([{ data, close }, { data: { url: '/' }, close: other }]);
    c.markNotificationsReadByIds(new Set([id]));
    await vi.advanceTimersByTimeAsync(0);
    expect(reg.getNotifications).toHaveBeenCalledWith({ tag });
    expect(close).toHaveBeenCalledOnce();
    expect(other).not.toHaveBeenCalled();
  }
);

it('音なしを指定した裏タブの通知では端末の通知音も抑止する', async () => {
  const { c, notice } = setupHiddenTab();
  const display = vi.fn();
  vi.stubGlobal('Notification', class {
    static permission = 'granted';
    close = vi.fn();
    constructor(_title: string, options: NotificationOptions) { display(options); }
  });
  c.pushNotification('ceasefire', '停戦提案', '', 'info', { localOnly: true, sound: false });
  await vi.advanceTimersByTimeAsync(0);
  expect(display).toHaveBeenCalledWith(expect.objectContaining({ silent: true }));
  expect(notice).not.toHaveBeenCalled();
});

it.each(['既読', '削除', '非表示', '終了', 'セッション変更'])(
  '表示中のウィンドウで再生待ちの通知音を取り消す（%s）', async mode => {
    const { notice, stateRef } = setupHiddenTab();
    vi.stubGlobal('document', { hidden: false });
    const unmountedRef = { current: false };
    const c = setup({ unmountedRef, logoutBusyRef: { current: false }, addToast: useToastManager().addToast,
      stateRef: stateRef as UseNotificationControllerParams['stateRef'] });
    setTabVisiblePresence('other', true);
    c.pushNotification('info', '通知', '内容', 'info');
    if (mode === '既読') c.onNotificationsRead({ all: true });
    if (mode === '削除') c.clearNotifications();
    if (mode === '非表示') vi.stubGlobal('document', { hidden: true });
    if (mode === '終了') unmountedRef.current = true;
    if (mode === 'セッション変更') stateRef.current.user.logout_id = 'changed';
    await vi.advanceTimersByTimeAsync(0);
    expect(notice).not.toHaveBeenCalled();
  }
);

it.each(['新着', 'エラー', '定期通知', '異なる通知', '音なし', '履歴のみ', 'タブが一つ'])(
  '複数ウィンドウが同時に見えても通知音だけは一度だけ鳴らす（%s）', async mode => {
    const { notice } = setupHiddenTab();
    const error = vi.spyOn(sound, 'playErrorSound').mockImplementation(() => {});
    vi.stubGlobal('document', { hidden: false });
    const tabs = Array.from({ length: mode === 'タブが一つ' ? 1 : 2 }, () => {
      const toast = useToastManager();
      const c = setup({ addToast: toast.addToast, logoutBusyRef: { current: false } });
      return { c, toast };
    });
    if (tabs.length === 2) setTabVisiblePresence('other', true);
    for (const [index, { c, toast }] of tabs.entries()) {
      c.pushNotification('info', '通知', mode === '異なる通知' ? String(index) : '内容',
        mode === 'エラー' ? 'error' : 'info', {
          ...(mode === '定期通知' && { read: true, periodic: true, sound: true, localOnly: true }),
          ...(mode === '音なし' && { sound: false }),
          skipToast: mode === '履歴のみ',
        });
      expect(c.notificationsRef.current).toHaveLength(1);
      expect(toast.addToast).toHaveBeenCalledTimes(mode === '履歴のみ' ? 0 : 1);
    }
    if (tabs.length === 1) expect(notice).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(0);
    expect(error).toHaveBeenCalledTimes(mode === 'エラー' ? 1 : 0);
    expect(notice).toHaveBeenCalledTimes(
      mode === '異なる通知' ? 2 : ['エラー', '音なし', '履歴のみ'].includes(mode) ? 0 : 1
    );
  }
);

it('購読済みのPushに裏タブの音を重ねず、音付きの既読定期通知は残す', async () => {
  const { c, notice, shown } = await setupSubscribedTab();
  c.pushNotification('war', '開戦', '', 'war', { pushTarget: true });
  await vi.advanceTimersByTimeAsync(0);
  expect(shown).not.toHaveBeenCalled();
  expect(notice).not.toHaveBeenCalled();
  c.pushNotification('info', '定期通知', '', 'info', { read: true, sound: true, localOnly: true });
  await vi.advanceTimersByTimeAsync(0);
  expect(notice).toHaveBeenCalledOnce();
});

it('トーストOFF時も通知履歴・非表示タブのブラウザ通知は独立して届き、再ON後に過去トーストを再生しない', async () => {
  // 1) 可視タブ: トースト0・未読履歴1・設定不変・再ONでも再生なし
  const { notice } = setupHiddenTab();
  vi.stubGlobal('document', { hidden: false });
  setToastDisabled(true);
  const settersBeforeVisible = stateSetters.length;
  const visibleToast = useToastManager();
  const visibleToastSetter = stateSetters[settersBeforeVisible];
  const visibleCtrl = setup({ addToast: visibleToast.addToast, logoutBusyRef: { current: false } });
  visibleCtrl.pushNotification('info', '新着', '本文', 'info');
  expect(visibleCtrl.notificationsRef.current).toHaveLength(1);
  expect(visibleCtrl.notificationsRef.current[0].read).toBe(false);
  expect(visibleToastSetter).not.toHaveBeenCalled();
  expect(isToastDisabled()).toBe(true);
  expect(notice).toHaveBeenCalledOnce();
  setToastDisabled(false);
  expect(visibleToastSetter).not.toHaveBeenCalled();

  // 2) 非表示タブ（ブラウザ通知ON・サーバーPush対象外）: ブラウザ通知1・未読履歴1・トースト0・設定不変
  const { c, stateRef } = setupHiddenTab();
  const display = vi.fn();
  vi.stubGlobal('Notification', class {
    static permission = 'granted';
    close = vi.fn();
    constructor(title: string, options: NotificationOptions) { display(title, options); }
  });
  setToastDisabled(true);
  const settersBeforeHidden = stateSetters.length;
  const hiddenToast = useToastManager();
  const hiddenToastSetter = stateSetters[settersBeforeHidden];
  const hiddenCtrl = setup({
    addToast: hiddenToast.addToast,
    logoutBusyRef: { current: false },
    stateRef: stateRef as UseNotificationControllerParams['stateRef'],
  });
  hiddenCtrl.browserNotifEnabledRef.current = true;
  expect(c.browserNotifEnabledRef.current).toBe(true);
  hiddenCtrl.pushNotification('war', '開戦', '宣戦布告', 'war', { localOnly: true });
  await vi.advanceTimersByTimeAsync(0);
  expect(display).toHaveBeenCalledOnce();
  expect(hiddenCtrl.notificationsRef.current).toHaveLength(1);
  expect(hiddenCtrl.notificationsRef.current[0].read).toBe(false);
  expect(hiddenToastSetter).not.toHaveBeenCalled();
  expect(isToastDisabled()).toBe(true);
  expect(hiddenCtrl.browserNotifEnabledRef.current).toBe(true);
});

it.each(['新規表示', '表示中', '取得中', '対応中', '別のモーダル'])(
  'ブラウザ通知のクリックで操作を妨げずに直近の履歴を再取得する（%s）', async mode => {
    const c = setup();
    const prior = c.fetchServerNotifications();
    if (mode !== '取得中') await prior;
    vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, items: [], unread_count: 0 });
    const onBrowserNotifClickRef = { current: () => {} };
    const open = vi.fn();
    const { openNotificationsModal } = useAppViewCallbacks({
      stateRef: { current: { user: { id: 1 } } },
      modalRef: { current: mode === '新規表示' ? null : mode === '別のモーダル' ? 'help' : 'notifications' },
      notifModalBusyRef: { current: mode === '対応中' },
      pendingWar: null, pendingBatchWar: null, cessionConfirm: null, pendingJoinFactionId: null,
      fetchServerNotificationsRef: c.fetchServerNotificationsRef, onBrowserNotifClickRef,
      openModalSafely: open, closeActiveBrowserNotifs: vi.fn(), refreshMetadata: vi.fn(),
      setMobileMenuOpen: vi.fn(), syncBrowserNotifPermission: vi.fn(),
    } as unknown as UseAppViewCallbacksParams);
    if (mode === '新規表示') {
      openNotificationsModal();
      expect(api.listNotifications).toHaveBeenCalledOnce();
      open.mockClear();
    }
    onBrowserNotifClickRef.current();
    expect(open).toHaveBeenCalledTimes(mode === '新規表示' ? 1 : 0);
    const canOpen = mode === '新規表示' || mode === '表示中' || mode === '取得中';
    expect(api.listNotifications).toHaveBeenCalledTimes(canOpen ? 2 : 1);
    await prior;
    expect(c.notificationsRef.current).toHaveLength(canOpen ? 0 : 1);
  }
);

it('通知からの起動で一覧を一度だけ開き、管理画面への遷移後はSWの照会に応答しない', () => {
  const ref = { current: vi.fn() };
  setup({ onBrowserNotifClickRef: ref });
  const page = new URL('https://game.example/?x=1&tab=notifications#cell');
  const history = { state: { keep: true }, replaceState: vi.fn((_s, _t, path) => { page.href = new URL(path, page).href; }) };
  const serviceWorker = { addEventListener: vi.fn(), removeEventListener: vi.fn() };
  vi.stubGlobal('location', page);
  vi.stubGlobal('history', history);
  vi.stubGlobal('navigator', { serviceWorker });
  const [mount] = effects.mock.calls.find(([, deps]) => deps?.includes(ref))!;
  const cleanup = mount();
  expect(ref.current).toHaveBeenCalledOnce();
  expect(history.replaceState).toHaveBeenCalledExactlyOnceWith(history.state, '', '/?x=1#cell');
  cleanup();
  const dispose = mount();
  expect(ref.current).toHaveBeenCalledOnce();
  const [, receive] = serviceWorker.addEventListener.mock.calls[1];
  const port = { postMessage: vi.fn() };
  const check = { data: { type: 'check_notification_client' }, ports: [port] };
  receive(check);
  expect(port.postMessage).toHaveBeenCalledExactlyOnceWith('game');
  page.pathname = '/admin/logs';
  receive(check);
  receive({ data: { type: 'open_notifications' } });
  expect(port.postMessage).toHaveBeenCalledOnce();
  expect(ref.current).toHaveBeenCalledOnce();
  dispose();
});

it.each(['granted', 'denied', 'off', 'guest'])('購読更新時に権限・設定・本人を確認して同期する (%s)', mode => {
  const ref = { current: vi.fn() };
  const c = setup({ onBrowserNotifClickRef: ref, ...(mode === 'guest' ? {
    stateRef: { current: { user: null } } as UseNotificationControllerParams['stateRef'],
  } : {}) });
  c.browserNotifEnabledRef.current = mode !== 'off';
  const sync = vi.fn().mockResolvedValue(true);
  c.syncWebPushSubscriptionRef.current = sync;
  vi.stubGlobal('Notification', class { static permission = mode === 'denied' ? 'denied' : 'granted'; });
  const serviceWorker = { addEventListener: vi.fn(), removeEventListener: vi.fn() };
  vi.stubGlobal('navigator', { serviceWorker });
  const cleanup = effects.mock.calls.find(([, deps]) => deps?.includes(ref))![0]();
  const [, receive] = serviceWorker.addEventListener.mock.calls[0];
  receive({ data: { type: 'push_subscription_changed' } });
  if (mode === 'granted') expect(sync).toHaveBeenCalledExactlyOnceWith(true, true);
  else expect(sync).not.toHaveBeenCalled();
  expect(ref.current).not.toHaveBeenCalled();
  cleanup();
  expect(serviceWorker.removeEventListener).toHaveBeenCalledWith('message', receive);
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
    vi.spyOn(api, 'checkPushSubscription').mockResolvedValue({ active: false });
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

it.each(['active', 'absent', 'unregistered', 'expired', 'offline', 'timeout', 'changed', 'revoked', 'during', 'visible', 'read', 'deleted'])(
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
    const delayed = ['during', 'visible', 'read', 'deleted'].includes(mode);
    if (delayed) check.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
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
    expect(shown).toHaveBeenCalledTimes(delayed || ['active', 'changed', 'revoked'].includes(mode) ? 0 : 2);
    if (mode === 'read' || mode === 'deleted') {
      if (mode === 'read') controller.onNotificationsRead({ all: true });
      else controller.clearNotifications();
      finish({ active: false });
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).not.toHaveBeenCalled();
    }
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
      controller.pushNotification('faction', '同盟招待', '満杯', 'info', { pushTarget: false, skipToast: true });
      await vi.advanceTimersByTimeAsync(0);
      expect(shown).toHaveBeenCalledOnce();
      shown.mockClear();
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

it.each(['同じ申請', '別の対象', '別の範囲', 'タブ内限定', '既読済み', '期間外', '同文の再送', '同文の別履歴', '別のログイン'])(
  '一覧に先に入った通知と後から届いたWSを一対一で照合する（%s）', async mode => {
    const now = Date.now();
    const user = { id: 1, faction_id: 1, logout_id: 'displayed', permissions: {} };
    const addToast = vi.fn();
    const c = setup({ user: user as never, addToast,
      stateRef: { current: { user, season: { season_id: 1 }, diplomacy: {} } } as UseNotificationControllerParams['stateRef'] });
    const row = { id: 5, kind: 'cession', title: '割譲提案', message: '同文',
      created_at: new Date(now - (mode === '期間外' ? 61_000 : 150)).toISOString(),
      read: mode === '既読済み', action_kind: 'cession_offer' as const, action_target_id: 18,
      highlight_cells: [[3, 4]] as Array<[number, number]>,
    };
    const list = vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 1, items: [row] });
    await c.fetchServerNotifications();
    if (mode === '別のログイン') user.logout_id = 'other';
    const receive = () => c.pushNotification('cession', row.title, row.message, 'info', {
      actionKind: 'cession_offer', actionTargetId: mode === '別の対象' ? 19 : 18,
      highlightCells: [[3, mode === '別の範囲' ? 5 : 4]], localOnly: mode === 'タブ内限定',
    });
    const id = receive();
    const repeated = mode === '同文の再送' || mode === '同文の別履歴';
    if (!repeated && mode !== '同じ申請' && mode !== '既読済み') {
      expect(c.notificationsRef.current).toHaveLength(2);
      expect(id).not.toBe('srv:5');
      return;
    }
    expect(id).toBe('srv:5');
    expect(c.notificationsRef.current).toMatchObject([{ id, serverId: 5, read: row.read }]);
    expect(addToast).toHaveBeenCalledTimes(row.read ? 0 : 1);
    if (mode === '同文の再送') {
      expect(receive()).not.toBe('srv:5');
      expect(c.notificationsRef.current).toHaveLength(2);
    }
    if (repeated) {
      list.mockResolvedValue({ season_id: 1, unread_count: 2, items: [{ ...row, id: 6 }, row] });
    }
    await vi.advanceTimersByTimeAsync(2000);
    expect(c.notificationsRef.current.map(n => n.serverId)).toEqual(repeated ? [6, 5] : [5]);
    expect(api.markNotificationsRead).not.toHaveBeenCalled();
  }
);

it('同じ相手の再提案は履歴がWSより先着しても新しい提案だけ未読で残る', async () => {
  const user = { id: 1, faction_id: 1, logout_id: 'displayed', permissions: { can_ceasefire: true } };
  const c = setup({ user: user as never, stateRef: {
    current: { user, season: { season_id: 1 }, diplomacy: { ceasefire_proposals: [] } },
  } as never });
  const row = { id: 5, kind: 'ceasefire', title: '停戦提案', message: '同文',
    created_at: new Date().toISOString(), action_kind: 'ceasefire_offer' as const, action_target_id: 3 };
  const receive = (id: number) => c.pushNotification('ceasefire', row.title, row.message, 'info', {
    actionKind: 'ceasefire_offer', actionTargetId: 3, ceasefireProposalId: id, skipToast: true,
  });
  receive(1);
  vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 1, items: [
    { ...row, id: 6, proposal_id: 2, read: false }, { ...row, proposal_id: 1, read: true },
  ] });
  c.handleCeasefireResponded(3, false, 1);
  await vi.mocked(api.listNotifications).mock.results.at(-1)!.value;
  expect(receive(2)).toBe('srv:6');
  c.markActionNotificationsRead('ceasefire_offer', 3, 1);
  expect(c.notificationsRef.current.map(n => [n.ceasefireProposalId, n.read])).toEqual([[2, false], [1, true]]);
  expect(api.markNotificationsRead).not.toHaveBeenCalled();
});

it('同じ相手からの別の停戦提案を既読にしない', () => {
  const c = setup();
  for (const id of [1, 2]) {
    c.pushNotification('ceasefire', '停戦提案', String(id), 'info', {
      actionKind: 'ceasefire_offer', actionTargetId: 3, ceasefireProposalId: id,
      skipToast: true, read: false,
    });
  }
  c.handleCeasefireResponded(3, false, 1);
  expect(c.notificationsRef.current.map(n => [n.ceasefireProposalId, n.read])).toEqual([[2, false], [1, true]]);
});

it.each(['未接続', '遅延', '履歴先着', '旧サーバー'])(
  '停戦の承認をWSで受け取れない場合も通知と履歴を一件にまとめる（%s）', async mode => {
    const user = { id: 1, faction_id: 1, logout_id: 'displayed', permissions: {} };
    const addToast = vi.fn();
    const c = setup({ user: user as never, addToast,
      stateRef: { current: { user, season: { season_id: 1 }, diplomacy: {} } } as UseNotificationControllerParams['stateRef'] });
    const generic = '停戦を承認しました。発効まで交戦は続きます';
    const message = '「青」と「赤」の停戦が決まりました。発効まであと 30 Tick は交戦が続きます。';
    const created_at = new Date().toISOString();
    vi.spyOn(api, 'respondCeasefire').mockResolvedValue({
      ok: true, accepted: true, ...(mode !== '旧サーバー' && { notification_message: message }),
    });
    vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 0, items: [{
      id: 31, kind: 'ceasefire', title: '停戦予定', message, read: true, created_at,
      action_kind: null, action_target_id: null,
    }] });
    await executeRespondCeasefire({
      actor: user, proposalId: 9, accept: true, isPhaseLocked: false, wsConnected: mode !== '未接続',
      incomingProposals: [{ id: 9, from_faction_id: 2, to_faction_id: 1, created_at }],
      acceptedMessage: generic, busyRef: { current: false }, mountedRef: { current: true },
      setBusy: vi.fn(), onRefresh: vi.fn().mockResolvedValue(undefined), onToast: addToast,
      onCeasefireAcceptStart: c.beginSelfAcceptCeasefire, onCeasefireAcceptConfirmed: c.confirmSelfAcceptCeasefire,
      onCeasefireAcceptCancel: c.cancelSelfAcceptCeasefire, onCeasefireResponded: c.handleCeasefireResponded,
    });
    if (mode === '履歴先着') await c.fetchServerNotifications();
    if (mode !== '未接続') await vi.advanceTimersByTimeAsync(1500);
    if (mode === '未接続' || mode === '遅延') await c.fetchServerNotifications();
    if (mode === '旧サーバー') await vi.advanceTimersByTimeAsync(1500);
    expect(c.notificationsRef.current).toMatchObject([{
      title: '停戦予定', message, read: true, serverId: 31,
    }]);
    expect(addToast).toHaveBeenCalledTimes(1);
    expect(addToast.mock.calls[0].slice(0, 2)).toEqual([mode === '旧サーバー' ? generic : message, 'success']);
  }
);

it('先に統合済みのサーバー履歴を次の同文WSに再利用しない', async () => {
  const c = setup();
  const create = () => c.pushNotification('info', '変更', '同じ内容', 'info', { skipToast: true });
  create();
  vi.mocked(api.listNotifications).mockResolvedValue({
    season_id: 1, unread_count: 1, items: [{ id: 1, kind: 'info', title: '変更', message: '同じ内容',
      read: false, created_at: new Date().toISOString(), action_kind: null, action_target_id: null }],
  });
  await c.fetchServerNotifications();
  await c.fetchServerNotifications({ force: true });
  expect(create()).not.toBe('srv:1');
  expect(c.notificationsRef.current).toHaveLength(2);
});

it.each(['通常', '読了済み', '保存遅延', '取得前に再接続', '再接続直後の新着', '別タブの削除', '同盟通知の更新', '既読送信待ち'])(
  '参加承認のWSが保存より先に届いても直後の履歴取得で消さない（%s）', async mode => {
    const c = setup();
    const title = '参加承認', message = 'A への参加申請が承認されました';
    const list = vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 0, items: [] });
    if (mode === '再接続直後の新着') c.scheduleNotifReconnectFetch();
    let release!: () => void;
    if (mode === '既読送信待ち') {
      vi.mocked(api.markNotificationsRead).mockImplementationOnce(() => new Promise(resolve => {
        release = () => resolve({ ok: true, updated: 0 });
      }));
      c.markAllNotificationsRead();
      void c.fetchServerNotifications();
      await vi.advanceTimersByTimeAsync(10);
    }
    const id = c.pushNotification('join_request', title, message, 'success', {
      pushTarget: true, skipToast: true,
    })!;
    if (mode === '読了済み') c.markNotificationsReadByIds(new Set([id]));
    if (mode === '取得前に再接続') c.scheduleNotifReconnectFetch();
    if (mode === '同盟通知の更新') c.scheduleNotifReconnectFetch('refresh');
    if (mode === '既読送信待ち') {
      release();
      await vi.advanceTimersByTimeAsync(0);
      vi.mocked(api.markNotificationsRead).mockClear();
    } else if (mode.includes('再接続') || mode === '同盟通知の更新') {
      await vi.advanceTimersToNextTimerAsync();
    } else await c.fetchServerNotifications();
    if (mode === '取得前に再接続') {
      expect(c.notificationsRef.current).toEqual([]);
      return;
    }
    expect(c.notificationsRef.current).toMatchObject([{ id, title, read: mode === '読了済み' }]);
    if (mode === '別タブの削除') {
      c.clearNotifications();
      await vi.advanceTimersByTimeAsync(2000);
      expect(c.notificationsRef.current).toEqual([]);
      expect(list).toHaveBeenCalledOnce();
      return;
    }
    if (mode === '保存遅延') {
      await vi.advanceTimersByTimeAsync(5000);
      expect(list).toHaveBeenCalledTimes(2);
      expect(c.notificationsRef.current).toMatchObject([{ id, title }]);
    }
    list.mockResolvedValue({ season_id: 1, unread_count: 1, items: [{
      id: 29, title, message, kind: 'join_request', created_at: new Date().toISOString(),
      read: false, action_kind: null, action_target_id: null,
    }] });
    if (mode === '保存遅延') await c.fetchServerNotifications();
    else await vi.advanceTimersByTimeAsync(4000);
    expect(list).toHaveBeenCalledTimes(mode === '保存遅延' ? 3 : 2);
    expect(c.notificationsRef.current).toMatchObject([{ serverId: 29, title, read: mode === '読了済み' }]);
    expect(api.markNotificationsRead).toHaveBeenCalledTimes(mode === '読了済み' ? 1 : 0);
  }
);

it('保存されなかったWS通知は照合可能な時間を過ぎた一覧に残さない', async () => {
  const c = setup();
  vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 0, items: [] });
  c.pushNotification('join_request', '参加承認', '未保存', 'info', { skipToast: true });
  await vi.advanceTimersByTimeAsync(60_001);
  await c.fetchServerNotifications();
  expect(c.notificationsRef.current).toEqual([]);
});

it.each(['加入', '再ログイン'])('直前の取得から3秒以内でも%s後は現所属の履歴を取得し直す', async mode => {
  const user = { id: 1, faction_id: mode === '加入' ? 0 : 2, logout_id: 'first', permissions: {} };
  const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
  const c = setup({ stateRef: stateRef as UseNotificationControllerParams['stateRef'] });
  await c.fetchServerNotifications();
  await c.fetchServerNotifications();
  expect(api.listNotifications).toHaveBeenCalledOnce();
  if (mode === '加入') user.faction_id = 2;
  else user.logout_id = 'next';
  vi.mocked(api.listNotifications).mockResolvedValueOnce({
    season_id: 1, unread_count: 1, items: [{
      id: 7, kind: 'faction', title: '同盟加盟申請', message: '現所属', created_at: '2026-01-01T00:00:00Z',
      read: false, action_kind: null, action_target_id: 2,
    }],
  });
  await c.fetchServerNotifications();
  expect(api.listNotifications).toHaveBeenCalledTimes(2);
  expect(api.listNotifications).toHaveBeenLastCalledWith(user.logout_id);
  expect(c.notificationsRef.current).toMatchObject([{ message: '現所属' }]);
});

it('別の所属の取得中に元の勢力へ戻った場合も、古い同期結果を再利用しない', async () => {
  const user = { id: 1, faction_id: 2, logout_id: 'first', permissions: {} };
  const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
  const c = setup({ stateRef: stateRef as UseNotificationControllerParams['stateRef'] });
  await c.fetchServerNotifications();
  let release!: () => void;
  vi.mocked(api.listNotifications).mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve({ season_id: 1, unread_count: 0, items: [] });
  }));
  user.faction_id = 0;
  const pending = c.fetchServerNotifications();
  await c.fetchServerNotifications();
  expect(api.listNotifications).toHaveBeenCalledTimes(2);
  user.faction_id = 2;
  await c.fetchServerNotifications();
  vi.mocked(c.setNotifications).mockClear();
  release();
  await pending;
  expect(api.listNotifications).toHaveBeenCalledTimes(3);
  expect(c.setNotifications).not.toHaveBeenCalled();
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

it('全既読・一括削除の同期が新着より遅れて到着しても新着は未読で残り未紐付け通知は履歴照合する', async () => {
  vi.useFakeTimers();
  // 再取得ジッターの乱数で 1500ms 内に再スケジュールが発火しないよう固定する
  vi.spyOn(Math, 'random').mockReturnValue(0.999);
  const user = { id: 1, permissions: {}, logout_id: 'displayed' };
  const stateRef = {
    current: { user, season: { season_id: 1 }, diplomacy: {} },
  };
  const seasonInitializedRef = { current: true };
  const listSpy = vi.spyOn(api, 'listNotifications').mockResolvedValue({
    season_id: 1,
    unread_count: 1,
    items: [
      {
        id: 101,
        kind: 'war',
        title: '新着通知',
        message: 'new',
        created_at: new Date().toISOString(),
        read: false,
        action_kind: null,
        action_target_id: null,
      },
    ],
  });
  const c = setup({
    user: user as never,
    stateRef: stateRef as never,
    seasonInitializedRef,
    addToast: vi.fn(),
  });

  c.pushNotification('info', 'ローカル通知', 'local', 'success', {
    skipToast: true,
    localOnly: true,
  });
  c.pushNotification('war', '旧通知', 'old', 'war', { skipToast: true, serverId: 100 });
  // コミット後の新着が先に届く
  c.pushNotification('war', '新着通知', 'new', 'war', { skipToast: true, serverId: 101 });
  // 共通IDを持たない未紐付け通知（境界判定不可）
  c.pushNotification('war', '未紐付け通知', 'unlinked', 'war', { skipToast: true });

  // 遅れて届いた全既読イベント (up_to_id: 100)
  listSpy.mockClear();
  c.onNotificationsRead({ all: true, up_to_id: 100 });
  expect(c.notificationsRef.current.find((n) => n.serverId === 100)?.read).toBe(true);
  expect(c.notificationsRef.current.find((n) => n.serverId === 101)?.read).toBe(false);
  expect(c.notificationsRef.current.find((n) => n.title === '未紐付け通知')?.read).toBe(false);
  expect(c.notificationsRef.current.find((n) => n.localOnly)?.read).toBe(false);

  // 未紐付け通知があるため履歴照合が走る
  await vi.advanceTimersByTimeAsync(1500);
  expect(listSpy).toHaveBeenCalledTimes(1);
  vi.useRealTimers();
});

it('一括削除の同期が新着より遅れて到着しても新着は残り未紐付け通知は履歴照合する', async () => {
  vi.useFakeTimers();
  // 再取得ジッターの乱数で 1500ms 内に再スケジュールが発火しないよう固定する
  vi.spyOn(Math, 'random').mockReturnValue(0.999);
  const user = { id: 1, permissions: {}, logout_id: 'displayed' };
  const stateRef = {
    current: { user, season: { season_id: 1 }, diplomacy: {} },
  };
  const seasonInitializedRef = { current: true };
  const listSpy = vi.spyOn(api, 'listNotifications').mockResolvedValue({
    season_id: 1,
    unread_count: 1,
    items: [
      {
        id: 101,
        kind: 'war',
        title: '新着通知',
        message: 'new',
        created_at: new Date().toISOString(),
        read: false,
        action_kind: null,
        action_target_id: null,
      },
    ],
  });
  const c2 = setup({
    user: user as never,
    stateRef: stateRef as never,
    seasonInitializedRef,
    addToast: vi.fn(),
  });
  c2.pushNotification('info', 'ローカル通知', 'local', 'success', {
    skipToast: true,
    localOnly: true,
  });
  c2.pushNotification('war', '旧通知', 'old', 'war', { skipToast: true, serverId: 100 });
  c2.pushNotification('war', '新着通知', 'new', 'war', { skipToast: true, serverId: 101 });
  c2.pushNotification('war', '未紐付け通知', 'unlinked', 'war', { skipToast: true });
  // 未紐付け push 時の自動取得を先に消化してから、一括削除による再取得だけを検証する
  await vi.advanceTimersByTimeAsync(1500);
  listSpy.mockClear();
  c2.clearNotifications({ up_to_id: 100 });
  expect(c2.notificationsRef.current.find((n) => n.serverId === 100)).toBeUndefined();
  expect(c2.notificationsRef.current.find((n) => n.serverId === 101)?.read).toBe(false);
  expect(c2.notificationsRef.current.find((n) => n.title === '未紐付け通知')).toBeTruthy();
  expect(c2.notificationsRef.current.find((n) => n.localOnly)).toBeTruthy();

  await vi.advanceTimersByTimeAsync(1500);
  expect(listSpy).toHaveBeenCalledTimes(1);
  vi.useRealTimers();
});

it('操作元の全既読・一括削除応答が遅れて新着が先着しても新着は維持される', async () => {
  const user = { id: 1, permissions: {}, logout_id: 'displayed' };
  const stateRef = {
    current: { user, season: { season_id: 1 }, diplomacy: {} },
  };
  const seasonInitializedRef = { current: true };
  let resolveRead!: () => void;
  let resolveClear!: () => void;
  vi.spyOn(api, 'markNotificationsRead').mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        resolveRead = () => resolve({ ok: true, updated: 1, up_to_id: 200 });
      })
  );
  vi.spyOn(api, 'clearNotifications').mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        resolveClear = () => resolve({ ok: true, deleted: 1, up_to_id: 200 });
      })
  );
  const c = setup({
    user: user as never,
    stateRef: stateRef as never,
    seasonInitializedRef,
    addToast: vi.fn(),
  });

  c.pushNotification('info', 'ローカル通知', 'local', 'success', {
    skipToast: true,
    localOnly: true,
  });
  c.pushNotification('war', '旧通知', 'old', 'war', { skipToast: true, serverId: 200 });

  const flushMicrotasks = async () => {
    for (let i = 0; i < 6; i++) await Promise.resolve();
  };
  c.markAllNotificationsRead();
  // 全既読の応答前に新着(201)が到着
  c.pushNotification('war', '新着通知', 'new', 'war', { skipToast: true, serverId: 201 });
  resolveRead();
  await flushMicrotasks();

  expect(c.notificationsRef.current.find((n) => n.serverId === 200)?.read).toBe(true);
  expect(c.notificationsRef.current.find((n) => n.serverId === 201)?.read).toBe(false);
  expect(c.notificationsRef.current.find((n) => n.localOnly)?.read).toBe(true);

  c.handleClearNotificationHistory();
  // 一括削除の応答前に届いた新着ローカル通知は残す
  c.pushNotification('info', '新着ローカル通知', 'new-local', 'success', {
    skipToast: true,
    localOnly: true,
  });
  resolveClear();
  await flushMicrotasks();

  expect(c.notificationsRef.current.find((n) => n.serverId === 200)).toBeUndefined();
  expect(c.notificationsRef.current.find((n) => n.serverId === 201)?.read).toBe(false);
  expect(c.notificationsRef.current.find((n) => n.title === 'ローカル通知')).toBeUndefined();
  expect(c.notificationsRef.current.find((n) => n.title === '新着ローカル通知')).toBeTruthy();
});

it.each([true, false])('履歴の強制更新503を同じ本人だけ再試行する 切替=%s', async switched => {
  const user = { id: 1, permissions: {}, logout_id: 'displayed', faction_id: 2 };
  const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
  const c = setup({ stateRef: stateRef as never });
  await c.fetchServerNotifications();
  expect(c.notifServerSyncedKeyRef.current).toBeTruthy();
  vi.mocked(api.listNotifications).mockRejectedValueOnce(new ApiError(503, 'busy')).mockResolvedValueOnce({
    season_id: 1, unread_count: 1, items: [{ id: 2, title: '送金', message: '100', kind: 'info',
      created_at: new Date().toISOString(), read: false, action_kind: null, action_target_id: null }],
  });
  c.scheduleNotifReconnectFetch('refresh');
  c.scheduleNotifReconnectFetch('refresh');
  await vi.advanceTimersToNextTimerAsync();
  expect(c.notifServerSyncedKeyRef.current).toBeNull();
  if (switched) user.id++;
  await vi.advanceTimersByTimeAsync(2000);
  expect(api.listNotifications).toHaveBeenCalledTimes(switched ? 2 : 3);
  if (!switched) expect(c.notificationsRef.current).toEqual(expect.arrayContaining([
    expect.objectContaining({ title: '送金', message: '100', read: false }),
  ]));
});

it('本文なしの連続通知でも進行中の一覧を表示してから後続を一度だけ取得する', async () => {
  const user = { id: 1, permissions: {}, logout_id: 'displayed', faction_id: 2 };
  const stateRef = { current: { user, season: { season_id: 1 }, diplomacy: {} } };
  const c = setup({ stateRef: stateRef as never });
  const result = (count: number) => ({ season_id: 1, unread_count: count,
    items: Array.from({ length: count }, (_, id) => ({ id: id + 1, title: '送金', message: String(id),
      kind: 'info', created_at: new Date().toISOString(), read: false, action_kind: null, action_target_id: null })) });
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  vi.mocked(api.listNotifications).mockImplementationOnce(async () => { await gate; return result(1); })
    .mockResolvedValueOnce(result(3));
  const first = c.fetchServerNotifications();
  for (let i = 0; i < 3; i++) {
    c.scheduleNotifReconnectFetch('refresh');
    await vi.advanceTimersByTimeAsync(2000);
    expect(api.listNotifications).toHaveBeenCalledOnce();
  }
  release();
  await first;
  expect(c.notificationsRef.current).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(2000);
  expect(c.notificationsRef.current).toHaveLength(3);
  expect(api.listNotifications).toHaveBeenCalledTimes(2);
});

it('支払要求の履歴が先着したら既読化せず外交の更新をまとめて依頼する', async () => {
  const refresh = vi.fn();
  const user = { id: 1, faction_id: 1, logout_id: 'displayed', permissions: { is_leader: true } };
  const c = setup({ user: user as never, onNeedActionableListRefreshRef: { current: refresh },
    stateRef: { current: { user, season: { season_id: 1 }, diplomacy: {} } } as never });
  vi.mocked(api.listNotifications).mockResolvedValue({ season_id: 1, unread_count: 2,
    items: [8, 9].map(id => ({ id, kind: 'diplomacy', title: 'ポイント要求', message: '要求',
      created_at: new Date().toISOString(), action_kind: 'point_request' as const,
      action_target_id: 3, proposal_id: id, read: false })) });
  await c.fetchServerNotifications();
  expect(refresh).toHaveBeenCalledOnce();
  expect(refresh).toHaveBeenCalledWith({ joinRequest: false, diplomacy: true, pointRequest: true });
  expect(c.notificationsRef.current.every(n => !n.read && n.pointProposalId === n.serverId)).toBe(true);
  expect(api.markNotificationsRead).not.toHaveBeenCalled();
});

it('旧履歴より後の加盟WSは保持し、同IDの遅着で既読・日時・トーストを変更しない', async () => {
  const addToast = vi.fn();
  const c = setup({ addToast });
  const push = (serverId: number) => c.pushNotification('faction', '加盟', '加入', 'info', { serverId });
  let release!: () => void;
  const empty = { season_id: 1, unread_count: 0, items: [] };
  const list = vi.mocked(api.listNotifications);
  list.mockImplementationOnce(() => new Promise(resolve => { release = () => resolve(empty); }));
  const old = c.fetchServerNotifications();
  push(8);
  push(8);
  release();
  await old;
  expect(c.notificationsRef.current).toMatchObject([{ serverId: 8, read: false }]);
  expect(addToast).toHaveBeenCalledOnce();
  const created_at = '2026-01-01T00:00:00Z';
  list.mockResolvedValueOnce({ ...empty, items: [{ id: 9, kind: 'faction', title: '加盟', message: '加入',
    created_at, read: true, action_kind: null, action_target_id: null }] });
  await c.fetchServerNotifications({ force: true });
  push(9);
  expect(c.notificationsRef.current).toMatchObject([{ serverId: 9, read: true, createdAt: created_at }]);
  expect(addToast).toHaveBeenCalledOnce();
  push(10);
  expect(addToast).toHaveBeenCalledTimes(2);
  list.mockResolvedValueOnce(empty);
  await c.fetchServerNotifications({ force: true });
  expect(c.notificationsRef.current).toEqual([]);
});

import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../../shared/api';
import { useBrowserNotificationTest } from './useBrowserNotificationTest';
import { BROWSER_NOTIF_PREF_KEY, loadBrowserNotifPreference, saveBrowserNotifPreference } from './notificationHelpers';
import type { UserProfile } from '../../../shared/protocol';
import { useWebPushController, type UseWebPushControllerParams } from './useWebPushController';

vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useRef: (current: unknown) => ({ current }),
}));
vi.mock('../../../shared/api', async importOriginal => ({
  ...(await importOriginal<typeof import('../../../shared/api')>()),
  api: {
    getMe: vi.fn(),
    getPushVapidPublicKey: vi.fn(),
    checkPushSubscription: vi.fn(),
    subscribePush: vi.fn(),
    unsubscribePush: vi.fn(),
  },
}));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

const key = new Uint8Array(65);
key[0] = 4;

function setup() {
  if (typeof localStorage === 'undefined') vi.stubGlobal('localStorage', { getItem: () => null, setItem: vi.fn() });
  const sub = {
    options: { applicationServerKey: key.slice().buffer },
    endpoint: 'https://example.invalid/push',
    getKey: () => new Uint8Array([1]).buffer,
    unsubscribe: vi.fn().mockResolvedValue(true),
  };
  const manager = {
    getSubscription: vi.fn().mockResolvedValue(sub),
    subscribe: vi.fn().mockResolvedValue(sub),
  };
  const reg = { active: true, pushManager: manager };
  const serviceWorker = {
    register: vi.fn().mockResolvedValue(reg),
    getRegistration: vi.fn().mockResolvedValue(reg),
  };
  class Notification { static permission = 'granted'; }
  vi.stubGlobal('window', { PushManager: class {}, Notification });
  vi.stubGlobal('Notification', Notification);
  vi.stubGlobal('navigator', { serviceWorker, locks: {
    request: (_name: string, _options: LockOptions, run: () => Promise<unknown>) => run(),
  } });
  vi.mocked(api.getPushVapidPublicKey).mockResolvedValue({ enabled: true, public_key: btoa(String.fromCharCode(...key)).replace(/=+$/, '') });
  vi.mocked(api.subscribePush).mockResolvedValue({ ok: true });
  vi.mocked(api.checkPushSubscription).mockResolvedValue({ active: false });
  vi.mocked(api.unsubscribePush).mockResolvedValue({ ok: true });
  vi.mocked(api.getMe).mockResolvedValue({ id: 1, logout_id: 'old' } as UserProfile);
  const params = {
    resyncSession: vi.fn(),
    stateRef: { current: { user: { id: 1, logout_id: 'old' } as UserProfile | null } },
    unmountedRef: { current: false },
    logoutBusyRef: { current: false },
    browserNotifEnabledRef: { current: true },
    browserNotifUnsupportedRef: { current: false },
    browserNotifBusyRef: { current: false },
    cancelBrowserNotifTestRef: { current: null },
    unsavedOffSessionRef: { current: null },
    setGuestNotifOff: vi.fn(),
    webPushSubscribedRef: { current: false },
    webPushSyncedUserIdRef: { current: null },
    webPushLastAttemptAtRef: { current: 0 },
    webPushExpiresAtRef: { current: null },
    webPushOffVersionRef: { current: null },
    syncWebPushSubscriptionRef: { current: vi.fn() },
    setBrowserNotifEnabled: vi.fn(),
    setBrowserNotifUnsupported: vi.fn(),
    setBrowserNotifPermission: vi.fn(),
    syncBrowserNotifPermission: vi.fn(),
    tryEnableBrowserNotifWithTest: vi.fn(),
    setWebPushSubscribed: vi.fn(),
    closeActiveBrowserNotifs: vi.fn(),
    addToast: vi.fn(),
    setBrowserNotifFeedback: vi.fn(),
  };
  return { ...useWebPushController(params as unknown as UseWebPushControllerParams), params, sub, manager };
}

it.each(['subscribe', 'unsubscribe'] as const)('ネイティブ%sの期限後は別タブにロックを渡し、遅着後は実状態を再照合する', async kind => {
  vi.useFakeTimers();
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => values.get(k) ?? null,
    setItem: (k: string, v: string) => values.set(k, v),
  });
  const first = setup();
  const second = setup();
  let tail = Promise.resolve();
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: {
    request: (_name: string, _opts: LockOptions, run: () => Promise<unknown>) => {
      const result = tail.then(run);
      tail = result.then(() => {}, () => {});
      return result;
    },
  } });
  const { manager, sub } = second;
  let actual: typeof sub | null = kind === 'subscribe' ? null : sub;
  manager.getSubscription.mockImplementation(async () => actual);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  manager.subscribe.mockImplementation(async () => {
    if (kind === 'subscribe') await gate;
    actual = sub;
    return sub;
  });
  sub.unsubscribe.mockImplementation(async () => {
    if (kind === 'unsubscribe') await gate;
    actual = null;
    return true;
  });
  const pending = kind === 'subscribe' ? first.syncWebPushSubscription(true) : first.unsubscribeWebPush(true);
  await vi.advanceTimersByTimeAsync(0);
  const next = kind === 'subscribe' ? second.unsubscribeWebPush(true) : second.syncWebPushSubscription(true, true);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await pending).toBe(false);
  expect(await next).toBe(true);
  expect(loadBrowserNotifPreference(false).enabled).toBe(kind === 'unsubscribe');
  release();
  await vi.advanceTimersByTimeAsync(0);
  if (kind === 'subscribe') {
    expect(actual).toBeNull();
    expect(api.subscribePush).not.toHaveBeenCalled();
    expect(sub.unsubscribe).toHaveBeenCalledOnce();
  } else {
    expect(actual).toBe(sub);
    expect(manager.subscribe).toHaveBeenCalledOnce();
    expect(api.subscribePush).toHaveBeenLastCalledWith(expect.objectContaining({ endpoint: sub.endpoint }), 'old');
  }
  expect(loadBrowserNotifPreference(false).enabled).toBe(kind === 'unsubscribe');
});

it.each([true, false])('同一タブで再ログイン後の遅着購読は現セッションの設定に従う ON=%s', async enabled => {
  vi.useFakeTimers();
  const { manager, sub, params, cancelPendingPush, syncWebPushSubscription } = setup();
  manager.getSubscription.mockResolvedValue(null);
  let release!: () => void;
  manager.subscribe.mockImplementation(() => new Promise(resolve => {
    release = () => { manager.getSubscription.mockResolvedValue(sub); resolve(sub); };
  }));
  const first = syncWebPushSubscription(true);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await first).toBe(false);
  cancelPendingPush();
  params.stateRef.current.user = { id: 2, logout_id: 'new' } as UserProfile;
  vi.mocked(api.getMe).mockResolvedValue(params.stateRef.current.user);
  params.browserNotifEnabledRef.current = enabled;
  expect(await syncWebPushSubscription(true, true)).toBe(false);
  expect(manager.subscribe).toHaveBeenCalledOnce();
  release();
  await vi.advanceTimersByTimeAsync(0);
  if (enabled) expect(api.subscribePush).toHaveBeenCalledExactlyOnceWith(expect.anything(), 'new');
  else expect(api.subscribePush).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalledWith(expect.anything(), 'old');
});

it('別セッションへ切替後の遅着購読では旧タブは登録も解除もしない', async () => {
  vi.useFakeTimers();
  const { manager, sub, syncWebPushSubscription } = setup();
  manager.getSubscription.mockResolvedValue(null);
  let release!: () => void;
  manager.subscribe.mockImplementation(() => new Promise(resolve => {
    release = () => resolve(sub);
  }));
  const pending = syncWebPushSubscription(true);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await pending).toBe(false);
  expect(await syncWebPushSubscription(true, true)).toBe(false);
  expect(manager.subscribe).toHaveBeenCalledOnce();
  vi.mocked(api.getMe).mockResolvedValue({ id: 2, logout_id: 'new' } as UserProfile);
  release();
  await vi.advanceTimersByTimeAsync(0);
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  expect(sub.unsubscribe).not.toHaveBeenCalled();
});

it.each(['登録', '購読取得', '解除前の取得'])('%sが応答しなくても次の通知操作を妨げない', async mode => {
  vi.useFakeTimers();
  const { syncWebPushSubscription, unsubscribeWebPush, manager } = setup();
  const stalled = new Promise<never>(() => {});
  if (mode === '登録') vi.mocked(navigator.serviceWorker.register).mockReturnValueOnce(stalled);
  else manager.getSubscription.mockReturnValueOnce(stalled);
  const done = vi.fn();
  const operation = mode === '解除前の取得' ? unsubscribeWebPush() : syncWebPushSubscription(true);
  void operation.then(done);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(done).toHaveBeenCalledExactlyOnceWith(false);
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  expect(await syncWebPushSubscription(true, true)).toBe(true);
  expect(vi.getTimerCount()).toBe(0);
});

it('画面破棄で登録完了前のロックを解放し、遅い完了から購読を開始しない', async () => {
  vi.useFakeTimers();
  const { cancelPendingPush, syncWebPushSubscription, manager } = setup();
  const reg = await navigator.serviceWorker.register('/sw.js');
  let release!: () => void;
  vi.mocked(navigator.serviceWorker.register).mockReturnValueOnce(new Promise(resolve => {
    release = () => resolve(reg);
  }));
  const done = vi.fn();
  void syncWebPushSubscription(true).then(done);
  await vi.advanceTimersByTimeAsync(0);
  cancelPendingPush();
  await vi.advanceTimersByTimeAsync(0);
  expect(done).toHaveBeenCalledExactlyOnceWith(false);
  release();
  await vi.advanceTimersByTimeAsync(0);
  expect(manager.getSubscription).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('事前照合なしで元の配信先を確保し、失効後の再試行でも共有購読には触れない', async () => {
  const { preparePushLogout, manager, params, sub } = setup();
  expect(await preparePushLogout('old', false)).toEqual([sub.endpoint]);
  params.stateRef.current.user = null;
  manager.getSubscription.mockResolvedValue({ ...sub, endpoint: 'https://example.invalid/new' });
  expect(await preparePushLogout('old', true)).toEqual([sub.endpoint]);
  expect(manager.getSubscription).toHaveBeenCalledOnce();
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
});

it('配信先取得中に同一ユーザーが再ログインしたら新しい購読を対象にしない', async () => {
  const { preparePushLogout, manager, params, sub } = setup();
  manager.getSubscription.mockImplementationOnce(async () => {
    params.stateRef.current.user = { id: 1, logout_id: 'new' } as UserProfile;
    return sub;
  });
  expect(await preparePushLogout('old', false)).toEqual([]);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
});

it('ブラウザの取得失敗時もOFFで残った配信先を渡す', async () => {
  const { preparePushLogout, unsubscribeWebPush, manager, sub, params } = setup();
  vi.mocked(api.unsubscribePush).mockRejectedValueOnce(new Error('offline'));
  expect(await unsubscribeWebPush()).toBe(false);
  manager.getSubscription.mockRejectedValueOnce(new Error('offline'));
  expect(await preparePushLogout('old', false)).toEqual([sub.endpoint]);
  params.stateRef.current.user = null;
  manager.getSubscription.mockResolvedValue(null);
  expect(await preparePushLogout('old', true)).toEqual([sub.endpoint]);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
});

it('購読作成中のOFFは作成完了を待って解除し、サーバー登録しない', async () => {
  const { syncWebPushSubscription, toggleBrowserNotif, manager, sub, params } = setup();
  manager.getSubscription.mockResolvedValueOnce(null);
  let finish!: () => void;
  manager.subscribe.mockReturnValue(new Promise(resolve => { finish = () => resolve(sub); }));
  const sync = syncWebPushSubscription(true, true);
  await vi.waitFor(() => expect(manager.subscribe).toHaveBeenCalled());
  const off = toggleBrowserNotif();
  finish();
  expect(await sync).toBe(false);
  await off;
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(params.setWebPushSubscribed).not.toHaveBeenCalledWith(true);
});

it('サーバー登録中のログアウトは登録後に解除し、再同期を抑止する', async () => {
  const { syncWebPushSubscription, preparePushLogout, sub, params } = setup();
  let finish!: () => void;
  vi.mocked(api.subscribePush).mockReturnValue(new Promise(resolve => {
    finish = () => resolve({ ok: true });
  }));
  const sync = syncWebPushSubscription(true, true);
  await vi.waitFor(() => expect(api.subscribePush).toHaveBeenCalled());
  params.logoutBusyRef.current = true;
  const off = preparePushLogout('old', false);
  await Promise.resolve();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  finish();
  expect(await sync).toBe(false);
  expect(await off).toEqual([sub.endpoint]);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(await syncWebPushSubscription(true, true)).toBe(false);
});

it('旧配信先の解除失敗後に再登録中のOFFが重なっても両方解除し、失敗分だけ再試行する', async () => {
  const { unsubscribeWebPush, syncWebPushSubscription, params, manager, sub } = setup();
  const next = { ...sub, endpoint: 'https://example.invalid/new' };
  const remove = vi.mocked(api.unsubscribePush);
  remove.mockRejectedValueOnce(new Error('offline'));
  expect(await unsubscribeWebPush()).toBe(false);
  manager.getSubscription.mockResolvedValueOnce(null).mockResolvedValue(next);
  manager.subscribe.mockResolvedValue(next);
  let finish!: () => void;
  vi.mocked(api.subscribePush).mockReturnValue(new Promise(resolve => {
    finish = () => resolve({ ok: true });
  }));
  const sync = syncWebPushSubscription(true, true);
  await vi.waitFor(() => expect(api.subscribePush).toHaveBeenCalled());
  params.logoutBusyRef.current = true;
  remove.mockImplementation(async endpoint => ({ ok: endpoint !== sub.endpoint }));
  const off = unsubscribeWebPush();
  finish();
  expect(await sync).toBe(false);
  expect(await off).toBe(false);
  expect(remove.mock.calls).toEqual([[sub.endpoint, 'old'], [sub.endpoint, 'old'], [next.endpoint, 'old']]);
  manager.getSubscription.mockResolvedValue(null);
  remove.mockResolvedValue({ ok: true });
  expect(await unsubscribeWebPush()).toBe(true);
  expect(remove).toHaveBeenCalledTimes(4);
  expect(remove).toHaveBeenLastCalledWith(sub.endpoint, 'old');
});

it('サーバー解除失敗を警告し、設定を維持して次の明示操作で再試行する', async () => {
  const { toggleBrowserNotif, params, sub } = setup();
  vi.mocked(api.unsubscribePush).mockRejectedValueOnce(new Error('offline'));
  await toggleBrowserNotif();
  expect(params.addToast).toHaveBeenCalledWith(expect.stringContaining('未完了'), 'error');
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(params.browserNotifEnabledRef.current).toBe(true);
  expect(params.setBrowserNotifEnabled).not.toHaveBeenCalledWith(false);
  await toggleBrowserNotif();
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(api.unsubscribePush).toHaveBeenCalledTimes(2);
  expect(api.unsubscribePush).toHaveBeenLastCalledWith(sub.endpoint, 'old');
});

it('ブラウザ解除のfalseも失敗として扱い、両方の解除を試みる', async () => {
  const { toggleBrowserNotif, params, sub } = setup();
  sub.unsubscribe.mockResolvedValue(false);
  await toggleBrowserNotif();
  expect(params.addToast).toHaveBeenCalledWith(expect.stringContaining('未完了'), 'error');
  expect(api.unsubscribePush).toHaveBeenCalledOnce();
});

it.each(['ログアウト', '別タブでOFF', 'ユーザー変更', 'アンマウント'])(
  '登録中の%sではデスクトップ通知を再有効化しない',
  async reason => {
    const { toggleBrowserNotif, params } = setup();
    params.browserNotifEnabledRef.current = false;
    vi.mocked(api.subscribePush).mockImplementationOnce(async () => {
      if (reason === 'ログアウト') params.logoutBusyRef.current = true;
      if (reason === '別タブでOFF') params.browserNotifEnabledRef.current = false;
      if (reason === 'ユーザー変更') params.stateRef.current.user!.id = 2;
      if (reason === 'アンマウント') params.unmountedRef.current = true;
      return { ok: true };
    });
    await toggleBrowserNotif();
    expect(api.subscribePush).toHaveBeenCalledOnce();
    expect(params.tryEnableBrowserNotifWithTest).not.toHaveBeenCalled();
    expect(params.addToast).not.toHaveBeenCalled();
    expect(params.browserNotifBusyRef.current).toBe(false);
  }
);

it('購読成功後にテスト表示の応答がなくても解除を操作できる', async () => {
  vi.useFakeTimers();
  const { toggleBrowserNotif, params, sub } = setup();
  params.browserNotifEnabledRef.current = false;
  const reg = await navigator.serviceWorker.register('/sw.js');
  reg.showNotification = vi.fn().mockReturnValue(new Promise(() => {}));
  const active = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(reg.showNotification).toHaveBeenCalledOnce();
  expect(params.browserNotifBusyRef.current).toBe(false);
  expect(params.webPushSubscribedRef.current).toBe(true);
  await active;
  await toggleBrowserNotif();
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
});

it('登録が通信エラーで失敗した場合はデスクトップ通知を試す', async () => {
  const { toggleBrowserNotif, params } = setup();
  params.browserNotifEnabledRef.current = false;
  vi.mocked(api.subscribePush).mockRejectedValueOnce(new Error('offline'));
  await toggleBrowserNotif();
  expect(params.tryEnableBrowserNotifWithTest).toHaveBeenCalledOnce();
});

it.each(['同一ログイン', '未登録', '旧サーバー', '失効', '応答なし', '新規作成'])(
  'タブ起動時の照合で有効な購読のIDを更新しない（%s）', async mode => {
    const { syncWebPushSubscription, params, manager, sub } = setup();
    const check = vi.mocked(api.checkPushSubscription);
    check.mockResolvedValue({ active: mode === '同一ログイン' });
    if (mode === '新規作成') manager.getSubscription.mockResolvedValueOnce(null);
    if (mode === '旧サーバー') check.mockRejectedValueOnce(new ApiError(404, 'unknown route'));
    if (mode === '失効') check.mockRejectedValueOnce(new ApiError(409, 'changed', 'session_changed'));
    if (mode === '応答なし') check.mockRejectedValueOnce(new Error('timeout'));
    const expected = mode !== '失効' && mode !== '応答なし';
    expect(await syncWebPushSubscription(true, true)).toBe(expected);
    expect(params.webPushSubscribedRef.current).toBe(expected);
    if (mode === '新規作成') {
      expect(check).not.toHaveBeenCalled();
      expect(manager.subscribe).toHaveBeenCalledOnce();
    } else {
      expect(check).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ endpoint: sub.endpoint }),
        expect.any(String), 'old', expect.any(AbortSignal));
      expect(manager.subscribe).not.toHaveBeenCalled();
    }
    expect(api.subscribePush).toHaveBeenCalledTimes(expected && mode !== '同一ログイン' ? 1 : 0);
    expect(sub.unsubscribe).not.toHaveBeenCalled();
  }
);

it('公開鍵が一致する購読は再作成しない', async () => {
  const { syncWebPushSubscription, manager, sub } = setup();
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(manager.subscribe).not.toHaveBeenCalled();
});

it('登録中に購読変更が届いた場合は終了後に新しい配信先を一度だけ確認する', async () => {
  vi.useFakeTimers();
  const { syncWebPushSubscription, manager, sub } = setup();
  let release!: () => void;
  vi.mocked(api.subscribePush).mockReturnValueOnce(new Promise(resolve => {
    release = () => resolve({ ok: true });
  }));
  const first = syncWebPushSubscription(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(api.subscribePush).toHaveBeenCalledOnce();
  const updated = { ...sub, endpoint: 'https://example.invalid/second' };
  manager.getSubscription.mockResolvedValue(updated);
  vi.mocked(api.checkPushSubscription).mockResolvedValue({ active: false });
  const changed = syncWebPushSubscription(true, true);
  const repeated = syncWebPushSubscription(true, true);
  release();
  expect(await Promise.all([first, changed, repeated])).toEqual([true, true, true]);
  expect(manager.getSubscription).toHaveBeenCalledTimes(2);
  expect(api.subscribePush).toHaveBeenCalledTimes(2);
  expect(api.subscribePush).toHaveBeenLastCalledWith(expect.objectContaining({ endpoint: updated.endpoint }), 'old');
});

it('有効期限を迎えた購読は5分以内でも照合してから作り直し、古い鍵を登録しない', async () => {
  vi.useFakeTimers();
  const { syncWebPushSubscription, sub, manager, params } = setup();
  manager.getSubscription.mockResolvedValue({ ...sub, expirationTime: Date.now() + 1000 });
  expect(await syncWebPushSubscription(true)).toBe(true);
  vi.advanceTimersByTime(1000);
  const renewed = { ...sub, endpoint: 'https://example.invalid/fresh' };
  manager.subscribe.mockResolvedValue(renewed);
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(api.unsubscribePush).toHaveBeenCalledWith(sub.endpoint, 'old');
  expect(sub.unsubscribe).toHaveBeenCalledBefore(manager.subscribe);
  expect(api.subscribePush).toHaveBeenLastCalledWith(expect.objectContaining({ endpoint: renewed.endpoint }), 'old');
  expect(params.webPushSubscribedRef.current).toBe(true);
});

it('購読の再作成に失敗したら期限切れの購読を登録せず代替通知に戻す', async () => {
  const { syncWebPushSubscription, sub, manager, params } = setup();
  const expired = { ...sub, expirationTime: Date.now() - 1 };
  manager.getSubscription.mockResolvedValue(expired);
  manager.subscribe.mockResolvedValue(expired);
  expect(await syncWebPushSubscription(true)).toBe(false);
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(params.webPushSubscribedRef.current).toBe(false);
});

it('購読済みでも一定時間後の復帰時に登録を照合し、有効な購読は書き換えず失効分だけ再登録する', async () => {
  vi.useFakeTimers();
  const { syncWebPushSubscription, manager, params } = setup();
  expect(await syncWebPushSubscription(true)).toBe(true);
  vi.advanceTimersByTime(299_999);
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(manager.getSubscription).toHaveBeenCalledOnce();
  expect(api.checkPushSubscription).toHaveBeenCalledOnce();
  vi.mocked(api.checkPushSubscription).mockResolvedValueOnce({ active: true });
  vi.advanceTimersByTime(1);
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(api.checkPushSubscription).toHaveBeenCalledTimes(2);
  expect(api.subscribePush).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(300_000);
  vi.mocked(api.checkPushSubscription).mockResolvedValueOnce({ active: false });
  vi.mocked(api.subscribePush).mockRejectedValueOnce(new Error('offline'));
  expect(await syncWebPushSubscription(true)).toBe(false);
  expect(api.subscribePush).toHaveBeenCalledTimes(2);
  expect(params.webPushSubscribedRef.current).toBe(false);
  expect(params.webPushSyncedUserIdRef.current).toBeNull();
  expect(manager.subscribe).not.toHaveBeenCalled();
});

it('公開鍵が変わった場合は旧購読を解除し、新しい配信先を登録する', async () => {
  const { syncWebPushSubscription, manager, sub } = setup();
  new Uint8Array(sub.options.applicationServerKey)[1] = 1;
  manager.subscribe.mockResolvedValue({ ...sub, endpoint: 'https://example.invalid/new' });
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(api.unsubscribePush).toHaveBeenCalledWith(sub.endpoint, 'old');
  expect(sub.unsubscribe).toHaveBeenCalledBefore(manager.subscribe);
  expect(manager.subscribe).toHaveBeenCalledWith({ userVisibleOnly: true, applicationServerKey: key });
  expect(api.subscribePush).toHaveBeenCalledWith(expect.objectContaining({
    endpoint: 'https://example.invalid/new',
  }), 'old');
});

it('公開鍵取得失敗時は旧購読を削除せず同期成功にも扱わない', async () => {
  const { syncWebPushSubscription, sub } = setup();
  vi.mocked(api.getPushVapidPublicKey).mockRejectedValueOnce(new Error('offline'));
  expect(await syncWebPushSubscription(true)).toBe(false);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it('解除の照合中に同じ利用者が再ログインしたら共有購読を解除しない', async () => {
  const { unsubscribeWebPush, params, sub } = setup();
  vi.mocked(api.unsubscribePush).mockImplementationOnce(async () => {
    params.stateRef.current.user!.logout_id = 'new';
    return { ok: true };
  });
  expect(await unsubscribeWebPush()).toBe(false);
  expect(api.unsubscribePush).toHaveBeenCalledWith(sub.endpoint, 'old');
  expect(sub.unsubscribe).not.toHaveBeenCalled();
});

it.each(['register', 'off', 'key'])('画面セッション不一致で%sを止め再同期する', async action => {
  const { syncWebPushSubscription, unsubscribeWebPush, params, sub, manager } = setup();
  const conflict = new ApiError(409, 'conflict', 'session_changed');
  params.resyncSession.mockReturnValue(true);
  if (action === 'key') new Uint8Array(sub.options.applicationServerKey)[1] = 1;
  vi.mocked(api.unsubscribePush).mockRejectedValue(conflict);
  vi.mocked(api.subscribePush).mockRejectedValue(conflict);
  expect(await (action === 'off' ? unsubscribeWebPush() : syncWebPushSubscription(true))).toBe(false);
  expect(params.resyncSession).toHaveBeenCalledWith(conflict, 'old');
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(manager.subscribe).not.toHaveBeenCalled();
  expect(params.setWebPushSubscribed).not.toHaveBeenCalledWith(true);
});

it('旧タブの拒否では共有設定を維持し、現タブの解除完了後だけ再読込先にもOFFを反映する', async () => {
  const pref = 'seiryokuzu_browser_notif_enabled';
  const values = new Map([[pref, '1']]);
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: vi.fn((key: string, value: string) => values.set(key, value)),
  });
  const old = setup();
  const active = setup();
  active.params.stateRef.current.user!.logout_id = 'current';
  old.params.resyncSession.mockReturnValue(true);
  vi.mocked(api.unsubscribePush).mockRejectedValueOnce(new Error('stale'));
  await old.toggleBrowserNotif();
  expect(localStorage.setItem).not.toHaveBeenCalled();
  expect(loadBrowserNotifPreference(false).enabled).toBe(true);
  expect(active.sub.unsubscribe).not.toHaveBeenCalled();
  expect(old.params.closeActiveBrowserNotifs).not.toHaveBeenCalled();
  active.sub.unsubscribe.mockImplementationOnce(async () => {
    expect(loadBrowserNotifPreference(false).enabled).toBe(true);
    return true;
  });
  await active.toggleBrowserNotif();
  expect(api.unsubscribePush).toHaveBeenLastCalledWith(active.sub.endpoint, 'current');
  expect(loadBrowserNotifPreference(true).enabled).toBe(false);
  expect(active.params.browserNotifEnabledRef.current).toBe(false);
  // storage 到着前で旧タブのメモリが ON でも再登録しない。
  expect(await old.syncWebPushSubscription(true, true)).toBe(false);
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it.each(['register', 'off', 'key'])('所有者競合で%sを止めても画面を再読込しない', async action => {
  const { syncWebPushSubscription, toggleBrowserNotif, params, sub, manager } = setup();
  params.stateRef.current.user = { id: 2, logout_id: 'next' } as UserProfile;
  if (action === 'key') new Uint8Array(sub.options.applicationServerKey)[1] = 1;
  const conflict = new ApiError(409, 'conflict', 'push_owner_changed');
  vi.mocked(api.unsubscribePush).mockRejectedValue(conflict);
  vi.mocked(api.subscribePush).mockRejectedValue(conflict);
  for (let attempt = 0; attempt < 2; attempt++) {
    if (action === 'off') await toggleBrowserNotif();
    else expect(await syncWebPushSubscription(true, true)).toBe(false);
  }
  expect(params.resyncSession).not.toHaveBeenCalled();
  expect(params.browserNotifEnabledRef.current).toBe(true);
  expect(params.setWebPushSubscribed).not.toHaveBeenCalledWith(true);
  expect(sub.unsubscribe).not.toHaveBeenCalled();
  expect(manager.subscribe).not.toHaveBeenCalled();
  if (action === 'key') expect(api.subscribePush).not.toHaveBeenCalled();
});

it('未ログインではタブ内だけ通知を止め、共有設定と購読に触れない', async () => {
  const { params, toggleBrowserNotif, manager } = setup();
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: vi.fn() });
  params.stateRef.current.user = null;
  await toggleBrowserNotif();
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(params.setBrowserNotifEnabled).toHaveBeenCalledWith(false);
  expect(params.setGuestNotifOff).toHaveBeenCalledWith(true);
  expect(params.closeActiveBrowserNotifs).toHaveBeenCalledOnce();
  expect(manager.getSubscription).not.toHaveBeenCalled();
  expect(api.getMe).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  expect(localStorage.setItem).not.toHaveBeenCalled();
});

it.each(['old', 'new', 'offline'])('購読先がない場合も共有OFFの前に画面セッションを照合する (%s)', async id => {
  const { params, toggleBrowserNotif, manager } = setup();
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: vi.fn() });
  manager.getSubscription.mockResolvedValue(null);
  if (id === 'offline') vi.mocked(api.getMe).mockRejectedValue(new Error('offline'));
  else vi.mocked(api.getMe).mockResolvedValue({ id: 1, logout_id: id } as UserProfile);
  await toggleBrowserNotif();
  expect(api.getMe).toHaveBeenCalledOnce();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  expect(params.browserNotifEnabledRef.current).toBe(id !== 'old');
  if (id === 'old') {
    expect(localStorage.setItem).toHaveBeenCalledExactlyOnceWith(BROWSER_NOTIF_PREF_KEY, JSON.stringify({ enabled: false, offVersion: 1 }));
  } else {
    expect(localStorage.setItem).not.toHaveBeenCalled();
    expect(params.closeActiveBrowserNotifs).not.toHaveBeenCalled();
    if (id === 'new') expect(params.resyncSession).toHaveBeenCalledWith(
      expect.objectContaining({ code: 'session_changed' }), 'old');
  }
});

it.each(['off', 'session', 'offAgain'])('古い自動同期を待って有効な新しいONだけを登録する (%s)', async reason => {
  const { params, toggleBrowserNotif, syncWebPushSubscription, manager, sub } = setup();
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '1']]);
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
  });
  let release!: () => void;
  manager.getSubscription.mockImplementationOnce(() => new Promise(resolve => {
    release = () => resolve(sub);
  }));
  const old = syncWebPushSubscription(true);
  await vi.waitFor(() => expect(manager.getSubscription).toHaveBeenCalledOnce());
  if (reason === 'session') {
    params.stateRef.current.user!.logout_id = 'new';
    vi.mocked(api.getMe).mockResolvedValue(params.stateRef.current.user!);
  } else saveBrowserNotifPreference(false);
  params.browserNotifEnabledRef.current = false;
  const enabling = toggleBrowserNotif();
  if (reason === 'offAgain') {
    saveBrowserNotifPreference(false);
    saveBrowserNotifPreference(true);
  }
  release();
  expect(await old).toBe(false);
  await enabling;
  expect(params.tryEnableBrowserNotifWithTest).not.toHaveBeenCalled();
  if (reason === 'offAgain') {
    expect(api.subscribePush).not.toHaveBeenCalled();
    expect(params.addToast).not.toHaveBeenCalled();
  } else {
    expect(api.subscribePush).toHaveBeenCalledExactlyOnceWith(expect.anything(), params.stateRef.current.user!.logout_id);
    expect(params.addToast).toHaveBeenCalledWith(expect.stringContaining('ON'), 'success');
  }
});

it('storage 到着前にロック待ちで別タブがOFFにしたら通知テストに進まない', async () => {
  const { toggleBrowserNotif, params } = setup();
  params.browserNotifEnabledRef.current = false;
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, next: string) => { values.set(key, next); },
  });
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: {
    request: (_name: string, _options: LockOptions, action: () => Promise<boolean>) => {
      if (loadBrowserNotifPreference(false).enabled) saveBrowserNotifPreference(false);
      return action();
    },
  } });
  await toggleBrowserNotif();
  expect(params.tryEnableBrowserNotifWithTest).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(loadBrowserNotifPreference(true).enabled).toBe(false);
});

it.each(['show', 'timer', 'session', 'success'])('通知テスト完了直前にも操作の有効性を確認する (%s)', async reason => {
  vi.useFakeTimers();
  const { toggleBrowserNotif, params } = setup();
  params.browserNotifEnabledRef.current = false;
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
  const save = vi.fn((key: string, next: string) => { values.set(key, next); });
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: save,
  });
  Object.assign(window, { setTimeout, clearTimeout });
  const active = { current: null as Notification | null };
  params.tryEnableBrowserNotifWithTest.mockImplementation(useBrowserNotificationTest({
    ...params, cancelBrowserNotifTestRef: { current: null }, activeTestBrowserNotifRef: active,
  }));
  vi.mocked(api.subscribePush).mockRejectedValue(new Error('offline'));
  const pending = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  expect(active.current).not.toBeNull();
  save.mockClear();
  if (reason === 'session') params.stateRef.current.user!.logout_id = 'new';
  else if (reason !== 'success') {
    saveBrowserNotifPreference(false);
    save.mockClear();
  }
  if (reason === 'timer') await vi.advanceTimersByTimeAsync(300);
  else active.current!.onshow?.(new Event('show'));
  await pending;
  if (reason === 'success') {
    expect(params.addToast).toHaveBeenCalledWith(expect.stringContaining('ON'), 'success');
  } else {
    expect(save).not.toHaveBeenCalled();
    expect(params.addToast).not.toHaveBeenCalled();
  }
  expect(vi.getTimerCount()).toBe(0);
});

it.each(['push_owner_changed', 'session_changed', undefined])(
  '配信先の交替後、旧配信先の所有者競合だけを解除待ちから除く (%s)', async code => {
    const { toggleBrowserNotif, params, manager, sub } = setup();
    const current = { ...sub, endpoint: 'https://example.invalid/current', unsubscribe: vi.fn().mockResolvedValue(true) };
    vi.stubGlobal('localStorage', { getItem: () => null, setItem: vi.fn() });
    const remove = vi.mocked(api.unsubscribePush);
    remove.mockRejectedValueOnce(new Error('offline'));
    await toggleBrowserNotif();
    manager.getSubscription.mockResolvedValue(current);
    remove.mockRejectedValueOnce(new ApiError(409, 'conflict', code));
    params.resyncSession.mockClear().mockReturnValue(true);
    await toggleBrowserNotif();
    expect(sub.unsubscribe).not.toHaveBeenCalled();
    expect(remove.mock.calls[1]).toEqual([sub.endpoint, 'old']);
    if (code === 'push_owner_changed') {
      expect(remove.mock.calls[2]).toEqual([current.endpoint, 'old']);
      expect(current.unsubscribe).toHaveBeenCalledOnce();
      expect(params.resyncSession).not.toHaveBeenCalled();
      expect(params.browserNotifEnabledRef.current).toBe(false);
      expect(localStorage.setItem).toHaveBeenCalledExactlyOnceWith(BROWSER_NOTIF_PREF_KEY, JSON.stringify({ enabled: false, offVersion: 1 }));
    } else {
      expect(remove).toHaveBeenCalledTimes(2);
      expect(current.unsubscribe).not.toHaveBeenCalled();
      expect(params.browserNotifEnabledRef.current).toBe(true);
      expect(localStorage.setItem).not.toHaveBeenCalled();
      if (code === 'session_changed') expect(params.resyncSession).toHaveBeenCalledOnce();
    }
  }
);

it.each(['permission', 'show', 'timer'])(
  '初期OFFから別タブでON→OFFと変わった場合、storage未到着でも古い操作でONに戻さない (%s)',
  async stage => {
    vi.useFakeTimers();
    const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
    const save = vi.fn((key: string, next: string) => { values.set(key, next); });
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: save,
    });
    const { toggleBrowserNotif, params } = setup();
    // Push 非対応（通知テスト経路）かつ初期 OFF から開始する。
    delete (window as unknown as Record<string, unknown>).PushManager;
    params.browserNotifEnabledRef.current = false;
    Object.assign(window, { setTimeout, clearTimeout });
    const active = { current: null as Notification | null };
    params.tryEnableBrowserNotifWithTest.mockImplementation(useBrowserNotificationTest({
      ...params, cancelBrowserNotifTestRef: { current: null }, activeTestBrowserNotifRef: active,
    }));

    const simulateOtherTabOnThenOff = () => {
      saveBrowserNotifPreference(true);
      saveBrowserNotifPreference(false);
      save.mockClear();
    };

    if (stage === 'permission') {
      let resolvePerm!: (perm: NotificationPermission) => void;
      (Notification as unknown as { permission: string; requestPermission: () => Promise<NotificationPermission> }).permission = 'default';
      (Notification as unknown as { requestPermission: () => Promise<NotificationPermission> }).requestPermission = () =>
        new Promise<NotificationPermission>(resolve => {
          resolvePerm = perm => {
            (Notification as unknown as { permission: string }).permission = perm;
            resolve(perm);
          };
        });
      const pending = toggleBrowserNotif();
      await vi.advanceTimersByTimeAsync(0);
      simulateOtherTabOnThenOff();
      resolvePerm('granted');
      await pending;
      expect(active.current).toBeNull();
    } else {
      const pending = toggleBrowserNotif();
      await vi.advanceTimersByTimeAsync(0);
      expect(active.current).not.toBeNull();
      simulateOtherTabOnThenOff();
      if (stage === 'timer') await vi.advanceTimersByTimeAsync(300);
      else active.current!.onshow?.(new Event('show'));
      await pending;
    }

    expect(save).not.toHaveBeenCalled();
    expect(loadBrowserNotifPreference(true).enabled).toBe(false);
    expect(params.browserNotifEnabledRef.current).toBe(false);
    expect(params.addToast).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  }
);

it.each([true, false])('鍵更新の解除が期限後に失敗したら最新設定で一度だけ再照合 ON=%s', async enabled => {
  vi.useFakeTimers();
  const { params, syncWebPushSubscription, manager, sub } = setup();
  const next = { ...sub, options: { applicationServerKey: key.slice().buffer } };
  new Uint8Array(sub.options.applicationServerKey)[1] = 1;
  manager.subscribe.mockResolvedValue(next);
  let reject!: () => void;
  sub.unsubscribe.mockImplementationOnce(() => new Promise((_, fail) => {
    reject = () => fail(new Error('late failure'));
  }));
  const first = syncWebPushSubscription(true);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await first).toBe(false);
  expect(await syncWebPushSubscription(true, true)).toBe(false);
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  params.browserNotifEnabledRef.current = enabled;
  reject();
  await vi.advanceTimersByTimeAsync(0);
  expect(manager.subscribe).toHaveBeenCalledTimes(enabled ? 1 : 0);
  expect(api.subscribePush).toHaveBeenCalledTimes(enabled ? 1 : 0);
  if (enabled) expect(sub.unsubscribe).toHaveBeenCalledTimes(2);
});

it('購読済みの鍵更新でブラウザ解除に失敗しても5分間は自動再試行しない', async () => {
  vi.useFakeTimers();
  const { syncWebPushSubscription, params, sub, manager } = setup();
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(params.webPushSubscribedRef.current).toBe(true);
  new Uint8Array(sub.options.applicationServerKey)[1] = 1;
  sub.unsubscribe.mockResolvedValueOnce(false);
  expect(await syncWebPushSubscription(true, true)).toBe(false);
  expect(params.webPushSubscribedRef.current).toBe(false);
  expect(params.webPushSyncedUserIdRef.current).toBeNull();
  expect(params.setWebPushSubscribed).toHaveBeenLastCalledWith(false);
  expect(await syncWebPushSubscription(true)).toBe(false);
  expect(manager.getSubscription).toHaveBeenCalledTimes(2);
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(300_000);
  expect(await syncWebPushSubscription(true)).toBe(true);
  expect(sub.unsubscribe).toHaveBeenCalledTimes(2);
});

it.each(['browser_false', 'server_false', 'browser_session_changed', 'browser_other_tab_off'])(
  'Push鍵更新時の解除失敗と操作中止を区別する (%s)',
  async mode => {
    const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, next: string) => { values.set(key, next); },
    });
    const { toggleBrowserNotif, params, sub, manager } = setup();
    params.browserNotifEnabledRef.current = false;
    params.webPushSubscribedRef.current = true;
    new Uint8Array(sub.options.applicationServerKey)[1] = 1;
    if (mode === 'server_false') {
      vi.mocked(api.unsubscribePush).mockResolvedValueOnce({ ok: false });
    } else if (mode === 'browser_false') {
      sub.unsubscribe.mockResolvedValueOnce(false);
    } else if (mode === 'browser_session_changed') {
      sub.unsubscribe.mockImplementationOnce(async () => {
        params.stateRef.current.user!.logout_id = 'new';
        return false;
      });
    } else if (mode === 'browser_other_tab_off') {
      sub.unsubscribe.mockImplementationOnce(async () => {
        saveBrowserNotifPreference(false);
        return false;
      });
    }

    await toggleBrowserNotif();

    expect(manager.subscribe).not.toHaveBeenCalled();
    expect(api.subscribePush).not.toHaveBeenCalled();
    expect(params.addToast).not.toHaveBeenCalledWith(expect.stringContaining('バックグラウンド通知を ON'), 'success');
    if (mode === 'browser_false' || mode === 'server_false') {
      expect(params.tryEnableBrowserNotifWithTest).toHaveBeenCalledOnce();
      if (mode === 'browser_false') {
        expect(params.webPushSubscribedRef.current).toBe(false);
        expect(params.setWebPushSubscribed).toHaveBeenCalledWith(false);
      }
    } else {
      expect(params.tryEnableBrowserNotifWithTest).not.toHaveBeenCalled();
      expect(params.addToast).not.toHaveBeenCalled();
    }
  }
);

it.each(['changed', 'offline'])('本人照合できないタブは共有通知をONにしない (%s)', async reason => {
  const { toggleBrowserNotif, params } = setup();
  params.browserNotifEnabledRef.current = false;
  const setItem = vi.fn();
  vi.stubGlobal('localStorage', { getItem: () => '0', setItem });
  if (reason === 'changed') vi.mocked(api.getMe).mockResolvedValue({ id: 2, logout_id: 'other' } as UserProfile);
  else vi.mocked(api.getMe).mockRejectedValue(new Error('offline'));
  await toggleBrowserNotif();
  expect(setItem).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(params.browserNotifEnabledRef.current).toBe(false);
});

it.each(['sync', 'subscription'])('ログアウト準備全体の期限後に完了した取得を破棄する (%s)', async stage => {
  vi.useFakeTimers();
  const { preparePushLogout, syncWebPushSubscription, manager, params, sub } = setup();
  let finish!: () => void;
  manager.getSubscription.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve(sub); }));
  const sync = stage === 'sync' ? syncWebPushSubscription(true, true) : null;
  await vi.advanceTimersByTimeAsync(0);
  params.logoutBusyRef.current = true;
  const pending = preparePushLogout('old', false);
  await vi.advanceTimersByTimeAsync(1000);
  expect(await pending).toEqual([]);
  params.logoutBusyRef.current = false;
  params.setWebPushSubscribed.mockClear();
  finish();
  await vi.advanceTimersByTimeAsync(0);
  await sync;
  expect(manager.getSubscription).toHaveBeenCalledOnce();
  expect(params.setWebPushSubscribed).not.toHaveBeenCalled();
  expect(params.addToast).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it('登録応答が期限に間に合わなくても同期中に取得済みの配信先は渡す', async () => {
  vi.useFakeTimers();
  const { preparePushLogout, syncWebPushSubscription, params, sub } = setup();
  let finish!: () => void;
  vi.mocked(api.subscribePush).mockReturnValue(new Promise(resolve => {
    finish = () => resolve({ ok: true });
  }));
  const sync = syncWebPushSubscription(true, true);
  await vi.advanceTimersByTimeAsync(0);
  expect(api.subscribePush).toHaveBeenCalledOnce();
  params.logoutBusyRef.current = true;
  const pending = preparePushLogout('old', false);
  await vi.advanceTimersByTimeAsync(1000);
  expect(await pending).toEqual([sub.endpoint]);
  params.logoutBusyRef.current = false;
  finish();
  expect(await sync).toBe(false);
  expect(params.setWebPushSubscribed).not.toHaveBeenCalledWith(true);
});

it.each([false, true])('期限切れの解除が再ログイン後のトグルと操作中状態を妨げない（Web Locks %s）', async locks => {
  vi.useFakeTimers();
  const { preparePushLogout, toggleBrowserNotif, params, manager, sub } = setup();
  if (!locks) vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker });
  if (locks) {
    let tail = Promise.resolve();
    vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: {
      request: (_name: string, _options: LockOptions, run: () => Promise<boolean>) => {
        const next = tail.then(run);
        tail = next.then(() => {});
        return next;
      },
    } });
  }
  let oldDone!: () => void;
  let newDone!: () => void;
  manager.getSubscription
    .mockReturnValueOnce(new Promise(resolve => { oldDone = () => resolve(sub); }))
    .mockReturnValueOnce(new Promise(resolve => { newDone = () => resolve(sub); }));
  const old = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  params.logoutBusyRef.current = true;
  const logout = preparePushLogout('old', false);
  await vi.advanceTimersByTimeAsync(1000);
  await logout;
  expect(params.browserNotifBusyRef.current).toBe(false);
  params.logoutBusyRef.current = false;
  params.stateRef.current.user!.logout_id = 'new';
  const active = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  expect(manager.getSubscription).toHaveBeenCalledTimes(2);
  oldDone();
  await old;
  expect(params.browserNotifBusyRef.current).toBe(true);
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  newDone();
  await active;
  expect(params.browserNotifBusyRef.current).toBe(false);
  expect(api.unsubscribePush).toHaveBeenCalledExactlyOnceWith(sub.endpoint, 'new');
});

it('ログアウト待機中に同期が取得した旧宛先を再取得失敗時も渡す', async () => {
  vi.useFakeTimers();
  const { preparePushLogout, syncWebPushSubscription, manager, params, sub } = setup();
  let finish!: () => void;
  manager.getSubscription.mockReturnValueOnce(new Promise(resolve => { finish = () => resolve(sub); }))
    .mockRejectedValueOnce(new Error('offline'));
  const sync = syncWebPushSubscription(true, true);
  await vi.advanceTimersByTimeAsync(0);
  params.logoutBusyRef.current = true;
  const logout = preparePushLogout('old', false);
  finish();
  expect(await sync).toBe(false);
  expect(await logout).toEqual([sub.endpoint]);
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it.each([401, 409])('期限後の解除時本人照合エラー %d は再読み込みしない', async status => {
  vi.useFakeTimers();
  const { preparePushLogout, toggleBrowserNotif, manager, params } = setup();
  manager.getSubscription.mockResolvedValue(null);
  let fail!: (err: Error) => void;
  vi.mocked(api.getMe).mockReturnValue(new Promise((_, reject) => { fail = reject; }));
  const off = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  expect(api.getMe).toHaveBeenCalledOnce();
  params.logoutBusyRef.current = true;
  const logout = preparePushLogout('old', false);
  await vi.advanceTimersByTimeAsync(1000);
  expect(await logout).toEqual([]);
  params.logoutBusyRef.current = false;
  fail(new ApiError(status, 'expired'));
  await off;
  expect(params.resyncSession).not.toHaveBeenCalled();
  expect(params.addToast).toHaveBeenCalledOnce();
});

it.each(['success', 'changed', 'storage', 'offline', 'cancel'])('代替通知のONは本人照合と保存の成功後だけ表示する (%s)', async reason => {
  vi.useFakeTimers();
  const { toggleBrowserNotif, params } = setup();
  delete (window as unknown as Record<string, unknown>).PushManager;
  params.browserNotifEnabledRef.current = false;
  Object.assign(window, { setTimeout, clearTimeout });
  const save = vi.fn(() => { if (reason === 'storage') throw new Error('quota'); });
  vi.stubGlobal('localStorage', { getItem: () => '0', setItem: save });
  const cancel = { current: null as (() => void) | null };
  params.tryEnableBrowserNotifWithTest.mockImplementation(useBrowserNotificationTest({
    ...params, cancelBrowserNotifTestRef: cancel, activeTestBrowserNotifRef: { current: null },
  }));
  let finish!: () => void;
  vi.mocked(api.getMe).mockReturnValue(new Promise((resolve, reject) => {
    finish = () => reason === 'offline' ? reject(new Error('offline'))
      : resolve({ id: 1, logout_id: reason === 'changed' ? 'new' : 'old' } as UserProfile);
  }));
  const pending = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(300);
  expect(api.getMe).toHaveBeenCalledOnce();
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(params.addToast).not.toHaveBeenCalled();
  expect(save).not.toHaveBeenCalled();
  if (reason === 'cancel') cancel.current?.();
  finish();
  await pending;
  await vi.advanceTimersByTimeAsync(0);
  expect(params.browserNotifEnabledRef.current).toBe(reason === 'success');
  if (reason === 'success') {
    expect(save).toHaveBeenCalledBefore(params.setBrowserNotifEnabled);
    expect(params.addToast).toHaveBeenCalledWith(expect.stringContaining('ON'), 'success');
  } else {
    expect(params.addToast).not.toHaveBeenCalledWith(expect.anything(), 'success');
    if (reason !== 'storage') expect(save).not.toHaveBeenCalled();
  }
});

it('再試行でも既知の宛先と同じセッションの新しい宛先を集約する', async () => {
  const { preparePushLogout, manager, sub } = setup();
  expect(await preparePushLogout('old', false)).toEqual([sub.endpoint]);
  const next = { ...sub, endpoint: 'https://example.invalid/next' };
  manager.getSubscription.mockResolvedValue(next);
  expect(await preparePushLogout('old', true)).toEqual([sub.endpoint, next.endpoint]);
});

it('再試行の期限でロック待ちを中止し、既知の宛先を保持してトグルを解放する', async () => {
  vi.useFakeTimers();
  const { preparePushLogout, toggleBrowserNotif, params, sub } = setup();
  await preparePushLogout('old', false);
  const aborted = vi.fn();
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: {
    request: (_name: string, { signal }: LockOptions) => new Promise((_, reject) => {
      signal!.addEventListener('abort', () => { aborted(); reject(signal!.reason); });
    }),
  } });
  const off = toggleBrowserNotif();
  await vi.advanceTimersByTimeAsync(0);
  expect(params.browserNotifBusyRef.current).toBe(true);
  params.logoutBusyRef.current = true;
  const retry = preparePushLogout('old', true);
  await vi.advanceTimersByTimeAsync(1000);
  expect(await retry).toEqual([sub.endpoint]);
  expect(aborted).toHaveBeenCalledOnce();
  await off;
  expect(params.browserNotifBusyRef.current).toBe(false);
  expect(api.unsubscribePush).not.toHaveBeenCalled();
});

it.each([true, false])('保存ロックを待つ古いONは別タブのOFFを上書きしない（Push %s）', async push => {
  const { params, toggleBrowserNotif } = setup();
  params.browserNotifEnabledRef.current = false;
  if (!push) {
    delete (window as unknown as Record<string, unknown>).PushManager;
    params.tryEnableBrowserNotifWithTest.mockImplementation(async (_current, confirm) => { await confirm(); });
  }
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
  const write = vi.fn((key: string, value: string) => values.set(key, value));
  vi.stubGlobal('localStorage', { getItem: (key: string) => values.get(key) ?? null, setItem: write });
  const request = vi.fn(async (_name: string, _options: LockOptions, run: () => Promise<boolean>) => {
    saveBrowserNotifPreference(false);
    return run();
  });
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: { request } });
  await toggleBrowserNotif();
  expect(request).toHaveBeenCalledExactlyOnceWith('seiryokuzu-push', expect.anything(), expect.any(Function));
  expect(write).toHaveBeenCalledOnce();
  expect(loadBrowserNotifPreference(true)).toEqual({ enabled: false, offVersion: 1 });
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it('ONとOFFの保存は購読と同じロックを保持し、再入しない', async () => {
  const { params, toggleBrowserNotif } = setup();
  params.browserNotifEnabledRef.current = false;
  let held = false;
  const names: string[] = [];
  const writes: boolean[] = [];
  const values = new Map([[BROWSER_NOTIF_PREF_KEY, '0']]);
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { writes.push(held); values.set(key, value); },
  });
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker, locks: {
    request: async (name: string, _options: LockOptions, run: () => Promise<boolean>) => {
      names.push(held ? 'nested' : name);
      held = true;
      try { return await run(); } finally { held = false; }
    },
  } });
  await toggleBrowserNotif();
  await toggleBrowserNotif();
  expect(names).toEqual(Array(3).fill('seiryokuzu-push'));
  expect(writes).toEqual([true, true]);
  expect(loadBrowserNotifPreference(true)).toEqual({ enabled: false, offVersion: 1 });
});

it('排他非対応時はOFFの解除とタブ内停止を維持し、共有設定と再ONを拒否する', async () => {
  const { params, toggleBrowserNotif, sub } = setup();
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker });
  const setItem = vi.fn();
  vi.stubGlobal('localStorage', { getItem: () => null, setItem });
  await toggleBrowserNotif();
  expect(sub.unsubscribe).toHaveBeenCalledOnce();
  expect(params.unsavedOffSessionRef.current).toBe('old');
  await toggleBrowserNotif();
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(params.addToast).toHaveBeenLastCalledWith(expect.stringContaining('排他制御'), 'error');
  expect(setItem).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it.each([
  ['default', true], ['default', false], ['granted', true], ['granted', false],
] as const)('排他非対応のログイン中は権限要求・テスト前にONを拒否する（%s、Push %s）', async (permission, push) => {
  const { params, toggleBrowserNotif, manager } = setup();
  params.browserNotifEnabledRef.current = false;
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker });
  if (!push) delete (window as unknown as Record<string, unknown>).PushManager;
  const requestPermission = vi.fn().mockResolvedValue('granted');
  Object.assign(Notification, { permission, requestPermission });
  await toggleBrowserNotif();
  expect(requestPermission).not.toHaveBeenCalled();
  expect(params.tryEnableBrowserNotifWithTest).not.toHaveBeenCalled();
  expect(params.setBrowserNotifPermission).not.toHaveBeenCalled();
  expect(api.getMe).not.toHaveBeenCalled();
  expect(navigator.serviceWorker.register).not.toHaveBeenCalled();
  expect(manager.subscribe).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
  expect(params.browserNotifEnabledRef.current).toBe(false);
  expect(params.addToast).toHaveBeenCalledExactlyOnceWith(expect.stringContaining('排他制御'), 'error');
});

it.each(['default', 'granted'])('排他非対応でもゲストはタブ内でONとOFFを切り替えられる（%s）', async permission => {
  const { params, toggleBrowserNotif } = setup();
  vi.stubGlobal('navigator', { serviceWorker: navigator.serviceWorker });
  params.stateRef.current.user = null;
  params.browserNotifEnabledRef.current = false;
  const requestPermission = vi.fn(async () => {
    Object.assign(Notification, { permission: 'granted' });
    return 'granted';
  });
  Object.assign(Notification, { permission, requestPermission });
  params.tryEnableBrowserNotifWithTest.mockImplementation(async () => {
    params.browserNotifEnabledRef.current = true;
  });
  await toggleBrowserNotif();
  expect(requestPermission).toHaveBeenCalledTimes(permission === 'default' ? 1 : 0);
  expect(params.tryEnableBrowserNotifWithTest).toHaveBeenCalledOnce();
  expect(params.setGuestNotifOff).toHaveBeenLastCalledWith(false);
  await toggleBrowserNotif();
  expect(params.setGuestNotifOff).toHaveBeenLastCalledWith(true);
  expect(api.getMe).not.toHaveBeenCalled();
  expect(api.unsubscribePush).not.toHaveBeenCalled();
  expect(api.subscribePush).not.toHaveBeenCalled();
});

it('トーストOFF中でも権限拒否や共有設定保存失敗・排他不可のインライン案内を更新し成功時に解消する', async () => {
  const { params, toggleBrowserNotif } = setup();

  // 1) 通知権限が拒否されている場合（排他ロック利用可能時）
  vi.stubGlobal('navigator', { locks: { request: vi.fn(async (_n: string, cb: () => unknown) => cb()) } });
  params.browserNotifEnabledRef.current = false;
  Object.assign(Notification, { permission: 'denied' });
  await toggleBrowserNotif();
  expect(params.setBrowserNotifFeedback).toHaveBeenLastCalledWith({
    text: 'ブラウザの通知権限がブロックされています。ブラウザの設定から許可してください',
    tone: 'error',
  });

  // 2) ログイン中かつ排他制御非対応の場合
  vi.stubGlobal('navigator', {});
  Object.assign(Notification, { permission: 'granted' });
  await toggleBrowserNotif();
  expect(params.setBrowserNotifFeedback).toHaveBeenLastCalledWith({
    text: 'このブラウザではタブ間の排他制御が使えないため、通知を ON にできません',
    tone: 'error',
  });

  // 3) ゲストで権限許可済み -> 代替ON成功時に古いエラー案内を解消する
  params.stateRef.current.user = null;
  params.tryEnableBrowserNotifWithTest.mockImplementation(async () => {
    params.browserNotifEnabledRef.current = true;
  });
  await toggleBrowserNotif();
  expect(params.setBrowserNotifFeedback).toHaveBeenLastCalledWith(null);
});

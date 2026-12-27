import type { ComponentChildren, VNode } from 'preact';
import { TopNavBar, type TopNavBarProps } from '../TopNavBar';
import { handleLifecycleNotificationServerEvent } from './serverEvent/lifecycleEvents';
import { handleFactionMemberServerEvent } from './serverEvent/factionMemberEvents';
import { handleDiplomacyServerEvent } from './serverEvent/diplomacyEvents';
import { api, ApiError } from '../../shared/api';
import { Minimap } from '../Minimap';
import { useGameSessionActions, type UseGameSessionActionsParams } from './useGameSessionActions';
import { expect, it, vi } from 'vitest';
import { createBoardBuffers } from '../../shared/sab';
import { planMultiSelectExecution } from '../../shared/multiPaint';
import { baseParams, createLandBoard, setCell } from '../../shared/multiPaint.testHelpers';
import { useMetadataSync } from './useMetadataSync';
import { useRendererDisplaySync } from './gameWorkers/useRendererDisplaySync';

const effects: Array<() => void> = [];
vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useRef: (current: unknown) => ({ current }),
  useState: (initial: unknown) => [typeof initial === 'function' ? initial() : initial, vi.fn()],
  useEffect: (fn: () => void) => effects.push(fn),
}));

it('認証失効で旧世代のキュー・外交・遅延プロフィールを破棄し、再接続は一度だけ行う', async () => {
  const wsGenRef = { current: 7 };
  const pendingUserEventsRef = { current: [{ event: {}, wsGen: 7, queuedAtMs: 0 }] };
  const sentActionQueueRef = { current: [{ id: 1 }] };
  const postMessage = vi.fn();
  const stateRef = { current: { user: { id: 1 }, diplomacy: {
    points_generation: "7", point_proposals: [4], ceasefire_schedules: [5],
    ceasefire_proposals: [{id: 6, terms: [7], terms_version: 'old'}],
    wars: [1], cession_proposals: [2], alliance_invites: [3], alliance_rejoin_remaining_ticks: 4,
  } } };
  const { resetPrivateStateOnAuthLoss, refreshUserOnly } = useMetadataSync({
    stateRef, setDiplomacy: vi.fn(), notifSeqRef: { current: 0 },
    wsGenRef, pendingUserEventsRef, sentActionQueueRef,
    netWorkerRef: { current: { postMessage } }, buildWsUrl: () => 'ws://localhost/',
    resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
    resetNotifOnAuthLossStart: vi.fn(), resetNotifOnLoggedOut: vi.fn(),
    apVersionRef: { current: 0 }, autoPaintVersionRef: { current: 0 },
    authGenRef: { current: 0 }, userInitializedRef: {},
    nextInspectReqIdRef: { current: 0 }, hoverInspectReqIdRef: {}, selectInspectReqIdRef: {},
    resetCessionStateRef: { current: vi.fn() }, rejectAllBatchWaitersRef: { current: vi.fn() },
    exitMultiSelectModeRef: { current: vi.fn() }, clearToasts: vi.fn(), resetWsDisconnectState: vi.fn(),
    setUser: vi.fn(), setPendingWar: vi.fn(), setPendingJoinFactionId: vi.fn(), setPinnedFactionId: vi.fn(),
  } as unknown as Parameters<typeof useMetadataSync>[0]);
  const me = vi.spyOn(api, 'getMe').mockResolvedValue({ id: 1 } as Awaited<ReturnType<typeof api.getMe>>);
  const pending = refreshUserOnly();
  resetPrivateStateOnAuthLoss();
  resetPrivateStateOnAuthLoss();
  expect(await pending).toBeNull();
  me.mockRestore();
  expect(stateRef.current.user).toBeNull();
  expect(stateRef.current.diplomacy).toEqual({
    wars: [1],
    points_generation: null, point_proposals: [], ceasefire_schedules: [], ceasefire_proposals: [{id: 6}],
    viewer_user_id: null,
    viewer_faction_id: 0,
    cession_proposals: [],
    alliance_invites: [],
    alliance_rejoin_remaining_ticks: 0,
    protectorate_proposals: [],
    protectorate_rejoin_remaining_ticks: 0,
  });
  expect(pendingUserEventsRef.current).toEqual([]);
  expect(sentActionQueueRef.current).toEqual([]);
  expect(wsGenRef.current).toBe(8);
  const reconnectCalls = postMessage.mock.calls.filter(([m]) => m?.type === 'reconnect');
  expect(reconnectCalls).toHaveLength(1);
  expect(reconnectCalls[0][0]).toMatchObject({ type: 'reconnect', wsGen: 8 });
});

it('非SABの長方形盤面はルール変更時に末尾まで再パックし、再生中は転送を保留する', () => {
  const board = { ...createBoardBuffers(2, 3), sabEnabled: false, terrainRev: 1 };
  board.rawCells.set([1, 7, 10, 0, 1], 5 * 8);
  const uploadFullBoard = vi.fn();
  const timelapseModeRef = { current: false };
  effects.length = 0;
  useRendererDisplaySync({
    seasonMaxLayers: 30, timelapseModeRef, buffersRef: { current: board },
    rendererRef: { current: { uploadFullBoard } }, netWorkerRef: { current: null },
    timelapseCacheRef: { current: new Map() },
  } as unknown as Parameters<typeof useRendererDisplaySync>[0]);
  const syncRules = effects.at(-1)!;
  syncRules();
  expect(board.gpuTex[21] & 15).toBe(6);
  expect(uploadFullBoard).toHaveBeenCalledWith(board.gpuTex, 2, undefined, 3);
  timelapseModeRef.current = true;
  board.rawCells[42] = 20;
  syncRules();
  expect(board.gpuTex[21] & 15).toBe(10);
  expect(uploadFullBoard).toHaveBeenCalledTimes(1);
});

it('アカウント切替で送信済み操作と未処理イベントを破棄して再接続する', () => {
  const postMessage = vi.fn();
  const sentActionQueueRef = { current: [1] };
  const pendingUserEventsRef = { current: [2] };
  const stateRef = { current: { user: { id: 1 } } };
  const { handleAuthSuccess } = useGameSessionActions({
    pendingLogoutIdRef: { current: null },
    setLogoutUnconfirmed: vi.fn(), stateRef, sentActionQueueRef, pendingUserEventsRef, netWorkerRef: { current: { postMessage } },
    wsGenRef: { current: 4 }, buildWsUrl: () => 'ws://localhost/',
    authGenRef: { current: 1 }, apVersionRef: { current: 0 }, autoPaintVersionRef: { current: 0 },
    clearPrivateDiplomacy: vi.fn(), cancelPendingMetadataRefresh: vi.fn(), clearUserInitRetry: vi.fn(), resetAutoPaintEditSession: vi.fn(),
    userInitializedRef: {}, setUser: vi.fn(), clearToasts: vi.fn(), resetNotifOnAuthSuccess: vi.fn(),
    setPendingWar: vi.fn(), setPendingJoinFactionId: vi.fn(), resetCessionStateRef: { current: vi.fn() },
    setSelectedCell: vi.fn(), selectedInfoRef: {}, clearHoverState: vi.fn(), notifyInspectListeners: vi.fn(),
    setPinnedFactionId: vi.fn(), rejectAllBatchWaitersRef: { current: vi.fn() },
    exitMultiSelectModeRef: { current: vi.fn() }, nextInspectReqIdRef: { current: 0 },
    hoverInspectReqIdRef: {}, selectInspectReqIdRef: {}, resetWsDisconnectState: vi.fn(),
    refreshMetadata: vi.fn(), fetchServerNotificationsRef: { current: vi.fn() },
  } as unknown as UseGameSessionActionsParams);
  handleAuthSuccess({ id: 2 } as Parameters<typeof handleAuthSuccess>[0]);
  expect(stateRef.current.user.id).toBe(2);
  expect(sentActionQueueRef.current).toEqual([]);
  expect(pendingUserEventsRef.current).toEqual([]);
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ type: 'reconnect', wsGen: 5 }));
});

it.each(['HTTP 500', '通信エラー', 'ok=false'])(
  'ログアウト失敗時（%s）は画面と個人状態を保ち、再試行成功時だけ他タブにも通知する',
  async (failure) => {
    const logout = vi.spyOn(api, 'logout').mockResolvedValue({ ok: true });
    const setItem = vi.fn();
    vi.stubGlobal('window', { localStorage: { setItem } });
    try {
      if (failure === 'ok=false') logout.mockResolvedValueOnce({ ok: false });
      else logout.mockRejectedValueOnce(failure === 'HTTP 500' ? new ApiError(500, '削除失敗') : new Error('offline'));
      const resetPrivateStateOnAuthLoss = vi.fn();
      const addToast = vi.fn();
      const setMobileMenuOpen = vi.fn();
      const setLogoutBusy = vi.fn();
      const setLogoutUnconfirmed = vi.fn();
      const logoutBusyRef = { current: false };
      const { handleLogout } = useGameSessionActions({
        pendingLogoutIdRef: { current: null }, stateRef: { current: { user: { logout_id: 'original' } } },
        logoutBusyRef, setLogoutUnconfirmed, resetPrivateStateOnAuthLoss, setLogoutBusy, preparePushLogout: vi.fn().mockResolvedValue([]),
        autoPaintEditActiveRef: {}, cessionEditActiveRef: {}, cessionPreviewRef: { current: null },
        modalRef: {}, setMobileMenuOpen, addToast, unmountedRef: {},
      } as unknown as UseGameSessionActionsParams);
      await Promise.all([handleLogout(), handleLogout()]);
      expect(logout).toHaveBeenCalledOnce();
      expect(resetPrivateStateOnAuthLoss).not.toHaveBeenCalled();
      expect(setMobileMenuOpen).not.toHaveBeenCalled();
      expect(setItem).not.toHaveBeenCalled();
      expect(addToast).toHaveBeenCalledWith('ログアウトが完了していません。もう一度ログアウトしてください。', 'error');
      expect(addToast).not.toHaveBeenCalledWith('ログアウトしました', 'info');
      expect(setLogoutBusy).toHaveBeenLastCalledWith(false);
      expect(logoutBusyRef.current).toBe(false);
      expect(setLogoutUnconfirmed).toHaveBeenLastCalledWith(true);

      await handleLogout();
      expect(logout).toHaveBeenCalledTimes(2);
      expect(setLogoutUnconfirmed).toHaveBeenLastCalledWith(false);
      expect(resetPrivateStateOnAuthLoss).toHaveBeenCalledOnce();
      expect(setMobileMenuOpen).toHaveBeenCalledWith(false);
      expect(setItem).toHaveBeenCalledOnce();
      expect(addToast).toHaveBeenLastCalledWith('ログアウトしました', 'info');
    } finally {
      logout.mockRestore();
      vi.unstubAllGlobals();
    }
  }
);

it('再試行時に別タブで再ログイン済みなら新セッションに影響を与えず再試行を解除する', async () => {
  const logout = vi.spyOn(api, 'logout').mockRejectedValueOnce(new Error('offline'))
    .mockResolvedValueOnce({ ok: false, session_changed: true });
  const setItem = vi.fn();
  vi.stubGlobal('window', { localStorage: { setItem } });
  try {
    const stateRef = { current: { user: { id: 1, logout_id: 'old' } } };
    const pendingLogoutIdRef = { current: null };
    const preparePushLogout = vi.fn().mockResolvedValue([]);
    const resetPrivateStateOnAuthLoss = vi.fn();
    const setLogoutUnconfirmed = vi.fn();
    const { handleLogout } = useGameSessionActions({
      stateRef, pendingLogoutIdRef, preparePushLogout, resetPrivateStateOnAuthLoss,
      logoutBusyRef: { current: false }, setLogoutBusy: vi.fn(), setLogoutUnconfirmed,
      addToast: vi.fn(), unmountedRef: {},
    } as unknown as UseGameSessionActionsParams);
    await handleLogout();
    stateRef.current.user = { id: 1, logout_id: 'new' };
    await handleLogout();
    expect(logout.mock.calls).toEqual([['old', []], ['old', []]]);
    expect(pendingLogoutIdRef.current).toBeNull();
    expect(setLogoutUnconfirmed).toHaveBeenLastCalledWith(false);
    expect(preparePushLogout).toHaveBeenCalledOnce();
    expect(resetPrivateStateOnAuthLoss).not.toHaveBeenCalled();
    expect(setItem).not.toHaveBeenCalled();
  } finally {
    logout.mockRestore();
    vi.unstubAllGlobals();
  }
});

it('ログアウト対象不一致時に画面が旧セッションのままなら旧状態を解除して本人情報を再取得する', async () => {
  const logout = vi.spyOn(api, 'logout').mockResolvedValueOnce({ ok: false, session_changed: true });
  try {
    const stateRef = { current: { user: { id: 1, logout_id: 'old' } } };
    const pendingLogoutIdRef = { current: null };
    const resetPrivateStateOnAuthLoss = vi.fn();
    const refreshMetadata = vi.fn().mockResolvedValue(undefined);
    const setLogoutUnconfirmed = vi.fn();
    const { handleLogout } = useGameSessionActions({
      stateRef,
      pendingLogoutIdRef,
      preparePushLogout: vi.fn().mockResolvedValue([]),
      resetPrivateStateOnAuthLoss,
      refreshMetadata,
      logoutBusyRef: { current: false },
      setLogoutBusy: vi.fn(),
      setLogoutUnconfirmed,
      addToast: vi.fn(),
      unmountedRef: { current: false },
    } as unknown as UseGameSessionActionsParams);

    await handleLogout();
    expect(pendingLogoutIdRef.current).toBeNull();
    expect(setLogoutUnconfirmed).toHaveBeenLastCalledWith(false);
    expect(resetPrivateStateOnAuthLoss).toHaveBeenCalledOnce();
    expect(refreshMetadata).toHaveBeenCalledWith(true);
  } finally {
    logout.mockRestore();
  }
});

it.each(['先', '後'])('HTTP 500 の%sに失効してもユーザー情報を消してログアウトを再試行できる', async order => {
  const logout = vi.spyOn(api, 'logout').mockResolvedValue({ ok: true });
  const stateRef = { current: { user: { id: 1, logout_id: 'original' } as TopNavBarProps['user'] } };
  const resetPrivateStateOnAuthLoss = () => { stateRef.current.user = null; };
  const addToast = vi.fn();
  const revoke = () => handleLifecycleNotificationServerEvent({ type: 'session_revoked' }, {
    stateRef, resetPrivateStateOnAuthLoss, addToast,
  } as unknown as Parameters<typeof handleLifecycleNotificationServerEvent>[1]);
  let logoutUnconfirmed = false;
  let logoutBusy = false;
  const preparePushLogout = vi.fn().mockResolvedValue(['endpoint']);
  const { handleLogout } = useGameSessionActions({
    stateRef, pendingLogoutIdRef: { current: null },
    logoutBusyRef: { current: false }, resetPrivateStateOnAuthLoss, addToast,
    setLogoutUnconfirmed: (value: boolean) => { logoutUnconfirmed = value; },
    setLogoutBusy: (value: boolean) => { logoutBusy = value; },
    preparePushLogout, unmountedRef: {},
    autoPaintEditActiveRef: {}, cessionEditActiveRef: {}, cessionPreviewRef: { current: null },
    modalRef: {}, setMobileMenuOpen: vi.fn(),
  } as unknown as UseGameSessionActionsParams);
  type Button = VNode<{ children?: ComponentChildren; onClick?: () => void; disabled?: boolean }>;
  function findLogout(node: ComponentChildren): Button | undefined {
    if (Array.isArray(node)) return node.map(findLogout).find(Boolean);
    if (!node || typeof node !== 'object' || !('props' in node)) return;
    const vnode = node as Button;
    if (vnode.type === 'button' && vnode.props.onClick === handleLogout) return vnode;
    return findLogout(vnode.props.children);
  }
  const logoutButton = () => findLogout(TopNavBar({
    season: {}, user: stateRef.current.user, logoutBusy, logoutUnconfirmed, onLogout: handleLogout,
  } as unknown as TopNavBarProps));
  try {
    logout.mockImplementationOnce(async () => {
      if (order === '先') revoke();
      throw new ApiError(500, '削除失敗');
    });
    await handleLogout();
    if (order === '後') revoke();
    expect(stateRef.current.user).toBeNull();
    const retry = logoutButton();
    expect(retry?.props.children).toBe('ログアウトを再試行');
    expect(retry?.props.disabled).toBe(false);
    await retry?.props.onClick?.();
    expect(preparePushLogout.mock.calls).toEqual([['original', false], ['original', true]]);
    expect(logout.mock.calls).toEqual([['original', ['endpoint']], ['original', ['endpoint']]]);
    expect(logout).toHaveBeenCalledTimes(2);
    expect(logoutButton()).toBeUndefined();
  } finally {
    logout.mockRestore();
  }
});

it('タイムラプス終了後に現シーズンの最大層数と同化時間に戻す', () => {
  const renderer = { maxLayers: 5, assimilationRequiredTicks: 4 };
  for (const timelapseMode of [true, false]) {
    effects.length = 0;
    useRendererDisplaySync({ rendererRef: { current: renderer }, timelapseMode,
      seasonMaxLayers: 30, seasonAssimilationRequiredTicks: 12,
    } as unknown as Parameters<typeof useRendererDisplaySync>[0]);
    effects.at(-2)!();
    expect(renderer.maxLayers).toBe(timelapseMode ? 5 : 30);
    expect(renderer.assimilationRequiredTicks).toBe(timelapseMode ? 4 : 12);
  }
});

it('ミニマップは書き込み競合時に遅延再試行し成功後に停止する', ({ onTestFinished }) => {
  vi.useFakeTimers();
  onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
  vi.stubGlobal('window', { innerWidth: 1200, setTimeout, clearTimeout,
    requestAnimationFrame: (fn: () => void) => setTimeout(fn, 1), cancelAnimationFrame: clearTimeout });
  vi.stubGlobal('ImageData', class { data = new Uint8ClampedArray(132 * 132 * 4); });
  const ctrl = new Int32Array(new SharedArrayBuffer(4));
  ctrl[0] = 1;
  const getGpuTex = vi.fn(() => new Uint8Array(4));
  effects.length = 0;
  Minimap({ boardWidth: 1, boardHeight: 1, getGpuTex, getCtrl: () => ctrl,
    getViewport: () => null, onJumpTo: vi.fn(), subscribeBoardChange: () => vi.fn() });
  effects[0]();
  vi.advanceTimersByTime(150);
  expect(getGpuTex).toHaveBeenCalledOnce();
  ctrl[0] = 2;
  vi.advanceTimersByTime(2000);
  expect(getGpuTex).toHaveBeenCalledTimes(2);
  expect(vi.getTimerCount()).toBe(0);
});

it('取得した本人が切り替わった時だけ前の通知・外交・自動塗りの下書きを消去する', async () => {
  const stateRef = { current: { user: { id: 1, logout_id: 'a' }, diplomacy: { alliance_invites: [1] } } };
  const resetNotifOnLoggedOut = vi.fn();
  const resetAutoPaintEditSession = vi.fn();
  const next = { id: 2, logout_id: 'b', permissions: {} } as Awaited<ReturnType<typeof api.getMe>>;
  const me = vi.spyOn(api, 'getMe').mockResolvedValue(next);
  const diplomacy = vi.spyOn(api, 'getDiplomacy').mockRejectedValue(new Error('offline'));
  const { refreshUserOnly } = useMetadataSync({
    stateRef, setDiplomacy: vi.fn(), notifSeqRef: { current: 0 }, wsGenRef: { current: 0 },
    pendingUserEventsRef: {}, sentActionQueueRef: {}, netWorkerRef: {}, resetPrivateStateOnAuthLossRef: {},
    forceRefreshMetadataRef: {}, resetNotifOnAuthLossStart: vi.fn(), resetNotifOnLoggedOut, resetAutoPaintEditSession,
    apVersionRef: { current: 0 }, autoPaintVersionRef: { current: 0 }, authGenRef: { current: 0 },
    userInitializedRef: { current: true }, nextInspectReqIdRef: { current: 0 },
    hoverInspectReqIdRef: {}, selectInspectReqIdRef: {}, resetCessionStateRef: { current: vi.fn() },
    rejectAllBatchWaitersRef: { current: vi.fn() }, exitMultiSelectModeRef: { current: vi.fn() },
    clearToasts: vi.fn(), resetWsDisconnectState: vi.fn(), setUser: vi.fn(), setPendingWar: vi.fn(),
    setPendingJoinFactionId: vi.fn(), setPinnedFactionId: vi.fn(), restoreBrowserNotifOnAuth: vi.fn(),
    browserNotifEnabledRef: { current: false }, syncWebPushSubscriptionRef: { current: vi.fn() },
    seasonInitializedRef: { current: false }, appliedDiplomacySeqRef: { current: 0 },
    reconcileJoinRequestNotifications: vi.fn(), reconcileCeasefireNotifications: vi.fn(),
    reconcileCessionNotifications: vi.fn(),
  } as unknown as Parameters<typeof useMetadataSync>[0]);
  try {
    expect(await refreshUserOnly()).toBe(next);
    expect(stateRef.current.diplomacy.alliance_invites).toEqual([]);
    expect(await refreshUserOnly()).toBe(next);
    expect(resetNotifOnLoggedOut).toHaveBeenCalledOnce();
    expect(resetAutoPaintEditSession).toHaveBeenCalledOnce();
    expect(diplomacy).toHaveBeenCalledOnce();
  } finally {
    me.mockRestore();
    diplomacy.mockRestore();
  }
});

it('同一セッションの所属変更で旧案と私的な外交情報を破棄し、旧勢力の応答を除外する', async () => {
  const stateRef = { current: {
    user: { id: 1, logout_id: 'same', faction_id: 2 },
    diplomacy: { wars: [1], alliance_invites: [2], cession_proposals: [3] },
  } };
  const reset = vi.fn();
  const fetch = vi.spyOn(api, 'getDiplomacy').mockResolvedValue({
    viewer_user_id: 1, viewer_faction_id: 2, wars: [], truces: [], ceasefire_proposals: [],
    alliance_invites: [{ id: 1, faction_id: 2, alliance_id: 3 }],
  });
  try {
    const { syncFactionViewer } = useMetadataSync({
      stateRef, setDiplomacy: vi.fn(), notifSeqRef: { current: 0 }, appliedDiplomacySeqRef: { current: 0 },
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {}, resetCessionStateRef: { current: reset },
      reconcileCeasefireNotifications: vi.fn(), reconcileCessionNotifications: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    stateRef.current.user = { ...stateRef.current.user, faction_id: 4, ...{ permissions: {} } };
    syncFactionViewer();
    expect(stateRef.current.diplomacy.cession_proposals).toEqual([]);
    expect(stateRef.current.diplomacy.wars).toEqual([1]);
    await Promise.resolve();
    expect(stateRef.current.diplomacy.alliance_invites).toEqual([]);
    syncFactionViewer();
    expect(reset).toHaveBeenCalledOnce();
    expect(fetch).toHaveBeenCalledOnce();
  } finally {
    fetch.mockRestore();
  }
});

it('/me でゲストからログイン済みへ移ったときはWS主体が不一致なら張り直し、通常ログインとは重複しない', async () => {
  const postMessage = vi.fn();
  const wsGenRef = { current: 1 };
  const wsAuthIdentityRef = {
    current: { wsGen: 1, userId: null, logoutId: null } as {
      wsGen: number;
      userId: number | null;
      logoutId: string | null;
    } | null,
  };
  const stateRef = {
    current: {
      user: null as { id: number; logout_id?: string; faction_id: number; permissions: Record<string, boolean> } | null,
      season: { season_id: 1 },
      diplomacy: { wars: [], truces: [], ceasefire_proposals: [] },
    },
  };
  const nextUser = {
    id: 5,
    logout_id: 'sess-5',
    faction_id: 0,
    permissions: {},
  };
  const meSpy = vi
    .spyOn(api, 'getMe')
    .mockResolvedValue(nextUser as unknown as Awaited<ReturnType<typeof api.getMe>>);
  try {
    const { refreshUserOnly } = useMetadataSync({
      stateRef,
      setUser: vi.fn(),
      setDiplomacy: vi.fn(),
      notifSeqRef: { current: 0 },
      appliedDiplomacySeqRef: { current: 0 },
      wsGenRef,
      wsAuthIdentityRef,
      netWorkerRef: { current: { postMessage } },
      buildWsUrl: () => 'ws://localhost/ws',
      resetWsDisconnectState: vi.fn(),
      resetPrivateStateOnAuthLossRef: {},
      forceRefreshMetadataRef: {},
      resetCessionStateRef: { current: vi.fn() },
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      seasonInitializedRef: { current: false },
      userInitializedRef: { current: true },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      browserNotifEnabledRef: { current: false },
      webPushSyncedUserIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      notifServerSyncedKeyRef: { current: '' },
      hydrateNotificationsIfReady: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    const reconnectCalls = () =>
      postMessage.mock.calls.filter(([m]) => (m as { type?: string } | undefined)?.type === 'reconnect');

    // 1. ゲスト WS の状態で /me がログイン済みを返す -> WS を張り直す
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(1);
    expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ type: 'reconnect', wsGen: 2 }));
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 2, userId: 5, logoutId: 'sess-5' });

    // 2. 既に同一ユーザー・セッションで接続済みなら、再度 /me が返っても重複再接続しない
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(1);

    // 3. 通常ログイン (handleAuthSuccess) で張り直した直後の /me でも重複再接続しない
    const { handleAuthSuccess } = useGameSessionActions({
      pendingLogoutIdRef: { current: null },
      setLogoutUnconfirmed: vi.fn(),
      stateRef,
      sentActionQueueRef: { current: [] },
      pendingUserEventsRef: { current: [] },
      netWorkerRef: { current: { postMessage } },
      wsGenRef,
      wsAuthIdentityRef,
      buildWsUrl: () => 'ws://localhost/ws',
      authGenRef: { current: 0 },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      clearPrivateDiplomacy: vi.fn(),
      cancelPendingMetadataRefresh: vi.fn(),
      clearUserInitRetry: vi.fn(),
      resetAutoPaintEditSession: vi.fn(),
      userInitializedRef: { current: true },
      setUser: vi.fn(),
      clearToasts: vi.fn(),
      resetNotifOnAuthSuccess: vi.fn(),
      setPendingWar: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      resetCessionStateRef: { current: vi.fn() },
      setSelectedCell: vi.fn(),
      selectedInfoRef: { current: null },
      clearHoverState: vi.fn(),
      notifyInspectListeners: vi.fn(),
      setPinnedFactionId: vi.fn(),
      rejectAllBatchWaitersRef: { current: vi.fn() },
      exitMultiSelectModeRef: { current: vi.fn() },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      resetWsDisconnectState: vi.fn(),
      refreshMetadata: vi.fn(),
      fetchServerNotificationsRef: { current: vi.fn() },
    } as unknown as UseGameSessionActionsParams);

    const user6 = { id: 6, logout_id: 'sess-6', faction_id: 0, permissions: {} };
    meSpy.mockResolvedValue(user6 as unknown as Awaited<ReturnType<typeof api.getMe>>);
    handleAuthSuccess(user6 as unknown as Parameters<typeof handleAuthSuccess>[0]);
    expect(reconnectCalls()).toHaveLength(2);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 3, userId: 6, logoutId: 'sess-6' });

    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(2);
  } finally {
    meSpy.mockRestore();
  }
});

it('旧サーバーの unverifiedLegacy 応答では再接続ループせず、本当のセッション不一致も有限回数で停止して再読込案内を出す', async () => {
  const postMessage = vi.fn();
  const addToast = vi.fn();
  const wsGenRef = { current: 1 };
  const wsAuthIdentityRef = {
    current: { wsGen: 1, userId: null, logoutId: null, unverifiedLegacy: true } as {
      wsGen: number;
      userId: number | null;
      logoutId: string | null;
      unverifiedLegacy?: boolean;
    } | null,
  };
  const stateRef = {
    current: {
      user: { id: 5, logout_id: 'sess-5', faction_id: 0, permissions: {} },
      season: { season_id: 1 },
      diplomacy: { wars: [], truces: [], ceasefire_proposals: [] },
    },
  };
  const meSpy = vi
    .spyOn(api, 'getMe')
    .mockResolvedValue({
      id: 5,
      logout_id: 'sess-5',
      faction_id: 0,
      permissions: {},
    } as unknown as Awaited<ReturnType<typeof api.getMe>>);
  try {
    const { refreshUserOnly } = useMetadataSync({
      stateRef,
      setUser: vi.fn(),
      setDiplomacy: vi.fn(),
      notifSeqRef: { current: 0 },
      appliedDiplomacySeqRef: { current: 0 },
      wsGenRef,
      wsAuthIdentityRef,
      netWorkerRef: { current: { postMessage } },
      buildWsUrl: () => 'ws://localhost/ws',
      resetWsDisconnectState: vi.fn(),
      resetPrivateStateOnAuthLossRef: {},
      forceRefreshMetadataRef: {},
      resetCessionStateRef: { current: vi.fn() },
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      seasonInitializedRef: { current: false },
      userInitializedRef: { current: true },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      browserNotifEnabledRef: { current: false },
      webPushSyncedUserIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      notifServerSyncedKeyRef: { current: '' },
      hydrateNotificationsIfReady: vi.fn(),
      addToast,
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    const reconnectCalls = () =>
      postMessage.mock.calls.filter(([m]) => (m as { type?: string } | undefined)?.type === 'reconnect');

    // 1. conn_id のみの旧応答 (unverifiedLegacy: true) + ログイン済み /me -> 再接続ループを起こさない
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(0);

    // 2. 本当のセッション不一致 (WS は別セッション) -> 最大2回まで再接続し、3回目は停止して再読込案内を出す
    wsAuthIdentityRef.current = { wsGen: 1, userId: 5, logoutId: 'sess-old' };
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(1);
    expect(wsGenRef.current).toBe(2);

    wsAuthIdentityRef.current = { wsGen: 2, userId: 5, logoutId: 'sess-old' };
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(2);
    expect(wsGenRef.current).toBe(3);

    wsAuthIdentityRef.current = { wsGen: 3, userId: 5, logoutId: 'sess-old' };
    await refreshUserOnly();
    expect(reconnectCalls()).toHaveLength(2);
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('再読み込み'),
      'error'
    );
  } finally {
    meSpy.mockRestore();
  }
});

it.each(['反映前', '反映後', '取得失敗後', '盤面待ち'])('外交応答待ちに勢力一覧の%sに改名が届くと補完が必要な場合だけ1回再取得する', async timing => {
  let resolveDiplomacy!: (v: unknown) => void;
  const diplomacyPromise = new Promise((r) => { resolveDiplomacy = r; });
  const failed = timing === '取得失敗後';
  const waiting = timing === '盤面待ち';
  const setFactions = vi.fn();
  const scheduleListFactions = vi.fn();
  const stateRef = {
    current: {
      factions: failed ? [] : [{ id: 1, name: '旧名' }],
      user: null,
      season: { season_id: 1, map_generation: 4, phase: 'active', tick_number: 1, next_tick_unix: 0 },
      diplomacy: { wars: [], truces: [], ceasefire_proposals: [] },
    },
  };

  const seasonSpy = vi.spyOn(api, 'getSeasonStatus').mockResolvedValue({
    ...stateRef.current.season,
  } as Awaited<ReturnType<typeof api.getSeasonStatus>>);
  const factionsSpy = vi.spyOn(api, 'listFactions').mockResolvedValue([
    { id: 1, name: '旧名', color_id: 1, season_id: 1, map_generation: 4 },
    { id: 2, name: '新設勢力', color_id: 2, season_id: 1, map_generation: 4 },
  ] as unknown as Awaited<ReturnType<typeof api.listFactions>>);
  const latest = [{ id: 1, name: '新名', color_id: 1, season_id: 1, map_generation: 4 }];
  if (failed) factionsSpy.mockRejectedValueOnce(new ApiError(503, 'busy')).mockResolvedValueOnce(latest as never);
  const diplomacySpy = vi
    .spyOn(api, 'getDiplomacy')
    .mockReturnValue(diplomacyPromise as ReturnType<typeof api.getDiplomacy>);
  const meSpy = vi.spyOn(api, 'getMe').mockRejectedValue(new ApiError(401, 'guest'));

  try {
    const sync = useMetadataSync({
      stateRef,
      setUser: vi.fn(),
      setSeason: vi.fn(),
      setFactions,
      setDiplomacy: vi.fn(),
      setOnlineUserCount: vi.fn(),
      notifSeqRef: { current: 0 },
      appliedDiplomacySeqRef: { current: 0 },
      wsGenRef: { current: 1 },
      netWorkerRef: { current: null },
      buildWsUrl: () => 'ws://localhost/ws',
      resetWsDisconnectState: vi.fn(),
      resetPrivateStateOnAuthLossRef: {},
      forceRefreshMetadataRef: {},
      resetCessionStateRef: { current: vi.fn() },
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      seasonInitializedRef: { current: false },
      userInitializedRef: { current: true },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      browserNotifEnabledRef: { current: false },
      webPushSyncedUserIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      notifServerSyncedKeyRef: { current: '' },
      hydrateNotificationsIfReady: vi.fn(),
      onlineCountFromWsRef: { current: false },
      knownSeasonIdRef: { current: 1 },
      knownEndgameBoostRef: { current: null },
      knownEndgameSeasonIdRef: { current: null },
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      unmountedRef: { current: false },
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    if (failed) {
      vi.useFakeTimers();
      vi.stubGlobal('window', globalThis);
      scheduleListFactions.mockImplementation(sync.scheduleListFactions);
    }
    sync.noteFactionBoard(waiting ? '1:3' : '1:4');
    const refreshPromise = sync.refreshMetadata(false);
    const pending = timing === '反映前';
    if (!pending) {
      await Promise.resolve();
      await Promise.resolve();
      if (waiting) expect(setFactions).not.toHaveBeenCalled();
      else if (failed) expect(sync.listFactionsFailedRef.current).toBe(true);
      else expect(setFactions).toHaveBeenCalledWith(expect.arrayContaining([
        expect.objectContaining({ id: 2, name: '新設勢力' }),
      ]));
    }
    expect(sync.inFlightListFactionsCountRef.current).toBe(pending ? 1 : 0);

    // 一覧の反映前だけ改名で旧応答が無効になり、新設勢力を補う再取得が必要になる。
    handleFactionMemberServerEvent(
      { type: 'faction_updated', faction_id: 1, name: '新名', renamed_by_leader: true },
      {
        stateRef: stateRef as never,
        listFactionsGenRef: sync.listFactionsGenRef,
        pendingFactionsRef: sync.pendingFactionsRef,
        listFactionsFailedRef: sync.listFactionsFailedRef,
        inFlightListFactionsCountRef: sync.inFlightListFactionsCountRef,
        setFactions,
        setFactionRefreshSeq: vi.fn(),
        scheduleUserRefresh: vi.fn(),
        scheduleListFactions,
        pushNotification: vi.fn(),
      } as never
    );
    expect(scheduleListFactions).toHaveBeenCalledTimes(pending || failed || waiting ? 1 : 0);

    // 外交応答が完了しても改名前の一覧で上書きしない。
    const callsAfterRename = setFactions.mock.calls.length;
    if (waiting) sync.noteFactionBoard('1:4');
    resolveDiplomacy({ wars: [], truces: [], ceasefire_proposals: [] });
    await refreshPromise;
    expect(setFactions).toHaveBeenCalledTimes(callsAfterRename);
    expect(sync.inFlightListFactionsCountRef.current).toBe(0);

    if (failed) {
      expect(factionsSpy).toHaveBeenCalledTimes(1);
      // 予約した補完取得だけを実行し、通信の完了まで進める。
      await vi.runOnlyPendingTimersAsync();
      stateRef.current.factions = latest;
      expect(setFactions).toHaveBeenLastCalledWith(latest);
      expect(factionsSpy).toHaveBeenCalledTimes(2);
      expect(sync.listFactionsFailedRef.current).toBe(false);
    }
    // 反映・破棄完了後の純粋改名では不要な再取得を発火しない
    handleFactionMemberServerEvent(
      { type: 'faction_updated', faction_id: 1, name: 'さらに新名', renamed_by_leader: true },
      {
        stateRef: stateRef as never,
        listFactionsGenRef: sync.listFactionsGenRef,
        pendingFactionsRef: sync.pendingFactionsRef,
        listFactionsFailedRef: sync.listFactionsFailedRef,
        inFlightListFactionsCountRef: sync.inFlightListFactionsCountRef,
        setFactions,
        setFactionRefreshSeq: vi.fn(),
        scheduleUserRefresh: vi.fn(),
        scheduleListFactions,
        pushNotification: vi.fn(),
      } as never
    );
    expect(scheduleListFactions).toHaveBeenCalledTimes(pending || failed || waiting ? 1 : 0);
  } finally {
    if (failed) {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
    seasonSpy.mockRestore();
    factionsSpy.mockRestore();
    diplomacySpy.mockRestore();
    meSpy.mockRestore();
  }
});

it.each(['先着','後着','独立','分離独立','途中参戦','途中加盟'])('WS開戦・参戦・加盟と旧GET（%s）後の再取得失敗でも解除対象だけが0のまま残る', async order => {
  vi.useFakeTimers();
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
  };
  const staleList = [
    { id: 1, name: '旧保護国', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 5, core_count: 1, member_count: 1, protection_remaining_ticks: 0 },
    { id: 2, name: '旧宗主国', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1, protection_remaining_ticks: 5 },
    { id: 3, name: '自動参戦同盟国', color_id: 3, leader_user_id: 3, leader_name: 'u3', initial_core_used: 0, territory_count: 4, core_count: 1, member_count: 1, protection_remaining_ticks: 4 },
    { id: 4, name: '停戦待機同盟国', color_id: 4, leader_user_id: 4, leader_name: 'u4', initial_core_used: 0, territory_count: 4, core_count: 1, member_count: 1, protection_remaining_ticks: 7 },
  ];
  let resolveStale!: (v: typeof staleList) => void;
  const stalePromise = new Promise<typeof staleList>((resolve) => { resolveStale = resolve; });
  let renderedFactions = staleList;
  const stateRef = {
    current: {
      user: { id: 99, faction_id: 99 },
      season: { season_id: 1, phase: 'active', tick_number: 1, next_tick_unix: 0 },
      factions: staleList,
      diplomacy: { wars: [], truces: [], ceasefire_proposals: [] },
    },
  };
  const setFactions = vi.fn((next: unknown) => {
    renderedFactions =
      typeof next === 'function' ? next(renderedFactions) : (next as typeof staleList);
  });
  const factionsSpy = vi
    .spyOn(api, 'listFactions')
    .mockReturnValueOnce(stalePromise as ReturnType<typeof api.listFactions>)
    .mockRejectedValueOnce(new ApiError(503, 'busy'));
  const seasonSpy = vi.spyOn(api, 'getSeasonStatus').mockResolvedValue(stateRef.current.season as never);
  const diplomacySpy = vi.spyOn(api, 'getDiplomacy').mockResolvedValue(stateRef.current.diplomacy as never);
  const meSpy = vi.spyOn(api, 'getMe').mockResolvedValue({ ...stateRef.current.user, permissions: {} } as never);

  try {
    const sync = useMetadataSync({
      reconcileJoinRequestNotifications: vi.fn(),
      stateRef,
      setUser: vi.fn(),
      setSeason: vi.fn(),
      setFactions,
      setDiplomacy: vi.fn(),
      setOnlineUserCount: vi.fn(),
      notifSeqRef: { current: 0 },
      appliedDiplomacySeqRef: { current: 0 },
      wsGenRef: { current: 1 },
      netWorkerRef: { current: null },
      buildWsUrl: () => 'ws://localhost/ws',
      resetWsDisconnectState: vi.fn(),
      resetPrivateStateOnAuthLossRef: {},
      forceRefreshMetadataRef: {},
      resetCessionStateRef: { current: vi.fn() },
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      seasonInitializedRef: { current: true },
      userInitializedRef: { current: true },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      browserNotifEnabledRef: { current: false },
      webPushSyncedUserIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      notifServerSyncedKeyRef: { current: '' },
      hydrateNotificationsIfReady: vi.fn(),
      onlineCountFromWsRef: { current: false },
      knownSeasonIdRef: { current: 1 },
      knownEndgameBoostRef: { current: null },
      knownEndgameSeasonIdRef: { current: null },
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      unmountedRef: { current: false },
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    // 1. 実際の勢力一覧GETを開始（待機ゲートで保留）
    const staleRequest = sync.refreshFactionsNow();
    expect(factionsSpy).toHaveBeenCalledTimes(1);

    if (order === '先着') {
      resolveStale(staleList);
      await vi.runAllTimersAsync();
    }
    // 2. 第三者が途中参戦・途中加盟を受信した場合は対象国3だけ解除する。
    if (order === '途中参戦') {
      const generation = sync.listFactionsGenRef.current;
      for (const ids of [undefined, []]) {
        handleDiplomacyServerEvent(
          { type: 'campaign_changed', protection_broken_faction_ids: ids },
          { listFactionsGenRef: sync.listFactionsGenRef, scheduleJitteredMetadataRefresh: vi.fn(), setFactions } as never
        );
      }
      expect(sync.listFactionsGenRef.current).toBe(generation);
      expect(setFactions).not.toHaveBeenCalled();
    }
    handleDiplomacyServerEvent(
      order === '途中参戦' ? { type: 'campaign_changed', protection_broken_faction_ids: [3] } :
      order === '途中加盟' ? { type: 'alliance_changed', protection_broken_faction_ids: [3] } : {
        type: 'war_declared',
        attacker_faction_id: 1,
        defender_faction_id: 2,
        attacker_name: '旧保護国',
        defender_name: '旧宗主国',
        attacker_protection_broken: false,
        protection_broken_faction_ids: [2, 3],
        from_independence: order === '独立',
        from_secession: order === '分離独立',
        actor_user_id: 1,
      },
      {
        stateRef: stateRef as never,
        diplomacyGenRef: { current: 0 },
        listFactionsGenRef: sync.listFactionsGenRef,
        setDiplomacy: vi.fn(),
        setFactions,
        setFactionRefreshSeq: vi.fn(),
        scheduleJitteredMetadataRefresh: sync.scheduleJitteredMetadataRefresh,
        scheduleListFactions: sync.scheduleListFactions,
        scheduleJitteredDiplomacyRefresh: vi.fn(),
        scheduleDiplomacyRefreshNow: vi.fn(),
        pushNotification: vi.fn(),
        setPendingWar: vi.fn(),
      } as never
    );

    // 3. 保留していた旧GETを解決
    resolveStale(staleList);
    await staleRequest;
    expect(stateRef.current.factions.find(f => f.id === 3)?.protection_remaining_ticks).toBe(0);
    expect(renderedFactions.find(f => f.id === 3)?.protection_remaining_ticks).toBe(0);

    // 4. 再取得タイマーを発火させ、2回目のGETを失敗させる
    await vi.advanceTimersToNextTimerAsync();
    expect(factionsSpy).toHaveBeenCalledTimes(2);

    const refById = new Map(stateRef.current.factions.map((f) => [f.id, f.protection_remaining_ticks]));
    const viewById = new Map(renderedFactions.map((f) => [f.id, f.protection_remaining_ticks]));
    for (const byId of [refById, viewById]) {
      expect(byId.get(1)).toBe(0);
      expect(byId.get(2)).toBe(order === '途中参戦' || order === '途中加盟' ? 5 : 0);
      expect(byId.get(3)).toBe(0);
      expect(byId.get(4)).toBe(7);
      const buf = createLandBoard(8);
      setCell(buf, 8, 2, 2, { factionId: 99, isCore: true, layers: 1 });
      setCell(buf, 8, 3, 2, { factionId: 3, layers: 1 });
      setCell(buf, 8, 2, 3, { factionId: 4, layers: 1 });
      const plan = planMultiSelectExecution(buf, 8, [{ x: 3, y: 2 }, { x: 2, y: 3 }],
        baseParams({ myFactionId: 99, protectedFactionTicks: byId }), () => 1);
      expect(plan.executable.map(e => e.targetFactionId)).toEqual([3]);
    }
  } finally {
    factionsSpy.mockRestore();
    seasonSpy.mockRestore();
    diplomacySpy.mockRestore();
    meSpy.mockRestore();
    if (prevWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = prevWindow;
    }
    vi.useRealTimers();
  }
});

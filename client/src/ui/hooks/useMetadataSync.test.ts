import { handleFactionMemberServerEvent } from './serverEvent/factionMemberEvents';
import { api, ApiError } from '../../shared/api';
import {
  reconcileCeasefireItems,
  reconcileCessionItems,
} from '../../shared/notifications';
import type { DiplomacyState, NotificationItem } from '../../shared/protocol';
import { describe, expect, it, vi } from 'vitest';
import {
  useMetadataSync,
  mergeSeasonAfterSync,
  PendingUserEventItem,
  ReplayContext,
  replayPendingUserEvents,
} from './useMetadataSync';

it('tickSync 後も設定を更新し、新しい WS 設定と別シーズンを保護する', () => {
  const start = { season_id: 1, tick_number: 3, ap_config: { max_ap: 80 } } as Parameters<typeof mergeSeasonAfterSync>[0];
  const current = { ...start, tick_number: 4, game_title: '更新済み' };
  const response = { ...start, ap_config: { ...start.ap_config!, max_ap: 100 }, game_title: '旧' };
  const merged = mergeSeasonAfterSync(start, current, response);
  expect(merged.tick_number).toBe(4);
  expect(merged.ap_config?.max_ap).toBe(100);
  expect(merged.game_title).toBe('更新済み');
  expect(mergeSeasonAfterSync(start, current, { ...response, season_id: 2 })).toBe(current);
  const switched = { ...current, season_id: 2, map_generation: undefined };
  const newSeason = { ...response, season_id: 2, map_generation: 4 };
  expect(mergeSeasonAfterSync({ ...start, map_generation: 3 }, switched, newSeason).map_generation).toBe(4);
});

describe('replayPendingUserEvents', () => {
  it('現世代 wsGen のみ順番に再生し、古い wsGen イベントをスキップして終了時にコンテキストを清掃する', () => {
    const clearUserInitRetry = vi.fn();
    const userInitializedRef = { current: false };
    const pendingUserEventsRef = {
      current: [
        { event: { type: 'stale' }, wsGen: 1, queuedAtMs: 100 },
        { event: { type: 'fresh_a' }, wsGen: 2, queuedAtMs: 200 },
        { event: { type: 'no_gen' }, queuedAtMs: 300 },
      ] as PendingUserEventItem[],
    };
    const replayContextRef = { current: null as ReplayContext | null };
    const replayItemQueuedAtRef = { current: 0 };
    const preReloadFactionIdRef = { current: 7 };
    const unmountedRef = { current: false };
    const wsGenRef = { current: 2 };

    const seen: Array<{ type: string; queuedAt: number; preReloadFactionId: number | undefined }> =
      [];
    replayPendingUserEvents({
      clearUserInitRetry,
      userInitializedRef,
      pendingUserEventsRef,
      replayContextRef,
      replayItemQueuedAtRef,
      preReloadFactionIdRef,
      unmountedRef,
      wsGenRef,
      ctx: { seqOverride: 10, userFetchStartMs: 150, diplomacyFetchStartMs: 160 },
      processServerEvent: (ev) => {
        seen.push({
          type: ev.type,
          queuedAt: replayItemQueuedAtRef.current,
          preReloadFactionId: replayContextRef.current?.preReloadFactionId,
        });
      },
    });

    expect(clearUserInitRetry).toHaveBeenCalledTimes(1);
    expect(userInitializedRef.current).toBe(true);
    expect(pendingUserEventsRef.current).toEqual([]);
    expect(seen).toEqual([
      { type: 'fresh_a', queuedAt: 200, preReloadFactionId: 7 },
      { type: 'no_gen', queuedAt: 300, preReloadFactionId: 7 },
    ]);
    expect(replayContextRef.current).toBeNull();
    expect(replayItemQueuedAtRef.current).toBe(0);
    expect(preReloadFactionIdRef.current).toBe(0);
  });

  it('再生途中で unmount または例外が起きてもコンテキストと preReloadFactionId を確実にリセットする', () => {
    const replayContextRef = { current: null as ReplayContext | null };
    const replayItemQueuedAtRef = { current: 0 };
    const preReloadFactionIdRef = { current: 5 };
    const unmountedRef = { current: false };

    expect(() =>
      replayPendingUserEvents({
        clearUserInitRetry: () => {},
        userInitializedRef: { current: false },
        pendingUserEventsRef: {
          current: [
            { event: { type: 'boom' }, wsGen: 3, queuedAtMs: 500 },
            { event: { type: 'after' }, wsGen: 3, queuedAtMs: 600 },
          ],
        },
        replayContextRef,
        replayItemQueuedAtRef,
        preReloadFactionIdRef,
        unmountedRef,
        wsGenRef: { current: 3 },
        ctx: { seqOverride: 1, userFetchStartMs: 10, diplomacyFetchStartMs: 20 },
        processServerEvent: () => {
          throw new Error('handler error');
        },
      })
    ).toThrow('handler error');

    expect(replayContextRef.current).toBeNull();
    expect(replayItemQueuedAtRef.current).toBe(0);
    expect(preReloadFactionIdRef.current).toBe(0);
  });
});

vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useEffect: () => {},
  useRef: (current: unknown) => ({ current }),
  useState: (value: unknown) => [value, vi.fn()],
}));

it.each([1, 2, 99])('独立戦争前のGETと再取得503でも保護関係を戻さない（視点%i）', async faction_id => {
  const { createMockDeps } = await import('./processServerEvent.testHelpers');
  const { processServerEvent } = await import('./processServerEvent');
  const { isProtectorateNonAggression, resolveSupport } = await import('../../shared/diplomacy');
  const deps = createMockDeps();
  deps.stateRef.current.user = { ...deps.stateRef.current.user!, faction_id };
  const before = {
    ...deps.stateRef.current.diplomacy,
    protectorates: [1, 3].map(id => ({ id, suzerain_faction_id: 2, protectorate_faction_id: id, created_at: 't' })),
    truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 10, started_at: 't' }],
  };
  deps.stateRef.current.diplomacy = before;
  let deliver!: (d: DiplomacyState) => void;
  const request = vi.spyOn(api, 'getDiplomacy')
    .mockReturnValueOnce(new Promise(resolve => { deliver = resolve; }))
    .mockRejectedValueOnce(new ApiError(503, 'busy'));
  try {
    const sync = useMetadataSync({
      ...deps, resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      notifSeqRef: { current: 0 }, unmountedRef: { current: false },
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    deps.diplomacyGenRef = sync.diplomacyGenRef;
    const old = sync.refreshDiplomacyNow();
    processServerEvent({ type: 'war_declared', from_independence: true,
      attacker_faction_id: 1, defender_faction_id: 2 }, deps);
    deliver(before);
    await old;
    await sync.refreshDiplomacyNow();
    expect(request).toHaveBeenCalledTimes(2);
    const after = deps.stateRef.current.diplomacy;
    expect(after.protectorates).toEqual([before.protectorates[1]]);
    expect(after.truces).toEqual([]);
    expect(isProtectorateNonAggression(after, 1, 2)).toBe(false);
    expect(resolveSupport(after, 1)?.members ?? []).not.toContain(2);
  } finally {
    request.mockRestore();
  }
});

it('初期化後の /me 503 では本人情報を消さず再試行する', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  const getMe = vi.spyOn(api, 'getMe').mockRejectedValue(new ApiError(503, 'busy'));
  const setUser = vi.fn();
  const user = { id: 7 };
  const stateRef = { current: { user } };
  try {
    const sync = useMetadataSync({
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      stateRef, setUser, userInitializedRef: { current: true }, unmountedRef: { current: false },
      apVersionRef: { current: 0 }, autoPaintVersionRef: { current: 0 }, notifSeqRef: { current: 0 },
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    await sync.refreshUserOnly();
    await vi.advanceTimersByTimeAsync(3000);
    expect(getMe).toHaveBeenCalledTimes(2);
    expect(stateRef.current.user).toBe(user);
    expect(setUser).not.toHaveBeenCalled();
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it.each(['順位購読', '公開先行', '本人先行', '旧本人', 'refresh', '初回503', '建国', 'WS予約済', 'ws', 'gap', '新シーズン', '盤面変更', '空一覧', '旧応答'])('ゲストの /me 401 先着時に公開情報の世代と反映順を守る %s', async mode => {
  const onlineCountFromWsRef = { current: false };
  const onlineCountWsGenRef = { current: 2 };
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  let resolveSeason!: (v: Awaited<ReturnType<typeof api.getSeasonStatus>>) => void;
  let resolveFactions!: (v: Awaited<ReturnType<typeof api.listFactions>>) => void;
  let resolveDiplomacy!: (v: Awaited<ReturnType<typeof api.getDiplomacy>>) => void;
  const display = vi.spyOn(api, 'listFactionDisplay').mockResolvedValue({
    generation: '9:4', rows: [{ id: 1, name: '表示名', color_id: 2 }],
  });
  if (mode === '初回503') display.mockRejectedValueOnce(new ApiError(503, 'busy'));
  vi.spyOn(api, 'getSeasonStatus').mockImplementation(
    () => new Promise((resolve) => { resolveSeason = resolve; })
  );
  vi.spyOn(api, 'listFactions').mockImplementation(
    () => new Promise((resolve) => { resolveFactions = resolve; })
  );
  if (mode === '初回503' || mode === 'WS予約済') vi.mocked(api.listFactions).mockRejectedValueOnce(new ApiError(503, 'busy'));
  vi.spyOn(api, 'getDiplomacy').mockImplementation(
    () => new Promise((resolve) => { resolveDiplomacy = resolve; })
  );
  vi.spyOn(api, 'getMe').mockRejectedValue(new ApiError(401, 'unauthorized'));

  const setUser = vi.fn();
  const setSeason = vi.fn();
  const setFactions = vi.fn();
  const setDiplomacy = vi.fn();
  const setOnlineUserCount = vi.fn();
  const netWorkerPost = vi.fn();
  const stateRef = {
    current: {
      user: null,
      season: { season_id: 0, phase: 'preparation', tick_number: 0 },
      factions: [],
      diplomacy: {
        wars: [],
        alliances: [],
        campaigns: [],
        truces: [],
        ceasefire_offers: [],
        alliance_actions: [],
        cession_offers: [],
      },
    },
  };
  try {
    const sync = useMetadataSync({
      resetPrivateStateOnAuthLossRef: {},
      forceRefreshMetadataRef: {},
      stateRef,
      modal: null,
      diplomacyWarsCount: 0,
      canViewFactionDiplomacy: false,
      canPollFactionWar: false,
      unmountedRef: { current: false },
      seasonInitializedRef: { current: false },
      appliedDiplomacySeqRef: { current: 0 },
      userInitializedRef: { current: false },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      discountDebtVersionRef: { current: 0 },
      hasWsConnectedOnceRef: { current: false },
      authGenRef: { current: 0 },
      wsGenRef: { current: 1 },
      onlineCountFromWsRef, onlineCountWsGenRef,
      preReloadFactionIdRef: { current: 0 },
      processServerEventRef: { current: vi.fn() },
      pendingUserEventsRef: { current: [] },
      sentActionQueueRef: { current: [] },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      netWorkerRef: { current: { postMessage: netWorkerPost } },
      resetCessionStateRef: { current: vi.fn() },
      rejectAllBatchWaitersRef: { current: vi.fn() },
      exitMultiSelectModeRef: { current: vi.fn() },
      notifSeqRef: { current: 0 },
      notifServerSyncedKeyRef: { current: '' },
      webPushSyncedUserIdRef: { current: null },
      browserNotifEnabledRef: { current: false },
      knownEndgameBoostRef: { current: false },
      knownEndgameSeasonIdRef: { current: null },
      knownSeasonIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      hydrateNotificationsIfReady: vi.fn(),
      reconcileJoinRequestNotifications: vi.fn(),
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      resetNotifOnAuthLossStart: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      resetNotifOnLoggedOut: vi.fn(),
      resetWsDisconnectState: vi.fn(),
      clearToasts: vi.fn(),
      buildWsUrl: () => 'ws://localhost/ws',
      setUser,
      setSeason,
      setFactions,
      setDiplomacy,
      setPendingWar: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPinnedFactionId: vi.fn(),
      setOnlineUserCount,
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    if (mode === '順位購読') {
      const tab = { current: true };
      for (let i = 0; i < 12; i++) {
        sync.scheduleListFactions(false, tab);
        tab.current = false;
        await vi.advanceTimersByTimeAsync(5000);
        tab.current = true;
      }
      expect(api.listFactions).not.toHaveBeenCalled();
      sync.scheduleListFactions(true, tab);
      await vi.advanceTimersByTimeAsync(150);
      expect(api.listFactions).toHaveBeenCalledTimes(1);
      sync.scheduleListFactions(false, tab);
      sync.scheduleListFactions();
      tab.current = false;
      await vi.advanceTimersByTimeAsync(2000);
      expect(api.listFactions).toHaveBeenCalledTimes(2);
      // 従来の無条件予約と同じ5秒間隔の12回で比較する。
      vi.mocked(api.listFactions).mockClear();
      for (let i = 0; i < 12; i++) {
        sync.scheduleListFactions();
        await vi.advanceTimersByTimeAsync(5000);
      }
      expect(api.listFactions).toHaveBeenCalledTimes(12);
      return;
    }
    const reconnect = ['新シーズン', '盤面変更', '空一覧', '旧応答'].includes(mode);
    const oldId = mode === '盤面変更' ? 9 : 8;
    const oldRows = [{ id: 1, name: '旧勢力', territory_count: 10 }];
    let displayed = oldRows;
    if (reconnect) {
      // リセット通知を受けず、旧最終結果と旧盤面を表示したまま再接続する。
      Object.assign(stateRef.current, {
        season: { season_id: oldId, map_generation: 3, phase: 'frozen', tick_number: 99 },
        factions: oldRows,
      });
      sync.noteFactionBoard(`${oldId}:3`);
      setFactions.mockImplementation(rows => { displayed = rows; });
    }

    // 1. 公開情報取得を開始（応答はまだ返らない）
    let rejectMe!: (e: Error) => void;
    if (mode === '公開先行') {
      vi.mocked(api.getMe).mockImplementationOnce(() => new Promise((_, reject) => { rejectMe = reject; }));
    }
    if (mode === '本人先行' || mode === '旧本人') {
      vi.mocked(api.getMe).mockResolvedValueOnce({ id: 6, faction_id: 2, permissions: {}, ap: 10,
        username: 'user', batch_discount_debt_season_id: 9,
        batch_discount_debt_map_generation: mode === '本人先行' ? 4 : 3 } as never);
    }
    const metaPromise = sync.refreshMetadata(true);
    if (['公開先行','本人先行','旧本人'].includes(mode)) {
      sync.noteFactionBoard('9:4');
      resolveSeason({ season_id: 9, map_generation: 4, phase: 'active', tick_number: 1 } as never);
      await vi.advanceTimersByTimeAsync(0);
      expect(setUser).toHaveBeenCalledTimes(mode === '本人先行' ? 1 : 0);
      resolveDiplomacy({ ...stateRef.current.diplomacy, season_id: 9, map_generation: 4,
        points_generation: '7', point_proposals: [{ id: 3 }], ceasefire_schedules: [{ id: 4 }],
        ceasefire_proposals: [{ id: 5, terms: [{ amount: 10 }], terms_version: 'v' }],
        protectorates: [], viewer_user_id: 7, viewer_faction_id: 2, alliance_invites: [{ id: 1 }] } as never);
      await vi.advanceTimersByTimeAsync(0);
      expect(setDiplomacy).toHaveBeenCalledWith(expect.objectContaining({
        alliance_invites: [], points_generation: null, point_proposals: [], ceasefire_schedules: [],
        ceasefire_proposals: [{ id: 5 }],
      }));
      for (const mode of [4,6,4,6]) sync.ensureMapMetadata(mode);
      for (const request of [api.getSeasonStatus, api.getMe, api.listFactions, api.getDiplomacy, display]) {
        expect(request).toHaveBeenCalledOnce();
      }
      expect(setFactions).not.toHaveBeenCalled();
      if (mode === '公開先行') {
        rejectMe(new ApiError(401, 'unauthorized'));
        await vi.advanceTimersByTimeAsync(0);
        expect(setUser).toHaveBeenCalledWith(null);
      }
      resolveFactions([] as never);
      await metaPromise;
      return;
    }

    if (mode === '建国' || mode === 'WS予約済') {
      const old = resolveFactions ?? (() => {});
      sync.noteFactionBoard('9:4');
      resolveSeason({ season_id: 9, map_generation: 4, phase: 'active', tick_number: 1 } as never);
      resolveDiplomacy(stateRef.current.diplomacy as never);
      const rows = [{ id: 1, season_id: 9, map_generation: 4, name: '新国', points: 42 }];
      if (mode === '建国') {
        handleFactionMemberServerEvent({ type: 'faction_created', faction_id: 1, name: '新国',
          color_id: 2, leader_user_id: 4 }, { ...sync, stateRef, addToast: vi.fn(),
          setFactionRefreshSeq: vi.fn() } as never);
      } else {
        sync.scheduleListFactions();
      }
      vi.mocked(api.listFactions).mockRejectedValueOnce(new ApiError(503, 'busy'))
        .mockResolvedValueOnce(rows as never);
      await vi.advanceTimersByTimeAsync(3000);
      expect(setFactions).toHaveBeenCalledWith(rows);
      old([] as never);
      await metaPromise;
      await vi.advanceTimersByTimeAsync(15000);
      expect(api.listFactions).toHaveBeenCalledTimes(3);
      expect(setFactions).toHaveBeenCalledTimes(1);
      return;
    }

    if (mode === '初回503') {
      sync.noteFactionBoard('9:4');
      resolveSeason({ season_id: 9, map_generation: 4, phase: 'active', tick_number: 1 } as never);
      resolveDiplomacy(stateRef.current.diplomacy as never);
      await metaPromise;
      await vi.advanceTimersByTimeAsync(250);
      expect(display).toHaveBeenCalledTimes(2);
      expect(api.listFactions).toHaveBeenCalledTimes(1);
      expect(setFactions).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(500);
      expect(api.listFactions).toHaveBeenCalledTimes(2);
      resolveFactions([{ id: 1, season_id: 9, map_generation: 4, name: '表示名' }] as never);
      await Promise.resolve();
      expect(setFactions).toHaveBeenCalledTimes(1);
      expect(api.getSeasonStatus).toHaveBeenCalledTimes(1);
      return;
    }

    if (reconnect) {
      const rows = Object.assign(mode === '空一覧' ? [] : [
        { id: 2, name: '新首位', territory_count: 80, season_id: 9, map_generation: 4 },
        { id: 1, name: '新勢力', territory_count: 20, season_id: 9, map_generation: 4 },
      ], { boardGeneration: '9:4' });
      const oldResponse = resolveFactions;
      if (mode === '旧応答') {
        vi.mocked(api.listFactions).mockResolvedValueOnce(rows as never);
        await sync.refreshFactionsNow();
      } else {
        resolveFactions(rows as never);
        await Promise.resolve();
      }
      expect(displayed).toBe(oldRows);
      expect(setFactions).not.toHaveBeenCalled();
      if (mode !== '盤面変更') sync.noteFactionBoard('9:4');
      expect(displayed).toBe(oldRows);
      const seasonApplied = new Promise<void>(resolve => setSeason.mockImplementationOnce(() => resolve()));
      resolveSeason({ season_id: 9, map_generation: 4, phase: 'active', tick_number: 1 } as never);
      await seasonApplied;
      if (mode === '盤面変更') {
        expect(displayed).toBe(oldRows);
        sync.noteFactionBoard('9:4');
      }
      expect(displayed).toBe(rows);
      expect(setDiplomacy).not.toHaveBeenCalled();
      if (mode === '旧応答') oldResponse(oldRows as never);
      resolveDiplomacy(stateRef.current.diplomacy as never);
      await metaPromise;
      expect(displayed).toBe(rows);
      expect(setFactions).toHaveBeenCalledTimes(1);
      return;
    }
    // 2. 初回 WS 接続で予約された /me が先着し 401 を返す
    sync.scheduleUserRefresh();
    await vi.advanceTimersByTimeAsync(150);
    await Promise.resolve();
    expect(netWorkerPost.mock.calls.filter(([m]) => m?.type === 'reconnect')).toHaveLength(0);

    if (mode !== 'refresh') onlineCountWsGenRef.current++;
    if (mode === 'ws') onlineCountFromWsRef.current = true;
    // 3. 遅れて返った公開情報（シーズン・勢力・公開外交）が破棄されずに反映される
    Object.assign(stateRef.current.season, { season_id: 9, map_generation: 4 });
    sync.noteFactionBoard('9:4');
    resolveFactions([
      { id: 1, name: 'テスト勢力', color_id: 2, core_count: 10, season_id: 9, map_generation: 4 },
    ] as unknown as Awaited<ReturnType<typeof api.listFactions>>);
    // マップの勢力名はシーズン・外交の応答を待たずに反映する。
    await Promise.resolve();
    expect(setFactions).toHaveBeenCalledTimes(1);
    resolveSeason({
      season_id: 9,
      phase: 'active',
      tick_number: 42,
      online_user_count: 2,
    } as Awaited<ReturnType<typeof api.getSeasonStatus>>);
    resolveDiplomacy({
      wars: [{ faction_a: 1, faction_b: 2, started_at: 100 }],
      alliances: [],
      campaigns: [],
      truces: [],
      ceasefire_offers: [],
      alliance_actions: [],
      cession_offers: [],
    } as unknown as Awaited<ReturnType<typeof api.getDiplomacy>>);
    await metaPromise;
    expect(setFactions).toHaveBeenCalledTimes(1);
    if (mode === 'refresh') expect(setOnlineUserCount).toHaveBeenCalledWith(2);
    else expect(setOnlineUserCount).not.toHaveBeenCalled();

    expect(setSeason).toHaveBeenCalled();
    expect(setFactions).toHaveBeenCalledWith(
      expect.arrayContaining([expect.objectContaining({ id: 1, name: 'テスト勢力' })])
    );
    expect(setDiplomacy).toHaveBeenCalledWith(
      expect.objectContaining({
        wars: [expect.objectContaining({ faction_a: 1, faction_b: 2 })],
      })
    );
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('WSの役職・方針変更後に古い /me 応答が返っても権限や方針が巻き戻らず、後続の再取得は維持される', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  let resolveStaleMe!: (v: Awaited<ReturnType<typeof api.getMe>>) => void;
  let resolveFreshMe!: (v: Awaited<ReturnType<typeof api.getMe>>) => void;
  const getMe = vi
    .spyOn(api, 'getMe')
    .mockImplementationOnce(() => new Promise((resolve) => { resolveStaleMe = resolve; }))
    .mockImplementationOnce(() => new Promise((resolve) => { resolveFreshMe = resolve; }));

  const oldUser = {
    id: 10,
    username: 'vice_user',
    ap: 50,
    max_ap: 100,
    faction_id: 2,
    faction_allow_auto_paint: true,
    faction_allow_member_declare_war: true,
    faction_allow_member_recolor: true,
    permissions: {
      is_leader: false,
      is_vice_leader: true,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    incoming_join_requests: [{ id: 1, faction_id: 2, user_id: 99, username: 'req', created_at: '2026-01-01' }],
    outgoing_join_request_faction_ids: [],
    faction_create_cooldown_ticks: 0,
    join_request_cooldowns: {},
  } as unknown as Awaited<ReturnType<typeof api.getMe>>;

  const wsDemotedUser = {
    ...oldUser,
    faction_allow_member_declare_war: false,
    permissions: {
      is_leader: false,
      is_vice_leader: false,
      can_declare_war: false,
      can_ceasefire: false,
      can_manage_members: false,
      can_recolor: true,
    },
    incoming_join_requests: [],
  };

  const stateRef = { current: { user: oldUser, diplomacy: { wars: [], truces: [], ceasefire_proposals: [] } } };
  const factionRoleVersionRef = { current: 0 };
  const setUser = vi.fn();

  try {
    const sync = useMetadataSync({
      resetPrivateStateOnAuthLossRef: { current: () => {} },
      forceRefreshMetadataRef: { current: async () => {} },
      stateRef,
      setUser,
      userInitializedRef: { current: true },
      unmountedRef: { current: false },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      factionRoleVersionRef,
      notifSeqRef: { current: 0 },
      reconcileJoinRequestNotificationsRef: { current: () => {} },
      syncWebPushSubscriptionRef: { current: async () => {} },
      webPushSyncedUserIdRef: { current: 10 },
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    // 1. 古い /me 取得を開始
    const stalePromise = sync.refreshUserOnly();

    // 2. 応答前に WS で副主解任＋方針変更を即反映し世代を進める + 再取得予約
    factionRoleVersionRef.current += 1;
    stateRef.current.user = wsDemotedUser;
    sync.scheduleUserRefresh();

    // 3. 予約の 80ms が発火する前に古い /me が返っても、解任済み権限と方針は巻き戻らない
    resolveStaleMe(oldUser);
    await stalePromise;
    expect(stateRef.current.user.permissions.is_vice_leader).toBe(false);
    expect(stateRef.current.user.permissions.can_manage_members).toBe(false);
    expect(stateRef.current.user.faction_allow_member_declare_war).toBe(false);
    expect(stateRef.current.user.incoming_join_requests).toEqual([]);

    // 4. 予約された再取得は維持され、80ms 後に新しい /me を取得して反映する
    await vi.advanceTimersByTimeAsync(100);
    expect(getMe).toHaveBeenCalledTimes(2);
    resolveFreshMe({ ...wsDemotedUser, ap: 60 });
    await vi.advanceTimersByTimeAsync(0);
    expect(stateRef.current.user.ap).toBe(60);
    expect(stateRef.current.user.permissions.is_vice_leader).toBe(false);

    // 通常のtickSyncと自動購入だけのhourly_tickが合流しても、外交GETを発行しない。
    const diplomacy = vi.spyOn(api, 'getDiplomacy');
    const gen = sync.diplomacyGenRef.current;
    getMe.mockResolvedValueOnce({ ...wsDemotedUser, ap: 80 });
    sync.scheduleJitteredMetadataRefresh(true);
    sync.scheduleJitteredMetadataRefresh(true);
    await vi.runOnlyPendingTimersAsync();
    expect(getMe).toHaveBeenCalledTimes(3);
    expect(stateRef.current.user.ap).toBe(80);
    expect(diplomacy).not.toHaveBeenCalled();
    expect(sync.diplomacyGenRef.current).toBe(gen);
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('syncUserAutoPaint は保存元の本人・セッション・所属と一致するときだけ画面と版番号に反映する', () => {
  const baseUser = {
    id: 10,
    username: 'alice',
    logout_id: 'sess-1',
    ap: 50,
    max_ap: 100,
    faction_id: 1,
    auto_paint_enabled: false,
    auto_paint_reserve_ap: 0,
    auto_paint_mode: 'all' as const,
    auto_paint_target_layers: 1,
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'default' as const,
    auto_paint_strategy_faction_id: 0,
    auto_paint_version: 3,
  };
  const stateRef = { current: { user: { ...baseUser } } };
  const autoPaintVersionRef = { current: 5 };
  const authGenRef = { current: 2 };
  const setUser = vi.fn();

  const sync = useMetadataSync({
    resetPrivateStateOnAuthLossRef: { current: () => {} },
    forceRefreshMetadataRef: { current: async () => {} },
    stateRef,
    setUser,
    userInitializedRef: { current: true },
    unmountedRef: { current: false },
    apVersionRef: { current: 0 },
    autoPaintVersionRef,
    authGenRef,
    notifSeqRef: { current: 0 },
  } as unknown as Parameters<typeof useMetadataSync>[0]);

  const payload = {
    auto_paint_enabled: true,
    auto_paint_reserve_ap: 75,
    auto_paint_mode: 'all',
    auto_paint_target_layers: 2,
    auto_paint_targets: { rects: [], cells: [] },
    auto_paint_strategy: 'default',
    auto_paint_strategy_faction_id: 0,
    auto_paint_version: 4,
  };

  // 本人不一致・セッション不一致・所属不一致・authGen不一致はすべて拒否し、版番号も進めない
  expect(sync.syncUserAutoPaint(payload, { userId: 99, logoutId: 'sess-1', factionId: 1, authGen: 2 })).toBeNull();
  expect(sync.syncUserAutoPaint(payload, { userId: 10, logoutId: 'sess-old', factionId: 1, authGen: 2 })).toBeNull();
  expect(sync.syncUserAutoPaint(payload, { userId: 10, logoutId: 'sess-1', factionId: 2, authGen: 2 })).toBeNull();
  expect(sync.syncUserAutoPaint(payload, { userId: 10, logoutId: 'sess-1', factionId: 1, authGen: 1 })).toBeNull();
  expect(autoPaintVersionRef.current).toBe(5);
  expect(stateRef.current.user.auto_paint_enabled).toBe(false);
  expect(setUser).not.toHaveBeenCalled();

  // 一致時は画面と版番号に反映される
  const applied = sync.syncUserAutoPaint(payload, { userId: 10, logoutId: 'sess-1', factionId: 1, authGen: 2 });
  expect(applied?.auto_paint_enabled).toBe(true);
  expect(applied?.auto_paint_reserve_ap).toBe(75);
  expect(autoPaintVersionRef.current).toBe(6);
  expect(stateRef.current.user.auto_paint_enabled).toBe(true);
  expect(setUser).toHaveBeenCalledTimes(1);
});

it('WS初期化が先着しても /api/season/status 失敗時は登録条件未取得のまま再試行を予約する', async () => {
  vi.useFakeTimers();
  const setTimeoutSpy = vi.spyOn(globalThis, 'setTimeout');
  vi.stubGlobal('window', {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  });

  const getSeasonStatus = vi
    .spyOn(api, 'getSeasonStatus')
    .mockRejectedValueOnce(new Error('network down'))
    .mockResolvedValueOnce({
      season_id: 1,
      phase: 'active',
      tick_number: 1,
      max_ticks: 100,
      next_tick_unix: 1000,
      online_count: 1,
      dev_mode: false,
      board_width: 100,
      board_height: 100,
      map_params: { width: 100, height: 100, land_ratio_pct: 40, continent_ratio_pct: 80, max_island_count: null, max_lake_count: null, seed: 1 },
      size_limits: [],
      invite_required: true,
    });
  vi.spyOn(api, 'listFactions').mockResolvedValue([]);
  vi.spyOn(api, 'getDiplomacy').mockResolvedValue({
    wars: [],
    alliances: [],
    truces: [],
    ceasefire_proposals: [],
    cession_proposals: [],
  });
  vi.spyOn(api, 'getMe').mockRejectedValue(new ApiError(401, 'unauthorized'));

  const stateRef = {
    current: {
      user: null,
      season: { season_id: 1, phase: 'active', tick_number: 0, max_ticks: 100, next_tick_unix: 1000, online_count: 1, dev_mode: false, board_width: 100, board_height: 100, map_params: { width: 100, height: 100, land_ratio_pct: 40, continent_ratio_pct: 80, max_island_count: null, max_lake_count: null, seed: 1 }, size_limits: [], invite_required: undefined as boolean | undefined },
      diplomacy: { wars: [], alliances: [], truces: [], ceasefire_proposals: [], cession_proposals: [] },
    },
  };
  try {
    const sync = useMetadataSync({
      resetPrivateStateOnAuthLossRef: { current: () => {} },
      forceRefreshMetadataRef: { current: async () => {} },
      stateRef,
      modal: null,
      diplomacyWarsCount: 0,
      canViewFactionDiplomacy: false,
      canPollFactionWar: false,
      unmountedRef: { current: false },
      // WS の tickSync が先に届いて seasonInitializedRef が true になった状況を再現
      seasonInitializedRef: { current: true },
      appliedDiplomacySeqRef: { current: 0 },
      userInitializedRef: { current: true },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      wsGenRef: { current: 1 },
      onlineCountFromWsRef: { current: false },
      preReloadFactionIdRef: { current: 0 },
      processServerEventRef: { current: vi.fn() },
      pendingUserEventsRef: { current: [] },
      sentActionQueueRef: { current: [] },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      netWorkerRef: { current: { postMessage: vi.fn() } },
      resetCessionStateRef: { current: vi.fn() },
      rejectAllBatchWaitersRef: { current: vi.fn() },
      exitMultiSelectModeRef: { current: vi.fn() },
      notifSeqRef: { current: 0 },
      notifServerSyncedKeyRef: { current: '' },
      webPushSyncedUserIdRef: { current: null },
      browserNotifEnabledRef: { current: false },
      knownEndgameBoostRef: { current: null },
      knownEndgameSeasonIdRef: { current: null },
      knownSeasonIdRef: { current: 1 },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      hydrateNotificationsIfReady: vi.fn(),
      reconcileJoinRequestNotifications: vi.fn(),
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      resetNotifOnAuthLossStart: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      resetNotifOnLoggedOut: vi.fn(),
      resetWsDisconnectState: vi.fn(),
      clearToasts: vi.fn(),
      buildWsUrl: () => 'ws://localhost/ws',
      setUser: vi.fn(),
      setSeason: vi.fn(),
      setFactions: vi.fn(),
      setDiplomacy: vi.fn(),
      setPendingWar: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPinnedFactionId: vi.fn(),
      setOnlineUserCount: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    await sync.refreshMetadata(true);
    expect(getSeasonStatus).toHaveBeenCalledTimes(1);
    // WS 初期化済みでも、登録条件未取得のためリトライタイマーが予約される
    expect(setTimeoutSpy).toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(20_000);
    await Promise.resolve();
    expect(getSeasonStatus).toHaveBeenCalledTimes(2);
    expect(stateRef.current.season.invite_required).toBe(true);
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it.each([
  { type: 'faction_created', faction_id: 2, name: '新勢力B', leader_user_id: 99 },
  { type: 'cession_accepted', is_annexation: true, from_faction_id: 2, to_faction_id: 1 },
  { type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 2, attacker_protection_broken: true },
])('初回本人確認中の $type はゲスト確定時に本人向け通知を再生せず、次のTickを待たず公開情報に反映する', async (event) => {
  const { api, ApiError } = await import('../../shared/api');
  const { useMetadataSync } = await import('./useMetadataSync');

  let rejectMe!: (err: unknown) => void;
  const mePromise = new Promise<never>((_res, rej) => {
    rejectMe = rej;
  });

  const annexed = event.type === 'cession_accepted';
  const declared = event.type === 'war_declared';
  const factionA = { id: 1, name: '勢力A', color_id: 1, territory_count: 5, protection_remaining_ticks: 0 };
  const factionB = { id: 2, name: '新勢力B', color_id: 2, territory_count: 1 };
  const beforeA = { ...factionA, protection_remaining_ticks: declared ? 2 : 0 };
  const after = annexed ? [{ ...factionA, territory_count: 6 }] : [factionA, factionB];
  const listFactions = vi
    .spyOn(api, 'listFactions')
    .mockResolvedValueOnce((event.type === 'faction_created' ? [beforeA] : [beforeA, factionB]) as never)
    .mockResolvedValueOnce(after as never);
  vi.spyOn(api, 'getSeasonStatus').mockResolvedValue({
    season_id: 1,
    phase: 'active',
    tick_number: 1,
    next_tick_unix: 100,
    board_width: 100,
    board_height: 100,
  } as never);
  const diplomacy = { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] };
  const getDiplomacy = vi.spyOn(api, 'getDiplomacy')
    .mockResolvedValueOnce({
      ...diplomacy,
      truces: annexed ? [{ faction_a: 1, faction_b: 2, remaining_ticks: 3 }] : [],
    } as never)
    .mockResolvedValueOnce({
      ...diplomacy,
      wars: declared ? [{ faction_a: 1, faction_b: 2 }] : [],
    } as never);
  vi.spyOn(api, 'getMe').mockReturnValue(mePromise);

  const setFactions = vi.fn();
  const setUser = vi.fn();
  const processServerEvent = vi.fn();
  const pendingUserEventsRef = { current: [] as Array<{ event: unknown; wsGen?: number; queuedAtMs: number }> };
  const userInitializedRef = { current: false };
  const stateRef = {
    current: {
      user: null,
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

  try {
    const sync = useMetadataSync({
      stateRef,
      unmountedRef: { current: false },
      seasonInitializedRef: { current: false },
      appliedDiplomacySeqRef: { current: -1 },
      appliedUserSeqRef: { current: -1 },
      userInitializedRef,
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      authGenRef: { current: 0 },
      wsGenRef: { current: 1 },
      onlineCountFromWsRef: { current: false },
      preReloadFactionIdRef: { current: 0 },
      processServerEventRef: { current: processServerEvent },
      pendingUserEventsRef,
      sentActionQueueRef: { current: [] },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      netWorkerRef: { current: null },
      resetCessionStateRef: { current: vi.fn() },
      rejectAllBatchWaitersRef: { current: vi.fn() },
      exitMultiSelectModeRef: { current: vi.fn() },
      resetPrivateStateOnAuthLossRef: { current: vi.fn() },
      forceRefreshMetadataRef: { current: vi.fn() },
      notifSeqRef: { current: 0 },
      notifServerSyncedKeyRef: { current: null },
      webPushSyncedUserIdRef: { current: null },
      browserNotifEnabledRef: { current: false },
      knownEndgameBoostRef: { current: null },
      knownEndgameSeasonIdRef: { current: null },
      knownSeasonIdRef: { current: null },
      syncWebPushSubscriptionRef: { current: vi.fn() },
      fetchServerNotificationsRef: { current: vi.fn() },
      hydrateNotificationsIfReady: vi.fn(),
      reconcileJoinRequestNotifications: vi.fn(),
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      resetNotifOnAuthLossStart: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      resetNotifOnLoggedOut: vi.fn(),
      resetWsDisconnectState: vi.fn(),
      clearToasts: vi.fn(),
      buildWsUrl: () => '',
      setUser,
      setSeason: vi.fn(),
      setFactions,
      setDiplomacy: vi.fn(),
      setPendingWar: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPinnedFactionId: vi.fn(),
      setOnlineUserCount: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    // 1) 初回メタデータ取得を開始（season / factions / diplomacy はすぐ解決し、/me だけ保留）
    const refreshP = sync.refreshMetadata(true);
    await Promise.resolve();
    await Promise.resolve();

    // 2) /me 完了前に公開イベントと本人向けイベントが保留キューに入る
    pendingUserEventsRef.current.push(
      { event, wsGen: 1, queuedAtMs: Date.now() },
      { event: { type: 'ap_granted', amount: 10 }, wsGen: 1, queuedAtMs: Date.now() }
    );

    // 3) 初回 /me が 401 を返しゲスト確定
    rejectMe(new ApiError(401, 'Unauthorized'));
    await refreshP;
    await Promise.resolve();
    await Promise.resolve();

    // 4) 本人向けイベントは再生せず、変更のある公開情報だけを取り直す
    expect(userInitializedRef.current).toBe(true);
    expect(pendingUserEventsRef.current).toEqual([]);
    expect(processServerEvent).not.toHaveBeenCalled();
    expect(listFactions).toHaveBeenCalledTimes(2);
    expect(setFactions).toHaveBeenLastCalledWith(after);
    expect(getDiplomacy).toHaveBeenCalledTimes(annexed || declared ? 2 : 1);
    expect(stateRef.current.diplomacy.truces).toEqual([]);
    expect(stateRef.current.diplomacy.wars).toEqual(declared ? [{ faction_a: 1, faction_b: 2 }] : []);
  } finally {
    vi.restoreAllMocks();
  }
});

it.each(['legacy', 'current'] as const)(
  '所属変更直後の公開外交一覧では提案解決を判定せず、本人向け最新外交取得後に既読化する (%s)',
  async (format) => {
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    });
    const prevUser = {
      id: 10,
      username: 'alice',
      faction_id: 1,
      logout_id: 'logout-1',
      ap: 50,
      permissions: { is_leader: true, is_vice_leader: false, can_ceasefire: true },
    };
    const nextUser = {
      ...prevUser,
      faction_id: 2,
    };
    const initialDip: DiplomacyState =
      format === 'legacy'
        ? ({
            wars: [],
            truces: [],
            alliances: [],
            ceasefire_proposals: [{ id: 101, from_faction_id: 3, to_faction_id: 1 }],
            cession_proposals: [{ id: 201, from_faction_id: 3, to_faction_id: 1, direction: 'offer' }],
          } as unknown as DiplomacyState)
        : ({
            wars: [],
            truces: [],
            alliances: [],
            viewer_user_id: 10,
            viewer_faction_id: 1,
            ceasefire_proposals: [{ id: 101, from_faction_id: 3, to_faction_id: 1 }],
            cession_proposals: [{ id: 201, from_faction_id: 3, to_faction_id: 1, direction: 'offer' }],
          } as unknown as DiplomacyState);

    let resolveFreshDip!: (d: DiplomacyState) => void;
    const freshDipPromise = new Promise<DiplomacyState>((r) => {
      resolveFreshDip = r;
    });
    vi.spyOn(api, 'getMe').mockResolvedValue(nextUser as never);
    const getDiplomacy = vi.spyOn(api, 'getDiplomacy').mockReturnValue(freshDipPromise);

    // 未読の停戦提案 (id=102) と割譲提案 (id=202) を保持（seq=3）
    let notifItems: NotificationItem[] = [
      {
        id: 'n-ceasefire',
        kind: 'diplomacy',
        title: '停戦提案',
        body: '',
        createdAt: 1,
        read: false,
        actionKind: 'ceasefire_offer',
        actionTargetId: 102,
      } as unknown as NotificationItem,
      {
        id: 'n-cession',
        kind: 'diplomacy',
        title: '割譲提案',
        body: '',
        createdAt: 1,
        read: false,
        actionKind: 'cession_offer',
        actionTargetId: 202,
      } as unknown as NotificationItem,
    ];
    const seqMap = new Map<string, number>([
      ['n-ceasefire', 3],
      ['n-cession', 3],
    ]);

    const stateRef = {
      current: {
        user: prevUser,
        diplomacy: initialDip,
        season: { season_id: 1, phase: 'active' },
      },
    };
    const appliedDiplomacySeqRef = { current: 5 };
    const notifSeqRef = { current: 5 };
    const reconcileCeasefireNotifications = vi.fn(
      (dip: DiplomacyState, myFid: number, canCeasefire: boolean, dipSeq: number, permSeq: number) => {
        notifItems = reconcileCeasefireItems(
          notifItems,
          seqMap,
          dip,
          myFid,
          canCeasefire,
          dipSeq,
          permSeq
        );
      }
    );
    const reconcileCessionNotifications = vi.fn(
      (dip: DiplomacyState, myFid: number, canCession: boolean, dipSeq: number, permSeq: number) => {
        notifItems = reconcileCessionItems(
          notifItems,
          seqMap,
          dip,
          myFid,
          canCession,
          dipSeq,
          permSeq
        );
      }
    );

    try {
      const sync = useMetadataSync({
        resetPrivateStateOnAuthLossRef: { current: () => {} },
        forceRefreshMetadataRef: { current: async () => {} },
        resetCessionStateRef: { current: () => {} },
        stateRef,
        setUser: vi.fn(),
        setDiplomacy: vi.fn(),
        userInitializedRef: { current: true },
        seasonInitializedRef: { current: false },
        unmountedRef: { current: false },
        apVersionRef: { current: 0 },
        autoPaintVersionRef: { current: 0 },
        appliedDiplomacySeqRef,
        notifSeqRef,
        browserNotifEnabledRef: { current: false },
        reconcileJoinRequestNotifications: vi.fn(),
        reconcileCeasefireNotifications,
        reconcileCessionNotifications,
        syncWebPushSubscriptionRef: { current: async () => {} },
        webPushSyncedUserIdRef: { current: 10 },
        hydrateNotificationsIfReady: vi.fn(),
        notifServerSyncedKeyRef: { current: '' },
        fetchServerNotificationsRef: { current: async () => {} },
      } as unknown as Parameters<typeof useMetadataSync>[0]);

      // 1) 所属 1 → 2 への変更を含む /me 応答を反映
      await sync.refreshUserOnly();

      // clearPrivateDiplomacy により appliedDiplomacySeqRef が -1 になり、
      // 初期化直後の空一覧では提案解決を判定しないため両方未読のまま維持される
      expect(appliedDiplomacySeqRef.current).toBe(-1);
      expect(reconcileCeasefireNotifications).toHaveBeenCalledWith(
        expect.anything(),
        2,
        true,
        -1,
        5
      );
      expect(reconcileCessionNotifications).toHaveBeenCalledWith(
        expect.anything(),
        2,
        true,
        -1,
        5
      );
      expect(notifItems.every((n) => !n.read)).toBe(true);
      expect(getDiplomacy).toHaveBeenCalledTimes(1);

      // 2) 新所属 (faction_id=2) 向けの最新外交一覧が返ると、未存在の提案(102, 202)が既読化される
      notifSeqRef.current = 6;
      resolveFreshDip(
        format === 'legacy'
          ? ({
              wars: [],
              truces: [],
              alliances: [],
              ceasefire_proposals: [],
              cession_proposals: [],
            } as unknown as DiplomacyState)
          : ({
              wars: [],
              truces: [],
              alliances: [],
              viewer_user_id: 10,
              viewer_faction_id: 2,
              ceasefire_proposals: [],
              cession_proposals: [],
            } as unknown as DiplomacyState)
      );
      await freshDipPromise;
      await Promise.resolve();
      await Promise.resolve();

      expect(appliedDiplomacySeqRef.current).toBe(5);
      expect(notifItems.every((n) => n.read)).toBe(true);
    } finally {
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  }
);

it('本人未確定時の session_revoked で旧 /me が遅延しても公開情報を維持しつつログイン表示を復活させず、最新 /me の結果（401 または別ユーザー）へ置き換わる', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  });
  try {
    const staleUser = {
      id: 1,
      username: 'old_alice',
      faction_id: 1,
      logout_id: 'logout-old',
      ap: 50,
      permissions: { is_leader: true, is_vice_leader: false, can_ceasefire: true },
    };
    const freshUser = {
      id: 2,
      username: 'new_bob',
      faction_id: 2,
      logout_id: 'logout-new',
      ap: 80,
      permissions: { is_leader: false, is_vice_leader: false, can_ceasefire: false },
    };

    let resolveOldMe!: (u: never) => void;
    const oldMePromise = new Promise<never>((r) => {
      resolveOldMe = r;
    });
    let resolveFreshMe!: (u: never) => void;
    let rejectFreshMe!: (err: unknown) => void;
    const freshMePromise = new Promise<never>((res, rej) => {
      resolveFreshMe = res;
      rejectFreshMe = rej;
    });

    const getMe = vi
      .spyOn(api, 'getMe')
      .mockReturnValueOnce(oldMePromise)
      .mockReturnValueOnce(freshMePromise);
    vi.spyOn(api, 'getSeasonStatus').mockResolvedValue({
      season_id: 1,
      phase: 'active',
      registration_policy: 'open',
    } as never);
    const factionA = { id: 1, name: '勢力A', color_id: 1, territory_count: 1, core_count: 1, member_count: 1 };
    vi.spyOn(api, 'listFactions').mockResolvedValue([factionA] as never);
    vi.spyOn(api, 'getDiplomacy').mockResolvedValue({
      wars: [],
      truces: [],
      alliances: [],
      ceasefire_proposals: [],
      cession_proposals: [],
    } as never);

    const setUser = vi.fn();
    const setFactions = vi.fn();
    const setSeason = vi.fn();
    const postMessage = vi.fn();
    const userInitializedRef = { current: false };
    const pendingUserEventsRef = {
      current: [{ event: { type: 'ap_granted', amount: 10 }, wsGen: 1, queuedAtMs: 1 }] as Array<{
        event: unknown;
        wsGen?: number;
        queuedAtMs: number;
      }>,
    };
    const wsAuthIdentityRef = {
      current: { wsGen: 1, userId: 1, logoutId: 'logout-old' } as {
        wsGen: number;
        userId: number | null;
        logoutId: string | null;
      } | null,
    };
    const stateRef = {
      current: {
        user: null as typeof staleUser | null,
        season: { season_id: 1, phase: 'active' } as never,
        diplomacy: { wars: [], truces: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] } as never,
        factions: [] as unknown[],
      },
    };

    const sync = useMetadataSync({
      stateRef: stateRef as never,
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      wsGenRef: { current: 1 },
      wsAuthIdentityRef,
      authGenRef: { current: 0 },
      userInitializedRef,
      seasonInitializedRef: { current: false },
      appliedDiplomacySeqRef: { current: -1 },
      appliedUserSeqRef: { current: -1 },
      apVersionRef: { current: 0 },
      autoPaintVersionRef: { current: 0 },
      factionRoleVersionRef: { current: 0 },
      preReloadFactionIdRef: { current: 0 },
      pendingUserEventsRef: pendingUserEventsRef as never,
      processServerEventRef: { current: vi.fn() },
      sentActionQueueRef: { current: [] },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      unmountedRef: { current: false },
      onlineCountFromWsRef: { current: false },
      onlineCountWsGenRef: { current: 0 },
      knownSeasonIdRef: { current: null },
      knownEndgameBoostRef: { current: null },
      knownEndgameSeasonIdRef: { current: null },
      notifSeqRef: { current: 0 },
      notifServerSyncedKeyRef: { current: null },
      fetchServerNotificationsRef: { current: vi.fn().mockResolvedValue(undefined) },
      syncWebPushSubscriptionRef: { current: vi.fn().mockResolvedValue(undefined) },
      webPushSyncedUserIdRef: { current: null },
      browserNotifEnabledRef: { current: false },
      resetCessionStateRef: { current: vi.fn() },
      resetPrivateStateOnAuthLossRef: { current: vi.fn() },
      forceRefreshMetadataRef: { current: vi.fn() },
      rejectAllBatchWaitersRef: { current: vi.fn() },
      exitMultiSelectModeRef: { current: vi.fn() },
      buildWsUrl: () => 'ws://example/ws',
      setUser: setUser as never,
      setFactions: setFactions as never,
      setDiplomacy: vi.fn(),
      setSeason: setSeason as never,
      setOnlineUserCount: vi.fn(),
      setPendingWar: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPinnedFactionId: vi.fn(),
      clearToasts: vi.fn(),
      addToast: vi.fn(),
      resetWsDisconnectState: vi.fn(),
      resetNotifOnAuthLossStart: vi.fn(),
      resetNotifOnLoggedOut: vi.fn(),
      hydrateNotificationsIfReady: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(),
      reconcileJoinRequestNotifications: vi.fn(),
      reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);

    // 1) 初回メタデータ取得開始（公開情報と旧 /me が並列に走る）
    const refreshP = sync.refreshMetadata(true);
    await Promise.resolve();
    await Promise.resolve();

    // 2) 初回 /me 完了前に session_revoked が到達した状態を再現
    wsAuthIdentityRef.current = { wsGen: 1, userId: null, logoutId: null };
    sync.userGenRef.current += 1;
    pendingUserEventsRef.current = [];
    sync.scheduleUserRefresh();

    // 3) 遅延した旧 /me (old_alice) が到着しても適用されず、公開情報 (season/factions) は反映される
    resolveOldMe(staleUser as never);
    await refreshP;
    await Promise.resolve();

    expect(setFactions).toHaveBeenCalledWith([factionA]);
    expect(stateRef.current.user).toBeNull();
    expect(setUser).not.toHaveBeenCalledWith(expect.objectContaining({ id: 1 }));
    expect(pendingUserEventsRef.current).toEqual([]);

    // 4) 予約された最新 /me が走り、別ユーザー (new_bob) が返ると新ユーザーへ置き換わり WS 再接続が指示される
    vi.advanceTimersByTime(100);
    await Promise.resolve();
    expect(getMe).toHaveBeenCalledTimes(2);
    resolveFreshMe(freshUser as never);
    await Promise.resolve();
    await Promise.resolve();

    expect(stateRef.current.user).toEqual(expect.objectContaining({ id: 2, username: 'new_bob' }));
    expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ type: 'reconnect' }));

    // 念のため未使用変数警告抑止
    void rejectFreshMe;
  } finally {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('物理再接続で旧AP版100と旧/meを失効し、新/meの保留再生から版2へ進む', async () => {
  const { makeDeps } = await import('./gameWorkers/netWorkerHandler.testHelpers');
  const { createNetWorkerMessageHandler, createServerEventDispatcher } = await import('./gameWorkers/netWorkerHandler');
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  try {
    type Me = Awaited<ReturnType<typeof api.getMe>>;
    const replies: Array<(me: Me) => void> = [];
    vi.spyOn(api, 'getMe').mockImplementation(() => new Promise(resolve => replies.push(resolve)));
    const { deps } = makeDeps({
      userInitializedRef: { current: false }, pendingUserEventsRef: { current: [] },
      wsSessionIdentityRef: { current: null }, seasonInitializedRef: { current: false },
      unmountedRef: { current: false }, apVersionRef: { current: 0 }, notifSeqRef: { current: 0 },
      scheduleUserRefresh: vi.fn(), scheduleMultiSelectPlanRef: { current: vi.fn() },
    });
    const p = deps.params;
    Object.assign(p.stateRef.current, { user: null, diplomacy: { wars: [], truces: [] } });
    const processServerEventRef = { current: vi.fn() };
    const sync = useMetadataSync({
      ...p, processServerEventRef, setUser: vi.fn(), preReloadFactionIdRef: { current: 0 },
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      autoPaintVersionRef: { current: 0 }, restoreBrowserNotifOnAuth: vi.fn(),
      reconcileJoinRequestNotifications: vi.fn(), reconcileCeasefireNotifications: vi.fn(),
      reconcileCessionNotifications: vi.fn(), resetCessionStateRef: { current: vi.fn() },
      setDiplomacy: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    const apply = vi.fn(sync.syncUserAp);
    Object.assign(p, { requestOverlayRedrawRef: { current: vi.fn() }, syncUserAp: apply, replayContextRef: sync.replayContextRef,
      replayItemQueuedAtRef: sync.replayItemQueuedAtRef });
    const dispatch = createServerEventDispatcher(deps);
    processServerEventRef.current.mockImplementation(dispatch);
    const handle = createNetWorkerMessageHandler(deps, dispatch);
    const status = (wsConnSeq: number, connected: boolean) =>
      handle({ data: { type: 'wsStatus', wsGen: 3, wsConnSeq, connected } } as MessageEvent);
    const ap = (wsConnSeq: number, version: number, value: number) =>
      handle({ data: { type: 'serverEvent', wsGen: 3, wsConnSeq,
        event: { type: 'ap_synced', ap_version: version, ap: value } } } as MessageEvent);
    status(1, true);
    const old = sync.refreshUserOnly();
    ap(1, 100, 99);
    expect(p.pendingUserEventsRef.current).toHaveLength(1);
    status(1, false);
    status(2, true);
    p.wsSessionIdentityRef!.current = { wsGen: 3, wsConnSeq: 2, userId: 1, logoutId: 'current' };
    const fresh = sync.refreshUserOnly();
    vi.setSystemTime(Date.now() + 1);
    ap(2, 1, 49);
    const me = { id: 1, logout_id: 'current', faction_id: 0, ap: 50, permissions: {} } as Me;
    replies[1](me);
    expect(await fresh).toBeTruthy();
    expect(apply).toHaveBeenCalledExactlyOnceWith(49);
    ap(2, 2, 48);
    replies[0]({ ...me, ap: 99 });
    expect(await old).toBeNull();
    expect(apply.mock.calls).toEqual([[49], [48]]);
    expect(p.stateRef.current.user?.ap).toBe(48);
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('外交GETの遅延・503・旧応答は灰色の同盟地図を保存せず回復時だけ保存する', async () => {
  const { makeDeps } = await import('./gameWorkers/netWorkerHandler.testHelpers');
  const { mapDiplomacyReady } = await import('../liveMapImage');
  vi.stubGlobal('window', globalThis);
  try {
    const { deps } = makeDeps({ notifSeqRef: { current: 0 } });
    const p = deps.params;
    const empty = { season_id: 1, map_generation: 2, wars: [], truces: [], ceasefire_proposals: [], alliances: [] };
    Object.assign(p.stateRef.current, { user: null, diplomacy: empty });
    const sync = useMetadataSync({
      ...p, resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      appliedDiplomacySeqRef: { current: -1 }, setDiplomacy: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    sync.noteFactionBoard('1:2');
    let release!: (data: DiplomacyState) => void;
    const alliance = { id: 1, members: [1], name: '青', color_id: 4 };
    vi.spyOn(api, 'getDiplomacy')
      .mockImplementationOnce(() => new Promise(resolve => { release = resolve; }))
      .mockRejectedValueOnce(new ApiError(503, 'busy'))
      .mockResolvedValueOnce({ ...empty, alliances: [alliance] });
    let applied: object | undefined;
    const saved: number[] = [];
    const save = () => {
      const d = p.stateRef.current.diplomacy;
      if (mapDiplomacyReady(4, d, sync.boardGenerationRef.current, sync.acceptedDiplomacyGenRef.current,
          sync.diplomacyGenRef.current, [], { hasAppliedDiplomacy: (_, __, rows) => rows === applied })) {
        saved.push(d.alliances?.[0]?.color_id ?? 0);
      }
    };
    const stalled = sync.refreshDiplomacyNow();
    save();
    await sync.refreshDiplomacyNow();
    save();
    await sync.refreshDiplomacyNow();
    save();
    release(empty);
    await stalled;
    applied = p.stateRef.current.diplomacy.alliances;
    save();
    expect(saved).toEqual([4]);
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('加盟承認後の全体同期とWS再取得の503を検出し、古い応答から申請を戻さない', async () => {
  const { makeDeps } = await import('./gameWorkers/netWorkerHandler.testHelpers');
  vi.stubGlobal('window', globalThis);
  try {
    const { deps } = makeDeps({ notifSeqRef: { current: 0 } });
    const p = deps.params;
    const user = { id: 1, logout_id: 'a', faction_id: 1, ap: 50, permissions: {} };
    const current = { viewer_user_id: 1, viewer_faction_id: 1, alliance_generation: 'g',
      wars: [], truces: [], ceasefire_proposals: [], alliance_requests: [{ id: 4, faction_id: 2, alliance_id: 1 }] };
    Object.assign(p.stateRef.current, { user, diplomacy: current });
    const sync = useMetadataSync({
      ...p, resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      unmountedRef: { current: false }, seasonInitializedRef: { current: true },
      authGenRef: { current: 0 }, apVersionRef: { current: 0 }, discountDebtVersionRef: { current: 0 },
      fetchServerNotificationsRef: { current: vi.fn() }, syncWebPushSubscriptionRef: { current: vi.fn() },
      notifServerSyncedKeyRef: { current: '' }, onlineCountFromWsRef: { current: false },
      knownSeasonIdRef: { current: null }, knownEndgameSeasonIdRef: { current: null },
      knownEndgameBoostRef: { current: false }, onlineCountWsGenRef: { current: 0 },
      browserNotifEnabledRef: { current: false }, webPushSyncedUserIdRef: { current: null },
      hydrateNotificationsIfReady: vi.fn(), syncPhaseAndNotify: vi.fn(), syncEndgameBoostAndNotify: vi.fn(),
      restoreBrowserNotifOnAuth: vi.fn(), reconcileJoinRequestNotifications: vi.fn(),
      userInitializedRef: { current: true }, appliedDiplomacySeqRef: { current: -1 },
      setDiplomacy: vi.fn(), reconcileCeasefireNotifications: vi.fn(), reconcileCessionNotifications: vi.fn(),
      setSeason: vi.fn(), setFactions: vi.fn(), setUser: vi.fn(), setOnlineUserCount: vi.fn(),
      autoPaintVersionRef: { current: 0 }, preReloadFactionIdRef: { current: 0 },
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    vi.spyOn(api, 'getMe').mockResolvedValue(user as never);
    vi.spyOn(api, 'listFactions').mockResolvedValue([]);
    vi.spyOn(api, 'getSeasonStatus').mockResolvedValue(p.stateRef.current.season);
    let release!: (data: DiplomacyState) => void;
    vi.spyOn(api, 'getDiplomacy')
      .mockImplementationOnce(() => new Promise(resolve => { release = resolve; }))
      .mockRejectedValueOnce(new ApiError(503, 'busy'))
      .mockRejectedValueOnce(new ApiError(503, 'busy'))
      .mockResolvedValue({ ...current, alliance_requests: [] });
    const stale = sync.refreshDiplomacyNow();
    await expect(sync.refreshAlliance({ id: 4, generation: 'g' })).rejects.toThrow('同盟情報');
    await sync.refreshDiplomacyNow();
    release(current);
    await stale;
    expect(p.stateRef.current.diplomacy.alliance_requests).toEqual([]);
    await expect(sync.refreshAlliance()).resolves.toBeUndefined();
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('支払要求の一覧更新をまとめ、503後に同じ本人の外交だけ再取得する', async () => {
  const { makeDeps } = await import('./gameWorkers/netWorkerHandler.testHelpers');
  vi.useFakeTimers();
  vi.stubGlobal('window', globalThis);
  try {
    const { deps } = makeDeps({ notifSeqRef: { current: 1 } });
    const p = deps.params;
    const user = { id: 1, faction_id: 2, permissions: { is_leader: true } };
    Object.assign(p.stateRef.current, { user, diplomacy: { wars: [], truces: [], ceasefire_proposals: [] } });
    const sync = useMetadataSync({
      ...p, authGenRef: { current: 1 }, unmountedRef: { current: false },
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {},
      appliedDiplomacySeqRef: { current: -1 }, setDiplomacy: vi.fn(),
      reconcileCeasefireNotifications: vi.fn(), reconcileCessionNotifications: vi.fn(),
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    const get = vi.spyOn(api, 'getDiplomacy')
      .mockRejectedValueOnce(new ApiError(503, 'busy'))
      .mockResolvedValueOnce({ viewer_user_id: 1, viewer_faction_id: 2,
        wars: [], truces: [], ceasefire_proposals: [], point_proposals: [
          { id: 8, from_faction_id: 2, to_faction_id: 3, amount: 100,
            from_faction_name: '赤', to_faction_name: '青', created_at: '' },
        ] });
    sync.scheduleJitteredDiplomacyRefresh(true);
    sync.scheduleJitteredDiplomacyRefresh(true);
    await vi.advanceTimersToNextTimerAsync();
    expect(get).toHaveBeenCalledOnce();
    expect(p.stateRef.current.diplomacy.point_proposals).toBeUndefined();
    await vi.advanceTimersByTimeAsync(10000);
    expect(get).toHaveBeenCalledTimes(2);
    expect(p.stateRef.current.diplomacy.point_proposals?.[0]?.id).toBe(8);
  } finally {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('非交戦の外交画面で他勢力だけが自動購入しても待機が満了し、重複Tickや遅着GETで戻らない', async () => {
  const { createMockDeps } = await import('./processServerEvent.testHelpers');
  const { processServerEvent } = await import('./processServerEvent');
  const deps = createMockDeps({ modalRef: { current: 'diplomacy' } });
  const before = {
    ...deps.stateRef.current.diplomacy, season_id: 2, map_generation: 1, clock_ticks: 10,
    alliance_rejoin_remaining_ticks: 1, protectorate_rejoin_remaining_ticks: 3,
  };
  deps.stateRef.current.diplomacy = before;
  let displayed: DiplomacyState = before;
  deps.setDiplomacy = update => {
    displayed = typeof update === 'function' ? update(displayed) : update;
  };
  let deliver!: (value: DiplomacyState) => void;
  const request = vi.spyOn(api, 'getDiplomacy').mockReturnValueOnce(new Promise(resolve => { deliver = resolve; }));
  try {
    const sync = useMetadataSync({
      ...deps, modal: 'diplomacy', diplomacyWarsCount: 0,
      resetPrivateStateOnAuthLossRef: {}, forceRefreshMetadataRef: {}, notifSeqRef: { current: 0 },
    } as unknown as Parameters<typeof useMetadataSync>[0]);
    const pending = sync.refreshDiplomacyNow();
    const tick = {
      type: 'hourly_tick', settled: false, auto_ap_charge_only: true,
      season_id: 2, map_generation: 1, clock_ticks: 11, tick_number: 6,
    };
    processServerEvent(tick, deps);
    processServerEvent({ type: 'faction_points_updated', faction_id: 2, affected_faction_ids: [2] }, deps);
    processServerEvent(tick, deps);
    deliver(before);
    await pending;
    expect(displayed).toMatchObject({
      alliance_rejoin_remaining_ticks: 0, protectorate_rejoin_remaining_ticks: 2, clock_ticks: 11,
    });
    expect(deps.stateRef.current.diplomacy).toEqual(displayed);
    processServerEvent({ ...tick, clock_ticks: 12, tick_number: 7 }, deps);
    expect(displayed.protectorate_rejoin_remaining_ticks).toBe(1);
    processServerEvent({ ...tick, clock_ticks: 14, tick_number: 9 }, deps);
    expect(displayed).toMatchObject({
      alliance_rejoin_remaining_ticks: 0, protectorate_rejoin_remaining_ticks: 0, clock_ticks: 14,
    });
    expect(deps.stateRef.current.diplomacy).toEqual(displayed);
    expect(request).toHaveBeenCalledTimes(1);
    expect(vi.mocked(deps.scheduleJitteredMetadataRefresh).mock.calls).toEqual([[true], [true], [true], [true]]);
    expect(deps.scheduleJitteredDiplomacyRefresh).not.toHaveBeenCalled();
    expect(deps.setFactionRefreshSeq).not.toHaveBeenCalled();
  } finally {
    request.mockRestore();
  }
});

import { describe, expect, it, vi } from 'vitest';
import { api } from '../../../shared/api';
import { compareDiplomacyClock, extractDiplomacyClock } from '../../../shared/diplomacy';
import type { DiplomacyState, SeasonStatus, UserProfile } from '../../../shared/protocol';
import { useMetadataSync } from '../useMetadataSync';
import { handleDiplomacyServerEvent } from './diplomacyEvents';
import { handleSeasonRulesServerEvent } from './seasonRulesEvents';
import type { ServerEventDeps } from './types';

vi.mock('preact/hooks', () => ({
  useCallback: (fn: unknown) => fn,
  useEffect: () => {},
  useRef: (current: unknown) => ({ current }),
  useState: (value: unknown) => [value, vi.fn()],
}));

vi.stubGlobal('window', globalThis);

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function relationForPartner(diplomacy: DiplomacyState, myFactionId: number, partnerId: number): number {
  const isWar = diplomacy.wars.some(
    (w) =>
      (w.faction_a === myFactionId && w.faction_b === partnerId) ||
      (w.faction_b === myFactionId && w.faction_a === partnerId)
  );
  if (isWar) return 2;
  const isTruce = (diplomacy.truces ?? []).some(
    (t) =>
      t.remaining_ticks > 0 &&
      ((t.faction_a === myFactionId && t.faction_b === partnerId) ||
        (t.faction_b === myFactionId && t.faction_a === partnerId))
  );
  if (isTruce) return 4;
  return 0;
}

function createHarness(initialDiplomacy: DiplomacyState) {
  const stateRef = {
    current: {
      user: {
        id: 1,
        username: 'tester',
        faction_id: 1,
        permissions: {
          is_leader: true,
          is_vice_leader: false,
          can_ceasefire: true,
          can_declare_war: true,
          can_manage_members: true,
          can_edit_color: true,
        },
      } as unknown as UserProfile,
      season: {
        season_id: 1,
        phase: 'active',
        tick_number: 10,
        max_ticks: 100,
        next_tick_unix: 0,
        online_count: 1,
        dev_mode: false,
        board_width: 10,
        board_height: 10,
        map_params: {} as SeasonStatus['map_params'],
        size_limits: [],
        game_rules: { season_start_minute: 0, encirclement_capture_ticks: 2 },
      } as unknown as SeasonStatus,
      factions: [],
      diplomacy: initialDiplomacy,
    },
  };

  let diplomacyState = initialDiplomacy;
  const setDiplomacy = vi.fn((updater: DiplomacyState | ((prev: DiplomacyState) => DiplomacyState)) => {
    diplomacyState = typeof updater === 'function' ? updater(diplomacyState) : updater;
  });

  const deps = {
    stateRef,
    setDiplomacy,
    setFactions: vi.fn(),
    setUser: vi.fn(),
    updateSeasonState: vi.fn(),
    seasonStatusGenRef: { current: 0 },
    seasonInitializedRef: { current: true },
    syncEndgameBoostAndNotify: vi.fn(),
    refreshEncirclementTicks: vi.fn(),
    addToast: vi.fn(),
    pushNotification: vi.fn(),
    setFactionRefreshSeq: vi.fn(),
    scheduleJitteredMetadataRefresh: vi.fn(),
    scheduleJitteredDiplomacyRefresh: vi.fn(),
    scheduleDiplomacyRefreshNow: vi.fn(),
  } as unknown as ServerEventDeps;

  const sync = useMetadataSync({
    resetPrivateStateOnAuthLossRef: { current: () => {} },
    forceRefreshMetadataRef: { current: async () => {} },
    resetCessionStateRef: { current: () => {} },
    stateRef,
    setUser: vi.fn(),
    setDiplomacy,
    setDiplomacyLoaded: vi.fn(),
    userInitializedRef: { current: true },
    seasonInitializedRef: { current: true },
    unmountedRef: { current: false },
    apVersionRef: { current: 0 },
    autoPaintVersionRef: { current: 0 },
    appliedDiplomacySeqRef: { current: 0 },
    notifSeqRef: { current: 1 },
    browserNotifEnabledRef: { current: false },
    reconcileJoinRequestNotifications: vi.fn(),
    reconcileCeasefireNotifications: vi.fn(),
    reconcileCessionNotifications: vi.fn(),
    syncWebPushSubscriptionRef: { current: async () => {} },
    webPushSyncedUserIdRef: { current: 1 },
    hydrateNotificationsIfReady: vi.fn(),
    notifServerSyncedKeyRef: { current: '' },
    fetchServerNotificationsRef: { current: async () => {} },
  } as unknown as Parameters<typeof useMetadataSync>[0]);

  return {
    stateRef,
    getDiplomacyState: () => diplomacyState,
    deps,
    sync,
  };
}

describe('diplomacy clock comparison helpers', () => {
  it('season_id / map_generation / clock_ticks を比較し古い状態と切替を判別する', () => {
    const cur = extractDiplomacyClock({ season_id: 2, map_generation: 3, clock_ticks: 10 });
    expect(cur).toEqual({ seasonId: 2, mapGeneration: 3, clockTicks: 10 });
    expect(compareDiplomacyClock(cur, { seasonId: 2, mapGeneration: 3, clockTicks: 9 })).toBe('stale');
    expect(compareDiplomacyClock(cur, { seasonId: 2, mapGeneration: 3, clockTicks: 10 })).toBe('accept-same');
    expect(compareDiplomacyClock(cur, { seasonId: 2, mapGeneration: 3, clockTicks: 11 })).toBe('accept-same');
    expect(compareDiplomacyClock(cur, { seasonId: 1, mapGeneration: 99, clockTicks: 99 })).toBe('stale');
    expect(compareDiplomacyClock(cur, { seasonId: 2, mapGeneration: 2, clockTicks: 99 })).toBe('stale');
    expect(compareDiplomacyClock(cur, { seasonId: 3, mapGeneration: 0, clockTicks: 0 })).toBe('accept-switch');
    expect(compareDiplomacyClock(cur, { seasonId: 2, mapGeneration: 4, clockTicks: 0 })).toBe('accept-switch');
  });
});

describe('停戦表示とTick通知・外交HTTP応答の到着順', () => {
  it('減算済みHTTP→同じTick通知の順でも二重減算せず、本当の満了まで黄色を維持する', async () => {
    const h = createHarness({
      season_id: 1,
      map_generation: 0,
      clock_ticks: 9,
      wars: [],
      ceasefire_proposals: [],
      truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 2, started_at: '' }],
    });

    const httpResp = createDeferred<DiplomacyState>();
    const spy = vi.spyOn(api, 'getDiplomacy').mockReturnValueOnce(httpResp.promise);
    try {
      const p = h.sync.refreshDiplomacyNow();
      // Tick 10 減算済みの HTTP 応答が先に到着
      httpResp.resolve({
        viewer_user_id: 1,
        viewer_faction_id: 1,
        season_id: 1,
        map_generation: 0,
        clock_ticks: 10,
        wars: [],
        ceasefire_proposals: [],
        truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 1, started_at: '' }],
      });
      await p;

      expect(h.stateRef.current.diplomacy.truces[0]?.remaining_ticks).toBe(1);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(4);

      // 同じ Tick 10 の hourly_tick 通知が遅れて到着しても減算しない
      handleSeasonRulesServerEvent(
        { type: 'hourly_tick', tick_number: 10, season_id: 1, map_generation: 0, clock_ticks: 10, promoted_cores: 0 },
        h.deps
      );
      expect(h.stateRef.current.diplomacy.truces).toHaveLength(1);
      expect(h.stateRef.current.diplomacy.truces[0]?.remaining_ticks).toBe(1);
      expect(h.getDiplomacyState().truces[0]?.remaining_ticks).toBe(1);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(4);

      // 次の Tick 11 の通知で初めて満了する
      handleSeasonRulesServerEvent(
        { type: 'hourly_tick', tick_number: 11, season_id: 1, map_generation: 0, clock_ticks: 11, promoted_cores: 0 },
        h.deps
      );
      expect(h.stateRef.current.diplomacy.truces).toEqual([]);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(0);
    } finally {
      spy.mockRestore();
    }
  });

  it('再付与後のGET→同時計の満了通知→再取得失敗でも新しい不可侵を保持する', async () => {
    const initial = {
      season_id: 1, map_generation: 0, clock_ticks: 9, wars: [], ceasefire_proposals: [],
      truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 1, started_at: 'old' }],
    };
    const renewed = [{ faction_a: 1, faction_b: 2, remaining_ticks: 20, started_at: 'new' }];
    const h = createHarness(initial);
    const spy = vi.spyOn(api, 'getDiplomacy')
      .mockResolvedValueOnce({ ...initial, viewer_user_id: 1, viewer_faction_id: 1, clock_ticks: 10, truces: renewed })
      .mockRejectedValueOnce(new Error('offline'));
    try {
      await h.sync.refreshDiplomacyNow();
      expect(h.stateRef.current.diplomacy.truces).toEqual(renewed);
      const event = {
        type: 'truce_expired', faction_a: 1, faction_b: 2, resumed: false,
        season_id: 1, map_generation: 0, clock_ticks: 10, remaining_ticks: 20,
      };
      handleDiplomacyServerEvent(event, h.deps);
      await h.sync.refreshDiplomacyNow();
      expect(spy).toHaveBeenCalledTimes(2);
      expect(h.stateRef.current.diplomacy.truces).toEqual(renewed);
      expect(h.getDiplomacyState().truces).toEqual(renewed);
      const wsFirst = createHarness(initial);
      handleDiplomacyServerEvent(event, wsFirst.deps);
      expect(wsFirst.getDiplomacyState().truces[0]?.remaining_ticks).toBe(20);
    } finally {
      spy.mockRestore();
    }
  });

  it('満了通知→遅延した満了前HTTPの順では黄色に戻らず、交戦再開の同期後には赤になる', async () => {
    const h = createHarness({
      season_id: 1,
      map_generation: 0,
      clock_ticks: 9,
      wars: [],
      ceasefire_proposals: [],
      truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 1, started_at: '' }],
    });

    const staleHttp = createDeferred<DiplomacyState>();
    const resumedHttp = createDeferred<DiplomacyState>();
    const spy = vi
      .spyOn(api, 'getDiplomacy')
      .mockReturnValueOnce(staleHttp.promise)
      .mockReturnValueOnce(resumedHttp.promise);
    try {
      // 満了前に発行された HTTP リクエストを保留した状態にする
      const staleReq = h.sync.refreshDiplomacyNow();

      // 先に Tick 10 の満了通知（同盟防衛による交戦再開）が届く
      handleDiplomacyServerEvent(
        {
          type: 'truce_expired',
          season_id: 1,
          map_generation: 0,
          clock_ticks: 10,
          faction_a: 1,
          faction_b: 2,
          resumed: true,
        },
        h.deps
      );
      expect(h.stateRef.current.diplomacy.truces).toEqual([]);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(0);

      // 遅延していた満了前 HTTP 応答（clock_ticks: 9）が後から届いても破棄され黄色に戻らない
      staleHttp.resolve({
        viewer_user_id: 1,
        viewer_faction_id: 1,
        season_id: 1,
        map_generation: 0,
        clock_ticks: 9,
        wars: [],
        ceasefire_proposals: [],
        truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 1, started_at: '' }],
      });
      await staleReq;
      expect(h.stateRef.current.diplomacy.truces).toEqual([]);
      expect(h.getDiplomacyState().truces).toEqual([]);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(0);

      // 同期で Tick 10 の交戦再開状態が届くと赤（relation=2）になる
      const syncReq = h.sync.refreshDiplomacyNow();
      resumedHttp.resolve({
        viewer_user_id: 1,
        viewer_faction_id: 1,
        season_id: 1,
        map_generation: 0,
        clock_ticks: 10,
        wars: [{ faction_a: 1, faction_b: 2, started_at: '' }],
        ceasefire_proposals: [],
        truces: [],
      });
      await syncReq;
      expect(h.stateRef.current.diplomacy.truces).toEqual([]);
      expect(relationForPartner(h.stateRef.current.diplomacy, 1, 2)).toBe(2);
    } finally {
      spy.mockRestore();
    }
  });

  it('古いシーズン・盤面世代のTick通知は無視し、新シーズン切替時は旧停戦を誤減算しない', () => {
    const h = createHarness({
      season_id: 2,
      map_generation: 5,
      clock_ticks: 20,
      wars: [],
      ceasefire_proposals: [],
      truces: [{ faction_a: 1, faction_b: 2, remaining_ticks: 2, started_at: '' }],
    });

    // 古いシーズン・古い盤面の Tick 通知は無視
    handleSeasonRulesServerEvent(
      { type: 'hourly_tick', tick_number: 21, season_id: 1, map_generation: 9, clock_ticks: 99, promoted_cores: 0 },
      h.deps
    );
    handleSeasonRulesServerEvent(
      { type: 'hourly_tick', tick_number: 21, season_id: 2, map_generation: 4, clock_ticks: 99, promoted_cores: 0 },
      h.deps
    );
    expect(h.stateRef.current.diplomacy.season_id).toBe(2);
    expect(h.stateRef.current.diplomacy.map_generation).toBe(5);
    expect(h.stateRef.current.diplomacy.clock_ticks).toBe(20);
    expect(h.stateRef.current.diplomacy.truces[0]?.remaining_ticks).toBe(2);

    // 新シーズンへ切替時は基準だけ更新し、別シーズンの停戦は誤減算しない
    handleSeasonRulesServerEvent(
      { type: 'hourly_tick', tick_number: 1, season_id: 3, map_generation: 0, clock_ticks: 21, promoted_cores: 0 },
      h.deps
    );
    expect(h.stateRef.current.diplomacy.season_id).toBe(3);
    expect(h.stateRef.current.diplomacy.map_generation).toBe(0);
    expect(h.stateRef.current.diplomacy.clock_ticks).toBe(21);
    expect(h.stateRef.current.diplomacy.truces[0]?.remaining_ticks).toBe(2);
  });
});

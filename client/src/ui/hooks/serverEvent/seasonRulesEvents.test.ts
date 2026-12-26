import { describe, expect, it, vi } from 'vitest';
import { handleSeasonRulesServerEvent } from './seasonRulesEvents';
import type { ServerEventDeps } from './types';

function makeDeps(initialAp: number, initialMaxAp: number) {
  let user: {
    id: number;
    ap: number;
    max_ap: number;
    faction_id: number;
  } | null = {
    id: 1,
    ap: initialAp,
    max_ap: initialMaxAp,
    faction_id: 0,
  };
  const stateRef: {
    current: {
      user: { id: number; ap: number; max_ap: number; faction_id: number } | null;
      season: { season_id: number; ap_config?: Record<string, unknown>; effective_max_ap?: number; endgame_boost_active?: boolean };
    };
  } = {
    current: {
      user,
      season: { season_id: 1, effective_max_ap: initialMaxAp },
    },
  };
  const lastServerApSyncVersionRef = { current: 0 };
  const apVersionRef = { current: 0 };
  const scheduleUserRefresh = vi.fn();
  const syncUserAp = vi.fn((nextAp: number) => {
    if (user) {
      user = { ...user, ap: nextAp };
      stateRef.current = { ...stateRef.current, user };
    }
  });
  const deps = {
    stateRef,
    seasonStatusGenRef: { current: 0 },
    seasonInitializedRef: { current: true },
    replayContextRef: { current: null },
    replayItemQueuedAtRef: { current: 0 },
    lastServerApSyncVersionRef,
    apVersionRef,
    sentActionQueueRef: { current: [] },
    setUser: vi.fn((updater: (prev: typeof user) => typeof user) => {
      user = updater(user);
      stateRef.current = { ...stateRef.current, user };
    }),
    updateSeasonState: vi.fn((updater: (prev: typeof stateRef.current.season) => typeof stateRef.current.season) => {
      stateRef.current = { ...stateRef.current, season: updater(stateRef.current.season) };
    }),
    syncEndgameBoostAndNotify: vi.fn(),
    pushNotification: vi.fn(),
    scheduleUserRefresh,
    syncUserAp,
    scheduleMultiSelectPlan: vi.fn(),
  } as unknown as ServerEventDeps;

  return {
    deps,
    getUser: () => user,
    lastServerApSyncVersionRef,
    scheduleUserRefresh,
    syncUserAp,
  };
}

describe('handleSeasonRulesServerEvent: admin AP cap versioning', () => {
  it('旧ap_synced(900)を保留→上限500切下げ通知→/meで500反映→旧通知解放で900に戻らず、後続の正当なAP更新は適用する', () => {
    const ctx = makeDeps(900, 1000);
    const heldOldApSync = { type: 'ap_synced', ap: 900, ap_version: 5 };

    // 1) 管理者が max_ap を 500 に切下げ（ap_version: 10 付き）
    handleSeasonRulesServerEvent(
      {
        type: 'ap_config_updated',
        ap_config: { initial_ap: 100, max_ap: 500, refill_min: 5, refill_max: 25, endgame_ap_multiplier: 1 },
        effective_max_ap: 500,
        endgame_boost: false,
        ap_version: 10,
      },
      ctx.deps
    );
    expect(ctx.lastServerApSyncVersionRef.current).toBe(10);
    expect(ctx.scheduleUserRefresh).toHaveBeenCalledTimes(1);

    // 2) /me 応答で実残高 500 を反映
    ctx.syncUserAp(500);
    expect(ctx.getUser()?.ap).toBe(500);
    expect(ctx.getUser()?.max_ap).toBe(500);

    // 3) 保留していた旧通知 900 (ap_version: 5) を解放 -> 破棄され 500 を維持
    handleSeasonRulesServerEvent(heldOldApSync, ctx.deps);
    expect(ctx.getUser()?.ap).toBe(500);

    // 4) 後続の正当な AP 更新 (ap_version: 11) は適用される
    handleSeasonRulesServerEvent({ type: 'ap_synced', ap: 515, ap_version: 11 }, ctx.deps);
    expect(ctx.getUser()?.ap).toBe(515);
  });

  it('ブースト解除など ap_version なしの ap_config_updated では上限超過残高を一律クランプしない', () => {
    const ctx = makeDeps(900, 1000);
    handleSeasonRulesServerEvent(
      {
        type: 'ap_config_updated',
        ap_config: { initial_ap: 100, max_ap: 500, refill_min: 5, refill_max: 25, endgame_ap_multiplier: 2 },
        effective_max_ap: 500,
        endgame_boost: false,
      },
      ctx.deps
    );
    expect(ctx.getUser()?.max_ap).toBe(500);
    expect(ctx.getUser()?.ap).toBe(900);
    expect(ctx.scheduleUserRefresh).not.toHaveBeenCalled();
  });
});

describe('handleSeasonRulesServerEvent: hourly_tick clock deduplication', () => {
  it('GET先着で取得済みの同一Tickでは保護残Tickと建国待ちを二重減算せず、次Tickでは正当に減算し、別盤面では誤減算しない', () => {
    let user: Record<string, unknown> = {
      id: 1,
      ap: 100,
      max_ap: 1000,
      faction_id: 0,
      faction_create_cooldown_ticks: 1,
      season_id: 1,
      map_generation: 2,
      clock_ticks: 100,
    };
    let factions: Array<Record<string, unknown>> = [
      {
        id: 1,
        name: 'A',
        color_id: 1,
        leader_user_id: 10,
        leader_name: 'L',
        initial_core_used: 1,
        territory_count: 5,
        core_count: 1,
        member_count: 1,
        protection_remaining_ticks: 20,
        season_id: 1,
        map_generation: 2,
        clock_ticks: 100,
      },
    ];
    const stateRef = {
      current: {
        user,
        factions,
        diplomacy: { wars: [], ceasefire_proposals: [], truces: [], season_id: 1, map_generation: 2, clock_ticks: 100 },
        season: { season_id: 1, game_rules: { point_settlement_interval_ticks: 10 } },
      },
    };
    const listFactionsGenRef = { current: 5 };
    const deps = {
      stateRef,
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: true },
      listFactionsGenRef,
      setUser: vi.fn((updater: (prev: typeof user) => typeof user) => {
        user = updater(user);
        stateRef.current = { ...stateRef.current, user };
      }),
      setFactions: vi.fn((updater: (prev: typeof factions) => typeof factions) => {
        factions = updater(factions);
        stateRef.current = { ...stateRef.current, factions };
      }),
      setDiplomacy: vi.fn(),
      updateSeasonState: vi.fn(),
      syncEndgameBoostAndNotify: vi.fn(),
      pushNotification: vi.fn(),
      addToast: vi.fn(),
      setFactionRefreshSeq: vi.fn(),
      scheduleJitteredMetadataRefresh: vi.fn(),
      refreshEncirclementTicks: vi.fn(),
    } as unknown as ServerEventDeps;

    // 1) 設立保護の残り20 -> GETが先着(clock_ticks=100) -> 同TickのWS(clock_ticks=100)後着: 残数を維持し二重減算しない
    handleSeasonRulesServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 10,
        promoted_cores: 0,
        season_id: 1,
        map_generation: 2,
        clock_ticks: 100,
      },
      deps
    );
    expect(factions[0].protection_remaining_ticks).toBe(20);
    expect(user.faction_create_cooldown_ticks).toBe(1);
    expect(listFactionsGenRef.current).toBe(5);

    // 2) 別盤面世代(map_generation=3)の通知では旧盤面の残Tickを誤減算しない
    handleSeasonRulesServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 11,
        promoted_cores: 0,
        season_id: 1,
        map_generation: 3,
        clock_ticks: 101,
      },
      deps
    );
    expect(factions[0].protection_remaining_ticks).toBe(20);
    expect(user.faction_create_cooldown_ticks).toBe(1);

    // 3) 同一盤面世代の次のTick(clock_ticks=101)では正当に1減算し、旧GET巻き戻し防止の世代が進む
    handleSeasonRulesServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 11,
        promoted_cores: 0,
        season_id: 1,
        map_generation: 2,
        clock_ticks: 101,
      },
      deps
    );
    expect(factions[0].protection_remaining_ticks).toBe(19);
    expect(user.faction_create_cooldown_ticks).toBe(0);
    expect(listFactionsGenRef.current).toBe(6);
  });
});

import { DEFAULT_GAME_RULES } from './admin/adminConfig';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  buildSabDirtyPatchMessage,
  clampUserCooldowns,
  classifyNeutralInstantCoreStatus,
  clearUserFactionMembership,
  decrementUserCooldowns,
  getJoinRequestCooldownRemainingMinutes,
  formatApRefillTooltip,
  lowApRefillTime,
  formatDisconnectDateTime,
  formatPhaseBadgeLabel,
  formatRelativeDisconnectTime,
  formatRemainingDuration,
  loadBoolPref,
  loadMultiSelectTargetLayersPref,
  loadRecentColorsPref,
  MULTI_SELECT_TARGET_LAYERS_KEY,
  removeJoinRequestCooldownFaction,
  removeOutgoingJoinRequestFaction,
  resolveEffectiveOverlayMode,
  resolveNextOverlayMode,
  saveBoolPref,
  saveMultiSelectTargetLayersPref,
  shouldRefreshFactionsForCoreSync,
  syncDocumentTitle,
  USER_DEPENDENT_EVENT_TYPES,
} from './appHelpers';
import { MAX_LAYERS_LIMIT, SeasonStatus, UserProfile } from '../shared/protocol';

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

function makeSeason(overrides: Partial<SeasonStatus> = {}): SeasonStatus {
  return {
    season_id: 1,
    phase: 'active',
    tick_number: 0,
    max_ticks: 100,
    next_tick_unix: 0,
    online_count: 1,
    dev_mode: false,
    board_width: 250, board_height: 250,
    map_params: {
      width: 250, height: 250,
      land_ratio_pct: 40,
      continent_ratio_pct: 80,
      seed: 1,
    },
    size_limits: [],
    game_rules: { ...DEFAULT_GAME_RULES },
    ...overrides,
  };
}

function makeUser(overrides: Partial<UserProfile> = {}): UserProfile {
  return {
    id: 1,
    username: 'tester',
    ap: 50,
    max_ap: 100,
    faction_id: 3,
    faction_allow_auto_paint: true,
    faction_allow_member_recolor: true,
    auto_paint_enabled: true,
    auto_paint_pct: 80,
    auto_paint_mode: 'targeted',
    auto_paint_target_layers: 2,
    auto_paint_targets: { rects: [{ x1: 1, y1: 1, x2: 5, y2: 5 }], cells: [] },
    auto_paint_strategy: 'invade',
    auto_paint_strategy_faction_id: 7,
    permissions: {
      is_leader: false,
      is_vice_leader: true,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    incoming_join_requests: [
      { id: 10, faction_id: 3, user_id: 9, username: 'req', created_at: '2026-11-30T00:00:00Z' },
    ],
    outgoing_join_request_faction_ids: [4, 7],
    ...overrides,
  };
}

describe('appHelpers pure utilities', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('resolveEffectiveOverlayMode falls back diplomacy mode to standard only during timelapse while keeping alliance mode enabled', () => {
    expect(resolveEffectiveOverlayMode(0, false)).toBe(0);
    expect(resolveEffectiveOverlayMode(1, false)).toBe(1);
    expect(resolveEffectiveOverlayMode(2, false)).toBe(2);
    expect(resolveEffectiveOverlayMode(3, false)).toBe(3);
    expect(resolveEffectiveOverlayMode(4, false)).toBe(4);
    expect(resolveEffectiveOverlayMode(5, false)).toBe(5);

    expect(resolveEffectiveOverlayMode(0, true)).toBe(0);
    expect(resolveEffectiveOverlayMode(1, true)).toBe(1);
    expect(resolveEffectiveOverlayMode(2, true)).toBe(2);
    expect(resolveEffectiveOverlayMode(3, true)).toBe(3);
    expect(resolveEffectiveOverlayMode(4, true)).toBe(4);
    expect(resolveEffectiveOverlayMode(5, true)).toBe(0);
    expect(resolveEffectiveOverlayMode(7, true)).toBe(0);
  });

  it('resolveNextOverlayMode allows switching between standard and alliance in timelapse while preserving live diplomacy', () => {
    // タイムラプス中: 標準 <-> 同盟(4) を切り替えられる
    expect(resolveNextOverlayMode(0, 4, true)).toBe(4);
    expect(resolveNextOverlayMode(4, 0, true)).toBe(0);
    // タイムラプス中: 外交(5)・開発度(7)モードは選択不可
    expect(resolveNextOverlayMode(0, 5, true)).toBe(0);
    expect(resolveNextOverlayMode(4, 5, true)).toBe(4);
    expect(resolveNextOverlayMode(0, 7, true)).toBe(0);
    // ライブ外交(5)表示でタイムラプスに入った直後 (表示上は標準) に標準を選んでも外交を維持し、再生終了時に復帰できる
    expect(resolveNextOverlayMode(5, 0, true)).toBe(5);
    expect(resolveEffectiveOverlayMode(resolveNextOverlayMode(5, 0, true), false)).toBe(5);
    // ライブ外交状態から明示的に同盟(4)を選んだ後は標準に戻せる
    expect(resolveNextOverlayMode(5, 4, true)).toBe(4);
    expect(resolveNextOverlayMode(4, 0, true)).toBe(0);
    // 通常モードでは制限しない
    expect(resolveNextOverlayMode(5, 0, false)).toBe(0);
    expect(resolveNextOverlayMode(0, 5, false)).toBe(5);
  });

  it('formatRemainingDuration and formatPhaseBadgeLabel format remaining time', () => {
    expect(formatRemainingDuration(-5)).toBe('00:00');
    expect(formatRemainingDuration(0)).toBe('00:00');
    expect(formatRemainingDuration(30)).toBe('00:30');
    expect(formatRemainingDuration(90)).toBe('01:30');
    expect(formatRemainingDuration(23 * 60 + 59)).toBe('23:59');
    expect(formatRemainingDuration(24 * 60)).toBe('1日 00:00');
    expect(formatRemainingDuration(50 * 60)).toBe('2日 02:00');
    expect(formatRemainingDuration(7 * 24 * 60 + 30)).toBe('7日 00:30');

    expect(formatPhaseBadgeLabel(makeSeason({ phase: 'preparation' }))).toBe('準備フェーズ');
    expect(
      formatPhaseBadgeLabel(makeSeason({ phase: 'preparation', next_season_start_unix: null }))
    ).toBe('準備フェーズ');
    const prepStartUnix = 2_000_000;
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix - 43_200
      )
    ).toBe('準備フェーズ (開始まで 12:00)');
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix - 3_601
      )
    ).toBe('準備フェーズ (開始まで 01:01)');
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix - 1
      )
    ).toBe('準備フェーズ (開始まで 00:01)');
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix
      )
    ).toBe('準備フェーズ (開始まで 00:00)');
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix + 60
      )
    ).toBe('準備フェーズ (開始まで 00:00)');
    expect(
      formatPhaseBadgeLabel(
        makeSeason({ phase: 'preparation', next_season_start_unix: prepStartUnix }),
        prepStartUnix - 90_000
      )
    ).toBe('準備フェーズ (開始まで 1日 01:00)');
    expect(formatPhaseBadgeLabel(makeSeason({ phase: 'frozen' }))).toBe('凍結・結果発表');

    // season_end_unix 未設定時のフォールバック（複数週設定でもキャップしない）
    // 残100 Tick × 5分 = 08:20
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 0, max_ticks: 100 }))).toBe(
      '開催中 (残り 08:20)'
    );
    // 残1 Tick × 5分 = 00:05
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 99, max_ticks: 100 }))).toBe(
      '開催中 (残り 00:05)'
    );
    // 残3 Tick × 5分 = 00:15
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 97, max_ticks: 100 }))).toBe(
      '開催中 (残り 00:15)'
    );
    // max_ticks に到達済み
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 100, max_ticks: 100 }))).toBe(
      '開催中 (残り 00:00)'
    );
    // 5分 × 1200 Tick（残1140Tick = 95時間 = 3日 23:00）
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 60, max_ticks: 1200 }))).toBe(
      '開催中 (残り 3日 23:00)'
    );
    // 複数週設定 (5分 × 2400 Tick、残2340Tick = 195時間 = 8日 03:00) もキャップせず表示する
    expect(formatPhaseBadgeLabel(makeSeason({ tick_number: 60, max_ticks: 2400 }))).toBe(
      '開催中 (残り 8日 03:00)'
    );

    // season_end_unix 指定時（1分単位リアルタイムカウントダウン・秒端数は切り上げ）
    const endUnix = 2_000_000;
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 172_800)
    ).toBe('開催中 (残り 2日 00:00)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 172_799)
    ).toBe('開催中 (残り 2日 00:00)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 172_740)
    ).toBe('開催中 (残り 1日 23:59)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 3_601)
    ).toBe('開催中 (残り 01:01)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 60)
    ).toBe('開催中 (残り 00:01)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 1)
    ).toBe('開催中 (残り 00:01)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix)
    ).toBe('開催中 (残り 00:00)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix + 120)
    ).toBe('開催中 (残り 00:00)');
    expect(
      formatPhaseBadgeLabel(makeSeason({ season_end_unix: endUnix }), endUnix - 360_000)
    ).toBe('開催中 (残り 4日 04:00)');
  });

  it('APが上限の2割以下で次回の補充が確定した場合だけ時刻を返す', () => {
    const ap_config = {
      initial_ap: 30, max_ap: 100, refill_min: 6, refill_max: 12,
      endgame_threshold_pct: 20, endgame_ap_multiplier: 2,
    };
    const season = makeSeason({ next_tick_unix: 101, ap_config });
    expect(lowApRefillTime(season, 20, 100, 100)).toBe(101);
    expect(lowApRefillTime(season, 21, 100, 100)).toBeNull();
    const invalid: Partial<SeasonStatus>[] = [
      { phase: 'frozen' }, { next_tick_unix: 100 }, { next_tick_unix: NaN },
      { season_end_unix: 101 }, { tick_number: 99 }, { ap_config: undefined },
      { ap_config: { ...ap_config, refill_min: 0 } },
    ];
    for (const change of invalid) {
      expect(lowApRefillTime({ ...season, ...change }, 0, 100, 100)).toBeNull();
    }
  });

  it('formatApRefillTooltip handles missing ap_config, ranged, fixed, and endgame boost', () => {
    expect(formatApRefillTooltip(makeSeason({ ap_config: undefined }), 120)).toBe(
      '定期補充（上限 120）'
    );

    const apConfig = {
      initial_ap: 30,
      max_ap: 100,
      refill_min: 6,
      refill_max: 12,
      endgame_threshold_pct: 20,
      endgame_ap_multiplier: 2,
    };
    expect(formatApRefillTooltip(makeSeason({ ap_config: apConfig }), 100)).toBe(
      '毎Tick（5分ごと）に 6〜12 AP付与（上限 100）'
    );
    expect(
      formatApRefillTooltip(
        makeSeason({
          ap_config: { ...apConfig, refill_min: 10, refill_max: 10 },
          endgame_boost_active: true,
        }),
        100
      )
    ).toBe('毎Tick（5分ごと）に 20 AP付与（上限 100）（終盤ブースト ×2倍適用中）');

    expect(
      formatApRefillTooltip(
        makeSeason({
          ap_config: { ...apConfig, max_ap: 9999, refill_min: 500, refill_max: 1500 },
        }),
        9999,
        1623
      )
    ).toBe('保有 1,623 / 上限 9,999 AP・毎Tick（5分ごと）に 500〜1500 AP付与（上限 9999）');
  });

  it('clearUserFactionMembership and removeOutgoingJoinRequestFaction update state immutably', () => {
    const user = makeUser();
    const cleared = clearUserFactionMembership(user);
    expect(cleared).not.toBe(user);
    expect(user.faction_id).toBe(3); // 元のオブジェクトは破壊しない
    expect(cleared.faction_id).toBe(0);
    expect(cleared.auto_paint_enabled).toBe(false);
    expect(cleared.auto_paint_mode).toBe('all');
    expect(cleared.auto_paint_targets).toEqual({ rects: [], cells: [] });
    expect(cleared.auto_paint_strategy).toBe('default');
    expect(cleared.auto_paint_strategy_faction_id).toBe(0);
    expect(cleared.permissions.can_recolor).toBe(false);
    expect(cleared.incoming_join_requests).toEqual([]);

    const unchanged = removeOutgoingJoinRequestFaction(user, 999);
    expect(unchanged).toBe(user);

    const removed = removeOutgoingJoinRequestFaction(user, 4);
    expect(removed).not.toBe(user);
    expect(removed.outgoing_join_request_faction_ids).toEqual([7]);
  });

  it('cooldown helper functions remove, decrement, clamp, and format remaining minutes immutably', () => {
    const nowMs = 1_700_000_000_000;
    const nowSec = Math.floor(nowMs / 1000);
    expect(getJoinRequestCooldownRemainingMinutes(undefined, nowMs)).toBe(0);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec, nowMs)).toBe(0);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec - 10, nowMs)).toBe(0);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec + 1, nowMs)).toBe(1);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec + 60, nowMs)).toBe(1);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec + 61, nowMs)).toBe(2);
    expect(getJoinRequestCooldownRemainingMinutes(nowSec + 3600, nowMs)).toBe(60);

    const user = makeUser({
      faction_create_cooldown_ticks: 5,
      join_request_cooldowns: { '10': nowSec + 600, '20': nowSec + 3600 },
    });

    expect(removeJoinRequestCooldownFaction(user, 999)).toBe(user);
    const afterRemove = removeJoinRequestCooldownFaction(user, 10);
    expect(afterRemove).not.toBe(user);
    expect(afterRemove.join_request_cooldowns).toEqual({ '20': nowSec + 3600 });
    expect(user.join_request_cooldowns).toEqual({ '10': nowSec + 600, '20': nowSec + 3600 });

    const afterDec = decrementUserCooldowns(user);
    expect(afterDec).not.toBe(user);
    expect(afterDec.faction_create_cooldown_ticks).toBe(4);
    expect(afterDec.join_request_cooldowns).toEqual({ '10': nowSec + 600, '20': nowSec + 3600 });

    const noCdUser = makeUser({ faction_create_cooldown_ticks: 0, join_request_cooldowns: {} });
    expect(decrementUserCooldowns(noCdUser)).toBe(noCdUser);

    const afterClamp = clampUserCooldowns(user, 3);
    expect(afterClamp.faction_create_cooldown_ticks).toBe(3);
    expect(afterClamp.join_request_cooldowns).toEqual({ '10': nowSec + 600, '20': nowSec + 3600 });

    const afterZero = clampUserCooldowns(user, 0);
    expect(afterZero.faction_create_cooldown_ticks).toBe(0);
    expect(afterZero.join_request_cooldowns).toEqual({ '10': nowSec + 600, '20': nowSec + 3600 });
    expect(clampUserCooldowns(afterZero, 10)).toBe(afterZero);
  });

  it('localStorage preference helpers validate input bounds and recover from storage failures', () => {
    const storage = createMemoryStorage();
    vi.stubGlobal('localStorage', storage);

    expect(loadBoolPref('flag', true)).toBe(true);
    saveBoolPref('flag', false);
    expect(loadBoolPref('flag', true)).toBe(false);
    saveBoolPref('flag', true);
    expect(loadBoolPref('flag', false)).toBe(true);

    storage.setItem(
      'seiryokuzu_recent_colors',
      JSON.stringify([0, 63, -1, 64, 1.5, 'x', 2, 3, 4, 5, 6, 7, 8, 9])
    );
    expect(loadRecentColorsPref()).toEqual([0, 63, 64, 2, 3, 4, 5, 6]);

    storage.setItem('seiryokuzu_recent_colors', '{invalid');
    expect(loadRecentColorsPref()).toEqual([]);

    vi.stubGlobal('localStorage', {
      getItem() {
        throw new Error('blocked');
      },
      setItem() {
        throw new Error('blocked');
      },
    });
    expect(loadBoolPref('flag', true)).toBe(true);
    expect(() => saveBoolPref('flag', false)).not.toThrow();
    expect(loadRecentColorsPref()).toEqual([]);
  });

  it('multi-select target layers preference persists valid values and falls back safely', () => {
    const storage = createMemoryStorage();
    vi.stubGlobal('localStorage', storage);

    expect(loadMultiSelectTargetLayersPref()).toBeNull();

    saveMultiSelectTargetLayersPref(1);
    expect(loadMultiSelectTargetLayersPref()).toBe(1);

    saveMultiSelectTargetLayersPref(5);
    expect(loadMultiSelectTargetLayersPref()).toBe(5);

    saveMultiSelectTargetLayersPref(MAX_LAYERS_LIMIT);
    expect(loadMultiSelectTargetLayersPref()).toBe(MAX_LAYERS_LIMIT);

    saveMultiSelectTargetLayersPref(null);
    expect(storage.getItem(MULTI_SELECT_TARGET_LAYERS_KEY)).toBeNull();
    expect(loadMultiSelectTargetLayersPref()).toBeNull();

    for (const invalid of ['0', '-1', '1.5', 'abc', '5px', String(MAX_LAYERS_LIMIT + 1)]) {
      storage.setItem(MULTI_SELECT_TARGET_LAYERS_KEY, invalid);
      expect(loadMultiSelectTargetLayersPref()).toBeNull();
    }

    vi.stubGlobal('localStorage', {
      getItem() {
        throw new Error('blocked');
      },
      setItem() {
        throw new Error('blocked');
      },
      removeItem() {
        throw new Error('blocked');
      },
    });
    expect(loadMultiSelectTargetLayersPref()).toBeNull();
    expect(() => saveMultiSelectTargetLayersPref(3)).not.toThrow();
    expect(() => saveMultiSelectTargetLayersPref(null)).not.toThrow();
  });

  it('formatRelativeDisconnectTime and formatDisconnectDateTime handle boundaries', () => {
    const now = Math.floor(new Date(2026, 10, 30, 12, 0, 0).getTime() / 1000);
    expect(formatRelativeDisconnectTime(null, now)).toBe('—');
    expect(formatRelativeDisconnectTime(undefined, now)).toBe('—');
    expect(formatRelativeDisconnectTime(Number.NaN, now)).toBe('—');

    expect(formatRelativeDisconnectTime(now + 10, now)).toBe('たった今');
    expect(formatRelativeDisconnectTime(now, now)).toBe('たった今');
    expect(formatRelativeDisconnectTime(now - 59, now)).toBe('たった今');
    expect(formatRelativeDisconnectTime(now - 60, now)).toBe('1分前');
    expect(formatRelativeDisconnectTime(now - 3599, now)).toBe('59分前');
    expect(formatRelativeDisconnectTime(now - 3600, now)).toBe('1時間前');
    expect(formatRelativeDisconnectTime(now - 86399, now)).toBe('23時間前');
    expect(formatRelativeDisconnectTime(now - 86400, now)).toBe('1日前');
    expect(formatRelativeDisconnectTime(now - 86400 * 29, now)).toBe('29日前');

    // 30日以上前（同年なら M/D、異年なら YYYY/M/D）
    const sameYear = Math.floor(new Date(2026, 9, 15, 10, 0, 0).getTime() / 1000);
    expect(formatRelativeDisconnectTime(sameYear, now)).toBe('10/15');
    const prevYear = Math.floor(new Date(2025, 11, 20, 10, 0, 0).getTime() / 1000);
    expect(formatRelativeDisconnectTime(prevYear, now)).toBe('2025/12/20');

    expect(formatDisconnectDateTime(null)).toBe('切断履歴なし');
    expect(formatDisconnectDateTime(undefined)).toBe('切断履歴なし');
    expect(formatDisconnectDateTime(sameYear)).toMatch(/2026/);
  });

  it('shouldRefreshFactionsForCoreSync refreshes only when faction has quota and is affected', () => {
    expect(shouldRefreshFactionsForCoreSync(0, 10, [1])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 0, [1])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 10, [])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 10, [2, 3])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 10, [2, 1])).toBe(true);
    expect(shouldRefreshFactionsForCoreSync(1, 10, null)).toBe(true);
    expect(shouldRefreshFactionsForCoreSync(1, 10, undefined)).toBe(true);
    // 自勢力の枠が0でも、追跡対象の支援先が差分に含まれれば再取得する
    expect(shouldRefreshFactionsForCoreSync(1, 0, [3], [3])).toBe(true);
    expect(shouldRefreshFactionsForCoreSync(1, 0, [2], [3])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 0, [], [3])).toBe(false);
    expect(shouldRefreshFactionsForCoreSync(1, 0, null, [3])).toBe(true);
    expect(shouldRefreshFactionsForCoreSync(0, 0, [3], [3])).toBe(false);
  });

  it('classifyNeutralInstantCoreStatus classifies instant-core eligibility consistently with server', () => {
    const baseInfo = {
      terrain: 1,
      factionId: 0,
      isEnclave: false,
      adjacentCore: true,
      oldCoreFaction: 0,
      oldCoreTtl: 0,
    };
    const baseParams = {
      actionMode: 0 as const,
      phase: 'active' as const,
      myFactionId: 1,
      myCoreCount: 1,
      initialCoreRemaining: 10,
      info: baseInfo,
    };

    // 中核隣接空き地（枠残存）
    expect(classifyNeutralInstantCoreStatus(baseParams)).toEqual({
      kind: 'instant_core',
      remaining: 10,
    });

    // 中核0状態（飛び地でも最初の空き地なら即時中核化）
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        myCoreCount: 0,
        info: { ...baseInfo, isEnclave: true, adjacentCore: false },
      })
    ).toEqual({ kind: 'instant_core', remaining: 10 });

    // 自勢力の旧中核復活は枠0でも優先して中核復活
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: { ...baseInfo, adjacentCore: false, oldCoreFaction: 1, oldCoreTtl: 4 },
      })
    ).toEqual({ kind: 'reclaim_old_core' });

    // 第三勢力の旧中核履歴が残る空き地は初期中核対象外
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        info: { ...baseInfo, oldCoreFaction: 2, oldCoreTtl: 3 },
      })
    ).toEqual({ kind: 'blocked_other_old_core' });

    // 非中核隣接の空き地（非飛び地）は初期中核対象外
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        info: { ...baseInfo, adjacentCore: false, isEnclave: false },
      })
    ).toEqual({ kind: 'blocked_not_adjacent_core' });

    // 飛び地（中核あり）は既存の飛び地バッジで説明するため none
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        info: { ...baseInfo, adjacentCore: false, isEnclave: true },
      })
    ).toEqual({ kind: 'none' });

    // 初期中核枠残数0・色変更モード・非アクティブ・海・占有地は none
    expect(
      classifyNeutralInstantCoreStatus({ ...baseParams, initialCoreRemaining: 0 })
    ).toEqual({ kind: 'none' });
    expect(
      classifyNeutralInstantCoreStatus({ ...baseParams, actionMode: 1 })
    ).toEqual({ kind: 'none' });
    expect(
      classifyNeutralInstantCoreStatus({ ...baseParams, phase: 'frozen' })
    ).toEqual({ kind: 'none' });
    expect(
      classifyNeutralInstantCoreStatus({ ...baseParams, info: { ...baseInfo, terrain: 0 } })
    ).toEqual({ kind: 'none' });
    expect(
      classifyNeutralInstantCoreStatus({ ...baseParams, info: { ...baseInfo, factionId: 2 } })
    ).toEqual({ kind: 'none' });

    // 敵占領下の非中核セルに自勢力の旧中核履歴が残っている場合は中核復活
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: {
          ...baseInfo,
          factionId: 2,
          isCore: false,
          adjacentCore: false,
          oldCoreFaction: 1,
          oldCoreTtl: 4,
        },
      })
    ).toEqual({ kind: 'reclaim_old_core' });

    // 敵が既に中核化済み、または自勢力所有のセルは中核復活バッジ対象外
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        info: { ...baseInfo, factionId: 2, isCore: true, oldCoreFaction: 1, oldCoreTtl: 4 },
      })
    ).toEqual({ kind: 'none' });
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        info: { ...baseInfo, factionId: 1, isCore: false, oldCoreFaction: 1, oldCoreTtl: 4 },
      })
    ).toEqual({ kind: 'none' });

    // 同盟支援経由で奪還する場合: 取得予定勢力 (supportOwner) と旧中核の勢力を照合する
    // 1) 同盟国B(3)経由で敵C(2)が持つBの旧中核を奪還 -> Bの中核復活
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: {
          ...baseInfo,
          factionId: 2,
          isCore: false,
          adjacentCore: false,
          oldCoreFaction: 3,
          oldCoreTtl: 4,
          supportOwner: 3,
        },
      })
    ).toEqual({ kind: 'reclaim_old_core', ownerFactionId: 3 });

    // 2) 同盟国B(3)経由で敵C(2)が持つ操作者A(1)の旧中核を奪還 -> 取得予定はBなので復活しない
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: {
          ...baseInfo,
          factionId: 2,
          isCore: false,
          adjacentCore: false,
          oldCoreFaction: 1,
          oldCoreTtl: 4,
          supportOwner: 3,
        },
      })
    ).toEqual({ kind: 'none' });

    // 3) 支援OFF / 自勢力港・自領隣接 (supportOwner未指定) で敵C(2)が持つB(3)の旧中核を奪還 -> 復活しない
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: {
          ...baseInfo,
          factionId: 2,
          isCore: false,
          adjacentCore: false,
          oldCoreFaction: 3,
          oldCoreTtl: 4,
        },
      })
    ).toEqual({ kind: 'none' });

    // 4) 支援OFF / 自勢力港・自領隣接 (supportOwner未指定) で操作者A(1)の旧中核を奪還 -> 自勢力の中核復活
    expect(
      classifyNeutralInstantCoreStatus({
        ...baseParams,
        initialCoreRemaining: 0,
        info: {
          ...baseInfo,
          factionId: 2,
          isCore: false,
          adjacentCore: false,
          oldCoreFaction: 1,
          oldCoreTtl: 4,
        },
      })
    ).toEqual({ kind: 'reclaim_old_core' });
  });

  it('buildSabDirtyPatchMessage は SAB モードで dirtyCells 省略時も無効化用メッセージを返す', () => {
    const buf = new ArrayBuffer(12);
    expect(buildSabDirtyPatchMessage(false, 250, buf, 4)).toEqual({
      type: 'patchSabDirty',
      boardWidth: 250,
      boardHeight: 250,
      dirtyCells: buf,
      writtenSeq: 4,
    });
    expect(buildSabDirtyPatchMessage(false, 1000, buf, 6, 500)).toEqual({
      type: 'patchSabDirty',
      boardWidth: 1000,
      boardHeight: 500,
      dirtyCells: buf,
      writtenSeq: 6,
    });
    expect(buildSabDirtyPatchMessage(false, 250, undefined, undefined)).toBeNull();

    const invalidateMsg = buildSabDirtyPatchMessage(true, 1000, undefined, undefined, 500);
    expect(invalidateMsg).not.toBeNull();
    expect(invalidateMsg?.boardWidth).toBe(1000);
    expect(invalidateMsg?.boardHeight).toBe(500);
    expect(invalidateMsg?.dirtyCells.byteLength).toBe(0);
    expect(invalidateMsg?.writtenSeq).toBeUndefined();
  });

  it('USER_DEPENDENT_EVENT_TYPES に停戦・割譲の取り下げを含むユーザー依存イベントが登録されている', () => {
    expect(USER_DEPENDENT_EVENT_TYPES.has('alliance_invited')).toBe(true);
    expect(USER_DEPENDENT_EVENT_TYPES.has('ceasefire_proposed')).toBe(true);
    expect(USER_DEPENDENT_EVENT_TYPES.has('ceasefire_scheduled')).toBe(true);
    expect(USER_DEPENDENT_EVENT_TYPES.has('ceasefire_rejected')).toBe(true);
    expect(USER_DEPENDENT_EVENT_TYPES.has('ceasefire_cancelled')).toBe(true);
    expect(USER_DEPENDENT_EVENT_TYPES.has('cession_cancelled')).toBe(true);
  });

  it('syncDocumentTitle は document.title と apple/og メタタグをゲームタイトルへ同期する', () => {
    const appleMeta = { content: '' };
    const ogMeta = { content: '' };
    const fakeDoc = {
      title: '',
      querySelector: (selector: string) => {
        if (selector === 'meta[name="apple-mobile-web-app-title"]') return appleMeta;
        if (selector === 'meta[property="og:title"]') return ogMeta;
        return null;
      },
    };
    vi.stubGlobal('document', fakeDoc);

    syncDocumentTitle('カスタム勢力図');
    expect(fakeDoc.title).toBe('カスタム勢力図');
    expect(appleMeta.content).toBe('カスタム勢力図');
    expect(ogMeta.content).toBe('カスタム勢力図');

    syncDocumentTitle('カスタム勢力図', '管理者コンソール');
    expect(fakeDoc.title).toBe('カスタム勢力図 — 管理者コンソール');
    expect(appleMeta.content).toBe('カスタム勢力図');
    expect(ogMeta.content).toBe('カスタム勢力図');

    syncDocumentTitle('   ');
    expect(fakeDoc.title).toBe('勢力図');
    expect(appleMeta.content).toBe('勢力図');
    expect(ogMeta.content).toBe('勢力図');
  });
});

import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import type { AdminStatus, GameRulesConfig } from '../../shared/protocol';
import { DEFAULT_AP_CONFIG, DEFAULT_COST_CONFIG, DEFAULT_GAME_RULES } from './adminConfig';
import { createAdminRuleActions } from './adminRuleActions';

function makeRules(overrides: Partial<GameRulesConfig> = {}): GameRulesConfig {
  return { ...DEFAULT_GAME_RULES, ...overrides };
}

function makeStatus(gameRules: GameRulesConfig): AdminStatus {
  return {
    logout_id: 'session-1',
    game_rules: gameRules,
  } as AdminStatus;
}

describe('createAdminRuleActions (timelapse_retention polling & conflict)', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('別タブで保持上限変更→15秒ポーリング後に日程のみ保存しても保持上限を維持し巻き戻さない', async () => {
    // 初期ロード時は retention=3。その後別タブが 10 に変更し、15秒ポーリングで status のみ 10 に更新された状態
    let currentGameRules = makeRules({ timelapse_retention: 3, season_start_day: 5 });
    let currentStatus: AdminStatus | null = makeStatus(makeRules({ timelapse_retention: 10, season_start_day: 1 }));
    const rulesBaseRef = { current: makeRules({ timelapse_retention: 3, season_start_day: 1 }) };
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };

    const listSeasonsSpy = vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [] });
    const updateSpy = vi.spyOn(api, 'adminUpdateRulesConfig').mockImplementation(
      async (payload, _confirmedIds, _explicitMaxTicks, retentionGuard) => {
        const changes = 'changes' in payload ? payload.changes : payload;
        const savedRules: GameRulesConfig = {
          ...makeRules({ timelapse_retention: 10, season_start_day: 1 }),
          ...changes,
          timelapse_retention: retentionGuard?.preserveTimelapseRetention
            ? 10
            : (changes.timelapse_retention ?? 10),
        };
        return { ok: true, game_rules: savedRules };
      }
    );
    vi.spyOn(api, 'adminMe').mockResolvedValue(
      makeStatus(makeRules({ timelapse_retention: 10, season_start_day: 5 }))
    );

    const actions = createAdminRuleActions({
      apConfig: DEFAULT_AP_CONFIG,
      costConfig: DEFAULT_COST_CONFIG,
      gameRules: currentGameRules,
      rulesBaseRef,
      busyRef,
      statusGenRef,
      isCurrent: (gen) => gen === statusGenRef.current,
      clearAdminSession: vi.fn(),
      matchesSession: () => true,
      beginBusy: () => {
        busyRef.current = true;
        return true;
      },
      endBusy: () => {
        busyRef.current = false;
      },
      setApConfig: vi.fn(),
      setCostConfig: vi.fn(),
      setGameRules: (updater) => {
        currentGameRules = typeof updater === 'function' ? updater(currentGameRules) : updater;
      },
      setStatus: (updater) => {
        currentStatus = typeof updater === 'function' ? updater(currentStatus) : updater;
      },
      setNotice: vi.fn(),
      setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });

    await actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'schedule');

    expect(listSeasonsSpy).not.toHaveBeenCalled();
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith(
      {
        changes: { season_start_day: 5 },
        base: { season_start_day: 1 },
      },
      [],
      false,
      { preserveTimelapseRetention: true }
    );
    expect(currentGameRules.timelapse_retention).toBe(10);
    expect(rulesBaseRef.current.timelapse_retention).toBe(10);
    expect(currentStatus?.game_rules?.timelapse_retention).toBe(10);
  });

  it('別タブで保持上限変更→15秒ポーリング後に保持上限を編集して保存すると、ポーリング最新値ではなく編集元の値で競合判定する', async () => {
    // 初期ロード時は retention=3。別タブが 10 に変更→ポーリングで status=10 になった後、ユーザーが 3→4 に編集
    const currentGameRules = makeRules({ timelapse_retention: 4, season_start_day: 5 });
    const rulesBaseRef = { current: makeRules({ timelapse_retention: 3, season_start_day: 1 }) };
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };
    const setNotice = vi.fn();

    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [] });
    const updateSpy = vi
      .spyOn(api, 'adminUpdateRulesConfig')
      .mockRejectedValue(new Error('タイムラプスの保存上限が別の画面で変更されました'));

    const actions = createAdminRuleActions({
      apConfig: DEFAULT_AP_CONFIG,
      costConfig: DEFAULT_COST_CONFIG,
      gameRules: currentGameRules,
      rulesBaseRef,
      busyRef,
      statusGenRef,
      isCurrent: (gen) => gen === statusGenRef.current,
      clearAdminSession: vi.fn(),
      matchesSession: () => true,
      beginBusy: () => {
        busyRef.current = true;
        return true;
      },
      endBusy: () => {
        busyRef.current = false;
      },
      setApConfig: vi.fn(),
      setCostConfig: vi.fn(),
      setGameRules: vi.fn(),
      setStatus: vi.fn(),
      setNotice,
      setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });

    await actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'schedule');

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith(
      {
        changes: { season_start_day: 5, timelapse_retention: 4 },
        base: { season_start_day: 1, timelapse_retention: 3 },
      },
      [],
      false,
      { expectedTimelapseRetention: 3 }
    );
    expect(setNotice).toHaveBeenCalledWith({
      target: 'schedule',
      text: 'タイムラプスの保存上限が別の画面で変更されました',
      kind: 'err',
    });
    expect(rulesBaseRef.current.timelapse_retention).toBe(3);
  });

  it('一括保存ではAP・コストの編集元との差分パッチを送り、未編集項目は空パッチで最新値を維持する', async () => {
    const setNotice = vi.fn();
    const apBaseRef = { current: { ...DEFAULT_AP_CONFIG, max_ap: 100 } };
    const costBaseRef = { current: { ...DEFAULT_COST_CONFIG, claim_cost: 1 } };
    const rulesBaseRef = { current: makeRules({ ceasefire_duration_ticks: 6 }) };
    const draftRules = makeRules({ ceasefire_duration_ticks: 12 });
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };
    const setApConfig = vi.fn();
    const setCostConfig = vi.fn();

    const serverAp = { ...DEFAULT_AP_CONFIG, max_ap: 200 };
    const serverCost = { ...DEFAULT_COST_CONFIG, claim_cost: 2 };
    const serverRules = makeRules({ ceasefire_duration_ticks: 12 });
    const updateAllSpy = vi.spyOn(api, 'adminUpdateAllConfig').mockResolvedValue({
      ok: true,
      ap_config: serverAp,
      effective_max_ap: 200,
      cost_config: serverCost,
      game_rules: serverRules,
    });
    vi.spyOn(api, 'adminMe').mockResolvedValue({
      ok: true,
      ap_config: serverAp,
      cost_config: serverCost,
      game_rules: serverRules,
    } as never);

    const actions = createAdminRuleActions({
      apConfig: { ...DEFAULT_AP_CONFIG, max_ap: 100 },
      costConfig: { ...DEFAULT_COST_CONFIG, claim_cost: 1 },
      gameRules: draftRules,
      apBaseRef,
      costBaseRef,
      rulesBaseRef,
      busyRef,
      statusGenRef,
      isCurrent: (gen) => gen === statusGenRef.current,
      clearAdminSession: vi.fn(),
      matchesSession: () => true,
      beginBusy: () => {
        busyRef.current = true;
        return true;
      },
      endBusy: () => {
        busyRef.current = false;
      },
      setApConfig,
      setCostConfig,
      setGameRules: vi.fn(),
      setStatus: vi.fn(),
      setNotice,
      setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });

    await actions.handleSaveAllRules();

    expect(setNotice).toHaveBeenLastCalledWith(expect.objectContaining({ target: 'all', kind: 'ok' }));
    expect(updateAllSpy).toHaveBeenCalledTimes(1);
    expect(updateAllSpy.mock.calls[0]?.[0]).toMatchObject({
      ap_config_patch: { changes: {}, base: {} },
      cost_config_patch: { changes: {}, base: {} },
      game_rules_patch: {
        changes: { ceasefire_duration_ticks: 12 },
        base: { ceasefire_duration_ticks: 6 },
      },
    });
    expect(updateAllSpy.mock.calls[0]?.[3]).toEqual({ preserveTimelapseRetention: true });
    expect(apBaseRef.current.max_ap).toBe(200);
    expect(costBaseRef.current.claim_cost).toBe(2);
  });

  it('別タブがmax_ticks変更後に未送信のTick下書きを残したまま保持数だけ保存しても編集元を維持し後続Tick保存で409になる', async () => {
    // 初期ロード時は max_ticks=100, retention=3。ユーザーが max_ticks=120 と retention=5 を編集中に
    // 別タブがサーバー側で max_ticks=150 に変更した状態
    let serverMaxTicks = 150;
    let currentGameRules = makeRules({ max_ticks: 120, timelapse_retention: 5 });
    const rulesBaseRef = { current: makeRules({ max_ticks: 100, timelapse_retention: 3 }) };
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };
    const setNotice = vi.fn();

    vi.spyOn(api, 'listTimelapseSeasons').mockResolvedValue({ seasons: [] });
    const updateSpy = vi.spyOn(api, 'adminUpdateRulesConfig').mockImplementation(
      async (payload) => {
        const changes = 'changes' in payload ? payload.changes : payload;
        const base = 'base' in payload ? payload.base : {};
        if (changes.max_ticks !== undefined) {
          if (base.max_ticks !== serverMaxTicks) {
            throw new Error('409: 設定が別の画面で変更されました');
          }
          serverMaxTicks = changes.max_ticks;
        }
        return {
          ok: true,
          game_rules: makeRules({
            max_ticks: serverMaxTicks,
            timelapse_retention: changes.timelapse_retention ?? 5,
          }),
        };
      }
    );
    vi.spyOn(api, 'adminMe').mockResolvedValue(
      makeStatus(makeRules({ max_ticks: serverMaxTicks, timelapse_retention: 5 }))
    );

    const buildActions = () =>
      createAdminRuleActions({
        apConfig: DEFAULT_AP_CONFIG,
        costConfig: DEFAULT_COST_CONFIG,
        gameRules: currentGameRules,
        rulesBaseRef,
        busyRef,
        statusGenRef,
        isCurrent: (gen) => gen === statusGenRef.current,
        clearAdminSession: vi.fn(),
        matchesSession: () => true,
        beginBusy: () => {
          busyRef.current = true;
          return true;
        },
        endBusy: () => {
          busyRef.current = false;
        },
        setApConfig: vi.fn(),
        setCostConfig: vi.fn(),
        setGameRules: (updater) => {
          currentGameRules = typeof updater === 'function' ? updater(currentGameRules) : updater;
        },
        setStatus: vi.fn(),
        setNotice,
        setSeedInitialAp: vi.fn(),
        loadDebugAccounts: vi.fn(async () => {}),
      });

    // 1) 保持数(schedule)だけを保存
    await buildActions().handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'schedule');
    expect(currentGameRules.timelapse_retention).toBe(5);
    expect(rulesBaseRef.current.timelapse_retention).toBe(5);
    // 未送信の max_ticks 下書きと編集元の両方が維持されていること
    expect(currentGameRules.max_ticks).toBe(120);
    expect(rulesBaseRef.current.max_ticks).toBe(100);

    // 2) 続けて Tick 下書きを保存すると、編集元 base.max_ticks=100 で送信され 409 で拒否されること
    await buildActions().handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'tick');
    expect(updateSpy).toHaveBeenCalledTimes(2);
    expect(updateSpy.mock.calls[1]?.[0]).toEqual({
      changes: { max_ticks: 120 },
      base: { max_ticks: 100 },
    });
    expect(serverMaxTicks).toBe(150);
    expect(setNotice).toHaveBeenLastCalledWith({
      target: 'tick',
      text: '409: 設定が別の画面で変更されました',
      kind: 'err',
    });
  });

  it('max_ticksが未編集のまま日程保存した場合は下書きと編集元の両方がサーバーの自動追従値へ更新される', async () => {
    let currentGameRules = makeRules({ max_ticks: 100, season_months: 2 });
    const rulesBaseRef = { current: makeRules({ max_ticks: 100, season_months: 1 }) };
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };

    vi.spyOn(api, 'adminUpdateRulesConfig').mockResolvedValue({
      ok: true,
      game_rules: makeRules({ max_ticks: 200, season_months: 2 }),
    });
    vi.spyOn(api, 'adminMe').mockResolvedValue(
      makeStatus(makeRules({ max_ticks: 200, season_months: 2 }))
    );

    const actions = createAdminRuleActions({
      apConfig: DEFAULT_AP_CONFIG,
      costConfig: DEFAULT_COST_CONFIG,
      gameRules: currentGameRules,
      rulesBaseRef,
      busyRef,
      statusGenRef,
      isCurrent: (gen) => gen === statusGenRef.current,
      clearAdminSession: vi.fn(),
      matchesSession: () => true,
      beginBusy: () => {
        busyRef.current = true;
        return true;
      },
      endBusy: () => {
        busyRef.current = false;
      },
      setApConfig: vi.fn(),
      setCostConfig: vi.fn(),
      setGameRules: (updater) => {
        currentGameRules = typeof updater === 'function' ? updater(currentGameRules) : updater;
      },
      setStatus: vi.fn(),
      setNotice: vi.fn(),
      setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });

    await actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'schedule');
    expect(currentGameRules.max_ticks).toBe(200);
    expect(rulesBaseRef.current.max_ticks).toBe(200);
  });
});

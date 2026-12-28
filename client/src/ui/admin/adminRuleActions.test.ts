import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from '../testFakeDom';
import { AdminRulesTab } from './AdminRulesTab';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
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

  it('AP設定保存時にAPチャージ設定が変更されていればadminUpdateAllConfigで原子的に保存し、他セクションの下書きを維持する', async ({ onTestFinished }) => {
    const apBaseRef = { current: { ...DEFAULT_AP_CONFIG, max_ap: 100 } };
    const costBaseRef = { current: DEFAULT_COST_CONFIG };
    const rulesBaseRef = {
      current: makeRules({
        point_ap_distribution_cost: 300_000,
        point_ap_distribution_ticks: 100,
        point_ap_grant_cooldown_ticks: 10,
        max_layers: 10,
      }),
    };
    const apConfig = { ...apBaseRef.current, initial_ap: 50 };
    let draftRules = makeRules({
      point_ap_distribution_cost: 500_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      max_layers: 20, // 別カード（領土設定）の未保存下書き
    });
    const savedAp = { ...apConfig, max_ap: 100 };
    const savedRules = makeRules({
      point_ap_distribution_cost: 500_000,
      point_ap_distribution_ticks: 100,
      point_ap_grant_cooldown_ticks: 10,
      max_layers: 10,
    });
    const updateApSpy = vi.spyOn(api, 'adminUpdateApConfig');
    const updateAllSpy = vi.spyOn(api, 'adminUpdateAllConfig').mockResolvedValue({
      ok: true,
      ap_config: savedAp,
      effective_max_ap: 100,
      cost_config: DEFAULT_COST_CONFIG,
      game_rules: savedRules,
    });
    const setNotice = vi.fn();
    const doc = new FakeDocument();
    const root = doc.body as unknown as Element;
    vi.stubGlobal('document', doc);
    onTestFinished(() => { render(null, root); vi.unstubAllGlobals(); });
    let draftCost = { ...DEFAULT_COST_CONFIG };
    draftRules.point_ap_distribution_cost = 300_000;
    act(() => render(h(AdminRulesTab, {
      busy: false, status: makeStatus(rulesBaseRef.current), apConfig, setApConfig: vi.fn(),
      gameRules: draftRules, costConfig: draftCost,
      setCostConfig: update => { draftCost = typeof update === 'function' ? update(draftCost) : update; },
      setGameRules: update => { draftRules = typeof update === 'function' ? update(draftRules) : update; },
      onSaveApConfig: vi.fn(), onSaveCostConfig: vi.fn(), onSaveRulesConfig: vi.fn(), onSaveAllRules: vi.fn(),
    }), root));
    const input = (id: string) => doc.body.findAll(el => el.getAttribute('id') === id)[0];
    input('rule-claim_cost').triggerInput('1.5');
    input('rule-point_ap_distribution_cost').triggerInput('500000');
    expect(draftCost.claim_cost).toBe(1.5);
    const actions = createAdminRuleActions({
      apConfig,
      costConfig: draftCost,
      gameRules: draftRules,
      apBaseRef,
      costBaseRef,
      rulesBaseRef,
      busyRef: { current: false },
      statusGenRef: { current: 1 },
      isCurrent: () => true,
      clearAdminSession: vi.fn(),
      matchesSession: () => true,
      beginBusy: () => true,
      endBusy: vi.fn(),
      setApConfig: vi.fn(),
      setCostConfig: vi.fn(),
      setGameRules: (u) => {
        draftRules = typeof u === 'function' ? u(draftRules) : u;
      },
      setStatus: vi.fn(),
      setNotice,
      setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });

    await actions.handleSaveApConfig(new Event('submit'));

    expect(input('rule-claim_cost').value).toBe('1.5');
    expect(costBaseRef.current).toEqual(DEFAULT_COST_CONFIG);
    expect(updateApSpy).not.toHaveBeenCalled();
    expect(updateAllSpy).toHaveBeenCalledTimes(1);
    expect(updateAllSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        ap_config_patch: { base: { initial_ap: 100 }, changes: { initial_ap: 50 } },
        cost_config: DEFAULT_COST_CONFIG,
        cost_config_patch: { changes: {}, base: {} },
        game_rules_patch: {
          base: { point_ap_distribution_cost: 300_000 },
          changes: { point_ap_distribution_cost: 500_000 },
        },
      }),
      [],
      false,
      { preserveTimelapseRetention: true }
    );
    expect(draftRules.point_ap_distribution_cost).toBe(500_000);
    expect(draftRules.max_layers).toBe(20);
    expect(rulesBaseRef.current.point_ap_distribution_cost).toBe(500_000);
    expect(setNotice).toHaveBeenCalledWith(expect.objectContaining({ target: 'ap', kind: 'ok' }));
    const saveCost = vi.spyOn(api, 'adminUpdateCostConfig');
    await actions.handleSaveCostConfig(new Event('submit'));
    expect(saveCost).not.toHaveBeenCalled();
    expect(setNotice).toHaveBeenCalledWith(expect.objectContaining({ target: 'cost', kind: 'err' }));
  });

  it('個別保存も編集元からの差分を送り、ゼロや他画面の変更を含む確定値を次の編集元にする', async () => {
    const apBaseRef = { current: { ...DEFAULT_AP_CONFIG, max_ap: 100 } };
    const costBaseRef = { current: DEFAULT_COST_CONFIG };
    const apConfig = { ...apBaseRef.current, endgame_ap_multiplier: 3 };
    const costConfig = { ...costBaseRef.current, core_distance_rate: 0 };
    const savedAp = { ...apConfig, max_ap: 200 };
    const savedCost = { ...costConfig, claim_cost: 2 };
    const saveAp = vi.spyOn(api, 'adminUpdateApConfig').mockResolvedValue({ ok: true, ap_config: savedAp });
    const saveCost = vi.spyOn(api, 'adminUpdateCostConfig').mockResolvedValue({ ok: true, cost_config: savedCost });
    const actions = createAdminRuleActions({
      apConfig, costConfig, gameRules: makeRules(), apBaseRef, costBaseRef,
      rulesBaseRef: { current: makeRules() }, busyRef: { current: false }, statusGenRef: { current: 1 },
      isCurrent: () => true, clearAdminSession: vi.fn(), matchesSession: () => true,
      beginBusy: () => true, endBusy: vi.fn(), setApConfig: vi.fn(), setCostConfig: vi.fn(),
      setGameRules: vi.fn(), setStatus: vi.fn(), setNotice: vi.fn(), setSeedInitialAp: vi.fn(),
      loadDebugAccounts: vi.fn(async () => {}),
    });
    await actions.handleSaveApConfig(new Event('submit'));
    await actions.handleSaveCostConfig(new Event('submit'));
    expect(saveAp).toHaveBeenCalledWith({
      ...apConfig, patch: { base: { endgame_ap_multiplier: 2 }, changes: { endgame_ap_multiplier: 3 } },
    });
    expect(saveCost).toHaveBeenCalledWith({
      ...costConfig, patch: { base: { core_distance_rate: 1 }, changes: { core_distance_rate: 0 } },
    });
    expect(apBaseRef.current).toEqual(savedAp);
    expect(costBaseRef.current).toEqual(savedCost);
  });

  it.each(['個別', '一括'])('%s保存中の追加入力を保ち、新規編集項目の競合判定には入力前の値を使う', async (mode) => {
    const apBaseRef = { current: { ...DEFAULT_AP_CONFIG, max_ap: 100 } };
    const costBaseRef = { current: DEFAULT_COST_CONFIG };
    const rulesBaseRef = { current: makeRules({ ceasefire_duration_ticks: 6 }) };
    let ap = { ...apBaseRef.current, endgame_ap_multiplier: 3 };
    let cost = { ...costBaseRef.current, core_distance_rate: 2 };
    let rules = makeRules({ ceasefire_duration_ticks: 12, season_start_day: 5 });
    const saved = {
      ok: true, ap_config: { ...ap, max_ap: 200, initial_ap: 50 },
      cost_config: { ...cost, claim_cost: 3 },
      game_rules: makeRules({ ceasefire_duration_ticks: 12, season_start_day: 2 }),
    };
    vi.spyOn(api, 'adminUpdateApConfig').mockResolvedValue(saved);
    vi.spyOn(api, 'adminUpdateCostConfig').mockResolvedValue(saved);
    vi.spyOn(api, 'adminUpdateRulesConfig').mockResolvedValue(saved);
    vi.spyOn(api, 'adminUpdateAllConfig').mockResolvedValue(saved);
    vi.spyOn(api, 'adminMe').mockResolvedValue(makeStatus(saved.game_rules));
    const actions = createAdminRuleActions({
      apConfig: ap, costConfig: cost, gameRules: rules, apBaseRef, costBaseRef, rulesBaseRef,
      busyRef: { current: false }, statusGenRef: { current: 1 }, isCurrent: () => true,
      clearAdminSession: vi.fn(), matchesSession: () => true, beginBusy: () => true, endBusy: vi.fn(),
      setApConfig: update => { ap = typeof update === 'function' ? update(ap) : update; },
      setCostConfig: update => { cost = typeof update === 'function' ? update(cost) : update; },
      setGameRules: update => { rules = typeof update === 'function' ? update(rules) : update; },
      setStatus: vi.fn(), setNotice: vi.fn(), setSeedInitialAp: vi.fn(), loadDebugAccounts: vi.fn(async () => {}),
    });
    const form = new Event('submit');
    const bulk = mode === '一括';
    const pending = bulk ? actions.handleSaveAllRules() : actions.handleSaveApConfig(form);
    ap = { ...ap, max_ap: 150, endgame_ap_multiplier: 4 };
    if (!bulk) await pending;
    const pendingCost = bulk ? pending : actions.handleSaveCostConfig(form);
    cost = { ...cost, core_distance_rate: 0 };
    if (!bulk) await pendingCost;
    const pendingRules = bulk ? pending : actions.handleSaveRulesConfig(form, 'diplomacy');
    rules = { ...rules, ceasefire_duration_ticks: NaN };
    await pendingRules;
    expect(ap).toMatchObject({ max_ap: 150, endgame_ap_multiplier: 4, initial_ap: 50 });
    expect(apBaseRef.current).toMatchObject({ max_ap: 100, endgame_ap_multiplier: 3, initial_ap: 50 });
    expect(cost).toMatchObject({ core_distance_rate: 0, claim_cost: 3 });
    expect(costBaseRef.current).toEqual(saved.cost_config);
    expect(rules).toMatchObject({ ceasefire_duration_ticks: NaN, season_start_day: 5 });
    expect(rulesBaseRef.current.ceasefire_duration_ticks).toBe(12);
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

  it('Tickの標準設定戻しでは単独・一括保存の両方で resetMaxTicksAuto を送り、同じ固定値のまま保存とは区別する', async () => {
    const fixedBase = makeRules({ max_ticks: 696, max_ticks_auto: false });
    const resetDraft = makeRules({ max_ticks: 696, max_ticks_auto: true });
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };

    const updateRulesSpy = vi
      .spyOn(api, 'adminUpdateRulesConfig')
      .mockResolvedValue({ ok: true, game_rules: { ...resetDraft } });
    const updateAllSpy = vi
      .spyOn(api, 'adminUpdateAllConfig')
      .mockResolvedValue({
        ok: true,
        ap_config: DEFAULT_AP_CONFIG,
        cost_config: DEFAULT_COST_CONFIG,
        game_rules: { ...resetDraft },
      });
    vi.spyOn(api, 'adminMe').mockResolvedValue(makeStatus(resetDraft));

    const mkActions = (gameRules: GameRulesConfig, base: GameRulesConfig) => {
      const rulesBaseRef = { current: base };
      return {
        rulesBaseRef,
        actions: createAdminRuleActions({
          apConfig: DEFAULT_AP_CONFIG,
          costConfig: DEFAULT_COST_CONFIG,
          gameRules,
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
          setNotice: vi.fn(),
          setSeedInitialAp: vi.fn(),
          loadDebugAccounts: vi.fn(async () => {}),
        }),
      };
    };

    // 1) 同じ固定値のまま保存 -> explicitMaxTicks=false, resetMaxTicksAuto なし
    const fixedCase = mkActions(fixedBase, fixedBase);
    await fixedCase.actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'tick');
    expect(updateRulesSpy).toHaveBeenLastCalledWith(
      { changes: {}, base: {} },
      [],
      false,
      expect.not.objectContaining({ resetMaxTicksAuto: true })
    );

    // 2) 単独保存で標準設定に戻す -> explicitMaxTicks=false, resetMaxTicksAuto=true
    const singleReset = mkActions(resetDraft, fixedBase);
    await singleReset.actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'tick');
    expect(updateRulesSpy).toHaveBeenLastCalledWith(
      { changes: {}, base: { max_ticks: 696, max_ticks_auto: false } },
      [],
      false,
      expect.objectContaining({ resetMaxTicksAuto: true })
    );
    expect(singleReset.rulesBaseRef.current.max_ticks_auto).toBe(true);

    // 3) 一括保存で標準設定に戻す -> explicitMaxTicks=false, resetMaxTicksAuto=true
    const allReset = mkActions(resetDraft, fixedBase);
    await allReset.actions.handleSaveAllRules();
    expect(updateAllSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({ game_rules_patch: { changes: {}, base: { max_ticks: 696, max_ticks_auto: false } } }),
      [],
      false,
      expect.objectContaining({ resetMaxTicksAuto: true })
    );
    expect(allReset.rulesBaseRef.current.max_ticks_auto).toBe(true);

    const fixedPatch = {
      changes: { max_ticks_auto: false }, base: { max_ticks: 696, max_ticks_auto: true },
    };
    await mkActions(fixedBase, resetDraft).actions.handleSaveRulesConfig({ preventDefault: vi.fn() } as unknown as Event, 'tick');
    expect(updateRulesSpy.mock.lastCall?.[0]).toEqual(fixedPatch);
    await mkActions(fixedBase, resetDraft).actions.handleSaveAllRules();
    expect(updateAllSpy.mock.lastCall?.[0].game_rules_patch).toEqual(fixedPatch);
  });

  it('一括保存では未編集の旧コスト設定をクライアントで拒否せず空パッチで送信し、編集時のみ検証する', async () => {
    const legacyCost = {
      ...DEFAULT_COST_CONFIG,
      claim_cost: 50,
      reinforce_cost: 1,
      enemy_normal_multiplier: 1.0,
      enemy_core_multiplier: 11.0,
      core_distance_threshold: 0,
      core_distance_step: 1,
      core_distance_rate: 10.0,
    };
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };
    const setNotice = vi.fn();
    const updateAllSpy = vi
      .spyOn(api, 'adminUpdateAllConfig')
      .mockResolvedValue({
        ok: true,
        ap_config: { ...DEFAULT_AP_CONFIG, max_ap: 9010 },
        cost_config: legacyCost,
        game_rules: makeRules({ max_layers: 83, ceasefire_duration_ticks: 55 }),
      });
    vi.spyOn(api, 'adminMe').mockResolvedValue(
      makeStatus(makeRules({ max_layers: 83, ceasefire_duration_ticks: 55 }))
    );

    const mk = (draftCost: typeof legacyCost) =>
      createAdminRuleActions({
        apConfig: { ...DEFAULT_AP_CONFIG, max_ap: 9010 },
        apBaseRef: { current: { ...DEFAULT_AP_CONFIG, max_ap: 9000 } },
        costConfig: draftCost,
        costBaseRef: { current: legacyCost },
        gameRules: makeRules({ max_layers: 83, ceasefire_duration_ticks: 55 }),
        rulesBaseRef: { current: makeRules({ max_layers: 83 }) },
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

    // 未編集なら送信される
    await mk(legacyCost).handleSaveAllRules();
    expect(updateAllSpy).toHaveBeenCalledTimes(1);
    expect(updateAllSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        cost_config_patch: { changes: {}, base: {} },
      }),
      [],
      false,
      expect.anything()
    );

    // 実際にコストを変更したときはクライアント検証で止まる
    setNotice.mockClear();
    await mk({ ...legacyCost, claim_cost: 51 }).handleSaveAllRules();
    expect(updateAllSpy).toHaveBeenCalledTimes(1);
    expect(setNotice).toHaveBeenCalledWith(expect.objectContaining({ target: 'all', kind: 'err' }));
  });

  it('一括保存に勢力ポイント単位を含め、1〜2文字検証と成功時の同期を行う', async () => {
    const setNotice = vi.fn();
    const busyRef = { current: false };
    const statusGenRef = { current: 1 };
    const pointUnitBaseRef = { current: '💰️' };
    let pointUnitInput = 'PTS';
    const setPointUnitInput = vi.fn((update: string | ((prev: string) => string)) => {
      pointUnitInput = typeof update === 'function' ? update(pointUnitInput) : update;
    });
    const updateAllSpy = vi.spyOn(api, 'adminUpdateAllConfig').mockResolvedValue({
      ok: true,
      ap_config: { ...DEFAULT_AP_CONFIG },
      cost_config: { ...DEFAULT_COST_CONFIG },
      game_rules: makeRules({}),
      point_unit: 'PT',
    });
    vi.spyOn(api, 'adminMe').mockResolvedValue({
      ...makeStatus(makeRules({})),
      point_unit: 'PT',
    });

    const mk = () =>
      createAdminRuleActions({
        apConfig: { ...DEFAULT_AP_CONFIG },
        costConfig: { ...DEFAULT_COST_CONFIG },
        gameRules: makeRules({}),
        apBaseRef: { current: { ...DEFAULT_AP_CONFIG } },
        costBaseRef: { current: { ...DEFAULT_COST_CONFIG } },
        rulesBaseRef: { current: makeRules({}) },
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
        pointUnitInput,
        pointUnitBaseRef,
        setPointUnitInput,
        currentPointUnit: '💰️',
      });

    // 3文字は送信前にエラー
    await mk().handleSaveAllRules();
    expect(updateAllSpy).not.toHaveBeenCalled();
    expect(setNotice).toHaveBeenCalledWith(
      expect.objectContaining({ target: 'all', fields: ['point_unit'], kind: 'err' })
    );

    pointUnitInput = pointUnitBaseRef.current = 'ポイント';
    await mk().handleSaveAllRules();
    expect(updateAllSpy.mock.calls[0][0]).not.toHaveProperty('point_unit');
    pointUnitBaseRef.current = '💰️';

    // 2文字はまとめて保存に含めて送信し、成功後に同期する
    setNotice.mockClear();
    pointUnitInput = 'PT';
    await mk().handleSaveAllRules();
    expect(updateAllSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        point_unit: 'PT',
        expected_point_unit: '💰️',
      }),
      [],
      false,
      expect.anything()
    );
    expect(pointUnitBaseRef.current).toBe('PT');
    expect(pointUnitInput).toBe('PT');
    expect(setNotice).toHaveBeenCalledWith(
      expect.objectContaining({
        target: 'all',
        kind: 'ok',
        text: 'このタブの変更をまとめて保存しました。',
      })
    );
  });
});

it.each(['cost', 'all'])('%s 競合は確認した項目だけを更新し第三者の再変更も検出する', async target => {
  const base = { current: { ...DEFAULT_COST_CONFIG, claim_cost: 1 } };
  const draft = { ...base.current, claim_cost: 3, reinforce_cost: 4 };
  const confirm = vi.fn().mockReturnValue(true);
  vi.stubGlobal('window', { confirm });
  const conflict = new ApiError(409, '競合', 'config_conflict');
  let latest = 2;
  const save = (patch: {base: Partial<typeof draft>}) => {
    if (patch.base.claim_cost !== latest) throw conflict;
    latest = 3;
    return { ok: true as const, cost_config: draft, ap_config: DEFAULT_AP_CONFIG, game_rules: DEFAULT_GAME_RULES };
  };
  vi.spyOn(api, 'adminMe').mockImplementation(async () => ({
    ...makeStatus(DEFAULT_GAME_RULES), cost_config: { ...base.current, claim_cost: latest },
  }));
  vi.spyOn(api, 'adminUpdateCostConfig').mockImplementation(async req => save(req.patch!));
  vi.spyOn(api, 'adminUpdateAllConfig').mockImplementation(async req => save(req.cost_config_patch!));
  const actions = createAdminRuleActions({
    apConfig: DEFAULT_AP_CONFIG, apBaseRef: { current: DEFAULT_AP_CONFIG },
    costConfig: draft, costBaseRef: base, gameRules: DEFAULT_GAME_RULES,
    rulesBaseRef: { current: DEFAULT_GAME_RULES }, busyRef: { current: false },
    statusGenRef: { current: 1 }, isCurrent: () => true, matchesSession: () => true,
    beginBusy: () => true, endBusy: vi.fn(), clearAdminSession: vi.fn(), setStatus: vi.fn(),
    setApConfig: vi.fn(), setCostConfig: vi.fn(), setGameRules: vi.fn(), setNotice: vi.fn(),
    setSeedInitialAp: vi.fn(), loadDebugAccounts: vi.fn(),
  });
  const submit = () => target === 'all' ? actions.handleSaveAllRules() :
    actions.handleSaveCostConfig({ preventDefault: vi.fn() } as unknown as Event);
  try {
    await submit();
    expect(base.current.claim_cost).toBe(2);
    expect(confirm).toHaveBeenCalledWith(expect.stringMatching(/claim_cost.*2.*3/));
    expect(base.current.reinforce_cost).toBe(DEFAULT_COST_CONFIG.reinforce_cost);
    latest = 5;
    await submit();
    expect(base.current.claim_cost).toBe(5);
    expect(confirm).toHaveBeenCalledTimes(2);
    await submit();
    expect(latest).toBe(3);
  } finally { vi.unstubAllGlobals(); vi.restoreAllMocks(); }
});

it('APとルールの競合は項目ごとに最新値の採用と下書き保持を選べる', async () => {
  const apBaseRef = { current: { ...DEFAULT_AP_CONFIG, initial_ap: 1 } };
  const rulesBaseRef = { current: makeRules({ initial_core_quota: 1 }) };
  let ap = { ...apBaseRef.current, initial_ap: 3 };
  const rules = makeRules({ initial_core_quota: 3 });
  const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValue(true);
  vi.stubGlobal('window', { confirm });
  const conflict = new ApiError(409, '競合', 'config_conflict');
  vi.spyOn(api, 'adminMe').mockResolvedValue({
    ...makeStatus(makeRules({ initial_core_quota: 2 })), ap_config: { ...ap, initial_ap: 2 },
  });
  vi.spyOn(api, 'adminUpdateApConfig').mockRejectedValue(conflict);
  vi.spyOn(api, 'adminUpdateRulesConfig').mockRejectedValue(conflict);
  const actions = createAdminRuleActions({
    apConfig: ap, apBaseRef, costConfig: DEFAULT_COST_CONFIG, gameRules: rules, rulesBaseRef,
    busyRef: { current: false }, statusGenRef: { current: 1 }, isCurrent: () => true, matchesSession: () => true,
    beginBusy: () => true, endBusy: vi.fn(), clearAdminSession: vi.fn(), setStatus: vi.fn(),
    setApConfig: next => { ap = typeof next === 'function' ? next(ap) : next; },
    setCostConfig: vi.fn(), setGameRules: vi.fn(), setNotice: vi.fn(),
    setSeedInitialAp: vi.fn(), loadDebugAccounts: vi.fn(),
  });
  try {
    const event = { preventDefault: vi.fn() } as unknown as Event;
    await actions.handleSaveApConfig(event);
    expect(ap.initial_ap).toBe(2);
    expect(apBaseRef.current.initial_ap).toBe(2);
    expect(rulesBaseRef.current.initial_core_quota).toBe(1);
    await actions.handleSaveRulesConfig(event, 'territory');
    expect(rulesBaseRef.current.initial_core_quota).toBe(2);
    expect(rules.initial_core_quota).toBe(3);
  } finally { vi.unstubAllGlobals(); vi.restoreAllMocks(); }
});

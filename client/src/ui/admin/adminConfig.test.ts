import { describe, expect, it } from 'vitest';
import { AdminStatus, GameRulesConfig } from '../../shared/protocol';
import {
  applyOnlineUserIdsToAccounts,
  buildRulesConfigPatch,
  calcMaxTicksFromEndDateTime,
  tickSchedule, tickEndMs, ticksForEnd,
  DEFAULT_AP_CONFIG,
  DEFAULT_COST_CONFIG,
  DEFAULT_GAME_RULES,
  DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC,
  DEFAULT_RECOLOR_PENALTY_THRESHOLD,
  DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES,
  fallbackNum,
  formatAdminLogDateTime,
  formatFactionDissolution,
  formatJstDateTime,
  formatJstDateTimeLocal,
  formatLakeAreaSetting,
  formatPhaseControlSummary,
  previewAdminSeason,
  previewSeason,
  countLimitToSliderValue,
  mergeGameRulesSection,
  numVal,
  parseNumInput,
  sliderValueToCountLimit,
  syncRulesAfterSave,
  checkApConfig,
  checkCostConfig,
  checkGameRulesConfig,
  validateApConfig,
  validateCostConfig,
  validateGameRulesConfig,
} from './adminConfig';

it('解散結果は旧中核を含む盤面の更新数で示し、件数未取得をゼロと扱わない', () => {
  expect(formatFactionDissolution('青', 3)).toBe('勢力「青」を解散しました（旧中核の解除を含めて盤面を3マス更新）');
  expect(formatFactionDissolution('青', 0)).toContain('0マス');
  expect(formatFactionDissolution('青')).toBe('勢力「青」を解散しました');
});

const BASE_ADMIN_STATUS: AdminStatus = {
  authenticated: true,
  logout_id: 'test-session',
  admin_id: 'admin',
  season_id: 1,
  phase: 'active',
  phase_override: null,
  prep_auto_start_at: null,
  tick_number: 10,
  online_count: 5,
  board_width: 250, board_height: 250,
  map_params: { width: 250, height: 250, land_ratio_pct: 40, continent_ratio_pct: 80, seed: 12345 },
  size_limits: [],
};

describe('管理画面の終了予定枠', () => {
  const start = Date.parse('2026-11-01T00:00:00+09:00');
  const hour = 3600000;
  const rules = { ...DEFAULT_GAME_RULES, season_origin_month: 202611, season_months: 1,
    season_start_day: 1, season_start_hour: 0, season_start_minute: 0, tick_interval_minutes: 60 };
  const status = { ...BASE_ADMIN_STATUS, season_number: 1, game_rules: rules,
    server_now_unix: (start + 11 * hour) / 1000, map_regenerated_unix: (start + 10 * hour) / 1000 };
  const target = '2026-11-01T14:00';

  it('途中生成・再起動後も14時の指定は4 Tickとして保存し、同じ予定枠を表示する', () => {
    const schedule = tickSchedule({ ...rules, season_start_hour: 3 }, status)!;
    const max_ticks = ticksForEnd(schedule, target)!;
    expect(buildRulesConfigPatch(rules, { ...rules, max_ticks }, ['tick']).changes).toEqual({ max_ticks: 4 });
    expect(tickEndMs(schedule, max_ticks)).toBe(start + 14 * hour);
  });

  it('遅れた切替や再生成が枠の途中でも次の正時から数え、手動分を加算する', () => {
    const shifted = { ...status, map_regenerated_unix: status.map_regenerated_unix + 1800, manual_tick_offset: 2 };
    const schedule = tickSchedule(rules, shifted)!;
    expect(ticksForEnd(schedule, target)).toBe(6);
    expect(tickEndMs(schedule, 6)).toBe(start + 14 * hour);
    expect(tickEndMs(schedule, 4)).toBe(start + 12 * hour);
    expect(ticksForEnd(schedule, '2026-11-01T14:01')).toBe(7);
    expect(ticksForEnd(tickSchedule({ ...rules, tick_interval_minutes: 30 }, shifted)!, target)).toBe(7);
  });

  it('手動準備中に指定した終了日時は予約した開幕から数え、前期の予定枠を加えない', () => {
    const due = Date.parse('2026-12-01T00:00:00+09:00');
    const saved = { ...rules, max_ticks: 696, max_ticks_auto: true };
    const prep: AdminStatus = { ...status, game_rules: saved, phase_override: 'preparation',
      prep_auto_start_at: due / 1000, manual_tick_offset: 2 };
    const schedule = tickSchedule(saved, prep)!;
    expect(ticksForEnd(schedule, '2026-12-01T04:00')).toBe(4);
    expect(tickEndMs(schedule, 4)).toBe(due + 4 * hour);
    expect(ticksForEnd(schedule, '2026-11-30T23:59')).toBe(0);
    expect(schedule.effectiveTicks).toBe(720);
    expect(tickEndMs(schedule, schedule.effectiveTicks)).toBe(Date.parse('2026-12-31T00:00:00+09:00'));
    expect(tickSchedule({ ...saved, max_ticks: 4 }, prep)?.effectiveTicks).toBe(4);
    const fixed = { ...saved, max_ticks_auto: false };
    expect(tickSchedule(fixed, { ...prep, game_rules: fixed })?.effectiveTicks).toBe(696);
    expect(tickSchedule({ ...saved, tick_interval_minutes: 30 }, prep)?.effectiveTicks).toBe(1440);
    expect(tickSchedule(fixed, prep)?.effectiveTicks).toBe(696);
    expect(tickSchedule({ ...saved, tick_interval_minutes: 30, max_ticks: 1392 }, prep)?.effectiveTicks).toBe(1440);
    // 標準設定ボタンが送る暦上限は、サーバーが保存時に判定する現行の期に合わせる。
    expect(schedule.maxTicks).toBe(696);
    expect(previewAdminSeason(saved, prep)).toMatchObject({ number: 2, from: due, tickLimit: 720 });
    expect(previewAdminSeason({ ...saved, season_start_hour: 7 }, prep)?.from).toBe(due + 7 * hour);
  });

  it('日程だけの変更はサーバー時刻と保存済みの間隔を使い、固定上限と旧設定の暦追従を区別する', () => {
    const draft = { ...rules, season_start_minute: 30, tick_interval_minutes: 15, max_ticks: 3 };
    const fixed = { ...rules, max_ticks: 10, max_ticks_auto: false };
    expect(previewAdminSeason(draft, { ...status, game_rules: fixed })).toMatchObject({
      number: 1, from: start + hour / 2, maxTicks: 696, tickLimit: 10, followsCalendar: false,
    });
    const legacy = { ...rules, max_ticks: 696, max_ticks_auto: undefined };
    const quarterly = { ...draft, season_months: 3 };
    expect(previewAdminSeason(quarterly, { ...status, game_rules: legacy })).toMatchObject({
      maxTicks: 2184, tickLimit: 2184, followsCalendar: true,
    });
    expect(previewAdminSeason(quarterly, { ...status, game_rules: { ...legacy, max_ticks_auto: false } }))
      .toMatchObject({ maxTicks: 2184, tickLimit: 696, followsCalendar: false });
  });

  it('許可された起点年月の翌年もJSTの日時を往復でき、入力途中の範囲外日時で例外にならない', () => {
    const calendar = previewSeason({ ...rules, season_origin_month: 999912 }, start)!;
    expect(formatJstDateTimeLocal(calendar.next)).toBe('10000-01-01T00:00');
    expect(calcMaxTicksFromEndDateTime(calendar.next, '10000-01-01T03:00', 60)).toBe(3);
    expect(formatJstDateTimeLocal(1e20)).toBe('');
    const manual = tickSchedule(rules, { ...status, phase_override: 'active' })!;
    expect(tickEndMs(manual, 1e20)).toBeNull();
  });

  it('端数の最終枠は自然終了で打ち切り、開催固定中は次の予定枠から数える', () => {
    const schedule = tickSchedule({ ...rules, tick_interval_minutes: 61 }, status)!;
    const last = ticksForEnd(schedule, '2026-12-01T00:00')!;
    expect(tickEndMs(schedule, last - 1)).toBeLessThan(schedule.end);
    expect(tickEndMs(schedule, last)).toBe(start + 29 * 24 * hour);
    expect(tickEndMs(schedule, last + 10)).toBe(schedule.end);
    const manual = tickSchedule(rules, { ...status, phase_override: 'active', tick_number: 5 })!;
    expect(ticksForEnd(manual, target)).toBe(8);
    expect(tickEndMs(manual, 8)).toBe(start + 14 * hour);
  });
});

describe('adminConfig', () => {
  it('旧サーバーが返さない湖面積は標準値を補わず未確認と表示する', () => {
    expect(formatLakeAreaSetting(undefined)).toBe('湖1つの最大面積は未確認');
    for (const pct of [1, 5, 20]) {
      expect(formatLakeAreaSetting(pct)).toBe(`湖1つの最大面積 ${pct}%`);
    }
  });

  it('入力エラーは表示文言と独立して対象の数値欄を特定できる', () => {
    expect(checkApConfig({ ...DEFAULT_AP_CONFIG, refill_min: 5, refill_max: 4 })?.fields)
      .toEqual(['refill_min', 'refill_max']);
    expect(checkCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_step: 0 })?.fields)
      .toEqual(['core_distance_step']);
    expect(checkGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_burst: 0 })?.fields)
      .toEqual(['recolor_burst']);
    expect(checkGameRulesConfig({ ...DEFAULT_GAME_RULES, season_start_minute: 60 })?.fields)
      .toEqual(['season_start_minute']);
  });


  it('デフォルト設定がバリデーションを通過する', () => {
    expect(DEFAULT_AP_CONFIG.initial_ap).toBe(100);
    expect(DEFAULT_GAME_RULES.max_layers).toBe(100);
    expect(DEFAULT_GAME_RULES.initial_core_quota).toBe(100);
    expect(DEFAULT_GAME_RULES.assimilation_max_distance).toBe(1);
    expect(DEFAULT_GAME_RULES.encirclement_capture_ticks).toBe(10);
    expect(DEFAULT_GAME_RULES.overseas_assimilation_max_distance).toBe(150);
    expect(DEFAULT_GAME_RULES.max_ticks).toBeGreaterThan(1200);

    expect(validateApConfig(DEFAULT_AP_CONFIG)).toBeNull();
    expect(validateCostConfig(DEFAULT_COST_CONFIG)).toBeNull();
    expect(validateGameRulesConfig(DEFAULT_GAME_RULES)).toBeNull();
  });

  it('分離独立の条件を外交設定でのみ保存し、0で解除できる', () => {
    const fields = { secession_min_cluster: 100, secession_ap_cost: 500, secession_min_ticks: 50 };
    expect(DEFAULT_GAME_RULES).toMatchObject(fields);
    const off = { secession_min_cluster: 0, secession_ap_cost: 0, secession_min_ticks: 0 };
    const rules = { ...DEFAULT_GAME_RULES, ...off };
    expect(validateGameRulesConfig(rules)).toBeFalsy();
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, rules, 'diplomacy')).toMatchObject(off);
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, rules, 'tick')).toMatchObject(fields);
    for (const key of Object.keys(fields)) {
      for (const value of [-1, 1.5, 1_000_001, Number.NaN]) {
        expect(validateGameRulesConfig({ ...rules, [key]: value })).toBeTruthy();
      }
    }
  });

  it('AP・コスト・分離独立割合の異常値を検証エラーとして検出する', () => {
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, max_ap: 10000 })).toBeNull();
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, max_ap: 10001 })).toContain('AP上限');
    expect(
      validateApConfig({ ...DEFAULT_AP_CONFIG, initial_ap: 10001 })
    ).toContain('初期AP');

    // 1000×1000 最悪想定コストが u16 上限 (65535) を超えるケース
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 50,
        enemy_core_multiplier: 50.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 1.0,
      })
    ).toContain('65,535 AP');

    expect(
      validateGameRulesConfig({
        ...DEFAULT_GAME_RULES,
        secession_territory_min_pct: 70,
        secession_territory_max_pct: 60,
      })
    ).toContain('最小割合は最大割合以下');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, secession_territory_min_pct: 0 })
    ).toContain('1〜100%');
  });

  it('保存上限はシーズン設定からのみ変更でき、初期値は無制限', () => {
    const limited = { ...DEFAULT_GAME_RULES, timelapse_retention: 3 };
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, limited, 'schedule').timelapse_retention).toBe(3);
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, limited, 'tick').timelapse_retention).toBe(0);
    expect(validateGameRulesConfig({ ...limited, timelapse_retention: -1 })).toContain('保存数');
  });

  it('JSTの準備境界と四半期の終了を計算し、月末補正を持ち越さない', () => {
    const quarterly = { ...DEFAULT_GAME_RULES, season_origin_month: 202701, season_months: 3 };
    expect(previewSeason(quarterly, Date.parse('2027-03-31T11:59:59+09:00'))).toMatchObject({
      number: 1, end: Date.parse('2027-03-31T00:00:00+09:00'), maxTicks: 25632,
    });
    expect(previewSeason(quarterly, Date.parse('2027-03-31T12:00:00+09:00'))?.number).toBe(2);
    const leap = { ...DEFAULT_GAME_RULES, season_origin_month: 202801, season_start_day: 31 };
    expect(previewSeason(leap, Date.parse('2028-03-01T00:00:00Z'))).toMatchObject({
      number: 2, from: Date.parse('2028-02-29T00:00:00+09:00'), next: Date.parse('2028-03-31T00:00:00+09:00'),
    });
    expect(formatJstDateTime(0)).toBe('01/01 09:00 JST');
  });

  it('数値入力ヘルパーが空文字・非有限値・0 を正しく扱う', () => {
    expect(parseNumInput('')).toBeNaN();
    expect(parseNumInput('   ')).toBeNaN();
    expect(parseNumInput('abc')).toBeNaN();
    expect(parseNumInput('0')).toBe(0);
    expect(parseNumInput(' 42.5 ')).toBe(42.5);

    expect(numVal(0)).toBe(0);
    expect(numVal(15.5)).toBe(15.5);
    expect(numVal(Number.NaN)).toBe('');
    expect(numVal(Number.POSITIVE_INFINITY)).toBe('');
    expect(numVal(Number.NEGATIVE_INFINITY)).toBe('');

    expect(fallbackNum(0, 99)).toBe(0);
    expect(fallbackNum(12, 99)).toBe(12);
    expect(fallbackNum(Number.NaN, 99)).toBe(99);
    expect(fallbackNum(Number.POSITIVE_INFINITY, 99)).toBe(99);
    expect(fallbackNum(Number.NEGATIVE_INFINITY, 99)).toBe(99);
  });

  it('監査ログ日時整形とフェーズ制御サマリ整形を正しく返す', () => {
    expect(formatAdminLogDateTime('2026-04-05T08:09:03')).toBe('04/05 08:09:03');
    expect(formatAdminLogDateTime('2026-04-05T08:09:03Z')).toMatch(/^\d{2}\/\d{2} \d{2}:\d{2}:\d{2}$/);
    expect(formatAdminLogDateTime('not-a-date')).toBe('not-a-date');
    expect(formatAdminLogDateTime('')).toBe('');

    const prepWithTime = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS,
      phase_override: 'preparation',
      prep_auto_start_at: 3600,
    });
    expect(prepWithTime.modeKey).toBe('preparation');
    expect(prepWithTime.shortLabel).toBe('手動・自動開幕予約');
    expect(prepWithTime.detailText).toContain('01/01 10:00 JST');

    const prepWithoutTime = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS,
      phase_override: 'preparation',
      prep_auto_start_at: null,
    });
    expect(prepWithoutTime.modeKey).toBe('preparation');
    expect(prepWithoutTime.detailText).toContain('次回開幕時刻');

    const activeSummary = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS,
      phase_override: 'active',
    });
    expect(activeSummary.modeKey).toBe('active');
    expect(activeSummary.shortLabel).toBe('手動固定');
    expect(activeSummary.detailText).toContain('開催フェーズ固定中');
    const capped = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS, phase_override: 'active', phase: 'frozen',
    });
    expect(capped.modeKey).toBe('active');
    expect(capped.shortLabel).toContain('自動凍結中');
    expect(capped.detailText).toContain('最大Tick到達');

    const frozenSummary = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS,
      phase_override: 'frozen',
    });
    expect(frozenSummary.modeKey).toBe('frozen');
    expect(frozenSummary.shortLabel).toBe('手動固定');
    expect(frozenSummary.detailText).toContain('凍結フェーズ固定中');

    const autoSummary = formatPhaseControlSummary({
      ...BASE_ADMIN_STATUS,
      phase_override: undefined,
    });
    expect(autoSummary.modeKey).toBe('auto');
    expect(autoSummary.shortLabel).toBe('JST 自動判定');
    expect(autoSummary.detailText).toContain('JST 自動判定');
  });

  it('AP・コスト・ルール設定の境界値・NaN入力を正しく検証する', () => {
    // validateApConfig 境界値・NaN
    expect(
      validateApConfig({
        initial_ap: 0,
        max_ap: 1,
        refill_min: 0,
        refill_max: 1,
        endgame_threshold_pct: 0,
        endgame_ap_multiplier: 1.0,
      })
    ).toBeNull();
    expect(
      validateApConfig({
        initial_ap: 1000,
        max_ap: 1000,
        refill_min: 1000,
        refill_max: 1000,
        endgame_threshold_pct: 100,
        endgame_ap_multiplier: 10.0,
      })
    ).toBeNull();
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, max_ap: Number.NaN })).toContain('AP上限');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, max_ap: 0 })).toContain('AP上限');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, initial_ap: -1 })).toContain('初期AP');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, initial_ap: Number.NaN })).toContain('初期AP');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, refill_min: Number.NaN })).toContain('AP補充ランダム範囲');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, refill_min: 20, refill_max: 10 })).toContain('AP補充ランダム範囲');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, endgame_threshold_pct: 101 })).toContain('発動ライン');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, endgame_ap_multiplier: Number.NaN })).toContain('倍率');
    expect(validateApConfig({ ...DEFAULT_AP_CONFIG, endgame_ap_multiplier: 0.9 })).toContain('倍率');

    // validateCostConfig 境界値・NaN
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 1,
        reinforce_cost: 50,
        enemy_normal_multiplier: 0.1,
        enemy_core_multiplier: 0.1,
        core_distance_threshold: 0,
        core_distance_step: 500,
        core_distance_rate: 0.0,
      })
    ).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, claim_cost: Number.NaN })).toContain('塗り基本コスト');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, reinforce_cost: 51 })).toContain('重ね塗り基本コスト');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, enemy_normal_multiplier: 0.05 })).toContain('敵地（占領地）');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, enemy_core_multiplier: Number.NaN })).toContain('敵地中核');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_threshold: -1 })).toContain('中核距離適用開始閾値');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_step: 0 })).toContain('中核距離ステップ');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_rate: Number.NaN })).toContain('中核距離コスト増加数');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_rate: 0.5 })).toContain('中核距離コスト増加数');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_rate: 0 })).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_rate: 1 })).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, core_distance_rate: 10 })).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, encirclement_attack_discount_pct: 0 })).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, encirclement_attack_discount_pct: 90 })).toBeNull();
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, encirclement_attack_discount_pct: -1 })).toContain('包囲攻撃ボーナス割引率');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, encirclement_attack_discount_pct: 91 })).toContain('包囲攻撃ボーナス割引率');
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 1,
        enemy_core_multiplier: 13.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1,
      })
    ).toBeNull();
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 50,
        enemy_core_multiplier: 14.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1,
      })
    ).toContain('上限 65,535 AP');
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 50,
        enemy_core_multiplier: 12.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10,
      })
    ).toContain('上限 65,535 AP');
    // 旧上限（999マス: 55,000 + 9,990 = 64,990）は通るが海越え上限（1,998マス: 55,000 + 19,980 = 74,980）で拒否される境界
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 50,
        enemy_core_multiplier: 11.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10,
      })
    ).toContain('上限 65,535 AP');
    // 海越え上限（1,998マス: 45,000 + 19,980 = 64,980 <= 65,535）は許可されること
    expect(
      validateCostConfig({
        ...DEFAULT_COST_CONFIG,
        claim_cost: 50,
        enemy_core_multiplier: 9.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10,
      })
    ).toBeNull();

    // validateGameRulesConfig 境界値・NaN
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_max_distance: 0 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_max_distance: 50 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_max_distance: -1 })).toContain('自然中核化の範囲');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_max_distance: Number.NaN })).toContain('自然中核化の範囲');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, overseas_assimilation_max_distance: 0 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, overseas_assimilation_max_distance: 1000 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, overseas_assimilation_max_distance: -1 })
    ).toContain('海越え自然中核化の範囲');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, overseas_assimilation_max_distance: 1001 })
    ).toContain('海越え自然中核化の範囲');
    expect(
      validateGameRulesConfig({
        ...DEFAULT_GAME_RULES,
        overseas_assimilation_max_distance: Number.NaN,
      })
    ).toContain('海越え自然中核化の範囲');
    const mergedTerritory = mergeGameRulesSection(
      DEFAULT_GAME_RULES,
      { ...DEFAULT_GAME_RULES, overseas_assimilation_max_distance: 120 },
      'territory'
    );
    expect(mergedTerritory.overseas_assimilation_max_distance).toBe(120);
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, old_core_ttl_ticks: 0 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, old_core_ttl_ticks: 100 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, old_core_ttl_ticks: 101 })).toContain('旧中核履歴');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: 0 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: 5 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: 100 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: -1 })
    ).toContain('包囲陥落');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: 101 })
    ).toContain('包囲陥落');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, encirclement_capture_ticks: Number.NaN })
    ).toContain('1〜100');
    const mergedEncirclement = mergeGameRulesSection(
      DEFAULT_GAME_RULES,
      { ...DEFAULT_GAME_RULES, encirclement_capture_ticks: 8 },
      'territory'
    );
    expect(mergedEncirclement.encirclement_capture_ticks).toBe(8);
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_required_ticks: 100 })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, assimilation_required_ticks: 101 })
    ).toContain('自然中核化');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_layers: 100 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_layers: 101 })).toContain('1〜100');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_layers: Number.NaN })).toContain('重ね塗り最大層数');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, tick_interval_minutes: 0 })).toContain('Tick間隔');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, initial_core_quota: 1000 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, initial_core_quota: 1001 })).toContain(
      '1〜1000'
    );
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_ticks: 100000 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_ticks: 100001 })).toContain('ゲーム終了Tick数');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_development: 0 })).toContain('開発度上限');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_development: 1 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_development: 5 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, max_development: 6 })).toContain('開発度上限');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, dev1_core_point_income: 0 })).toContain('中核産出量');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, dev1_core_point_income: 100001 })).toContain('中核産出量');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, occupied_base_upkeep: -1 })).toContain('基本維持費');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, occupied_base_upkeep: 10001 })).toContain('基本維持費');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_settlement_interval_ticks: 0 })).toContain('決算間隔');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_settlement_interval_ticks: 1001 })).toContain('決算間隔');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 0 })).toContain('APチャージ');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 1_000_000_001 })).toContain('APチャージ');
    expect(DEFAULT_GAME_RULES.point_ap_distribution_cost).toBe(300_000);
    expect(
      mergeGameRulesSection(
        { ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 250_000 },
        { ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 400_000, max_layers: 12 },
        'territory'
      )
    ).toMatchObject({ point_ap_distribution_cost: 250_000, max_layers: 12 });
    expect(
      mergeGameRulesSection(
        { ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 250_000, max_layers: 5 },
        { ...DEFAULT_GAME_RULES, point_ap_distribution_cost: 400_000, max_layers: 12 },
        'ap_charge'
      )
    ).toMatchObject({ point_ap_distribution_cost: 400_000, max_layers: 5 });
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_distribution_ticks: 0 })).toContain('配布Tick数');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_distribution_ticks: 1001 })).toContain('配布Tick数');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_grant_cooldown_ticks: 0 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, point_ap_grant_cooldown_ticks: 1001 })).toContain('クールダウン');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, supply_cut_abandon_ticks: -1 })).toContain('補給切れ');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, supply_cut_abandon_ticks: 0 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, supply_cut_abandon_ticks: 100 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, supply_cut_abandon_ticks: 101 })).toContain('補給切れ');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_point_tribute_pct: -1 })).toContain('純利益移転割合');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_point_tribute_pct: 91 })).toContain('純利益移転割合');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, dev_ap_base_cost: 0 })).toContain('開発AP基本コスト');
    expect(validateCostConfig({ ...DEFAULT_COST_CONFIG, dev_ap_base_cost: 10001 })).toContain('開発AP基本コスト');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, season_start_day: 32 })).toContain('開幕日');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, season_start_hour: 24 })).toContain('開幕時');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, season_start_minute: 60 })).toContain('開幕分');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, alliance_max_members: -1 })).toContain('加盟上限');
    expect(DEFAULT_GAME_RULES.ceasefire_alliance_ban_ticks).toBe(100);
    expect(DEFAULT_GAME_RULES.protectorate_rejoin_cooldown_ticks).toBe(100);
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, ceasefire_alliance_ban_ticks: 1001 })).toContain('同盟加入禁止');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, alliance_rejoin_cooldown_ticks: 1001 })).toContain('待機期間');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, ceasefire_proposal_ticks: 0 })).toContain('有効期限');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, ceasefire_grace_ticks: -1 })).toContain('発効猶予');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, ceasefire_expiry_cooldown_ticks: 1001 })).toContain('再提案');
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, ceasefire_duration_ticks: -1 })).toContain('停戦期間');

    expect(
      validateGameRulesConfig({
        ...DEFAULT_GAME_RULES,
        secession_territory_max_pct: 24,
      })
    ).toContain('最小割合は最大割合以下');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, secession_territory_max_pct: 101 })
    ).toContain('最大割合は 1〜100%');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, secession_territory_min_pct: Number.NaN })
    ).toContain('最小割合は 1〜100%');

    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, paint_max_per_sec: 0 })
    ).toContain('通常塗りの上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, paint_max_per_sec: 201 })
    ).toContain('通常塗りの上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, paint_burst: 0 })
    ).toContain('通常塗りのバースト上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, paint_burst: 201 })
    ).toContain('通常塗りのバースト上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_max_per_sec: 0 })
    ).toContain('色変更の上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_max_per_sec: 201 })
    ).toContain('色変更の上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_burst: 0 })
    ).toContain('色変更のバースト上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_burst: 201 })
    ).toContain('色変更のバースト上限');
    expect(
      validateGameRulesConfig({
        ...DEFAULT_GAME_RULES,
        recolor_penalty_threshold: 0,
        recolor_penalty_window_minutes: 1,
        recolor_global_max_per_sec: 0,
      })
    ).toBeNull();
    expect(
      validateGameRulesConfig({
        ...DEFAULT_GAME_RULES,
        recolor_penalty_threshold: 100000,
        recolor_penalty_window_minutes: 1440,
        recolor_global_max_per_sec: 1000,
      })
    ).toBeNull();
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_penalty_threshold: -1 })
    ).toContain('制限強化しきい値');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_penalty_threshold: 100001 })
    ).toContain('制限強化しきい値');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_penalty_window_minutes: 0 })
    ).toContain('カウント対象時間');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_penalty_window_minutes: 1441 })
    ).toContain('カウント対象時間');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_global_max_per_sec: -1 })
    ).toContain('サーバー全体上限');
    expect(
      validateGameRulesConfig({ ...DEFAULT_GAME_RULES, recolor_global_max_per_sec: 1001 })
    ).toContain('サーバー全体上限');
  });

  it('島と湖の数の上限スライダーが境界値と制限なしを正しく扱う', () => {
    expect(countLimitToSliderValue(0, 0, 30)).toBe(0);
    expect(sliderValueToCountLimit(0, 0, 30)).toBe(0);
    expect(sliderValueToCountLimit(31, 0, 30)).toBeNull();
    expect(countLimitToSliderValue(null, 1, 30)).toBe(31);
    expect(countLimitToSliderValue(undefined, 1, 30)).toBe(31);
    expect(countLimitToSliderValue(1, 1, 30)).toBe(1);
    expect(countLimitToSliderValue(15, 1, 30)).toBe(15);
    expect(countLimitToSliderValue(30, 1, 30)).toBe(30);
    expect(countLimitToSliderValue(0, 1, 30)).toBe(1);
    expect(countLimitToSliderValue(99, 1, 30)).toBe(30);

    expect(sliderValueToCountLimit(31, 1, 30)).toBeNull();
    expect(sliderValueToCountLimit(Number.NaN, 1, 30)).toBeNull();
    expect(sliderValueToCountLimit(1, 1, 30)).toBe(1);
    expect(sliderValueToCountLimit(30, 1, 30)).toBe(30);
    expect(sliderValueToCountLimit(0, 1, 30)).toBe(1);
  });

  it('勢力人数と同盟加盟数の上限を外交設定で個別に保存・解除できる', () => {
    const limits = { faction_max_members: 10, alliance_max_members: 3 };
    const rules = { ...DEFAULT_GAME_RULES, ...limits };
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, rules, 'diplomacy')).toMatchObject(limits);
    expect(mergeGameRulesSection(rules, DEFAULT_GAME_RULES, 'tick')).toMatchObject(limits);
    expect(mergeGameRulesSection(rules, DEFAULT_GAME_RULES, 'diplomacy')).toMatchObject({
      faction_max_members: 0, alliance_max_members: 0,
    });
    for (const faction_max_members of [-1, 1.5, 65536]) {
      expect(validateGameRulesConfig({ ...rules, faction_max_members })).toContain('人数上限');
    }
    expect(validateGameRulesConfig({ ...rules, faction_max_members: 65535 })).toBeNull();
  });

  it('保護国保有順位上限の既定値・検証・外交セクション分離が正しい', () => {
    expect(DEFAULT_GAME_RULES.protectorate_suzerain_rank_limit).toBe(5);
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: 0 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: 5 })).toBeNull();
    expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: 1000 })).toBeNull();
    for (const bad of [-1, 1001, 1.5, Number.NaN]) {
      expect(checkGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: bad })?.fields).toEqual([
        'protectorate_suzerain_rank_limit',
      ]);
      expect(validateGameRulesConfig({ ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: bad })).toContain(
        '保護国を持てる順位上限'
      );
    }
    const edited = { ...DEFAULT_GAME_RULES, protectorate_suzerain_rank_limit: 3 };
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, edited, 'diplomacy').protectorate_suzerain_rank_limit).toBe(3);
    expect(mergeGameRulesSection(DEFAULT_GAME_RULES, edited, 'tick').protectorate_suzerain_rank_limit).toBe(5);
  });

  it('mergeGameRulesSection が対象セクションのみ上書きし他セクションを維持する', () => {
    const editedBase = {
      ...DEFAULT_GAME_RULES,
      max_layers: 12,
      tick_interval_minutes: 45,
    };
    const mergedRecolor = mergeGameRulesSection(
      editedBase,
      {
        ...DEFAULT_GAME_RULES,
        max_layers: 5,
        paint_max_per_sec: 30,
        paint_burst: 25,
        recolor_max_per_sec: 15,
        recolor_burst: 12,
      },
      'recolor'
    );
    expect(mergedRecolor.max_layers).toBe(12);
    expect(mergedRecolor.tick_interval_minutes).toBe(45);
    expect(mergedRecolor.paint_max_per_sec).toBe(30);
    expect(mergedRecolor.paint_burst).toBe(25);
    expect(mergedRecolor.recolor_max_per_sec).toBe(15);
    expect(mergedRecolor.recolor_burst).toBe(12);
    expect(mergedRecolor.recolor_penalty_threshold).toBe(DEFAULT_RECOLOR_PENALTY_THRESHOLD);
    expect(mergedRecolor.recolor_penalty_window_minutes).toBe(
      DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES
    );
    expect(mergedRecolor.recolor_global_max_per_sec).toBe(DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC);
  });

  it('applyOnlineUserIdsToAccounts がオンライン状態変化と未知ユーザーIDを正しく反映する', () => {
    const base = [
      {
        id: 1,
        username: 'alice',
        ap: 50,
        max_ap: 100,
        faction_id: 1,
        faction_name: '勢力A',
        faction_color_id: 1,
        is_leader: true,
        is_vice_leader: false,
        is_online: true,
        last_disconnected_at: null,
        registered_ip: null,
        last_ip: null,
        last_user_agent: null,
        registered_remote_host: null,
        last_remote_host: null,
        created_at: '2026-01-01T00:00:00Z',
      },
      {
        id: 2,
        username: 'bob',
        ap: 30,
        max_ap: 100,
        faction_id: 0,
        faction_name: '',
        faction_color_id: 0,
        is_leader: false,
        is_vice_leader: false,
        is_online: false,
        last_disconnected_at: 1000,
        registered_ip: null,
        last_ip: null,
        last_user_agent: null,
        registered_remote_host: null,
        last_remote_host: null,
        created_at: '2026-01-02T00:00:00Z',
      },
    ];

    // 変化なしの場合は元の配列参照をそのまま返す
    const unchanged = applyOnlineUserIdsToAccounts(base, new Set([1]), 2000);
    expect(unchanged.changed).toBe(false);
    expect(unchanged.hasUnknownOnlineUser).toBe(false);
    expect(unchanged.accounts).toBe(base);

    // 1 がオフライン化、2 がオンライン化、未知ID 99 が含まれるケース
    const updated = applyOnlineUserIdsToAccounts(base, new Set([2, 99]), 2500);
    expect(updated.changed).toBe(true);
    expect(updated.hasUnknownOnlineUser).toBe(true);
    expect(updated.accounts[0].is_online).toBe(false);
    expect(updated.accounts[0].last_disconnected_at).toBe(2500);
    expect(updated.accounts[1].is_online).toBe(true);
    expect(updated.accounts[1].last_disconnected_at).toBeNull();
  });

  it('calcMaxTicksFromEndDateTime と mergeGameRulesSection(tick) が終了Tick数を正しく扱う', () => {
    const startMs = Date.parse('2026-12-20T00:00:00+09:00');
    expect(formatJstDateTimeLocal(startMs)).toBe('2026-12-20T00:00');
    expect(calcMaxTicksFromEndDateTime(startMs, '2026-12-21T00:00', 30)).toBe(48);
    expect(calcMaxTicksFromEndDateTime(startMs, '2026-12-21T00:00', 60)).toBe(24);
    expect(calcMaxTicksFromEndDateTime(startMs, '2026-12-20T00:31', 30)).toBe(2);
    expect(calcMaxTicksFromEndDateTime(startMs, '2026-12-20T00:00', 30)).toBe(0);
    expect(calcMaxTicksFromEndDateTime(startMs, '2026-12-19T23:59', 30)).toBe(0);
    expect(calcMaxTicksFromEndDateTime(startMs, '', 30)).toBeNull();

    const mergedTick = mergeGameRulesSection(
      { ...DEFAULT_GAME_RULES, max_layers: 12 },
      { ...DEFAULT_GAME_RULES, tick_interval_minutes: 15, max_ticks: 200 },
      'tick'
    );
    expect(mergedTick.max_layers).toBe(12);
    expect(mergedTick.tick_interval_minutes).toBe(15);
    expect(mergedTick.max_ticks).toBe(200);
  });

  it('validateGameRulesConfig は現在周期が上限未満でも400年全周期で10万枚を超える設定を拒否する', () => {
    const borderline: GameRulesConfig = {
      ...DEFAULT_GAME_RULES,
      season_origin_month: 202602,
      season_months: 16,
      season_start_day: 1,
      season_start_hour: 0,
      season_start_minute: 0,
      tick_interval_minutes: 7,
    };
    // 2026-02-01 時点の現在周期は 10 万枚未満
    expect(previewSeason(borderline, Date.parse('2026-02-02T00:00:00+09:00'))?.maxTicks).toBeLessThan(100000);
    // しかし 400 年周期内の別シーズンで 10 万枚以上になるためサーバーと同じく拒否される
    expect(validateGameRulesConfig(borderline)).toContain('10万枚を超えるシーズン');
  });

  it('buildRulesConfigPatch は対象セクションの変更項目だけを編集元の値付きで抽出する', () => {
    const base = { ...DEFAULT_GAME_RULES };
    const draft: GameRulesConfig = {
      ...base,
      season_start_day: 20,
      max_layers: 10,
      ceasefire_duration_ticks: 15,
    };
    const patch = buildRulesConfigPatch(base, draft, ['diplomacy']);
    expect(patch.changes).toEqual({ ceasefire_duration_ticks: 15 });
    expect(patch.base).toEqual({ ceasefire_duration_ticks: base.ceasefire_duration_ticks });
  });

  it('syncRulesAfterSave は対象セクションのみ同期し、他セクションの未保存下書きを消さない', () => {
    const base = { ...DEFAULT_GAME_RULES, max_ticks: 100, ceasefire_duration_ticks: 5 };
    const draft = { ...base, max_ticks: 240, max_layers: 12, ceasefire_duration_ticks: 15 };
    const serverAfterDiplomacy = { ...base, max_ticks: 100, ceasefire_duration_ticks: 15 };

    // 外交保存成功時: 外交だけ同期され、領土(max_layers)やTick(max_ticks)の下書きは維持される
    const syncedDiplomacy = syncRulesAfterSave(draft, base, serverAfterDiplomacy, 'diplomacy');
    expect(syncedDiplomacy.ceasefire_duration_ticks).toBe(15);
    expect(syncedDiplomacy.max_layers).toBe(12);
    expect(syncedDiplomacy.max_ticks).toBe(240);

    // 日程保存成功時: max_ticks が下書き編集中なら維持され、未編集ならサーバー値へ追従する
    const serverAfterSchedule = { ...base, season_start_day: 20, max_ticks: 360 };
    const syncedScheduleEdited = syncRulesAfterSave(draft, base, serverAfterSchedule, 'schedule');
    expect(syncedScheduleEdited.season_start_day).toBe(20);
    expect(syncedScheduleEdited.max_ticks).toBe(240);

    const uneditedTickDraft = { ...base, season_start_day: 20 };
    const syncedScheduleUnedited = syncRulesAfterSave(uneditedTickDraft, base, serverAfterSchedule, 'schedule');
    expect(syncedScheduleUnedited.max_ticks).toBe(360);
  });
});

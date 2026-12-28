import { DEFAULT_COST_CONFIG } from '../../shared/multiPaint';
import {
  formatLogDateTime,
  getLogVisibilityMeta,
  LOG_CATEGORY_BADGE_CLASS,
  LOG_CATEGORY_LABELS,
} from '../modals/logFormatters';
import {
  AdminDebugAccount,
  AdminStatus,
  ApConfig,
  CostConfig,
  DEFAULT_ASSIMILATION_MAX_DISTANCE,
  DEFAULT_DEV_AP_BASE_COST,
  DEFAULT_DEV1_CORE_POINT_INCOME,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_INITIAL_CORE_QUOTA,
  DEFAULT_MAX_DEVELOPMENT,
  DEFAULT_OCCUPIED_BASE_UPKEEP,
  DEFAULT_PAINT_BURST,
  DEFAULT_PAINT_MAX_PER_SEC,
  DEFAULT_POINT_AP_DISTRIBUTION_COST,
  DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT,
  DEFAULT_RECOLOR_BURST,
  DEFAULT_RECOLOR_MAX_PER_SEC,
  DEFAULT_SUPPLY_CUT_ABANDON_TICKS,
  formatJstDateTime,
  GameRulesConfig,
  MapSizeLimits,
  MAX_DEVELOPMENT_LIMIT,
  MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  MAX_LAYERS,
  MAX_LAYERS_LIMIT,
  PlayerLogCategory,
  SeasonPhase,
} from '../../shared/protocol';

export type AdminTab = 'map' | 'rules' | 'factions' | 'players' | 'access' | 'logs' | 'debug';

export const FALLBACK_LIMITS: MapSizeLimits[] = [
  { width: 250, height: 250, min_land_ratio_pct: 15, max_land_ratio_pct: 70, min_continent_ratio_pct: 40, max_continent_ratio_pct: 100, min_island_count_limit: 1, max_island_count_limit: 30, max_lake_count_limit: 30 },
  { width: 500, height: 500, min_land_ratio_pct: 15, max_land_ratio_pct: 70, min_continent_ratio_pct: 40, max_continent_ratio_pct: 100, min_island_count_limit: 1, max_island_count_limit: 30, max_lake_count_limit: 30 },
  { width: 1000, height: 500, min_land_ratio_pct: 15, max_land_ratio_pct: 70, min_continent_ratio_pct: 40, max_continent_ratio_pct: 100, min_island_count_limit: 1, max_island_count_limit: 30, max_lake_count_limit: 30 },
  { width: 1000, height: 1000, min_land_ratio_pct: 15, max_land_ratio_pct: 70, min_continent_ratio_pct: 40, max_continent_ratio_pct: 100, min_island_count_limit: 1, max_island_count_limit: 30, max_lake_count_limit: 30 },
];

/** 解散時の差分には他勢力の領土に残っていた旧中核の解除も含む。 */
export function formatFactionDissolution(name: string, changedCells?: number): string {
  const summary = `勢力「${name}」を解散しました`;
  return changedCells == null ? summary : `${summary}（旧中核の解除を含めて盤面を${changedCells}マス更新）`;
}

/** 入力欄の標準値と、サーバーから確認できた設定を区別する。 */
export function formatLakeAreaSetting(pct: number | undefined): string {
  return pct == null ? '湖1つの最大面積は未確認' : `湖1つの最大面積 ${pct}%`;
}

/** 島・湖の数の上限 (null = 制限なし) をスライダー位置 (min..=max+1) へ変換する */
export function countLimitToSliderValue(
  limit: number | null | undefined,
  minLimit: number,
  maxLimit: number
): number {
  if (limit === null || limit === undefined) {
    return maxLimit + 1;
  }
  return Math.max(minLimit, Math.min(Math.round(limit), maxLimit));
}

/** スライダー位置 (min..=max+1) を島・湖の数の上限 (max+1 なら null = 制限なし) へ変換する */
export function sliderValueToCountLimit(
  sliderValue: number,
  minLimit: number,
  maxLimit: number
): number | null {
  if (!Number.isFinite(sliderValue) || sliderValue > maxLimit) {
    return null;
  }
  return Math.max(minLimit, Math.round(sliderValue));
}

/** 空文字入力中は NaN を保持して 2 桁以上の打ち直しを妨げない */
export const parseNumInput = (raw: string): number => (raw.trim() === '' ? Number.NaN : Number(raw));
export const numVal = (v: number): string | number => (Number.isFinite(v) ? v : '');
export const fallbackNum = (v: number, def: number): number => (Number.isFinite(v) ? v : def);

export const ADMIN_LOG_TABS: Array<{ key: PlayerLogCategory; label: string }> = [
  { key: 'all', label: 'すべて' },
  { key: 'territory', label: '領土' },
  { key: 'war', label: '戦争' },
  { key: 'diplomacy', label: '外交' },
  { key: 'faction', label: '勢力' },
  { key: 'ap', label: 'AP' },
  { key: 'system', label: 'システム' },
];

export const ADMIN_LOG_CATEGORY_LABELS = LOG_CATEGORY_LABELS;
export const ADMIN_LOG_BADGE_CLASS = LOG_CATEGORY_BADGE_CLASS;
export const formatAdminLogDateTime = formatLogDateTime;
export { getLogVisibilityMeta };

export const DEFAULT_AP_CONFIG: ApConfig = {
  initial_ap: 100,
  max_ap: 10000,
  refill_min: 10,
  refill_max: 50,
  endgame_threshold_pct: 20,
  endgame_ap_multiplier: 2.0,
};

export { DEFAULT_COST_CONFIG };

export const DEFAULT_RECOLOR_PENALTY_THRESHOLD = 1000;
export {
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  DEFAULT_PAINT_MAX_PER_SEC,
  DEFAULT_PAINT_BURST,
  DEFAULT_RECOLOR_MAX_PER_SEC,
  DEFAULT_RECOLOR_BURST,
};
export const MAX_ACTION_RATE_LIMIT = 200;
export const DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES = 10;
export const DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC = 100;
const DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE = 150;

export type GameRulesSection = 'schedule' | 'ap_charge' | 'territory' | 'tick' | 'diplomacy' | 'recolor';

const DEFAULT_TICK_INTERVAL_MINUTES = 5;
const jstToday = new Date(Date.now() + 9 * 3600000);
export const SECESSION_FIELDS = [
  { key: 'secession_min_cluster', label: '分離独立に必要な地盤（マス）', max: 1_000_000 },
  { key: 'secession_ap_cost', label: '分離独立の消費AP', max: 10_000 },
  { key: 'secession_min_ticks', label: '分離独立に必要な所属期間（Tick）', max: 1000 },
] as const;

export const DEFAULT_GAME_RULES: GameRulesConfig = {
  max_layers: MAX_LAYERS,
  max_development: DEFAULT_MAX_DEVELOPMENT,
  dev1_core_point_income: DEFAULT_DEV1_CORE_POINT_INCOME,
  occupied_base_upkeep: DEFAULT_OCCUPIED_BASE_UPKEEP,
  point_settlement_interval_ticks: DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  point_ap_distribution_cost: DEFAULT_POINT_AP_DISTRIBUTION_COST,
  point_ap_distribution_ticks: DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
  point_ap_grant_cooldown_ticks: DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  supply_cut_abandon_ticks: DEFAULT_SUPPLY_CUT_ABANDON_TICKS,
  initial_core_quota: DEFAULT_INITIAL_CORE_QUOTA,
  assimilation_required_ticks: 10,
  assimilation_max_distance: DEFAULT_ASSIMILATION_MAX_DISTANCE,
  overseas_assimilation_max_distance: DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
  old_core_ttl_ticks: 10,
  encirclement_capture_ticks: DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  tick_interval_minutes: DEFAULT_TICK_INTERVAL_MINUTES,
  max_ticks: (new Date(Date.UTC(jstToday.getUTCFullYear(), jstToday.getUTCMonth() + 1, 0)).getUTCDate() - 1) * (1440 / DEFAULT_TICK_INTERVAL_MINUTES),
  season_origin_month: jstToday.getUTCFullYear() * 100 + jstToday.getUTCMonth() + 1,
  season_months: 1,
  timelapse_retention: 0,
  season_start_day: 1,
  season_start_hour: 0,
  season_start_minute: 0,
  faction_max_members: 0,
  alliance_max_members: 0,
  alliance_rejoin_cooldown_ticks: 0,
  ceasefire_alliance_ban_ticks: 100,
  protectorate_point_tribute_pct: DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT,
  protectorate_max_subjects: 0,
  protectorate_suzerain_rank_limit: 5,
  protectorate_rejoin_cooldown_ticks: 100,
  ceasefire_proposal_ticks: 20,
  ceasefire_grace_ticks: 10,
  ceasefire_expiry_cooldown_ticks: 0,
  ceasefire_duration_ticks: 50,
  faction_protection_ticks: 20,
  faction_create_cooldown_ticks: 20,
  secession_min_cluster: 100,
  secession_ap_cost: 500,
  secession_min_ticks: 50,
  secession_territory_min_pct: 25,
  secession_territory_max_pct: 75,
  paint_max_per_sec: DEFAULT_PAINT_MAX_PER_SEC,
  paint_burst: DEFAULT_PAINT_BURST,
  recolor_max_per_sec: DEFAULT_RECOLOR_MAX_PER_SEC,
  recolor_burst: DEFAULT_RECOLOR_BURST,
  recolor_penalty_threshold: DEFAULT_RECOLOR_PENALTY_THRESHOLD,
  recolor_penalty_window_minutes: DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES,
  recolor_global_max_per_sec: DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC,
};

/** 指定セクションの項目だけを source から base へ上書き合成する */
export function mergeGameRulesSection(
  base: GameRulesConfig,
  source: GameRulesConfig,
  section: GameRulesSection
): GameRulesConfig {
  switch (section) {
    case 'schedule':
      return {
        ...base,
        season_origin_month: source.season_origin_month,
        season_months: source.season_months,
        timelapse_retention: source.timelapse_retention,
        season_start_day: source.season_start_day,
        season_start_hour: source.season_start_hour,
        season_start_minute: source.season_start_minute,
      };
    case 'ap_charge':
      return {
        ...base,
        point_ap_distribution_cost:
          source.point_ap_distribution_cost ?? DEFAULT_POINT_AP_DISTRIBUTION_COST,
        point_ap_distribution_ticks:
          source.point_ap_distribution_ticks ?? DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
        point_ap_grant_cooldown_ticks:
          source.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
      };
    case 'territory':
      return {
        ...base,
        max_layers: source.max_layers,
        max_development: source.max_development ?? DEFAULT_MAX_DEVELOPMENT,
        dev1_core_point_income:
          source.dev1_core_point_income ?? DEFAULT_DEV1_CORE_POINT_INCOME,
        occupied_base_upkeep:
          source.occupied_base_upkeep ?? DEFAULT_OCCUPIED_BASE_UPKEEP,
        point_settlement_interval_ticks:
          source.point_settlement_interval_ticks ?? DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
        supply_cut_abandon_ticks:
          source.supply_cut_abandon_ticks ?? DEFAULT_SUPPLY_CUT_ABANDON_TICKS,
        initial_core_quota: source.initial_core_quota,
        assimilation_required_ticks: source.assimilation_required_ticks,
        assimilation_max_distance: source.assimilation_max_distance,
        overseas_assimilation_max_distance: source.overseas_assimilation_max_distance,
        old_core_ttl_ticks: source.old_core_ttl_ticks,
        encirclement_capture_ticks: source.encirclement_capture_ticks,
      };
    case 'tick':
      return {
        ...base,
        tick_interval_minutes: source.tick_interval_minutes,
        max_ticks: source.max_ticks,
        ...(source.max_ticks_auto !== undefined ? { max_ticks_auto: source.max_ticks_auto } : {}),
      };
    case 'diplomacy':
      return {
        ...base,
        faction_max_members: source.faction_max_members,
        alliance_max_members: source.alliance_max_members,
        ceasefire_alliance_ban_ticks: source.ceasefire_alliance_ban_ticks ?? DEFAULT_GAME_RULES.ceasefire_alliance_ban_ticks,
        alliance_rejoin_cooldown_ticks: source.alliance_rejoin_cooldown_ticks,
        protectorate_point_tribute_pct: source.protectorate_point_tribute_pct ?? DEFAULT_GAME_RULES.protectorate_point_tribute_pct,
        protectorate_max_subjects: source.protectorate_max_subjects ?? DEFAULT_GAME_RULES.protectorate_max_subjects,
        protectorate_suzerain_rank_limit: source.protectorate_suzerain_rank_limit ?? DEFAULT_GAME_RULES.protectorate_suzerain_rank_limit,
        protectorate_rejoin_cooldown_ticks: source.protectorate_rejoin_cooldown_ticks ?? DEFAULT_GAME_RULES.protectorate_rejoin_cooldown_ticks,
        ceasefire_proposal_ticks: source.ceasefire_proposal_ticks,
        ceasefire_grace_ticks: source.ceasefire_grace_ticks,
        ceasefire_expiry_cooldown_ticks: source.ceasefire_expiry_cooldown_ticks,
        ceasefire_duration_ticks: source.ceasefire_duration_ticks,
        faction_protection_ticks: source.faction_protection_ticks,
        faction_create_cooldown_ticks: source.faction_create_cooldown_ticks,
        secession_min_cluster: source.secession_min_cluster,
        secession_ap_cost: source.secession_ap_cost,
        secession_min_ticks: source.secession_min_ticks,
        secession_territory_min_pct: source.secession_territory_min_pct,
        secession_territory_max_pct: source.secession_territory_max_pct,
      };
    case 'recolor':
      return {
        ...base,
        paint_max_per_sec: source.paint_max_per_sec,
        paint_burst: source.paint_burst,
        recolor_max_per_sec: source.recolor_max_per_sec,
        recolor_burst: source.recolor_burst,
        recolor_penalty_threshold: source.recolor_penalty_threshold,
        recolor_penalty_window_minutes: source.recolor_penalty_window_minutes,
        recolor_global_max_per_sec: source.recolor_global_max_per_sec,
      };
  }
}

export const GAME_RULES_SECTION_KEYS: Record<GameRulesSection, readonly (keyof GameRulesConfig)[]> = {
  schedule: [
    'season_origin_month',
    'season_months',
    'timelapse_retention',
    'season_start_day',
    'season_start_hour',
    'season_start_minute',
  ],
  ap_charge: [
    'point_ap_distribution_cost',
    'point_ap_distribution_ticks',
    'point_ap_grant_cooldown_ticks',
  ],
  territory: [
    'max_layers',
    'max_development',
    'dev1_core_point_income',
    'occupied_base_upkeep',
    'point_settlement_interval_ticks',
    'supply_cut_abandon_ticks',
    'initial_core_quota',
    'assimilation_required_ticks',
    'assimilation_max_distance',
    'overseas_assimilation_max_distance',
    'old_core_ttl_ticks',
    'encirclement_capture_ticks',
  ],
  tick: ['tick_interval_minutes', 'max_ticks', 'max_ticks_auto'],
  diplomacy: [
    'faction_max_members',
    'alliance_max_members',
    'ceasefire_alliance_ban_ticks',
    'alliance_rejoin_cooldown_ticks',
    'protectorate_point_tribute_pct',
    'protectorate_max_subjects',
    'protectorate_suzerain_rank_limit',
    'protectorate_rejoin_cooldown_ticks',
    'ceasefire_proposal_ticks',
    'ceasefire_grace_ticks',
    'ceasefire_expiry_cooldown_ticks',
    'ceasefire_duration_ticks',
    'faction_protection_ticks',
    'faction_create_cooldown_ticks',
    'secession_min_cluster',
    'secession_ap_cost',
    'secession_min_ticks',
    'secession_territory_min_pct',
    'secession_territory_max_pct',
  ],
  recolor: [
    'paint_max_per_sec',
    'paint_burst',
    'recolor_max_per_sec',
    'recolor_burst',
    'recolor_penalty_threshold',
    'recolor_penalty_window_minutes',
    'recolor_global_max_per_sec',
  ],
};

/** 編集元の値と現在入力値から、変更された項目だけを差分パッチとして抽出する */
export function buildObjectConfigPatch<T extends object>(
  base: T,
  draft: T
): { changes: Partial<T>; base: Partial<T> } {
  const changes: Partial<T> = {};
  const baseValues: Partial<T> = {};
  for (const key of Object.keys(draft) as Array<keyof T>) {
    if (draft[key] !== base[key]) {
      changes[key] = draft[key];
      baseValues[key] = base[key];
    }
  }
  return { changes, base: baseValues };
}

/** 編集元の値と現在入力値から、対象セクションで実際に変更された項目だけを差分パッチとして抽出する */
export function buildRulesConfigPatch(
  base: GameRulesConfig,
  draft: GameRulesConfig,
  sections: readonly GameRulesSection[]
): { changes: Partial<GameRulesConfig>; base: Partial<GameRulesConfig> } {
  const changes: Partial<GameRulesConfig> = {};
  const baseValues: Partial<GameRulesConfig> = {};
  for (const section of sections) {
    for (const key of GAME_RULES_SECTION_KEYS[section]) {
      // max_ticks_auto の暦追従リセットは専用ヘッダーで明示する（旧データで未設定となりパッチ照合対象外のため）
      if (key === 'max_ticks_auto') {
        if (draft.max_ticks_auto === false &&
            (base.max_ticks_auto !== false || draft.max_ticks !== base.max_ticks)) {
          changes.max_ticks_auto = false;
          baseValues.max_ticks = base.max_ticks;
          baseValues.max_ticks_auto = base.max_ticks_auto;
        } else if (draft.max_ticks_auto === true && base.max_ticks_auto !== true) {
          baseValues.max_ticks = base.max_ticks;
          baseValues.max_ticks_auto = base.max_ticks_auto;
        }
        continue;
      }
      if (draft[key] !== base[key]) {
        (changes as Record<string, unknown>)[key] = draft[key];
        (baseValues as Record<string, unknown>)[key] = base[key];
      }
    }
  }
  return { changes, base: baseValues };
}

/**
 * ルール保存成功時に対象セクションだけを確定値へ同期し、他セクションの未保存下書きを維持する。
 * schedule 保存時は max_ticks が未編集のときのみサーバー側の自動追従値を取り込む。
 */
export function syncRulesAfterSave(
  prevDraft: GameRulesConfig,
  prevBase: GameRulesConfig,
  serverRules: GameRulesConfig,
  section: GameRulesSection
): GameRulesConfig {
  const next = mergeGameRulesSection(prevDraft, serverRules, section);
  if (section === 'schedule' && prevDraft.max_ticks === prevBase.max_ticks &&
      prevDraft.max_ticks_auto === prevBase.max_ticks_auto) {
    next.max_ticks = serverRules.max_ticks;
    next.max_ticks_auto = serverRules.max_ticks_auto;
  }
  return next;
}

/**
 * ルール保存成功時の編集元スナップショットを同期する。
 * schedule 保存時に未送信の max_ticks 下書きが残っている場合は編集元の max_ticks も維持し、
 * 後続の tick 保存で別タブの max_ticks 変更との 409 競合検知が失われないようにする。
 */
export function syncRulesBaseAfterSave(
  prevBase: GameRulesConfig,
  prevDraft: GameRulesConfig,
  serverRules: GameRulesConfig,
  section: GameRulesSection
): GameRulesConfig {
  const next = mergeGameRulesSection(prevBase, serverRules, section);
  if (section === 'schedule' && prevDraft.max_ticks === prevBase.max_ticks &&
      prevDraft.max_ticks_auto === prevBase.max_ticks_auto) {
    next.max_ticks = serverRules.max_ticks;
    next.max_ticks_auto = serverRules.max_ticks_auto;
  }
  return next;
}

/** サーバー (SeasonSchedule::check_frame_limit) と同一のグレゴリオ暦400年周期でフレーム上限を検証する */
export function checkSeasonFrameLimit(rules: GameRulesConfig): string | null {
  const MAX_TICKS_LIMIT = 100000;
  const ym = rules.season_origin_month;
  const year = Math.floor(ym / 100);
  const originMonth0 = (ym % 100) - 1;
  const origin = year * 12 + originMonth0;
  const months = rules.season_months;
  const interval = rules.tick_interval_minutes;
  const budget = (MAX_TICKS_LIMIT - 1) * interval;
  if ((months * 31 - 1) * 1440 <= budget) {
    return null;
  }
  const errMsg =
    '初期フレームを含めて10万枚を超えるシーズンがあります。月数を減らすかTick間隔を長くしてください';
  if ((months * 28 - 1) * 1440 > budget) {
    return errMsg;
  }
  const cycleStartMs = (baseOrigin: number, cycleOffset: number) => {
    const totalMonth = baseOrigin + cycleOffset * months;
    const y = Math.floor(totalMonth / 12);
    const m = totalMonth - y * 12;
    const lastDay = new Date(Date.UTC(y, m + 1, 0)).getUTCDate();
    return Date.UTC(
      y,
      m,
      Math.min(lastDay, rules.season_start_day),
      rules.season_start_hour - 9,
      rules.season_start_minute
    );
  };
  for (let id = 1; id <= 4800; id++) {
    const cycleOrigin = origin + (((id - 1) * months) % 4800);
    const startMs = cycleStartMs(cycleOrigin, 0);
    const nextStartMs = cycleStartMs(cycleOrigin, 1);
    const minutes = Math.round((nextStartMs - 86400000 - startMs) / 60000);
    const maxTicks = Math.ceil(minutes / interval);
    if (!Number.isFinite(maxTicks) || maxTicks <= 0 || maxTicks >= MAX_TICKS_LIMIT) {
      return errMsg;
    }
  }
  return null;
}

/** 月末補正と準備開始の境界をサーバーの暦月計算に合わせる。 */
export function previewSeason(rules: GameRulesConfig, now = Date.now(), cycle?: number) {
  const ym = rules.season_origin_month;
  const year = Math.floor(ym / 100);
  const origin = ym % 100 - 1;
  const months = rules.season_months;
  const start = (index: number) => {
    const month = origin + index * months;
    const last = new Date(Date.UTC(year, month + 1, 0)).getUTCDate();
    return Date.UTC(year, month, Math.min(last, rules.season_start_day),
      rules.season_start_hour - 9, rules.season_start_minute);
  };
  const opening = now + 12 * 3600000;
  const jst = new Date(opening + 9 * 3600000);
  const diff = (jst.getUTCFullYear() - year) * 12 + jst.getUTCMonth() - origin;
  let index = Math.max(0, Math.floor(diff / months));
  if (index > 0 && opening < start(index)) index--;
  if (cycle !== undefined) index = cycle - 1;
  const from = start(index);
  const next = start(index + 1);
  const end = next - 86400000;
  const maxTicks = Math.ceil((end - from) / (60000 * rules.tick_interval_minutes));
  if (!Number.isFinite(maxTicks) || maxTicks <= 0) return null;
  return { number: index + 1, from, end, prep: next - 12 * 3600000, next, maxTicks };
}

export { formatJstDateTime };

export function formatJstDateTimeLocal(ms: number): string {
  const date = new Date(ms + 9 * 3600000);
  if (!Number.isFinite(date.getTime())) return '';
  // 起点が9999年の場合、翌年はISOの拡張年を日時入力用の5桁年に戻す。
  return date.toISOString().slice(0, -8).replace(/^\+0(?=\d{5}-)/, '');
}

function adminNowMs(status: AdminStatus): number {
  return status.server_now_unix === undefined ? Date.now() : status.server_now_unix * 1000;
}

function followsCalendarLimit(status: AdminStatus, now: number): boolean {
  const saved = status.game_rules;
  if (!saved) return true;
  return saved.max_ticks_auto ??
    (saved.max_ticks === 0 || saved.max_ticks === previewSeason(saved, now, status.season_number)?.maxTicks);
}

/** 手動準備の予約中は現在の盤面で次に開幕する期を表示する。日程を変更した場合は予約を再計算する。 */
function adminCalendar(rules: GameRulesConfig, status: AdminStatus, now: number, startChanged: boolean) {
  if (status.phase_override !== 'preparation') {
    return previewSeason(rules, now, startChanged ? undefined : status.season_number);
  }
  if (!startChanged && status.prep_auto_start_at) {
    return previewSeason(rules, status.prep_auto_start_at * 1000);
  }
  const current = previewSeason(rules, now);
  return current && now >= current.from ? previewSeason(rules, now, current.number + 1) : current;
}

export function previewAdminSeason(draft: GameRulesConfig, status: AdminStatus) {
  const saved = status.game_rules;
  const rules = saved ? mergeGameRulesSection(saved, draft, 'schedule')
    : { ...draft, tick_interval_minutes: DEFAULT_TICK_INTERVAL_MINUTES };
  const startChanged = !saved || GAME_RULES_SECTION_KEYS.schedule.some(
    (key) => key !== 'timelapse_retention' && saved[key] !== draft[key]
  );
  const now = adminNowMs(status);
  const season = adminCalendar(rules, status, now, startChanged);
  if (!season) return null;
  const followsCalendar = followsCalendarLimit(status, now);
  const tickLimit = followsCalendar ? season.maxTicks : rules.max_ticks;
  return { ...season, tickLimit, followsCalendar };
}

/** 盤面生成時刻を直前の予定枠に切り下げ、保存時に引き継ぐ手動分を別に扱う。 */
export function tickSchedule(rules: GameRulesConfig, status: AdminStatus) {
  const saved = status.game_rules;
  // Tick単独保存・ルール一括保存ともに、マップタブの未保存日程は適用されない。
  const effective = saved ? mergeGameRulesSection(saved, rules, 'tick') : rules;
  const now = adminNowMs(status);
  const current = previewSeason(effective, now, status.season_number);
  const season = status.phase_override === 'preparation'
    ? adminCalendar(effective, status, now, false) : current;
  if (!current || !season) return null;
  const step = rules.tick_interval_minutes * 60000;
  const manual = status.phase_override === 'active';
  const reset = status.map_regenerated_unix == null ? season.from : status.map_regenerated_unix * 1000;
  const deducted = manual
    ? Math.floor((now - season.from) / step)
    : reset >= season.end ? season.maxTicks : Math.max(0, Math.floor((reset - season.from) / step));
  const clearOffset = (saved && saved.tick_interval_minutes !== rules.tick_interval_minutes)
    || status.phase_override === 'preparation';
  const offset = manual ? status.tick_number : clearOffset ? 0 : status.manual_tick_offset ?? 0;
  const base = season.from + deducted * step;
  const end = manual ? Infinity : season.end;
  // 保存時の暦追従判定は現行の期で行い、開幕時に予約先の期の日数へ追従する。
  const followsCalendar = rules.max_ticks_auto !== false && (
    (rules.max_ticks_auto === true && rules.max_ticks === saved?.max_ticks) ||
    rules.max_ticks === current.maxTicks &&
    (rules.max_ticks_auto === true || rules.max_ticks !== saved?.max_ticks || followsCalendarLimit(status, now)));
  const effectiveTicks = followsCalendar ? season.maxTicks : rules.max_ticks;
  return { base, step, offset, end, maxTicks: current.maxTicks, effectiveTicks, now };
}

type TickSchedule = NonNullable<ReturnType<typeof tickSchedule>>;

export function tickEndMs(schedule: TickSchedule, ticks: number): number | null {
  if (!Number.isFinite(ticks) || ticks < 1) return null;
  const { base, step, offset, end, now } = schedule;
  const result = Math.min(end, Math.max(now, base + (ticks - offset) * step));
  return Number.isFinite(new Date(result).getTime()) ? result : null;
}

export function ticksForEnd(schedule: TickSchedule, input: string): number | null {
  const { base, step, offset, end } = schedule;
  const count = calcMaxTicksFromEndDateTime(base, input, step / 60000);
  if (!count) return count;
  const available = Math.ceil((end - base) / step);
  return available <= 0 ? 0 : offset + Math.min(count, available);
}

export function calcMaxTicksFromEndDateTime(
  startMs: number,
  endJstLocal: string,
  tickIntervalMinutes: number
): number | null {
  if (!Number.isFinite(startMs) || !Number.isFinite(tickIntervalMinutes) || tickIntervalMinutes < 1) {
    return null;
  }
  const trimmed = endJstLocal.trim();
  if (!trimmed) return null;
  const local = trimmed.replace(/^(\d{5})(?=-)/, '+0$1');
  const iso = /T\d{2}:\d{2}$/.test(local) ? `${local}:00+09:00` : `${local}+09:00`;
  const endMs = Date.parse(iso);
  if (!Number.isFinite(endMs)) return null;
  if (endMs <= startMs) return 0;
  return Math.ceil((endMs - startMs) / (60000 * tickIntervalMinutes));
}

export function formatPhaseControlSummary(status: AdminStatus): {
  modeKey: 'auto' | SeasonPhase;
  shortLabel: string;
  detailText: string;
} {
  const ov = status.phase_override ?? null;
  if (ov === 'preparation') {
    const dueStr =
      typeof status.prep_auto_start_at === 'number' && status.prep_auto_start_at > 0
        ? formatJstDateTime(status.prep_auto_start_at)
        : '次回開幕時刻';
    return {
      modeKey: 'preparation',
      shortLabel: '手動・自動開幕予約',
      detailText: `準備フェーズ（指定時刻 ${dueStr} に自動で「開催フェーズ」へ移行します）`,
    };
  }
  if (ov === 'active') {
    if (status.phase === 'frozen') {
      return {
        modeKey: 'active',
        shortLabel: '開催固定・自動凍結中',
        detailText: '開催固定が設定されていますが、最大Tick到達による自動凍結が優先されています。',
      };
    }
    return {
      modeKey: 'active',
      shortLabel: '手動固定',
      detailText: '手動固定（開催フェーズ固定中 / 最大 Tick 到達または手動変更まで自動遷移しません）',
    };
  }
  if (ov === 'frozen') {
    return {
      modeKey: 'frozen',
      shortLabel: '手動固定',
      detailText: '手動固定（凍結フェーズ固定中 / 「日程どおりに戻す」または「準備に切替」を選ぶまで自動開幕しません）',
    };
  }
  return {
    modeKey: 'auto',
    shortLabel: 'JST 自動判定',
    detailText: 'JST 自動判定（開幕スケジュールに沿って自動で準備→開催→凍結へ遷移します）',
  };
}

export function validateApConfig(ap: ApConfig): string | null {
  return checkApConfig(ap)?.text ?? null;
}

export function checkApConfig(ap: ApConfig): { fields: (keyof ApConfig)[]; text: string } | null {
  if (!Number.isInteger(ap.max_ap) || ap.max_ap < 1 || ap.max_ap > 10000) {
    return { fields: ['max_ap'], text: 'AP上限は 1〜10000 の整数で指定してください' };
  }
  if (!Number.isInteger(ap.initial_ap) || ap.initial_ap < 0 || ap.initial_ap > ap.max_ap) {
    return { fields: ['initial_ap'], text: `初期APは 0〜${ap.max_ap}（AP上限）の整数で指定してください` };
  }
  if (
    !Number.isInteger(ap.refill_min) ||
    !Number.isInteger(ap.refill_max) ||
    ap.refill_min < 0 ||
    ap.refill_max > ap.max_ap ||
    ap.refill_min > ap.refill_max
  ) {
    return { fields: ['refill_min', 'refill_max'], text: 'AP補充ランダム範囲は 0 <= 最小 <= 最大 <= AP上限 の整数で指定してください' };
  }
  if (
    !Number.isInteger(ap.endgame_threshold_pct) ||
    ap.endgame_threshold_pct < 0 ||
    ap.endgame_threshold_pct > 100
  ) {
    return { fields: ['endgame_threshold_pct'], text: '終盤APブースト発動ライン（残り%）は 0〜100 の整数で指定してください' };
  }
  if (
    !Number.isFinite(ap.endgame_ap_multiplier) ||
    ap.endgame_ap_multiplier < 1.0 ||
    ap.endgame_ap_multiplier > 10.0
  ) {
    return { fields: ['endgame_ap_multiplier'], text: '終盤APブースト倍率は 1.0〜10.0 の数値で指定してください' };
  }
  return null;
}

export function validateCostConfig(cost: CostConfig): string | null {
  return checkCostConfig(cost)?.text ?? null;
}

export function checkCostConfig(cost: CostConfig): { fields: (keyof CostConfig)[]; text: string } | null {
  if (!Number.isInteger(cost.claim_cost) || cost.claim_cost < 1 || cost.claim_cost > 50) {
    return { fields: ['claim_cost'], text: '塗り基本コストは 1〜50 AP の整数で指定してください' };
  }
  if (!Number.isInteger(cost.reinforce_cost) || cost.reinforce_cost < 1 || cost.reinforce_cost > 50) {
    return { fields: ['reinforce_cost'], text: '重ね塗り基本コストは 1〜50 AP の整数で指定してください' };
  }
  if (
    !Number.isFinite(cost.enemy_normal_multiplier) ||
    cost.enemy_normal_multiplier < 0.1 ||
    cost.enemy_normal_multiplier > 50.0
  ) {
    return { fields: ['enemy_normal_multiplier'], text: '敵地（占領地）塗りコスト倍率は 0.1〜50.0 で指定してください' };
  }
  if (
    !Number.isFinite(cost.enemy_core_multiplier) ||
    cost.enemy_core_multiplier < 0.1 ||
    cost.enemy_core_multiplier > 50.0
  ) {
    return { fields: ['enemy_core_multiplier'], text: '敵地中核塗りコスト倍率は 0.1〜50.0 で指定してください' };
  }
  if (
    !Number.isInteger(cost.core_distance_threshold) ||
    cost.core_distance_threshold < 0 ||
    cost.core_distance_threshold > 500
  ) {
    return { fields: ['core_distance_threshold'], text: '中核距離適用開始閾値は 0〜500 マスの整数で指定してください' };
  }
  if (
    !Number.isInteger(cost.core_distance_step) ||
    cost.core_distance_step < 1 ||
    cost.core_distance_step > 500
  ) {
    return { fields: ['core_distance_step'], text: '中核距離ステップは 1〜500 マスの整数で指定してください' };
  }
  if (
    !Number.isInteger(cost.core_distance_rate) ||
    cost.core_distance_rate < 0 ||
    cost.core_distance_rate > 10
  ) {
    return { fields: ['core_distance_rate'], text: '中核距離コスト増加数は 0〜10 の整数で指定してください' };
  }
  const encDiscount = cost.encirclement_attack_discount_pct;
  if (
    !Number.isInteger(encDiscount) ||
    encDiscount < 0 ||
    encDiscount > MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT
  ) {
    return { fields: ['encirclement_attack_discount_pct'], text: `包囲攻撃ボーナス割引率は 0〜${MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT}% の整数で指定してください` };
  }
  const devBase = cost.dev_ap_base_cost ?? DEFAULT_DEV_AP_BASE_COST;
  if (!Number.isInteger(devBase) || devBase < 1 || devBase > 10_000) {
    return { fields: ['dev_ap_base_cost'], text: '開発AP基本コストは 1〜10000 の整数で指定してください' };
  }
  // サーバー側 CostConfig::validate と同様に 1000×1000 盤面（海越え経由を含む最大中核距離 1,998 マス）で発生し得る2パターンが u16 上限内に収まるか検証
  const maxEnemyMult = Math.max(cost.enemy_normal_multiplier, cost.enemy_core_multiplier);
  const maxBaseRaw = MAX_LAYERS_LIMIT * cost.claim_cost * maxEnemyMult;
  const maxBaseCost = Math.max(1.0, Math.ceil(maxBaseRaw - 1e-9));
  const maxCoreExcess = Math.max(0, 1998 - cost.core_distance_threshold);
  const maxCoreSteps = maxCoreExcess === 0 ? 0 : Math.ceil(maxCoreExcess / cost.core_distance_step);
  const maxCoreAddedAp = maxCoreSteps * cost.core_distance_rate;
  const maxClaimCost = cost.claim_cost + maxCoreAddedAp;
  const maxEnemyCaptureCost = maxBaseCost + maxCoreAddedAp;
  const maxTotalCost = Math.max(maxClaimCost, maxEnemyCaptureCost);
  if (
    !Number.isFinite(maxClaimCost) ||
    !Number.isFinite(maxEnemyCaptureCost) ||
    maxTotalCost > 65535
  ) {
    return { fields: ['claim_cost', 'enemy_normal_multiplier', 'enemy_core_multiplier', 'core_distance_threshold', 'core_distance_step', 'core_distance_rate'], text: `最大想定コスト（${MAX_LAYERS_LIMIT}層敵地奪取または空き地塗り＋中核距離）が上限 65,535 AP を超えるため設定値を見直してください` };
  }
  return null;
}

export function checkApChargeRulesConfig(
  rules: GameRulesConfig
): { fields: (keyof GameRulesConfig)[]; text: string } | null {
  const distCost = rules.point_ap_distribution_cost ?? DEFAULT_POINT_AP_DISTRIBUTION_COST;
  if (!Number.isInteger(distCost) || distCost < 1 || distCost > 1_000_000_000) {
    return { fields: ['point_ap_distribution_cost'], text: 'APチャージの費用は 1〜1000000000 の整数で指定してください' };
  }
  const distTicks = rules.point_ap_distribution_ticks ?? DEFAULT_POINT_AP_DISTRIBUTION_TICKS;
  if (!Number.isInteger(distTicks) || distTicks < 1 || distTicks > 1000) {
    return { fields: ['point_ap_distribution_ticks'], text: 'APチャージの配布Tick数は 1〜1000 Tick の整数で指定してください' };
  }
  const grantCd = rules.point_ap_grant_cooldown_ticks ?? DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS;
  if (!Number.isInteger(grantCd) || grantCd < 0 || grantCd > 1000) {
    return { fields: ['point_ap_grant_cooldown_ticks'], text: 'APチャージクールダウンは 0〜1000 Tick の整数で指定してください' };
  }
  return null;
}

export function validateGameRulesConfig(rules: GameRulesConfig): string | null {
  return checkGameRulesConfig(rules)?.text ?? null;
}

export function checkGameRulesConfig(rules: GameRulesConfig): { fields: (keyof GameRulesConfig)[]; text: string } | null {
  if (
    !Number.isInteger(rules.max_layers) ||
    rules.max_layers < 1 ||
    rules.max_layers > MAX_LAYERS_LIMIT
  ) {
    return { fields: ['max_layers'], text: `重ね塗り最大層数は 1〜${MAX_LAYERS_LIMIT} の整数で指定してください` };
  }
  const maxDev = rules.max_development ?? DEFAULT_MAX_DEVELOPMENT;
  if (!Number.isInteger(maxDev) || maxDev < 1 || maxDev > MAX_DEVELOPMENT_LIMIT) {
    return { fields: ['max_development'], text: `開発度上限は 1〜${MAX_DEVELOPMENT_LIMIT} の整数で指定してください（1で開発無効）` };
  }
  const dev1Income = rules.dev1_core_point_income ?? DEFAULT_DEV1_CORE_POINT_INCOME;
  if (!Number.isInteger(dev1Income) || dev1Income < 1 || dev1Income > 100_000) {
    return { fields: ['dev1_core_point_income'], text: '開発度1の中核産出量は 1〜100000 の整数で指定してください' };
  }
  const baseUpkeep = rules.occupied_base_upkeep ?? DEFAULT_OCCUPIED_BASE_UPKEEP;
  if (!Number.isInteger(baseUpkeep) || baseUpkeep < 0 || baseUpkeep > 10_000) {
    return { fields: ['occupied_base_upkeep'], text: '占領地の基本維持費は 0〜10000 の整数で指定してください' };
  }
  const settlementInterval = rules.point_settlement_interval_ticks ?? DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS;
  if (!Number.isInteger(settlementInterval) || settlementInterval < 1 || settlementInterval > 1000) {
    return { fields: ['point_settlement_interval_ticks'], text: '勢力ポイント決算間隔は 1〜1000 Tick の整数で指定してください' };
  }
  const apChargeErr = checkApChargeRulesConfig(rules);
  if (apChargeErr) return apChargeErr;
  const supplyCutTicks = rules.supply_cut_abandon_ticks ?? DEFAULT_SUPPLY_CUT_ABANDON_TICKS;
  if (!Number.isInteger(supplyCutTicks) || supplyCutTicks < 0 || supplyCutTicks > 100) {
    return { fields: ['supply_cut_abandon_ticks'], text: '補給切れ消滅までの必要Tickは 0（無効）または 1〜100 Tick の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.initial_core_quota) ||
    rules.initial_core_quota < 1 ||
    rules.initial_core_quota > 1000
  ) {
    return { fields: ['initial_core_quota'], text: '初期中核付与枠は 1〜1000 の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.assimilation_required_ticks) ||
    rules.assimilation_required_ticks < 1 ||
    rules.assimilation_required_ticks > 100
  ) {
    return { fields: ['assimilation_required_ticks'], text: '自然中核化までの時間は 1〜100 Tick の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.assimilation_max_distance) ||
    rules.assimilation_max_distance < 0 ||
    rules.assimilation_max_distance > 50
  ) {
    return { fields: ['assimilation_max_distance'], text: '自然中核化の範囲は 0（無制限）または 1〜50 マスの整数で指定してください' };
  }
  const overseasMaxDist = rules.overseas_assimilation_max_distance;
  if (!Number.isInteger(overseasMaxDist) || overseasMaxDist < 0 || overseasMaxDist > 1000) {
    return { fields: ['overseas_assimilation_max_distance'], text: '海越え自然中核化の範囲は 0（無制限）または 1〜1000 マスの整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.old_core_ttl_ticks) ||
    rules.old_core_ttl_ticks < 0 ||
    rules.old_core_ttl_ticks > 100
  ) {
    return { fields: ['old_core_ttl_ticks'], text: '旧中核履歴の保持時間は 0〜100 Tick の整数で指定してください' };
  }
  const encirclementTicks = rules.encirclement_capture_ticks;
  if (
    !Number.isInteger(encirclementTicks) ||
    encirclementTicks < 0 ||
    encirclementTicks > 100
  ) {
    return {
      fields: ['encirclement_capture_ticks'],
      text: '包囲陥落までの必要Tickは 1〜100 Tick の整数で指定してください（無効にする場合はチェックを外してください）',
    };
  }
  if (
    !Number.isInteger(rules.tick_interval_minutes) ||
    rules.tick_interval_minutes < 1 ||
    rules.tick_interval_minutes > 1440
  ) {
    return { fields: ['tick_interval_minutes'], text: 'Tick間隔は 1〜1440 分の整数で指定してください' };
  }
  if (!Number.isInteger(rules.max_ticks) || rules.max_ticks < 1 || rules.max_ticks > 100000) {
    return { fields: ['max_ticks'], text: 'ゲーム終了Tick数は 1〜100000 の整数で指定してください' };
  }
  if (!/^[1-9]\d{3}(0[1-9]|1[0-2])$/.test(String(rules.season_origin_month))) {
    return { fields: ['season_origin_month'], text: '起点年月を指定してください' };
  }
  if (!Number.isInteger(rules.timelapse_retention) || rules.timelapse_retention < 0 || rules.timelapse_retention > 0xffffffff) {
    return { fields: ['timelapse_retention'], text: '保存数は0（無制限）または正の整数で指定してください' };
  }
  if (!Number.isInteger(rules.season_months) || rules.season_months < 1) {
    return { fields: ['season_months'], text: '期間は1か月以上の整数で指定してください' };
  }
  if (!Number.isInteger(rules.season_start_day) || rules.season_start_day < 1 || rules.season_start_day > 31) {
    return { fields: ['season_start_day'], text: '開幕日は1〜31日で指定してください' };
  }
  const frameLimitErr = checkSeasonFrameLimit(rules);
  if (frameLimitErr) {
    return { fields: ['season_months', 'tick_interval_minutes'], text: frameLimitErr };
  }
  if (
    !Number.isInteger(rules.season_start_hour) ||
    rules.season_start_hour < 0 ||
    rules.season_start_hour > 23
  ) {
    return { fields: ['season_start_hour'], text: '開幕時（JST）は 0〜23 の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.season_start_minute) ||
    rules.season_start_minute < 0 ||
    rules.season_start_minute > 59
  ) {
    return { fields: ['season_start_minute'], text: '開幕分（JST）は 0〜59 の整数で指定してください' };
  }
  if (!Number.isInteger(rules.faction_max_members) || rules.faction_max_members < 0 || rules.faction_max_members > 65535) {
    return { fields: ['faction_max_members'], text: '勢力の人数上限は0〜65535の整数で指定してください' };
  }
  if (!Number.isInteger(rules.alliance_max_members) || rules.alliance_max_members < 0 || rules.alliance_max_members > 65535) {
    return { fields: ['alliance_max_members'], text: '同盟の加盟上限は0〜65535で指定してください' };
  }
  if (!Number.isInteger(rules.alliance_rejoin_cooldown_ticks) ||
      rules.alliance_rejoin_cooldown_ticks < 0 || rules.alliance_rejoin_cooldown_ticks > 1000) {
    return { fields: ['alliance_rejoin_cooldown_ticks'], text: '同盟再加盟の待機期間は0〜1000 Tickで指定してください' };
  }
  const protTribute = rules.protectorate_point_tribute_pct ?? DEFAULT_GAME_RULES.protectorate_point_tribute_pct ?? 50;
  if (!Number.isInteger(protTribute) || protTribute < 0 || protTribute > 90) {
    return { fields: ['protectorate_point_tribute_pct'], text: '保護国の純利益移転割合は0〜90%の整数で指定してください' };
  }
  const protMax = rules.protectorate_max_subjects ?? 0;
  if (!Number.isInteger(protMax) || protMax < 0 || protMax > 50) {
    return { fields: ['protectorate_max_subjects'], text: '保護国の最大保有数は0（無制限）〜50の整数で指定してください' };
  }
  const protRankLimit = rules.protectorate_suzerain_rank_limit ?? DEFAULT_GAME_RULES.protectorate_suzerain_rank_limit ?? 5;
  if (!Number.isInteger(protRankLimit) || protRankLimit < 0 || protRankLimit > 1000) {
    return { fields: ['protectorate_suzerain_rank_limit'], text: '保護国を持てる順位上限は0（無制限）〜1000の整数で指定してください' };
  }
  const ban = rules.ceasefire_alliance_ban_ticks ?? 100;
  if (!Number.isInteger(ban) || ban < 0 || ban > 1000) {
    return { fields: ['ceasefire_alliance_ban_ticks'], text: '停戦による同盟加入禁止期間は0〜1000 Tickで指定してください' };
  }
  const protCd = rules.protectorate_rejoin_cooldown_ticks ?? 100;
  if (!Number.isInteger(protCd) || protCd < 0 || protCd > 1000) {
    return { fields: ['protectorate_rejoin_cooldown_ticks'], text: '保護国再締結の待機期間は0〜1000 Tickで指定してください' };
  }
  if (!Number.isInteger(rules.ceasefire_proposal_ticks) || rules.ceasefire_proposal_ticks < 1 || rules.ceasefire_proposal_ticks > 1000) {
    return { fields: ['ceasefire_proposal_ticks'], text: '停戦提案の有効期限は 1〜1000 Tick の整数で指定してください' };
  }
  if (!Number.isInteger(rules.ceasefire_grace_ticks) || rules.ceasefire_grace_ticks < 0 || rules.ceasefire_grace_ticks > 1000) {
    return { fields: ['ceasefire_grace_ticks'], text: '停戦発効猶予は 0〜1000 Tick の整数で指定してください' };
  }
  if (!Number.isInteger(rules.ceasefire_expiry_cooldown_ticks) || rules.ceasefire_expiry_cooldown_ticks < 0 || rules.ceasefire_expiry_cooldown_ticks > 1000) {
    return { fields: ['ceasefire_expiry_cooldown_ticks'], text: '自動失効後の再提案制限は 0〜1000 Tick の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.ceasefire_duration_ticks) ||
    rules.ceasefire_duration_ticks < 0 ||
    rules.ceasefire_duration_ticks > 1000
  ) {
    return { fields: ['ceasefire_duration_ticks'], text: '停戦期間は 0〜1000 Tick の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.faction_protection_ticks) ||
    rules.faction_protection_ticks < 0 ||
    rules.faction_protection_ticks > 1000
  ) {
    return { fields: ['faction_protection_ticks'], text: '勢力設立後の保護期間は 0〜1000 Tick の整数で指定してください' };
  }
  if (
    !Number.isInteger(rules.faction_create_cooldown_ticks) ||
    rules.faction_create_cooldown_ticks < 0 ||
    rules.faction_create_cooldown_ticks > 1000
  ) {
    return { fields: ['faction_create_cooldown_ticks'], text: '勢力設立インターバルは 0〜1000 Tick の整数で指定してください' };
  }
  for (const { key, label, max } of SECESSION_FIELDS) {
    const value = rules[key];
    if (!Number.isInteger(value) || value < 0 || value > max) {
      return { fields: [key], text: label + 'は 0〜' + max + ' の整数で指定してください' };
    }
  }
  const minSecede = rules.secession_territory_min_pct;
  const maxSecede = rules.secession_territory_max_pct;
  if (!Number.isInteger(minSecede) || minSecede < 1 || minSecede > 100) {
    return { fields: ['secession_territory_min_pct'], text: '分離独立の持ち出し最小割合は 1〜100% の整数で指定してください' };
  }
  if (!Number.isInteger(maxSecede) || maxSecede < 1 || maxSecede > 100) {
    return { fields: ['secession_territory_max_pct'], text: '分離独立の持ち出し最大割合は 1〜100% の整数で指定してください' };
  }
  if (minSecede > maxSecede) {
    return { fields: ['secession_territory_min_pct', 'secession_territory_max_pct'], text: '分離独立の持ち出し最小割合は最大割合以下で指定してください' };
  }
  const paintMax = rules.paint_max_per_sec;
  const paintBurst = rules.paint_burst;
  const recolorMax = rules.recolor_max_per_sec;
  const recolorBurst = rules.recolor_burst;
  if (!Number.isInteger(paintMax) || paintMax < 1 || paintMax > MAX_ACTION_RATE_LIMIT) {
    return { fields: ['paint_max_per_sec'], text: `通常塗りの上限は 1〜${MAX_ACTION_RATE_LIMIT} 回/秒の整数で指定してください` };
  }
  if (!Number.isInteger(paintBurst) || paintBurst < 1 || paintBurst > MAX_ACTION_RATE_LIMIT) {
    return { fields: ['paint_burst'], text: `通常塗りのバースト上限は 1〜${MAX_ACTION_RATE_LIMIT} 回の整数で指定してください` };
  }
  if (!Number.isInteger(recolorMax) || recolorMax < 1 || recolorMax > MAX_ACTION_RATE_LIMIT) {
    return { fields: ['recolor_max_per_sec'], text: `色変更の上限は 1〜${MAX_ACTION_RATE_LIMIT} 回/秒の整数で指定してください` };
  }
  if (
    !Number.isInteger(recolorBurst) ||
    recolorBurst < 1 ||
    recolorBurst > MAX_ACTION_RATE_LIMIT
  ) {
    return { fields: ['recolor_burst'], text: `色変更のバースト上限は 1〜${MAX_ACTION_RATE_LIMIT} 回の整数で指定してください` };
  }
  const recolorThreshold = rules.recolor_penalty_threshold;
  const recolorWindowMin = rules.recolor_penalty_window_minutes;
  const recolorGlobalMax = rules.recolor_global_max_per_sec;
  if (!Number.isInteger(recolorThreshold) || recolorThreshold < 0 || recolorThreshold > 100000) {
    return { fields: ['recolor_penalty_threshold'], text: '色変更の制限強化しきい値は 0（無効）または 1〜100000 回の整数で指定してください' };
  }
  if (!Number.isInteger(recolorWindowMin) || recolorWindowMin < 1 || recolorWindowMin > 1440) {
    return { fields: ['recolor_penalty_window_minutes'], text: '色変更のカウント対象時間は 1〜1440 分の整数で指定してください' };
  }
  if (!Number.isInteger(recolorGlobalMax) || recolorGlobalMax < 0 || recolorGlobalMax > 1000) {
    return { fields: ['recolor_global_max_per_sec'], text: '色変更のサーバー全体上限は 0（無制限）または 1〜1000 回/秒の整数で指定してください' };
  }
  return null;
}

export interface AdminOnlineSyncResult {
  accounts: AdminDebugAccount[];
  changed: boolean;
  hasUnknownOnlineUser: boolean;
}

/**
 * SSE で受信したオンライン中ユーザー ID 集合を既存のアカウント一覧へ即時差分反映する。
 * 変化がない場合は元の配列参照をそのまま返す。
 */
export function applyOnlineUserIdsToAccounts(
  accounts: AdminDebugAccount[],
  onlineUserIds: ReadonlySet<number>,
  nowUnix: number
): AdminOnlineSyncResult {
  const knownIds = new Set<number>();
  let changed = false;

  const next = accounts.map((acc) => {
    knownIds.add(acc.id);
    const nextOnline = onlineUserIds.has(acc.id);
    if (acc.is_online === nextOnline) {
      return acc;
    }
    changed = true;
    return {
      ...acc,
      is_online: nextOnline,
      last_disconnected_at: nextOnline ? null : nowUnix,
    };
  });

  let hasUnknownOnlineUser = false;
  for (const id of onlineUserIds) {
    if (!knownIds.has(id)) {
      hasUnknownOnlineUser = true;
      break;
    }
  }

  return {
    accounts: changed ? next : accounts,
    changed,
    hasUnknownOnlineUser,
  };
}

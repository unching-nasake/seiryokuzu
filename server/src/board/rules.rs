use serde::{Deserialize, Serialize};

pub const MAX_LAYERS: u8 = 100;
/// ルール設定で許可される重ね塗り最大層数の上限値
pub const MAX_LAYERS_LIMIT: u8 = 100;
pub const INITIAL_CORE_QUOTA: u32 = 100;
/// ルール設定で許可される初期中核付与枠の上限値
pub const MAX_INITIAL_CORE_QUOTA: u32 = 1000;
pub const ASSIMILATION_REQUIRED_TICKS: u8 = 10;
pub const DEFAULT_ASSIMILATION_MAX_DISTANCE: u16 = 1;
pub const DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE: u16 = 150;
pub const OLD_CORE_TTL_TICKS: u8 = 10;
/// 包囲された非中核クラスタが敵領土へ陥落するまでのデフォルト Tick 数（0 で無効）
pub const DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS: u8 = 10;
/// 包囲陥落までの必要 Tick 数の上限
pub const MAX_ENCIRCLEMENT_CAPTURE_TICKS: u8 = 100;
/// 自然中核化に必要な Tick 数の上限（Cell 内 7bit 格納に収まる値）
pub const MAX_ASSIMILATION_REQUIRED_TICKS: u8 = 100;
/// 旧中核履歴の保持 Tick 数の上限（Cell 内 7bit 格納に収まる値）
pub const MAX_OLD_CORE_TTL_TICKS: u8 = 100;
pub const DEFAULT_TICK_INTERVAL_MINUTES: u32 = 5;
/// ルール設定で許可されるゲーム終了 Tick 数の上限値
pub const MAX_TICKS_LIMIT: u32 = 100_000;
pub const DEFAULT_SEASON_START_HOUR: u8 = 0;
pub const DEFAULT_SEASON_START_MINUTE: u8 = 0;
/// 停戦成立後の不可侵期間デフォルト（Tick）
pub const DEFAULT_CEASEFIRE_DURATION_TICKS: u16 = 50;
/// 勢力設立後の保護期間デフォルト（Tick）
pub const DEFAULT_FACTION_PROTECTION_TICKS: u16 = 20;
/// 勢力設立（分離独立含む）のインターバルデフォルト（Tick）
pub const DEFAULT_FACTION_CREATE_COOLDOWN_TICKS: u16 = 20;
/// 同一勢力への参加申請再送禁止期間（秒、固定60分）
pub const JOIN_REQUEST_COOLDOWN_SECS: i64 = 60 * 60;
/// 分離独立時の持ち出し領土最小割合デフォルト（%）
pub const DEFAULT_SECESSION_TERRITORY_MIN_PCT: u8 = 25;
/// 分離独立時の持ち出し領土最大割合デフォルト（%）
pub const DEFAULT_SECESSION_TERRITORY_MAX_PCT: u8 = 75;
/// 通常塗りのユーザー別レート上限デフォルト（回/秒）
pub const DEFAULT_PAINT_MAX_PER_SEC: u16 = 20;
/// 通常塗りのユーザー別バースト上限デフォルト（回）
pub const DEFAULT_PAINT_BURST: u16 = 20;
/// マス色変更のユーザー別レート上限デフォルト（回/秒）
pub const DEFAULT_RECOLOR_MAX_PER_SEC: u16 = 20;
/// マス色変更のユーザー別バースト上限デフォルト（回）
pub const DEFAULT_RECOLOR_BURST: u16 = 20;
/// 盤面操作レート制限（通常塗り・色変更）の個別設定上限
pub const MAX_ACTION_RATE_LIMIT: u16 = 200;
/// マス色変更のユーザー別制限強化しきい値デフォルト（回数、0 で無効）
pub const DEFAULT_RECOLOR_PENALTY_THRESHOLD: u32 = 1000;
/// マス色変更のカウント対象時間デフォルト（分）
pub const DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES: u16 = 10;
/// マス色変更のサーバー全体上限デフォルト（回/秒、0 で無制限）
pub const DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC: u16 = 100;

/// 領土開発度の最小値（全領有マスは1から開始）
pub const MIN_OWNED_DEVELOPMENT: u8 = 1;
/// 領土開発度の標準上限
pub const DEFAULT_MAX_DEVELOPMENT: u8 = 5;
/// 領土開発度の設定上限
pub const MAX_DEVELOPMENT_LIMIT: u8 = 5;
/// 開発度1の中核マスが1決算あたり産出する勢力ポイントの標準値
pub const DEFAULT_DEV1_CORE_POINT_INCOME: u32 = 10;
/// 占領地1マスあたり基本維持費（勢力ポイント）の標準値
pub const DEFAULT_OCCUPIED_BASE_UPKEEP: u32 = 1;
/// 勢力ポイント決算間隔（Tick）の標準値
pub const DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS: u16 = 10;
/// 勢力ポイントによる旧・全メンバーAP満杯の標準費用（v31移行互換用）
pub const DEFAULT_POINT_AP_REFILL_ALL_COST: i64 = 100_000;
/// 勢力ポイントによるAP均等配布の標準費用
pub const DEFAULT_POINT_AP_DISTRIBUTION_COST: i64 = 300_000;
/// 勢力ポイントによるAP均等配布の標準配布Tick数
pub const DEFAULT_POINT_AP_DISTRIBUTION_TICKS: u16 = 100;
/// 勢力ポイントによるAP均等配布の標準クールダウン（Tick）
pub const DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS: u16 = 10;
/// 補給切れ（非包囲）の占領地が空き地に戻るまでの標準 Tick 数（0 で無効）
pub const DEFAULT_SUPPLY_CUT_ABANDON_TICKS: u8 = 10;
/// 補給切れ消滅までの必要 Tick 数の上限
pub const MAX_SUPPLY_CUT_ABANDON_TICKS: u8 = 100;
/// 保護国の決算純利益から宗主国へ移転する標準割合（%）
pub const DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT: u8 = 50;

fn default_max_development() -> u8 {
    DEFAULT_MAX_DEVELOPMENT
}

fn default_dev1_core_point_income() -> u32 {
    DEFAULT_DEV1_CORE_POINT_INCOME
}

fn default_occupied_base_upkeep() -> u32 {
    DEFAULT_OCCUPIED_BASE_UPKEEP
}

fn default_point_settlement_interval_ticks() -> u16 {
    DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS
}

fn default_point_ap_refill_all_cost() -> i64 {
    DEFAULT_POINT_AP_REFILL_ALL_COST
}

fn default_point_ap_distribution_cost() -> i64 {
    DEFAULT_POINT_AP_DISTRIBUTION_COST
}

fn default_point_ap_distribution_ticks() -> u16 {
    DEFAULT_POINT_AP_DISTRIBUTION_TICKS
}

fn default_point_ap_grant_cooldown_ticks() -> u16 {
    DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS
}

/// AP均等配布の抽選範囲 `(min_total, max_total)` を算出する。
/// 通常補充範囲（`refill_min..=refill_max`）と配布Tick数のみを使い、終盤倍率・赤字半減は適用しない。
#[inline]
pub fn ap_distribution_range(
    refill_min: i64,
    refill_max: i64,
    distribution_ticks: u16,
) -> (i64, i64) {
    let min_r = refill_min.max(0);
    let max_r = refill_max.max(min_r);
    let ticks = i64::from(distribution_ticks);
    (min_r.saturating_mul(ticks), max_r.saturating_mul(ticks))
}

/// 注入された乱数生成器を用いて、AP均等配布の総量を `min_total..=max_total` から一様に1回抽選する。
#[inline]
pub fn sample_ap_distribution_total_with_rng<R: rand::Rng + ?Sized>(
    refill_min: i64,
    refill_max: i64,
    distribution_ticks: u16,
    rng: &mut R,
) -> i64 {
    let (min_total, max_total) = ap_distribution_range(refill_min, refill_max, distribution_ticks);
    if max_total <= min_total {
        return min_total;
    }
    rng.gen_range(min_total..=max_total)
}

/// AP均等配布の計算結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApDistributionPlan {
    pub drawn_total_ap: i64,
    pub member_count: i64,
    pub per_member_ap: i64,
    pub actual_total_ap: i64,
    /// AP が実際に増加した `(user_id, next_ap)`
    pub updates: Vec<(i64, i64)>,
}

/// 抽選済み総 AP を全メンバー（オフライン含む）で切り捨て等分し、上限クランプ後の実配布計画を計算する。
/// 満杯メンバーも人数に含め、余り・上限超過分は再配分せず、既に上限超過のメンバーは既存 AP を減らさない。
pub fn plan_ap_distribution(
    members: &[(i64, i64)],
    drawn_total_ap: i64,
    eff_max_ap: i64,
) -> ApDistributionPlan {
    let member_count = members.len() as i64;
    if member_count == 0 || drawn_total_ap <= 0 || eff_max_ap <= 0 {
        return ApDistributionPlan {
            drawn_total_ap: drawn_total_ap.max(0),
            member_count,
            per_member_ap: 0,
            actual_total_ap: 0,
            updates: Vec::new(),
        };
    }
    let per_member_ap = drawn_total_ap / member_count;
    if per_member_ap <= 0 {
        return ApDistributionPlan {
            drawn_total_ap,
            member_count,
            per_member_ap: 0,
            actual_total_ap: 0,
            updates: Vec::new(),
        };
    }
    let mut updates = Vec::new();
    let mut actual_total_ap: i64 = 0;
    for &(uid, cur_ap) in members {
        if cur_ap >= eff_max_ap {
            continue;
        }
        let next_ap = cur_ap.saturating_add(per_member_ap).min(eff_max_ap);
        let gained = next_ap.saturating_sub(cur_ap);
        if gained > 0 {
            actual_total_ap = actual_total_ap.saturating_add(gained);
            updates.push((uid, next_ap));
        }
    }
    ApDistributionPlan {
        drawn_total_ap,
        member_count,
        per_member_ap,
        actual_total_ap,
        updates,
    }
}

fn default_supply_cut_abandon_ticks() -> u8 {
    DEFAULT_SUPPLY_CUT_ABANDON_TICKS
}

fn default_protectorate_point_tribute_pct() -> u8 {
    DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT
}

/// 1マスの決算1回あたり勢力ポイント産出量を算出する（中核マスのみ・非中核や開発度0は0）
#[inline]
pub fn cell_settlement_income(is_core: bool, dev: u8, dev1_income: u32) -> u64 {
    if !is_core || dev == 0 {
        return 0;
    }
    let base = u64::from(dev1_income);
    if dev == 1 {
        return base;
    }
    let dev2 = base.saturating_mul(5) / 2;
    if dev == 2 {
        return dev2;
    }
    dev2.saturating_mul(1u64 << (dev - 2).min(20))
}

/// 占領地1マスの決算1回あたり維持費（勢力ポイント）を算出する
#[inline]
pub fn occupied_cell_upkeep(
    dist: usize,
    base_upkeep: u32,
    cfg: &CostConfig,
    no_own_port: bool,
    is_war_enemy_old_core: bool,
) -> u64 {
    let excess = dist.saturating_sub(cfg.core_distance_threshold as usize);
    let steps = if excess == 0 {
        0usize
    } else {
        excess.div_ceil(cfg.core_distance_step.max(1) as usize)
    };
    let rate = cfg.core_distance_rate.round().clamp(0.0, 10.0) as u64;
    let mut cost = u64::from(base_upkeep).saturating_add((steps as u64).saturating_mul(rate));
    if no_own_port {
        cost = cost.saturating_mul(2);
    }
    if is_war_enemy_old_core {
        cost = cost.saturating_mul(2);
    }
    cost
}

/// 保護国の決算純利益から宗主国移転額と保護国残存額を計算する（端数切り捨て・赤字以下は移転なし）
#[inline]
pub fn compute_protectorate_tribute(net_profit: i64, tribute_pct: u8) -> (i64, i64) {
    if net_profit <= 0 || tribute_pct == 0 {
        return (0, net_profit);
    }
    let tribute = ((i128::from(net_profit) * i128::from(tribute_pct.min(100))) / 100) as i64;
    (tribute, net_profit - tribute)
}

/// 勢力ポイント残高に応じた1TickのAP補充量を計算する（赤字時は半減・端数切り捨て）
#[inline]
pub fn effective_ap_refill_gain(base_gain: i64, faction_points: i64) -> i64 {
    if base_gain <= 0 {
        0
    } else if faction_points < 0 {
        base_gain / 2
    } else {
        base_gain
    }
}

/// 滅亡させた勢力から獲得する勢力ポイントを計算する（正の残高のみ半分・端数切り捨て）
#[inline]
pub fn extinction_point_loot(victim_points: i64) -> i64 {
    if victim_points > 0 {
        victim_points / 2
    } else {
        0
    }
}

fn default_secession_min_cluster() -> u32 {
    100
}

fn default_secession_ap_cost() -> u32 {
    500
}

fn default_secession_min_ticks() -> u32 {
    50
}

/// 管理者コンソールから動的に変更可能な領土・中核バランス設定
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameRulesConfig {
    pub max_layers: u8,
    pub initial_core_quota: u32,
    pub assimilation_required_ticks: u8,
    pub assimilation_max_distance: u16,
    pub overseas_assimilation_max_distance: u16,
    pub old_core_ttl_ticks: u8,
    pub encirclement_capture_ticks: u8,
    pub tick_interval_minutes: u32,
    pub max_ticks: u32,
    /// max_ticks が暦に追従する自動設定かどうか（旧データでは None となり現行サイクルとの一致で補完する）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ticks_auto: Option<bool>,
    /// JSTの起点年月（YYYYMM）
    pub season_origin_month: u32,
    pub season_months: u32,
    /// 終了済みの保存数。0は無制限。
    pub timelapse_retention: u32,
    pub season_start_day: u8,
    pub season_start_hour: u8,
    pub season_start_minute: u8,
    #[serde(default)]
    pub faction_max_members: u16,
    pub alliance_max_members: u16,
    pub alliance_rejoin_cooldown_ticks: u16,
    #[serde(default = "default_ceasefire_alliance_ban_ticks")]
    pub ceasefire_alliance_ban_ticks: u16,
    #[serde(default = "default_protectorate_point_tribute_pct")]
    pub protectorate_point_tribute_pct: u8,
    #[serde(default)]
    pub protectorate_max_subjects: u16,
    #[serde(default = "default_protectorate_suzerain_rank_limit")]
    pub protectorate_suzerain_rank_limit: u16,
    #[serde(default = "default_protectorate_rejoin_cooldown_ticks")]
    pub protectorate_rejoin_cooldown_ticks: u16,
    #[serde(default = "default_ceasefire_proposal_ticks")]
    pub ceasefire_proposal_ticks: u16,
    #[serde(default = "default_ceasefire_grace_ticks")]
    pub ceasefire_grace_ticks: u16,
    #[serde(default = "default_ceasefire_expiry_cooldown_ticks")]
    pub ceasefire_expiry_cooldown_ticks: u16,
    pub ceasefire_duration_ticks: u16,
    pub faction_protection_ticks: u16,
    pub faction_create_cooldown_ticks: u16,
    #[serde(default = "default_secession_min_cluster")]
    pub secession_min_cluster: u32,
    #[serde(default = "default_secession_ap_cost")]
    pub secession_ap_cost: u32,
    #[serde(default = "default_secession_min_ticks")]
    pub secession_min_ticks: u32,
    pub secession_territory_min_pct: u8,
    pub secession_territory_max_pct: u8,
    pub paint_max_per_sec: u16,
    pub paint_burst: u16,
    pub recolor_max_per_sec: u16,
    pub recolor_burst: u16,
    pub recolor_penalty_threshold: u32,
    pub recolor_penalty_window_minutes: u16,
    pub recolor_global_max_per_sec: u16,
    #[serde(default = "default_max_development")]
    pub max_development: u8,
    #[serde(default = "default_dev1_core_point_income")]
    pub dev1_core_point_income: u32,
    #[serde(default = "default_occupied_base_upkeep")]
    pub occupied_base_upkeep: u32,
    #[serde(default = "default_point_settlement_interval_ticks")]
    pub point_settlement_interval_ticks: u16,
    #[serde(default = "default_point_ap_refill_all_cost")]
    pub point_ap_refill_all_cost: i64,
    #[serde(default = "default_point_ap_distribution_cost")]
    pub point_ap_distribution_cost: i64,
    #[serde(default = "default_point_ap_distribution_ticks")]
    pub point_ap_distribution_ticks: u16,
    #[serde(default = "default_point_ap_grant_cooldown_ticks")]
    pub point_ap_grant_cooldown_ticks: u16,
    #[serde(default = "default_supply_cut_abandon_ticks")]
    pub supply_cut_abandon_ticks: u8,
}

fn default_ceasefire_proposal_ticks() -> u16 { 20 }
fn default_ceasefire_grace_ticks() -> u16 { 10 }
fn default_ceasefire_expiry_cooldown_ticks() -> u16 { 0 }
fn default_protectorate_suzerain_rank_limit() -> u16 { 5 }
fn default_ceasefire_alliance_ban_ticks() -> u16 { 100 }
fn default_protectorate_rejoin_cooldown_ticks() -> u16 { 100 }

impl Default for GameRulesConfig {
    fn default() -> Self {
        use chrono::Datelike;
        let now = chrono::Utc::now().with_timezone(&crate::season::jst_offset());
        let mut rules = Self {
            max_layers: MAX_LAYERS,
            initial_core_quota: INITIAL_CORE_QUOTA,
            assimilation_required_ticks: ASSIMILATION_REQUIRED_TICKS,
            assimilation_max_distance: DEFAULT_ASSIMILATION_MAX_DISTANCE,
            overseas_assimilation_max_distance: DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
            old_core_ttl_ticks: OLD_CORE_TTL_TICKS,
            encirclement_capture_ticks: DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
            tick_interval_minutes: DEFAULT_TICK_INTERVAL_MINUTES,
            max_ticks: 0,
            max_ticks_auto: None,
            season_origin_month: now.year() as u32 * 100 + now.month(),
            season_months: 1,
            timelapse_retention: 0,
            season_start_day: 1,
            season_start_hour: DEFAULT_SEASON_START_HOUR,
            season_start_minute: DEFAULT_SEASON_START_MINUTE,
            faction_max_members: 0,
            alliance_max_members: 0,
            alliance_rejoin_cooldown_ticks: 0,
            ceasefire_alliance_ban_ticks: default_ceasefire_alliance_ban_ticks(),
            protectorate_point_tribute_pct: DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT,
            protectorate_max_subjects: 0,
            protectorate_suzerain_rank_limit: default_protectorate_suzerain_rank_limit(),
            protectorate_rejoin_cooldown_ticks: default_protectorate_rejoin_cooldown_ticks(),
            ceasefire_proposal_ticks: default_ceasefire_proposal_ticks(),
            ceasefire_grace_ticks: default_ceasefire_grace_ticks(),
            ceasefire_expiry_cooldown_ticks: default_ceasefire_expiry_cooldown_ticks(),
            ceasefire_duration_ticks: DEFAULT_CEASEFIRE_DURATION_TICKS,
            faction_protection_ticks: DEFAULT_FACTION_PROTECTION_TICKS,
            faction_create_cooldown_ticks: DEFAULT_FACTION_CREATE_COOLDOWN_TICKS,
            secession_min_cluster: default_secession_min_cluster(),
            secession_ap_cost: default_secession_ap_cost(),
            secession_min_ticks: default_secession_min_ticks(),
            secession_territory_min_pct: DEFAULT_SECESSION_TERRITORY_MIN_PCT,
            secession_territory_max_pct: DEFAULT_SECESSION_TERRITORY_MAX_PCT,
            paint_max_per_sec: DEFAULT_PAINT_MAX_PER_SEC,
            paint_burst: DEFAULT_PAINT_BURST,
            recolor_max_per_sec: DEFAULT_RECOLOR_MAX_PER_SEC,
            recolor_burst: DEFAULT_RECOLOR_BURST,
            recolor_penalty_threshold: DEFAULT_RECOLOR_PENALTY_THRESHOLD,
            recolor_penalty_window_minutes: DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES,
            recolor_global_max_per_sec: DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC,
            max_development: DEFAULT_MAX_DEVELOPMENT,
            dev1_core_point_income: DEFAULT_DEV1_CORE_POINT_INCOME,
            occupied_base_upkeep: DEFAULT_OCCUPIED_BASE_UPKEEP,
            point_settlement_interval_ticks: DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
            point_ap_refill_all_cost: DEFAULT_POINT_AP_REFILL_ALL_COST,
            point_ap_distribution_cost: DEFAULT_POINT_AP_DISTRIBUTION_COST,
            point_ap_distribution_ticks: DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
            point_ap_grant_cooldown_ticks: DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
            supply_cut_abandon_ticks: DEFAULT_SUPPLY_CUT_ABANDON_TICKS,
        };
        rules.max_ticks = crate::season::SeasonSchedule::from_rules(rules).max_ticks(1);
        rules
    }
}

impl GameRulesConfig {
    /// 指定サイクル時点で max_ticks が暦追従設定かどうかを返す。
    /// 明示保存済み (`max_ticks_auto`) を優先し、旧データ (`None`) は現行サイクルの暦上限との一致で判定する。
    pub fn is_max_ticks_auto_for_cycle(&self, cycle_id: i64) -> bool {
        match self.max_ticks_auto {
            Some(auto) => auto,
            None => {
                let schedule = crate::season::SeasonSchedule::from_rules(*self);
                self.max_ticks == 0 || self.max_ticks == schedule.max_ticks(cycle_id)
            }
        }
    }

    /// 暦に追従する上限だけを更新し、管理者指定の固定上限は引き継ぐ。
    pub fn for_cycle(self, previous: i64, next: i64) -> Self {
        if self.is_max_ticks_auto_for_cycle(previous) {
            let schedule = crate::season::SeasonSchedule::from_rules(self);
            Self {
                max_ticks: schedule.max_ticks(next),
                max_ticks_auto: Some(true),
                ..self
            }
        } else {
            Self {
                max_ticks_auto: Some(false),
                ..self
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_LAYERS_LIMIT).contains(&self.max_layers) {
            return Err(format!(
                "重ね塗り最大層数は 1〜{} で指定してください",
                MAX_LAYERS_LIMIT
            ));
        }
        if !(1..=MAX_INITIAL_CORE_QUOTA).contains(&self.initial_core_quota) {
            return Err("初期中核付与枠は 1〜1000 で指定してください".into());
        }
        if !(1..=MAX_ASSIMILATION_REQUIRED_TICKS).contains(&self.assimilation_required_ticks) {
            return Err("自然中核化までの時間は 1〜100 Tick で指定してください".into());
        }
        if self.assimilation_max_distance > 50 {
            return Err("自然中核化の範囲は 0（無制限）または 1〜50 マスで指定してください".into());
        }
        if self.overseas_assimilation_max_distance > 1000 {
            return Err("海越え自然中核化の範囲は 0（無制限）または 1〜1000 マスで指定してください".into());
        }
        if self.old_core_ttl_ticks > MAX_OLD_CORE_TTL_TICKS {
            return Err("旧中核履歴の保持時間は 0〜100 Tick で指定してください".into());
        }
        if self.encirclement_capture_ticks > MAX_ENCIRCLEMENT_CAPTURE_TICKS {
            return Err("包囲陥落までの必要Tickは 0（無効）または 1〜100 Tick で指定してください".into());
        }
        if !(1..=1440).contains(&self.tick_interval_minutes) {
            return Err("Tick間隔は 1〜1440 分の範囲で指定してください".into());
        }
        if !(1..=MAX_TICKS_LIMIT).contains(&self.max_ticks) {
            return Err("ゲーム終了Tick数は 1〜100000 の範囲で指定してください".into());
        }
        if !(1000..=9999).contains(&(self.season_origin_month / 100))
            || !(1..=12).contains(&(self.season_origin_month % 100)) {
            return Err("起点年月が不正です".into());
        }
        if self.season_months == 0 || !(1..=31).contains(&self.season_start_day) {
            return Err("期間は1か月以上、開幕日は1〜31日で指定してください".into());
        }
        if self.season_start_hour >= 24 {
            return Err("開幕時（JST）は 0〜23 の範囲で指定してください".into());
        }
        if self.season_start_minute >= 60 {
            return Err("開幕分（JST）は 0〜59 の範囲で指定してください".into());
        }
        crate::season::SeasonSchedule::from_rules(*self).check_frame_limit()?;
        if self.ceasefire_alliance_ban_ticks > 1000 {
            return Err("停戦による同盟加入禁止期間は0〜1000 Tickで指定してください".into());
        }
        if self.alliance_rejoin_cooldown_ticks > 1000 {
            return Err("同盟再加盟の待機期間は 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.protectorate_point_tribute_pct > 90 {
            return Err("保護国の純利益移転割合は 0〜90% の範囲で指定してください".into());
        }
        if self.protectorate_max_subjects > 50 {
            return Err("保護国の最大保有数は 0（無制限）または 1〜50 の範囲で指定してください".into());
        }
        if self.protectorate_suzerain_rank_limit > 1000 {
            return Err("保護国を持てる順位上限は 0（無制限）または 1〜1000 の範囲で指定してください".into());
        }
        if self.protectorate_rejoin_cooldown_ticks > 1000 {
            return Err("保護国再締結の待機期間は 0〜1000 Tick の範囲で指定してください".into());
        }
        if !(1..=1000).contains(&self.ceasefire_proposal_ticks) {
            return Err("停戦提案の有効期限は 1〜1000 Tick の範囲で指定してください".into());
        }
        if !(0..=1000).contains(&self.ceasefire_grace_ticks) {
            return Err("停戦発効猶予は 0〜1000 Tick の範囲で指定してください".into());
        }
        if !(0..=1000).contains(&self.ceasefire_expiry_cooldown_ticks) {
            return Err("自動失効後の再提案制限は 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.ceasefire_duration_ticks > 1000 {
            return Err("停戦期間は 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.faction_protection_ticks > 1000 {
            return Err("勢力設立後の保護期間は 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.faction_create_cooldown_ticks > 1000 {
            return Err("勢力設立のインターバルは 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.secession_min_cluster > 1_000_000 || self.secession_ap_cost > 10_000 || self.secession_min_ticks > 1000 {
            return Err("分離独立の地盤は100万マス、消費APは10000、所属期間は1000 Tickまでです".into());
        }
        if !(1..=100).contains(&self.secession_territory_min_pct) {
            return Err("分離独立の持ち出し最小割合は 1〜100% で指定してください".into());
        }
        if !(1..=100).contains(&self.secession_territory_max_pct) {
            return Err("分離独立の持ち出し最大割合は 1〜100% で指定してください".into());
        }
        if self.secession_territory_min_pct > self.secession_territory_max_pct {
            return Err("分離独立の持ち出し最小割合は最大割合以下で指定してください".into());
        }
        if !(1..=MAX_ACTION_RATE_LIMIT).contains(&self.paint_max_per_sec) {
            return Err(format!(
                "通常塗りの上限は 1〜{} 回/秒で指定してください",
                MAX_ACTION_RATE_LIMIT
            ));
        }
        if !(1..=MAX_ACTION_RATE_LIMIT).contains(&self.paint_burst) {
            return Err(format!(
                "通常塗りのバースト上限は 1〜{} 回で指定してください",
                MAX_ACTION_RATE_LIMIT
            ));
        }
        if !(1..=MAX_ACTION_RATE_LIMIT).contains(&self.recolor_max_per_sec) {
            return Err(format!(
                "色変更の上限は 1〜{} 回/秒で指定してください",
                MAX_ACTION_RATE_LIMIT
            ));
        }
        if !(1..=MAX_ACTION_RATE_LIMIT).contains(&self.recolor_burst) {
            return Err(format!(
                "色変更のバースト上限は 1〜{} 回で指定してください",
                MAX_ACTION_RATE_LIMIT
            ));
        }
        if self.recolor_penalty_threshold > 100_000 {
            return Err("色変更の制限強化しきい値は 0（無効）または 1〜100000 回で指定してください".into());
        }
        if !(1..=1440).contains(&self.recolor_penalty_window_minutes) {
            return Err("色変更のカウント対象時間は 1〜1440 分の範囲で指定してください".into());
        }
        if self.recolor_global_max_per_sec > 1000 {
            return Err("色変更のサーバー全体上限は 0（無制限）または 1〜1000 回/秒で指定してください".into());
        }
        if !(1..=MAX_DEVELOPMENT_LIMIT).contains(&self.max_development) {
            return Err(format!(
                "開発度上限は 1〜{} の範囲で指定してください",
                MAX_DEVELOPMENT_LIMIT
            ));
        }
        if !(1..=100_000).contains(&self.dev1_core_point_income) {
            return Err("開発度1の中核産出量は 1〜100000 の範囲で指定してください".into());
        }
        if self.occupied_base_upkeep > 10_000 {
            return Err("占領地の基本維持費は 0〜10000 の範囲で指定してください".into());
        }
        if !(1..=1000).contains(&self.point_settlement_interval_ticks) {
            return Err("勢力ポイント決算間隔は 1〜1000 Tick の範囲で指定してください".into());
        }
        if !(1..=1_000_000_000).contains(&self.point_ap_distribution_cost) {
            return Err("APチャージの費用は 1〜1000000000 の範囲で指定してください".into());
        }
        if !(1..=1000).contains(&self.point_ap_distribution_ticks) {
            return Err("APチャージの配布Tick数は 1〜1000 Tick の範囲で指定してください".into());
        }
        if self.point_ap_grant_cooldown_ticks > 1000 {
            return Err("APチャージクールダウンは 0〜1000 Tick の範囲で指定してください".into());
        }
        if self.supply_cut_abandon_ticks > MAX_SUPPLY_CUT_ABANDON_TICKS {
            return Err(format!(
                "補給切れ消滅までの必要Tickは 0（無効）または 1〜{} Tick で指定してください",
                MAX_SUPPLY_CUT_ABANDON_TICKS
            ));
        }
        Ok(())
    }

}

pub const DEFAULT_CORE_DISTANCE_THRESHOLD: u16 = 15;
pub const DEFAULT_CORE_DISTANCE_STEP: u16 = 10;
pub const DEFAULT_CORE_DISTANCE_RATE: f64 = 1.0;
/// 包囲中の敵クラスタへの攻撃ボーナス割引率デフォルト（%、0 で無効）
pub const DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT: u8 = 45;
/// 包囲攻撃ボーナス割引率の上限（%）
pub const MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT: u8 = 90;
/// マス開発 AP 基本コストの標準値（開発度1→2は1倍、2→3は2倍、3→4は3倍、4→5は4倍）
pub const DEFAULT_DEV_AP_BASE_COST: u16 = 50;

fn default_dev_ap_base_cost() -> u16 {
    DEFAULT_DEV_AP_BASE_COST
}

/// 管理者コンソールから動的に変更可能なアクションコスト・中核距離設定
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct CostConfig {
    pub claim_cost: u16,
    pub reinforce_cost: u16,
    pub enemy_normal_multiplier: f64,
    pub enemy_core_multiplier: f64,
    pub core_distance_threshold: u16,
    pub core_distance_step: u16,
    pub core_distance_rate: f64,
    pub encirclement_attack_discount_pct: u8,
    #[serde(default = "default_dev_ap_base_cost")]
    pub dev_ap_base_cost: u16,
}

impl Default for CostConfig {
    fn default() -> Self {
        Self {
            claim_cost: 1,
            reinforce_cost: 1,
            enemy_normal_multiplier: 1.0,
            enemy_core_multiplier: 1.5,
            core_distance_threshold: DEFAULT_CORE_DISTANCE_THRESHOLD,
            core_distance_step: DEFAULT_CORE_DISTANCE_STEP,
            core_distance_rate: DEFAULT_CORE_DISTANCE_RATE,
            encirclement_attack_discount_pct: DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
            dev_ap_base_cost: DEFAULT_DEV_AP_BASE_COST,
        }
    }
}

impl CostConfig {
    /// 現在の開発度 `current_dev` から 1 段階開発する際の消費 AP を算出する（基本コスト × 開発度）
    #[inline]
    pub fn develop_ap_cost(&self, current_dev: u8) -> u16 {
        let level = u32::from(current_dev.max(MIN_OWNED_DEVELOPMENT));
        u32::from(self.dev_ap_base_cost)
            .saturating_mul(level)
            .min(u32::from(u16::MAX)) as u16
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_for_max_layers(MAX_LAYERS_LIMIT)
    }

    /// 既存 DB に保存済みの旧上限（最大中核距離 999 マス）基準の設定との読み込み互換性を検証する
    pub fn validate_legacy_persisted(&self) -> Result<(), String> {
        self.validate_legacy_for_max_layers(MAX_LAYERS_LIMIT)
    }

    /// 既存 DB に保存済みの旧上限（最大中核距離 999 マス）基準で指定層数上限との整合性を検証する
    pub fn validate_legacy_for_max_layers(&self, max_layers_cap: u8) -> Result<(), String> {
        self.validate_for_max_layers_with_max_core_dist(max_layers_cap, 999)
    }

    pub fn validate_for_max_layers(&self, max_layers_cap: u8) -> Result<(), String> {
        // 1000×1000 盤面で海越え経由を含む最大中核距離 1,998 マスを上限として検証する
        self.validate_for_max_layers_with_max_core_dist(max_layers_cap, 1998)
    }

    fn validate_for_max_layers_with_max_core_dist(
        &self,
        max_layers_cap: u8,
        max_core_dist: usize,
    ) -> Result<(), String> {
        if !(1..=50).contains(&self.claim_cost) {
            return Err("塗り基本コストは 1〜50 AP で指定してください".into());
        }
        if !(1..=50).contains(&self.reinforce_cost) {
            return Err("重ね塗り基本コストは 1〜50 AP で指定してください".into());
        }
        if !(0.1..=50.0).contains(&self.enemy_normal_multiplier) || !self.enemy_normal_multiplier.is_finite() {
            return Err("敵地塗りコスト倍率は 0.1〜50.0 で指定してください".into());
        }
        if !(0.1..=50.0).contains(&self.enemy_core_multiplier) || !self.enemy_core_multiplier.is_finite() {
            return Err("敵地中核塗りコスト倍率は 0.1〜50.0 で指定してください".into());
        }
        if self.core_distance_threshold > 500 {
            return Err("中核距離適用開始閾値は 0〜500 マスで指定してください".into());
        }
        if !(1..=500).contains(&self.core_distance_step) {
            return Err("中核距離ステップは 1〜500 マスで指定してください".into());
        }
        if !(0.0..=10.0).contains(&self.core_distance_rate)
            || !self.core_distance_rate.is_finite()
            || self.core_distance_rate.fract() != 0.0
        {
            return Err("中核距離コスト増加数は 0〜10 の整数で指定してください".into());
        }
        if self.encirclement_attack_discount_pct > MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT {
            return Err(format!(
                "包囲攻撃ボーナス割引率は 0〜{}% で指定してください",
                MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT
            ));
        }
        if !(1..=10_000).contains(&self.dev_ap_base_cost) {
            return Err("開発AP基本コストは 1〜10000 AP で指定してください".into());
        }
        // 最大設定値組み合わせ（最大中核距離時の空き地塗り、または最大層数敵地奪取＋最大中核距離）が u16 上限内に収まるか検証
        let max_enemy_mult = self.enemy_normal_multiplier.max(self.enemy_core_multiplier);
        let max_base_raw = (max_layers_cap as f64) * (self.claim_cost as f64) * max_enemy_mult;
        let max_base_cost = (max_base_raw - 1e-9).ceil().max(1.0);
        let max_core_excess = max_core_dist.saturating_sub(self.core_distance_threshold as usize);
        let max_core_steps = if max_core_excess == 0 {
            0usize
        } else {
            max_core_excess.div_ceil(self.core_distance_step.max(1) as usize)
        };
        let max_core_added_ap = (max_core_steps as f64) * self.core_distance_rate.round();
        let max_claim_cost = (self.claim_cost as f64) + max_core_added_ap;
        let max_enemy_capture_cost = max_base_cost + max_core_added_ap;
        let max_total_cost = max_claim_cost.max(max_enemy_capture_cost);
        if !max_claim_cost.is_finite()
            || !max_enemy_capture_cost.is_finite()
            || max_total_cost > u16::MAX as f64
        {
            return Err(format!(
                "最大想定コスト（{}層敵地奪取または空き地塗り＋中核距離）が上限 65,535 AP を超えるため設定値を見直してください",
                max_layers_cap
            ));
        }
        Ok(())
    }
}

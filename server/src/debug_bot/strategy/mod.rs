//! デバッグ Bot の戦略層（盤面 1 パス要約・自動塗り方針切替・動的ランダム外交）。

mod alliance;
mod ap_plan;
mod auto_paint;
mod board_summary;
mod context;
mod economy;
mod protectorate;
mod war_ceasefire;

pub(crate) use ap_plan::{
    can_diplomacy_declare, is_economy_snapshot_comfortable, load_faction_ap_stats_in_tx,
    load_truce_remaining_in_tx, refresh_faction_ap_plans, ApPlanRefreshInput, ApScale,
    FactionApStats,
};
pub(crate) use auto_paint::apply_auto_paint_strategy_updates;
pub use board_summary::CessionBorderHint;
pub(crate) use board_summary::BoardSummary;
pub(crate) use economy::run_economy_actions_step;

use super::profile::{BotPersonality, BotRng, DebugBotConfig, FactionApPlan};
use crate::state::AppState;
use alliance::{
    step_alliance_formations, step_alliance_joins, step_alliance_leadership, step_alliance_leaves,
};
use context::load_dynamic_diplomacy_context;
use protectorate::{step_protectorate_formations, step_protectorate_releases};
use serde::Serialize;
use std::collections::HashMap;
use war_ceasefire::{step_ally_joins, step_ceasefires, step_war_declarations};

#[derive(Default, Debug, Serialize)]
pub struct StrategyStepReport {
    pub strategy_updates: usize,
    pub wars_declared: usize,
    pub ally_joins: usize,
    pub ceasefires_scheduled: usize,
    pub ceasefires_proposed: usize,
    pub ceasefires_rejected: usize,
    pub campaign_ceasefires_scheduled: usize,
    #[serde(skip)]
    pub defense_started: bool,
    #[serde(skip)]
    pub defense_broken: Vec<i64>,
    pub alliances_formed: usize,
    pub alliances_joined: usize,
    pub alliances_left: usize,
    pub alliances_transferred: usize,
    pub alliances_kicked: usize,
    pub protectorates_formed: usize,
    pub protectorates_released: usize,
    pub protectorate_revolts: usize,
    pub ap_refills_triggered: usize,
    pub invasion_preps_started: usize,
    pub invasion_preps_launched: usize,
    pub truce_preps_active: usize,
    pub defense_reserves_active: usize,
}

const WORLD_SEED_PY: &str = include_str!("../../../../scripts/debug_sim/world_seed.py");

/// `scripts/debug_sim/world_seed.py` の `ALLIANCE_NAMES` を単一ソースとして参照する。
pub(super) fn bot_alliance_names() -> &'static [&'static str] {
    static NAMES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let marker = "ALLIANCE_NAMES: list[str] = [";
        let Some(start_marker) = WORLD_SEED_PY.find(marker) else {
            return Vec::new();
        };
        let rest = &WORLD_SEED_PY[start_marker + marker.len()..];
        let Some(end_offset) = rest.find(']') else {
            return Vec::new();
        };
        let block = &rest[..end_offset];
        block
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                let inner = trimmed.strip_prefix('"')?;
                let end = inner.find('"')?;
                Some(&inner[..end])
            })
            .collect()
    })
}


/// `tx.commit()` 成功後にのみメモリ上・WS へ反映する外交・経済副作用（ロールバック時の漏洩防止）
#[derive(Default, Debug)]
pub(crate) struct DiplomacyPostCommitEffects {
    pub rejected_individual_cooldowns: Vec<(i64, i64)>,
    pub accepted_individual_cooldowns: Vec<(i64, i64)>,
    pub rejected_campaign_cooldowns: Vec<(i64, i64, i64)>,
    /// `(recipient_uids, title, body)`
    pub alliance_notices: Vec<(Vec<i64>, &'static str, String)>,
    /// 同盟途中加盟通知 `((recipient_uid, notification_id)[], body)`
    pub alliance_join_notices: Vec<(Vec<(i64, i64)>, String)>,
    /// AP均等配布で AP が変化した `(user_id, next_ap)`
    pub ap_synced_users: Vec<(i64, i64)>,
    /// AP均等配布を実行した勢力 ID
    pub refilled_factions: Vec<i64>,
}


#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dynamic_diplomacy_step(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    step: u64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    ap_scale: &ApScale,
    faction_ap_stats: &HashMap<i64, FactionApStats>,
    ap_plans: &mut HashMap<i64, FactionApPlan>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    human_fids: &std::collections::HashSet<i64>,
    report: &mut StrategyStepReport,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error> {
    run_dynamic_diplomacy_step_inner(
        state,
        tx,
        season_id,
        step,
        summary,
        economy_by_fid,
        faction_points,
        ap_scale,
        faction_ap_stats,
        ap_plans,
        config,
        personalities,
        rng,
        war_grudges,
        human_fids,
        report,
        || state.current_tick_number(),
    )
    .await
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_dynamic_diplomacy_step_with_ev_tick<F>(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    report: &mut StrategyStepReport,
    read_ev_tick: F,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error>
where
    F: FnOnce() -> u32,
{
    let empty = std::collections::HashSet::new();
    let ap_scale = ApScale::from_state(state);
    let empty_ap_stats = HashMap::new();
    let mut empty_ap_plans = HashMap::new();
    run_dynamic_diplomacy_step_inner(
        state,
        tx,
        season_id,
        0,
        summary,
        economy_by_fid,
        faction_points,
        &ap_scale,
        &empty_ap_stats,
        &mut empty_ap_plans,
        config,
        personalities,
        rng,
        war_grudges,
        &empty,
        report,
        read_ev_tick,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_dynamic_diplomacy_step_inner<F>(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    step: u64,
    summary: &BoardSummary,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    faction_points: &HashMap<i64, i64>,
    ap_scale: &ApScale,
    faction_ap_stats: &HashMap<i64, FactionApStats>,
    ap_plans: &mut HashMap<i64, FactionApPlan>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    war_grudges: &[(i64, i64)],
    human_fids: &std::collections::HashSet<i64>,
    report: &mut StrategyStepReport,
    read_ev_tick: F,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error>
where
    F: FnOnce() -> u32,
{
    let mut effects = DiplomacyPostCommitEffects::default();
    let mut ctx = load_dynamic_diplomacy_context(tx, season_id, summary).await?;
    ctx.human_fids = human_fids.clone();
    let rules = state.current_game_rules();

    step_war_declarations(tx, season_id, step, summary, economy_by_fid, faction_points, ap_scale, faction_ap_stats, ap_plans, config, personalities, rng, war_grudges, &mut ctx, report).await?;
    step_ally_joins(tx, season_id, summary, ap_scale, faction_ap_stats, ap_plans, config, personalities, rng, &mut ctx, report).await?;
    step_ceasefires(state, tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, &mut effects, report).await?;
    // 旧実装と同様、宣戦・途中参戦・停戦完了後かつ同盟脱退直前に記録用 Tick を一度だけ採番する。
    ctx.ev_tick = i64::from(read_ev_tick());
    step_alliance_leaves(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_alliance_leadership(tx, season_id, summary, config, personalities, rng, &mut ctx, &mut effects, report).await?;
    step_alliance_formations(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_alliance_joins(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, &mut effects, report).await?;
    step_protectorate_releases(tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;
    step_protectorate_formations(state, tx, season_id, summary, config, personalities, rng, &rules, &mut ctx, report).await?;

    Ok(effects)
}

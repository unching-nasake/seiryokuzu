//! 勢力ごとの戦略的 AP 運用計画（侵攻準備・停戦明け備蓄・防衛備蓄・開戦バースト）。

use super::board_summary::BoardSummary;
use super::context::war_pair;
use super::StrategyStepReport;
use crate::board::{FactionEconomySnapshot, GameRulesConfig, MAX_AUTO_PAINT_RESERVE_AP};
use crate::debug_bot::profile::{BotPersonality, BotRng, DebugBotConfig, FactionApPlan};
use crate::state::AppState;
use sqlx::{Row, SqliteConnection};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 勢力ごとの Bot 操作対象メンバー AP 集計値
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FactionApStats {
    pub member_count: usize,
    pub total_ap: i64,
    pub avg_ap: i64,
    pub max_ap: i64,
    pub min_ap: i64,
}

/// AP 設定（有効上限・平均補充量）から目標備蓄 AP を算出するスケール。
///
/// デフォルト設定は `max_ap = 10_000`・`refill = 10..50`（平均 30 AP/tick）のため、
/// `max_ap` 比率だけを使うと永久に貯まらない。目標 tick 数 × 平均補充量を基本とし、
/// `eff_max_ap` の上限割合と `MAX_AUTO_PAINT_RESERVE_AP` でクランプする。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ApScale {
    pub eff_max_ap: i64,
    pub avg_refill: i64,
}

impl ApScale {
    pub(crate) fn from_state(state: &AppState) -> Self {
        let (eff_max_ap, refill_min, refill_max) = state.effective_ap_bounds_at(chrono::Utc::now());
        Self::from_bounds(eff_max_ap, refill_min, refill_max)
    }

    pub(crate) fn from_bounds(eff_max_ap: i64, refill_min: i64, refill_max: i64) -> Self {
        let safe_max = eff_max_ap.max(0);
        let lo = refill_min.max(0);
        let hi = refill_max.max(lo);
        let avg_refill = lo.saturating_add(hi).saturating_div(2).max(1);
        Self {
            eff_max_ap: safe_max,
            avg_refill,
        }
    }

    pub(crate) fn target_ap_for_ticks(&self, ticks: i64, max_pct: i64) -> i64 {
        if self.eff_max_ap <= 0 || max_pct <= 0 {
            return 0;
        }
        let cap = self
            .eff_max_ap
            .saturating_mul(max_pct)
            .saturating_div(100)
            .min(MAX_AUTO_PAINT_RESERVE_AP)
            .max(0);
        if cap == 0 {
            return 0;
        }
        let raw = self.avg_refill.saturating_mul(ticks.max(1));
        raw.clamp(self.avg_refill.min(cap), cap)
    }

    pub(crate) fn invasion_target_ap(&self, p: BotPersonality) -> i64 {
        self.target_ap_for_ticks(p.invasion_prep_ticks(), 50)
    }

    pub(crate) fn truce_prep_target_ap(&self, p: BotPersonality, offensive: bool) -> i64 {
        if offensive {
            self.target_ap_for_ticks(p.invasion_prep_ticks().min(4), 45)
        } else {
            self.target_ap_for_ticks(3, 40)
        }
    }

    pub(crate) fn defense_reserve_target_ap(&self, p: BotPersonality, strong_threat: bool) -> i64 {
        if p == BotPersonality::Defensive {
            self.target_ap_for_ticks(2, 30)
        } else if strong_threat {
            self.target_ap_for_ticks(2, 25)
        } else {
            self.target_ap_for_ticks(1, 15)
        }
    }

    pub(crate) fn min_immediate_war_ap(&self) -> i64 {
        self.target_ap_for_ticks(1, 20)
    }

    pub(crate) fn truce_prep_window_ticks(rules: &GameRulesConfig) -> i64 {
        if rules.ceasefire_duration_ticks == 0 {
            return 0;
        }
        (i64::from(rules.ceasefire_duration_ticks) / 3).clamp(3, 10)
    }
}

/// 同時侵攻準備の上限数を算出する。
pub(crate) fn max_concurrent_invasion_preps(alive_bot_count: usize) -> usize {
    (alive_bot_count / 2).max(1)
}

/// 侵攻準備の上限ステップ数を算出する。
///
/// 正の外交間隔では最低限次の外交機会（`diplomacy_interval_steps`）を含め、
/// 一律上限で発動機会が消えないようにする。`0`（外交無効）の場合は `step` を返す。
pub(crate) fn invasion_prep_deadline(step: u64, diplomacy_interval_steps: u64) -> u64 {
    if diplomacy_interval_steps == 0 {
        return step;
    }
    let span = diplomacy_interval_steps.saturating_mul(3).max(8);
    step.saturating_add(span)
}

/// 経済に十分な余裕があるかを判定する（黒字かつ非赤字で、純利益比率またはポイント残高に余力がある）。
pub(crate) fn has_economic_headroom(
    economy_by_fid: Option<&HashMap<u16, FactionEconomySnapshot>>,
    faction_points: &HashMap<i64, i64>,
    fid: i64,
) -> bool {
    let Ok(fid_u16) = u16::try_from(fid) else {
        return false;
    };
    let Some(snap) = economy_by_fid.and_then(|econ| econ.get(&fid_u16)) else {
        return false;
    };
    let pts = faction_points.get(&fid).copied().unwrap_or(0);
    is_economy_snapshot_comfortable(snap, pts)
}

/// 個別の収支スナップショットと保有ポイントから経済余裕を判定する。
pub(crate) fn is_economy_snapshot_comfortable(snap: &FactionEconomySnapshot, pts: i64) -> bool {
    if pts < 0 || snap.net <= 0 {
        return false;
    }
    snap.upkeep == 0
        || snap.net.saturating_mul(4) >= snap.income.max(1)
        || pts >= snap.upkeep.saturating_mul(3)
}

/// Bot 設定上、宣戦布告を伴う侵攻準備が有効かどうかを返す。
pub(crate) fn can_diplomacy_declare(config: &DebugBotConfig) -> bool {
    config.mode.diplomacy_enabled()
        && config.diplomacy_interval_steps > 0
        && config.war_declare_prob > 0.0
}

/// オンライン人間ユーザーを除いた勢力別 AP 集計を読み込む。
pub(crate) async fn load_faction_ap_stats_in_tx(
    tx: &mut SqliteConnection,
    online_user_ids: &HashSet<i64>,
) -> Result<HashMap<i64, FactionApStats>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, faction_id, ap FROM users
         WHERE faction_id > 0
         ORDER BY faction_id ASC, id ASC",
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut stats: HashMap<i64, FactionApStats> = HashMap::new();
    for row in rows {
        let uid: i64 = row.get("id");
        if online_user_ids.contains(&uid) {
            continue;
        }
        let fid: i64 = row.get("faction_id");
        let ap: i64 = row.get::<i64, _>("ap").max(0);
        let entry = stats.entry(fid).or_insert(FactionApStats {
            member_count: 0,
            total_ap: 0,
            avg_ap: 0,
            max_ap: 0,
            min_ap: i64::MAX,
        });
        entry.member_count += 1;
        entry.total_ap = entry.total_ap.saturating_add(ap);
        entry.max_ap = entry.max_ap.max(ap);
        entry.min_ap = entry.min_ap.min(ap);
    }
    for entry in stats.values_mut() {
        if entry.member_count > 0 {
            entry.avg_ap = entry.total_ap / (entry.member_count as i64);
        } else {
            entry.min_ap = 0;
        }
    }
    Ok(stats)
}

/// 進行中の停戦・不可侵（残り tick > 0）を勢力ペア別に読み込む。
pub(crate) async fn load_truce_remaining_in_tx(
    tx: &mut SqliteConnection,
    season_id: i64,
) -> Result<HashMap<(i64, i64), i64>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT faction_a, faction_b, remaining_ticks
         FROM diplomacy_truces
         WHERE season_id = ? AND remaining_ticks > 0",
    )
    .bind(season_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut map: HashMap<(i64, i64), i64> = HashMap::with_capacity(rows.len());
    for row in rows {
        let pair = war_pair(row.get("faction_a"), row.get("faction_b"));
        let rem: i64 = row.get("remaining_ticks");
        map.entry(pair)
            .and_modify(|cur| *cur = (*cur).max(rem))
            .or_insert(rem);
    }
    Ok(map)
}

pub(crate) fn is_protectorate_blocked(
    suzerain_of: &HashMap<i64, i64>,
    alliance_of: &HashMap<i64, i64>,
    a: i64,
    b: i64,
) -> bool {
    if suzerain_of.get(&a) == Some(&b) || suzerain_of.get(&b) == Some(&a) {
        return true;
    }
    if let Some(&suz) = suzerain_of.get(&a) {
        if alliance_of.get(&suz).is_some() && alliance_of.get(&suz) == alliance_of.get(&b) {
            return true;
        }
    }
    if let Some(&suz) = suzerain_of.get(&b) {
        if alliance_of.get(&suz).is_some() && alliance_of.get(&suz) == alliance_of.get(&a) {
            return true;
        }
    }
    false
}

fn territory_of(summary: &BoardSummary, fid: i64) -> usize {
    u16::try_from(fid)
        .ok()
        .and_then(|u| summary.territory.get(&u).copied())
        .unwrap_or(0)
}

fn bloc_territory(
    summary: &BoardSummary,
    alliance_of: &HashMap<i64, i64>,
    alliance_members: &BTreeMap<i64, Vec<i64>>,
    fid: i64,
) -> usize {
    if let Some(&aid) = alliance_of.get(&fid) {
        if let Some(members) = alliance_members.get(&aid) {
            return members.iter().map(|&m| territory_of(summary, m)).sum();
        }
    }
    territory_of(summary, fid)
}

pub(crate) struct ApPlanRefreshInput<'a> {
    pub(crate) step: u64,
    pub(crate) summary: &'a BoardSummary,
    pub(crate) active_wars: &'a HashSet<(i64, i64)>,
    pub(crate) truce_remaining: &'a HashMap<(i64, i64), i64>,
    pub(crate) alliance_of: &'a HashMap<i64, i64>,
    pub(crate) alliance_members: &'a BTreeMap<i64, Vec<i64>>,
    pub(crate) suzerain_of: &'a HashMap<i64, i64>,
    pub(crate) protected_fids: &'a HashSet<i64>,
    pub(crate) human_fids: &'a HashSet<i64>,
    pub(crate) economy_by_fid: Option<&'a HashMap<u16, FactionEconomySnapshot>>,
    pub(crate) faction_points: &'a HashMap<i64, i64>,
    pub(crate) faction_ap_stats: &'a HashMap<i64, FactionApStats>,
    pub(crate) ap_scale: &'a ApScale,
    pub(crate) rules: &'a GameRulesConfig,
    pub(crate) config: &'a DebugBotConfig,
    pub(crate) personalities: &'a HashMap<i64, BotPersonality>,
}

/// 勢力ごとの AP 戦略ステートを戦況・停戦残数・経済・性格に応じて更新する。
pub(crate) fn refresh_faction_ap_plans(
    input: &ApPlanRefreshInput<'_>,
    ap_plans: &mut HashMap<i64, FactionApPlan>,
    rng: &mut BotRng,
    report: &mut StrategyStepReport,
) {
    let mut alive_fids: Vec<i64> = input.summary.territory.keys().map(|&f| i64::from(f)).collect();
    alive_fids.sort_unstable();
    let alive_set: HashSet<i64> = alive_fids.iter().copied().collect();

    // 滅亡済み・人間リーダー勢力は AP 戦略管理から除外する
    ap_plans.retain(|fid, _| alive_set.contains(fid) && !input.human_fids.contains(fid));

    let mut war_fids: HashSet<i64> = HashSet::with_capacity(input.active_wars.len().saturating_mul(2));
    for &(a, b) in input.active_wars {
        war_fids.insert(a);
        war_fids.insert(b);
    }

    let diplomacy_can_declare = can_diplomacy_declare(input.config);
    let alive_bot_count = alive_fids
        .iter()
        .filter(|fid| !input.human_fids.contains(fid))
        .count();
    let max_concurrent_preps = max_concurrent_invasion_preps(alive_bot_count);
    let truce_window = ApScale::truce_prep_window_ticks(input.rules);

    // 1 パス目: 交戦中ステート整理と既存 InvasionPrep の有効性検証・目標値更新
    let mut valid_prep_fids: HashSet<i64> = HashSet::new();
    for &fid in &alive_fids {
        if input.human_fids.contains(&fid) {
            continue;
        }
        if war_fids.contains(&fid) {
            match ap_plans.get(&fid).copied() {
                Some(FactionApPlan::OffensiveBurst { until_step }) if input.step <= until_step => {}
                _ => {
                    ap_plans.remove(&fid);
                }
            }
            continue;
        }

        let Some(existing) = ap_plans.get(&fid).copied() else {
            continue;
        };
        match existing {
            FactionApPlan::OffensiveBurst { .. } => {
                ap_plans.remove(&fid);
            }
            FactionApPlan::PreparingInvasion {
                target_fid,
                started_step,
                deadline_step,
                ..
            } => {
                let Ok(fid_u16) = u16::try_from(fid) else {
                    ap_plans.remove(&fid);
                    continue;
                };
                let Ok(target_u16) = u16::try_from(target_fid) else {
                    ap_plans.remove(&fid);
                    continue;
                };
                let pts = input.faction_points.get(&fid).copied().unwrap_or(0);
                let net = input
                    .economy_by_fid
                    .and_then(|econ| econ.get(&fid_u16))
                    .map_or(0, |s| s.net);
                let severe_deficit = pts < 0 && net < 0;
                let still_adjacent = input
                    .summary
                    .adjacent_factions
                    .get(&fid_u16)
                    .is_some_and(|s| s.contains(&target_u16));
                let same_alliance = input.alliance_of.get(&fid).is_some()
                    && input.alliance_of.get(&fid) == input.alliance_of.get(&target_fid);
                let pair = war_pair(fid, target_fid);
                let target_valid = alive_set.contains(&target_fid)
                    && still_adjacent
                    && !input.human_fids.contains(&target_fid)
                    && !input.protected_fids.contains(&target_fid)
                    && !same_alliance
                    && !is_protectorate_blocked(input.suzerain_of, input.alliance_of, fid, target_fid)
                    && !input.truce_remaining.contains_key(&pair);
                let core_cluster_closed =
                    input.summary.can_declare_war_by_core_cluster(fid_u16);
                if diplomacy_can_declare
                    && core_cluster_closed
                    && input.step <= deadline_step
                    && !input.protected_fids.contains(&fid)
                    && !severe_deficit
                    && target_valid
                {
                    let p = input
                        .personalities
                        .get(&fid)
                        .copied()
                        .unwrap_or(BotPersonality::Expansionist);
                    ap_plans.insert(
                        fid,
                        FactionApPlan::PreparingInvasion {
                            target_fid,
                            target_ap: input.ap_scale.invasion_target_ap(p),
                            started_step,
                            deadline_step,
                        },
                    );
                    valid_prep_fids.insert(fid);
                } else {
                    ap_plans.remove(&fid);
                }
            }
            FactionApPlan::TrucePrep { .. } | FactionApPlan::DefenseReserve { .. } => {}
        }
    }

    let mut active_prep_count = valid_prep_fids.len();

    // 2 パス目: 平時・未準備の勢力に優先度順（停戦明け → 新規侵攻準備 → 防衛備蓄）で計画を割り当てる
    for &fid in &alive_fids {
        if input.human_fids.contains(&fid)
            || war_fids.contains(&fid)
            || valid_prep_fids.contains(&fid)
        {
            continue;
        }
        let Ok(fid_u16) = u16::try_from(fid) else {
            continue;
        };
        let p = input
            .personalities
            .get(&fid)
            .copied()
            .unwrap_or(BotPersonality::Expansionist);
        let my_terr = territory_of(input.summary, fid);
        let my_bloc = bloc_territory(input.summary, input.alliance_of, input.alliance_members, fid);

        let mut hostile_neighbors: Vec<i64> = Vec::new();
        if let Some(adjs) = input.summary.adjacent_factions.get(&fid_u16) {
            for &opp_u16 in adjs {
                let opp = i64::from(opp_u16);
                if opp == fid || !alive_set.contains(&opp) {
                    continue;
                }
                if input.alliance_of.get(&fid).is_some()
                    && input.alliance_of.get(&fid) == input.alliance_of.get(&opp)
                {
                    continue;
                }
                if is_protectorate_blocked(input.suzerain_of, input.alliance_of, fid, opp) {
                    continue;
                }
                hostile_neighbors.push(opp);
            }
        }

        // 優先 1: 停戦・不可侵の終了間近なら防衛/再侵攻向けに備蓄する
        if truce_window > 0 {
            let best_truce = hostile_neighbors
                .iter()
                .filter_map(|&opp| {
                    let rem = *input.truce_remaining.get(&war_pair(fid, opp))?;
                    if (1..=truce_window).contains(&rem) {
                        let opp_terr = territory_of(input.summary, opp);
                        Some((rem, std::cmp::Reverse(opp_terr), opp))
                    } else {
                        None
                    }
                })
                .min();
            if let Some((rem, _, opp)) = best_truce {
                let opp_terr = territory_of(input.summary, opp);
                let offensive = matches!(p, BotPersonality::Aggressive | BotPersonality::Opportunist)
                    && my_terr >= opp_terr
                    && !input.human_fids.contains(&opp);
                let target_ap = input.ap_scale.truce_prep_target_ap(p, offensive);
                if target_ap > 0 {
                    ap_plans.insert(
                        fid,
                        FactionApPlan::TrucePrep {
                            opponent_fid: opp,
                            target_ap,
                            remaining_ticks: rem,
                        },
                    );
                    report.truce_preps_active += 1;
                    continue;
                }
            }
        }

        // 優先 2: 好機のある隣接相手がいれば侵攻準備フェーズに入る
        let pts = input.faction_points.get(&fid).copied().unwrap_or(0);
        let net = input
            .economy_by_fid
            .and_then(|econ| econ.get(&fid_u16))
            .map_or(0, |s| s.net);
        let has_bot_members = input
            .faction_ap_stats
            .get(&fid)
            .is_some_and(|s| s.member_count > 0);
        let has_unclaimed = input.summary.has_unclaimed_neighbor.contains(&fid_u16);
        let core_cluster_closed = input.summary.can_declare_war_by_core_cluster(fid_u16);
        let econ_headroom =
            has_economic_headroom(input.economy_by_fid, input.faction_points, fid);
        if diplomacy_can_declare
            && core_cluster_closed
            && !input.protected_fids.contains(&fid)
            && pts >= 0
            && net >= 0
            && has_bot_members
            && active_prep_count < max_concurrent_preps
        {
            let mut best_target: Option<(i64, f64)> = None;
            for &opp in &hostile_neighbors {
                if input.human_fids.contains(&opp)
                    || input.protected_fids.contains(&opp)
                    || input.truce_remaining.contains_key(&war_pair(fid, opp))
                {
                    continue;
                }
                let opp_bloc =
                    bloc_territory(input.summary, input.alliance_of, input.alliance_members, opp)
                        .max(1) as f64;
                let ratio = (my_bloc.max(1) as f64) / opp_bloc;
                let mut score = p.aggression_weight();
                if ratio >= 1.5 {
                    score += 2.0;
                } else if ratio >= 1.0 {
                    score += 0.8;
                } else if ratio < 0.65 {
                    score -= 2.0;
                }
                if war_fids.contains(&opp) {
                    score += match p {
                        BotPersonality::Opportunist => 2.8,
                        BotPersonality::Aggressive => 1.6,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.8,
                    };
                }
                let opp_threatened = u16::try_from(opp).ok().is_some_and(|opp_u16| {
                    input.summary.core_threatened_by.get(&opp_u16).is_some_and(|set| {
                        set.iter()
                            .any(|&tfid| input.active_wars.contains(&war_pair(opp, i64::from(tfid))))
                    })
                });
                if opp_threatened {
                    score += 1.5;
                }
                if input.faction_points.get(&opp).copied().unwrap_or(0) < 0 {
                    score += match p {
                        BotPersonality::Opportunist => 1.2,
                        BotPersonality::Aggressive => 0.8,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.3,
                    };
                }
                if econ_headroom {
                    score += if !has_unclaimed { 1.2 } else { 0.4 };
                }
                if p == BotPersonality::Expansionist && has_unclaimed {
                    score -= 1.0;
                }
                if best_target.is_none_or(|(_, best_score)| score > best_score) {
                    best_target = Some((opp, score));
                }
            }

            if let Some((target_fid, best_score)) = best_target {
                let headroom_mul = if econ_headroom && !has_unclaimed {
                    1.35
                } else {
                    1.0
                };
                // 空き地に隣接している平時勢力は、まず拡張を優先させるため侵攻準備の開始率を抑える
                let unclaimed_mul = if has_unclaimed { 0.4 } else { 1.0 };
                let start_prob = (p.invasion_prep_start_prob()
                    * headroom_mul
                    * unclaimed_mul
                    * (input.config.war_declare_prob / 0.04).clamp(0.25, 2.0))
                .clamp(0.0, 0.95);
                if best_score >= 1.4 && rng.next_f64() < start_prob {
                    let target_ap = input.ap_scale.invasion_target_ap(p);
                    if target_ap > 0 {
                        ap_plans.insert(
                            fid,
                            FactionApPlan::PreparingInvasion {
                                target_fid,
                                target_ap,
                                started_step: input.step,
                                deadline_step: invasion_prep_deadline(
                                    input.step,
                                    input.config.diplomacy_interval_steps,
                                ),
                            },
                        );
                        active_prep_count += 1;
                        report.invasion_preps_started += 1;
                        continue;
                    }
                }
            }
        }

        // 優先 3: 防衛備蓄（防衛性格または明確な強敵・中核近接脅威に限定し、平時の過剰温存を避ける）
        let has_hostile = !hostile_neighbors.is_empty();
        let strong_threat = hostile_neighbors.iter().any(|&opp| {
            let opp_bloc =
                bloc_territory(input.summary, input.alliance_of, input.alliance_members, opp);
            let opp_larger = (opp_bloc as u128) * 10 >= (my_bloc.max(1) as u128) * 16;
            let opp_near_core = u16::try_from(opp).ok().is_some_and(|opp_u16| {
                input
                    .summary
                    .core_threatened_by
                    .get(&fid_u16)
                    .is_some_and(|s| s.contains(&opp_u16))
            });
            opp_larger || opp_near_core
        });
        let reserve_target = if p == BotPersonality::Defensive && has_hostile {
            input.ap_scale.defense_reserve_target_ap(p, strong_threat)
        } else if strong_threat {
            input.ap_scale.defense_reserve_target_ap(p, true)
        } else {
            0
        };

        if reserve_target > 0 {
            ap_plans.insert(fid, FactionApPlan::DefenseReserve { target_ap: reserve_target });
            report.defense_reserves_active += 1;
        } else {
            ap_plans.remove(&fid);
        }
    }
}

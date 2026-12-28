use super::ap_plan::{
    can_diplomacy_declare, has_economic_headroom, invasion_prep_deadline, is_protectorate_blocked,
    max_concurrent_invasion_preps, ApScale, FactionApStats,
};
use super::board_summary::BoardSummary;
use super::context::{
    is_in_cooldown, mark_ceasefire_offer_read, reload_active_wars,
    war_pair, DynamicDiplomacyContext,
};
use super::{DiplomacyPostCommitEffects, StrategyStepReport};
use crate::debug_bot::profile::{BotPersonality, BotRng, DebugBotConfig, FactionApPlan};
use crate::state::AppState;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_war_declarations(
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
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 1a. 侵攻準備が完了した勢力からの計画宣戦（AP 備蓄達成後に一斉開戦する）
    if config.war_declare_prob > 0.0 {
        let mut planned_fids: Vec<i64> = ap_plans
            .iter()
            .filter_map(|(&fid, plan)| {
                matches!(plan, FactionApPlan::PreparingInvasion { .. }).then_some(fid)
            })
            .collect();
        planned_fids.sort_unstable();

        let mut ready_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for att in planned_fids {
            let Some(FactionApPlan::PreparingInvasion {
                target_fid: def,
                deadline_step,
                ..
            }) = ap_plans.get(&att).copied()
            else {
                continue;
            };
            if step > deadline_step
                || !ctx.faction_names.contains_key(&att)
                || !ctx.faction_names.contains_key(&def)
                || ctx.protected_fids.contains(&att)
                || ctx.protected_fids.contains(&def)
                || ctx.human_fids.contains(&att)
                || ctx.human_fids.contains(&def)
                || !ctx.is_adjacent(summary, att, def)
            {
                continue;
            }
            if ctx.alliance_of.get(&att).is_some()
                && ctx.alliance_of.get(&att) == ctx.alliance_of.get(&def)
            {
                continue;
            }
            if ctx.is_protectorate_blocked(att, def) {
                continue;
            }
            let pair = war_pair(att, def);
            if ctx.active_wars.contains(&pair) || ctx.active_truces.contains(&pair) {
                continue;
            }
            let Some(att_u16) = u16::try_from(att).ok() else {
                continue;
            };
            if !summary.can_declare_war_by_core_cluster(att_u16) {
                continue;
            }
            let att_enemies_cnt = ctx.enemies_by_fid.get(&att).map_or(0, HashSet::len);
            let att_threatened = summary.core_threatened_by.get(&att_u16).is_some_and(|set| {
                set.iter()
                    .any(|&tfid| ctx.active_wars.contains(&war_pair(att, i64::from(tfid))))
            });
            let att_pts = faction_points.get(&att).copied().unwrap_or(0);
            let att_net = economy_by_fid.get(&att_u16).map_or(0, |s| s.net);
            if att_threatened || att_enemies_cnt > 0 || att_pts < 0 || att_net < 0 {
                continue;
            }
            let p = personalities
                .get(&att)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            // 計画保存時の旧 target_ap ではなく、現行 AP 設定と性格に基づく最新目標で照合する
            let current_target_ap = ap_scale.invasion_target_ap(p);
            let ready = faction_ap_stats
                .get(&att)
                .is_some_and(|s| s.member_count > 0 && s.avg_ap >= current_target_ap);
            if !ready {
                continue;
            }
            let att_bloc = ctx.bloc_territory(summary, att).max(1) as f64;
            let def_bloc = ctx.bloc_territory(summary, def).max(1) as f64;
            let score = p.aggression_weight() + (att_bloc / def_bloc) + rng.next_f64() * 0.25;
            ready_candidates.push((att, def, score));
        }

        if !ready_candidates.is_empty() {
            ready_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            for (att, def, _) in ready_candidates {
                let (immediate, _) =
                    crate::db::wars::preview_declare_opponents(&mut **tx, season_id, att, def)
                        .await?;
                if immediate.is_empty() {
                    continue;
                }
                let _war_id =
                    crate::db::wars::declare(&mut **tx, season_id, att, def, &ctx.now).await?;
                let att_name = ctx.faction_names.get(&att).cloned().unwrap_or_default();
                let def_name = ctx.faction_names.get(&def).cloned().unwrap_or_default();
                let _ = sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(att)
                .bind(def)
                .bind(format!("{} が {} に宣戦布告した", att_name, def_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await;
                let (refreshed_wars, refreshed_enemies) =
                    reload_active_wars(&mut **tx, season_id).await?;
                ctx.active_wars = refreshed_wars;
                ctx.enemies_by_fid = refreshed_enemies;
                ap_plans.insert(
                    att,
                    FactionApPlan::OffensiveBurst {
                        until_step: step.saturating_add(2),
                    },
                );
                ap_plans.remove(&def);
                report.wars_declared += 1;
                report.invasion_preps_launched += 1;
                return Ok(());
            }
        }
    }

    // 1b. 途中宣戦布告（戦力比・相手の疲弊・自国の余力・性格・AP 充足度・割譲要求却下の因縁による状況判断）
    let grudge_set: HashSet<(i64, i64)> = war_grudges.iter().copied().collect();
    let war_roll = config.war_declare_prob > 0.0 && rng.next_f64() < config.war_declare_prob;
    let grudge_roll = !grudge_set.is_empty() && rng.next_f64() < 0.75;
    if war_roll || grudge_roll {
        let mut candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &att in &ctx.alive_fids {
            if ctx.protected_fids.contains(&att) || ctx.human_fids.contains(&att) {
                continue;
            }
            let Ok(att_u16) = u16::try_from(att) else {
                continue;
            };
            // 中核を含むクラスタの隣接空き地が埋まって拡張できなくなるまでは開戦しない
            if !summary.can_declare_war_by_core_cluster(att_u16) {
                continue;
            }
            let Some(adjs) = summary.adjacent_factions.get(&att_u16) else {
                continue;
            };
            let p = personalities
                .get(&att)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let att_enemies_cnt = ctx.enemies_by_fid.get(&att).map_or(0, HashSet::len);
            let att_threatened = summary.core_threatened_by.get(&att_u16).is_some_and(|set| {
                set.iter()
                    .any(|&tfid| ctx.active_wars.contains(&war_pair(att, i64::from(tfid))))
            });
            let att_bloc = ctx.bloc_territory(summary, att).max(1) as f64;
            let att_terr = ctx.territory_of(summary, att) as f64;
            let att_ap_stats = faction_ap_stats.get(&att).copied();
            let att_plan = ap_plans.get(&att).copied();

            for &def_u16 in adjs {
                let def = i64::from(def_u16);
                if def == att
                    || !ctx.faction_names.contains_key(&def)
                    || ctx.protected_fids.contains(&def)
                    || ctx.human_fids.contains(&def)
                {
                    continue;
                }
                if ctx.alliance_of.get(&att).is_some() && ctx.alliance_of.get(&att) == ctx.alliance_of.get(&def)
                {
                    continue;
                }
                if ctx.is_protectorate_blocked(att, def) {
                    continue;
                }
                let pair = war_pair(att, def);
                if ctx.active_wars.contains(&pair) || ctx.active_truces.contains(&pair) {
                    continue;
                }
                let is_grudge = grudge_set.contains(&(att, def));
                if !war_roll && !is_grudge {
                    continue;
                }

                // 侵攻準備（期限内）で AP 備蓄中なら、因縁でない限り現行目標 AP 到達まで早期開戦を控える
                if let Some(FactionApPlan::PreparingInvasion {
                    deadline_step, ..
                }) = att_plan
                {
                    let avg_ap = att_ap_stats.map_or(0, |s| s.avg_ap);
                    let current_target_ap = ap_scale.invasion_target_ap(p);
                    if !is_grudge && step <= deadline_step && avg_ap < current_target_ap {
                        continue;
                    }
                }

                let mut score = p.aggression_weight();
                if is_grudge {
                    score += 5.0;
                }

                // 自陣営と相手陣営の戦力比
                let def_bloc =
                    ctx.bloc_territory(summary, def).max(1) as f64;
                let ratio = att_bloc / def_bloc;
                if ratio >= 1.5 {
                    score += 2.0;
                } else if ratio >= 1.0 {
                    score += 0.8;
                } else if ratio < 0.65 {
                    score -= 2.0;
                }

                // 相手がすでに他国と交戦中・中核危機なら漁夫の利を狙いやすい
                let def_enemies_cnt = ctx.enemies_by_fid.get(&def).map_or(0, HashSet::len);
                if def_enemies_cnt > 0 {
                    score += match p {
                        BotPersonality::Opportunist => 2.8,
                        BotPersonality::Aggressive => 1.6,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.8,
                    };
                }
                let def_threatened = summary.core_threatened_by.get(&def_u16).is_some_and(|set| {
                    set.iter()
                        .any(|&tfid| ctx.active_wars.contains(&war_pair(def, i64::from(tfid))))
                });
                if def_threatened {
                    score += 1.5;
                }

                // 自国が中核危機・多正面戦中なら新規開戦を自制する
                if att_threatened {
                    score -= 4.0;
                }
                if att_enemies_cnt >= 2 {
                    score -= 3.5;
                } else if att_enemies_cnt == 1 {
                    score -= 1.8;
                } else if att_terr >= ctx.avg_territory {
                    score += 0.6;
                }

                // 経済状態: 自国赤字・収支悪化なら新規開戦を控え、経済余裕があれば拡張に前向きになる
                let att_pts = faction_points.get(&att).copied().unwrap_or(0);
                let att_net = economy_by_fid.get(&att_u16).map_or(0, |s| s.net);
                if att_pts < 0 || att_net < 0 {
                    score -= 2.5;
                } else if has_economic_headroom(Some(economy_by_fid), faction_points, att) {
                    let has_unclaimed = summary.has_unclaimed_neighbor.contains(&att_u16);
                    score += if !has_unclaimed { 1.5 } else { 0.5 };
                }
                let def_pts = faction_points.get(&def).copied().unwrap_or(0);
                if def_pts < 0 {
                    score += match p {
                        BotPersonality::Opportunist => 1.2,
                        BotPersonality::Aggressive => 0.8,
                        BotPersonality::Expansionist | BotPersonality::Defensive => 0.3,
                    };
                }

                // AP 充足度: 備蓄十分なら積極化、枯渇中なら通常開戦を控えさせる
                if let Some(stats) = att_ap_stats.filter(|s| s.member_count > 0) {
                    if stats.avg_ap >= ap_scale.invasion_target_ap(p) {
                        score += 1.2;
                    } else if !is_grudge && stats.avg_ap < ap_scale.min_immediate_war_ap() {
                        score -= 1.5;
                    }
                }

                if score > 0.0 {
                    let jitter = rng.next_f64() * 0.6;
                    candidates.push((att, def, score + jitter));
                }
            }
        }
        if !candidates.is_empty() {
            candidates.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = candidates.len().min(4);
            let (att, def, _) = candidates[rng.gen_range(pick_pool)];
            let is_grudge = grudge_set.contains(&(att, def));
            let att_stats = faction_ap_stats.get(&att).copied();
            if !is_grudge
                && att_stats.is_some_and(|s| {
                    s.member_count > 0 && s.avg_ap < ap_scale.min_immediate_war_ap()
                })
            {
                if !can_diplomacy_declare(config) {
                    return Ok(());
                }
                let alive_bot_count = ctx
                    .alive_fids
                    .iter()
                    .filter(|fid| !ctx.human_fids.contains(fid))
                    .count();
                let max_preps = max_concurrent_invasion_preps(alive_bot_count);
                let active_preps = ap_plans
                    .iter()
                    .filter(|(&fid, plan)| {
                        let FactionApPlan::PreparingInvasion {
                            target_fid,
                            deadline_step,
                            ..
                        } = **plan
                        else {
                            return false;
                        };
                        if fid == att || step > deadline_step {
                            return false;
                        }
                        if !ctx.faction_names.contains_key(&fid)
                            || !ctx.faction_names.contains_key(&target_fid)
                            || ctx.human_fids.contains(&fid)
                            || ctx.human_fids.contains(&target_fid)
                            || ctx.protected_fids.contains(&fid)
                            || ctx.protected_fids.contains(&target_fid)
                            || !ctx.is_adjacent(summary, fid, target_fid)
                        {
                            return false;
                        }
                        if ctx.alliance_of.get(&fid).is_some()
                            && ctx.alliance_of.get(&fid) == ctx.alliance_of.get(&target_fid)
                        {
                            return false;
                        }
                        if is_protectorate_blocked(&ctx.suzerain_of, &ctx.alliance_of, fid, target_fid)
                        {
                            return false;
                        }
                        let pair = war_pair(fid, target_fid);
                        if ctx.active_wars.contains(&pair) || ctx.active_truces.contains(&pair) {
                            return false;
                        }
                        let pts = faction_points.get(&fid).copied().unwrap_or(0);
                        let net = u16::try_from(fid)
                            .ok()
                            .and_then(|fu| economy_by_fid.get(&fu))
                            .map_or(0, |s| s.net);
                        !(pts < 0 && net < 0)
                    })
                    .count();
                let att_pts = faction_points.get(&att).copied().unwrap_or(0);
                let att_net = u16::try_from(att)
                    .ok()
                    .and_then(|au| economy_by_fid.get(&au))
                    .map_or(0, |s| s.net);
                let att_enemies_cnt = ctx.enemies_by_fid.get(&att).map_or(0, HashSet::len);
                let att_threatened = u16::try_from(att).ok().is_some_and(|au| {
                    summary.core_threatened_by.get(&au).is_some_and(|set| {
                        set.iter()
                            .any(|&tfid| ctx.active_wars.contains(&war_pair(att, i64::from(tfid))))
                    })
                });
                let already_preparing = matches!(
                    ap_plans.get(&att),
                    Some(FactionApPlan::PreparingInvasion { .. })
                );
                if already_preparing
                    || active_preps >= max_preps
                    || att_pts < 0
                    || att_net < 0
                    || att_enemies_cnt > 0
                    || att_threatened
                {
                    return Ok(());
                }
                let p = personalities
                    .get(&att)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                let target_ap = ap_scale.invasion_target_ap(p);
                if target_ap > 0 {
                    ap_plans.insert(
                        att,
                        FactionApPlan::PreparingInvasion {
                            target_fid: def,
                            target_ap,
                            started_step: step,
                            deadline_step: invasion_prep_deadline(
                                step,
                                config.diplomacy_interval_steps,
                            ),
                        },
                    );
                    report.invasion_preps_started += 1;
                }
                return Ok(());
            }

            let (immediate, _) =
                crate::db::wars::preview_declare_opponents(&mut **tx, season_id, att, def).await?;
            if !immediate.is_empty() {
                let _war_id = crate::db::wars::declare(&mut **tx, season_id, att, def, &ctx.now).await?;
                let att_name = ctx.faction_names.get(&att).cloned().unwrap_or_default();
                let def_name = ctx.faction_names.get(&def).cloned().unwrap_or_default();
                let _ = sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(att)
                .bind(def)
                .bind(format!("{} が {} に宣戦布告した", att_name, def_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await;
                let (refreshed_wars, refreshed_enemies) = reload_active_wars(&mut **tx, season_id).await?;
                ctx.active_wars = refreshed_wars;
                ctx.enemies_by_fid = refreshed_enemies;
                let prev_plan = ap_plans.get(&att).copied();
                let pair = war_pair(att, def);
                let matched_invasion = matches!(
                    prev_plan,
                    Some(FactionApPlan::PreparingInvasion {
                        target_fid,
                        deadline_step,
                        ..
                    }) if target_fid == def && step <= deadline_step
                );
                let matched_truce = matches!(
                    prev_plan,
                    Some(FactionApPlan::TrucePrep { opponent_fid, .. })
                        if opponent_fid == def && !ctx.active_truces.contains(&pair)
                );
                if matched_invasion {
                    report.invasion_preps_launched += 1;
                }
                if matched_invasion || matched_truce {
                    ap_plans.insert(
                        att,
                        FactionApPlan::OffensiveBurst {
                            until_step: step.saturating_add(2),
                        },
                    );
                } else {
                    ap_plans.remove(&att);
                }
                ap_plans.remove(&def);
                report.wars_declared += 1;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_ally_joins(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    ap_scale: &ApScale,
    faction_ap_stats: &HashMap<i64, FactionApStats>,
    ap_plans: &mut HashMap<i64, FactionApPlan>,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 2. 侵略側途中参戦（隣接・余力・防衛側の疲弊・性格による状況判断）
    if config.ally_join_prob > 0.0 && rng.next_f64() < config.ally_join_prob {
        let join_rows = sqlx::query(
            "SELECT m.war_id, m.fid
             FROM war_members m
             JOIN campaigns c ON c.id = m.war_id
             WHERE c.season_id = ? AND m.attacking = 1 AND m.joined = 0
             ORDER BY m.war_id ASC, m.fid ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;

        if !join_rows.is_empty() {
            let defender_rows = sqlx::query(
                "SELECT m.war_id, m.fid
                 FROM war_members m
                 JOIN campaigns c ON c.id = m.war_id
                 WHERE c.season_id = ? AND m.attacking = 0",
            )
            .bind(season_id)
            .fetch_all(&mut **tx)
            .await?;
            let mut defenders_by_war: HashMap<i64, Vec<i64>> = HashMap::new();
            for r in defender_rows {
                defenders_by_war
                    .entry(r.get("war_id"))
                    .or_default()
                    .push(r.get("fid"));
            }

            let mut join_candidates: Vec<(i64, i64, f64)> = Vec::new();
            for r in join_rows {
                let war_id: i64 = r.get("war_id");
                let fid: i64 = r.get("fid");
                if !ctx.faction_names.contains_key(&fid) || ctx.human_fids.contains(&fid) {
                    continue;
                }
                // 現在の参戦資格と実際に追加できる相手を確認してから上位候補へ入れる
                if !crate::db::wars::has_invitation(&mut **tx, season_id, fid, Some(war_id), None)
                    .await?
                {
                    continue;
                }
                let (immediate_opps, _waiting_opps) =
                    crate::db::wars::preview_join_opponents(&mut **tx, season_id, war_id, fid)
                        .await?;
                if immediate_opps.is_empty() {
                    continue;
                }
                let p = personalities
                    .get(&fid)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                let mut score = p.aggression_weight();

                let defenders = if !immediate_opps.is_empty() {
                    immediate_opps.as_slice()
                } else {
                    defenders_by_war
                        .get(&war_id)
                        .map(Vec::as_slice)
                        .unwrap_or(&[])
                };
                let adj_to_defender = defenders.iter().any(|&dfid| ctx.is_adjacent(summary, fid, dfid));
                if adj_to_defender {
                    score += 2.5;
                } else {
                    score -= 0.5;
                }

                // 防衛側が疲弊しているなら参戦メリットが高い
                let defender_strained = defenders.iter().any(|&dfid| {
                    ctx.enemies_by_fid.get(&dfid).map_or(0, HashSet::len) >= 2
                        || u16::try_from(dfid).ok().is_some_and(|du| {
                            summary.core_threatened_by.get(&du).is_some_and(|set| {
                                set.iter().any(|&tfid| {
                                    ctx.active_wars.contains(&war_pair(dfid, i64::from(tfid)))
                                })
                            })
                        })
                });
                if defender_strained {
                    score += if p == BotPersonality::Opportunist {
                        2.5
                    } else {
                        1.5
                    };
                }

                // 自国が中核危機・多正面戦中なら参戦を控える
                let self_threatened = u16::try_from(fid).ok().is_some_and(|fu| {
                    summary.core_threatened_by.get(&fu).is_some_and(|set| {
                        set.iter()
                            .any(|&tfid| ctx.active_wars.contains(&war_pair(fid, i64::from(tfid))))
                    })
                });
                if self_threatened {
                    score -= 3.5;
                }
                if ctx.enemies_by_fid.get(&fid).map_or(0, HashSet::len) >= 2 {
                    score -= 2.0;
                }

                // AP 充足度を参戦意欲へ反映する
                if let Some(stats) = faction_ap_stats.get(&fid).filter(|s| s.member_count > 0) {
                    if stats.avg_ap >= ap_scale.invasion_target_ap(p) {
                        score += 0.8;
                    } else if stats.avg_ap < ap_scale.min_immediate_war_ap() {
                        score -= 1.5;
                    }
                }

                if score > 0.0 {
                    let jitter = rng.next_f64() * 0.6;
                    join_candidates.push((war_id, fid, score + jitter));
                }
            }

            join_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            for (war_id, fid, _) in join_candidates.into_iter().take(5) {
                if crate::db::wars::join_invited(&mut **tx, season_id, war_id, fid, &ctx.now).await? {
                    let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();
                    let _ = sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, 0, 'war', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(fid)
                    .bind(format!("{} が侵略側で途中参戦した", fname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await;
                    // 不可侵待ちの相手を交戦中と誤認しないよう、同じTXで確定DBから再構築する
                    let (refreshed_wars, refreshed_enemies) =
                        reload_active_wars(&mut **tx, season_id).await?;
                    ctx.active_wars = refreshed_wars;
                    ctx.enemies_by_fid = refreshed_enemies;
                    ap_plans.remove(&fid);
                    report.ally_joins += 1;
                    break;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_ceasefires(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    effects: &mut DiplomacyPostCommitEffects,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    if config.ceasefire_prob > 0.0
        && !ctx.active_wars.is_empty()
        && rng.next_f64() < config.ceasefire_prob
    {
        let desire_for_peace = |fid: i64, opp: i64| -> f64 {
            let p = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let mut s = match p {
                BotPersonality::Defensive => 1.5,
                BotPersonality::Expansionist => 0.6,
                BotPersonality::Opportunist => 0.4,
                BotPersonality::Aggressive => -1.0,
            };
            let enemy_cnt = ctx.enemies_by_fid.get(&fid).map_or(0, HashSet::len);
            if enemy_cnt >= 3 {
                s += 3.2;
            } else if enemy_cnt >= 2 {
                s += 2.2;
            }
            let threatened = u16::try_from(fid).ok().is_some_and(|fu| {
                summary.core_threatened_by.get(&fu).is_some_and(|set| {
                    set.iter()
                        .any(|&tfid| ctx.active_wars.contains(&war_pair(fid, i64::from(tfid))))
                })
            });
            if threatened {
                s += 2.5;
            }
            let my_terr = ctx.territory_of(summary, fid);
            let opp_terr = ctx.territory_of(summary, opp).max(1);
            if !threatened
                && my_terr >= opp_terr.saturating_mul(2)
                && matches!(p, BotPersonality::Aggressive | BotPersonality::Opportunist)
            {
                // 圧倒的優勢で押し切れるときは停戦しにくい
                s -= 2.5;
            }
            s
        };

        let scheduled_rows = sqlx::query(
            "SELECT war_id, rep1 sender, rep2 recipient FROM resolved_schedules WHERE season_id = ? AND rep1 IS NOT NULL AND rep2 IS NOT NULL",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut scheduled_ceasefires: HashSet<(i64, i64)> = HashSet::new();
        let mut scheduled_war_ids: HashSet<(i64,(i64,i64))> = HashSet::new();
        for r in scheduled_rows {
            let wid: i64 = r.get("war_id");
            if wid > 0 {
                scheduled_war_ids.insert((wid,war_pair(r.get("sender"),r.get("recipient"))));
            } else {
                scheduled_ceasefires.insert(war_pair(r.get("sender"), r.get("recipient")));
            }
        }

        // 同盟戦（war_joint）を抽出し、個別停戦の対象から外しつつ陣営代表・メンバーを把握する
        let joint_rows: Vec<(i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT j.war_id, j.faction_a, j.faction_b, j.rep_a, j.rep_b
             FROM war_joint j
             JOIN campaigns c ON c.id = j.war_id AND c.season_id = ?
             ORDER BY j.war_id ASC, j.faction_a ASC, j.faction_b ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut joint_pairs: HashSet<(i64, i64)> = HashSet::new();
        let mut joint_wars: BTreeMap<(i64,(i64,i64)), (i64, i64, BTreeSet<i64>, BTreeSet<i64>)> =
            BTreeMap::new();
        for (wid, fa, fb, rep_a, rep_b) in joint_rows {
            joint_pairs.insert(war_pair(fa, fb));
            let base_a = rep_a.min(rep_b);
            let base_b = rep_a.max(rep_b);
            let entry = joint_wars
                .entry((wid,(base_a,base_b)))
                .or_insert_with(|| (base_a, base_b, BTreeSet::new(), BTreeSet::new()));
            if rep_a == entry.0 {
                entry.2.insert(fa);
                entry.3.insert(fb);
            } else {
                entry.2.insert(fb);
                entry.3.insert(fa);
            }
        }

        // 3A. 個別停戦（既存の有効提案を応答処理した上で、新規提案→即時応答評価を行う）
        let mut pending_individual: HashSet<(i64, i64)> = HashSet::new();
        let mut handled_individual: HashSet<(i64, i64)> = HashSet::new();
        let prop_rows: Vec<(i64, i64, i64, i64, bool)> = sqlx::query_as(
            "SELECT id, from_faction_id, to_faction_id, effective_tick, terms_json != '[]'
             FROM ceasefire_proposals
             WHERE season_id = ? AND expires_tick > ?
             ORDER BY id ASC",
        )
        .bind(season_id)
        .bind(ctx.cur_tick)
        .fetch_all(&mut **tx)
        .await?;
        // 逆方向の無条件案の受諾でも条件付き提案を消さないよう、先にペア全体を保留する。
        pending_individual.extend(prop_rows.iter().filter(|r| r.4).map(|r| war_pair(r.1, r.2)));
        for (prop_id, from_fid, to_fid, effective_tick, _) in prop_rows {
            if pending_individual.contains(&war_pair(from_fid, to_fid)) { continue; }
            let pair = war_pair(from_fid, to_fid);
            if !ctx.active_wars.contains(&pair)
                || scheduled_ceasefires.contains(&pair)
                || ctx.human_fids.contains(&to_fid)
            {
                continue;
            }
            let recv_desire = desire_for_peace(to_fid, from_fid);
            let from_name = ctx.faction_names.get(&from_fid).cloned().unwrap_or_default();
            let to_name = ctx.faction_names.get(&to_fid).cloned().unwrap_or_default();
            if recv_desire >= 0.5 {
                if crate::db::ceasefires::overlaps_other_schedule(&mut **tx, season_id, 0, from_fid, to_fid).await? {
                    continue;
                }
                let del = sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                    .bind(prop_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, 0, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(from_fid)
                    .bind(to_fid)
                    .bind(effective_tick)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        let rev_del = sqlx::query(
                            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(to_fid)
                        .bind(from_fid)
                        .execute(&mut **tx)
                        .await?;
                        mark_ceasefire_offer_read(
                            tx,
                            season_id,
                            from_fid,
                            to_fid,
                            rev_del.rows_affected() > 0,
                        )
                        .await?;
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(to_fid)
                        .bind(from_fid)
                        .bind(format!("{} が {} からの停戦提案を受諾した", to_name, from_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_ceasefires.insert(pair);
                        handled_individual.insert(pair);
                        effects.accepted_individual_cooldowns.push((from_fid, to_fid));
                        report.ceasefires_scheduled += 1;
                    }
                }
            } else if recv_desire <= -0.5 {
                let del = sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                    .bind(prop_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    mark_ceasefire_offer_read(tx, season_id, from_fid, to_fid, false).await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(to_fid)
                    .bind(from_fid)
                    .bind(format!("{} が {} からの停戦提案を拒否した", to_name, from_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    handled_individual.insert(pair);
                    effects.rejected_individual_cooldowns.push((from_fid, to_fid));
                    report.ceasefires_rejected += 1;
                }
            } else {
                pending_individual.insert(pair);
            }
        }

        let mut war_list: Vec<(i64, i64)> = ctx.active_wars.iter().copied().collect();
        war_list.sort_unstable();
        let mut cf_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for (fa, fb) in war_list {
            let pair = war_pair(fa, fb);
            if joint_pairs.contains(&pair)
                || scheduled_ceasefires.contains(&pair)
                || pending_individual.contains(&pair)
                || handled_individual.contains(&pair)
                || ctx.human_fids.contains(&fa)
                || ctx.human_fids.contains(&fb)
            {
                continue;
            }
            let da = desire_for_peace(fa, fb);
            let db = desire_for_peace(fb, fa);
            let (sender, opp, sender_desire) = if da >= db {
                (fa, fb, da)
            } else {
                (fb, fa, db)
            };
            if sender_desire > 0.5 {
                let jitter = rng.next_f64() * 0.6;
                cf_candidates.push((sender, opp, sender_desire + jitter));
            }
        }
        cf_candidates
            .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        for (sender, opp, _) in cf_candidates.into_iter().take(3) {
            if is_in_cooldown(
                &state.ceasefire_reject_cooldown,
                &(sender, opp),
                crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.ceasefire_cancel_cooldown,
                &(sender, opp),
                crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.ceasefire_accept_cooldown,
                &war_pair(sender, opp),
                crate::state::CEASEFIRE_ACCEPT_COOLDOWN_SECS,
            ) {
                continue;
            }
            let crate::db::ceasefires::ProposalWindow::Open { expiry, effective } =
                crate::db::ceasefires::deadlines(&mut **tx, season_id, 0, sender, opp, *rules)
                    .await?
            else {
                continue;
            };
            let ins = sqlx::query(
                "INSERT OR IGNORE INTO ceasefire_proposals
                 (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
                 VALUES (?, ?, ?, 0, ?, ?, ?)",
            )
            .bind(season_id)
            .bind(sender)
            .bind(opp)
            .bind(&ctx.now)
            .bind(expiry)
            .bind(effective)
            .execute(&mut **tx)
            .await?;
            if ins.rows_affected() > 0 {
                let prop_id = ins.last_insert_rowid();
                report.ceasefires_proposed += 1;
                let sender_name = ctx.faction_names.get(&sender).cloned().unwrap_or_default();
                let opp_name = ctx.faction_names.get(&opp).cloned().unwrap_or_default();
                let recv_desire = desire_for_peace(opp, sender);
                if recv_desire >= 0.5 {
                    sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                        .bind(prop_id)
                        .execute(&mut **tx)
                        .await?;
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, 0, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(sender)
                    .bind(opp)
                    .bind(effective)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        let rev_del = sqlx::query(
                            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(opp)
                        .bind(sender)
                        .execute(&mut **tx)
                        .await?;
                        mark_ceasefire_offer_read(
                            tx,
                            season_id,
                            sender,
                            opp,
                            rev_del.rows_affected() > 0,
                        )
                        .await?;
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(opp)
                        .bind(sender)
                        .bind(format!("{} が {} との停戦を受諾した", opp_name, sender_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_ceasefires.insert(war_pair(sender, opp));
                        effects.accepted_individual_cooldowns.push((sender, opp));
                        report.ceasefires_scheduled += 1;
                    }
                } else if recv_desire <= -0.5 {
                    sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
                        .bind(prop_id)
                        .execute(&mut **tx)
                        .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(opp)
                    .bind(sender)
                    .bind(format!("{} が {} からの停戦提案を拒否した", opp_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    effects.rejected_individual_cooldowns.push((sender, opp));
                    report.ceasefires_rejected += 1;
                }
                break;
            }
        }

        // 3B. 一括停戦（war_joint / war_offers）
        let camp_avg_desire = |camp: &BTreeSet<i64>, opp_rep: i64| -> f64 {
            if camp.is_empty() {
                return 0.0;
            }
            let sum: f64 = camp.iter().map(|&f| desire_for_peace(f, opp_rep)).sum();
            sum / (camp.len() as f64)
        };

        let mut pending_war_ids: HashSet<(i64,(i64,i64))> = HashSet::new();
        let mut handled_war_ids: HashSet<(i64,(i64,i64))> = HashSet::new();
        let offer_rows: Vec<(i64, i64, i64, i64, i64, bool)> = sqlx::query_as(
            "SELECT o.id, o.war_id, o.sender, o.recipient, o.effective_tick, o.terms_json != '[]'
             FROM war_offers o
             JOIN campaigns c ON c.id = o.war_id AND c.season_id = ?
             WHERE o.expires_tick > ?
             ORDER BY o.id ASC",
        )
        .bind(season_id)
        .bind(ctx.cur_tick)
        .fetch_all(&mut **tx)
        .await?;
        pending_war_ids.extend(offer_rows.iter().filter(|r| r.5).map(|r| (r.1, war_pair(r.2, r.3))));
        for (offer_id, wid, sender_rep, recv_rep, effective_tick, _) in offer_rows {
            let key=(wid,war_pair(sender_rep,recv_rep));
            if pending_war_ids.contains(&key) { continue; }
            if scheduled_war_ids.contains(&key) || ctx.human_fids.contains(&recv_rep) {
                continue;
            }
            let Some((rep_a, rep_b, camp_a, camp_b)) = joint_wars.get(&key) else {
                continue;
            };
            let (recv_avg, s_rep) = if recv_rep == *rep_a {
                (camp_avg_desire(camp_a, *rep_b), *rep_b)
            } else {
                (camp_avg_desire(camp_b, *rep_a), *rep_a)
            };
            let sender_name = ctx.faction_names.get(&sender_rep).cloned().unwrap_or_default();
            let recv_name = ctx.faction_names.get(&recv_rep).cloned().unwrap_or_default();
            if recv_avg >= 0.5 {
                if crate::db::ceasefires::overlaps_other_schedule(&mut **tx, season_id, wid, sender_rep, recv_rep).await? {
                    continue;
                }
                sqlx::query("DELETE FROM war_offers WHERE war_id=?1 AND sender IN (?2,?3) AND recipient IN (?2,?3)")
                    .bind(wid).bind(s_rep).bind(recv_rep)
                    .execute(&mut **tx)
                    .await?;
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                     VALUES (?, ?, ?, ?, ?)",
                )
                .bind(season_id)
                .bind(wid)
                .bind(s_rep)
                .bind(recv_rep)
                .bind(effective_tick)
                .execute(&mut **tx)
                .await?;
                if res.rows_affected() > 0 {
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(recv_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を受諾した", recv_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    scheduled_war_ids.insert(key);
                    handled_war_ids.insert(key);
                    report.campaign_ceasefires_scheduled += 1;
                }
            } else if recv_avg <= -0.5 {
                let del = sqlx::query("DELETE FROM war_offers WHERE id = ?")
                    .bind(offer_id)
                    .execute(&mut **tx)
                    .await?;
                if del.rows_affected() > 0 {
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(recv_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を拒否した", recv_name, sender_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    handled_war_ids.insert(key);
                    effects.rejected_campaign_cooldowns.push((wid, s_rep, recv_rep));
                    report.ceasefires_rejected += 1;
                }
            } else {
                pending_war_ids.insert(key);
            }
        }

        let mut joint_candidates: Vec<(i64, i64, i64, f64, f64)> = Vec::new();
        for (&key @ (wid,_), (rep_a, rep_b, camp_a, camp_b)) in &joint_wars {
            if scheduled_war_ids.contains(&key)
                || pending_war_ids.contains(&key)
                || handled_war_ids.contains(&key)
                || ctx.human_fids.contains(rep_a)
                || ctx.human_fids.contains(rep_b)
            {
                continue;
            }
            let avg_a = camp_avg_desire(camp_a, *rep_b);
            let avg_b = camp_avg_desire(camp_b, *rep_a);
            let (s_rep, r_rep, s_avg, r_avg) = if avg_a >= avg_b {
                (*rep_a, *rep_b, avg_a, avg_b)
            } else {
                (*rep_b, *rep_a, avg_b, avg_a)
            };
            if s_avg > 0.5 {
                let jitter = rng.next_f64() * 0.6;
                joint_candidates.push((wid, s_rep, r_rep, s_avg + jitter, r_avg));
            }
        }
        joint_candidates
            .sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));

        for (wid, s_rep, r_rep, _, r_avg) in joint_candidates.into_iter().take(3) {
            if is_in_cooldown(
                &state.campaign_ceasefire_reject_cooldown,
                &(wid, s_rep, r_rep),
                crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
            ) || is_in_cooldown(
                &state.campaign_ceasefire_cancel_cooldown,
                &(wid, s_rep, r_rep),
                crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
            ) {
                continue;
            }
            let crate::db::ceasefires::ProposalWindow::Open { expiry, effective } =
                crate::db::ceasefires::deadlines(&mut **tx, season_id, wid, s_rep, r_rep, *rules)
                    .await?
            else {
                continue;
            };
            let ins = sqlx::query(
                "INSERT OR IGNORE INTO war_offers(war_id, sender, recipient, expires_tick, effective_tick)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(wid)
            .bind(s_rep)
            .bind(r_rep)
            .bind(expiry)
            .bind(effective)
            .execute(&mut **tx)
            .await?;
            if ins.rows_affected() > 0 {
                let offer_id = ins.last_insert_rowid();
                report.ceasefires_proposed += 1;
                let s_name = ctx.faction_names.get(&s_rep).cloned().unwrap_or_default();
                let r_name = ctx.faction_names.get(&r_rep).cloned().unwrap_or_default();
                if r_avg >= 0.5 {
                    sqlx::query("DELETE FROM war_offers WHERE war_id=?1 AND sender IN (?2,?3) AND recipient IN (?2,?3)")
                    .bind(wid).bind(s_rep).bind(r_rep)
                    .execute(&mut **tx)
                        .await?;
                    let res = sqlx::query(
                        "INSERT OR IGNORE INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick)
                         VALUES (?, ?, ?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(wid)
                    .bind(s_rep)
                    .bind(r_rep)
                    .bind(effective)
                    .execute(&mut **tx)
                    .await?;
                    if res.rows_affected() > 0 {
                        sqlx::query(
                            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                             VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                        )
                        .bind(season_id)
                        .bind(r_rep)
                        .bind(s_rep)
                        .bind(format!("{} 陣営が {} 陣営との一括停戦を受諾した", r_name, s_name))
                        .bind(&ctx.now)
                        .execute(&mut **tx)
                        .await?;
                        scheduled_war_ids.insert((wid,war_pair(s_rep,r_rep)));
                        report.campaign_ceasefires_scheduled += 1;
                    }
                } else if r_avg <= -0.5 {
                    sqlx::query("DELETE FROM war_offers WHERE id = ?")
                        .bind(offer_id)
                        .execute(&mut **tx)
                        .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(r_rep)
                    .bind(s_rep)
                    .bind(format!("{} 陣営が {} 陣営の一括停戦提案を拒否した", r_name, s_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    effects.rejected_campaign_cooldowns.push((wid, s_rep, r_rep));
                    report.ceasefires_rejected += 1;
                }
                break;
            }
        }
    }

    Ok(())
}

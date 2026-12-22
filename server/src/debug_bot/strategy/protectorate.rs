use super::board_summary::BoardSummary;
use super::context::{
    is_core_threatened, reload_active_wars, war_pair,
    DynamicDiplomacyContext,
};
use super::StrategyStepReport;
use crate::debug_bot::profile::{BotPersonality, BotRng, DebugBotConfig};
use crate::state::AppState;
use std::collections::{HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_protectorate_releases(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    if config.protectorate_release_prob > 0.0
        && !ctx.protectorate_rels.is_empty()
        && rng.next_f64() < config.protectorate_release_prob
    {
        // (rel_id, suzerain, protectorate, is_revolt, score)
        let mut rel_candidates: Vec<(i64, i64, i64, bool, f64)> = Vec::new();
        for &(rel_id, suz, sub) in &ctx.protectorate_rels {
            if !ctx.faction_names.contains_key(&suz)
                || !ctx.faction_names.contains_key(&sub)
                || ctx.human_fids.contains(&suz)
                || ctx.human_fids.contains(&sub)
            {
                continue;
            }
            let suz_terr = ctx.territory_of(summary, suz).max(1) as f64;
            let sub_terr = ctx.territory_of(summary, sub) as f64;
            let sub_p = personalities
                .get(&sub)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_p = personalities
                .get(&suz)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_enemies_cnt = ctx.enemies_by_fid.get(&suz).map_or(0, HashSet::len);
            let sub_enemies_cnt = ctx.enemies_by_fid.get(&sub).map_or(0, HashSet::len);
            let suz_threatened = is_core_threatened(summary, suz, &ctx.active_wars);
            let sub_threatened = is_core_threatened(summary, sub, &ctx.active_wars);

            // (a) 保護国からの独立戦争スコア
            let mut revolt_score = 0.0f64;
            let growth_ratio = sub_terr / suz_terr;
            if growth_ratio >= 0.75 {
                revolt_score += 3.5;
            } else if growth_ratio >= 0.50 {
                revolt_score += 1.5;
            } else if growth_ratio < 0.30 {
                revolt_score -= 2.5;
            }
            if suz_threatened || suz_enemies_cnt >= 2 {
                revolt_score += 2.5;
            }
            if sub_threatened || sub_enemies_cnt >= 2 {
                revolt_score -= 3.0;
            }
            revolt_score += match sub_p {
                BotPersonality::Aggressive => 1.8,
                BotPersonality::Opportunist => 1.5,
                BotPersonality::Expansionist => 0.4,
                BotPersonality::Defensive => -2.0,
            };
            if revolt_score > 1.0 {
                rel_candidates.push((rel_id, suz, sub, true, revolt_score + rng.next_f64() * 0.6));
            }

            // (b) 宗主国からの平和的解除スコア
            let mut release_score = 0.0f64;
            if (suz_threatened || suz_enemies_cnt >= 2) && sub_enemies_cnt > 0 {
                // 宗主国自身が危機で防衛負担を抱えきれない
                release_score += 2.5;
            }
            if !ctx.is_adjacent(summary, suz, sub) && sub_enemies_cnt == 0 {
                release_score += 1.2;
            }
            release_score += match suz_p {
                BotPersonality::Defensive => 1.0,
                BotPersonality::Opportunist => 0.8,
                BotPersonality::Expansionist => 0.0,
                BotPersonality::Aggressive => -0.8,
            };
            if release_score > 1.0 {
                rel_candidates.push((
                    rel_id,
                    suz,
                    sub,
                    false,
                    release_score + rng.next_f64() * 0.6,
                ));
            }
        }

        if !rel_candidates.is_empty() {
            rel_candidates
                .sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = rel_candidates.len().min(4);
            let (rel_id, suz, sub, is_revolt, _) = rel_candidates[rng.gen_range(pick_pool)];
            let suz_name = ctx.faction_names.get(&suz).cloned().unwrap_or_default();
            let sub_name = ctx.faction_names.get(&sub).cloned().unwrap_or_default();

            let del = sqlx::query("DELETE FROM protectorates WHERE id = ? AND season_id = ?")
                .bind(rel_id)
                .bind(season_id)
                .execute(&mut **tx)
                .await?;
            if del.rows_affected() > 0 {
                let actor_fid = if is_revolt { sub } else { suz };
                if rules.protectorate_rejoin_cooldown_ticks > 0 {
                    sqlx::query(
                        "INSERT OR REPLACE INTO protectorate_cooldowns (season_id, faction_id, remaining_ticks)
                         VALUES (?, ?, ?)",
                    )
                    .bind(season_id)
                    .bind(actor_fid)
                    .bind(rules.protectorate_rejoin_cooldown_ticks)
                    .execute(&mut **tx)
                    .await?;
                    ctx.protectorate_cooldown_fids.insert(actor_fid);
                }

                if is_revolt {
                    let (fa, fb) = war_pair(sub, suz);
                    sqlx::query(
                        "DELETE FROM diplomacy_truces WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
                    )
                    .bind(season_id)
                    .bind(fa)
                    .bind(fb)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "DELETE FROM ceasefire_proposals
                         WHERE season_id = ? AND ((from_faction_id = ? AND to_faction_id = ?)
                                               OR (from_faction_id = ? AND to_faction_id = ?))",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .bind(suz)
                    .bind(sub)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "UPDATE factions SET protection_remaining_ticks = 0
                         WHERE season_id = ? AND id IN (?, ?) AND protection_remaining_ticks > 0",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .execute(&mut **tx)
                    .await?;

                    let ended_payload = serde_json::json!({
                        "suzerain_faction_id": suz,
                        "protectorate_faction_id": sub,
                        "suzerain_name": suz_name,
                        "protectorate_name": sub_name,
                        "reason": "independence",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "protectorate_ended",
                        Some(suz),
                        Some(sub),
                        &ended_payload,
                        &ctx.now,
                    )
                    .await?;

                    let _war_id =
                        crate::db::wars::declare_at_tick(&mut **tx, season_id, sub, suz, &ctx.now, ctx.ev_tick)
                            .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'war', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(sub)
                    .bind(suz)
                    .bind(format!(
                        "{} が宗主国「{}」に対して独立戦争を宣言した",
                        sub_name, suz_name
                    ))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    let (refreshed_wars, refreshed_enemies) =
                        reload_active_wars(&mut **tx, season_id).await?;
                    ctx.active_wars = refreshed_wars;
                    ctx.enemies_by_fid = refreshed_enemies;
                    report.protectorate_revolts += 1;
                } else {
                    let ended_payload = serde_json::json!({
                        "suzerain_faction_id": suz,
                        "protectorate_faction_id": sub,
                        "suzerain_name": suz_name,
                        "protectorate_name": sub_name,
                        "reason": "released",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "protectorate_ended",
                        Some(suz),
                        Some(sub),
                        &ended_payload,
                        &ctx.now,
                    )
                    .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(suz)
                    .bind(sub)
                    .bind(format!("{} が保護国「{}」の保護を解除した", suz_name, sub_name))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;
                    report.protectorates_released += 1;
                }

                ctx.suzerain_of.remove(&sub);
                if let Some(list) = ctx.subjects_of.get_mut(&suz) {
                    list.retain(|&s| s != sub);
                    if list.is_empty() {
                        ctx.subjects_of.remove(&suz);
                    }
                }
                ctx.protectorate_rels.retain(|&(id, _, _)| id != rel_id);
                ctx.prot_released_this_step.insert(suz);
                ctx.prot_released_this_step.insert(sub);
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_protectorate_formations(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    rules: &crate::board::GameRulesConfig,
    ctx: &mut DynamicDiplomacyContext,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 8. 保護国関係の成立（状況判断ベース: 大国が隣接・危機の弱小非同盟勢力を保護）
    let max_subjects = rules.protectorate_max_subjects;
    if config.protectorate_prob > 0.0 && rng.next_f64() < config.protectorate_prob {
        let mut form_candidates: Vec<(i64, i64, f64)> = Vec::new();
        // ステップ内で勢力単位の発進港海域をキャッシュし、候補ペアごとの再探索を避ける
        let mut port_seas_cache: HashMap<u16, HashSet<u32>> = HashMap::new();
        for &suz in &ctx.alive_fids {
            // 宗主国は他国の保護国でなく、クールダウン中でなく、保有上限未満であること
            if ctx.human_fids.contains(&suz)
                || ctx.suzerain_of.contains_key(&suz)
                || ctx.protectorate_cooldown_fids.contains(&suz)
                || ctx.prot_released_this_step.contains(&suz)
            {
                continue;
            }
            let cur_subjects = ctx.subjects_of.get(&suz).map_or(0, Vec::len);
            if max_subjects > 0 && cur_subjects >= usize::from(max_subjects) {
                continue;
            }
            let suz_bloc = ctx.bloc_territory(summary, suz).max(1) as f64;
            let suz_p = personalities
                .get(&suz)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let suz_ally_members: Option<&Vec<i64>> = ctx.alliance_of
                .get(&suz)
                .and_then(|aid| ctx.alliance_members_map.get(aid));

            for &sub in &ctx.alive_fids {
                if sub == suz || ctx.human_fids.contains(&sub) {
                    continue;
                }
                // 保護国候補は同盟未加盟・既存保護関係なし（多段保護禁止）・クールダウンなし
                if ctx.alliance_of.contains_key(&sub)
                    || ctx.suzerain_of.contains_key(&sub)
                    || ctx.subjects_of.contains_key(&sub)
                    || ctx.protectorate_cooldown_fids.contains(&sub)
                    || ctx.prot_released_this_step.contains(&sub)
                {
                    continue;
                }
                // 宗主国または宗主国の同盟国と交戦中でないこと
                if ctx.active_wars.contains(&war_pair(suz, sub)) {
                    continue;
                }
                if let Some(members) = suz_ally_members {
                    if members
                        .iter()
                        .any(|&m| ctx.active_wars.contains(&war_pair(m, sub)))
                    {
                        continue;
                    }
                }

                let sub_terr = ctx.territory_of(summary, sub).max(1) as f64;
                let power_ratio = suz_bloc / sub_terr;
                if power_ratio < 1.3 {
                    // 保護する側が十分に大きくない場合は成立しない
                    continue;
                }

                // 領土が隣接しているか、同じ海域で港を通して繋がっている場合のみ保護国化可能
                let connected = ctx.is_adjacent(summary, suz, sub)
                    || match (u16::try_from(suz), u16::try_from(sub)) {
                        (Ok(s_u16), Ok(p_u16)) => state
                            .board
                            .read()
                            .are_factions_connected_by_land_or_port_with_port_cache(
                                s_u16,
                                p_u16,
                                &mut port_seas_cache,
                            ),
                        _ => false,
                    };
                if !connected {
                    continue;
                }

                let mut score = if power_ratio >= 1.8 { 3.0 } else { 1.5 };

                if ctx.is_adjacent(summary, suz, sub) {
                    score += 2.0;
                }
                if is_core_threatened(summary, sub, &ctx.active_wars)
                    || ctx.enemies_by_fid.get(&sub).is_some_and(|e| !e.is_empty())
                {
                    score += 2.5;
                }
                if sub_terr < ctx.avg_territory {
                    score += 1.5;
                }
                // 共通の敵がいれば保護要請・受諾の動機が強い
                if let (Some(esuz), Some(esub)) =
                    (ctx.enemies_by_fid.get(&suz), ctx.enemies_by_fid.get(&sub))
                {
                    if !esuz.is_disjoint(esub) {
                        score += 3.0;
                    }
                }
                let sub_p = personalities
                    .get(&sub)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                score += match sub_p {
                    BotPersonality::Defensive => 1.5,
                    BotPersonality::Expansionist => 0.8,
                    BotPersonality::Opportunist => 0.5,
                    BotPersonality::Aggressive => -1.5,
                };
                score += match suz_p {
                    BotPersonality::Aggressive | BotPersonality::Expansionist => 1.0,
                    BotPersonality::Opportunist => 0.6,
                    BotPersonality::Defensive => 0.2,
                };

                if score > 2.0 {
                    form_candidates.push((suz, sub, score + rng.next_f64() * 0.6));
                }
            }
        }

        if !form_candidates.is_empty() {
            form_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = form_candidates.len().min(4);
            let (suz, sub, _) = form_candidates[rng.gen_range(pick_pool)];
            let suz_name = ctx.faction_names.get(&suz).cloned().unwrap_or_default();
            let sub_name = ctx.faction_names.get(&sub).cloned().unwrap_or_default();

            let res = sqlx::query(
                "INSERT OR IGNORE INTO protectorates
                 (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(season_id)
            .bind(suz)
            .bind(sub)
            .bind(&ctx.now)
            .execute(&mut **tx)
            .await?;

            if res.rows_affected() > 0 {
                sqlx::query(
                    "DELETE FROM protectorate_proposals
                     WHERE season_id = ?1
                       AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2
                            OR protectorate_faction_id = ?3)",
                )
                .bind(season_id)
                .bind(sub)
                .bind(suz)
                .execute(&mut **tx)
                .await?;
                sqlx::query("DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?")
                    .bind(season_id)
                    .bind(sub)
                    .execute(&mut **tx)
                    .await?;
                sqlx::query(
                    "DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?",
                )
                .bind(season_id)
                .bind(sub)
                .execute(&mut **tx)
                .await?;

                let formed_payload = serde_json::json!({
                    "suzerain_faction_id": suz,
                    "protectorate_faction_id": sub,
                    "suzerain_name": suz_name,
                    "protectorate_name": sub_name,
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut **tx,
                    season_id,
                    ctx.ev_tick,
                    "protectorate_formed",
                    Some(suz),
                    Some(sub),
                    &formed_payload,
                    &ctx.now,
                )
                .await?;
                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(suz)
                .bind(sub)
                .bind(format!("{} が宗主国「{}」の保護国となった", sub_name, suz_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                report.protectorates_formed += 1;
            }
        }
    }

    Ok(())
}

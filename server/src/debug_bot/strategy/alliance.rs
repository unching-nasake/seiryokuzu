use super::board_summary::BoardSummary;
use super::context::{
    collect_faction_member_uids, is_core_threatened, war_pair,
    DynamicDiplomacyContext,
};
use super::{bot_alliance_names, DiplomacyPostCommitEffects, StrategyStepReport};
use crate::debug_bot::profile::{BotPersonality, BotRng, DebugBotConfig};
use crate::state::AppState;
use std::collections::HashMap;

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_alliance_leaves(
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
    // 4. 同盟離反・脱退（状況判断ベース）
    if config.alliance_leave_prob > 0.0
        && !ctx.alliance_of.is_empty()
        && rng.next_f64() < config.alliance_leave_prob
    {
        let mut leave_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &fid in &ctx.alive_fids {
            if ctx.human_fids.contains(&fid) {
                continue;
            }
            let Some(&aid) = ctx.alliance_of.get(&fid) else {
                continue;
            };
            let Some(members) = ctx.alliance_members_map.get(&aid) else {
                continue;
            };
            let personality = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);
            let my_terr = ctx.territory_of(summary, fid);
            let alliance_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
            let other_members: Vec<i64> = members.iter().copied().filter(|&m| m != fid).collect();

            let mut score = 0.0f64;

            if other_members.is_empty() {
                // 1 勢力だけ残った空洞化同盟は解散・再編を促す
                score += 4.0;
            } else {
                // 周囲の隣接勢力がすべて同盟国で拡張先がない場合（拡張詰まり）
                let adj_non_allies = u16::try_from(fid)
                    .ok()
                    .and_then(|fu| summary.adjacent_factions.get(&fu))
                    .map(|adjs| {
                        adjs.iter()
                            .filter(|&&nf| {
                                let nfid = i64::from(nf);
                                ctx.faction_names.contains_key(&nfid)
                                    && ctx.alliance_of.get(&nfid) != Some(&aid)
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let adj_allies = other_members.iter().filter(|&&m| ctx.is_adjacent(summary, fid, m)).count();
                let has_unclaimed_expansion = u16::try_from(fid)
                    .ok()
                    .is_some_and(|fu| summary.has_unclaimed_neighbor.contains(&fu));

                if adj_allies > 0 && adj_non_allies == 0 && !has_unclaimed_expansion {
                    score += match personality {
                        BotPersonality::Aggressive => 3.8,
                        BotPersonality::Opportunist => 3.0,
                        BotPersonality::Expansionist => 1.5,
                        BotPersonality::Defensive => 0.0,
                    };
                }

                // 自国が同盟内で圧倒的な覇権を握った場合（単独行動への転向）
                if alliance_terr > 0
                    && (my_terr as f64) / (alliance_terr as f64) >= 0.65
                    && (my_terr as f64) >= ctx.avg_territory
                {
                    score += match personality {
                        BotPersonality::Aggressive => 2.5,
                        BotPersonality::Opportunist => 2.0,
                        BotPersonality::Expansionist => 0.8,
                        BotPersonality::Defensive => 0.0,
                    };
                }

                // 共通の敵と共闘中か確認
                let my_enemies = ctx.enemies_by_fid.get(&fid);
                let shared_enemy_allies = my_enemies
                    .map(|es| {
                        other_members
                            .iter()
                            .filter(|&&m| {
                                ctx.enemies_by_fid
                                    .get(&m)
                                    .is_some_and(|mes| !mes.is_disjoint(es))
                            })
                            .count()
                    })
                    .unwrap_or(0);

                // 交戦中・中核危機で同盟国の助けが得られていない場合（沈む船・孤立からの見切り）
                let in_war = my_enemies.is_some_and(|es| !es.is_empty());
                let threatened = is_core_threatened(summary, fid, &ctx.active_wars);
                if (in_war || threatened) && shared_enemy_allies == 0 {
                    score += match personality {
                        BotPersonality::Opportunist => 3.2,
                        BotPersonality::Aggressive => 1.6,
                        BotPersonality::Expansionist => 0.8,
                        BotPersonality::Defensive => -1.5,
                    };
                } else if shared_enemy_allies > 0 {
                    // 共闘中は結束が強く離反しにくい
                    score -= 3.0;
                }

                // 地理的に孤立しており共通の敵もいない（同盟メリットが薄い）
                if adj_allies == 0 && shared_enemy_allies == 0 {
                    score += match personality {
                        BotPersonality::Opportunist | BotPersonality::Aggressive => 2.0,
                        BotPersonality::Expansionist => 1.2,
                        BotPersonality::Defensive => 0.4,
                    };
                }

                // 防衛型で弱小・脅威下なら同盟に留まりやすい
                if personality == BotPersonality::Defensive
                    && (threatened || (my_terr as f64) < ctx.avg_territory)
                {
                    score -= 2.5;
                }
            }

            if score > 0.5 {
                let jitter = rng.next_f64() * 0.75;
                leave_candidates.push((fid, aid, score + jitter));
            }
        }

        if !leave_candidates.is_empty() {
            leave_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = leave_candidates.len().min(4);
            let (fid, aid, _) = leave_candidates[rng.gen_range(pick_pool)];
            let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
            let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();

            if rules.alliance_rejoin_cooldown_ticks > 0 {
                sqlx::query(
                    "INSERT INTO alliance_cooldowns(season_id, faction_id, remaining_ticks)
                     VALUES (?, ?, ?) ON CONFLICT(season_id,faction_id) DO UPDATE SET remaining_ticks=excluded.remaining_ticks",
                )
                .bind(season_id)
                .bind(fid)
                .bind(rules.alliance_rejoin_cooldown_ticks)
                .execute(&mut **tx)
                .await?;
                ctx.alliance_cooldown_fids.insert(fid);
            }

            let del = sqlx::query(
                "DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?",
            )
            .bind(aid)
            .bind(fid)
            .execute(&mut **tx)
            .await?;

            if del.rows_affected() > 0 {
                let left_payload = serde_json::json!({
                    "alliance_id": aid,
                    "name": aname,
                    "faction_id": fid,
                    "reason": "leave",
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut **tx,
                    season_id,
                    ctx.ev_tick,
                    "alliance_left",
                    Some(fid),
                    None,
                    &left_payload,
                    &ctx.now,
                )
                .await?;

                let successor: Option<i64> = sqlx::query_scalar(
                    "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY designated DESC, id LIMIT 1",
                )
                .bind(aid)
                .fetch_optional(&mut **tx)
                .await?;

                if successor.is_none() {
                    let disband_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_dissolved",
                        Some(fid),
                        None,
                        &disband_payload,
                        &ctx.now,
                    )
                    .await?;
                    ctx.alliance_members_map.remove(&aid);
                    if let Some(old_name) = ctx.alliance_names.remove(&aid) {
                        ctx.used_alliance_names.remove(&old_name);
                    }
                    if let Some(old_color) = ctx.alliance_colors.remove(&aid) {
                        ctx.used_alliance_colors.remove(&old_color);
                    }
                } else if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                    members.retain(|&m| m != fid);
                }

                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(fid)
                .bind(format!("{} が同盟「{}」から脱退した", fname, aname))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                ctx.alliance_of.remove(&fid);
                ctx.left_this_step.insert(fid);
                report.alliances_left += 1;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_alliance_leadership(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    config: &DebugBotConfig,
    personalities: &HashMap<i64, BotPersonality>,
    rng: &mut BotRng,
    ctx: &mut DynamicDiplomacyContext,
    effects: &mut DiplomacyPostCommitEffects,
    report: &mut StrategyStepReport,
) -> Result<(), sqlx::Error> {
    // 4.5. 同盟の盟主委譲・メンバー除名（状況判断ベース）
    if config.alliance_manage_prob > 0.0
        && !ctx.alliance_members_map.is_empty()
        && rng.next_f64() < config.alliance_manage_prob
    {
        // (a) 盟主が最大メンバーの 40% 未満の領土なら最大メンバーへ委譲
        let mut transfer_candidates: Vec<(i64, i64, i64)> = Vec::new();
        for (&aid, members) in &ctx.alliance_members_map {
            if members.len() < 2 {
                continue;
            }
            let cur_leader = members[0];
            if ctx.human_fids.contains(&cur_leader) {
                continue;
            }
            let Some(&strongest) = members
                .iter()
                .max_by_key(|&&m| (ctx.territory_of(summary, m), std::cmp::Reverse(m)))
            else {
                continue;
            };
            if strongest != cur_leader && ctx.territory_of(summary, cur_leader) * 100 < ctx.territory_of(summary, strongest) * 40
            {
                transfer_candidates.push((aid, cur_leader, strongest));
            }
        }

        let mut transferred = false;
        if !transfer_candidates.is_empty() {
            let (aid, cur_leader, strongest) =
                transfer_candidates[rng.gen_range(transfer_candidates.len())];
            let changed = sqlx::query(
                "UPDATE alliance_members SET designated = 1 WHERE alliance_id = ? AND faction_id = ?",
            )
            .bind(aid)
            .bind(strongest)
            .execute(&mut **tx)
            .await?;
            if changed.rows_affected() > 0 {
                sqlx::query(
                    "UPDATE alliance_members SET designated = 0 WHERE alliance_id = ? AND faction_id != ?",
                )
                .bind(aid)
                .bind(strongest)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "DELETE FROM war_offers WHERE (sender = ?1 OR recipient = ?1) AND war_id IN
                     (SELECT war_id FROM war_roster WHERE alliance_id = ?2)",
                )
                .bind(cur_leader)
                .bind(aid)
                .execute(&mut **tx)
                .await?;

                crate::db::wars::invalidate_peace_demands(&mut **tx, aid, cur_leader).await?;
                let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
                let leader_name = ctx.faction_names.get(&cur_leader).cloned().unwrap_or_default();
                let next_name = ctx.faction_names.get(&strongest).cloned().unwrap_or_default();
                sqlx::query(
                    "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                     VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                )
                .bind(season_id)
                .bind(cur_leader)
                .bind(strongest)
                .bind(format!("{} が同盟「{}」の盟主を {} へ委譲した", leader_name, aname, next_name))
                .bind(&ctx.now)
                .execute(&mut **tx)
                .await?;

                let next_uids = collect_faction_member_uids(tx, strongest).await?;
                if !next_uids.is_empty() {
                    let body = "盟主の委譲により、自勢力が盟主になりました。".to_string();
                    let rows = AppState::build_bulk_user_notifications(
                        &next_uids, "faction", "盟主交代", &body, None, None, None,
                    );
                    crate::db::insert_user_notifications_in_tx(tx, season_id, &rows).await?;
                    effects.alliance_notices.push((next_uids, "盟主交代", body));
                }

                if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                    members.retain(|&m| m != strongest);
                    members.insert(0, strongest);
                }
                report.alliances_transferred += 1;
                transferred = true;
            }
        }

        // (b) 委譲がなければ、防衛型以外の盟主が孤立または疲弊した弱小メンバーを除名（クールダウンなし）
        if !transferred {
            let mut kick_candidates: Vec<(i64, i64, i64)> = Vec::new();
            for (&aid, members) in &ctx.alliance_members_map {
                if members.len() < 3 {
                    continue;
                }
                let cur_leader = members[0];
                if ctx.human_fids.contains(&cur_leader) {
                    continue;
                }
                let leader_p = personalities
                    .get(&cur_leader)
                    .copied()
                    .unwrap_or(BotPersonality::Expansionist);
                if leader_p == BotPersonality::Defensive {
                    continue;
                }
                let total_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
                let avg_ally_terr = (total_terr as f64) / (members.len() as f64);
                for &m in &members[1..] {
                    if !ctx.faction_names.contains_key(&m) {
                        continue;
                    }
                    let has_adj_ally = members.iter().any(|&o| o != m && ctx.is_adjacent(summary, m, o));
                    let has_shared_enemy = ctx.enemies_by_fid.get(&m).is_some_and(|es| {
                        members.iter().any(|&o| {
                            o != m
                                && ctx.enemies_by_fid
                                    .get(&o)
                                    .is_some_and(|oes| !oes.is_disjoint(es))
                        })
                    });
                    let isolated = !has_adj_ally && !has_shared_enemy;
                    let weak_and_threatened =
                        (ctx.territory_of(summary, m) as f64) < avg_ally_terr * 0.25
                            && is_core_threatened(summary, m, &ctx.active_wars);
                    if isolated || weak_and_threatened {
                        kick_candidates.push((aid, cur_leader, m));
                    }
                }
            }

            if !kick_candidates.is_empty() {
                let (aid, _cur_leader, target) =
                    kick_candidates[rng.gen_range(kick_candidates.len())];
                let del = sqlx::query(
                    "DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?",
                )
                .bind(aid)
                .bind(target)
                .execute(&mut **tx)
                .await?;
                if del.rows_affected() > 0 {
                    let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
                    let target_name = ctx.faction_names.get(&target).cloned().unwrap_or_default();
                    let kick_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "faction_id": target,
                        "reason": "kick",
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_left",
                        Some(target),
                        None,
                        &kick_payload,
                        &ctx.now,
                    )
                    .await?;
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(target)
                    .bind(format!("{} が同盟「{}」から除名された", target_name, aname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    let kicked_uids = collect_faction_member_uids(tx, target).await?;
                    if !kicked_uids.is_empty() {
                        let body = format!("同盟「{}」から除名されました。", aname);
                        let rows = AppState::build_bulk_user_notifications(
                            &kicked_uids, "faction", "同盟除名", &body, None, None, None,
                        );
                        crate::db::insert_user_notifications_in_tx(tx, season_id, &rows).await?;
                        effects.alliance_notices.push((kicked_uids, "同盟除名", body));
                    }

                    ctx.alliance_of.remove(&target);
                    if let Some(members) = ctx.alliance_members_map.get_mut(&aid) {
                        members.retain(|&m| m != target);
                    }
                    ctx.left_this_step.insert(target);
                    report.alliances_kicked += 1;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_alliance_formations(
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
    // 5. 新規同盟結成（状況判断ベース: 未加盟・非クールダウン・非交戦の 2 勢力）
    let max_alliances_ok = config
        .max_alliances
        .is_none_or(|limit| ctx.alliance_members_map.len() < limit);
    let alliance_max_members = rules.alliance_max_members;
    if config.alliance_prob > 0.0
        && max_alliances_ok
        && (alliance_max_members == 0 || alliance_max_members >= 2)
        && rng.next_f64() < config.alliance_prob
    {
        let free: Vec<i64> = ctx.alive_fids
            .iter()
            .copied()
            .filter(|fid| {
                !ctx.human_fids.contains(fid)
                    && !ctx.alliance_of.contains_key(fid)
                    && !ctx.suzerain_of.contains_key(fid)
                    && !ctx.alliance_cooldown_fids.contains(fid)
                    && !ctx.left_this_step.contains(fid)
            })
            .collect();

        let mut pair_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for i in 0..free.len() {
            for j in (i + 1)..free.len() {
                let fa = free[i];
                let fb = free[j];
                if ctx.active_wars.contains(&war_pair(fa, fb)) {
                    continue;
                }
                let mut score = 0.5f64;

                // 共通の敵と交戦中（反覇権・共同戦線）
                if let (Some(ea), Some(eb)) = (ctx.enemies_by_fid.get(&fa), ctx.enemies_by_fid.get(&fb)) {
                    let shared = ea.intersection(eb).count();
                    score += (shared as f64) * 5.0;
                }

                // 共通の隣接大国（平均以上の領土を持つ隣国）に挟まれている
                if let (Ok(au), Ok(bu)) = (u16::try_from(fa), u16::try_from(fb)) {
                    if let (Some(adja), Some(adjb)) = (
                        summary.adjacent_factions.get(&au),
                        summary.adjacent_factions.get(&bu),
                    ) {
                        let shared_big_neighbor = adja.intersection(adjb).any(|&nu| {
                            let nfid = i64::from(nu);
                            nfid != fa
                                && nfid != fb
                                && (ctx.territory_of(summary, nfid) as f64) >= ctx.avg_territory * 1.2
                        });
                        if shared_big_neighbor {
                            score += 3.0;
                        }
                    }
                }

                // 互いに隣接していれば防衛連携しやすい
                if ctx.is_adjacent(summary, fa, fb) {
                    score += 1.5;
                }

                // 中核危機または弱小勢力は同盟を求めやすい
                if is_core_threatened(summary, fa, &ctx.active_wars) || is_core_threatened(summary, fb, &ctx.active_wars) {
                    score += 1.5;
                }
                if (ctx.territory_of(summary, fa) as f64) < ctx.avg_territory
                    && (ctx.territory_of(summary, fb) as f64) < ctx.avg_territory
                {
                    score += 1.2;
                }

                for fid in [fa, fb] {
                    let p = personalities
                        .get(&fid)
                        .copied()
                        .unwrap_or(BotPersonality::Expansionist);
                    score += match p {
                        BotPersonality::Defensive => 1.2,
                        BotPersonality::Expansionist => 0.6,
                        BotPersonality::Opportunist => 0.4,
                        BotPersonality::Aggressive => -0.5,
                    };
                }

                let jitter = rng.next_f64() * 0.75;
                pair_candidates.push((fa, fb, score + jitter));
            }
        }

        if !pair_candidates.is_empty() {
            pair_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = pair_candidates.len().min(4);
            let (fa, fb, _) = pair_candidates[rng.gen_range(pick_pool)];
            // 勢力IDの大小に依存せずシード付き抽選で盟主を決める
            let (founder, partner) = if rng.gen_range(2) == 0 {
                (fa, fb)
            } else {
                (fb, fa)
            };

            let aname = bot_alliance_names()
                .iter()
                .find(|&&n| !ctx.used_alliance_names.contains(n))
                .map(|&s| s.to_string())
                .unwrap_or_else(|| {
                    let mut seq = ctx.alliance_members_map.len() + 1;
                    loop {
                        let cand = format!("新同盟{seq}");
                        if !ctx.used_alliance_names.contains(&cand) {
                            break cand;
                        }
                        seq += 1;
                    }
                });
            let acolor = (100i64..256)
                .chain(0i64..100)
                .find(|c| !ctx.used_alliance_colors.contains(c));

            if let Some(acolor) = acolor {
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO alliances(season_id, name, color_id) VALUES (?, ?, ?)",
                )
                .bind(season_id)
                .bind(&aname)
                .bind(acolor)
                .execute(&mut **tx)
                .await?;
                if res.rows_affected() > 0 {
                    let aid = res.last_insert_rowid();
                    sqlx::query(
                        "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
                         VALUES (?, ?, ?, 1), (?, ?, ?, 0)",
                    )
                    .bind(season_id)
                    .bind(aid)
                    .bind(founder)
                    .bind(season_id)
                    .bind(aid)
                    .bind(partner)
                    .execute(&mut **tx)
                    .await?;
                    crate::db::wars::merge_related(&mut **tx, season_id, Some(&ctx.now), Some(aid))
                        .await?;
                    let (started, broken) = crate::db::wars::sync_alliance(&mut **tx, season_id, Some(aid), &ctx.now, ctx.ev_tick).await?;
                    report.defense_broken.extend(broken);
                    if started {
                        report.defense_started = true;
                        (ctx.active_wars, ctx.enemies_by_fid) = super::context::reload_active_wars(&mut **tx, season_id).await?;
                    }
                    for fid in [founder, partner] {
                        sqlx::query(
                            "DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(fid)
                        .execute(&mut **tx)
                        .await?;
                        sqlx::query(
                            "DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?",
                        )
                        .bind(season_id)
                        .bind(fid)
                        .execute(&mut **tx)
                        .await?;
                    }

                    let formed_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "color_id": acolor,
                        "founder_id": founder,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_formed",
                        Some(founder),
                        None,
                        &formed_payload,
                        &ctx.now,
                    )
                    .await?;
                    let joined_payload = serde_json::json!({
                        "alliance_id": aid,
                        "name": aname,
                        "faction_id": partner,
                    });
                    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                        &mut **tx,
                        season_id,
                        ctx.ev_tick,
                        "alliance_joined",
                        Some(partner),
                        None,
                        &joined_payload,
                        &ctx.now,
                    )
                    .await?;

                    let founder_name = ctx.faction_names.get(&founder).cloned().unwrap_or_default();
                    let partner_name = ctx.faction_names.get(&partner).cloned().unwrap_or_default();
                    sqlx::query(
                        "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                         VALUES (?, 0, 0, 'システム', ?, ?, 'diplomacy', ?, 0, ?)",
                    )
                    .bind(season_id)
                    .bind(founder)
                    .bind(partner)
                    .bind(format!("{} と {} が同盟「{}」を結成した", founder_name, partner_name, aname))
                    .bind(&ctx.now)
                    .execute(&mut **tx)
                    .await?;

                    ctx.alliance_of.insert(founder, aid);
                    ctx.alliance_of.insert(partner, aid);
                    ctx.alliance_members_map.insert(aid, vec![founder, partner]);
                    ctx.alliance_names.insert(aid, aname.clone());
                    ctx.alliance_colors.insert(aid, acolor);
                    ctx.used_alliance_names.insert(aname);
                    ctx.used_alliance_colors.insert(acolor);
                    report.alliances_formed += 1;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn step_alliance_joins(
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
    let alliance_max_members = rules.alliance_max_members;
    // 6. 既存同盟への途中参加（状況判断ベース）
    if config.alliance_join_prob > 0.0
        && !ctx.alliance_members_map.is_empty()
        && rng.next_f64() < config.alliance_join_prob
    {
        let free: Vec<i64> = ctx.alive_fids
            .iter()
            .copied()
            .filter(|fid| {
                !ctx.human_fids.contains(fid)
                    && !ctx.alliance_of.contains_key(fid)
                    && !ctx.suzerain_of.contains_key(fid)
                    && !ctx.alliance_cooldown_fids.contains(fid)
                    && !ctx.left_this_step.contains(fid)
            })
            .collect();

        let mut join_candidates: Vec<(i64, i64, f64)> = Vec::new();
        for &fid in &free {
            let my_terr = ctx.territory_of(summary, fid);
            let my_enemies = ctx.enemies_by_fid.get(&fid);
            let threatened = is_core_threatened(summary, fid, &ctx.active_wars);
            let personality = personalities
                .get(&fid)
                .copied()
                .unwrap_or(BotPersonality::Expansionist);

            for (&aid, members) in &ctx.alliance_members_map {
                // 現盟主が人間ログイン中の同盟には Bot が無承認で加入しない
                if members
                    .first()
                    .is_some_and(|leader_fid| ctx.human_fids.contains(leader_fid))
                {
                    continue;
                }
                if alliance_max_members > 0 && members.len() >= usize::from(alliance_max_members) {
                    continue;
                }
                // 交戦相手が加盟している同盟には参加不可（正規ルール準拠）
                if members
                    .iter()
                    .any(|&m| ctx.active_wars.contains(&war_pair(fid, m)))
                {
                    continue;
                }

                let mut score = 0.0f64;

                // 共通の敵と戦っている同盟メンバー数
                if let Some(es) = my_enemies {
                    let shared_enemy_members = members
                        .iter()
                        .filter(|&&m| {
                            ctx.enemies_by_fid
                                .get(&m)
                                .is_some_and(|mes| !mes.is_disjoint(es))
                        })
                        .count();
                    score += (shared_enemy_members as f64) * 5.0;
                }

                // 盤面上で隣接している同盟メンバー
                let adj_members = members.iter().filter(|&&m| ctx.is_adjacent(summary, fid, m)).count();
                if adj_members > 0 {
                    score += 2.0 + ((adj_members - 1).min(2) as f64) * 0.6;
                }

                // 同盟の後ろ盾効果（特に弱小・中核危機時）
                let alliance_terr: usize = members.iter().map(|&m| ctx.territory_of(summary, m)).sum();
                let strong_backing =
                    alliance_terr > my_terr && (alliance_terr as f64) >= ctx.avg_territory * 1.5;
                if strong_backing && (threatened || (my_terr as f64) < ctx.avg_territory) {
                    score += 2.5;
                } else if strong_backing {
                    score += 0.8;
                }

                score += match personality {
                    BotPersonality::Defensive => 1.5,
                    BotPersonality::Expansionist => 0.8,
                    BotPersonality::Opportunist => {
                        if strong_backing {
                            1.2
                        } else {
                            -0.5
                        }
                    }
                    BotPersonality::Aggressive => -0.8,
                };

                if score > 0.5 {
                    let jitter = rng.next_f64() * 0.75;
                    join_candidates.push((fid, aid, score + jitter));
                }
            }
        }

        if !join_candidates.is_empty() {
            join_candidates
                .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
            let pick_pool = join_candidates.len().min(4);
            let (fid, aid, _) = join_candidates[rng.gen_range(pick_pool)];

            sqlx::query(
                "INSERT INTO alliance_members(season_id, alliance_id, faction_id) VALUES (?, ?, ?)",
            )
            .bind(season_id)
            .bind(aid)
            .bind(fid)
            .execute(&mut **tx)
            .await?;
            let (inserted, body) = crate::api::insert_alliance_join_notices_in_tx(
                tx, season_id, aid, fid, None,
            ).await?;
            if !inserted.is_empty() {
                effects.alliance_join_notices.push((inserted, body));
            }
            crate::db::wars::merge_related(&mut **tx, season_id, Some(&ctx.now), Some(aid)).await?;
            let (started, broken) = crate::db::wars::sync_alliance(&mut **tx, season_id, Some(aid), &ctx.now, ctx.ev_tick).await?;
            report.defense_broken.extend(broken);
            if started {
                report.defense_started = true;
                (ctx.active_wars, ctx.enemies_by_fid) = super::context::reload_active_wars(&mut **tx, season_id).await?;
            }
            sqlx::query("DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?")
                .bind(season_id)
                .bind(fid)
                .execute(&mut **tx)
                .await?;
            sqlx::query("DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?")
                .bind(season_id)
                .bind(fid)
                .execute(&mut **tx)
                .await?;

            let aname = ctx.alliance_names.get(&aid).cloned().unwrap_or_default();
            let fname = ctx.faction_names.get(&fid).cloned().unwrap_or_default();
            let join_payload = serde_json::json!({
                "alliance_id": aid,
                "name": aname,
                "faction_id": fid,
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                ctx.ev_tick,
                "alliance_joined",
                Some(fid),
                None,
                &join_payload,
                &ctx.now,
            )
            .await?;

            sqlx::query(
                "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
                 VALUES (?, 0, 0, 'システム', ?, 0, 'diplomacy', ?, 0, ?)",
            )
            .bind(season_id)
            .bind(fid)
            .bind(format!("{} が同盟「{}」に加盟した", fname, aname))
            .bind(&ctx.now)
            .execute(&mut **tx)
            .await?;

            ctx.alliance_of.insert(fid, aid);
            ctx.alliance_members_map.entry(aid).or_default().push(fid);
            report.alliances_joined += 1;
        }
    }

    Ok(())
}

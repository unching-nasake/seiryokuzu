use super::ap_plan::has_economic_headroom;
use super::board_summary::BoardSummary;
use super::context::war_pair;
use crate::board::{FactionEconomySnapshot, MAX_AUTO_PAINT_RESERVE_AP};
use crate::debug_bot::profile::{BotPersonality, FactionApPlan};
use sqlx::{Row, SqliteConnection};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 勢力別の自動塗り設定（方針・対象勢力・範囲・AP温存）を戦況・AP 計画・経済余力・性格に応じて更新する。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_auto_paint_strategy_updates(
    tx: &mut SqliteConnection,
    step: u64,
    summary: &BoardSummary,
    personalities: &HashMap<i64, BotPersonality>,
    active_wars: &HashSet<(i64, i64)>,
    subjects_of: &HashMap<i64, Vec<i64>>,
    ap_plans: &HashMap<i64, FactionApPlan>,
    economy_by_fid: Option<&HashMap<u16, FactionEconomySnapshot>>,
    faction_points: &HashMap<i64, i64>,
    online_user_ids: &HashSet<i64>,
    eff_max_ap: i64,
) -> Result<usize, sqlx::Error> {
    // 勢力ごとの敵一覧をまとめる
    let mut enemies_by_fid: HashMap<i64, Vec<i64>> = HashMap::new();
    for &(a, b) in active_wars {
        enemies_by_fid.entry(a).or_default().push(b);
        enemies_by_fid.entry(b).or_default().push(a);
    }

    // 所属かつ自動塗り有効なユーザーを取得
    let user_rows = sqlx::query(
        "SELECT id, faction_id, ap FROM users
         WHERE faction_id > 0 AND auto_paint_enabled = 1
         ORDER BY faction_id ASC, id ASC",
    )
    .fetch_all(&mut *tx)
    .await?;

    let mut members_by_fid: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for row in user_rows {
        let uid: i64 = row.get("id");
        if online_user_ids.contains(&uid) {
            continue;
        }
        let fid: i64 = row.get("faction_id");
        let ap: i64 = row.get("ap");
        members_by_fid.entry(fid).or_default().push((uid, ap));
    }

    let mut updated = 0usize;
    let reserve_cap = eff_max_ap.max(0).min(MAX_AUTO_PAINT_RESERVE_AP);

    for (fid, members) in members_by_fid {
        let Ok(fid_u16) = u16::try_from(fid) else {
            continue;
        };
        let personality = personalities
            .get(&fid)
            .copied()
            .unwrap_or(BotPersonality::Expansionist);

        let enemies = enemies_by_fid.get(&fid);
        let has_war = enemies.is_some_and(|e| !e.is_empty());

        if !has_war {
            // 平時: AP 計画（侵攻準備・停戦明け備蓄・防衛備蓄）があれば reserve を維持し、
            // それ以外は経済余裕・未占領地の有無に応じて積極的に AP を消費する
            let reserve_ap = ap_plans
                .get(&fid)
                .map_or(0, FactionApPlan::reserve_ap)
                .clamp(0, reserve_cap);
            let (ap_mode, ap_pct) = if reserve_ap > 0 {
                ("reserve", 75i64)
            } else {
                let pts = faction_points.get(&fid).copied().unwrap_or(0);
                let net = economy_by_fid
                    .and_then(|econ| econ.get(&fid_u16))
                    .map_or(0, |s| s.net);
                let is_deficit = pts < 0 || net < 0;
                let has_unclaimed = summary.has_unclaimed_neighbor.contains(&fid_u16);
                let econ_headroom = has_economic_headroom(economy_by_fid, faction_points, fid);
                let pct = if is_deficit {
                    50i64
                } else if econ_headroom && has_unclaimed {
                    100i64
                } else {
                    75i64
                };
                ("ratio", pct)
            };
            for (uid, _ap) in members {
                let res = sqlx::query(
                    "UPDATE users
                     SET auto_paint_mode = 'all',
                         auto_paint_targets = '{}',
                         auto_paint_strategy = 'default',
                         auto_paint_strategy_faction_id = 0,
                         auto_paint_ap_mode = ?,
                         auto_paint_reserve_ap = ?,
                         auto_paint_pct = ?
                     WHERE id = ?
                       AND (auto_paint_mode != 'all'
                            OR auto_paint_strategy != 'default'
                            OR auto_paint_strategy_faction_id != 0
                            OR auto_paint_ap_mode != ?
                            OR auto_paint_reserve_ap != ?
                            OR auto_paint_pct != ?)",
                )
                .bind(ap_mode)
                .bind(reserve_ap)
                .bind(ap_pct)
                .bind(uid)
                .bind(ap_mode)
                .bind(reserve_ap)
                .bind(ap_pct)
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    updated += 1;
                }
            }
            continue;
        }

        let enemy_list = enemies.unwrap();
        // 保護国の中核を脅かしている交戦敵を最優先し、次に最も領土が少ない隣接敵を優先標的とする
        let adj_set = summary.adjacent_factions.get(&fid_u16);
        let subj_list = subjects_of.get(&fid);
        let focus_enemy = enemy_list
            .iter()
            .copied()
            .min_by_key(|&efid| {
                let eu16 = u16::try_from(efid).unwrap_or(0);
                let threatens_subject = subj_list.is_some_and(|subs| {
                    subs.iter().any(|&sub| {
                        u16::try_from(sub).ok().is_some_and(|sub_u16| {
                            summary
                                .core_threatened_by
                                .get(&sub_u16)
                                .is_some_and(|s| s.contains(&eu16))
                        })
                    })
                });
                let is_adj = adj_set.is_some_and(|s| s.contains(&eu16));
                let terr = summary.territory.get(&eu16).copied().unwrap_or(usize::MAX);
                (
                    if threatens_subject { 0u8 } else { 1u8 },
                    if is_adj { 0u8 } else { 1u8 },
                    terr,
                    efid,
                )
            })
            .unwrap_or(enemy_list[0]);

        // 自国中核が交戦中の敵に隣接されているか
        let under_core_threat = summary.core_threatened_by.get(&fid_u16).is_some_and(|set| {
            set.iter()
                .any(|&tfid| active_wars.contains(&war_pair(fid, i64::from(tfid))))
        });

        let defend_count = if under_core_threat {
            ((members.len() as f64) * personality.defense_member_ratio()).ceil() as usize
        } else if personality == BotPersonality::Defensive && members.len() >= 2 {
            1
        } else {
            0
        };

        // 重点標的の敵中核があれば、攻撃役のうち 1 人だけ targeted で中核周辺 7x7 を集中攻略
        let target_core_rect_json = u16::try_from(focus_enemy)
            .ok()
            .and_then(|eu16| summary.cores.get(&eu16))
            .and_then(|cores| cores.first().copied())
            .map(|(cx, cy)| {
                let x1 = cx.saturating_sub(3);
                let y1 = cy.saturating_sub(3);
                let x2 = (usize::from(cx) + 3).min(summary.width.saturating_sub(1)) as u16;
                let y2 = (usize::from(cy) + 3).min(summary.height.saturating_sub(1)) as u16;
                format!(
                    "{{\"rects\":[{{\"x1\":{},\"y1\":{},\"x2\":{},\"y2\":{}}}],\"cells\":[]}}",
                    x1, y1, x2, y2
                )
            });

        let is_burst = ap_plans
            .get(&fid)
            .is_some_and(|plan| plan.is_offensive_burst(step));
        let ap_pct = if is_burst || under_core_threat {
            100i64
        } else {
            75i64
        };

        // 交戦中でも空き地に隣接し、中核危機でない黒字勢力は空き地拡張を優先・並行する
        let pts = faction_points.get(&fid).copied().unwrap_or(0);
        let net = economy_by_fid
            .and_then(|econ| econ.get(&fid_u16))
            .map_or(0, |s| s.net);
        let is_deficit = pts < 0 || net < 0;
        let has_unclaimed = summary.has_unclaimed_neighbor.contains(&fid_u16);
        let has_adjacent_enemy = enemy_list.iter().any(|&efid| {
            u16::try_from(efid)
                .ok()
                .is_some_and(|eu16| adj_set.is_some_and(|s| s.contains(&eu16)))
        });
        let threatens_any_subject = subj_list.is_some_and(|subs| {
            subs.iter().any(|&sub| {
                u16::try_from(sub).ok().is_some_and(|sub_u16| {
                    summary.core_threatened_by.get(&sub_u16).is_some_and(|s| {
                        enemy_list.iter().any(|&efid| {
                            u16::try_from(efid).ok().is_some_and(|eu16| s.contains(&eu16))
                        })
                    })
                })
            })
        });
        // 同盟参戦などで敵地と接していない（かつ保護国危機でもない）場合は、1人勢力でも空き地確保を優先する
        let prefer_unclaimed_over_remote_war = has_unclaimed
            && !has_adjacent_enemy
            && !threatens_any_subject
            && !under_core_threat
            && !is_deficit;
        let attacker_count = members.len().saturating_sub(defend_count);
        let allow_parallel_expand =
            has_unclaimed && !under_core_threat && !is_deficit && attacker_count >= 2;

        let mut assigned_expand = false;
        let mut assigned_targeted = false;
        for (idx, (uid, _ap)) in members.into_iter().enumerate() {
            let (mode, targets, strategy, strategy_fid) = if idx < defend_count {
                ("all", "{}".to_string(), "defend", 0i64)
            } else if prefer_unclaimed_over_remote_war
                || (allow_parallel_expand && !assigned_expand)
            {
                assigned_expand = true;
                ("all", "{}".to_string(), "default", 0i64)
            } else if !assigned_targeted
                && personality == BotPersonality::Aggressive
                && target_core_rect_json.is_some()
            {
                assigned_targeted = true;
                (
                    "targeted",
                    target_core_rect_json.clone().unwrap(),
                    "default",
                    0i64,
                )
            } else {
                ("all", "{}".to_string(), "invade", focus_enemy)
            };

            let res = sqlx::query(
                "UPDATE users
                 SET auto_paint_mode = ?,
                     auto_paint_targets = ?,
                     auto_paint_strategy = ?,
                     auto_paint_strategy_faction_id = ?,
                     auto_paint_ap_mode = 'ratio',
                     auto_paint_reserve_ap = 0,
                     auto_paint_pct = ?
                 WHERE id = ?
                   AND (auto_paint_mode != ?
                        OR auto_paint_targets != ?
                        OR auto_paint_strategy != ?
                        OR auto_paint_strategy_faction_id != ?
                        OR auto_paint_ap_mode != 'ratio'
                        OR auto_paint_reserve_ap != 0
                        OR auto_paint_pct != ?)",
            )
            .bind(mode)
            .bind(&targets)
            .bind(strategy)
            .bind(strategy_fid)
            .bind(ap_pct)
            .bind(uid)
            .bind(mode)
            .bind(&targets)
            .bind(strategy)
            .bind(strategy_fid)
            .bind(ap_pct)
            .execute(&mut *tx)
            .await?;
            if res.rows_affected() > 0 {
                updated += 1;
            }
        }
    }

    Ok(updated)
}

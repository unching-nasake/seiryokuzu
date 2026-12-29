use super::board_summary::BoardSummary;
use super::context::war_pair;
use super::{DiplomacyPostCommitEffects, StrategyStepReport};
use crate::state::AppState;
use sqlx::Row;
use std::collections::{HashMap, HashSet};

/// AP均等配布の発動閾値（平均 AP < 有効上限 / 2）を整数丸めなしで判定する。
/// 各メンバーの AP は有効上限で丸め、合計 AP × 2 < 人数 × 有効上限 を `i128` で比較する。
pub(crate) fn should_trigger_ap_refill(member_aps: &[i64], eff_max_ap: i64) -> bool {
    if member_aps.is_empty() || eff_max_ap <= 0 {
        return false;
    }
    let capped_sum: i128 = member_aps
        .iter()
        .map(|&ap| i128::from(ap.clamp(0, eff_max_ap)))
        .sum();
    let count = member_aps.len() as i128;
    capped_sum.saturating_mul(2) < count.saturating_mul(i128::from(eff_max_ap))
}

/// 交戦中・中核危機中の勢力が余剰ポイントを用いてAP均等配布を発動する。
/// DB のみ更新し、WS 配信・キャッシュ失効用の副作用を返す。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_economy_actions_step(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    summary: &BoardSummary,
    active_wars: &HashSet<(i64, i64)>,
    economy_by_fid: &HashMap<u16, crate::board::FactionEconomySnapshot>,
    human_fids: &HashSet<i64>,
    rng: &mut crate::debug_bot::profile::BotRng,
    report: &mut StrategyStepReport,
) -> Result<DiplomacyPostCommitEffects, sqlx::Error> {
    let mut effects = DiplomacyPostCommitEffects::default();
    let rules = state.current_game_rules();
    let cost = rules.point_ap_distribution_cost;
    let dist_ticks = rules.point_ap_distribution_ticks;
    if cost <= 0 || dist_ticks == 0 {
        return Ok(effects);
    }
    let eff_max_ap = state.effective_ap_bounds_at(chrono::Utc::now()).0;
    if eff_max_ap <= 0 {
        return Ok(effects);
    }
    let ap_cfg = state.current_ap_config();
    // 終盤倍率や赤字半減は購入量に適用しない
    let refill_min = ap_cfg.refill_min;
    let refill_max = ap_cfg.refill_max;
    let cooldown_ticks = i64::from(rules.point_ap_grant_cooldown_ticks);
    let point_unit = state.current_point_unit();

    // 交戦相手集合（勢力別）
    let mut war_fids: HashSet<i64> = HashSet::new();
    for &(a, b) in active_wars {
        war_fids.insert(a);
        war_fids.insert(b);
    }
    if war_fids.is_empty() {
        return Ok(effects);
    }

    // 自動チャージ有効時は温存額・購入回数をTick側だけで判定する。
    let faction_rows = sqlx::query(
        "SELECT id, name, points, ap_grant_cooldown_ticks
         FROM factions
         WHERE season_id = ? AND is_extinct = 0 AND auto_ap_charge = 0 AND points >= ? AND ap_grant_cooldown_ticks = 0
         ORDER BY id ASC",
    )
    .bind(season_id)
    .bind(cost)
    .fetch_all(&mut **tx)
    .await?;

    let now = crate::db::now_rfc3339();
    for row in faction_rows {
        let fid: i64 = row.get("id");
        if !war_fids.contains(&fid) || human_fids.contains(&fid) {
            continue;
        }
        let Ok(fid_u16) = u16::try_from(fid) else {
            continue;
        };
        let points: i64 = row.get("points");
        let name: String = row.get("name");
        let net = economy_by_fid.get(&fid_u16).map_or(0, |s| s.net);
        let under_core_threat = summary.core_threatened_by.get(&fid_u16).is_some_and(|set| {
            set.iter()
                .any(|&tfid| active_wars.contains(&war_pair(fid, i64::from(tfid))))
        });
        // 危機時以外で収支悪化中かつ余裕が薄い場合はポイント消費を控える
        if !under_core_threat && net < 0 && points < cost.saturating_mul(2) {
            continue;
        }

        let members: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT fm.user_id, u.ap
             FROM faction_members fm
             JOIN users u ON u.id = fm.user_id
             WHERE fm.faction_id = ?
             ORDER BY fm.user_id ASC",
        )
        .bind(fid)
        .fetch_all(&mut **tx)
        .await?;
        if members.is_empty() {
            continue;
        }
        let member_aps: Vec<i64> = members.iter().map(|&(_, ap)| ap).collect();
        if !should_trigger_ap_refill(&member_aps, eff_max_ap) {
            continue;
        }

        let drawn_total_ap = {
            use rand::SeedableRng;
            let mut dist_rng = rand::rngs::StdRng::seed_from_u64(rng.next_u64());
            crate::board::sample_ap_distribution_total_with_rng(
                refill_min,
                refill_max,
                dist_ticks,
                &mut dist_rng,
            )
        };
        let plan = crate::board::plan_ap_distribution(&members, drawn_total_ap, eff_max_ap);
        // 実配布総量が0の場合は消費・待機開始・ログ・通知・AP配信を行わない
        if plan.actual_total_ap <= 0 {
            continue;
        }

        let upd = sqlx::query(
            "UPDATE factions
             SET points = points - ?, ap_grant_cooldown_ticks = ?
             WHERE id = ? AND season_id = ? AND is_extinct = 0 AND auto_ap_charge = 0
               AND points >= ? AND ap_grant_cooldown_ticks = 0",
        )
        .bind(cost)
        .bind(cooldown_ticks)
        .bind(fid)
        .bind(season_id)
        .bind(cost)
        .execute(&mut **tx)
        .await?;
        if upd.rows_affected() != 1 {
            continue;
        }

        for &(member_uid, next_ap) in &plan.updates {
            sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
                .bind(next_ap)
                .bind(member_uid)
                .execute(&mut **tx)
                .await?;
            effects.ap_synced_users.push((member_uid, next_ap));
        }

        let member_uids: Vec<i64> = members.iter().map(|&(m_uid, _)| m_uid).collect();
        effects.refilled_factions.push(fid);
        report.ap_refills_triggered += 1;

        let log_msg = format!(
            "勢力「{name}」が {cost}{point_unit} を消費してAPチャージを実行（抽選総AP: {} / 対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        sqlx::query(
            "INSERT INTO player_logs(season_id, user_id, actor_user_id, username, faction_id, target_faction_id, category, summary, visibility, created_at)
             VALUES (?, 0, 0, 'システム', ?, 0, 'faction', ?, 0, ?)",
        )
        .bind(season_id)
        .bind(fid)
        .bind(&log_msg)
        .bind(&now)
        .execute(&mut **tx)
        .await?;

        let notif_msg = format!(
            "勢力「{name}」が {cost}{point_unit} を消費してAPチャージを実施しました（抽選総AP: {} / 対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        let notifs = AppState::build_bulk_user_notifications(
            &member_uids,
            "faction",
            "APチャージ",
            &notif_msg,
            None,
            None,
            None, // Bot実行として扱い、実在プレイヤーを発行者として偽装しない
        );
        crate::db::insert_user_notifications_in_tx(tx, season_id, &notifs).await?;
    }

    Ok(effects)
}

#[cfg(test)]
mod tests {
    use super::should_trigger_ap_refill;

    #[test]
    fn ap_refill_threshold_uses_exact_integer_comparison() {
        // 上限 1・0 AP -> 0 * 2 < 1 * 1 (発動)
        assert!(should_trigger_ap_refill(&[0], 1));
        assert!(!should_trigger_ap_refill(&[1], 1));

        // 上限 101・50 AP -> 50 * 2 = 100 < 101 (発動)
        assert!(should_trigger_ap_refill(&[50], 101));
        assert!(!should_trigger_ap_refill(&[51], 101));

        // 上限 100・50 AP -> 50 * 2 = 100 < 100 は false (ちょうど半分は発動しない)
        assert!(!should_trigger_ap_refill(&[50], 100));
        assert!(should_trigger_ap_refill(&[49], 100));

        // 複数メンバーでも上限超過 AP は丸めて判定する
        assert!(!should_trigger_ap_refill(&[200, 0], 100));
        assert!(should_trigger_ap_refill(&[200, 0, 0], 100));
        assert!(!should_trigger_ap_refill(&[], 100));
        assert!(!should_trigger_ap_refill(&[0], 0));
    }
}

/// AP 設定の変更差分をシステムログ用サマリー文字列へ整形する（変更なしの場合は None）
pub(in crate::api) fn format_ap_config_diff_summary(
    prev: &crate::state::ApConfig,
    next: &crate::state::ApConfig,
) -> Option<String> {
    let crate::state::ApConfig {
        initial_ap: p_initial,
        max_ap: p_max,
        refill_min: p_rmin,
        refill_max: p_rmax,
        endgame_threshold_pct: p_eg_thresh,
        endgame_ap_multiplier: p_eg_mult,
    } = *prev;
    let crate::state::ApConfig {
        initial_ap: n_initial,
        max_ap: n_max,
        refill_min: n_rmin,
        refill_max: n_rmax,
        endgame_threshold_pct: n_eg_thresh,
        endgame_ap_multiplier: n_eg_mult,
    } = *next;

    let mut changes = Vec::new();
    if p_initial != n_initial {
        changes.push(format!("初期 {} AP → {} AP", p_initial, n_initial));
    }
    if p_max != n_max {
        changes.push(format!("上限 {} AP → {} AP", p_max, n_max));
    }
    if p_rmin != n_rmin || p_rmax != n_rmax {
        changes.push(format!(
            "毎T補充 {}〜{} AP → {}〜{} AP",
            p_rmin, p_rmax, n_rmin, n_rmax
        ));
    }
    if p_eg_thresh != n_eg_thresh {
        let fmt_thresh = |v: u8| {
            if v == 0 {
                "無効".to_string()
            } else {
                format!("残り{}%", v)
            }
        };
        changes.push(format!(
            "終盤ブースト発動ライン {} → {}",
            fmt_thresh(p_eg_thresh),
            fmt_thresh(n_eg_thresh)
        ));
    }
    if p_eg_mult != n_eg_mult {
        changes.push(format!("終盤ブースト倍率 ×{} → ×{}", p_eg_mult, n_eg_mult));
    }
    if changes.is_empty() {
        None
    } else {
        Some(format!("AP設定変更（{}）", changes.join(" / ")))
    }
}

/// コスト設定の変更差分をシステムログ用サマリー文字列へ整形する（変更なしの場合は None）
pub(in crate::api) fn format_cost_config_diff_summary(
    prev: &crate::board::CostConfig,
    next: &crate::board::CostConfig,
) -> Option<String> {
    let crate::board::CostConfig {
        claim_cost: p_claim,
        reinforce_cost: p_reinf,
        enemy_normal_multiplier: p_en_norm,
        enemy_core_multiplier: p_en_core,
        core_distance_threshold: p_cd_thresh,
        core_distance_step: p_cd_step,
        core_distance_rate: p_cd_rate,
        encirclement_attack_discount_pct: p_enc_disc,
        dev_ap_base_cost: p_dev_base,
    } = *prev;
    let crate::board::CostConfig {
        claim_cost: n_claim,
        reinforce_cost: n_reinf,
        enemy_normal_multiplier: n_en_norm,
        enemy_core_multiplier: n_en_core,
        core_distance_threshold: n_cd_thresh,
        core_distance_step: n_cd_step,
        core_distance_rate: n_cd_rate,
        encirclement_attack_discount_pct: n_enc_disc,
        dev_ap_base_cost: n_dev_base,
    } = *next;

    let mut changes = Vec::new();
    if p_claim != n_claim {
        changes.push(format!("空き地 {} AP → {} AP", p_claim, n_claim));
    }
    if p_reinf != n_reinf {
        changes.push(format!("重ね塗り {} AP → {} AP", p_reinf, n_reinf));
    }
    if p_en_norm != n_en_norm {
        changes.push(format!("敵地 ×{} → ×{}", p_en_norm, n_en_norm));
    }
    if p_en_core != n_en_core {
        changes.push(format!("敵中核 ×{} → ×{}", p_en_core, n_en_core));
    }
    if p_cd_thresh != n_cd_thresh {
        changes.push(format!(
            "中核距離閾値 {}マス → {}マス",
            p_cd_thresh, n_cd_thresh
        ));
    }
    if p_cd_step != n_cd_step {
        changes.push(format!(
            "中核距離ステップ {}マス → {}マス",
            p_cd_step, n_cd_step
        ));
    }
    if p_cd_rate != n_cd_rate {
        changes.push(format!(
            "中核距離コスト増加数 +{} AP → +{} AP",
            p_cd_rate, n_cd_rate
        ));
    }
    let fmt_disc = |v: u8| {
        if v == 0 {
            "無効".to_string()
        } else {
            format!("-{}%", v)
        }
    };
    if p_enc_disc != n_enc_disc {
        changes.push(format!(
            "包囲攻撃ボーナス {} → {}",
            fmt_disc(p_enc_disc),
            fmt_disc(n_enc_disc)
        ));
    }
    if p_dev_base != n_dev_base {
        changes.push(format!("開発AP基本 {} AP → {} AP", p_dev_base, n_dev_base));
    }
    if changes.is_empty() {
        None
    } else {
        Some(format!("コスト設定変更（{}）", changes.join(" / ")))
    }
}

/// ゲームルール設定の変更差分をシステムログ用サマリー文字列へ整形する（変更なしの場合は None）
pub(in crate::api) fn format_rules_config_diff_summary(
    prev: &crate::board::GameRulesConfig,
    next: &crate::board::GameRulesConfig,
) -> Option<String> {
    let crate::board::GameRulesConfig {
        max_layers: p_max_layers,
        initial_core_quota: p_init_core,
        assimilation_required_ticks: p_assim_ticks,
        assimilation_max_distance: p_assim_dist,
        overseas_assimilation_max_distance: p_overseas_dist,
        old_core_ttl_ticks: p_old_core_ttl,
        encirclement_capture_ticks: p_enc_cap,
        tick_interval_minutes: p_tick_iv,
        max_ticks: p_max_ticks,
        max_ticks_auto: _,
        season_origin_month: p_origin,
        season_months: p_months,
        timelapse_retention: p_keep,
        season_start_day: p_day,
        season_start_hour: p_hh,
        season_start_minute: p_mm,
        faction_max_members: p_faction_members,
        alliance_max_members: p_members,
        alliance_rejoin_cooldown_ticks: p_rejoin,
        ceasefire_alliance_ban_ticks: p_ban,
        protectorate_point_tribute_pct: p_prot_tribute,
        protectorate_max_subjects: p_prot_max,
        protectorate_suzerain_rank_limit: p_prot_rank,
        protectorate_rejoin_cooldown_ticks: p_prot_rejoin,
        ceasefire_proposal_ticks: p_ceasefire_proposal_ticks,
        ceasefire_grace_ticks: p_ceasefire_grace_ticks,
        ceasefire_expiry_cooldown_ticks: p_ceasefire_expiry_cooldown_ticks,
        ceasefire_duration_ticks: p_ceasefire,
        faction_protection_ticks: p_prot,
        faction_create_cooldown_ticks: p_create_cd,
        secession_min_cluster: p_secession_min_cluster,
        secession_ap_cost: p_secession_ap_cost,
        secession_min_ticks: p_secession_min_ticks,
        secession_territory_min_pct: p_sec_min,
        secession_territory_max_pct: p_sec_max,
        paint_max_per_sec: p_paint_max,
        paint_burst: p_paint_burst,
        recolor_max_per_sec: p_rec_max,
        recolor_burst: p_rec_burst,
        recolor_penalty_threshold: p_rec_thresh,
        recolor_penalty_window_minutes: p_rec_win,
        recolor_global_max_per_sec: p_rec_global,
        max_development: p_max_dev,
        dev1_core_point_income: p_dev1_income,
        occupied_base_upkeep: p_base_upkeep,
        point_settlement_interval_ticks: p_settle_interval,
        point_ap_refill_all_cost: _,
        point_ap_distribution_cost: p_ap_dist_cost,
        point_ap_distribution_ticks: p_ap_dist_ticks,
        point_ap_grant_cooldown_ticks: p_ap_grant_cd,
        supply_cut_abandon_ticks: p_supply_cut,
    } = *prev;
    let crate::board::GameRulesConfig {
        max_layers: n_max_layers,
        initial_core_quota: n_init_core,
        assimilation_required_ticks: n_assim_ticks,
        assimilation_max_distance: n_assim_dist,
        overseas_assimilation_max_distance: n_overseas_dist,
        old_core_ttl_ticks: n_old_core_ttl,
        encirclement_capture_ticks: n_enc_cap,
        tick_interval_minutes: n_tick_iv,
        max_ticks: n_max_ticks,
        max_ticks_auto: _,
        season_origin_month: n_origin,
        season_months: n_months,
        timelapse_retention: n_keep,
        season_start_day: n_day,
        season_start_hour: n_hh,
        season_start_minute: n_mm,
        faction_max_members: n_faction_members,
        alliance_max_members: n_members,
        alliance_rejoin_cooldown_ticks: n_rejoin,
        ceasefire_alliance_ban_ticks: n_ban,
        protectorate_point_tribute_pct: n_prot_tribute,
        protectorate_max_subjects: n_prot_max,
        protectorate_suzerain_rank_limit: n_prot_rank,
        protectorate_rejoin_cooldown_ticks: n_prot_rejoin,
        ceasefire_proposal_ticks: n_ceasefire_proposal_ticks,
        ceasefire_grace_ticks: n_ceasefire_grace_ticks,
        ceasefire_expiry_cooldown_ticks: n_ceasefire_expiry_cooldown_ticks,
        ceasefire_duration_ticks: n_ceasefire,
        faction_protection_ticks: n_prot,
        faction_create_cooldown_ticks: n_create_cd,
        secession_min_cluster: n_secession_min_cluster,
        secession_ap_cost: n_secession_ap_cost,
        secession_min_ticks: n_secession_min_ticks,
        secession_territory_min_pct: n_sec_min,
        secession_territory_max_pct: n_sec_max,
        paint_max_per_sec: n_paint_max,
        paint_burst: n_paint_burst,
        recolor_max_per_sec: n_rec_max,
        recolor_burst: n_rec_burst,
        recolor_penalty_threshold: n_rec_thresh,
        recolor_penalty_window_minutes: n_rec_win,
        recolor_global_max_per_sec: n_rec_global,
        max_development: n_max_dev,
        dev1_core_point_income: n_dev1_income,
        occupied_base_upkeep: n_base_upkeep,
        point_settlement_interval_ticks: n_settle_interval,
        point_ap_refill_all_cost: _,
        point_ap_distribution_cost: n_ap_dist_cost,
        point_ap_distribution_ticks: n_ap_dist_ticks,
        point_ap_grant_cooldown_ticks: n_ap_grant_cd,
        supply_cut_abandon_ticks: n_supply_cut,
    } = *next;

    let mut changes = Vec::new();
    if p_max_layers != n_max_layers {
        changes.push(format!("最大層数 {} 層 → {} 層", p_max_layers, n_max_layers));
    }
    if p_init_core != n_init_core {
        changes.push(format!("初期中核枠 {} マス → {} マス", p_init_core, n_init_core));
    }
    if p_assim_ticks != n_assim_ticks {
        changes.push(format!(
            "同化必要 {}T → {}T",
            p_assim_ticks, n_assim_ticks
        ));
    }
    let fmt_dist = |v: u16| {
        if v == 0 {
            "無制限".to_string()
        } else {
            format!("{} マス", v)
        }
    };
    if p_assim_dist != n_assim_dist {
        changes.push(format!(
            "同化範囲 {} → {}",
            fmt_dist(p_assim_dist),
            fmt_dist(n_assim_dist)
        ));
    }
    if p_overseas_dist != n_overseas_dist {
        changes.push(format!(
            "海越え同化範囲 {} → {}",
            fmt_dist(p_overseas_dist),
            fmt_dist(n_overseas_dist)
        ));
    }
    if p_old_core_ttl != n_old_core_ttl {
        changes.push(format!(
            "旧中核保持 {}T → {}T",
            p_old_core_ttl, n_old_core_ttl
        ));
    }
    if p_enc_cap != n_enc_cap {
        let fmt_enc = |v: u8| {
            if v == 0 {
                "無効".to_string()
            } else {
                format!("{}T", v)
            }
        };
        changes.push(format!(
            "包囲陥落 {} → {}",
            fmt_enc(p_enc_cap),
            fmt_enc(n_enc_cap)
        ));
    }
    if p_tick_iv != n_tick_iv {
        changes.push(format!("T間隔 {}分 → {}分", p_tick_iv, n_tick_iv));
    }
    if p_max_ticks != n_max_ticks {
        changes.push(format!("最大 {}T → {}T", p_max_ticks, n_max_ticks));
    }
    if p_keep != n_keep {
        let label = |n| if n == 0 { "無制限".to_owned() } else { format!("過去{n}シーズン") };
        changes.push(format!("タイムラプス保存数 {} → {}", label(p_keep), label(n_keep)));
    }
    if p_origin != n_origin {
        changes.push(format!("起点年月 {} → {}", p_origin, n_origin));
    }
    if p_months != n_months {
        changes.push(format!("期間 {}か月 → {}か月", p_months, n_months));
    }
    if (p_day, p_hh, p_mm) != (n_day, n_hh, n_mm) {
        changes.push(format!("開幕日時 {p_day}日 {p_hh:02}:{p_mm:02} → {n_day}日 {n_hh:02}:{n_mm:02}"));
    }
    if p_faction_members != n_faction_members {
        changes.push(format!("勢力人数上限 {p_faction_members} → {n_faction_members}"));
    }
    if p_members != n_members {
        changes.push(format!("同盟加盟上限 {p_members} → {n_members}"));
    }
    if p_ban != n_ban {
        changes.push(format!("停戦による同盟加入禁止 {p_ban}T → {n_ban}T"));
    }
    if p_rejoin != n_rejoin {
        changes.push(format!("同盟再加盟待機 {p_rejoin}T → {n_rejoin}T"));
    }
    if p_prot_tribute != n_prot_tribute {
        changes.push(format!("保護国純利益移転割合 {p_prot_tribute}% → {n_prot_tribute}%"));
    }
    if p_prot_max != n_prot_max {
        let fmt_max = |v: u16| if v == 0 { "無制限".to_string() } else { format!("{v}勢力") };
        changes.push(format!("保護国最大保有数 {} → {}", fmt_max(p_prot_max), fmt_max(n_prot_max)));
    }
    if p_prot_rank != n_prot_rank {
        let fmt_rank = |v: u16| if v == 0 { "制限なし".to_string() } else { format!("上位{v}勢力") };
        changes.push(format!(
            "保護国保有順位上限 {} → {}",
            fmt_rank(p_prot_rank),
            fmt_rank(n_prot_rank)
        ));
    }
    if p_prot_rejoin != n_prot_rejoin {
        changes.push(format!("保護国再締結待機 {p_prot_rejoin}T → {n_prot_rejoin}T"));
    }
    if p_ceasefire_proposal_ticks != n_ceasefire_proposal_ticks {
        changes.push(format!("停戦提案の有効期限 {} → {}", p_ceasefire_proposal_ticks, n_ceasefire_proposal_ticks));
    }
    if p_ceasefire_grace_ticks != n_ceasefire_grace_ticks {
        changes.push(format!("停戦発効猶予 {} → {}", p_ceasefire_grace_ticks, n_ceasefire_grace_ticks));
    }
    if p_ceasefire_expiry_cooldown_ticks != n_ceasefire_expiry_cooldown_ticks {
        changes.push(format!("自動失効後の再提案制限 {} → {}", p_ceasefire_expiry_cooldown_ticks, n_ceasefire_expiry_cooldown_ticks));
    }
    if p_ceasefire != n_ceasefire {
        changes.push(format!(
            "停戦期間 {}T → {}T",
            p_ceasefire, n_ceasefire
        ));
    }
    if p_prot != n_prot {
        changes.push(format!("保護期間 {}T → {}T", p_prot, n_prot));
    }
    if p_create_cd != n_create_cd {
        changes.push(format!(
            "設立間隔 {}T → {}T",
            p_create_cd, n_create_cd
        ));
    }
    if p_secession_min_cluster != n_secession_min_cluster {
        changes.push(format!("独立地盤 {} → {}", p_secession_min_cluster, n_secession_min_cluster));
    }
    if p_secession_ap_cost != n_secession_ap_cost {
        changes.push(format!("独立消費AP {} → {}", p_secession_ap_cost, n_secession_ap_cost));
    }
    if p_secession_min_ticks != n_secession_min_ticks {
        changes.push(format!("独立所属T {} → {}", p_secession_min_ticks, n_secession_min_ticks));
    }
    if p_sec_min != n_sec_min || p_sec_max != n_sec_max {
        changes.push(format!(
            "独立持出 {}〜{}% → {}〜{}%",
            p_sec_min, p_sec_max, n_sec_min, n_sec_max
        ));
    }
    if p_paint_max != n_paint_max {
        changes.push(format!(
            "通常塗り上限 {} 回/秒 → {} 回/秒",
            p_paint_max, n_paint_max
        ));
    }
    if p_paint_burst != n_paint_burst {
        changes.push(format!(
            "通常塗りバースト {} 回 → {} 回",
            p_paint_burst, n_paint_burst
        ));
    }
    if p_rec_max != n_rec_max {
        changes.push(format!(
            "色変更上限 {} 回/秒 → {} 回/秒",
            p_rec_max, n_rec_max
        ));
    }
    if p_rec_burst != n_rec_burst {
        changes.push(format!(
            "色変更バースト {} 回 → {} 回",
            p_rec_burst, n_rec_burst
        ));
    }
    if p_rec_thresh != n_rec_thresh {
        let fmt_rec_thresh = |v: u32| {
            if v == 0 {
                "無効".to_string()
            } else {
                format!("{} 回", v)
            }
        };
        changes.push(format!(
            "色変更強化しきい値 {} → {}",
            fmt_rec_thresh(p_rec_thresh),
            fmt_rec_thresh(n_rec_thresh)
        ));
    }
    if p_rec_win != n_rec_win {
        changes.push(format!(
            "色変更カウント時間 {} 分 → {} 分",
            p_rec_win, n_rec_win
        ));
    }
    if p_rec_global != n_rec_global {
        let fmt_rec_global = |v: u16| {
            if v == 0 {
                "無制限".to_string()
            } else {
                format!("{} 回/秒", v)
            }
        };
        changes.push(format!(
            "色変更全体上限 {} → {}",
            fmt_rec_global(p_rec_global),
            fmt_rec_global(n_rec_global)
        ));
    }
    if p_max_dev != n_max_dev {
        changes.push(format!("開発度上限 {} → {}", p_max_dev, n_max_dev));
    }
    if p_dev1_income != n_dev1_income {
        changes.push(format!("開発度1産出 {} → {}", p_dev1_income, n_dev1_income));
    }
    if p_base_upkeep != n_base_upkeep {
        changes.push(format!("占領地基本維持費 {} → {}", p_base_upkeep, n_base_upkeep));
    }
    if p_settle_interval != n_settle_interval {
        changes.push(format!("決算間隔 {}T → {}T", p_settle_interval, n_settle_interval));
    }
    if p_ap_dist_cost != n_ap_dist_cost {
        changes.push(format!("APチャージ費用 {} → {}", p_ap_dist_cost, n_ap_dist_cost));
    }
    if p_ap_dist_ticks != n_ap_dist_ticks {
        changes.push(format!(
            "APチャージT数 {}T → {}T",
            p_ap_dist_ticks, n_ap_dist_ticks
        ));
    }
    if p_ap_grant_cd != n_ap_grant_cd {
        changes.push(format!(
            "APチャージクールダウン {}T → {}T",
            p_ap_grant_cd, n_ap_grant_cd
        ));
    }
    if p_supply_cut != n_supply_cut {
        let fmt_sc = |v: u8| {
            if v == 0 {
                "無効".to_string()
            } else {
                format!("{}T", v)
            }
        };
        changes.push(format!(
            "補給切れ消滅 {} → {}",
            fmt_sc(p_supply_cut),
            fmt_sc(n_supply_cut)
        ));
    }
    if changes.is_empty() {
        None
    } else {
        Some(format!("ルール変更（{}）", changes.join(" / ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ap_config_diff_summary_preserves_order_wording_and_noop() {
        let base = crate::state::ApConfig {
            initial_ap: 10,
            max_ap: 100,
            refill_min: 1,
            refill_max: 5,
            endgame_threshold_pct: 20,
            endgame_ap_multiplier: 2.0,
        };
        assert_eq!(format_ap_config_diff_summary(&base, &base), None);

        let next = crate::state::ApConfig {
            initial_ap: 15,
            max_ap: 120,
            refill_min: 2,
            refill_max: 6,
            endgame_threshold_pct: 0,
            endgame_ap_multiplier: 3.0,
        };
        assert_eq!(
            format_ap_config_diff_summary(&base, &next).as_deref(),
            Some(
                "AP設定変更（初期 10 AP → 15 AP / 上限 100 AP → 120 AP / 毎T補充 1〜5 AP → 2〜6 AP / 終盤ブースト発動ライン 残り20% → 無効 / 終盤ブースト倍率 ×2 → ×3）"
            )
        );

        let reenabled = crate::state::ApConfig {
            endgame_threshold_pct: 25,
            ..next
        };
        assert_eq!(
            format_ap_config_diff_summary(&next, &reenabled).as_deref(),
            Some("AP設定変更（終盤ブースト発動ライン 無効 → 残り25%）")
        );
    }

    #[test]
    fn cost_config_diff_summary_preserves_order_wording_and_noop() {
        let base = crate::board::CostConfig {
            claim_cost: 1,
            reinforce_cost: 2,
            enemy_normal_multiplier: 2.0,
            enemy_core_multiplier: 3.0,
            core_distance_threshold: 10,
            core_distance_step: 5,
            core_distance_rate: 1.0,
            encirclement_attack_discount_pct: 25,
            ..crate::board::CostConfig::default()
        };
        assert_eq!(format_cost_config_diff_summary(&base, &base), None);

        let next = crate::board::CostConfig {
            claim_cost: 2,
            reinforce_cost: 3,
            enemy_normal_multiplier: 2.5,
            enemy_core_multiplier: 4.0,
            core_distance_threshold: 15,
            core_distance_step: 8,
            core_distance_rate: 2.0,
            encirclement_attack_discount_pct: 0,
            ..base
        };
        assert_eq!(
            format_cost_config_diff_summary(&base, &next).as_deref(),
            Some(
                "コスト設定変更（空き地 1 AP → 2 AP / 重ね塗り 2 AP → 3 AP / 敵地 ×2 → ×2.5 / 敵中核 ×3 → ×4 / 中核距離閾値 10マス → 15マス / 中核距離ステップ 5マス → 8マス / 中核距離コスト増加数 +1 AP → +2 AP / 包囲攻撃ボーナス -25% → 無効）"
            )
        );
    }

    #[test]
    fn rules_config_diff_summary_preserves_order_special_labels_and_ignores_max_ticks_auto() {
        let base = crate::board::GameRulesConfig::default();
        assert_eq!(format_rules_config_diff_summary(&base, &base), None);

        // max_ticks_auto のみの変更は差分ログを出さない
        let auto_only = crate::board::GameRulesConfig {
            max_ticks_auto: Some(!base.max_ticks_auto.unwrap_or(false)),
            ..base
        };
        assert_eq!(format_rules_config_diff_summary(&base, &auto_only), None);

        let next = crate::board::GameRulesConfig {
            max_layers: base.max_layers + 1,
            assimilation_max_distance: 0,
            overseas_assimilation_max_distance: 0,
            encirclement_capture_ticks: 0,
            timelapse_retention: if base.timelapse_retention == 0 { 3 } else { 0 },
            season_start_day: 2,
            season_start_hour: 9,
            season_start_minute: 5,
            protectorate_suzerain_rank_limit: 0,
            recolor_penalty_threshold: 0,
            recolor_global_max_per_sec: 0,
            ..base
        };
        let summary = format_rules_config_diff_summary(&base, &next).unwrap();
        let expected_parts = [
            format!("最大層数 {} 層 → {} 層", base.max_layers, next.max_layers),
            format!("同化範囲 {} マス → 無制限", base.assimilation_max_distance),
            format!(
                "海越え同化範囲 {} マス → 無制限",
                base.overseas_assimilation_max_distance
            ),
            format!("包囲陥落 {}T → 無効", base.encirclement_capture_ticks),
            format!(
                "タイムラプス保存数 {} → {}",
                if base.timelapse_retention == 0 {
                    "無制限".to_owned()
                } else {
                    format!("過去{}シーズン", base.timelapse_retention)
                },
                if next.timelapse_retention == 0 {
                    "無制限".to_owned()
                } else {
                    format!("過去{}シーズン", next.timelapse_retention)
                }
            ),
            format!(
                "開幕日時 {}日 {:02}:{:02} → 2日 09:05",
                base.season_start_day, base.season_start_hour, base.season_start_minute
            ),
            "保護国保有順位上限 上位5勢力 → 制限なし".to_owned(),
            format!(
                "色変更強化しきい値 {} 回 → 無効",
                base.recolor_penalty_threshold
            ),
            format!(
                "色変更全体上限 {} 回/秒 → 無制限",
                base.recolor_global_max_per_sec
            ),
        ];
        assert_eq!(
            summary,
            format!("ルール変更（{}）", expected_parts.join(" / "))
        );
    }
}

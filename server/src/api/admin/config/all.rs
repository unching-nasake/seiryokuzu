//! 管理者設定の一括更新 API（AP・コスト・ゲームルールを単一トランザクションで保存）。

use super::patch::{
    merge_ap_patch_with_conflict_check, merge_cost_patch_with_conflict_check,
    merge_rules_patch_with_conflict_check, PreserveDistributionFields,
};
use super::*;

#[derive(Deserialize)]
pub struct AdminUpdateAllConfigPayload {
    pub ap_config: ApConfig,
    pub cost_config: crate::board::CostConfig,
    pub game_rules: crate::board::GameRulesConfig,
    #[serde(default)]
    pub ap_config_patch: Option<RulesPatchPayload>,
    #[serde(default)]
    pub cost_config_patch: Option<RulesPatchPayload>,
    #[serde(default)]
    pub game_rules_patch: Option<RulesPatchPayload>,
    #[serde(default)]
    pub point_unit: Option<String>,
    #[serde(default)]
    pub expected_point_unit: Option<String>,
}

pub(super) fn parse_confirmed_timelapse_ids(headers: &HeaderMap) -> Result<Vec<i64>, Response> {
    match headers.get("x-confirmed-timelapse-ids") {
        None => Ok(Vec::new()),
        Some(value) => {
            let invalid = || api_err(StatusCode::BAD_REQUEST, "タイムラプスの削除対象が不正です");
            let Ok(raw) = value.to_str() else {
                return Err(invalid());
            };
            let mut ids = Vec::new();
            if !raw.trim().is_empty() {
                for item in raw.split(',') {
                    let Ok(id) = item.trim().parse::<i64>() else {
                        return Err(invalid());
                    };
                    ids.push(id);
                }
                ids.sort_unstable_by(|a, b| b.cmp(a));
            }
            Ok(ids)
        }
    }
}

/// HTTP ルート用: 旧形式の `game_rules` 全量保存で省略された AP 配布設定項目を現値保持する
pub async fn admin_update_all_config_http_route(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    let preserve_rules = raw
        .get("game_rules")
        .and_then(|v| v.as_object())
        .map(PreserveDistributionFields::from_rules_object)
        .unwrap_or_default();
    let preserve_cost = raw
        .get("cost_config")
        .and_then(|v| v.as_object())
        .map(PreserveDistributionFields::from_rules_object)
        .unwrap_or_default();
    let payload: AdminUpdateAllConfigPayload = match serde_json::from_value(raw) {
        Ok(p) => p,
        Err(e) => {
            return api_err(
                StatusCode::BAD_REQUEST,
                format!("設定データの形式が不正です: {e}"),
            );
        }
    };
    admin_update_all_config_with_clock_and_preserve_all(
        addr,
        state,
        headers,
        payload,
        Utc::now,
        preserve_rules,
        preserve_cost,
    )
    .await
}

/// AP・コスト・ルールの3設定を事前検証したうえで単一トランザクションで原子的に確定する
#[cfg(test)]
pub async fn admin_update_all_config(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    payload: Json<AdminUpdateAllConfigPayload>,
) -> Response {
    admin_update_all_config_with_clock(addr, state, headers, payload, Utc::now).await
}

#[cfg(test)]
pub(crate) async fn admin_update_all_config_with_clock(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminUpdateAllConfigPayload>,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
) -> Response {
    admin_update_all_config_with_clock_and_preserve(
        addr,
        state,
        headers,
        payload,
        clock,
        PreserveDistributionFields::default(),
    )
    .await
}

#[cfg(test)]
async fn admin_update_all_config_with_clock_and_preserve(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    payload: AdminUpdateAllConfigPayload,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
    preserve_dist: PreserveDistributionFields,
) -> Response {
    admin_update_all_config_with_clock_and_preserve_all(
        ConnectInfo(addr),
        State(state),
        headers,
        payload,
        clock,
        preserve_dist,
        PreserveDistributionFields::default(),
    )
    .await
}

async fn admin_update_all_config_with_clock_and_preserve_all(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    payload: AdminUpdateAllConfigPayload,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
    preserve_dist: PreserveDistributionFields,
    preserve_cost: PreserveDistributionFields,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();
    if payload.ap_config_patch.is_none() {
        if let Err(msg) = payload.ap_config.validate() {
            return api_err(StatusCode::BAD_REQUEST, msg);
        }
    }
    if payload.cost_config_patch.is_none() {
        if let Err(msg) = payload.cost_config.validate() {
            return api_err(StatusCode::BAD_REQUEST, msg);
        }
    }
    if payload.game_rules_patch.is_none() {
        if let Err(msg) = payload.game_rules.validate() {
            return api_err(StatusCode::BAD_REQUEST, msg);
        }
    }
    let next_point_unit = match payload.point_unit.as_deref() {
        Some(raw) => match crate::state::normalize_and_validate_point_unit(raw) {
            Ok(unit) => Some(unit),
            Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    let confirmed_ids = match parse_confirmed_timelapse_ids(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let explicit_max_ticks = headers.get("x-explicit-max-ticks").is_some_and(|v| v == "1");
    let reset_max_ticks_auto = headers
        .get("x-reset-max-ticks-auto")
        .is_some_and(|v| v == "1");
    let preserve_timelapse_retention = headers
        .get("x-preserve-timelapse-retention")
        .is_some_and(|v| v == "1");
    let expected_timelapse_retention = match headers.get("x-expected-timelapse-retention") {
        None => None,
        Some(value) => {
            let invalid = || api_err(StatusCode::BAD_REQUEST, "タイムラプスの保存上限指定が不正です");
            let Ok(raw) = value.to_str() else { return invalid() };
            let Ok(parsed) = raw.trim().parse::<u32>() else { return invalid() };
            Some(parsed)
        }
    };

    let state_clone = Arc::clone(&state);
    run_uncancellable_mutation(async move {
        let _action_guard = state_clone.action_mutex.lock().await;
        let prev_ap = state_clone.current_ap_config();
        let prev_cost = state_clone.current_cost_config();
        let cur_rules = state_clone.current_game_rules();
        let cur_point_unit = state_clone.current_point_unit();
        let mut point_unit_changed = false;
        if let Some(ref unit) = next_point_unit {
            if cur_point_unit != *unit {
                if let Some(ref expected) = payload.expected_point_unit {
                    if cur_point_unit != *expected {
                        return api_err_with_code(
                            StatusCode::CONFLICT,
                            "config_conflict",
                            "別画面で勢力ポイント単位が変更されています。現在の設定を確認してから再度保存してください",
                        );
                    }
                }
                point_unit_changed = true;
            }
        }
        let next_ap = match payload.ap_config_patch.as_ref() {
            Some(patch) => match merge_ap_patch_with_conflict_check(&prev_ap, patch) {
                Ok(a) => a,
                Err(resp) => return resp,
            },
            None => payload.ap_config,
        };
        let next_cost = match payload.cost_config_patch.as_ref() {
            Some(patch) => match merge_cost_patch_with_conflict_check(&prev_cost, patch, true) {
                Ok(c) => c,
                Err(resp) => return resp,
            },
            None => {
                let mut full = payload.cost_config;
                preserve_cost.apply(&mut full, &prev_cost);
                if let Err(msg) = full.validate() {
                    return api_err(StatusCode::BAD_REQUEST, msg);
                }
                full
            }
        };
        let mut merged_rules = match payload.game_rules_patch.as_ref() {
            Some(patch) => match merge_rules_patch_with_conflict_check(&cur_rules, patch, reset_max_ticks_auto, state_clone.current_cycle_id()) {
                Ok(r) => r,
                Err(resp) => return resp,
            },
            None => {
                let mut full = payload.game_rules;
                preserve_dist.apply(&mut full, &cur_rules);
                if let Err(msg) = full.validate() {
                    return api_err(StatusCode::BAD_REQUEST, msg);
                }
                full
            }
        };
        if preserve_timelapse_retention {
            merged_rules.timelapse_retention = cur_rules.timelapse_retention;
        } else if let Some(expected_retention) = expected_timelapse_retention {
            if cur_rules.timelapse_retention != expected_retention {
                return api_err(
                    StatusCode::CONFLICT,
                    "タイムラプスの保存上限が別の画面で変更されました。画面を再確認してからやり直してください",
                );
            }
        } else if merged_rules.timelapse_retention != cur_rules.timelapse_retention {
            let patch_checked_retention = payload
                .game_rules_patch
                .as_ref()
                .is_some_and(|p| p.changes.contains_key("timelapse_retention"));
            if !patch_checked_retention {
                return api_err(
                    StatusCode::CONFLICT,
                    "タイムラプスの保存上限を変更するには編集元の照合が必要です。画面を再確認してからやり直してください",
                );
            }
        }

        if let Err(msg) = next_cost.validate_for_max_layers(merged_rules.max_layers) {
            let legacy_compatible = next_cost == prev_cost
                && merged_rules.max_layers <= cur_rules.max_layers
                && next_cost
                    .validate_legacy_for_max_layers(merged_rules.max_layers)
                    .is_ok();
            if !legacy_compatible {
                return api_err(StatusCode::BAD_REQUEST, msg);
            }
        }
        let ap_cfg_json = match serde_json::to_string(&next_ap) {
            Ok(j) => j,
            Err(e) => return api_internal_err("AP設定シリアライズ失敗", e),
        };

        let current_ov = *state_clone.phase_override.read();
        let season_id = state_clone.current_season_id();
        let next_schedule = crate::season::SeasonSchedule::from_rules(merged_rules);
        let start_changed = cur_rules.season_origin_month != merged_rules.season_origin_month
            || cur_rules.season_months != merged_rules.season_months
            || cur_rules.season_start_day != merged_rules.season_start_day
            || cur_rules.season_start_hour != merged_rules.season_start_hour
            || cur_rules.season_start_minute != merged_rules.season_start_minute;
        let _lifecycle = state_clone.season_lifecycle_lock.write().await;

        let now = clock();
        let tick_schedule_changed =
            start_changed || cur_rules.tick_interval_minutes != merged_rules.tick_interval_minutes;
        let new_cycle_id = if start_changed {
            Some(crate::season::compute_cycle_id(now, next_schedule))
        } else {
            None
        };
        let effective_cycle_id = new_cycle_id.unwrap_or_else(|| state_clone.current_cycle_id());
        let mut next_rules = merged_rules;
        resolve_max_ticks_and_auto(
            &cur_rules,
            &mut next_rules,
            state_clone.current_cycle_id(),
            effective_cycle_id,
            next_schedule,
            tick_schedule_changed,
            explicit_max_ticks,
            reset_max_ticks_auto,
            payload.game_rules_patch.as_ref().is_some_and(|p| p.changes.contains_key("max_ticks_auto")),
        );
        let new_offset = if (tick_schedule_changed && current_ov.is_none())
            || current_ov == Some(SeasonPhase::Preparation)
        {
            0
        } else {
            state_clone.compute_synced_tick_offset_for_mode_change_for_cycle_at(
                now,
                next_rules,
                current_ov,
                effective_cycle_id,
            )
        };
        let tick_num = state_clone.actual_tick_number_with_for_cycle_at(
            now,
            next_rules,
            current_ov,
            new_offset,
            effective_cycle_id,
        );
        let natural_phase =
            crate::season::compute_phase_jst_for_cycle(now, effective_cycle_id, next_schedule);
        let next_prep_auto_start_at = if current_ov == Some(SeasonPhase::Preparation)
            && (start_changed || state_clone.prep_auto_start_at.load(Ordering::Acquire) <= 0)
        {
            Some(crate::season::next_season_start_utc(now, next_schedule).timestamp())
        } else {
            None
        };
        let (new_auto_frozen_season_id, was_auto_frozen) = match resolve_auto_frozen_season_id(
            &state_clone,
            now,
            season_id,
            &cur_rules,
            &next_rules,
            current_ov,
            natural_phase,
            new_offset,
            effective_cycle_id,
            tick_schedule_changed,
            tick_num,
        )
        .await
        {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        let prev_is_auto_schedule = current_ov.is_none() && !was_auto_frozen;
        let prev_phase = state_clone.phase_at(now);
        let next_phase = if new_auto_frozen_season_id == season_id {
            SeasonPhase::Frozen
        } else {
            current_ov.unwrap_or(natural_phase)
        };
        let next_is_auto_schedule = current_ov.is_none() && new_auto_frozen_season_id != season_id;

        let prev_boost_active = state_clone.endgame_boost_active.load(Ordering::Acquire);
        let next_boost_active = next_phase == SeasonPhase::Active
            && state_clone.endgame_boost_for_tick(
                next_ap,
                next_rules,
                current_ov,
                effective_cycle_id,
                new_offset,
                tick_num,
            );
        let effective_max_ap = next_ap.effective_bounds(next_boost_active).0;
        let boost_changed = next_boost_active != prev_boost_active;

        let should_clamp_old_core = next_rules.old_core_ttl_ticks < cur_rules.old_core_ttl_ticks;
        let crate::api::PreparedBoardDiff {
            cells: old_core_diffs,
            payloads: old_core_chunk_payloads,
            chunk_ids: old_core_saved_cids,
        } = if should_clamp_old_core {
            let max_ttl = next_rules.old_core_ttl_ticks;
            match crate::api::prepare_board_diff(&state_clone, move |board| {
                board.collect_clamp_old_core_ttl_diffs(max_ttl)
            })
            .await
            {
                Ok(diff) => diff,
                Err(resp) => return resp,
            }
        } else {
            Default::default()
        };
        let dev_clamp = if next_rules.max_development < cur_rules.max_development {
            match prepare_dev_clamp(&state_clone, next_rules.max_development).await {
                Ok(clamp) => clamp,
                Err(resp) => return resp,
            }
        } else {
            PreparedDevClamp::default()
        };

        let rules_json = match serde_json::to_string(&next_rules) {
            Ok(j) => j,
            Err(e) => return api_internal_err("ゲームルールシリアライズ失敗", e),
        };

        let mut tx = match crate::db::begin_immediate(&state_clone.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("設定一括保存TX開始失敗", e),
        };
        if let Err(resp) =
            verify_admin_write_session_in_tx(&mut tx, &state_clone, &admin_session).await
        {
            return resp;
        }

        let mut expired = if cur_rules.timelapse_retention != next_rules.timelapse_retention {
            match crate::db::apply_timelapse_retention(&mut tx, next_rules.timelapse_retention).await {
                Ok(v) => v,
                Err(e) => return api_internal_err("タイムラプス保存数の変更失敗", e),
            }
        } else {
            Vec::new()
        };
        expired.sort_unstable_by(|a, b| b.cmp(a));
        if expired != confirmed_ids {
            return api_err(
                StatusCode::CONFLICT,
                "タイムラプスの削除対象が変わりました。保存数と削除対象を再確認してください",
            );
        }

        // 1) AP設定 + 上限引き下げクランプ
        if let Err(e) = save_setting_in_tx(&mut tx, "ap_config", &ap_cfg_json).await {
            return api_internal_err("AP設定保存失敗", e);
        }
        if next_ap.max_ap < prev_ap.max_ap {
            if let Err(e) = sqlx::query("UPDATE users SET ap = ? WHERE ap > ?")
                .bind(effective_max_ap)
                .bind(effective_max_ap)
                .execute(&mut *tx)
                .await
            {
                return api_internal_err("ユーザーAP上限調整失敗", e);
            }
        }
        let ap_changed = next_ap != prev_ap;
        let ap_diff_summary = format_ap_config_diff_summary(&prev_ap, &next_ap);
        if let Some(summary) = ap_diff_summary.as_deref() {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "管理者", 0, "system", summary),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
            if let Err(e) = crate::db::insert_user_notifications_for_all_users_in_tx(
                &mut tx,
                season_id,
                "info",
                ADMIN_AP_CONFIG_NOTIF_TITLE,
                summary,
            )
            .await
            {
                return api_internal_err("AP設定変更通知の永続化失敗", e);
            }
        }

        // 2) コスト設定
        if let Err(e) = crate::db::save_cost_config_tx(&mut tx, &next_cost).await {
            return api_internal_err("コスト設定保存失敗", e);
        }
        let cost_changed = next_cost != prev_cost;
        let cost_diff_summary = format_cost_config_diff_summary(&prev_cost, &next_cost);
        if let Some(summary) = cost_diff_summary.as_deref() {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "管理者", 0, "system", summary),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
            if let Err(e) = crate::db::insert_user_notifications_for_all_users_in_tx(
                &mut tx,
                season_id,
                "info",
                ADMIN_COST_CONFIG_NOTIF_TITLE,
                summary,
            )
            .await
            {
                return api_internal_err("コスト設定変更通知の永続化失敗", e);
            }
        }

        // 3) ゲームルール設定
        if let Err(e) = save_setting_in_tx(&mut tx, "game_rules", &rules_json).await {
            return api_internal_err("ゲームルール保存失敗", e);
        }
        if point_unit_changed {
            if let Some(ref unit) = next_point_unit {
                if let Err(e) = save_setting_in_tx(&mut tx, "point_unit", unit).await {
                    return api_internal_err("ポイント単位保存エラー", e);
                }
            }
        }
        if let Err(e) =
            save_setting_in_tx(&mut tx, "manual_tick_offset", &new_offset.to_string()).await
        {
            return api_internal_err("手動ティックオフセット保存失敗", e);
        }
        if let Err(e) = save_setting_in_tx(
            &mut tx,
            "auto_frozen_season_id",
            &new_auto_frozen_season_id.to_string(),
        )
        .await
        {
            return api_internal_err("自動凍結フラグ保存失敗", e);
        }
        if let Some(cid) = new_cycle_id {
            if let Err(e) =
                save_setting_in_tx(&mut tx, "last_active_cycle_id", &cid.to_string()).await
            {
                return api_internal_err("シーズンサイクルID保存失敗", e);
            }
        }
        if let Some(ts) = next_prep_auto_start_at {
            if let Err(e) = save_setting_in_tx(&mut tx, "prep_auto_start_at", &ts.to_string()).await
            {
                return api_internal_err("準備自動開幕時刻保存失敗", e);
            }
        }
        let entering_natural_frozen_without_active =
            !prev_is_auto_schedule && next_is_auto_schedule && next_phase == SeasonPhase::Frozen;
        let next_catchup_min = (tick_schedule_changed
            || (prev_phase != SeasonPhase::Active && next_phase == SeasonPhase::Active)
            || entering_natural_frozen_without_active)
            .then(|| state_clone.next_tick_catchup_min_minute(now));
        if let Some(min_mk) = next_catchup_min {
            if let Err(e) =
                save_setting_in_tx(&mut tx, "tick_catchup_min_minute", &min_mk.to_string()).await
            {
                return api_internal_err("Tick補完禁止境界保存失敗", e);
            }
        }
        if tick_schedule_changed {
            if let Err(e) = sqlx::query("DELETE FROM game_settings WHERE key = 'last_tick_hour'")
                .execute(&mut *tx)
                .await
            {
                return api_internal_err("last_tick_hour リセット失敗", e);
            }
        }
        if let Err(resp) = adjust_rule_cooldowns(&mut tx, season_id, &cur_rules, &next_rules).await {
            return resp;
        }
        let rules_changed = next_rules != cur_rules;
        let phase_changed = prev_phase != next_phase;
        let rules_diff_summary = format_rules_config_diff_summary(&cur_rules, &next_rules);
        if let Some(summary) = rules_diff_summary.as_deref() {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "管理者", 0, "system", summary),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
            if let Err(e) = crate::db::insert_user_notifications_for_all_users_in_tx(
                &mut tx,
                season_id,
                "info",
                ADMIN_RULES_CONFIG_NOTIF_TITLE,
                summary,
            )
            .await
            {
                return api_internal_err("ゲームルール変更通知の永続化失敗", e);
            }
        }
        if phase_changed {
            let phase_log = if next_phase == SeasonPhase::Frozen
                && new_auto_frozen_season_id == season_id
            {
                ("システム", "最大T到達により凍結フェーズへ移行".to_string())
            } else {
                let phase_label = match next_phase {
                    SeasonPhase::Preparation => "準備",
                    SeasonPhase::Active => "開催",
                    SeasonPhase::Frozen => "凍結（結果発表）",
                };
                ("管理者", format!("フェーズ移行 → {}（ルール変更）", phase_label))
            };
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, phase_log.0, 0, "system", &phase_log.1),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
            if let Err(e) = save_setting_in_tx(
                &mut tx,
                "last_synced_phase",
                &format_synced_phase_setting(season_id, next_phase),
            )
            .await
            {
                return api_internal_err("同期済みフェーズ保存失敗", e);
            }
        }
        if !prev_boost_active && next_boost_active {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    0,
                    "system",
                    &next_ap.endgame_boost_log_summary(),
                ),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
        }
        if boost_changed {
            if let Err(e) = save_setting_in_tx(
                &mut tx,
                "endgame_boost_active",
                if next_boost_active { "1" } else { "0" },
            )
            .await
            {
                return api_internal_err("終盤ブースト状態保存失敗", e);
            }
        }
        if !old_core_chunk_payloads.is_empty() {
            if let Err(e) =
                crate::db::save_chunks_in_tx(&mut tx, season_id, &old_core_chunk_payloads).await
            {
                return api_internal_err("旧中核履歴クランプチャンク保存失敗", e);
            }
        }
        if let Err(resp) = persist_dev_clamp_in_tx(&mut tx, season_id, &dev_clamp).await {
            return resp;
        }
        let should_clear_encirclement =
            next_rules.encirclement_capture_ticks == 0 && next_rules.supply_cut_abandon_ticks == 0;
        if should_clear_encirclement {
            if let Err(e) = sqlx::query("DELETE FROM cell_encirclement WHERE season_id = ?")
                .bind(season_id)
                .execute(&mut *tx)
                .await
            {
                return api_internal_err("包囲経過状態クリア失敗", e);
            }
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("設定一括保存コミット失敗", e);
        }

        // コミット成功後にインメモリ状態をまとめて反映
        // 上限引き下げによる DB 実残高調整を操作排他内で版付けし、旧AP通知や初回WS読取競合を失効させる
        let clamped_ap_version =
            (next_ap.max_ap < prev_ap.max_ap).then(|| state_clone.next_global_ap_version());
        *state_clone.ap_config.write() = next_ap;
        *state_clone.cost_config.write() = next_cost;
        if point_unit_changed {
            if let Some(ref unit) = next_point_unit {
                *state_clone.point_unit.write() = unit.clone();
            }
        }
        publish_game_rules(&state_clone, next_rules);
        state_clone.invalidate_timelapse_frames(None);
        let all_encirclement_cache_stale =
            prev_cost.encirclement_attack_discount_pct != next_cost.encirclement_attack_discount_pct
                || (cur_rules.encirclement_capture_ticks == 0)
                    != (next_rules.encirclement_capture_ticks == 0)
                || cur_rules.supply_cut_abandon_ticks != next_rules.supply_cut_abandon_ticks;
        if should_clear_encirclement {
            let mut board = state_clone.board.write();
            board.cell_encirclement.clear();
            board.clear_encirclement_cleared_cells();
            drop(board);
            state_clone.invalidate_encirclement_cache();
        } else if all_encirclement_cache_stale {
            state_clone.invalidate_encirclement_cache();
        }
        *state_clone.manual_tick_offset.write() = new_offset;
        state_clone
            .auto_frozen_season_id
            .store(new_auto_frozen_season_id, Ordering::Release);
        state_clone
            .endgame_boost_active
            .store(next_boost_active, Ordering::Release);
        if let Some(cid) = new_cycle_id {
            state_clone.season_cycle_id.store(cid, Ordering::Release);
        }
        if let Some(ts) = next_prep_auto_start_at {
            state_clone.prep_auto_start_at.store(ts, Ordering::Release);
        }
        if tick_schedule_changed {
            state_clone
                .tick_schedule_reset_gen
                .fetch_add(1, Ordering::AcqRel);
        }
        if let Some(min_mk) = next_catchup_min {
            *state_clone.tick_catchup_min_minute.write() = Some(min_mk);
        }
        if prev_phase != next_phase || prev_is_auto_schedule != next_is_auto_schedule {
            state_clone.record_committed_phase(season_id, next_phase, next_is_auto_schedule);
        }
        let old_core_start_ver = if !old_core_diffs.is_empty() {
            apply_cleared_faction_board_with_painters_in_memory(
                &state_clone,
                &old_core_diffs,
                &old_core_saved_cids,
                &[],
                &[],
            )
        } else {
            None
        };
        // resync_required / rules_config_updated の配信前にメモリ盤面とキャッシュを更新し、古い開発度の再読込を防ぐ
        if cost_changed || rules_changed {
            state_clone.invalidate_factions_only_cache();
        }
        let dev_clamp_ver = apply_dev_clamp_in_memory(&state_clone, &dev_clamp);

        tracing::warn!(
            "管理者監査ログ: admin_id={} が設定一括保存を実行 (max_ap={}, claim_cost={}, tick_interval={}分, max_ticks={})",
            admin_id,
            next_ap.max_ap,
            next_cost.claim_cost,
            next_rules.tick_interval_minutes,
            next_rules.max_ticks
        );

        if ap_changed || boost_changed {
            let mut ap_cfg_event = serde_json::json!({
                "type": "ap_config_updated",
                "ap_config": next_ap,
                "effective_max_ap": effective_max_ap,
                "endgame_boost": next_boost_active,
            });
            if let Some(ap_ver) = clamped_ap_version {
                ap_cfg_event["ap_version"] = serde_json::json!(ap_ver);
            }
            if let Some(summary) = ap_diff_summary {
                ap_cfg_event["summary"] = serde_json::Value::String(summary);
            }
            state_clone.broadcast_event_frame(encode_event_json(&ap_cfg_event.to_string()));
        }
        if cost_changed {
            let mut event = serde_json::json!({
                "type": "cost_config_updated",
                "cost_config": next_cost,
            });
            if let Some(summary) = cost_diff_summary {
                event["summary"] = serde_json::Value::String(summary);
            }
            state_clone.broadcast_event_frame(encode_event_json(&event.to_string()));
        }
        if point_unit_changed {
            if let Some(ref unit) = next_point_unit {
                tracing::warn!(
                    "管理者監査ログ: admin_id={} が勢力ポイント単位を変更 (point_unit={:?})",
                    admin_id,
                    unit
                );
                let ev = serde_json::json!({
                    "type": "point_unit_updated",
                    "point_unit": unit,
                });
                state_clone.broadcast_event_frame(encode_event_json(&ev.to_string()));
            }
        }
        if rules_changed {
            let mut event = serde_json::json!({
                "type": "rules_config_updated",
                "season_number": effective_cycle_id,
                "season_start_unix": state_clone.refill_anchor_utc(next_schedule).timestamp(),
                "season_end_unix": state_clone.season_end_unix_at(now),
                "next_season_start_unix": state_clone.next_season_start_unix_at(now),
                "game_rules": next_rules,
                "effective_max_ap": effective_max_ap,
                "endgame_boost": next_boost_active,
            });
            if let Some(summary) = rules_diff_summary {
                event["summary"] = serde_json::Value::String(summary);
            }
            state_clone.broadcast_event_frame(encode_event_json(&event.to_string()));
        }
        if phase_changed {
            state_clone.broadcast_phase_sync(
                state_clone.phase_at(now),
                state_clone.tick_number_at(now),
                crate::protocol::AP_UNCHANGED,
                state_clone.next_refill_unix_at(now),
                season_id,
            );
        } else if ap_changed || rules_changed || boost_changed {
            state_clone.broadcast_tick_sync(
                state_clone.phase_at(now),
                state_clone.tick_number_at(now),
                crate::protocol::AP_UNCHANGED,
                state_clone.next_refill_unix_at(now),
                season_id,
            );
        }
        if !old_core_diffs.is_empty() {
            broadcast_cleared_faction_board(&state_clone, &old_core_diffs, old_core_start_ver);
        }
        broadcast_dev_clamp(
            &state_clone,
            &dev_clamp,
            dev_clamp_ver,
            old_core_diffs.len(),
        );

        let response_point_unit = if point_unit_changed {
            next_point_unit.unwrap_or(cur_point_unit)
        } else {
            cur_point_unit
        };
        Json(serde_json::json!({
            "ok": true,
            "ap_config": next_ap,
            "effective_max_ap": effective_max_ap,
            "endgame_boost_active": next_boost_active,
            "cost_config": next_cost,
            "game_rules": next_rules,
            "point_unit": response_point_unit,
        }))
        .into_response()
    })
    .await
}

//! 管理者による AP・コスト・ゲームタイトル・ポイント単位設定の更新 API。

use super::patch::{merge_ap_patch_with_conflict_check, merge_cost_patch_with_conflict_check};
use super::*;

/// 旧クライアントの全項目送信も受け付ける。差分があるときはロック取得後の現行値を基準にする。
#[derive(Deserialize)]
pub struct AdminConfigUpdate<T> {
    #[serde(flatten)]
    pub config: T,
    pub patch: Option<RulesPatchPayload>,
}

pub async fn admin_update_ap_config(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AdminConfigUpdate<ApConfig>>,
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

    run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    let _lifecycle = state.season_lifecycle_lock.write().await;
    let prev_cfg = state.current_ap_config();
    let payload = match request.patch {
        Some(patch) => match merge_ap_patch_with_conflict_check(&prev_cfg, &patch) {
            Ok(cfg) => cfg,
            Err(resp) => return resp,
        },
        None => {
            if let Err(msg) = request.config.validate() {
                return api_err(StatusCode::BAD_REQUEST, msg);
            }
            request.config
        }
    };
    let ap_cfg_json = match serde_json::to_string(&payload) {
        Ok(j) => j,
        Err(e) => return api_internal_err("AP設定シリアライズ失敗", e),
    };
    let sync_now = Utc::now();
    let prev_boost_active = state.endgame_boost_active.load(Ordering::Acquire);
    let boost_active = state.endgame_boost_with_config_at(sync_now, payload);
    let effective_max_ap = payload.effective_bounds(boost_active).0;

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("AP設定・上限調整TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }

    // AP設定の永続化と既存ユーザー・勢力の AP 上限調整を同一トランザクションで原子的に実行する
    if let Err(e) = crate::db::save_setting_in_tx(&mut tx, "ap_config", &ap_cfg_json).await {
        return api_internal_err("AP設定保存失敗", e);
    }

    // 上限引き下げ時に既存ユーザーの AP が上限を超えないよう調整
    if payload.max_ap < prev_cfg.max_ap {
        if let Err(e) = sqlx::query("UPDATE users SET ap = ? WHERE ap > ?")
            .bind(effective_max_ap)
            .bind(effective_max_ap)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("ユーザーAP上限調整失敗", e);
        }
    }
    let cfg_changed = payload != prev_cfg;
    let boost_changed = boost_active != prev_boost_active;
    let season_id = state.current_season_id();
    let ap_diff_summary = format_ap_config_diff_summary(&prev_cfg, &payload);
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
    if !prev_boost_active && boost_active {
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(state.current_season_id(), 0, "システム", 0, "system", &payload.endgame_boost_log_summary()),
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
            if boost_active { "1" } else { "0" },
        )
        .await
        {
            return api_internal_err("終盤ブースト状態保存失敗", e);
        }
    }
    if let Err(e) = tx.commit().await {
        return api_internal_err("AP上限調整TXコミット失敗", e);
    }
    // 上限引き下げによる DB 実残高調整を操作排他内で版付けし、旧AP通知や初回WS読取競合を失効させる
    let clamped_ap_version =
        (payload.max_ap < prev_cfg.max_ap).then(|| state.next_global_ap_version());
    tracing::warn!(
        "管理者監査ログ: admin_id={} がAP設定変更を実行 (initial_ap={}, max_ap={}, refill={}〜{})",
        admin_id,
        payload.initial_ap,
        payload.max_ap,
        payload.refill_min,
        payload.refill_max
    );

    *state.ap_config.write() = payload;
    state
        .endgame_boost_active
        .store(boost_active, Ordering::Release);
    if payload.max_ap < prev_cfg.max_ap {
        // 一括 AP クランプと同時期の WS 初期同期が旧 AP を返さないよう全体 AP 版を進める
        state.next_global_ap_version();
    }

    if cfg_changed || boost_changed {
        let mut ap_cfg_event = serde_json::json!({
            "type": "ap_config_updated",
            "ap_config": payload,
            "effective_max_ap": effective_max_ap,
            "endgame_boost": boost_active,
        });
        if let Some(ap_ver) = clamped_ap_version {
            ap_cfg_event["ap_version"] = serde_json::json!(ap_ver);
        }
        if let Some(summary) = ap_diff_summary {
            ap_cfg_event["summary"] = serde_json::Value::String(summary);
        }
        state.broadcast_event_frame(encode_event_json(&ap_cfg_event.to_string()));
        state.broadcast_tick_sync(
            state.phase_at(sync_now),
            state.tick_number_at(sync_now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(sync_now),
            state.current_season_id(),
        );
    }

    Json(serde_json::json!({
        "ok": true,
        "ap_config": payload,
        "effective_max_ap": effective_max_ap,
        "endgame_boost_active": boost_active,
    }))
    .into_response()
    })
    .await
}

/// HTTP ルート用: 旧形式のコスト全量保存で省略された項目を現値保持する
pub async fn admin_update_cost_config_http_route(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    let preserve_cost = raw
        .as_object()
        .filter(|obj| obj.get("patch").is_none_or(|v| v.is_null()))
        .map(super::patch::PreserveDistributionFields::from_rules_object)
        .unwrap_or_default();
    let request: AdminConfigUpdate<crate::board::CostConfig> = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => {
            return api_err(
                StatusCode::BAD_REQUEST,
                format!("コスト設定データの形式が不正です: {e}"),
            );
        }
    };
    admin_update_cost_config_inner(addr, state, headers, request, preserve_cost).await
}

pub async fn admin_update_cost_config(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AdminConfigUpdate<crate::board::CostConfig>>,
) -> Response {
    admin_update_cost_config_inner(
        addr,
        state,
        headers,
        request,
        super::patch::PreserveDistributionFields::default(),
    )
    .await
}

async fn admin_update_cost_config_inner(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: AdminConfigUpdate<crate::board::CostConfig>,
    preserve_cost: super::patch::PreserveDistributionFields,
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
    run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    let prev_cfg = state.current_cost_config();
    let payload = match request.patch {
        Some(patch) => match merge_cost_patch_with_conflict_check(&prev_cfg, &patch, false) {
            Ok(cfg) => cfg,
            Err(resp) => return resp,
        },
        None => {
            let mut full = request.config;
            preserve_cost.apply(&mut full, &prev_cfg);
            if let Err(msg) = full.validate() {
                return api_err(StatusCode::BAD_REQUEST, msg);
            }
            full
        }
    };
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("コスト設定保存TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }
    if let Err(e) = crate::db::save_cost_config_tx(&mut tx, &payload).await {
        return api_internal_err("コスト設定保存失敗", e);
    }
    let cfg_changed = payload != prev_cfg;
    let season_id = state.current_season_id();
    let cost_diff_summary = format_cost_config_diff_summary(&prev_cfg, &payload);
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
    if let Err(e) = tx.commit().await {
        return api_internal_err("コスト設定保存TXコミット失敗", e);
    }
    tracing::warn!(
        "管理者監査ログ: admin_id={} がコスト設定変更を実行 (claim_cost={}, reinforce_cost={}, core_threshold={}, core_step={}, core_rate={}, encirclement_discount_pct={})",
        admin_id,
        payload.claim_cost,
        payload.reinforce_cost,
        payload.core_distance_threshold,
        payload.core_distance_step,
        payload.core_distance_rate,
        payload.encirclement_attack_discount_pct,
    );

    *state.cost_config.write() = payload;
    if prev_cfg.encirclement_attack_discount_pct != payload.encirclement_attack_discount_pct {
        state.invalidate_encirclement_cache();
    }
    if prev_cfg.core_distance_threshold != payload.core_distance_threshold
        || prev_cfg.core_distance_step != payload.core_distance_step
        || (prev_cfg.core_distance_rate - payload.core_distance_rate).abs() > f64::EPSILON
    {
        state.invalidate_factions_only_cache();
    }

    if cfg_changed {
        let mut event = serde_json::json!({
            "type": "cost_config_updated",
            "cost_config": payload,
        });
        if let Some(summary) = cost_diff_summary {
            event["summary"] = serde_json::Value::String(summary);
        }
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
    }

    Json(serde_json::json!({
        "ok": true,
        "cost_config": payload,
    }))
    .into_response()
    })
    .await
}


#[derive(Deserialize)]
pub struct AdminUpdateGameTitlePayload {
    pub game_title: String,
    /// 旧クライアントは編集元を送信しない。
    pub expected_game_title: Option<String>,
}

pub async fn admin_update_game_title(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminUpdateGameTitlePayload>,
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
    let next_title = match crate::state::normalize_and_validate_game_title(&payload.game_title) {
        Ok(t) => t,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    let state_clone = Arc::clone(&state);
    let title_for_task = next_title.clone();
    let admin_id_for_task = admin_id.clone();
    run_uncancellable_mutation(async move {
        #[cfg(test)]
        state_clone.record_admin_lock_wait();
        let _action_guard = state_clone.action_mutex.lock().await;
        let mut tx = match crate::db::begin_immediate(&state_clone.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ゲームタイトル保存TX開始失敗", e),
        };
        if let Err(resp) =
            verify_admin_write_session_in_tx(&mut tx, &state_clone, &admin_session).await
        {
            return resp;
        }
        if let Some(expected) = payload.expected_game_title {
            let current = state_clone.current_game_title();
            if current == title_for_task {
                // 応答消失後の再送で変更通知や監査記録を重複させない。
                return Json(serde_json::json!({ "ok": true, "game_title": current }))
                    .into_response();
            }
            if current != expected {
                return api_err_with_code(
                    StatusCode::CONFLICT,
                    "config_conflict",
                    "別画面でゲームタイトルが変更されています。現在のタイトルを確認してから再度保存してください",
                );
            }
        }
        if let Err(e) = save_setting_in_tx(&mut tx, "game_title", &title_for_task).await {
            return api_internal_err("ゲームタイトル保存エラー", e);
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("ゲームタイトル保存TXコミット失敗", e);
        }
        *state_clone.game_title.write() = title_for_task.clone();
        tracing::warn!(
            "管理者監査ログ: admin_id={} がゲームタイトルを変更 (game_title={:?})",
            admin_id_for_task,
            title_for_task
        );
        let ev = serde_json::json!({
            "type": "game_title_updated",
            "game_title": title_for_task,
        });
        state_clone.broadcast_event_frame(encode_event_json(&ev.to_string()));
        Json(serde_json::json!({
            "ok": true,
            "game_title": title_for_task,
        }))
        .into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct AdminUpdatePointUnitPayload {
    pub point_unit: String,
    pub expected_point_unit: Option<String>,
}

pub async fn admin_update_point_unit(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminUpdatePointUnitPayload>,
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
    let next_unit = match crate::state::normalize_and_validate_point_unit(&payload.point_unit) {
        Ok(u) => u,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    let state_clone = Arc::clone(&state);
    let unit_for_task = next_unit.clone();
    run_uncancellable_mutation(async move {
        let _action_guard = state_clone.action_mutex.lock().await;
        let mut tx = match crate::db::begin_immediate(&state_clone.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ポイント単位保存TX開始失敗", e),
        };
        if let Err(resp) =
            verify_admin_write_session_in_tx(&mut tx, &state_clone, &admin_session).await
        {
            return resp;
        }
        if let Some(expected) = payload.expected_point_unit {
            let current = state_clone.current_point_unit();
            if current == unit_for_task {
                return Json(serde_json::json!({ "ok": true, "point_unit": current }))
                    .into_response();
            }
            if current != expected {
                return api_err_with_code(
                    StatusCode::CONFLICT,
                    "config_conflict",
                    "別画面で勢力ポイント単位が変更されています。現在の設定を確認してから再度保存してください",
                );
            }
        }
        if let Err(e) = save_setting_in_tx(&mut tx, "point_unit", &unit_for_task).await {
            return api_internal_err("ポイント単位保存エラー", e);
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("ポイント単位保存TXコミット失敗", e);
        }
        *state_clone.point_unit.write() = unit_for_task.clone();
        tracing::warn!(
            "管理者監査ログ: admin_id={} が勢力ポイント単位を変更 (point_unit={:?})",
            admin_id,
            unit_for_task
        );
        let ev = serde_json::json!({
            "type": "point_unit_updated",
            "point_unit": unit_for_task,
        });
        state_clone.broadcast_event_frame(encode_event_json(&ev.to_string()));
        Json(serde_json::json!({
            "ok": true,
            "point_unit": unit_for_task,
        }))
        .into_response()
    })
    .await
}

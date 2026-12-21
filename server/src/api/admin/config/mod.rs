use super::*;

/// 管理者設定変更時の全プレイヤー向け通知タイトル（クライアントの重複排除キーと一致させる）
const ADMIN_AP_CONFIG_NOTIF_TITLE: &str = "AP設定変更";
const ADMIN_COST_CONFIG_NOTIF_TITLE: &str = "コスト設定変更";
const ADMIN_RULES_CONFIG_NOTIF_TITLE: &str = "ゲームルール変更";

mod diff_summary;
pub(in crate::api) use diff_summary::*;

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

    if cfg_changed || boost_changed {
        let mut ap_cfg_event = serde_json::json!({
            "type": "ap_config_updated",
            "ap_config": payload,
            "effective_max_ap": effective_max_ap,
            "endgame_boost": boost_active,
        });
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

pub async fn admin_update_cost_config(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AdminConfigUpdate<crate::board::CostConfig>>,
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
            if let Err(msg) = request.config.validate() {
                return api_err(StatusCode::BAD_REQUEST, msg);
            }
            request.config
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

#[derive(Deserialize, Clone, Debug)]
pub struct RulesPatchPayload {
    pub changes: serde_json::Map<String, serde_json::Value>,
    pub base: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum AdminRulesConfigRequest {
    Patch(RulesPatchPayload),
    Full(crate::board::GameRulesConfig),
}

/// 変更された設定項目だけを現行値へ重ね、同一項目が他画面で先に変更されていたら 409 で拒否する
#[allow(clippy::result_large_err)]
fn merge_config_patch_with_conflict_check<T: serde::Serialize + serde::de::DeserializeOwned>(
    current: &T,
    patch: &RulesPatchPayload,
    unknown_label: &str,
    invalid_label: &str,
) -> Result<T, Response> {
    let mut cur_val = serde_json::to_value(current)
        .map_err(|e| api_internal_err("現行設定シリアライズ失敗", e))?;
    let Some(cur_obj) = cur_val.as_object_mut() else {
        return Err(api_internal_err("現行設定オブジェクト変換失敗", "not an object"));
    };
    for (key, next_val) in &patch.changes {
        let Some(current_val) = cur_obj.get(key) else {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                format!("未知の{}です: {}", unknown_label, key),
            ));
        };
        let Some(base_val) = patch.base.get(key) else {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                format!("編集元の値が不足しています: {}", key),
            ));
        };
        // JSON.stringify は整数値の倍率から小数点を除く。f64 項目だけ数値として照合する。
        let matches_current = |v: &serde_json::Value| {
            current_val == v || (current_val.is_f64() && current_val.as_f64() == v.as_f64())
        };
        if !matches_current(base_val) && !matches_current(next_val) {
            return Err(api_err_with_code(
                StatusCode::CONFLICT,
                "config_conflict",
                "同じ設定項目が別画面で先に変更されています。最新の設定を確認してから再度保存してください",
            ));
        }
    }
    for (key, next_val) in &patch.changes {
        cur_obj.insert(key.clone(), next_val.clone());
    }
    serde_json::from_value(cur_val).map_err(|_| api_err(StatusCode::BAD_REQUEST, invalid_label))
}

#[allow(clippy::result_large_err)]
fn merge_rules_patch_with_conflict_check(
    cur_rules: &crate::board::GameRulesConfig,
    patch: &RulesPatchPayload,
) -> Result<crate::board::GameRulesConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_rules,
        patch,
        "ルール設定項目",
        "ルール設定の値が不正です",
    )?;
    if let Err(msg) = merged.validate() {
        return Err(api_err(StatusCode::BAD_REQUEST, msg));
    }
    Ok(merged)
}

#[allow(clippy::result_large_err)]
fn merge_ap_patch_with_conflict_check(
    cur_ap: &ApConfig,
    patch: &RulesPatchPayload,
) -> Result<ApConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_ap,
        patch,
        "AP設定項目",
        "AP設定の値が不正です",
    )?;
    if let Err(msg) = merged.validate() {
        return Err(api_err(StatusCode::BAD_REQUEST, msg));
    }
    Ok(merged)
}

#[allow(clippy::result_large_err)]
fn merge_cost_patch_with_conflict_check(
    cur_cost: &crate::board::CostConfig,
    patch: &RulesPatchPayload,
    allow_unchanged_legacy: bool,
) -> Result<crate::board::CostConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_cost,
        patch,
        "コスト設定項目",
        "コスト設定の値が不正です",
    )?;
    // 一括保存の空パッチは排他下の保存済み値と変更後の層数で互換判定へ進める
    if !(allow_unchanged_legacy && patch.changes.is_empty()) {
        if let Err(msg) = merged.validate() {
            return Err(api_err(StatusCode::BAD_REQUEST, msg));
        }
    }
    Ok(merged)
}

#[cfg(test)]
pub(in crate::api) async fn apply_rules_config_change_at(
    state: &Arc<AppState>,
    payload: crate::board::GameRulesConfig,
    now: chrono::DateTime<Utc>,
) -> Result<(), Response> {
    apply_confirmed_rules_change_with_clock(
        state,
        AdminRulesConfigRequest::Full(payload),
        move || now,
        Vec::new(),
        false,
        false,
        false,
        None,
        None,
    )
    .await.map(|_| ())
}

#[cfg(test)]
pub(crate) async fn apply_rules_config_change_with_clock(
    state: &Arc<AppState>,
    payload: crate::board::GameRulesConfig,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
) -> Result<(), Response> {
    apply_confirmed_rules_change_with_clock(
        state,
        AdminRulesConfigRequest::Full(payload),
        clock,
        Vec::new(),
        false,
        false,
        false,
        None,
        None,
    )
    .await.map(|_| ())
}

#[derive(Default)]
struct PreparedDevClamp {
    diffs: Vec<(u16, u16, u8)>,
    payloads: Vec<(usize, Vec<u8>)>,
    saved_cids: Vec<usize>,
    incomes: std::collections::HashMap<u16, u64>,
}

#[allow(clippy::result_large_err)]
async fn prepare_dev_clamp(state: &Arc<AppState>, max_dev: u8) -> Result<PreparedDevClamp, Response> {
    let board_lock = Arc::clone(&state.board);
    tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        let diffs = board.collect_clamp_development_diffs(max_dev);
        if diffs.is_empty() {
            return PreparedDevClamp::default();
        }
        let payloads = board.extract_development_chunks_bytes_with_diffs(&diffs);
        let saved_cids = payloads.iter().map(|(id, _)| *id).collect();
        let mut tmp_dev = board.cell_development.clone();
        for &(dx, dy, d) in &diffs {
            let idx = board.idx(dx as usize, dy as usize);
            tmp_dev[idx] = d;
        }
        let (_, incomes) =
            crate::tick::collect_faction_stats_and_income(&board.cells, &tmp_dev, board.width);
        PreparedDevClamp {
            diffs,
            payloads,
            saved_cids,
            incomes,
        }
    })
    .await
    .map_err(|e| api_internal_err("開発度クランプ差分生成失敗", e))
}

#[allow(clippy::result_large_err)]
async fn persist_dev_clamp_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    clamp: &PreparedDevClamp,
) -> Result<(), Response> {
    if clamp.diffs.is_empty() {
        return Ok(());
    }
    crate::db::save_development_chunks_in_tx(tx, season_id, &clamp.payloads)
        .await
        .map_err(|e| api_internal_err("開発度クランプチャンク保存失敗", e))?;
    let alive_fids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM factions WHERE season_id = ? AND is_extinct = 0")
            .bind(season_id)
            .fetch_all(&mut **tx)
            .await
            .map_err(|e| api_internal_err("開発度クランプ対象勢力取得失敗", e))?;
    for fid_i64 in alive_fids {
        let income = u16::try_from(fid_i64)
            .ok()
            .and_then(|id| clamp.incomes.get(&id).copied())
            .unwrap_or(0)
            .min(i64::MAX as u64) as i64;
        sqlx::query("UPDATE factions SET points_per_tick = ? WHERE id = ? AND season_id = ?")
            .bind(income)
            .bind(fid_i64)
            .bind(season_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| api_internal_err("開発度クランプ後の産出量更新失敗", e))?;
    }
    Ok(())
}

fn apply_and_broadcast_dev_clamp(
    state: &AppState,
    clamp: &PreparedDevClamp,
    resync_already_sent: bool,
) {
    if clamp.diffs.is_empty() {
        return;
    }
    let dev_ver = {
        let mut board = state.board.write();
        board.apply_development_diffs_in_place(&clamp.diffs, &clamp.saved_cids);
        state.bump_dev_version()
    };
    state.clear_dev_snapshot_cache();
    state.invalidate_factions_only_cache();
    super::entities::broadcast_dev_changes(state, &clamp.diffs, dev_ver, resync_already_sent);
    let ev = serde_json::json!({ "type": "faction_points_updated" });
    state.broadcast_event_frame(encode_event_json(&ev.to_string()));
}

async fn adjust_rule_cooldowns(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    cur_rules: &crate::board::GameRulesConfig,
    payload: &crate::board::GameRulesConfig,
) -> Result<(), Response> {
    // インターバル設定を短縮または 0 に変更した場合は、既存の残りインターバルにも即時反映する
    if payload.point_ap_grant_cooldown_ticks < cur_rules.point_ap_grant_cooldown_ticks {
        let limit = i64::from(payload.point_ap_grant_cooldown_ticks);
        sqlx::query(
            "UPDATE factions SET ap_grant_cooldown_ticks = ? WHERE season_id = ? AND ap_grant_cooldown_ticks > ?",
        )
        .bind(limit)
        .bind(season_id)
        .bind(limit)
        .execute(&mut **tx)
        .await
        .map_err(|e| api_internal_err("AP配布クールダウン上限調整失敗", e))?;
    }
    if payload.alliance_rejoin_cooldown_ticks != cur_rules.alliance_rejoin_cooldown_ticks {
        sqlx::query("UPDATE alliance_cooldowns SET remaining_ticks=min(remaining_ticks,?) WHERE season_id=?")
            .bind(payload.alliance_rejoin_cooldown_ticks).bind(season_id).execute(&mut **tx)
            .await.map_err(|e| api_internal_err("同盟再加盟待機更新失敗", e))?;
    }
    if payload.protectorate_rejoin_cooldown_ticks != cur_rules.protectorate_rejoin_cooldown_ticks {
        sqlx::query("UPDATE protectorate_cooldowns SET remaining_ticks=min(remaining_ticks,?) WHERE season_id=?")
            .bind(payload.protectorate_rejoin_cooldown_ticks).bind(season_id).execute(&mut **tx)
            .await.map_err(|e| api_internal_err("保護国再締結待機更新失敗", e))?;
    }
    if payload.faction_create_cooldown_ticks == 0 {
        sqlx::query("DELETE FROM faction_create_cooldowns WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| api_internal_err("勢力設立インターバル削除失敗", e))?;
    } else {
        let limit = payload.faction_create_cooldown_ticks as i64;
        sqlx::query(
            "UPDATE faction_create_cooldowns SET remaining_ticks = ? WHERE season_id = ? AND remaining_ticks > ?",
        )
        .bind(limit)
        .bind(season_id)
        .bind(limit)
        .execute(&mut **tx)
        .await
        .map_err(|e| api_internal_err("勢力設立インターバル上限調整失敗", e))?;
    }
    Ok(())
}

/// 単独保存・一括保存で共通に `max_ticks` と `max_ticks_auto`（暦追従/固定）を確定し、変更前の暦追従状態を返す
#[allow(clippy::too_many_arguments)]
fn resolve_max_ticks_and_auto(
    cur_rules: &crate::board::GameRulesConfig,
    next_rules: &mut crate::board::GameRulesConfig,
    current_cycle_id: i64,
    effective_cycle_id: i64,
    next_schedule: crate::season::SeasonSchedule,
    tick_schedule_changed: bool,
    explicit_max_ticks: bool,
    reset_max_ticks_auto: bool,
) -> bool {
    let was_calendar_max = cur_rules.is_max_ticks_auto_for_cycle(current_cycle_id);
    let next_calendar_max = next_schedule.max_ticks(effective_cycle_id);
    // Tick設定で明示した値は変更前の標準値と同じでも優先し、固定か暦追従かを値と別に永続化する。
    if reset_max_ticks_auto {
        // 「標準設定に戻す」操作は現在値が今期の標準値と同じでもサーバーで標準値を確定し、暦追従を永続化する。
        next_rules.max_ticks = next_calendar_max;
        next_rules.max_ticks_auto = Some(true);
    } else if !explicit_max_ticks
        && tick_schedule_changed
        && next_rules.max_ticks == cur_rules.max_ticks
        && was_calendar_max
    {
        next_rules.max_ticks = next_calendar_max;
        next_rules.max_ticks_auto = Some(true);
    } else if explicit_max_ticks {
        let keep_auto = next_rules.max_ticks == next_calendar_max
            && (was_calendar_max || next_rules.max_ticks != cur_rules.max_ticks);
        next_rules.max_ticks_auto = Some(keep_auto);
    } else if next_rules.max_ticks != cur_rules.max_ticks {
        next_rules.max_ticks_auto = Some(next_rules.max_ticks == next_calendar_max);
    } else {
        next_rules.max_ticks_auto =
            Some(was_calendar_max && next_rules.max_ticks == next_calendar_max);
    }
    was_calendar_max
}

/// 単独保存・一括保存で共通に自動凍結対象シーズンIDを判定する（上限・日程を変えない保存では補完猶予内の未処理最終Tickへ譲る）
#[allow(clippy::too_many_arguments)]
async fn resolve_auto_frozen_season_id(
    state: &AppState,
    now: chrono::DateTime<Utc>,
    season_id: i64,
    cur_rules: &crate::board::GameRulesConfig,
    next_rules: &crate::board::GameRulesConfig,
    current_ov: Option<SeasonPhase>,
    natural_phase: SeasonPhase,
    new_offset: u32,
    effective_cycle_id: i64,
    tick_schedule_changed: bool,
    tick_num: u32,
) -> Result<(i64, bool), Response> {
    let can_auto_freeze = match current_ov {
        None => natural_phase != SeasonPhase::Frozen,
        Some(SeasonPhase::Active) => true,
        Some(_) => false,
    };
    let was_auto_frozen = state.auto_frozen_season_id.load(Ordering::Acquire) == season_id;
    let tick_limit_or_schedule_changed =
        tick_schedule_changed || next_rules.max_ticks != cur_rules.max_ticks;
    // カスタム上限の最終Tickが補完猶予内で未処理の間に限り、上限・日程を変えないルール保存では先に凍結を確定しない。
    let defer_auto_freeze_to_pending_tick = can_auto_freeze
        && !was_auto_frozen
        && !tick_limit_or_schedule_changed
        && tick_num >= next_rules.max_ticks
        && state
            .has_pending_catchup_active_tick_at(
                now,
                *next_rules,
                current_ov,
                new_offset,
                effective_cycle_id,
            )
            .await
            .map_err(|e| api_internal_err("未処理Tick状態確認失敗", e))?;
    let new_auto_frozen_season_id =
        if can_auto_freeze && tick_num >= next_rules.max_ticks && !defer_auto_freeze_to_pending_tick
        {
            season_id
        } else {
            0
        };
    Ok((new_auto_frozen_season_id, was_auto_frozen))
}

fn publish_game_rules(state: &AppState, next: crate::board::GameRulesConfig) {
    let mut rules = state.game_rules.write();
    if rules.recolor_penalty_threshold > 0 && next.recolor_penalty_threshold == 0 {
        state.recolor_limiter.reset_penalties();
    }
    *rules = next;
}

#[allow(clippy::too_many_arguments)]
async fn apply_confirmed_rules_change_with_clock(
    state: &Arc<AppState>,
    request: AdminRulesConfigRequest,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
    confirmed_ids: Vec<i64>,
    explicit_max_ticks: bool,
    reset_max_ticks_auto: bool,
    preserve_timelapse_retention: bool,
    expected_timelapse_retention: Option<u32>,
    admin_session: Option<AdminSessionGuard>,
) -> Result<crate::board::GameRulesConfig, Response> {
    let state = Arc::clone(state);
    super::run_uncancellable_result(async move {
    let _action_guard = state.action_mutex.lock().await;
    let cur_rules = state.current_game_rules();
    let mut payload = match request {
        AdminRulesConfigRequest::Patch(patch) => {
            merge_rules_patch_with_conflict_check(&cur_rules, &patch)?
        }
        AdminRulesConfigRequest::Full(full) => {
            if let Err(msg) = full.validate() {
                return Err(api_err(StatusCode::BAD_REQUEST, msg));
            }
            full
        }
    };
    if preserve_timelapse_retention {
        // 日程以外のセクション保存では他タブで更新された保持上限を上書きしない
        payload.timelapse_retention = cur_rules.timelapse_retention;
    } else if let Some(expected) = expected_timelapse_retention {
        if cur_rules.timelapse_retention != expected {
            return Err(api_err(
                StatusCode::CONFLICT,
                "タイムラプスの保存上限が別の画面で変更されました。最新の状態を再読み込みしてください",
            ));
        }
    }
    let cur_cost = state.current_cost_config();
    if let Err(msg) = cur_cost.validate_for_max_layers(payload.max_layers) {
        // 旧基準（最大中核距離999マス）で保存済みの組み合わせでは、最大層数を引き上げない無関係なルール更新を妨げない
        let legacy_compatible = payload.max_layers <= cur_rules.max_layers
            && cur_cost.validate_legacy_for_max_layers(payload.max_layers).is_ok();
        if !legacy_compatible {
            return Err(api_err(StatusCode::BAD_REQUEST, msg));
        }
    }
    let ap_cfg = state.current_ap_config();
    let current_ov = *state.phase_override.read();
    let season_id = state.current_season_id();
    let next_schedule = crate::season::SeasonSchedule::from_rules(payload);
    let start_changed = cur_rules.season_origin_month != payload.season_origin_month
        || cur_rules.season_months != payload.season_months
        || cur_rules.season_start_day != payload.season_start_day
        || cur_rules.season_start_hour != payload.season_start_hour
        || cur_rules.season_start_minute != payload.season_start_minute;
    // 日程が同じでも、上限変更による凍結とルールは同時に公開する。
    let _lifecycle = state.season_lifecycle_lock.write().await;
    // ロック待ちで分をまたいでも補完禁止境界が古くならないよう、排他取得後に現在時刻を取得する
    let now = clock();
    let tick_schedule_changed =
        start_changed || cur_rules.tick_interval_minutes != payload.tick_interval_minutes;
    let new_cycle_id = if start_changed {
        Some(crate::season::compute_cycle_id(now, next_schedule))
    } else {
        None
    };
    let effective_cycle_id = new_cycle_id.unwrap_or_else(|| state.current_cycle_id());
    let was_calendar_max = resolve_max_ticks_and_auto(
        &cur_rules,
        &mut payload,
        state.current_cycle_id(),
        effective_cycle_id,
        next_schedule,
        tick_schedule_changed,
        explicit_max_ticks,
        reset_max_ticks_auto,
    );
    // 日程変更で旧期間の経過分を手動Tickとして持ち越さない。準備フェーズ中も0を基準とする。
    let new_offset = if (tick_schedule_changed && current_ov.is_none())
        || current_ov == Some(SeasonPhase::Preparation)
    {
        0
    } else {
        state.compute_synced_tick_offset_for_mode_change_for_cycle_at(now, payload, current_ov, effective_cycle_id)
    };
    let tick_num = state.actual_tick_number_with_for_cycle_at(now, payload, current_ov, new_offset, effective_cycle_id);
    let natural_phase =
        crate::season::compute_phase_jst_for_cycle(now, effective_cycle_id, next_schedule);
    let next_prep_auto_start_at = if current_ov == Some(SeasonPhase::Preparation)
        && (start_changed || state.prep_auto_start_at.load(Ordering::Acquire) <= 0)
    {
        Some(crate::season::next_season_start_utc(now, next_schedule).timestamp())
    } else {
        None
    };
    let (new_auto_frozen_season_id, was_auto_frozen) = resolve_auto_frozen_season_id(
        &state,
        now,
        season_id,
        &cur_rules,
        &payload,
        current_ov,
        natural_phase,
        new_offset,
        effective_cycle_id,
        tick_schedule_changed,
        tick_num,
    )
    .await?;

    let prev_is_auto_schedule = current_ov.is_none() && !was_auto_frozen;
    let prev_phase = state.phase_at(now);
    let next_phase = if new_auto_frozen_season_id == season_id {
        SeasonPhase::Frozen
    } else {
        current_ov.unwrap_or(natural_phase)
    };
    let next_is_auto_schedule = current_ov.is_none() && new_auto_frozen_season_id != season_id;

    let should_clamp_old_core = payload.old_core_ttl_ticks < cur_rules.old_core_ttl_ticks;
    let crate::api::PreparedBoardDiff {
        cells: old_core_diffs,
        payloads: old_core_chunk_payloads,
        chunk_ids: old_core_saved_cids,
    } = if should_clamp_old_core {
        let max_ttl = payload.old_core_ttl_ticks;
        crate::api::prepare_board_diff(&state, move |board| board.collect_clamp_old_core_ttl_diffs(max_ttl)).await?
    } else {
        Default::default()
    };
    let dev_clamp = if payload.max_development < cur_rules.max_development {
        prepare_dev_clamp(&state, payload.max_development).await?
    } else {
        PreparedDevClamp::default()
    };

    let rules_json = serde_json::to_string(&payload)
        .map_err(|e| api_internal_err("ゲームルールシリアライズ失敗", e))?;
    let mut tx = crate::db::begin_immediate(&state.pool)
        .await
        .map_err(|e| api_internal_err("ゲームルール保存TX開始失敗", e))?;
    if let Some(session) = admin_session.as_ref() {
        verify_admin_write_session_in_tx(&mut tx, &state, session).await?;
    }
    let mut expired = if cur_rules.timelapse_retention != payload.timelapse_retention {
        crate::db::apply_timelapse_retention(&mut tx, payload.timelapse_retention).await
            .map_err(|e| api_internal_err("タイムラプス保存数の変更失敗", e))?
    } else {
        Vec::new()
    };
    // RETURNING の順序は不定。確認時の一覧と同じ内部ID降順で照合する。
    expired.sort_unstable_by(|a, b| b.cmp(a));
    if expired != confirmed_ids {
        return Err(api_err(StatusCode::CONFLICT, "タイムラプスの削除対象が変わりました。保存数と削除対象を再確認してください"));
    }
    save_setting_in_tx(&mut tx, "game_rules", &rules_json)
        .await
        .map_err(|e| api_internal_err("ゲームルール保存失敗", e))?;
    save_setting_in_tx(&mut tx, "manual_tick_offset", &new_offset.to_string())
        .await
        .map_err(|e| api_internal_err("手動ティックオフセット保存失敗", e))?;
    save_setting_in_tx(
        &mut tx,
        "auto_frozen_season_id",
        &new_auto_frozen_season_id.to_string(),
    )
    .await
    .map_err(|e| api_internal_err("自動凍結フラグ保存失敗", e))?;
    if let Some(cid) = new_cycle_id {
        save_setting_in_tx(&mut tx, "last_active_cycle_id", &cid.to_string())
            .await
            .map_err(|e| api_internal_err("シーズンサイクルID保存失敗", e))?;
    }
    if let Some(ts) = next_prep_auto_start_at {
        save_setting_in_tx(&mut tx, "prep_auto_start_at", &ts.to_string())
            .await
            .map_err(|e| api_internal_err("準備自動開幕時刻保存失敗", e))?;
    }
    // 非自動の凍結（上限Tick自動凍結等）から開催を経ずに自然凍結へ移る際も、
    // 再起動で未実行の終了枠が補完されないよう補完禁止境界を同じTXで永続化する。
    let entering_natural_frozen_without_active =
        !prev_is_auto_schedule && next_is_auto_schedule && next_phase == SeasonPhase::Frozen;
    let next_catchup_min = (tick_schedule_changed
        || (prev_phase != SeasonPhase::Active && next_phase == SeasonPhase::Active)
        || entering_natural_frozen_without_active)
        .then(|| state.next_tick_catchup_min_minute(now));
    if let Some(min_mk) = next_catchup_min {
        save_setting_in_tx(&mut tx, "tick_catchup_min_minute", &min_mk.to_string())
            .await
            .map_err(|e| api_internal_err("Tick補完禁止境界保存失敗", e))?;
    }
    if tick_schedule_changed {
        // 同一シーズン進行中の同一分二重発火を防ぐため、last_tick_minute は意図的に保持し last_tick_hour のみリセットする
        sqlx::query("DELETE FROM game_settings WHERE key = 'last_tick_hour'")
            .execute(&mut *tx)
            .await
            .map_err(|e| api_internal_err("last_tick_hour リセット失敗", e))?;
    }
    adjust_rule_cooldowns(&mut tx, season_id, &cur_rules, &payload).await?;
    let cur_normalized = crate::board::GameRulesConfig {
        max_ticks_auto: Some(was_calendar_max),
        ..cur_rules
    };
    let rules_changed = payload != cur_normalized;
    let phase_changed = prev_phase != next_phase;
    let rules_diff_summary = format_rules_config_diff_summary(&cur_rules, &payload);
    if let Some(summary) = rules_diff_summary.as_deref() {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "管理者", 0, "system", summary),
        )
        .await
        .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
        crate::db::insert_user_notifications_for_all_users_in_tx(
            &mut tx,
            season_id,
            "info",
            ADMIN_RULES_CONFIG_NOTIF_TITLE,
            summary,
        )
        .await
        .map_err(|e| api_internal_err("ゲームルール変更通知の永続化失敗", e))?;
    }
    if phase_changed {
        if next_phase == SeasonPhase::Frozen && new_auto_frozen_season_id == season_id {
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "システム", 0, "system", "最大 Tick に到達し、凍結（結果発表）フェーズへ移行した"),
            )
            .await
            .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
        } else {
            let phase_label = match next_phase {
                SeasonPhase::Preparation => "準備",
                SeasonPhase::Active => "開催",
                SeasonPhase::Frozen => "凍結（結果発表）",
            };
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "管理者", 0, "system", &format!("ルール変更により{}フェーズへ移行した", phase_label)),
            )
            .await
            .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
        }
        // 未記録の自然遷移を上書きしないよう、移行ログと同じ条件で同期済みにする。
        save_setting_in_tx(
            &mut tx,
            "last_synced_phase",
            &format_synced_phase_setting(season_id, next_phase),
        )
        .await
        .map_err(|e| api_internal_err("同期済みフェーズ保存失敗", e))?;
    }
    let prev_boost_active = state.endgame_boost_active.load(Ordering::Acquire);
    let next_boost_active = next_phase == SeasonPhase::Active
        && state.endgame_boost_for_tick(
            ap_cfg, payload, current_ov, effective_cycle_id, new_offset, tick_num,
        );
    let effective_max_ap = ap_cfg.effective_bounds(next_boost_active).0;
    let boost_changed = next_boost_active != prev_boost_active;
    if !prev_boost_active && next_boost_active {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "システム", 0, "system", &ap_cfg.endgame_boost_log_summary()),
        )
        .await
        .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
    }
    if boost_changed {
        save_setting_in_tx(
            &mut tx,
            "endgame_boost_active",
            if next_boost_active { "1" } else { "0" },
        )
        .await
        .map_err(|e| api_internal_err("終盤ブースト状態保存失敗", e))?;
    }
    if !old_core_chunk_payloads.is_empty() {
        crate::db::save_chunks_in_tx(&mut tx, season_id, &old_core_chunk_payloads)
            .await
            .map_err(|e| api_internal_err("旧中核履歴クランプチャンク保存失敗", e))?;
    }
    persist_dev_clamp_in_tx(&mut tx, season_id, &dev_clamp).await?;
    let should_clear_encirclement = payload.encirclement_capture_ticks == 0;
    if should_clear_encirclement {
        sqlx::query("DELETE FROM cell_encirclement WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| api_internal_err("包囲経過状態クリア失敗", e))?;
    }
    tx.commit()
        .await
        .map_err(|e| api_internal_err("ゲームルール保存コミット失敗", e))?;

    // DB コミット成功後にのみインメモリ状態を連続して反映する
    publish_game_rules(&state, payload);
    state.invalidate_timelapse_frames(None);
    let encirclement_mode_changed =
        (cur_rules.encirclement_capture_ticks == 0) != (payload.encirclement_capture_ticks == 0);
    if should_clear_encirclement {
        let mut board = state.board.write();
        board.cell_encirclement.clear();
        board.clear_encirclement_cleared_cells();
        drop(board);
        state.invalidate_encirclement_cache();
    } else if encirclement_mode_changed {
        state.invalidate_encirclement_cache();
    }
    *state.manual_tick_offset.write() = new_offset;
    state
        .auto_frozen_season_id
        .store(new_auto_frozen_season_id, Ordering::Release);
    state
        .endgame_boost_active
        .store(next_boost_active, Ordering::Release);
    if let Some(cid) = new_cycle_id {
        state.season_cycle_id.store(cid, Ordering::Release);
    }
    if let Some(ts) = next_prep_auto_start_at {
        state.prep_auto_start_at.store(ts, Ordering::Release);
    }
    if tick_schedule_changed {
        state.tick_schedule_reset_gen.fetch_add(1, Ordering::AcqRel);
    }
    if let Some(min_mk) = next_catchup_min {
        *state.tick_catchup_min_minute.write() = Some(min_mk);
    }
    if prev_phase != next_phase || prev_is_auto_schedule != next_is_auto_schedule {
        state.record_committed_phase(season_id, next_phase, next_is_auto_schedule);
    }
    let old_core_start_ver = if !old_core_diffs.is_empty() {
        apply_cleared_faction_board_with_painters_in_memory(
            &state,
            &old_core_diffs,
            &old_core_saved_cids,
            &[],
            &[],
        )
    } else {
        None
    };

    if rules_changed {
        let mut event = serde_json::json!({
            "type": "rules_config_updated",
            "season_number": effective_cycle_id,
            "season_start_unix": state.refill_anchor_utc(next_schedule).timestamp(),
            "season_end_unix": state.season_end_unix_at(now),
            "next_season_start_unix": state.next_season_start_unix_at(now),
            "game_rules": payload,
            "effective_max_ap": effective_max_ap,
            "endgame_boost": next_boost_active,
        });
        if let Some(summary) = rules_diff_summary {
            event["summary"] = serde_json::Value::String(summary);
        }
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
    } else if boost_changed {
        let boost_event = serde_json::json!({
            "type": "endgame_boost_updated",
            "effective_max_ap": effective_max_ap,
            "endgame_boost": next_boost_active,
        });
        state.broadcast_event_frame(encode_event_json(&boost_event.to_string()));
    }
    if phase_changed {
        state.broadcast_phase_sync(
            state.phase_at(now),
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
    } else if rules_changed || boost_changed {
        state.broadcast_tick_sync(
            state.phase_at(now),
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
    }
    if !old_core_diffs.is_empty() {
        broadcast_cleared_faction_board(&state, &old_core_diffs, old_core_start_ver);
    }
    apply_and_broadcast_dev_clamp(
        &state,
        &dev_clamp,
        old_core_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD,
    );
    Ok(payload)
    })
    .await
}

pub async fn admin_update_rules_config_route(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AdminRulesConfigRequest>,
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
    if let AdminRulesConfigRequest::Full(ref full) = request {
        if let Err(msg) = full.validate() {
            return api_err(StatusCode::BAD_REQUEST, msg);
        }
    }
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
    let payload = match apply_confirmed_rules_change_with_clock(
        &state,
        request,
        Utc::now,
        confirmed_ids,
        explicit_max_ticks,
        reset_max_ticks_auto,
        preserve_timelapse_retention,
        expected_timelapse_retention,
        Some(admin_session),
    ).await {
        Ok(saved) => saved,
        Err(resp) => return resp,
    };
    tracing::warn!(
        "管理者監査ログ: admin_id={} がゲームルール設定変更を実行 (tick_interval={}分, max_ticks={})",
        admin_id,
        payload.tick_interval_minutes,
        payload.max_ticks
    );

    Json(serde_json::json!({
        "ok": true,
        "game_rules": payload,
    }))
    .into_response()
}

#[cfg(test)]
pub async fn admin_update_rules_config(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<crate::board::GameRulesConfig>,
) -> Response {
    admin_update_rules_config_route(
        addr,
        state,
        headers,
        Json(AdminRulesConfigRequest::Full(payload)),
    )
    .await
}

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
}

fn parse_confirmed_timelapse_ids(headers: &HeaderMap) -> Result<Vec<i64>, Response> {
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

/// AP・コスト・ルールの3設定を事前検証したうえで単一トランザクションで原子的に確定する
pub async fn admin_update_all_config(
    addr: ConnectInfo<SocketAddr>,
    state: State<Arc<AppState>>,
    headers: HeaderMap,
    payload: Json<AdminUpdateAllConfigPayload>,
) -> Response {
    admin_update_all_config_with_clock(addr, state, headers, payload, Utc::now).await
}

pub(crate) async fn admin_update_all_config_with_clock(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminUpdateAllConfigPayload>,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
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
            None => payload.cost_config,
        };
        let mut merged_rules = match payload.game_rules_patch.as_ref() {
            Some(patch) => match merge_rules_patch_with_conflict_check(&cur_rules, patch) {
                Ok(r) => r,
                Err(resp) => return resp,
            },
            None => payload.game_rules,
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
                ("システム", "最大 Tick に到達し、凍結（結果発表）フェーズへ移行した".to_string())
            } else {
                let phase_label = match next_phase {
                    SeasonPhase::Preparation => "準備",
                    SeasonPhase::Active => "開催",
                    SeasonPhase::Frozen => "凍結（結果発表）",
                };
                ("管理者", format!("ルール変更により{}フェーズへ移行した", phase_label))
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
        let should_clear_encirclement = next_rules.encirclement_capture_ticks == 0;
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
        *state_clone.ap_config.write() = next_ap;
        *state_clone.cost_config.write() = next_cost;
        publish_game_rules(&state_clone, next_rules);
        state_clone.invalidate_timelapse_frames(None);
        let all_encirclement_cache_stale =
            prev_cost.encirclement_attack_discount_pct != next_cost.encirclement_attack_discount_pct
                || (cur_rules.encirclement_capture_ticks == 0)
                    != (next_rules.encirclement_capture_ticks == 0);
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
        apply_and_broadcast_dev_clamp(
            &state_clone,
            &dev_clamp,
            old_core_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD,
        );

        Json(serde_json::json!({
            "ok": true,
            "ap_config": next_ap,
            "effective_max_ap": effective_max_ap,
            "endgame_boost_active": next_boost_active,
            "cost_config": next_cost,
            "game_rules": next_rules,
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

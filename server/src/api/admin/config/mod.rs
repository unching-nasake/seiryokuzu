use super::*;

/// 管理者設定変更時の全プレイヤー向け通知タイトル（クライアントの重複排除キーと一致させる）
pub(super) const ADMIN_AP_CONFIG_NOTIF_TITLE: &str = "AP設定変更";
pub(super) const ADMIN_COST_CONFIG_NOTIF_TITLE: &str = "コスト設定変更";
pub(super) const ADMIN_RULES_CONFIG_NOTIF_TITLE: &str = "ゲームルール変更";

mod all;
mod ap_cost;
mod diff_summary;
mod patch;

use all::parse_confirmed_timelapse_ids;
pub use all::admin_update_all_config_http_route;
#[cfg(test)]
pub use all::{admin_update_all_config, AdminUpdateAllConfigPayload};
#[cfg(test)]
pub(crate) use all::admin_update_all_config_with_clock;
pub use ap_cost::{
    admin_update_ap_config, admin_update_cost_config_http_route, admin_update_game_title,
    admin_update_point_unit,
};
#[cfg(test)]
pub use ap_cost::{
    admin_update_cost_config, AdminConfigUpdate, AdminUpdateGameTitlePayload,
    AdminUpdatePointUnitPayload,
};
pub(in crate::api) use diff_summary::*;
pub use patch::{AdminRulesConfigRequest, RulesPatchPayload};
use patch::{
    merge_rules_patch_with_conflict_check, parse_admin_rules_request_value,
    PreserveDistributionFields,
};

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
pub(super) struct PreparedDevClamp {
    diffs: Vec<(u16, u16, u8)>,
    payloads: Vec<(usize, Vec<u8>)>,
    saved_cids: Vec<usize>,
}

#[allow(clippy::result_large_err)]
pub(super) async fn prepare_dev_clamp(state: &Arc<AppState>, max_dev: u8) -> Result<PreparedDevClamp, Response> {
    let board_lock = Arc::clone(&state.board);
    tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        let diffs = board.collect_clamp_development_diffs(max_dev);
        if diffs.is_empty() {
            return PreparedDevClamp::default();
        }
        let payloads = board.extract_development_chunks_bytes_with_diffs(&diffs);
        let saved_cids = payloads.iter().map(|(id, _)| *id).collect();
        PreparedDevClamp {
            diffs,
            payloads,
            saved_cids,
        }
    })
    .await
    .map_err(|e| api_internal_err("開発度クランプ差分生成失敗", e))
}

#[allow(clippy::result_large_err)]
pub(super) async fn persist_dev_clamp_in_tx(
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
    Ok(())
}

pub(super) fn apply_dev_clamp_in_memory(
    state: &AppState,
    clamp: &PreparedDevClamp,
) -> Option<u64> {
    if clamp.diffs.is_empty() {
        return None;
    }
    let dev_ver = {
        let mut board = state.board.write();
        board.apply_development_diffs_in_place(&clamp.diffs, &clamp.saved_cids);
        state.bump_dev_version()
    };
    state.clear_dev_snapshot_cache();
    state.invalidate_factions_only_cache();
    Some(dev_ver)
}

pub(super) fn broadcast_dev_clamp(
    state: &AppState,
    clamp: &PreparedDevClamp,
    dev_ver: Option<u64>,
    board_change_count: usize,
) {
    let Some(dev_ver) = dev_ver else {
        return;
    };
    let threshold = crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD;
    if board_change_count == 0 && clamp.diffs.len() > threshold {
        use std::sync::atomic::Ordering::Acquire;
        // 旧クライアントには従来の全同期。盤面の版・世代が一致する場合だけ開発度に限定できる。
        let event = serde_json::json!({
            "type": "resync_required",
            "scope": "development",
            "dev_version": dev_ver,
            "board_version": state.snapshot_version.load(Acquire).to_string(),
            "board_generation": format!("{}:{}", state.current_season_id(), state.map_generation.load(Acquire)),
            "persistent_generation": state.persistent_board_generation.load(Acquire).to_string(),
        });
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
    } else {
        super::entities::broadcast_dev_changes(state, &clamp.diffs, dev_ver, board_change_count > threshold);
    }
    let ev = serde_json::json!({ "type": "faction_points_updated" });
    state.broadcast_event_frame(encode_event_json(&ev.to_string()));
}

pub(super) async fn adjust_rule_cooldowns(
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
pub(super) fn resolve_max_ticks_and_auto(
    cur_rules: &crate::board::GameRulesConfig,
    next_rules: &mut crate::board::GameRulesConfig,
    current_cycle_id: i64,
    effective_cycle_id: i64,
    next_schedule: crate::season::SeasonSchedule,
    tick_schedule_changed: bool,
    explicit_max_ticks: bool,
    reset_max_ticks_auto: bool,
    fixed: bool,
) -> bool {
    let was_calendar_max = cur_rules.is_max_ticks_auto_for_cycle(current_cycle_id);
    let next_calendar_max = next_schedule.max_ticks(effective_cycle_id);
    // Tick設定で明示した値は変更前の標準値と同じでも優先し、固定か暦追従かを値と別に永続化する。
    if fixed {
        next_rules.max_ticks_auto = Some(false);
    } else if reset_max_ticks_auto {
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
pub(super) async fn resolve_auto_frozen_season_id(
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

pub(super) fn publish_game_rules(state: &AppState, next: crate::board::GameRulesConfig) {
    let mut rules = state.game_rules.write();
    if rules.recolor_penalty_threshold > 0 && next.recolor_penalty_threshold == 0 {
        state.recolor_limiter.reset_penalties();
    }
    *rules = next;
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) async fn apply_confirmed_rules_change_with_clock(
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
    apply_confirmed_rules_change_with_clock_and_preserve(
        state,
        request,
        clock,
        confirmed_ids,
        explicit_max_ticks,
        reset_max_ticks_auto,
        preserve_timelapse_retention,
        expected_timelapse_retention,
        admin_session,
        PreserveDistributionFields::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn apply_confirmed_rules_change_with_clock_and_preserve(
    state: &Arc<AppState>,
    request: AdminRulesConfigRequest,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
    confirmed_ids: Vec<i64>,
    explicit_max_ticks: bool,
    reset_max_ticks_auto: bool,
    preserve_timelapse_retention: bool,
    expected_timelapse_retention: Option<u32>,
    admin_session: Option<AdminSessionGuard>,
    preserve_dist: PreserveDistributionFields,
) -> Result<crate::board::GameRulesConfig, Response> {
    let state = Arc::clone(state);
    super::run_uncancellable_result(async move {
    let _action_guard = state.action_mutex.lock().await;
    let cur_rules = state.current_game_rules();
    let fixed = matches!(&request, AdminRulesConfigRequest::Patch(p) if p.changes.contains_key("max_ticks_auto"));
    let mut payload = match request {
        AdminRulesConfigRequest::Patch(patch) => {
            merge_rules_patch_with_conflict_check(&cur_rules, &patch, reset_max_ticks_auto, state.current_cycle_id())?
        }
        AdminRulesConfigRequest::Full(mut full) => {
            preserve_dist.apply(&mut full, &cur_rules);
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
        fixed,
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
                PlayerLogInput::new(season_id, 0, "システム", 0, "system", "最大T到達により凍結フェーズへ移行"),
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
                PlayerLogInput::new(season_id, 0, "管理者", 0, "system", &format!("フェーズ移行 → {}（ルール変更）", phase_label)),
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
    let should_clear_encirclement =
        payload.encirclement_capture_ticks == 0 && payload.supply_cut_abandon_ticks == 0;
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
    if rules_changed {
        state.invalidate_factions_only_cache();
    }
    let encirclement_mode_changed =
        (cur_rules.encirclement_capture_ticks == 0) != (payload.encirclement_capture_ticks == 0)
            || cur_rules.supply_cut_abandon_ticks != payload.supply_cut_abandon_ticks;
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
    // resync_required / rules_config_updated の配信前にメモリ盤面とキャッシュを更新し、古い開発度の再読込を防ぐ
    let dev_clamp_ver = apply_dev_clamp_in_memory(&state, &dev_clamp);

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
    broadcast_dev_clamp(
        &state,
        &dev_clamp,
        dev_clamp_ver,
        old_core_diffs.len(),
    );
    Ok(payload)
    })
    .await
}

/// HTTP ルート用: 旧形式のルール全量保存で省略された AP 配布設定項目を現値保持する
pub async fn admin_update_rules_config_http_route(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(raw): Json<serde_json::Value>,
) -> Response {
    let (request, preserve_dist) = match parse_admin_rules_request_value(raw) {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };
    admin_update_rules_config_route_inner(addr, state, headers, request, preserve_dist).await
}

#[cfg(test)]
pub async fn admin_update_rules_config_route(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<AdminRulesConfigRequest>,
) -> Response {
    admin_update_rules_config_route_inner(
        addr,
        state,
        headers,
        request,
        PreserveDistributionFields::default(),
    )
    .await
}

async fn admin_update_rules_config_route_inner(
    addr: SocketAddr,
    state: Arc<AppState>,
    headers: HeaderMap,
    request: AdminRulesConfigRequest,
    preserve_dist: PreserveDistributionFields,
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
    let payload = match apply_confirmed_rules_change_with_clock_and_preserve(
        &state,
        request,
        Utc::now,
        confirmed_ids,
        explicit_max_ticks,
        reset_max_ticks_auto,
        preserve_timelapse_retention,
        expected_timelapse_retention,
        Some(admin_session),
        preserve_dist,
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

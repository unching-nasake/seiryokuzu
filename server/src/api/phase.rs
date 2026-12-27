use super::*;

// ============================================================
// 開発・管理者共通フェーズ上書き補助関数
// ============================================================

#[derive(Deserialize)]
pub struct DevPhasePayload {
    pub phase: String, // "preparation" | "active" | "frozen" | "auto"
    pub entity_generation: Option<String>,
}

/// トランザクション内で phase_override を保存（None で削除＝自動判定）する
pub(super) async fn save_phase_override_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    phase: Option<SeasonPhase>,
) -> Result<(), String> {
    if let Some(p) = phase {
        let val = match p {
            SeasonPhase::Preparation => "preparation",
            SeasonPhase::Active => "active",
            SeasonPhase::Frozen => "frozen",
        };
        save_setting_in_tx(tx, "phase_override", val)
            .await
            .map_err(|e| format!("フェーズ設定の保存に失敗しました: {}", e))?;
    } else {
        sqlx::query("DELETE FROM game_settings WHERE key = 'phase_override'")
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("フェーズ設定の削除に失敗しました: {}", e))?;
    }
    Ok(())
}

/// フェーズ変更時に phase_override・manual_tick_offset・auto_frozen_season_id を単一TXで原子保存し、コミット後にメモリ反映と tick_sync ブロードキャストを一括実行する
/// 補完禁止境界を含む時刻計算は action_mutex 取得後の clock() で行う。
#[cfg(test)]
#[allow(clippy::result_large_err)]
pub(crate) async fn apply_phase_override_change_with_clock(
    state: &Arc<AppState>,
    next_ov: Option<SeasonPhase>,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
) -> Result<SeasonPhase, Response> {
    apply_phase_override_change_with_clock_and_session(state, next_ov, clock, None, None)
        .await.map(|(phase, _)| phase)
}

#[allow(clippy::result_large_err)]
pub(crate) async fn apply_phase_override_change_with_clock_and_session(
    state: &Arc<AppState>,
    next_ov: Option<SeasonPhase>,
    clock: impl Fn() -> chrono::DateTime<Utc> + Send + 'static,
    admin_session: Option<crate::api::admin::AdminSessionGuard>,
    expected_generation: Option<String>,
) -> Result<(SeasonPhase, Option<i64>), Response> {
    let state = Arc::clone(state);
    super::run_uncancellable_result(async move {
    #[cfg(test)]
    state.record_admin_lock_wait();
    let _action_guard = state.action_mutex.lock().await;
    let _lifecycle = state.season_lifecycle_lock.write().await;
    let now = clock();
    let rules = state.current_game_rules();
    let ap_cfg = state.current_ap_config();
    let season_id = state.current_season_id();
    let prev_phase = state.phase_at(now);
    let prev_ov = *state.phase_override.read();
    let schedule = crate::season::SeasonSchedule::from_rules(rules);
    let natural_phase = crate::season::compute_phase_jst_for_cycle(
        now,
        state.current_cycle_id(),
        schedule,
    );
    let switching_active_mode = prev_ov != next_ov
        && prev_phase == SeasonPhase::Active
        && next_ov.unwrap_or(natural_phase) == SeasonPhase::Active;
    // 自動は暦に現在枠を含め、開催固定は実行時に加算する。未処理なら枠の直前で進行を引き継ぐ。
    let pending_slot = if switching_active_mode {
        let offset = *state.manual_tick_offset.read();
        let cycle = state.current_cycle_id();
        state.pending_catchup_active_slot_at(now, rules, prev_ov, offset, cycle, None)
            .await
            .map_err(|e| api_internal_err("未処理Tick状態確認失敗", e))?
            .filter(|&slot| !crate::season::is_cycle_start_minute(slot, cycle, schedule))
    } else {
        None
    };
    let sync_at = pending_slot.map_or(now, |slot| slot - chrono::Duration::seconds(1));
    let new_offset = state.compute_synced_tick_offset_for_mode_change_at(sync_at, rules, next_ov);
    let next_tick = state.actual_tick_number_with_at(now, rules, next_ov, new_offset);
    let next_prep_auto_start_at = if next_ov == Some(SeasonPhase::Preparation) {
        Some(crate::season::next_season_start_utc(now, schedule).timestamp())
    } else {
        None
    };
    // 手動・自動を問わず、現在ティックが max_ticks 以上（かつ自然凍結以外または手動Active）なら自動凍結を維持・適用する
    // 自動日程の再指定や開催固定からの復帰時に、未処理の最終枠があれば定期Tickへ委ねる。
    let can_auto_freeze = match next_ov {
        None => natural_phase != SeasonPhase::Frozen,
        Some(SeasonPhase::Active) => true,
        Some(_) => false,
    };
    let was_auto_frozen = state.auto_frozen_season_id.load(Ordering::Acquire) == season_id;
    let prev_is_auto_schedule = prev_ov.is_none() && !was_auto_frozen;
    let defer_auto_freeze_to_pending_tick = can_auto_freeze
        && (prev_is_auto_schedule || (pending_slot.is_some() && next_tick == rules.max_ticks))
        && next_ov.is_none()
        && next_tick >= rules.max_ticks
        && state
            .has_pending_catchup_active_tick_at(
                now,
                rules,
                next_ov,
                new_offset,
                state.current_cycle_id(),
            )
            .await
            .map_err(|e| api_internal_err("未処理Tick状態確認失敗", e))?;
    let new_auto_frozen_season_id = if can_auto_freeze
        && (was_auto_frozen
            || (!defer_auto_freeze_to_pending_tick && next_tick >= rules.max_ticks))
    {
        season_id
    } else {
        0
    };

    let next_phase = if new_auto_frozen_season_id == season_id {
        SeasonPhase::Frozen
    } else {
        next_ov.unwrap_or(natural_phase)
    };
    let next_is_auto_schedule = next_ov.is_none() && new_auto_frozen_season_id != season_id;
    let prev_boost_active = state.endgame_boost_active.load(Ordering::Acquire);
    let next_boost_active = next_phase == SeasonPhase::Active
        && state.endgame_boost_for_tick(
            ap_cfg, rules, next_ov, state.current_cycle_id(), new_offset, next_tick,
        );
    let effective_max_ap = ap_cfg.effective_bounds(next_boost_active).0;

    // 非ActiveからActiveへの復帰、または手動上書き/自動凍結解除でActiveを経由せず自然凍結へ戻る場合は、
    // 過去スロットや未実行の終了枠が補完されないよう補完禁止境界を永続化する。
    // 単なる自動モードの再指定 (prev_is_auto_schedule == true) では正当な終了枠を除外しない。
    let entering_natural_frozen_without_active =
        !prev_is_auto_schedule && next_is_auto_schedule && next_phase == SeasonPhase::Frozen;
    // 開幕枠など、切替前に対象外だった枠を開催固定で遡及実行しない。
    let next_catchup_min = ((next_phase == SeasonPhase::Active
        && (prev_phase != SeasonPhase::Active || (switching_active_mode && pending_slot.is_none())))
        || entering_natural_frozen_without_active)
        .then(|| state.next_tick_catchup_min_minute(now));

    let mut tx = crate::db::begin_immediate(&state.pool)
        .await
        .map_err(|e| api_internal_err("フェーズ設定TX開始失敗", e))?;
    if let Some(ref session) = admin_session {
        crate::api::admin::verify_admin_write_session_in_tx(&mut tx, &state, session).await?;
        if expected_generation.is_none() {
            return Err(crate::api::admin::board_changed_response());
        }
    }
    if let Some(expected) = expected_generation {
        let current = state.current_entity_generation_in_executor(&mut *tx).await
            .map_err(|e| api_internal_err("盤面世代取得失敗", e))?;
        if expected != current {
            return Err(crate::api::admin::board_changed_response());
        }
    }
    save_phase_override_in_tx(&mut tx, next_ov)
        .await
        .map_err(|e| api_internal_err("フェーズ設定保存失敗", e))?;
    if let Some(ts) = next_prep_auto_start_at {
        save_setting_in_tx(&mut tx, "prep_auto_start_at", &ts.to_string())
            .await
            .map_err(|e| api_internal_err("準備自動開幕時刻保存失敗", e))?;
    } else {
        sqlx::query("DELETE FROM game_settings WHERE key = 'prep_auto_start_at'")
            .execute(&mut *tx)
            .await
            .map_err(|e| api_internal_err("準備自動開幕時刻削除失敗", e))?;
    }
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
    if prev_phase != next_phase {
        let phase_label = match next_phase {
            SeasonPhase::Preparation => "準備",
            SeasonPhase::Active => "開催",
            SeasonPhase::Frozen => "凍結（結果発表）",
        };
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "管理者", 0, "system", &format!("フェーズ変更 → {}", phase_label)),
        )
        .await
        .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
        // 同じフェーズの再指定では、監視側がまだ記録していない自然遷移を消費しない。
        save_setting_in_tx(
            &mut tx,
            "last_synced_phase",
            &format_synced_phase_setting(season_id, next_phase),
        )
        .await
        .map_err(|e| api_internal_err("同期済みフェーズ保存失敗", e))?;
    }
    if !prev_boost_active && next_boost_active {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "システム", 0, "system", &ap_cfg.endgame_boost_log_summary()),
        )
        .await
        .map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
    }
    if next_boost_active != prev_boost_active {
        save_setting_in_tx(
            &mut tx,
            "endgame_boost_active",
            if next_boost_active { "1" } else { "0" },
        )
        .await
        .map_err(|e| api_internal_err("終盤ブースト状態保存失敗", e))?;
    }
    if let Some(min_mk) = next_catchup_min {
        save_setting_in_tx(&mut tx, "tick_catchup_min_minute", &min_mk.to_string())
            .await
            .map_err(|e| api_internal_err("Tick補完禁止境界保存失敗", e))?;
    }
    let pending = *state.pending_alliance_sync.read();
    let restore = next_phase == SeasonPhase::Active &&
        pending == Some((season_id, state.map_generation.load(Ordering::Acquire)));
    let recovered = if restore {
        Some(super::reconcile_alliance_wars(&state, &mut tx, season_id).await
            .map_err(|e| api_internal_err("同盟戦の再開失敗", e))?)
    } else { None };
    tx.commit()
        .await
        .map_err(|e| api_internal_err("フェーズ設定コミット失敗", e))?;
    if next_phase == SeasonPhase::Active {
        *state.pending_alliance_sync.write() = None;
    }
    if let Some((plan, broken)) = recovered {
        super::publish_alliance_supply(&state, plan);
        state.invalidate_factions_cache();
        state.broadcast_event_frame(crate::protocol::encode_event_json(&serde_json::json!({
            "type":"alliance_changed", "protection_broken_faction_ids":broken
        }).to_string()));
    }

    // DB コミット成功後にインメモリ状態反映と tick_sync ブロードキャストをロック保持のまま一括完了させる
    *state.phase_override.write() = next_ov;
    if let Some(min_mk) = next_catchup_min {
        *state.tick_catchup_min_minute.write() = Some(min_mk);
    }
    state
        .prep_auto_start_at
        .store(next_prep_auto_start_at.unwrap_or(0), Ordering::Release);
    *state.manual_tick_offset.write() = new_offset;
    state
        .auto_frozen_season_id
        .store(new_auto_frozen_season_id, Ordering::Release);
    state
        .endgame_boost_active
        .store(next_boost_active, Ordering::Release);
    if prev_phase != next_phase || prev_is_auto_schedule != next_is_auto_schedule {
        state.record_committed_phase(season_id, next_phase, next_is_auto_schedule);
    }
    let phase = state.phase_at(now);
    if prev_phase != next_phase {
        state.broadcast_phase_sync(
            phase,
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
    } else {
        state.broadcast_tick_sync(
            phase,
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
    }
    if next_boost_active != prev_boost_active {
        let boost_event = serde_json::json!({
            "type": "endgame_boost_updated",
            "effective_max_ap": effective_max_ap,
            "endgame_boost": next_boost_active,
        });
        state.broadcast_event_frame(encode_event_json(&boost_event.to_string()));
    }
    // 応答側で再読すると別の変更が混ざるため、今回確定した開幕予約を返す。
    Ok((phase, next_prep_auto_start_at))
    })
    .await
}

#[cfg(test)]
#[allow(clippy::result_large_err)]
pub(crate) async fn apply_phase_override_change_at(
    state: &Arc<AppState>,
    next_ov: Option<SeasonPhase>,
    now: chrono::DateTime<Utc>,
) -> Result<SeasonPhase, Response> {
    apply_phase_override_change_with_clock(state, next_ov, move || now).await
}

#[allow(clippy::result_large_err)]
pub(super) async fn apply_phase_override_change_with_session(
    state: &Arc<AppState>,
    next_ov: Option<SeasonPhase>,
    admin_session: crate::api::admin::AdminSessionGuard,
    expected_generation: Option<String>,
) -> Result<(SeasonPhase, Option<i64>), Response> {
    apply_phase_override_change_with_clock_and_session(
        state,
        next_ov,
        Utc::now,
        Some(admin_session),
        expected_generation,
    )
    .await
}

use super::*;

#[tokio::test]
async fn admin_save_before_opening_sync_preserves_the_log_across_restart() {
    use axum::extract::{ConnectInfo, State};
    use axum::http::HeaderMap;
    use axum::Json;

    let opening = season::cycle_start_utc(2, SeasonSchedule::default());
    let before = opening - chrono::Duration::seconds(10);
    let now = opening + chrono::Duration::seconds(1);
    let mut counts = Vec::new();
    for operation in ["auto", "rules", "all"] {
        let (dir, cfg) = temp_bootstrap_config("opening_sync");
        let state = bootstrap_server_with_clock(cfg.clone(), || before).await.unwrap().state;
        assert!(state.is_phase_already_synced(1, SeasonPhase::Preparation));
        let mut rules = state.current_game_rules();
        rules.recolor_penalty_window_minutes = if rules.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
        // 開幕後、監視タスクが遷移を記録するより先に、フェーズを変えない管理操作を行う。
        match operation {
            "auto" => {
                crate::api::apply_phase_override_change_at(&state, None, now).await.unwrap();
            }
            "rules" => {
                crate::api::apply_rules_config_change_with_clock(&state, rules, move || now)
                    .await.unwrap();
            }
            _ => {
                let session = rand::random::<u128>().to_string();
                state.cache_admin_session(session.clone(), "admin".into(), Utc::now().timestamp() + 3600).await;
                let mut headers = HeaderMap::new();
                headers.insert("x-admin-token", session.parse().unwrap());
                let response = crate::api::admin_update_all_config_with_clock(
                    ConnectInfo("127.0.0.1:8080".parse().unwrap()),
                    State(state.clone()),
                    headers,
                    Json(crate::api::AdminUpdateAllConfigPayload {
                        ap_config: state.current_ap_config(),
                        cost_config: state.current_cost_config(),
                        game_rules: rules,
                        ap_config_patch: None,
                        cost_config_patch: None,
                        game_rules_patch: None,
                        point_unit: None,
                        expected_point_unit: None,
                    }),
                    move || now,
                ).await;
                assert!(response.status().is_success());
            }
        }
        state.pool.close().await;
        let state = bootstrap_server_with_clock(cfg, || now).await.unwrap().state;
        assert!(state.is_phase_already_synced(1, SeasonPhase::Active));
        assert!(!state.sync_phase_transition_if_needed(now).await);
        let logs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM player_logs WHERE summary = 'フェーズ移行 → 開催'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        counts.push((operation, logs));
        state.pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }
    assert_eq!(counts, [("auto", 1), ("rules", 1), ("all", 1)]);
}

#[tokio::test]
async fn regenerate_map_uses_committed_phase_across_opening() {
    let (dir, cfg) = temp_bootstrap_config("regen_opening");
    let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let opening = season::cycle_start_utc(2, schedule);
    let before = opening - chrono::Duration::seconds(1);
    let ctx = bootstrap_server_with_clock(cfg, || before).await.unwrap();
    let state = &ctx.state;
    let sid = state.current_season_id();
    let mut events = state.broadcast_tx.subscribe();
    let sampled = std::cell::Cell::new(false);
    state.regenerate_map_with_clock(state.current_map_params(), false, || {
        if sampled.replace(true) { opening } else { before }
    }).await.unwrap();

    let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(event["type"], "map_regenerated");
    assert_eq!(event["phase"], "preparation");
    assert!(state.is_phase_already_synced(sid, SeasonPhase::Preparation));
    assert_eq!(db::load_setting(&state.pool, "last_synced_phase").await,
        Some(season::format_synced_phase_setting(sid, SeasonPhase::Preparation)));
    assert!(state.sync_phase_transition_if_needed(opening).await);
    assert!(!state.sync_phase_transition_if_needed(opening).await);
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND summary = 'フェーズ移行 → 開催'",
    ).bind(sid).fetch_one(&state.pool).await.unwrap(), 1);
    state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn new_board_initial_boost_and_phase_match_after_reset_and_rollover() {
    async fn check_boost(state: &crate::state::AppState, now: chrono::DateTime<Utc>) {
        assert_eq!(state.tick_number_at(now), 0);
        assert!(state.is_endgame_ap_boost_active_at(now));
        assert!(state.endgame_boost_active.load(Ordering::Acquire));
        assert_eq!(db::load_setting(&state.pool, "endgame_boost_active").await.as_deref(), Some("1"));
    }

    let (dir, cfg) = temp_bootstrap_config("initial_boost");
    let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let end = season::cycle_end_utc(1, schedule);
    let before = end - chrono::Duration::seconds(30);
    let ctx = bootstrap_server_with_clock(cfg.clone(), || before).await.unwrap();
    let state = &ctx.state;
    let mut ap = state.current_ap_config();
    ap.endgame_threshold_pct = 100;
    ap.endgame_ap_multiplier = 2.0;
    *state.ap_config.write() = ap;
    db::save_setting(&state.pool, "ap_config", &serde_json::to_string(&ap).unwrap()).await.unwrap();

    // 旧盤面の自動凍結を解除する再生成から次の監視までに自然終了をまたぐ。
    state.auto_frozen_season_id.store(state.current_season_id(), Ordering::Release);
    let mut watch = TickWatchState::new(state, false, None, None, before);
    watch.boundary_tracker.commit_phase(SeasonPhase::Frozen, false);
    let mut events = state.broadcast_tx.subscribe();
    state.regenerate_map_with_clock(state.current_map_params(), false, || before).await.unwrap();
    check_boost(state, before).await;
    let (candidate, _) = watch.select_tick_candidate(state, end).await;
    assert!(matches!(candidate, Some((_, _, _, true))));

    let next = season::cycle_start_utc(2, schedule);
    assert!(state.check_season_rollover_with_clock(|| next).await.unwrap());
    check_boost(state, next).await;
    for kind in ["map_regenerated", "season_reset"] {
        let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
        assert_eq!(event["type"], kind);
        assert_eq!(event["phase"], "active");
        assert_eq!(event["endgame_boost"], true);
        assert_eq!(event["effective_max_ap"], ap.effective_bounds(true).0);
    }
    state.pool.close().await;
    drop(ctx);

    let later = season::cycle_start_utc(3, schedule);
    let restarted = bootstrap_server_with_clock(cfg, || later).await.unwrap();
    assert!(!restarted.is_resumed_existing_season);
    check_boost(&restarted.state, later).await;
    restarted.state.pool.close().await;
    drop(restarted);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn regeneration_crossing_opening_keeps_unsaved_phase_transition_pending() {
    let state = regeneration_state().await;
    let params = state.current_map_params().with_seed(2);
    let opening = season::cycle_start_utc(1, state.current_schedule());
    let reset = opening - chrono::Duration::seconds(1);
    let clock = std::cell::Cell::new(reset);
    let mut events = state.broadcast_tx.subscribe();
    state
        .regenerate_map_with_clock(params, false, || clock.replace(opening))
        .await
        .unwrap();

    // 再生成の保存後に開幕しても、未保存の遷移は監視処理で一度だけ記録する。
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:preparation"),
    );
    assert!(state.is_phase_already_synced(1, SeasonPhase::Preparation));
    let frame = events.try_recv().unwrap();
    let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(event["type"], "map_regenerated");
    assert_eq!(event["phase"], "preparation");
    assert!(state.sync_phase_transition_if_needed(opening).await);
    assert!(!state.sync_phase_transition_if_needed(opening).await);
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:active"),
    );
    let logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs, 1);
}

#[tokio::test]
async fn regeneration_after_early_freeze_runs_end_boundary_once() {
    let state = regeneration_state().await;
    let params = state.current_map_params().with_seed(2);
    let end = season::cycle_end_utc(1, state.current_schedule());
    let reset = end - chrono::Duration::seconds(1);
    state.auto_frozen_season_id.store(1, Ordering::Release);
    state.record_synced_phase(1, SeasonPhase::Frozen);
    let mut watch = TickWatchState::new(&state, false, None, None, reset);
    watch.boundary_tracker.commit_phase(SeasonPhase::Frozen, false);

    // 監視側が再生成後の開催を観測する前に、自然終了時刻に達する。
    assert!(watch.select_tick_candidate(&state, reset).await.0.is_none());
    state
        .regenerate_map_with_clock(params, false, || reset)
        .await
        .unwrap();
    assert_eq!(state.phase_at(reset), SeasonPhase::Active);
    assert!(watch.has_unselected_natural_end_boundary(&state, end));
    let (slot, minute, hour, boundary) = watch
        .select_tick_candidate(&state, end)
        .await
        .0
        .expect("再生成直後の終了枠が選ばれること");
    assert!(boundary);
    assert_eq!(slot, end);
    let tick = state
        .execute_scheduled_tick_for_slot(boundary, minute, hour, slot, end)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tick.tick_number, 1);
    watch.record_tick_succeeded(&state, minute, hour).await;
    assert!(watch.select_tick_candidate(&state, end).await.0.is_none());
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:frozen"),
    );
}

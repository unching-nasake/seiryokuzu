use super::*;

#[tokio::test]
async fn active_mode_switch_to_fixed_does_not_double_count_pending_tick() {
    for max_ticks in [3, 2] {
        let expected = run_active_mode_switch(false, false, max_ticks).await;
        let phase = if max_ticks == 2 { SeasonPhase::Frozen } else { SeasonPhase::Active };
        assert_eq!(expected, (2, 2, phase));
        assert_eq!(run_active_mode_switch(false, true, max_ticks).await, expected);
    }
}

#[tokio::test]
async fn active_mode_switch_to_auto_does_not_reuse_previous_tick_number() {
    for max_ticks in [4, 3] {
        let expected = run_active_mode_switch(true, false, max_ticks).await;
        let phase = if max_ticks == 3 { SeasonPhase::Frozen } else { SeasonPhase::Active };
        assert_eq!(expected, (3, 3, phase));
        assert_eq!(run_active_mode_switch(true, true, max_ticks).await, expected);
    }
}

#[tokio::test]
async fn active_mode_switch_to_fixed_does_not_replay_the_automatic_opening() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    state.game_rules.write().tick_interval_minutes = 5;
    let start = crate::season::cycle_start_utc(1, state.current_schedule());
    let now = start + chrono::Duration::seconds(1);
    apply_phase_override_change_at(&state, Some(SeasonPhase::Active), now).await.unwrap();
    assert_eq!(
        crate::db::load_setting(&state.pool, "tick_catchup_min_minute").await,
        Some((start.timestamp() / 60 + 1).to_string()),
    );
    assert!(state.execute_scheduled_tick_for_slot(false, start.timestamp() / 60, None, start, now)
        .await.unwrap().is_none());
    let first = start + chrono::Duration::minutes(5);
    let tick = state.execute_scheduled_tick(false, first.timestamp() / 60, None, first)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 1);
}

#[tokio::test]
async fn manual_reopening_after_natural_end_depends_on_ticks_lost_to_regeneration() {
    use crate::season::{cycle_end_utc, cycle_start_utc};
    use chrono::Duration;

    // 再生成なし・開幕前・初回更新前は手動分だけを引き継ぐ。100時間後なら100 Tickを差し引く。
    for (reset_minutes, final_tick, resumed_tick) in [
        (None, 696, 1),
        (Some(-30), 696, 1),
        (Some(30), 696, 1),
        (Some(6000), 597, 597),
    ] {
        let params = MapGenParams::default_with_seed(1);
        let state = Arc::new(AppState::new(
            test_config(), init_memory_db().await.unwrap(),
            Board::from_terrain(100, 100, &[1; 10000]), params, 1,
        ));
        {
            let mut rules = state.game_rules.write();
            rules.season_origin_month = 202611;
            rules.season_months = 1;
            rules.season_start_day = 1;
            rules.tick_interval_minutes = 60;
            rules.max_ticks = 696;
        }
        let start = cycle_start_utc(1, state.current_schedule());
        let end = cycle_end_utc(1, state.current_schedule());
        if let Some(minutes) = reset_minutes {
            state.regenerate_map_with_clock(params, false, || start + Duration::minutes(minutes))
                .await.unwrap();
        }
        state.execute_manual_tick_with_clock(|| start + Duration::hours(101) + Duration::minutes(30)).await.unwrap();
        let boundary = state.execute_scheduled_tick(true, end.timestamp() / 60, None, end)
            .await.unwrap();
        if reset_minutes == Some(6000) {
            // 再生成控除100が手動加算1を上回るため自然終了枠が正当に実行される
            let boundary = boundary.expect("再生成控除で上限未達のまま自然終了へ達した場合は終了枠が実行されるべきです");
            assert_eq!(boundary.tick_number, final_tick);
        } else {
            // 控除0・手動加算1で上限到達が自然終了より早まるため、猶予切れの代替として自然終了枠は実行しない
            assert!(boundary.is_none());
            assert_eq!(state.tick_number_at(end), final_tick);
        }
        assert_eq!(state.phase_at(end), SeasonPhase::Frozen);

        let now = end + Duration::minutes(1);
        let phase = apply_phase_override_change_at(&state, Some(SeasonPhase::Active), now)
            .await.unwrap();
        assert_eq!(phase, SeasonPhase::Active, "再生成時刻（開幕からの分） {reset_minutes:?}");
        assert_eq!(state.tick_number_at(now), resumed_tick);
        assert_eq!(crate::db::load_setting(&state.pool, "manual_tick_offset").await,
            Some(resumed_tick.to_string()));
    }
}

#[tokio::test]
async fn saving_unrelated_rules_after_natural_end_preserves_manual_tick_on_reopening() {
    use crate::season::{cycle_end_utc, cycle_start_utc};
    use chrono::Duration;

    for reset_minutes in [-30, 15] {
        let params = MapGenParams::default_with_seed(1);
        let state = Arc::new(AppState::new(
            test_config(), init_memory_db().await.unwrap(),
            Board::from_terrain(100, 100, &[1; 10000]), params, 1,
        ));
        {
            let mut rules = state.game_rules.write();
            rules.season_origin_month = 202611;
            rules.season_months = 1;
            rules.season_start_day = 1;
            rules.tick_interval_minutes = 60;
            rules.max_ticks = 700;
        }
        let schedule = state.current_schedule();
        assert_eq!(schedule.max_ticks(1), 696);
        let start = cycle_start_utc(1, schedule);
        let end = cycle_end_utc(1, schedule);
        state.regenerate_map_with_clock(params, false, || start + Duration::minutes(reset_minutes))
            .await.unwrap();
        let manual = state.execute_manual_tick_with_clock(|| start + Duration::minutes(30))
            .await.unwrap();
        assert_eq!(manual.tick_number, 1);
        let boundary = state.execute_scheduled_tick(true, end.timestamp() / 60, None, end)
            .await.unwrap().unwrap();
        assert_eq!(boundary.tick_number, 696);

        let now = end + Duration::minutes(1);
        let mut rules = state.current_game_rules();
        rules.alliance_rejoin_cooldown_ticks += 1;
        apply_rules_config_change_at(&state, rules, now).await.unwrap();
        assert_eq!(state.phase_at(now), SeasonPhase::Frozen);
        assert_eq!(state.tick_number_at(now), 696);
        assert_eq!(crate::db::load_setting(&state.pool, "manual_tick_offset").await.as_deref(), Some("1"));
        assert_eq!(*state.manual_tick_offset.read(), 1);

        let phase = apply_phase_override_change_at(&state, Some(SeasonPhase::Active), now)
            .await.unwrap();
        assert_eq!(phase, SeasonPhase::Active);
        assert_eq!(state.tick_number_at(now), 1);
        assert_eq!(crate::db::load_setting(&state.pool, "manual_tick_offset").await.as_deref(), Some("1"));
    }
}

#[tokio::test]
async fn late_manual_phase_after_early_freeze_keeps_the_last_tick() {
    for fixed in [SeasonPhase::Frozen, SeasonPhase::Active] {
        let state = Arc::new(AppState::new(
            test_config(), init_memory_db().await.unwrap(),
            Board::from_terrain(100, 100, &[1; 10000]), MapGenParams::default_with_seed(1), 1,
        ));
        {
            let mut rules = state.game_rules.write();
            rules.tick_interval_minutes = 5;
            rules.max_ticks = 2;
            rules.max_ticks_auto = Some(false);
        }
        let start = crate::season::cycle_start_utc(1, state.current_schedule());
        for i in 1..=2 {
            let slot = start + chrono::Duration::minutes(i * 5);
            let tick = state.execute_scheduled_tick(false, slot.timestamp() / 60, None, slot)
                .await.unwrap().unwrap();
            assert_eq!(tick.tick_number, i as u32);
        }
        let later = start + chrono::Duration::hours(1);
        assert_eq!(state.phase_at(later), SeasonPhase::Frozen);
        assert_eq!(state.tick_number_at(later), 2);

        // 上限到達後の予定枠は実行していない。手動固定や上限変更で経過分を加算しない。
        apply_phase_override_change_at(&state, Some(fixed), later).await.unwrap();
        assert_eq!(state.tick_number_at(later), 2);
        assert_eq!(crate::db::load_setting(&state.pool, "manual_tick_offset").await.as_deref(), Some("2"));
        if fixed == SeasonPhase::Frozen {
            apply_phase_override_change_at(&state, Some(SeasonPhase::Active), later).await.unwrap();
        }
        assert_eq!(state.phase_at(later), SeasonPhase::Frozen);
        let mut rules = state.current_game_rules();
        rules.max_ticks = 3;
        apply_rules_config_change_at(&state, rules, later).await.unwrap();
        assert_eq!(state.phase_at(later), SeasonPhase::Active);
        assert_eq!(state.tick_number_at(later), 2);
        let next = state.execute_manual_tick_with_clock(|| later).await.unwrap();
        assert_eq!(next.tick_number, 3);
        assert_eq!(state.phase_at(later), SeasonPhase::Frozen);
    }
}

#[tokio::test]
async fn apply_phase_override_auto_preserves_auto_freeze_outside_natural_frozen() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.game_rules.write().season_origin_month = 202611;
    state.game_rules.write().season_start_day = 21;
    let jst = crate::season::jst_offset();
    let fri_1500 = jst.with_ymd_and_hms(2026, 11, 20, 15, 0, 0).unwrap().with_timezone(&Utc);
    let sat_0200 = jst.with_ymd_and_hms(2026, 11, 21, 2, 0, 0).unwrap().with_timezone(&Utc);
    let mon_1000 = jst.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap().with_timezone(&Utc);

    // 10ティック上限で10ティック分進めた手動Active状態を模擬
    state.game_rules.write().max_ticks = 10;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 10;
    state.auto_frozen_season_id.store(1, Ordering::Release);

    // Preparation (金曜15:00) および Active (土曜02:00) の両方で auto 復帰時に自動凍結が維持されること
    let prep_phase = apply_phase_override_change_at(&state, None, fri_1500).await.unwrap();
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 1);
    assert_eq!(prep_phase, SeasonPhase::Frozen);
    assert_eq!(state.tick_number_at(fri_1500), 10);
    assert_eq!(crate::db::load_setting(&state.pool, "manual_tick_offset").await.as_deref(), Some("10"));
    apply_phase_override_change_at(&state, Some(SeasonPhase::Active), fri_1500).await.unwrap();
    assert_eq!(state.tick_number_at(fri_1500), 10);
    let mut rules = state.current_game_rules();
    rules.max_ticks = 20;
    apply_rules_config_change_at(&state, rules, fri_1500).await.unwrap();
    assert_eq!(state.phase_at(fri_1500), SeasonPhase::Active);
    assert_eq!(state.tick_number_at(fri_1500), 10);
    rules.max_ticks = 10;
    apply_rules_config_change_at(&state, rules, fri_1500).await.unwrap();

    let sat_phase = apply_phase_override_change_at(&state, None, sat_0200).await.unwrap();
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 1);
    assert_eq!(sat_phase, SeasonPhase::Frozen);

    // max_ticks 到達済み状態から手動 Active へ切り替えても自動凍結が維持され超過実行できないこと
    let active_phase = apply_phase_override_change_at(&state, Some(SeasonPhase::Active), fri_1500)
        .await
        .unwrap();
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 1);
    assert_eq!(active_phase, SeasonPhase::Frozen);

    // Frozen (月曜10:00) では自動凍結フラグは0へクリアされ、自然凍結状態となること
    let mon_phase = apply_phase_override_change_at(&state, None, mon_1000).await.unwrap();
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 0);
    assert_eq!(mon_phase, SeasonPhase::Frozen);
}

#[tokio::test]
async fn manual_preparation_starts_shorter_month_without_previous_ticks() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let jst = crate::season::jst_offset();
    let jan = jst.with_ymd_and_hms(2027, 1, 30, 0, 0, 0).unwrap().to_utc();
    let feb = jst.with_ymd_and_hms(2027, 2, 1, 0, 0, 0).unwrap().to_utc();
    state.game_rules.write().season_origin_month = 202701;
    state.game_rules.write().max_ticks = 8640;

    apply_phase_override_change_at(&state, Some(SeasonPhase::Preparation), jan)
        .await
        .unwrap();
    assert_eq!(state.tick_number_at(jan), 0);
    assert_eq!(state.current_prep_auto_start_at(), Some(feb.timestamp()));

    assert!(state.release_preparation_override_if_due(feb).await.unwrap());
    assert_eq!(state.current_cycle_id(), 2);
    assert_eq!(state.current_game_rules().max_ticks, 7776);
    assert_eq!(crate::db::load_game_rules(&state.pool).await.unwrap(), state.current_game_rules());
    assert_eq!(state.phase_at(feb), SeasonPhase::Active);
    assert_eq!(state.tick_number_at(feb), 0);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
    assert_eq!(
        crate::db::load_setting(&state.pool, "manual_tick_offset").await.as_deref(),
        Some("0")
    );
}

#[tokio::test]
async fn explicit_tick_limit_survives_interval_change_even_at_calendar_default() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.cache_admin_session("tick_test".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("tick_test"));
    headers.insert("x-explicit-max-ticks", HeaderValue::from_static("1"));
    let mut rules = state.current_game_rules();
    assert_eq!(rules.max_ticks, state.current_schedule().max_ticks(state.current_cycle_id()));
    rules.tick_interval_minutes = 60;
    let response = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), headers, Json(rules),
    ).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut expected = rules;
    expected.max_ticks_auto = Some(false);
    assert_eq!(state.current_game_rules(), expected);
    assert_eq!(crate::db::load_game_rules(&state.pool).await.unwrap(), expected);
}

#[tokio::test]
async fn admin_updates_monthly_schedule_without_reset() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.game_rules.write().season_origin_month = 202611;
    state.game_rules.write().season_start_day = 21;
    let jst = crate::season::jst_offset();
    let fri_1500 = jst.with_ymd_and_hms(2026, 11, 20, 15, 0, 0).unwrap().with_timezone(&Utc);
    let sat_0200 = jst.with_ymd_and_hms(2026, 11, 21, 2, 0, 0).unwrap().with_timezone(&Utc);

    // 期間や起点の変更だけではリセットせず、指定された max_ticks も維持される。
    let mut rules = state.current_game_rules();
    rules.max_ticks = 10;
    rules.season_origin_month = 202608;
    rules.season_months = 3;
    let uid = insert_test_user(&state.pool, "calendar", "calendar_token").await;
    apply_rules_config_change_at(&state, rules, fri_1500).await.unwrap();
    assert_eq!(state.current_season_id(), 1);
    assert_eq!(state.current_cycle_id(), 2);
    assert_eq!(state.phase_at(fri_1500), SeasonPhase::Preparation);
    assert_eq!(state.current_game_rules().max_ticks, 10);
    assert_eq!(state.tick_number_at(sat_0200), 24);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT id FROM users").fetch_one(&state.pool).await.unwrap(), uid);
    assert_eq!(crate::db::load_setting(&state.pool, "last_active_cycle_id").await.as_deref(), Some("2"));
    assert_eq!(crate::db::load_game_rules(&state.pool).await.unwrap(), state.current_game_rules());
}

#[tokio::test]
async fn apply_rules_config_clears_auto_freeze_when_entering_natural_frozen() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let jst = crate::season::jst_offset();
    let mon_1000 = jst.with_ymd_and_hms(2026, 11, 23, 10, 0, 0).unwrap().with_timezone(&Utc);

    state.auto_frozen_season_id.store(1, Ordering::Release);
    let new_rules = crate::board::GameRulesConfig::default();
    apply_rules_config_change_at(&state, new_rules, mon_1000)
        .await
        .unwrap();
    assert_eq!(
        state.auto_frozen_season_id.load(Ordering::Acquire),
        0,
        "自然凍結帯では auto_frozen_season_id が 0 にクリアされるべきです"
    );
}

#[tokio::test]
async fn admin_preparation_phase_schedules_auto_start_and_updates_with_schedule_changes() {
    use chrono::TimeZone;

    let (state, adm_headers, addr) = setup_phase_admin().await;
    // 1. admin_set_phase("preparation") で phase_override と prep_auto_start_at が保存され admin_me に返る
    let res_prep = admin_set_phase(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(DevPhasePayload {
            entity_generation: Some(state.current_entity_generation().await.unwrap()),
            phase: "preparation".into(),
        }),
    )
    .await;
    assert_eq!(res_prep.status(), StatusCode::OK);
    let prep_body = axum::body::to_bytes(res_prep.into_body(), usize::MAX)
        .await
        .unwrap();
    let prep_json: serde_json::Value = serde_json::from_slice(&prep_body).unwrap();
    assert_eq!(prep_json["phase"], "preparation");
    assert_eq!(prep_json["phase_override"], "preparation");
    let initial_due = prep_json["prep_auto_start_at"]
        .as_i64()
        .expect("preparation 設定時は prep_auto_start_at が返るべきです");
    assert!(initial_due > 0);
    assert_eq!(
        crate::db::load_setting(&state.pool, "prep_auto_start_at").await,
        Some(initial_due.to_string())
    );

    let me_resp = admin_me(ConnectInfo(addr), State(state.clone()), adm_headers.clone()).await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me_body = axum::body::to_bytes(me_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let me_json: serde_json::Value = serde_json::from_slice(&me_body).unwrap();
    assert_eq!(me_json["phase"], "preparation");
    assert_eq!(me_json["phase_override"], "preparation");
    assert_eq!(me_json["prep_auto_start_at"], initial_due);

    // 2. 手動 Preparation 中に開幕日時を変更すると prep_auto_start_at が新しい開幕時刻へ再計算される
    let jst = crate::season::jst_offset();
    let sat_2000 = jst
        .with_ymd_and_hms(2026, 11, 28, 20, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_2130 = jst
        .with_ymd_and_hms(2026, 11, 28, 21, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mut next_rules = state.current_game_rules();
    next_rules.season_origin_month = 202611;
    next_rules.season_start_day = 28;
    next_rules.season_start_hour = 21;
    next_rules.season_start_minute = 30;
    apply_rules_config_change_at(&state, next_rules, sat_2000)
        .await
        .unwrap();

    assert_eq!(state.current_prep_auto_start_at(), Some(sat_2130.timestamp()));
    assert_eq!(
        crate::db::load_setting(&state.pool, "prep_auto_start_at").await,
        Some(sat_2130.timestamp().to_string())
    );

    // 新しい開幕時刻 (21:30) 到達で自動開幕し Active へ遷移
    assert!(state
        .release_preparation_override_if_due(sat_2130)
        .await
        .unwrap());
    assert_eq!(state.phase_at(sat_2130), SeasonPhase::Active);
    assert_eq!(state.current_phase_override(), None);
    assert_eq!(state.current_prep_auto_start_at(), None);

    // 3. 再度 preparation -> active / frozen / auto へ切り替えると prep_auto_start_at がクリアされる
    for target_phase in ["active", "frozen", "auto"] {
        let _ = admin_set_phase(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(DevPhasePayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                phase: "preparation".into(),
            }),
        )
        .await;
        assert!(state.current_prep_auto_start_at().is_some());

        let res = admin_set_phase(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(DevPhasePayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                phase: target_phase.into(),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if target_phase == "auto" {
            assert_eq!(json["phase_override"], serde_json::Value::Null);
        } else {
            assert_eq!(json["phase_override"], target_phase);
        }
        assert_eq!(json["prep_auto_start_at"], serde_json::Value::Null);
        assert_eq!(
            crate::db::load_setting(&state.pool, "prep_auto_start_at").await,
            None
        );
    }
}

#[tokio::test]
async fn admin_trigger_tick_checks_auth_and_phase_and_executes_when_active() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(5);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();

    // 1) 未認証は 401
    let cur_gen = state.current_entity_generation().await.unwrap();
    let cur_season = state.current_season_id();
    let make_guard = || {
        Some(Json(AdminTriggerTickPayload {
            lookup_only: false,
            expected_tick_number: None,
            expected_max_ticks: None,
            expected_season_id: cur_season,
            entity_generation: cur_gen.clone(),
        }))
    };
    let r_unauth = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        make_guard(),
    )
    .await;
    assert_eq!(r_unauth.status(), StatusCode::UNAUTHORIZED);

    state.cache_admin_session("adm_tick_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_tick_tok"));

    // 2) 準備・凍結フェーズは 403
    for phase in [SeasonPhase::Preparation, SeasonPhase::Frozen] {
        *state.phase_override.write() = Some(phase);
        let r_forbidden = admin_trigger_tick(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            make_guard(),
        )
        .await;
        assert_eq!(r_forbidden.status(), StatusCode::FORBIDDEN);
    }

    // 3) 開催フェーズは 200 でティック番号が進む
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    let r_ok = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        make_guard(),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(r_ok.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert!(body["tick_number"].as_u64().unwrap_or(0) >= 1);
}

#[tokio::test]
async fn future_opening_keeps_zero_ticks_until_start_and_preserves_custom_max_ticks() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let jst = crate::season::jst_offset();
    let dec_13 = jst.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap().to_utc();
    let dec_20_start = jst.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap().to_utc();
    let dec_20_tick1 = jst.with_ymd_and_hms(2026, 12, 20, 0, 30, 0).unwrap().to_utc();

    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = 202612;
        rules.season_months = 1;
        rules.season_start_day = 1;
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 1440;
    }

    // すでに経過した12/1基準の状態で手動準備フェーズへ切替し、12/20開幕＋カスタム終了Tick(120)を設定
    apply_phase_override_change_at(&state, Some(SeasonPhase::Preparation), dec_13)
        .await
        .unwrap();
    assert_eq!(state.tick_number_at(dec_13), 0);

    let mut rules = state.current_game_rules();
    rules.season_start_day = 20;
    rules.max_ticks = 120;
    apply_rules_config_change_at(&state, rules, dec_13)
        .await
        .unwrap();
    assert_eq!(state.tick_number_at(dec_13), 0);
    assert_eq!(state.current_game_rules().max_ticks, 120);

    // 準備フェーズ中の別スケジュール変更でもカスタム max_ticks=120 が維持されること
    let mut rules2 = state.current_game_rules();
    rules2.season_start_hour = 9;
    apply_rules_config_change_at(&state, rules2, dec_13)
        .await
        .unwrap();
    assert_eq!(state.current_game_rules().max_ticks, 120);

    // 開幕時刻を 00:00 に戻し、実際の開始日時で 0 Tick から開始されること
    let mut rules3 = state.current_game_rules();
    rules3.season_start_hour = 0;
    apply_rules_config_change_at(&state, rules3, dec_13)
        .await
        .unwrap();
    assert!(state.release_preparation_override_if_due(dec_20_start).await.unwrap());
    assert_eq!(state.phase_at(dec_20_start), SeasonPhase::Active);
    assert_eq!(state.tick_number_at(dec_20_start), 0);
    assert_eq!(state.tick_number_at(dec_20_tick1), 1);
    assert_eq!(state.current_game_rules().max_ticks, 120);
}

#[tokio::test]
async fn admin_update_all_config_defers_auto_freeze_within_grace_and_freezes_after_grace() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_freeze_grace".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_freeze_grace"));

    // 2026-11-21 00:00 JST 開幕・60分間隔・カスタム上限 max_ticks=2（最終枠は 02:00 JST）
    let jst = crate::season::jst_offset();
    let cycle_id = {
        let mut r = state.game_rules.write();
        r.season_origin_month = 202611;
        r.season_months = 1;
        r.season_start_day = 21;
        r.season_start_hour = 0;
        r.season_start_minute = 0;
        r.tick_interval_minutes = 60;
        r.max_ticks = 2;
        r.max_ticks_auto = Some(false);
        let sched = crate::season::SeasonSchedule::from_rules(*r);
        let start_dt = jst.with_ymd_and_hms(2026, 11, 21, 0, 30, 0).unwrap().with_timezone(&Utc);
        crate::season::compute_cycle_id(start_dt, sched)
    };
    state.season_cycle_id.store(cycle_id, Ordering::Release);
    *state.phase_override.write() = None;
    let uid = insert_test_user(&state.pool, "grace_user", "grace_tok").await;
    sqlx::query("UPDATE users SET ap = 10 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1) 補完猶予内 (02:02 JST): 最終Tick未処理の状態で、上限・日程を変えない一括保存を実行 -> 先行凍結しない
    let within_grace = jst.with_ymd_and_hms(2026, 11, 21, 2, 2, 0).unwrap().with_timezone(&Utc);
    let final_slot = jst.with_ymd_and_hms(2026, 11, 21, 2, 0, 0).unwrap().with_timezone(&Utc);
    let mut unrelated_rules = state.current_game_rules();
    unrelated_rules.old_core_ttl_ticks = unrelated_rules.old_core_ttl_ticks.saturating_add(1);
    let resp1 = crate::api::admin_update_all_config_with_clock(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: unrelated_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
        move || within_grace,
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    assert_eq!(
        state.auto_frozen_season_id.load(Ordering::Acquire),
        0,
        "補完猶予内の未処理最終Tickがある間は一括保存で先行凍結してはいけません"
    );

    // 未処理最終Tickが1回だけ実行され、その後自動凍結する（2回目は実行されない）
    let tick_res1 = state
        .execute_scheduled_tick_for_slot_with_clock(
            false,
            final_slot.timestamp() / 60,
            None,
            final_slot,
            move || within_grace,
        )
        .await
        .unwrap();
    assert!(tick_res1.is_some(), "未処理最終Tickが1回実行されるべきです");
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 1);
    assert_eq!(
        crate::db::load_setting(&state.pool, "last_tick_minute").await.as_deref(),
        Some(final_slot.timestamp().div_euclid(60).to_string().as_str()),
        "未処理最終Tickの実行が記録されるべきです"
    );

    let tick_res2 = state
        .execute_scheduled_tick_for_slot_with_clock(
            false,
            final_slot.timestamp() / 60,
            None,
            final_slot,
            move || within_grace,
        )
        .await
        .unwrap();
    assert!(tick_res2.is_none(), "2回目の実行は抑止されるべきです");

    // 2) 補完猶予超過後 (02:30 JST): 未凍結・未処理のまま一括保存すると盤面処理なしで即座に凍結する
    state.auto_frozen_season_id.store(0, Ordering::Release);
    sqlx::query("DELETE FROM game_settings WHERE key IN ('last_tick_minute', 'last_tick_hour')")
        .execute(&state.pool)
        .await
        .unwrap();
    let after_grace = jst.with_ymd_and_hms(2026, 11, 21, 2, 30, 0).unwrap().with_timezone(&Utc);
    let mut unrelated_rules2 = state.current_game_rules();
    unrelated_rules2.old_core_ttl_ticks = unrelated_rules2.old_core_ttl_ticks.saturating_add(1);
    let resp2 = crate::api::admin_update_all_config_with_clock(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: unrelated_rules2,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
        move || after_grace,
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(
        state.auto_frozen_season_id.load(Ordering::Acquire),
        1,
        "補完猶予超過後は一括保存で即座に凍結するべきです"
    );
    assert!(
        crate::db::load_setting(&state.pool, "last_tick_minute").await.is_none(),
        "補完猶予超過後の凍結ではTick・盤面処理を実行しないべきです"
    );
    let tick_res_expired = state
        .execute_scheduled_tick_for_slot_with_clock(
            false,
            final_slot.timestamp() / 60,
            None,
            final_slot,
            move || after_grace,
        )
        .await
        .unwrap();
    assert!(tick_res_expired.is_none(), "猶予超過後の凍結では盤面処理を実行しないべきです");
}

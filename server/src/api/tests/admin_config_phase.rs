use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

async fn run_active_mode_switch(
    from_fixed: bool,
    switch_first: bool,
    max_ticks: u32,
) -> (u32, u32, SeasonPhase) {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 5;
        rules.max_ticks = max_ticks;
        rules.max_ticks_auto = Some(false);
    }
    let start = crate::season::cycle_start_utc(1, state.current_schedule());
    let first = start + chrono::Duration::minutes(5);
    let second = start + chrono::Duration::minutes(10);
    let now = second + chrono::Duration::seconds(1);
    *state.phase_override.write() = from_fixed.then_some(SeasonPhase::Active);
    let tick = state.execute_scheduled_tick(false, first.timestamp() / 60, None, first)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 1);
    if from_fixed {
        // 自動に戻すとき、手動で1回進めた分も残す。
        let manual = state.execute_manual_tick_with_clock(|| first + chrono::Duration::seconds(1))
            .await.unwrap();
        assert_eq!(manual.tick_number, 2);
    }
    let next = (!from_fixed).then_some(SeasonPhase::Active);
    if switch_first {
        apply_phase_override_change_at(&state, next, now).await.unwrap();
    }
    let run = || state.execute_scheduled_tick_for_slot(false, second.timestamp() / 60, None, second, now);
    let tick = run().await.unwrap().expect("切替と重なった定期枠も1回実行する");
    if !switch_first {
        apply_phase_override_change_at(&state, next, now).await.unwrap();
    }
    assert!(run().await.unwrap().is_none());
    assert_eq!(
        crate::db::load_setting(&state.pool, "manual_tick_offset").await,
        Some(state.manual_tick_offset.read().to_string()),
    );
    (tick.tick_number, state.tick_number_at(now), state.phase_at(now))
}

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
async fn admin_debug_seed_factions_respects_frozen_phase_and_name_max_len() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.cache_admin_session(
        "adm_tok_seed".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let adm_headers = auth_headers("adm_tok_seed");
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 凍結フェーズでは 403 Forbidden
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let frozen_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(2),
            members_per_faction: Some(1),
            initial_ap: None,
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(frozen_resp.status(), StatusCode::FORBIDDEN);

    // Active フェーズ・max_len=4 では 4文字以内の名前で生成される
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.faction_name_max_len.store(4, Ordering::Release);
    let ok_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(2),
            members_per_faction: Some(1),
            initial_ap: None,
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM factions")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|n| n.chars().count() <= 4));
}

#[tokio::test]
async fn admin_grant_ap_clamps_delta_and_ap_config_emits_event_and_delete_orders_events() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 4;
    board.cells[idx].layers = 1;
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "u_ap_cl", "tok_ap_cl").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cl"),
        Json(CreateFactionPayload { name: "順序検証国".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '順序検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_ord_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ord_tok"));

    let (tx_u, mut rx_u) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u1, "tok_ap_cl".to_string(), tx_u);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 個別 AP 加算で max_ap (10000) を超える 15000 を指定 -> delta は 10000 にクランプされる
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(u1),
                amount: 15000,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_ap: serde_json::Value = serde_json::from_slice(&rx_u.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_ap["type"], "ap_granted");
    assert_eq!(ev_ap["delta"], 10000);

    // 2) AP設定更新で ap_config_updated がブロードキャストされる
    while bcast_rx.try_recv().is_ok() {}
    let mut next_cfg = state.current_ap_config();
    let prev_max_ap = next_cfg.max_ap;
    next_cfg.max_ap = 120;
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: next_cfg, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_cfg: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_cfg["type"], "ap_config_updated");
    assert_eq!(ev_cfg["ap_config"]["max_ap"], 120);
    assert_eq!(
        ev_cfg["summary"],
        format!("AP 設定を変更した（上限 {} AP → 120 AP）", prev_max_ap)
    );

    // 3) 勢力削除で faction_deleted が重要イベントチャネル、セル差分が差分チャネルへブロードキャストされる
    while bcast_rx.try_recv().is_ok() {}
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();
    let del_payload = delete_faction_payload(&state, fid).await;
    assert_eq!(
        admin_delete_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(fid),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let first_frame = bcast_rx.try_recv().unwrap();
    assert_eq!(first_frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev_del: serde_json::Value = serde_json::from_slice(&first_frame[1..]).unwrap();
    assert_eq!(ev_del["type"], "faction_deleted");
    let second_frame = bcast_diff_rx.try_recv().unwrap();
    assert_eq!(second_frame.first(), Some(&crate::protocol::OP_SERVER_CELL_DIFF));
}

#[tokio::test]
async fn admin_update_ap_config_clamps_users_to_effective_max_ap_during_endgame_boost() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    // Tick 9/10（残り10% <= 20%）で終盤ブースト発動中
    *state.manual_tick_offset.write() = 9;

    let u1 = insert_test_user(&state.pool, "u_boost_clamp", "tok_bc").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(u1)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_bc_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_bc_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut cfg = state.current_ap_config();
    for phase in [SeasonPhase::Preparation, SeasonPhase::Frozen, SeasonPhase::Active] {
        *state.phase_override.write() = Some(phase);
        cfg.refill_max += 1;
        let resp = admin_update_ap_config(
            ConnectInfo(addr), State(state.clone()), adm_headers.clone(),
            Json(AdminConfigUpdate { config: cfg, patch: None }),
        ).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
            .bind(u1).fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 180, "補充量の変更で上限超過分を失わない");
    }
    let mut bcast_rx = state.broadcast_tx.subscribe();
    cfg.initial_ap = 30;
    cfg.max_ap = 80; // 終盤ブースト中でも AP 上限は倍率適用されないため実効上限は 80
    cfg.endgame_threshold_pct = 20;
    cfg.endgame_ap_multiplier = 2.0;

    let resp = admin_update_ap_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminConfigUpdate { config: cfg, patch: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ap_after, 80,
        "終盤ブースト中の AP 設定変更でも設定上限 80 でクランプされるべきです"
    );

    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "ap_config_updated");
    assert_eq!(ev["effective_max_ap"], 80);
    assert_eq!(ev["endgame_boost"], true);
}

#[tokio::test]
async fn admin_delete_user_and_rules_auto_freeze_and_negative_season_logs_work() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 5;

    let _leader = insert_test_user(&state.pool, "du_l", "tok_du_l").await;
    let member = insert_test_user(&state.pool, "du_m", "tok_du_m").await;
    let solo = insert_test_user(&state.pool, "du_s", "tok_du_s").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_du_l"),
        Json(CreateFactionPayload { name: "監査国".into(), color_id: 7, x: Some(99), y: Some(7), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '監査国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_du_m"),
        Path(fid),
    )
    .await;

    state.cache_admin_session("adm_du_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_du_tok"));

    let member_payload = delete_user_payload(&state, member).await;
    assert_eq!(
        admin_delete_user(ConnectInfo(addr), State(state.clone()), adm_headers.clone(), Path(member), member_payload)
            .await
            .status(),
        StatusCode::OK
    );
    let solo_payload = delete_user_payload(&state, solo).await;
    assert_eq!(
        admin_delete_user(ConnectInfo(addr), State(state.clone()), adm_headers.clone(), Path(solo), solo_payload)
            .await
            .status(),
        StatusCode::OK
    );

    // 手動開催中の経過Tickより少なくなるようTick間隔を延ばす。
    *state.manual_tick_offset.write() = 31;
    let mut freeze_rules = state.current_game_rules();
    freeze_rules.tick_interval_minutes = 1440;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(freeze_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "ユーザー「du_m」（勢力「監査国」）を削除した"));
    assert!(summaries.iter().any(|s| s == "ユーザー「du_s」を削除した"));
    assert!(summaries.iter().any(|s| s == "最大 Tick に到達し、凍結（結果発表）フェーズへ移行した"));

    // 別シーズン(season_id=2)ログがある状態で season_id=-5 を指定しても 0 正規化＆降順になることを検証
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 0, "システム", 0, "system", "シーズン2開始"),
    ).await;
    let resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: Some(-5),
            q: None,
            order: None,
        }),
    )
    .await;
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["season_id"], 0);
    let seasons: Vec<i64> = json["available_seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(seasons, vec![2, 1]);
}

async fn setup_phase_admin() -> (Arc<AppState>, HeaderMap, SocketAddr) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_prep_auto".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_prep_auto"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    (state, adm_headers, addr)
}

#[tokio::test]
async fn admin_debug_rechecks_board_and_confirmed_ap_targets_before_writing() {
    let (state, headers, addr) = setup_phase_admin().await;
    state.ap_config.write().max_ap = 100;
    let uid = insert_test_user(&state.pool, "new_player", "fixture_account").await;
    sqlx::query("UPDATE users SET ap = 20").execute(&state.pool).await.unwrap();
    let old = state.current_entity_generation().await.unwrap();
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    let current = state.current_entity_generation().await.unwrap();
    let grant = |body| admin_debug_grant_ap(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    let grant_body = serde_json::json!({
        "user_id": uid, "amount": 10, "mode": "add", "operation_id": "debug-board",
        "entity_generation": old,
    });
    assert_eq!(grant(grant_body.clone()).await.status(), StatusCode::CONFLICT);
    let switch = admin_debug_impersonate(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(serde_json::json!({
            "user_id": uid, "entity_generation": old,
        })).unwrap()),
    ).await;
    assert_eq!(switch.status(), StatusCode::CONFLICT);
    let seed = admin_debug_seed_factions(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(serde_json::json!({
            "faction_count": 1, "members_per_faction": 1, "entity_generation": old,
        })).unwrap()),
    ).await;
    assert_eq!(seed.status(), StatusCode::CONFLICT);
    let all = |count: i64, max_ap: i64| grant(serde_json::json!({
        "amount": max_ap, "mode": "set", "entity_generation": current,
        "expected_user_count": count, "expected_max_ap": max_ap,
    }));
    assert_eq!(all(0, 100).await.status(), StatusCode::CONFLICT);
    assert_eq!(all(1, 200).await.status(), StatusCode::CONFLICT);
    let balances = || sqlx::query_scalar::<_, i64>("SELECT ap FROM users").fetch_all(&state.pool);
    assert_eq!(balances().await.unwrap(), vec![20]);
    let mut valid = grant_body;
    valid["entity_generation"] = current.clone().into();
    valid["expected_max_ap"] = 100.into();
    assert_eq!(grant(valid.clone()).await.status(), StatusCode::OK);
    // 確定後に上限が変わっても同じ盤面の再照合は成功する。
    state.ap_config.write().max_ap = 200;
    assert_eq!(grant(valid.clone()).await.status(), StatusCode::OK);
    assert_eq!(balances().await.unwrap(), vec![30]);
    state.ap_config.write().max_ap = 100;
    assert_eq!(all(1, 100).await.status(), StatusCode::OK);
    assert_eq!(balances().await.unwrap(), vec![100]);
    // 同じIDの再送でも他の盤面の結果は返さない。
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    valid["entity_generation"] = state.current_entity_generation().await.unwrap().into();
    assert_eq!(grant(valid).await.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn admin_responses_return_the_committed_phase_and_rules_after_a_second_update() {
    let (state, headers, addr) = setup_phase_admin().await;
    // 保存タスクの通知後にHTTP応答の取得を保留し、別の管理者操作を先に完了させる。
    let mut events = state.broadcast_tx.subscribe();
    let prep = admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { entity_generation: None, phase: "preparation".into() }),
    );
    tokio::pin!(prep);
    tokio::select! {
        biased;
        event = events.recv() => { event.unwrap(); }
        _ = &mut prep => panic!("準備への変更が通知されなかった"),
    }
    let due = state.current_prep_auto_start_at().unwrap();
    let frozen = admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { entity_generation: None, phase: "frozen".into() }),
    ).await;
    assert_eq!(frozen.status(), StatusCode::OK);
    assert_eq!(state.current_phase_override(), Some(SeasonPhase::Frozen));
    let bytes = axum::body::to_bytes(prep.await.into_body(), usize::MAX).await.unwrap();
    let phase: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(phase["phase"], "preparation");
    assert_eq!(phase["phase_override"], "preparation");
    assert_eq!(phase["prep_auto_start_at"], due);

    let mut rules = state.current_game_rules();
    rules.max_ticks = 12;
    let mut events = state.broadcast_tx.subscribe();
    let first = admin_update_rules_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(), Json(rules),
    );
    tokio::pin!(first);
    tokio::select! {
        biased;
        event = events.recv() => { event.unwrap(); }
        _ = &mut first => panic!("ルール変更が通知されなかった"),
    }
    rules.max_ticks = 24;
    let second = admin_update_rules_config(
        ConnectInfo(addr), State(state.clone()), headers, Json(rules),
    ).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, 24);
    let bytes = axum::body::to_bytes(first.await.into_body(), usize::MAX).await.unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(saved["game_rules"]["max_ticks"], 12);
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
            entity_generation: None,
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
                entity_generation: None,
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
                entity_generation: None,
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
async fn admin_regenerate_map_validates_island_and_lake_limits() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_isl_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", "adm_isl_tok".parse().unwrap());

    let parse = |resp: Response| async move {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    };

    // 1. 有効な島数上限 (4) が適用・保存・返却されること
    let (ok_status, ok_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: None,
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 75,
                max_island_count: Some(4),
                max_lake_count: Some(0),
                max_lake_area_pct: 12,
                seed: Some(42),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(ok_body["map_params"]["max_island_count"], 4);
    assert_eq!(state.current_map_params().max_island_count, Some(4));
    assert_eq!(ok_body["map_params"]["max_lake_count"], 0);
    assert_eq!(ok_body["map_params"]["max_lake_area_pct"], 12);
    let legacy: AdminRegenerateMapPayload = serde_json::from_value(serde_json::json!({
        "width":250, "height":250, "land_ratio_pct":40, "continent_ratio_pct":80
    })).unwrap();
    assert_eq!(legacy.max_lake_area_pct, 5);
    assert_eq!(state.current_map_params().max_lake_count, Some(0));

    // 2. 大陸割合 100% 時は max_island_count が None に正規化されること
    let (norm_status, norm_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: None,
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 100,
                max_island_count: Some(5),
                max_lake_count: Some(30),
                max_lake_area_pct: 5,
                seed: Some(99),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(norm_status, StatusCode::OK);
    assert!(norm_body["map_params"]["max_island_count"].is_null());
    assert_eq!(state.current_map_params().max_island_count, None);
    assert_eq!(norm_body["map_params"]["max_lake_count"], 30);
    assert_eq!(state.current_map_params().max_lake_count, Some(30));

    // 3. 島または湖の上限が範囲外なら 400 Bad Request になること
    for (max_island_count, max_lake_count, max_lake_area_pct) in [
        (Some(0), None, 5), (Some(31), None, 5), (None, Some(31), 5),
        (None, None, 0), (None, None, 21),
    ] {
        let (err_status, _) = parse(
            admin_regenerate_map(
                ConnectInfo(addr),
                State(state.clone()),
                headers.clone(),
                Json(AdminRegenerateMapPayload {
                    entity_generation: None,
                    width: 250, height: 250,
                    land_ratio_pct: 40,
                    continent_ratio_pct: 80,
                    max_island_count,
                    max_lake_count,
                    max_lake_area_pct,
                    seed: Some(10),
                    require_empty_users: false,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(err_status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn admin_me_returns_user_count_and_regenerate_map_enforces_require_empty_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_empty_guard_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", "adm_empty_guard_tok".parse().unwrap());

    let parse = |resp: Response| async move {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    };

    // 1. 初期状態は user_count == 0
    let (me0_status, me0_body) = parse(
        admin_me(ConnectInfo(addr), State(state.clone()), headers.clone()).await,
    )
    .await;
    assert_eq!(me0_status, StatusCode::OK);
    assert_eq!(me0_body["user_count"], 0);
    let first_generation = me0_body["entity_generation"].as_str().unwrap().to_owned();

    // 2. アカウント0件なら require_empty_users = true で再生成成功
    let (ok0_status, ok0_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(first_generation.clone()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(111),
                require_empty_users: true,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ok0_status, StatusCode::OK);
    assert_eq!(ok0_body["ok"], true);
    assert_eq!(state.current_map_params().seed, 111);

    // 3. ユーザーを1件登録すると admin_me の user_count が 1 になる
    sqlx::query(
        "INSERT INTO users (username, password_hash, ap, created_at) VALUES ('alice', 'hash', 100, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let (me1_status, me1_body) = parse(
        admin_me(ConnectInfo(addr), State(state.clone()), headers.clone()).await,
    )
    .await;
    assert_eq!(me1_status, StatusCode::OK);
    assert_eq!(me1_body["user_count"], 1);

    // 4. ユーザーが存在するとき require_empty_users = true は 409 Conflict で拒否され、データも残存する
    let (conflict_status, _) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: None,
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(222),
                require_empty_users: true,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert_eq!(state.current_map_params().seed, 111);
    let remaining_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(remaining_users, 1);

    // 確認画面を開いた後に他の管理者が再生成済みなら、同じシーズンIDでも新盤面を変更しない。
    let mut events = state.broadcast_tx.subscribe();
    let before_phase = state.current_phase_override();
    let (phase_status, phase_body) = parse(admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { phase: "frozen".into(), entity_generation: Some(first_generation) }),
    ).await).await;
    assert_eq!(phase_status, StatusCode::CONFLICT);
    assert_eq!(phase_body["code"], "entity_generation_mismatch");
    assert_eq!(state.current_phase_override(), before_phase);
    assert_eq!(crate::db::load_setting(&state.pool, "phase_override").await, None);
    let stale_reset = serde_json::from_value(serde_json::json!({
        "width": 250, "height": 250, "land_ratio_pct": 40, "continent_ratio_pct": 80,
        "seed": 222, "require_empty_users": false, "entity_generation": me0_body["entity_generation"],
    })).unwrap();
    let (stale_status, stale_body) = parse(admin_regenerate_map(
        ConnectInfo(addr), State(state.clone()), headers.clone(), Json(stale_reset),
    ).await).await;
    assert_eq!(stale_status, StatusCode::CONFLICT);
    assert_eq!(stale_body["code"], "entity_generation_mismatch");
    assert!(events.try_recv().is_err());
    assert_eq!(state.current_map_params().seed, 111);
    assert_eq!(crate::db::load_map_meta(&state.pool, 1).await.unwrap().unwrap().seed, 111);
    assert_eq!(state.current_entity_generation().await.unwrap(), me1_body["entity_generation"]);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool).await.unwrap(), 1);

    let (phase_status, _) = parse(admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload {
            phase: "frozen".into(),
            entity_generation: Some(me1_body["entity_generation"].as_str().unwrap().to_owned()),
        }),
    ).await).await;
    assert_eq!(phase_status, StatusCode::OK);
    assert_eq!(state.current_phase_override(), Some(SeasonPhase::Frozen));

    // 5. require_empty_users = false ならユーザーが存在しても従来通り再生成成功しユーザーがリセットされる
    let (force_status, force_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers,
            Json(AdminRegenerateMapPayload {
                entity_generation: None,
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(333),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(force_status, StatusCode::OK);
    assert_eq!(force_body["ok"], true);
    assert_eq!(state.current_map_params().seed, 333);
    let after_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(after_users, 0);
}

#[tokio::test]
async fn assimilation_max_distance_admin_validation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 管理者 API バリデーション（0 / 50 は許可、51 は 400）
    state.cache_admin_session(
        "adm_assim_dist_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_assim_dist_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut invalid_rules = crate::board::GameRulesConfig::default();
    invalid_rules.assimilation_max_distance = 51;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(invalid_rules),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut unlimited_rules = crate::board::GameRulesConfig::default();
    unlimited_rules.assimilation_max_distance = 0;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(unlimited_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().assimilation_max_distance, 0);

    let mut max_rules = crate::board::GameRulesConfig::default();
    max_rules.assimilation_max_distance = 50;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(max_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().assimilation_max_distance, 50);
}

#[tokio::test]
async fn retention_requires_the_exact_confirmed_seasons_after_rollover() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 5));
    state.cache_admin_session("retention".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut rules = state.current_game_rules();
    rules.timelapse_retention = 1;
    for sid in 1..=4 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?,1,0,1,5,8,1)")
            .bind(sid).execute(&state.pool).await.unwrap();
    }
    for (ids, status) in [(None, StatusCode::CONFLICT), (Some(""), StatusCode::CONFLICT), (Some("  "), StatusCode::CONFLICT), (Some("1,,2"), StatusCode::BAD_REQUEST), (Some("2,1"), StatusCode::CONFLICT), (Some("3,2,2,1"), StatusCode::CONFLICT), (Some("1, 3,2"), StatusCode::OK)] {
        let mut headers = HeaderMap::new();
        headers.insert("x-admin-token", HeaderValue::from_static("retention"));
        if let Some(ids) = ids {
            headers.insert("x-confirmed-timelapse-ids", HeaderValue::from_static(ids));
        }
        let resp = admin_update_rules_config(
            ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), headers, Json(rules),
        ).await;
        assert_eq!(resp.status(), status);
        let retained: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_archives WHERE retained=1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(retained, if status.is_success() { 1 } else { 4 });
        assert_eq!(state.current_game_rules().timelapse_retention, u32::from(status.is_success()));
    }
}

#[tokio::test]
async fn retention_update_from_another_tab_is_not_reverted_and_survives_next_rollover() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 5));
    state.cache_admin_session("retention_2tab".into(), "admin".into(), Utc::now().timestamp() + 3600).await;

    // 初期状態: 保持上限 3、既存アーカイブは 2 件（直ちに削除される対象がない状態）
    let mut initial_rules = state.current_game_rules();
    initial_rules.timelapse_retention = 3;
    *state.game_rules.write() = initial_rules;
    for sid in 1..=2 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(sid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // タブA: 日程セクションから保持上限を 3 -> 10 に引き上げて保存
    let mut tab_a_rules = initial_rules;
    tab_a_rules.timelapse_retention = 10;
    let mut headers_a = HeaderMap::new();
    headers_a.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_a.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_a = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_a,
        Json(tab_a_rules),
    )
    .await;
    assert_eq!(resp_a.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // タブB (1): 古い取得値 (timelapse_retention = 3) のまま日程以外を保存しても保持上限は 10 のまま維持される
    let mut tab_b_other = initial_rules;
    tab_b_other.max_layers = 8;
    let mut headers_b_other = HeaderMap::new();
    headers_b_other.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_b_other.insert("x-preserve-timelapse-retention", HeaderValue::from_static("1"));
    let resp_b_other = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_b_other,
        Json(tab_b_other),
    )
    .await;
    assert_eq!(resp_b_other.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 8);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // タブB (2): 古い取得値 (3) のまま日程セクションを保存すると直ちに削除対象がなくても 409 で競合拒否される
    let mut tab_b_schedule = initial_rules;
    tab_b_schedule.season_start_hour = 21;
    let mut headers_b_schedule = HeaderMap::new();
    headers_b_schedule.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_b_schedule.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_b_schedule = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_b_schedule,
        Json(tab_b_schedule),
    )
    .await;
    assert_eq!(resp_b_schedule.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 次のシーズン切替を 2 回経てアーカイブが 4 件になっても、保持上限 10 が維持されているため古い録画が消えない
    let rules_after = state.current_game_rules();
    for (sid, cycle) in [(3i64, 3i64), (4i64, 4i64)] {
        sqlx::query(
            "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (?, 0, 10, 10, X'1f8b', 0, NULL, '2026-12-16T00:00:00Z')",
        )
        .bind(sid)
        .execute(&state.pool)
        .await
        .unwrap();
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::archive_timelapse_in_tx(&mut tx, sid, cycle, rules_after)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let retained_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT season_id FROM timelapse_archives WHERE retained = 1 ORDER BY season_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(retained_ids, vec![1, 2, 3, 4]);
}

#[tokio::test]
async fn disabling_recolor_penalties_resets_idle_users_on_both_settings_routes() {
    use crate::auth::{AdaptiveRateLimitResult::{Allowed, RejectedNormal, RejectedStrict}, AdaptiveRateLimiter};
    use std::time::{Duration, Instant};

    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let mut st = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    st.recolor_limiter = AdaptiveRateLimiter::new_for_test(8.0, 8.0, 2.0, 1.0, Duration::from_secs(300));
    st.game_rules.write().recolor_penalty_threshold = 2;
    let state = Arc::new(st);
    let token = crate::auth::generate_session_token();
    state.cache_admin_session(token.clone(), state.config.admin_id.clone(), Utc::now().timestamp() + 3600).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_str(&token).unwrap());
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for bulk in [false, true] {
        let now = Instant::now();
        let attempt = |key: &str, offset| {
            let rules = state.current_game_rules();
            state.recolor_limiter.check_and_consume_at(
                key, rules.recolor_penalty_threshold, Duration::from_secs(600),
                now + Duration::from_secs(offset),
            )
        };
        let partial = format!("partial-{bulk}");
        let active = format!("active-{bulk}");
        assert_eq!(attempt(&partial, 0), Allowed);
        assert_eq!(attempt(&active, 0), Allowed);
        assert_eq!(attempt(&active, 0), Allowed);
        assert_eq!(attempt(&active, 0), RejectedStrict);

        // 無効期間には操作せず、再度有効にする。
        for threshold in [0, 2] {
            let mut rules = state.current_game_rules();
            rules.recolor_penalty_threshold = threshold;
            let response = if bulk {
                admin_update_all_config(
                    ConnectInfo(addr), State(state.clone()), headers.clone(),
                    Json(AdminUpdateAllConfigPayload {
                        ap_config: state.current_ap_config(),
                        cost_config: state.current_cost_config(),
                        game_rules: rules,
                        ap_config_patch: None,
                        cost_config_patch: None,
                        game_rules_patch: None,
                    }),
                ).await
            } else {
                admin_update_rules_config(
                    ConnectInfo(addr), State(state.clone()), headers.clone(), Json(rules),
                ).await
            };
            assert_eq!(response.status(), StatusCode::OK);
        }
        // 無効化自体では通常の操作枠を補充しない。
        assert_eq!(attempt(&active, 0), RejectedNormal);
        for key in [&partial, &active] {
            assert_eq!(attempt(key, 1), Allowed);
            assert_eq!(attempt(key, 1), Allowed);
            assert_eq!(attempt(key, 1), RejectedStrict);
        }
    }
}

#[tokio::test]
async fn admin_update_rules_config_rejects_zero_initial_core_quota_and_accepts_one() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_core_quota_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_core_quota_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut zero_rules = crate::board::GameRulesConfig::default();
    zero_rules.initial_core_quota = 0;
    let zero_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(zero_rules),
    )
    .await;
    assert_eq!(zero_resp.status(), StatusCode::BAD_REQUEST);

    let mut min_rules = crate::board::GameRulesConfig::default();
    min_rules.initial_core_quota = 1;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(min_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().initial_core_quota, 1);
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
async fn admin_update_rules_config_validates_encirclement_capture_ticks() {
    let mut rules = crate::board::GameRulesConfig::default();
    assert_eq!(rules.encirclement_capture_ticks, 10);
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 0;
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 100;
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 101;
    assert!(rules.validate().is_err());
}

#[tokio::test]
async fn admin_update_rules_config_rejects_max_layers_overflowing_cost_config() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 30層では妥当だが100層では 65,535 AP を超過するコスト設定
    *state.cost_config.write() = crate::board::CostConfig {
        claim_cost: 20,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 40.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1.0,
        ..Default::default()
    };

    state.cache_admin_session(
        "adm_cost_layers_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(
        "x-admin-token",
        HeaderValue::from_static("adm_cost_layers_tok"),
    );
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 100層への引き上げは現在のコスト設定で上限超過するため拒否される
    let mut over_rules = crate::board::GameRulesConfig::default();
    over_rules.max_layers = crate::board::MAX_LAYERS_LIMIT;
    let bad_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(over_rules),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_game_rules().max_layers, crate::board::MAX_LAYERS);

    // コスト設定が耐えられる30層以内でのルール更新は許可される
    let mut ok_rules = crate::board::GameRulesConfig::default();
    ok_rules.max_layers = 30;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(ok_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 30);
}

#[tokio::test]
async fn admin_update_rules_config_allows_unrelated_update_for_legacy_cost_at_83_layers_and_rejects_raise_or_cost_save() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 旧上限（999マス）では 83 層で妥当だが、海越え上限（1,998マス）では 83 層で 65,630 AP > 65,535 AP となるコスト設定
    let legacy_cost = crate::board::CostConfig {
        claim_cost: 50,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 11.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..Default::default()
    };
    assert!(legacy_cost.validate_legacy_persisted().is_ok());
    assert!(legacy_cost.validate_legacy_for_max_layers(83).is_ok());
    assert!(legacy_cost.validate_for_max_layers(83).is_err());

    *state.cost_config.write() = legacy_cost;
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = 83;
    }

    state
        .cache_admin_session(
            "adm_legacy_cost_83_tok".to_string(),
            "admin".to_string(),
            Utc::now().timestamp() + 3600,
        )
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(
        "x-admin-token",
        HeaderValue::from_static("adm_legacy_cost_83_tok"),
    );
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();

    // 1. 最大層数(83)を変えない無関係なルール更新は成功すること
    let mut unrelated_rules = state.current_game_rules();
    unrelated_rules.initial_core_quota = 250;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(unrelated_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 83);
    assert_eq!(state.current_game_rules().initial_core_quota, 250);

    // 2. 最大層数の引き上げ(83 -> 84)は新基準で拒否されること
    let mut raised_rules = state.current_game_rules();
    raised_rules.max_layers = 84;
    let raise_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(raised_rules),
    )
    .await;
    assert_eq!(raise_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_game_rules().max_layers, 83);

    // 3. 新基準を超えるコスト設定の新規保存・再保存は拒否されること
    let cost_resp = admin_update_cost_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminConfigUpdate { config: legacy_cost, patch: None }),
    )
    .await;
    assert_eq!(cost_resp.status(), StatusCode::BAD_REQUEST);

    // 4. 一括保存でコスト未編集（空パッチ）なら AP・外交の変更は成功すること
    let orig_ap = state.current_ap_config();
    let orig_rules = state.current_game_rules();
    let mut next_ap = orig_ap;
    next_ap.max_ap = orig_ap.max_ap - 10;
    let mut next_rules = orig_rules;
    next_rules.ceasefire_duration_ticks = orig_rules.ceasefire_duration_ticks + 5;
    let mut ap_changes = serde_json::Map::new();
    ap_changes.insert("max_ap".to_string(), serde_json::json!(next_ap.max_ap));
    let mut ap_base = serde_json::Map::new();
    ap_base.insert("max_ap".to_string(), serde_json::json!(orig_ap.max_ap));
    let mut rules_changes = serde_json::Map::new();
    rules_changes.insert(
        "ceasefire_duration_ticks".to_string(),
        serde_json::json!(next_rules.ceasefire_duration_ticks),
    );
    let mut rules_base = serde_json::Map::new();
    rules_base.insert(
        "ceasefire_duration_ticks".to_string(),
        serde_json::json!(orig_rules.ceasefire_duration_ticks),
    );
    let all_ok = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: next_ap,
            cost_config: legacy_cost,
            game_rules: next_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: ap_changes,
                base: ap_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: rules_changes,
                base: rules_base,
            }),
        }),
    )
    .await;
    assert_eq!(all_ok.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().max_ap, next_ap.max_ap);
    assert_eq!(
        state.current_game_rules().ceasefire_duration_ticks,
        next_rules.ceasefire_duration_ticks
    );
    assert_eq!(state.current_cost_config(), legacy_cost);

    // 5. 一括保存で実際のコスト変更を含む場合は拒否され、AP・ルールも部分適用されないこと
    let saved_ap = state.current_ap_config();
    let saved_rules = state.current_game_rules();
    let mut reject_ap = saved_ap;
    reject_ap.max_ap = saved_ap.max_ap - 20;
    let mut bad_cost_changes = serde_json::Map::new();
    bad_cost_changes.insert("claim_cost".to_string(), serde_json::json!(51));
    let mut bad_cost_base = serde_json::Map::new();
    bad_cost_base.insert("claim_cost".to_string(), serde_json::json!(50));
    let mut rej_ap_changes = serde_json::Map::new();
    rej_ap_changes.insert("max_ap".to_string(), serde_json::json!(reject_ap.max_ap));
    let mut rej_ap_base = serde_json::Map::new();
    rej_ap_base.insert("max_ap".to_string(), serde_json::json!(saved_ap.max_ap));
    let all_cost_rej = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: reject_ap,
            cost_config: legacy_cost,
            game_rules: saved_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: rej_ap_changes.clone(),
                base: rej_ap_base.clone(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: bad_cost_changes,
                base: bad_cost_base,
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
        }),
    )
    .await;
    assert_eq!(all_cost_rej.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config().max_ap, saved_ap.max_ap);
    assert_eq!(state.current_cost_config(), legacy_cost);

    // 6. 一括保存でコスト未編集でも層数引き上げ(83 -> 84)は拒否され、AP も部分適用されないこと
    let mut raise_changes = serde_json::Map::new();
    raise_changes.insert("max_layers".to_string(), serde_json::json!(84));
    let mut raise_base = serde_json::Map::new();
    raise_base.insert("max_layers".to_string(), serde_json::json!(83));
    let all_raise_rej = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: reject_ap,
            cost_config: legacy_cost,
            game_rules: saved_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: rej_ap_changes,
                base: rej_ap_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: raise_changes,
                base: raise_base,
            }),
        }),
    )
    .await;
    assert_eq!(all_raise_rej.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config().max_ap, saved_ap.max_ap);
    assert_eq!(state.current_game_rules().max_layers, 83);
}

#[tokio::test]
async fn admin_update_rules_config_disabling_encirclement_clears_state_and_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    for y in 7..=9usize {
        for x in 6..=8usize {
            let idx = board.idx(x, y);
            if x == 7 && y == 8 {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
            }
        }
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at)
         VALUES (1, 1, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let idx1 = board.idx(7, 8);
    board.cell_encirclement.insert(
        idx1,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );
    board.record_encirclement_cleared(board.idx(1, 1));
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let ip: SocketAddr = "198.51.100.78:12345".parse().unwrap();

    // キャッシュを温める
    let resp_before = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_before.status(), StatusCode::OK);
    let body_before = axum::body::to_bytes(resp_before.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_before: serde_json::Value = serde_json::from_slice(&body_before).unwrap();
    assert_eq!(json_before["cells"], serde_json::json!([[idx1, 2, 3]]));

    // 包囲陥落のみ無効化しても補給切れ消滅が有効なら経過カウントは保持される
    let mut enc_only_off = state.current_game_rules();
    enc_only_off.encirclement_capture_ticks = 0;
    apply_rules_config_change_at(&state, enc_only_off, chrono::Utc::now())
        .await
        .unwrap();
    assert!(!state.board.read().cell_encirclement.is_empty());

    // 包囲陥落と補給切れ消滅を両方無効化（0）するとメモリ・DB・キャッシュすべて即時クリアされる
    let mut next_rules = state.current_game_rules();
    next_rules.encirclement_capture_ticks = 0;
    next_rules.supply_cut_abandon_ticks = 0;
    apply_rules_config_change_at(&state, next_rules, chrono::Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert!(b.cell_encirclement.is_empty());
        assert!(b.take_encirclement_cleared_cells().is_empty());
    }
    let db_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(db_count, 0);

    let resp_after = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_after.status(), StatusCode::OK);
    let body_after = axum::body::to_bytes(resp_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_after: serde_json::Value = serde_json::from_slice(&body_after).unwrap();
    assert_eq!(json_after["cells"], serde_json::json!([]));
}

#[tokio::test]
async fn admin_update_game_title_persists_broadcasts_and_validates() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 初期値はデフォルト「勢力図」
    let status_resp = season_status(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    let status_bytes = axum::body::to_bytes(status_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_json: serde_json::Value = serde_json::from_slice(&status_bytes).unwrap();
    assert_eq!(status_json["game_title"], "勢力図");

    // 未認証は 401
    let unauth_resp = admin_update_game_title(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminUpdateGameTitlePayload {
            game_title: "別タイトル".into(),
            expected_game_title: None,
        }),
    )
    .await;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 管理者セッションを用意
    let admin_token = "tok_admin_game_title";
    let now_str = Utc::now().to_rfc3339();
    let exp_str = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))",
    )
    .bind(hash_session_token(admin_token))
    .bind(&now_str)
    .bind(&exp_str)
    .execute(&state.pool)
    .await
    .unwrap();
    let mut admin_headers = HeaderMap::new();
    admin_headers.insert(
        HeaderName::from_static("x-admin-token"),
        HeaderValue::from_static(admin_token),
    );

    // 空文字・文字数超過・制御文字は 400
    for bad in ["   ", &"あ".repeat(33), "改行\n禁止"] {
        let bad_resp = admin_update_game_title(
            ConnectInfo(addr),
            State(state.clone()),
            admin_headers.clone(),
            Json(AdminUpdateGameTitlePayload {
                game_title: bad.into(),
                expected_game_title: None,
            }),
        )
        .await;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 正常更新: DB永続化・AppState・APIレスポンス・WSブロードキャストを確認
    let mut rx = state.broadcast_tx.subscribe();
    let ok_resp = admin_update_game_title(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdateGameTitlePayload {
            game_title: "  勢力戦記 2026  ".into(),
            expected_game_title: Some("勢力図".into()),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_bytes = axum::body::to_bytes(ok_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_bytes).unwrap();
    assert_eq!(ok_json["game_title"], "勢力戦記 2026");
    assert_eq!(state.current_game_title(), "勢力戦記 2026");
    assert_eq!(
        crate::db::load_game_title(&state.pool).await.unwrap(),
        "勢力戦記 2026"
    );

    // WS イベント検証（フレーム先頭 1 バイトは opcode）
    let frame = rx.try_recv().expect("WS broadcast expected");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "game_title_updated");
    assert_eq!(ev["game_title"], "勢力戦記 2026");

    // 別画面の変更を巻き戻さず、同じ内容の再送は成功として扱う。
    for (title, expected_status) in [
        ("古い画面から変更", StatusCode::CONFLICT),
        (" 勢力戦記 2026 ", StatusCode::OK),
    ] {
        let resp = admin_update_game_title(
            ConnectInfo(addr),
            State(state.clone()),
            admin_headers.clone(),
            Json(AdminUpdateGameTitlePayload {
                game_title: title.into(),
                expected_game_title: Some("勢力図".into()),
            }),
        )
        .await;
        assert_eq!(resp.status(), expected_status);
        assert_eq!(state.current_game_title(), "勢力戦記 2026");
        assert_eq!(
            crate::db::load_game_title(&state.pool).await.unwrap(),
            "勢力戦記 2026"
        );
        assert!(rx.try_recv().is_err());
    }
    let legacy: AdminUpdateGameTitlePayload =
        serde_json::from_str(r#"{"game_title":"旧形式"}"#).unwrap();
    assert_eq!(legacy.expected_game_title, None);

    // season_status / admin_me にも反映される
    let status_after_resp =
        season_status(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let status_after_bytes = axum::body::to_bytes(status_after_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_after: serde_json::Value = serde_json::from_slice(&status_after_bytes).unwrap();
    assert_eq!(status_after["game_title"], "勢力戦記 2026");
    let admin_after_resp =
        admin_me(ConnectInfo(addr), State(state.clone()), admin_headers).await;
    let admin_after_bytes = axum::body::to_bytes(admin_after_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let admin_after: serde_json::Value = serde_json::from_slice(&admin_after_bytes).unwrap();
    assert_eq!(admin_after["game_title"], "勢力戦記 2026");
}

#[test]
fn admin_regenerate_map_payload_requires_dimensions() {
    // width + height 指定
    let p1: admin::AdminRegenerateMapPayload = serde_json::from_str(
        r#"{"width":1000,"height":500,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    )
    .expect("width/height payload should deserialize");
    assert_eq!(p1.width, 1000);
    assert_eq!(p1.height, 500);

    assert!(serde_json::from_str::<admin::AdminRegenerateMapPayload>(
        r#"{"size":250,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    ).is_err());

    // width / size 両方欠落時はエラー
    let err = serde_json::from_str::<admin::AdminRegenerateMapPayload>(
        r#"{"height":500,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    );
    assert!(err.is_err());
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
async fn admin_update_all_config_is_atomic_and_preserves_ap_settings_and_logs_on_rejection() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let uid = insert_test_user(&state.pool, "atomic_user", "tok_atomic").await;
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    state
        .cache_admin_session("adm_all_cfg".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_cfg"));

    let orig_ap = state.current_ap_config();
    let orig_cost = state.current_cost_config();
    let orig_rules = state.current_game_rules();

    // 1) AP上限引き下げ(100 -> 40)を含む一括保存だが、ルールが全周期フレーム上限超過で拒否されるケース
    let mut lower_ap = orig_ap;
    lower_ap.max_ap = 40;
    lower_ap.initial_ap = 40;
    lower_ap.refill_min = 5;
    lower_ap.refill_max = 10;

    let mut changed_cost = orig_cost;
    changed_cost.claim_cost = orig_cost.claim_cost + 1;

    let mut invalid_rules = orig_rules;
    invalid_rules.season_origin_month = 202602;
    invalid_rules.season_months = 16;
    invalid_rules.season_start_day = 1;
    invalid_rules.tick_interval_minutes = 7;

    let rej_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: lower_ap,
            cost_config: changed_cost,
            game_rules: invalid_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(rej_resp.status(), StatusCode::BAD_REQUEST);

    // 拒否時は AP 残高・設定・ログが一切変わっていないこと
    let user_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap, 100);
    assert_eq!(state.current_ap_config(), orig_ap);
    assert_eq!(state.current_cost_config(), orig_cost);
    assert_eq!(state.current_game_rules(), orig_rules);
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(log_cnt, 0);

    // 2) 正常な一括保存は AP 切り詰め・設定・ログを 1 回でまとめて確定すること
    let mut valid_rules = orig_rules;
    valid_rules.max_ticks = 250;
    let ok_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: lower_ap,
            cost_config: changed_cost,
            game_rules: valid_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);

    let user_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap_after, 40);
    assert_eq!(state.current_ap_config(), lower_ap);
    assert_eq!(state.current_cost_config(), changed_cost);
    assert_eq!(state.current_game_rules().max_ticks, 250);
    let log_cnt_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(log_cnt_after >= 3);
}

#[tokio::test]
async fn admin_update_rules_config_patch_preserves_unrelated_fields_and_detects_conflicts() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_patch_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_patch_tok"));

    let orig = state.current_game_rules();

    // 1) 別タブが日程と領土ルールを変更して保存
    let updated_max_layers = if orig.max_layers == 10 { 12 } else { 10 };
    let mut tab_b_rules = orig;
    tab_b_rules.season_start_day = 20;
    tab_b_rules.max_layers = updated_max_layers;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(tab_b_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2) タブAが外交設定（停戦期間）だけの差分パッチを送信 -> 日程・領土ルールは巻き戻らない
    let mut changes = serde_json::Map::new();
    changes.insert("ceasefire_duration_ticks".into(), serde_json::json!(15));
    let mut base = serde_json::Map::new();
    base.insert(
        "ceasefire_duration_ticks".into(),
        serde_json::json!(orig.ceasefire_duration_ticks),
    );
    let patch_resp = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload { changes, base })),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let after_diplomacy = state.current_game_rules();
    assert_eq!(after_diplomacy.ceasefire_duration_ticks, 15);
    assert_eq!(after_diplomacy.season_start_day, 20, "別タブで保存した日程が維持されるべきです");
    assert_eq!(after_diplomacy.max_layers, updated_max_layers, "別タブで保存した領土ルールが維持されるべきです");

    // 3) 同じ項目 (max_layers) を旧値ベースで変更しようとすると 409 Conflict で競合検知されること
    let mut conflict_changes = serde_json::Map::new();
    conflict_changes.insert("max_layers".into(), serde_json::json!(8));
    let mut conflict_base = serde_json::Map::new();
    conflict_base.insert("max_layers".into(), serde_json::json!(orig.max_layers));
    let conflict_resp = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: conflict_changes,
            base: conflict_base,
        })),
    )
    .await;
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let conflict_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(conflict_json["code"], "config_conflict");
    assert_eq!(state.current_game_rules().max_layers, updated_max_layers);
}

#[tokio::test]
async fn admin_update_all_config_persists_max_ticks_auto_across_restart_and_next_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_all_auto".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_auto"));

    let cur_cycle = state.current_cycle_id();
    let next_cycle = cur_cycle + 1;
    let cur_cal_max = state.current_schedule().max_ticks(cur_cycle);

    // 1) 暦追従 -> 固定 (一括保存)
    let mut fixed_rules = state.current_game_rules();
    fixed_rules.max_ticks = 300;
    let resp1 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: fixed_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, 300);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded1 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded1.max_ticks, 300);
    assert_eq!(reloaded1.max_ticks_auto, Some(false));
    assert!(!reloaded1.is_max_ticks_auto_for_cycle(next_cycle));

    // 2) 固定 -> 標準 (一括保存で現行サイクルの暦上限へ戻す -> max_ticks_auto = Some(true))
    let mut std_rules = state.current_game_rules();
    std_rules.max_ticks = cur_cal_max;
    let resp2 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: std_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded2 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded2.max_ticks_auto, Some(true));
    assert!(reloaded2.is_max_ticks_auto_for_cycle(next_cycle));

    // 3) 固定値が暦上限と一致する場合: 間隔変更で暦上限が変わった後に、変更前の暦上限を明示固定で一括保存しても
    //    固定のまま維持され、再起動後・次シーズン切替後も暦追従へ化けない
    let mut explicit_headers = adm_headers.clone();
    explicit_headers.insert("x-explicit-max-ticks", HeaderValue::from_static("1"));
    let mut fixed_at_cal = state.current_game_rules();
    fixed_at_cal.tick_interval_minutes = 60;
    // 変更前と同じ max_ticks (cur_cal_max) を明示固定で一括保存
    let resp3 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        explicit_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: fixed_at_cal,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded3 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded3.max_ticks, cur_cal_max);
    assert_eq!(reloaded3.max_ticks_auto, Some(false));

    // 固定値が新暦上限と一致する状態を作ってから、日程だけ一括保存しても固定(false)が維持される
    let cur_cal_after = state.current_schedule().max_ticks(cur_cycle);
    {
        let mut g = state.game_rules.write();
        g.max_ticks = cur_cal_after;
        g.max_ticks_auto = Some(false);
    }
    let mut sched_only = state.current_game_rules();
    sched_only.tick_interval_minutes = 30;
    let resp4 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: sched_only,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_after);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded4 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded4.max_ticks, cur_cal_after);
    assert_eq!(reloaded4.max_ticks_auto, Some(false));
    assert!(!reloaded4.is_max_ticks_auto_for_cycle(next_cycle));
}

#[tokio::test]
async fn admin_reset_max_ticks_auto_switches_same_fixed_value_to_calendar_follow_on_single_and_all_save() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let cur_cycle = state.current_cycle_id();
    let cur_cal_max = state.current_schedule().max_ticks(cur_cycle);
    // 28/29/30/31日の差で暦上限が変わる次サイクルを選ぶ
    let next_cycle = (cur_cycle + 1..=cur_cycle + 12)
        .find(|&cid| state.current_schedule().max_ticks(cid) != cur_cal_max)
        .expect("暦上限が異なる次期が存在する");
    let next_cal_max = state.current_schedule().max_ticks(next_cycle);

    {
        let mut g = state.game_rules.write();
        g.max_ticks = cur_cal_max;
        g.max_ticks_auto = Some(false);
    }

    state
        .cache_admin_session(
            "adm_reset_auto_tok".to_string(),
            "admin".to_string(),
            Utc::now().timestamp() + 3600,
        )
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_reset_auto_tok"));
    let addr: SocketAddr = "127.0.0.1:12352".parse().unwrap();

    // 1) 無関係な保存（reset ヘッダーなし）だけでは今期の標準値と同じ固定値は固定(false)のまま
    let mut same_explicit_headers = adm_headers.clone();
    same_explicit_headers.insert("x-explicit-max-ticks", HeaderValue::from_static("1"));
    let resp_keep_fixed = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        same_explicit_headers,
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: serde_json::Map::new(),
        })),
    )
    .await;
    assert_eq!(resp_keep_fixed.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));

    // 2) 単独保存で reset ヘッダーあり: 今期の標準値と同じ固定値でも暦追従(true)へ切り替わり永続化される
    let mut reset_headers = adm_headers.clone();
    reset_headers.insert("x-reset-max-ticks-auto", HeaderValue::from_static("1"));
    let resp_single = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: serde_json::Map::new(),
        })),
    )
    .await;
    assert_eq!(resp_single.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded_single = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded_single.max_ticks_auto, Some(true));
    assert_eq!(reloaded_single.for_cycle(cur_cycle, next_cycle).max_ticks, next_cal_max);

    // 3) 再び同じ値で固定(false)に戻してから、一括保存で reset ヘッダーあり -> 暦追従(true)へ切り替わり次期へ追従
    {
        let mut g = state.game_rules.write();
        g.max_ticks = cur_cal_max;
        g.max_ticks_auto = Some(false);
    }
    let resp_all = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
        }),
    )
    .await;
    assert_eq!(resp_all.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded_all = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded_all.max_ticks_auto, Some(true));
    assert_eq!(reloaded_all.for_cycle(cur_cycle, next_cycle).max_ticks, next_cal_max);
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

#[tokio::test]
async fn admin_individual_config_patches_merge_at_save_and_reject_conflicts() {
    let (state, headers, addr) = setup_phase_admin().await;
    let uid = insert_test_user(&state.pool, "config_user", "config_user_session").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(uid).execute(&state.pool).await.unwrap();
    state.ap_config.write().max_ap = 200;
    state.cost_config.write().claim_cost = 2;

    // 古い画面で別項目だけを変更した。ブラウザは 2.0 や 1.0 を整数として送る。
    let mut ap = serde_json::to_value(state.current_ap_config()).unwrap();
    ap["max_ap"] = 100.into();
    ap["endgame_ap_multiplier"] = 3.into();
    ap["patch"] = serde_json::json!({
        "base": {"endgame_ap_multiplier": 2}, "changes": {"endgame_ap_multiplier": 3}
    });
    let mut cost = serde_json::to_value(state.current_cost_config()).unwrap();
    cost["claim_cost"] = 1.into();
    cost["core_distance_rate"] = 0.into();
    cost["patch"] = serde_json::json!({
        "base": {"core_distance_rate": 1}, "changes": {"core_distance_rate": 0}
    });
    let save_ap = |body| admin_update_ap_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    let save_cost = |body| admin_update_cost_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::OK);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::OK);
    let saved_ap = state.current_ap_config();
    let saved_cost = state.current_cost_config();
    assert_eq!(saved_ap.max_ap, 200);
    assert_eq!(saved_ap.endgame_ap_multiplier, 3.0);
    assert_eq!(saved_cost.claim_cost, 2);
    assert_eq!(saved_cost.core_distance_rate, 0.0);
    let balance: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid).fetch_one(&state.pool).await.unwrap();
    assert_eq!(balance, 180);

    // 同じ値への再送は成功し、別の値への変更は編集元が古ければ拒否する。
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::OK);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::OK);
    ap["patch"]["changes"]["endgame_ap_multiplier"] = 4.into();
    cost["patch"]["changes"]["core_distance_rate"] = 2.into();
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::CONFLICT);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::CONFLICT);
    ap["patch"] = serde_json::json!({"base": {}, "changes": {"max_ap": 100}});
    cost["patch"] = serde_json::json!({"base": {"claim_cost": 2}, "changes": {"claim_cost": 0}});
    assert_eq!(save_ap(ap).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(save_cost(cost).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config(), saved_ap);
    assert_eq!(state.current_cost_config(), saved_cost);
    assert_eq!(crate::db::load_ap_config(&state.pool).await.unwrap(), saved_ap);
    assert_eq!(crate::db::load_cost_config(&state.pool).await.unwrap(), saved_cost);

    // 差分を付けない旧形式では従来どおり全項目を反映する。
    let mut full_ap = serde_json::to_value(saved_ap).unwrap();
    full_ap["refill_min"] = 0.into();
    let mut full_cost = serde_json::to_value(saved_cost).unwrap();
    full_cost["claim_cost"] = 3.into();
    assert_eq!(save_ap(full_ap).await.status(), StatusCode::OK);
    assert_eq!(save_cost(full_cost).await.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().refill_min, 0);
    assert_eq!(state.current_cost_config().claim_cost, 3);
}

#[tokio::test]
async fn admin_update_all_config_preserves_unmodified_ap_and_cost_and_rejects_same_field_conflict() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_all_patch".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_patch"));

    let stale_ap = state.current_ap_config();
    let stale_cost = state.current_cost_config();
    let stale_rules = state.current_game_rules();

    // 1) 別タブが AP 上限を 200 へ引き上げ、ユーザーが 180 AP を保有している状態にする
    let mut latest_ap = stale_ap;
    latest_ap.max_ap = 200;
    *state.ap_config.write() = latest_ap;
    let uid = insert_test_user(&state.pool, "rich_ap_user", "rich_tok").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 2) 古い画面から無関係なルール項目 (ceasefire_duration_ticks) だけを一括保存 -> 最新 AP 上限 200 と残高 180 が維持される
    let mut rule_changes = serde_json::Map::new();
    rule_changes.insert("ceasefire_duration_ticks".into(), serde_json::json!(12));
    let mut rule_base = serde_json::Map::new();
    rule_base.insert(
        "ceasefire_duration_ticks".into(),
        serde_json::json!(stale_rules.ceasefire_duration_ticks),
    );
    let ok_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: stale_ap,
            cost_config: stale_cost,
            game_rules: stale_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: rule_changes,
                base: rule_base,
            }),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().max_ap, 200, "最新の AP 上限が維持されるべきです");
    let user_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap_after, 180, "ユーザーの AP 残高が旧上限でクランプされてはいけません");
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 12);

    // 3) 同一項目 (max_ap) を旧値ベースで変更しようとすると 409 Conflict で拒否され、他項目も一切変更されない
    let mut ap_conflict_changes = serde_json::Map::new();
    ap_conflict_changes.insert("max_ap".into(), serde_json::json!(150));
    let mut ap_conflict_base = serde_json::Map::new();
    ap_conflict_base.insert("max_ap".into(), serde_json::json!(stale_ap.max_ap));
    let mut cost_changes = serde_json::Map::new();
    cost_changes.insert("claim_cost".into(), serde_json::json!(stale_cost.claim_cost + 1));
    let mut cost_base = serde_json::Map::new();
    cost_base.insert("claim_cost".into(), serde_json::json!(stale_cost.claim_cost));
    let conflict_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: stale_ap,
            cost_config: stale_cost,
            game_rules: stale_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: ap_conflict_changes,
                base: ap_conflict_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: cost_changes,
                base: cost_base,
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
        }),
    )
    .await;
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "config_conflict");
    assert_eq!(state.current_ap_config().max_ap, 200);
    assert_eq!(state.current_cost_config().claim_cost, stale_cost.claim_cost);
}

#[tokio::test]
async fn admin_update_all_config_protects_timelapse_retention_against_stale_full_save_through_next_archive() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        5,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let exp = Utc::now().timestamp() + 3600;
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(hash_session_token("all_retention_tok"))
        .bind(crate::db::now_rfc3339())
        .bind(exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state
        .cache_admin_session("all_retention_tok".into(), "admin".into(), exp)
        .await;

    // 初期状態: 保持上限 3、既存アーカイブ 2 件（即時の削除対象は 0 件）
    let mut stale_rules = state.current_game_rules();
    stale_rules.timelapse_retention = 3;
    *state.game_rules.write() = stale_rules;
    for sid in 1..=2 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(sid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 別タブで保持上限を 3 -> 10 に引き上げ
    let mut updated_rules = stale_rules;
    updated_rules.timelapse_retention = 10;
    let mut hdr_a = HeaderMap::new();
    hdr_a.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_a.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_a = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_a,
        Json(updated_rules),
    )
    .await;
    assert_eq!(resp_a.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    let ap_cfg = state.current_ap_config();
    let cost_cfg = state.current_cost_config();

    // 1) 全量保存 (game_rules_patch=None) でヘッダ照合なしに旧値 3 を送ると 409 で拒否され、10 が維持される
    let mut stale_full_rules = stale_rules;
    stale_full_rules.ceasefire_duration_ticks = 9;
    let mut hdr_no_guard = HeaderMap::new();
    hdr_no_guard.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    let resp_no_guard = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_no_guard,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp_no_guard.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 2) 全量保存で古い X-Expected-Timelapse-Retention: 3 を付けても 409 で拒否され、10 が維持される
    let mut hdr_stale_expected = HeaderMap::new();
    hdr_stale_expected.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_stale_expected.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_stale_expected = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_stale_expected,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp_stale_expected.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 3) X-Preserve-Timelapse-Retention: 1 付きなら全量保存でも他項目を反映しつつ保持上限 10 を維持する
    let mut hdr_preserve = HeaderMap::new();
    hdr_preserve.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_preserve.insert("x-preserve-timelapse-retention", HeaderValue::from_static("1"));
    let resp_preserve = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_preserve,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
        }),
    )
    .await;
    assert_eq!(resp_preserve.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 9);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 4) 次シーズンのアーカイブ追加（計4件 > 旧上限3）でも、最新上限 10 が維持されているため古いアーカイブが消えない
    let retention = state.current_game_rules().timelapse_retention;
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    for (sid, cycle) in [(3i64, 3i64), (4i64, 4i64)] {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(cycle)
            .execute(&mut *tx)
            .await
            .unwrap();
        let expired = crate::db::apply_timelapse_retention(&mut tx, retention)
            .await
            .unwrap();
        assert!(expired.is_empty(), "最新上限 10 のため削除されてはいけません");
    }
    tx.commit().await.unwrap();
    let archive_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_archives")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(archive_count, 4);
}

#[tokio::test]
async fn admin_update_point_unit_and_max_development_and_grant_cd_clamps() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(17);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 1;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    board.set_development_in_place(10, 10, 40);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("pt_unit_tok"))
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ap_grant_cooldown_ticks, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 1, 1, 8, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut admin_headers = HeaderMap::new();
    admin_headers.insert("x-admin-token", HeaderValue::from_static("pt_unit_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut rx = state.broadcast_tx.subscribe();
    let mut diff_rx = state.broadcast_diff_tx.subscribe();

    // 1) point_unit 更新・バリデーション・競合確認
    let bad = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "   ".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let ok = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "G".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(state.current_point_unit(), "G");
    let conflict = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "PT".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let mut saw_unit_ev = false;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "point_unit_updated" {
                assert_eq!(ev["point_unit"], "G");
                saw_unit_ev = true;
            }
        }
    }
    assert!(saw_unit_ev);

    // season_status / admin_me に反映される
    let me_resp = admin_me(ConnectInfo(addr), State(state.clone()), admin_headers.clone()).await;
    let me_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(me_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(me_json["point_unit"], "G");

    // 2) max_development と point_ap_grant_cooldown_ticks の引き下げが盤面・DB・CDへ即時反映される
    let mut next_rules = state.current_game_rules();
    next_rules.max_development = 3;
    next_rules.point_ap_grant_cooldown_ticks = 3;
    let rules_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers,
        Json(next_rules),
    )
    .await;
    assert_eq!(rules_resp.status(), StatusCode::OK);
    assert_eq!(state.board.read().development_at(10, 10), 3);

    let cd: i64 =
        sqlx::query_scalar("SELECT ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cd, 3);

    let (restored, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.development_at(10, 10), 3);

    let mut saw_dev_clamp = false;
    while let Ok(frame) = diff_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_DEV_DIFF) {
            assert_eq!(frame[17], 3);
            saw_dev_clamp = true;
        }
    }
    assert!(saw_dev_clamp, "max_development クランプ時に OP_SERVER_DEV_DIFF が配信されること");
}

#[tokio::test]
async fn legacy_full_saves_preserve_omitted_ap_distribution_fields_and_allow_explicit_reset() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("dist_preserve_tok"))
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut admin_headers = HeaderMap::new();
    admin_headers.insert("x-admin-token", HeaderValue::from_static("dist_preserve_tok"));
    let addr: SocketAddr = "127.0.0.1:20099".parse().unwrap();

    // 1. まず 25,000 PT / 40 Tick を明示保存する
    let mut initial = state.current_game_rules();
    initial.point_ap_distribution_cost = 25_000;
    initial.point_ap_distribution_ticks = 40;
    let init_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(initial),
    )
    .await;
    assert_eq!(init_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    let full_rules_without_dist = |rules: &crate::board::GameRulesConfig, note_layer: u8| {
        let mut v = serde_json::to_value(rules).unwrap();
        let obj = v.as_object_mut().unwrap();
        obj.remove("point_ap_distribution_cost");
        obj.remove("point_ap_distribution_ticks");
        obj.insert("max_layers".into(), serde_json::json!(note_layer));
        v
    };

    // 2. ルール単独保存: 両項目省略で無関係項目変更 → 25,000 / 40 を保持
    let r_single_omit = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(full_rules_without_dist(&state.current_game_rules(), 7)),
    )
    .await;
    assert_eq!(r_single_omit.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 7);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    // 3. 一括保存: 両項目省略で無関係項目変更 → 25,000 / 40 を保持
    let r_all_omit = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": full_rules_without_dist(&state.current_game_rules(), 8),
        })),
    )
    .await;
    assert_eq!(r_all_omit.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 8);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    // 4. ルール単独保存: cost 省略 + ticks のみ明示 60 → cost は 25,000 維持、ticks は 60
    let mut partial_ticks = full_rules_without_dist(&state.current_game_rules(), 8);
    partial_ticks
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_ticks".into(), serde_json::json!(60));
    let r_single_partial = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(partial_ticks),
    )
    .await;
    assert_eq!(r_single_partial.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    // 5. 一括保存: ticks 省略 + cost のみ明示 30,000 → cost は 30,000、ticks は 60 維持
    let mut partial_cost = full_rules_without_dist(&state.current_game_rules(), 8);
    partial_cost
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_cost".into(), serde_json::json!(30_000));
    let r_all_partial = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": partial_cost,
        })),
    )
    .await;
    assert_eq!(r_all_partial.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 30_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    // 6. 明示的に既定値 (10,000 / 100) へ戻せること（両保存経路）
    let mut reset_single = full_rules_without_dist(&state.current_game_rules(), 8);
    reset_single
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_cost".into(), serde_json::json!(10_000));
    let r_reset_single = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(reset_single),
    )
    .await;
    assert_eq!(r_reset_single.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 10_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    let mut reset_all = full_rules_without_dist(&state.current_game_rules(), 8);
    reset_all
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_ticks".into(), serde_json::json!(100));
    let r_reset_all = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers,
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": reset_all,
        })),
    )
    .await;
    assert_eq!(r_reset_all.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 10_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 100);
}

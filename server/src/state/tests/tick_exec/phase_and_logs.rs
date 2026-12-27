use super::*;

#[tokio::test]
async fn execute_manual_tick_rejects_preparation_and_frozen_phases() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    let prep_err = state.execute_manual_tick().await.unwrap_err();
    assert!(prep_err.contains("準備フェーズ"));

    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let frozen_err = state.execute_manual_tick().await.unwrap_err();
    assert!(frozen_err.contains("凍結フェーズ"));
}

#[tokio::test]
async fn broadcast_tick_sync_does_not_suppress_phase_transition_log_while_phase_sync_records_it() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    assert!(!state.is_phase_already_synced(1, SeasonPhase::Active));
    // 通常の tick_sync（AP補充・AP変更等）が先に流れてもフェーズ同期済みにはならない
    state.broadcast_tick_sync(SeasonPhase::Active, 3, 0, 12345, 1);
    assert!(!state.is_phase_already_synced(1, SeasonPhase::Active));

    // そのため後続のフェーズ移行同期でフェーズ移行ログが欠落せず記録される
    assert!(state.sync_phase_transition_if_needed(Utc::now()).await);
    assert!(state.is_phase_already_synced(1, SeasonPhase::Active));
    assert!(!state.is_phase_already_synced(1, SeasonPhase::Frozen));
    assert!(!state.is_phase_already_synced(2, SeasonPhase::Active));

    // broadcast_phase_sync は直接同期済みフェーズを更新する
    state.broadcast_phase_sync(SeasonPhase::Frozen, 48, 0, 23456, 1);
    assert!(state.is_phase_already_synced(1, SeasonPhase::Frozen));
}

#[tokio::test]
async fn broadcast_phase_sync_frozen_invalidates_player_rankings_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.player_rankings_cache.write() =
        Some((1, std::time::Instant::now(), axum::body::Bytes::from_static(b"[]")));
    let epoch_before = state.player_rankings_cache_epoch.load(Ordering::Acquire);

    state.broadcast_phase_sync(SeasonPhase::Active, 1, 0, 12345, 1);
    assert!(state.player_rankings_cache.read().is_some());
    assert_eq!(
        state.player_rankings_cache_epoch.load(Ordering::Acquire),
        epoch_before
    );

    state.broadcast_phase_sync(SeasonPhase::Frozen, 48, 0, 23456, 1);
    assert!(state.player_rankings_cache.read().is_none());
    assert!(state.player_rankings_cache_epoch.load(Ordering::Acquire) > epoch_before);
}

#[tokio::test]
async fn tick_records_ap_system_and_endgame_boost_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 10;
        ap.refill_max = 10;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    // Tick 0 -> 8 まで進めて終盤ブースト発動ログを確認する
    for _ in 0..8 {
        state.execute_hourly_tick(true).await.unwrap();
    }

    let rows = sqlx::query("SELECT category, summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    let logs: Vec<(String, String)> = rows
        .into_iter()
        .map(|r| (r.get("category"), r.get("summary")))
        .collect();

    assert!(
        !logs.iter().any(|(_, s)| s.contains("AP 補充を実施した")),
        "AP 補充のシステムメッセージは行動ログに記録されないべきです"
    );
    assert!(logs.iter().any(|(c, s)| c == "system" && s.contains("終盤APブースト発動")));
    assert!(logs.iter().any(|(c, s)| c == "system" && s.contains("T#8 完了")));
}

#[tokio::test]
async fn regenerate_map_records_synced_phase_and_emits_phase_in_event() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 自動凍結状態からマップ再生成
    state.auto_frozen_season_id.store(1, Ordering::Release);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    state
        .regenerate_map(MapGenParams::default_with_seed(2))
        .await
        .unwrap();

    let expected_phase = state.current_phase();
    assert!(
        state.is_phase_already_synced(1, expected_phase),
        "regenerate_map 後は復帰フェーズが同期済みとして記録されるべきです"
    );

    let mut found = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "map_regenerated" {
                assert_eq!(ev["phase"], serde_json::json!(expected_phase));
                found = true;
            }
        }
    }
    assert!(found, "map_regenerated イベントがブロードキャストされるべきです");
}

#[tokio::test]
async fn regenerate_map_records_system_log_after_clearing_old_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(10);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 1, "old_u", 1, "territory", "(1, 1) を塗った"),
    ).await;

    let next_params = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 40,
        continent_ratio_pct: 75,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 42,
    };
    state.regenerate_map(next_params).await.unwrap();

    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT username, category, summary FROM player_logs ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "管理者");
    assert_eq!(rows[0].1, "system");
    assert!(rows[0].2.contains("500×500") && rows[0].2.contains("42"));
}

#[tokio::test]
async fn regenerate_map_preserves_past_season_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(10);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 1, "s1_u", 1, "territory", "シーズン1のログ"),
    )
        .await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 2, "s2_u", 2, "territory", "シーズン2の旧ログ"),
    )
        .await;

    state.season_id.store(2, Ordering::Release);
    state
        .regenerate_map(MapGenParams::default_with_seed(42))
        .await
        .unwrap();

    let s1_logs: Vec<String> =
        sqlx::query_scalar("SELECT summary FROM player_logs WHERE season_id = 1")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(s1_logs, vec!["シーズン1のログ".to_string()]);

    let s2_logs: Vec<String> =
        sqlx::query_scalar("SELECT summary FROM player_logs WHERE season_id = 2")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(s2_logs.len(), 1);
    assert!(s2_logs[0].contains("マップ再生成") && !s2_logs[0].contains("管理者が"));
}

#[tokio::test]
async fn sync_phase_transition_deduplicates_and_manual_tick_logs_admin_actor() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now();
    assert!(state.sync_phase_transition_if_needed(now).await);
    assert!(!state.sync_phase_transition_if_needed(now).await);

    let phase_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%フェーズ移行%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(phase_logs, vec!["フェーズ移行 → 開催".to_string()]);

    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();
    let manual_tick_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT username, summary FROM player_logs WHERE category = 'system' AND summary LIKE '%T#%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(manual_tick_rows.len(), 1);
    assert_eq!(manual_tick_rows[0].0, "管理者");
    assert_eq!(manual_tick_rows[0].1, "T#1 完了");
}

#[tokio::test]
async fn natural_boundary_tick_keeps_manual_progress_across_restart() {
    let pool = init_memory_db().await.unwrap();
    let make_state = || AppState::new(
        test_config(), pool.clone(), Board::from_terrain(100, 100, &[1; 10000]),
        MapGenParams::default_with_seed(1), 1,
    );
    let state = make_state();
    crate::state::tests::helpers::set_calendar(&state, 202602, 1);
    {
        let mut rules = state.game_rules.write();
        rules.season_months = 1;
        rules.tick_interval_minutes = 810; // 2月の開催27日間を48枠に分割
        rules.max_ticks = 60;
        rules.max_ticks_auto = Some(false);
    }
    let schedule = state.current_schedule();
    assert_eq!(schedule.max_ticks(1), 48);
    let end = crate::season::cycle_end_utc(1, schedule);
    let prev = end - chrono::Duration::minutes(810);
    let rules = state.current_game_rules();
    assert_eq!(state.tick_number_at(end), 48);
    let short = GameRulesConfig { max_ticks: 45, ..rules };
    assert_eq!(state.actual_tick_number_with_at(end, short, None, 2), 45);
    *state.map_regenerated_at.write() = Some(prev);
    assert_eq!(state.actual_tick_number_with_at(end, rules, None, 2), 3);
    *state.map_regenerated_at.write() = None;
    crate::db::save_setting(&pool, "manual_tick_offset", "2").await.unwrap();
    *state.manual_tick_offset.write() = 2;
    let mut rx = state.broadcast_tx.subscribe();
    for (slot, boundary, expected) in [(prev, false, 49), (end, true, 50)] {
        let summary = state.execute_scheduled_tick(boundary, slot.timestamp() / 60, None, slot)
            .await.unwrap().unwrap();
        assert_eq!(summary.tick_number, expected);
        assert_eq!(state.tick_number_at(slot), expected);
    }
    let mut ticks = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
            if event["type"] == "hourly_tick" {
                ticks.push(event["tick_number"].as_u64().unwrap());
            }
        }
    }
    assert_eq!(ticks, [49, 50]);
    drop(state);
    let restarted = make_state();
    *restarted.game_rules.write() = rules;
    *restarted.manual_tick_offset.write() = crate::db::load_setting(&pool, "manual_tick_offset")
        .await.unwrap().parse().unwrap();
    assert_eq!(restarted.tick_number_at(end), 50);
    assert!(restarted.execute_scheduled_tick(true, end.timestamp() / 60, None, end)
        .await.unwrap().is_none());
    let frames: Vec<i64> = sqlx::query_scalar("SELECT tick_number FROM timelapse_frames ORDER BY id")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(frames, [49, 50]);
    let logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE summary LIKE 'T#% 完了%' ORDER BY id",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(logs.len(), 2);
    assert!(logs[0].starts_with("T#49 完了") && logs[1].starts_with("T#50 完了"));
}

#[tokio::test]
async fn boundary_tick_records_frozen_transition_log() {
    use chrono::TimeZone;
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    crate::state::tests::helpers::set_calendar(&state, 202603, 7);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = crate::season::SeasonSchedule::from_rules(*rules).max_ticks(1);
    }

    let mon_midnight_utc = chrono::Utc
        .with_ymd_and_hms(2026, 4, 5, 15, 0, 0)
        .unwrap();
    let mon_min = mon_midnight_utc.timestamp() / 60;
    let mon_hour = (mon_midnight_utc.timestamp() / 3600, 15u32);
    let res = state
        .execute_scheduled_tick(true, mon_min, Some(mon_hour), mon_midnight_utc)
        .await
        .unwrap();
    assert!(res.is_some());

    let frozen_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%凍結フェーズへ移行%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        frozen_logs,
        vec!["開催期間終了により凍結フェーズへ移行".to_string()]
    );
}

#[tokio::test]
async fn sync_phase_transition_does_not_mark_synced_when_db_fails() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    sqlx::query("DROP TABLE player_logs")
        .execute(&state.pool)
        .await
        .unwrap();

    let now = Utc::now();
    assert!(
        !state.sync_phase_transition_if_needed(now).await,
        "DB失敗時は false を返しリトライ可能のままにするべきです"
    );
    assert!(
        !state.is_phase_already_synced(1, SeasonPhase::Active),
        "DB失敗時は同期済みフェーズへ進めないべきです"
    );

    // リトライ上限後のフォールバック通知は WS 通知済み印のみ進め、永続化済み印は進めないこと
    assert!(state.force_broadcast_phase_sync_if_needed(now).await);
    assert!(state.is_phase_already_broadcast(1, SeasonPhase::Active));
    assert!(
        !state.is_phase_already_synced(1, SeasonPhase::Active),
        "フォールバック通知だけではDB永続化済みにしてはいけません"
    );
    assert!(
        !state.force_broadcast_phase_sync_if_needed(now).await,
        "同じフェーズのフォールバック通知は重複送信しないこと"
    );

    // DB復旧後の再試行で移行ログと last_synced_phase が永続化されること
    sqlx::query(
        "CREATE TABLE player_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            actor_user_id INTEGER NOT NULL DEFAULT 0,
            username TEXT NOT NULL,
            faction_id INTEGER NOT NULL DEFAULT 0,
            target_faction_id INTEGER NOT NULL DEFAULT 0,
            category TEXT NOT NULL,
            summary TEXT NOT NULL,
            visibility INTEGER NOT NULL DEFAULT 0,
            highlight_cells TEXT,
            created_at TEXT NOT NULL
        )",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(
        state.sync_phase_transition_if_needed(now).await,
        "DB復旧後の再試行で永続化が成功するべきです"
    );
    assert!(state.is_phase_already_synced(1, SeasonPhase::Active));
    let saved_phase = load_setting_strict(&state.pool, "last_synced_phase")
        .await
        .unwrap();
    assert_eq!(saved_phase.as_deref(), Some("1:active"));
    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1);
}

#[tokio::test]
async fn normal_tick_in_same_iteration_as_natural_opening_still_persists_phase_transition() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let schedule = state.current_schedule();
    let cycle_start = crate::season::cycle_start_utc(1, schedule);
    let first_tick_slot = cycle_start + chrono::Duration::hours(1);
    let first_tick_mk = first_tick_slot.timestamp() / 60;

    // 準備フェーズまで永続化済みだったが、自然開幕と同時に最初の通常Tickが同じ周回で走るケース
    state.record_synced_phase(1, SeasonPhase::Preparation);
    let tick_res = state
        .execute_scheduled_tick_for_slot_with_clock(
            false,
            first_tick_mk,
            None,
            first_tick_slot,
            move || first_tick_slot,
        )
        .await
        .unwrap();
    assert!(tick_res.is_some(), "最初の通常Tickが実行されること");
    assert!(
        !state.is_phase_already_synced(1, SeasonPhase::Active),
        "通常Tickはフェーズ移行の永続化済み印を進めないこと"
    );
    assert!(
        state.sync_phase_transition_if_needed(first_tick_slot).await,
        "同周回のフェーズ同期で開幕移行ログと設定が永続化されること"
    );
    assert!(state.is_phase_already_synced(1, SeasonPhase::Active));
    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1);
}

#[tokio::test]
async fn endgame_boost_state_prevents_duplicate_log_across_phase_and_tick() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    // 初回フェーズ同期で終盤ブースト発動状態へ遷移し、発動ログが1件記録される
    assert!(state.sync_phase_transition_if_needed(Utc::now()).await);
    assert!(state.endgame_boost_active.load(Ordering::Acquire));

    // 続くティック実行（Tick 9）でも二重に発動ログが記録されない
    state.execute_hourly_tick(true).await.unwrap();
    let boost_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(boost_count, 1, "終盤ブースト発動ログは二重記録されないべきです");

    // マップ再生成後は状態フラグと DB 設定が 0 にリセットされる
    state.regenerate_map(MapGenParams::default_with_seed(2)).await.unwrap();
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
    let saved: Option<String> = load_setting_strict(&state.pool, "endgame_boost_active").await.unwrap();
    assert_eq!(saved.as_deref(), Some("0"));
}

#[tokio::test]
async fn season_end_unix_at_handles_natural_48h_short_long_final_tick_and_manual_override() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    crate::state::tests::helpers::set_calendar(&state, 202611, 21);

    let jst = crate::season::jst_offset();

    // 1) Preparation / Frozen では 0 を返す
    let fri_prep = jst
        .with_ymd_and_hms(2026, 11, 20, 15, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mon_frozen = jst
        .with_ymd_and_hms(2026, 12, 20, 10, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(fri_prep), 0);
    assert_eq!(state.season_end_unix_at(mon_frozen), 0);

    // 2) 月次スケジュールで開幕直後・途中・最終1 Tick すべて同じ終了時刻を返す
    let mon_0200 = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0000_30s = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 0, 30)
        .unwrap()
        .with_timezone(&Utc);
    let sat_1215 = jst
        .with_ymd_and_hms(2026, 11, 21, 12, 15, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mon_0135 = jst
        .with_ymd_and_hms(2026, 12, 19, 23, 55, 20)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(sat_0000_30s), mon_0200.timestamp());
    assert_eq!(state.season_end_unix_at(sat_1215), mon_0200.timestamp());
    // 最終1 Tick（next_refill_unix_at は 0 になるタイミング）でも終了境界時刻を返す
    assert_eq!(state.next_refill_unix_at(mon_0135), 0);
    assert_eq!(state.season_end_unix_at(mon_0135), mon_0200.timestamp());

    // 3) 短縮自動スケジュール (30分 × 10 Tick = 5時間 -> 土曜 05:00 JST)
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 10;
    }
    *state.manual_tick_offset.write() = 0; // 01:10時点で経過2 Tick・残8 Tick (01:30から8回目 = 05:00)
    let sat_0110 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 10, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0500 = jst
        .with_ymd_and_hms(2026, 11, 21, 5, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(sat_0110), sat_0500.timestamp());

    // 4) 週間枠内の延長自動スケジュール (30分 × 200 Tick = 100時間 -> 水曜 04:00 JST)
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 200;
    }
    *state.manual_tick_offset.write() = 0;
    let wed_0400 = jst
        .with_ymd_and_hms(2026, 11, 25, 4, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(sat_0110), wed_0400.timestamp());

    // 4b) 複数週自動スケジュール (30分 × 400 Tick = 200時間 > 156時間 でもキャップせず max_ticks 到達時刻を返す)
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 400;
    }
    *state.manual_tick_offset.write() = 10;
    // 01:10 時点で base=2 + offset=10 = 12 Tick、残 388 Tick -> 01:30 + 387*30分 = 2026-11-29 03:00 JST
    let next_sun_0300 = jst
        .with_ymd_and_hms(2026, 11, 29, 3, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(sat_0110), next_sun_0300.timestamp());

    // 5) 手動 Active 上書き時は週間自然境界を超えた max_ticks 到達時刻を返す
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 200;
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 100; // 残100 Tick (30分 × 100 = 50時間)
    // anchor = 土曜 00:00、01:10 の次 Tick は 01:30、さらに 99 * 30分 = 49.5時間後 -> 月曜 03:00 JST
    let mon_0300 = jst
        .with_ymd_and_hms(2026, 11, 23, 3, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.season_end_unix_at(sat_0110), mon_0300.timestamp());
}

#[tokio::test]
async fn auto_freeze_clamps_tick_completion_log_number_to_max_ticks() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 5;
    }
    // すでに max_ticks を超える位置へオフセットを進めておき、次の手動ティックで自動凍結を発火させる
    *state.manual_tick_offset.write() = 10;

    state.execute_hourly_tick(true).await.unwrap();

    assert_eq!(state.current_phase(), SeasonPhase::Frozen);
    let summaries: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE season_id = 1 AND category = 'system' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        summaries.iter().any(|s| s.starts_with("T#5 完了")),
        "自動凍結時のTick完了ログ番号は max_ticks(5) にクランプされるべき: {:?}",
        summaries
    );
    assert!(
        summaries.iter().any(|s| s.contains("最大T到達")),
        "自動凍結移行ログが記録されるべき: {:?}",
        summaries
    );
}

#[tokio::test]
async fn issue1_lock_wait_crossing_next_short_slot_resolves_once_without_duplicate_tick_or_boost() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 1;
        rules.max_ticks = 10;
        rules.max_ticks_auto = Some(false);
    }
    {
        // Tick #2 以降で終盤ブーストが発動する設定（残り8Tick = 80%）
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 10;
        ap.refill_max = 10;
        ap.endgame_threshold_pct = 80;
        ap.endgame_ap_multiplier = 2.0;
    }
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, created_at) VALUES (1, 'u1', 'h', 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let schedule = state.current_schedule();
    let cycle_start = crate::season::cycle_start_utc(1, schedule);
    let slot_1 = cycle_start + chrono::Duration::minutes(1);
    let slot_2 = cycle_start + chrono::Duration::minutes(2);
    let slot_1_mk = slot_1.timestamp() / 60;
    let slot_2_mk = slot_2.timestamp() / 60;

    // slot_1 を候補選定したが排他待ちで slot_2 まで進んだケースを固定時計で再現
    let summary = state
        .execute_scheduled_tick_for_slot_with_clock(false, slot_1_mk, None, slot_1, move || slot_2)
        .await
        .unwrap()
        .expect("再解決された slot_2 が実行されるべきです");
    assert_eq!(summary.tick_number, 2);
    assert_eq!(
        crate::db::load_setting(&state.pool, "last_tick_minute")
            .await
            .and_then(|s| s.parse::<i64>().ok()),
        Some(slot_2_mk),
        "消化済み記録には実実行枠 slot_2 が保存されるべきです"
    );
    let ap_after_first: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_first, 20, "Tick #2 のブースト補充(10*2=20)が1回だけ行われるべきです");

    // 本来の slot_2 を続けて実行しても同番号で二重処理されないこと
    let dup = state
        .execute_scheduled_tick_for_slot_with_clock(false, slot_2_mk, None, slot_2, move || slot_2)
        .await
        .unwrap();
    assert!(dup.is_none(), "同一枠 slot_2 は二重実行されてはいけません");
    let ap_after_dup: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_dup, 20, "意図しない追加補充が起きてはいけません");

    let tl_ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(tl_ticks, vec![2], "撮影記録も Tick #2 が1件だけであるべきです");
    let _ = chrono::FixedOffset::east_opt(9 * 3600).unwrap().with_ymd_and_hms(2026, 1, 1, 0, 0, 0);
}

#[tokio::test]
async fn manual_tick_cannot_advance_board_after_custom_limit_grace_expires() {
    let mut board = Board::from_terrain(50, 50, &[1; 2500]);
    board.cells[0].faction_id = 1;
    board.cells[0].set_core(true);
    board.cells[1].faction_id = 1;
    let state = AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 5;
        rules.max_ticks = 3;
        rules.max_ticks_auto = Some(false);
    }
    let start = cycle_start_utc(1, state.current_schedule());
    let final_slot = start + chrono::Duration::minutes(15);
    let last_chance = final_slot + chrono::Duration::minutes(SCHEDULE_CATCHUP_GRACE_MINUTES);
    let expired = last_chance + chrono::Duration::minutes(1);
    assert_eq!(
        state.execute_manual_tick_with_clock(|| last_chance).await.unwrap_err(),
        crate::state::tick_exec::MANUAL_TICK_PENDING,
    );

    // 監視処理より先に管理者が操作しても、期限切れの最終枠を手動で代替しない。
    assert_eq!(state.phase_at(expired), SeasonPhase::Active);
    let result = state.execute_manual_tick_with_clock(|| expired).await;
    assert!(result.unwrap_err().contains("凍結フェーズ"));
    assert_eq!(*state.manual_tick_offset.read(), 0);
    assert!(state
        .finalize_expired_custom_limit_auto_freeze_with_clock(None, || expired)
        .await
        .unwrap());
    assert_eq!(state.phase_at(expired), SeasonPhase::Frozen);
    assert_eq!(state.tick_number_at(expired), 3);
    assert_eq!(state.board.read().cells[1].assimilation_ticks(), 0);
    let frames: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(frames, 0);
}

#[tokio::test]
async fn scheduled_99_precedes_manual_final_tick_in_both_orders() {
    for manual_first in [true, false] {
        let pool = init_memory_db().await.unwrap();
        let mut board = Board::from_terrain(100, 100, &[1; 10000]);
        let i = board.idx(10, 10);
        board.cells[i].faction_id = 1;
        board.cells[i].color_id = 1;
        board.cells[i].layers = 1;
        board.cells[i].set_core(true);
        let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
        {
            let mut rules = state.game_rules.write();
            rules.tick_interval_minutes = 60;
            rules.max_ticks = 100;
            rules.max_ticks_auto = Some(false);
        }
        {
            let mut ap = state.ap_config.write();
            ap.refill_min = 10;
            ap.refill_max = 10;
            ap.endgame_ap_multiplier = 1.0;
        }
        let slot = crate::season::cycle_start_utc(1, state.current_schedule()) + chrono::Duration::hours(99);
        let now = slot + chrono::Duration::seconds(30);
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at)
                     VALUES (1,1,'f',1,1,1,1,1,1,?)")
            .bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at)
                     VALUES (1,'u1','h',0,1,1,0,'all',?), (2,'u2','h',0,0,0,10,'all',?)")
            .bind(now.to_rfc3339()).bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id,user_id,joined_at) VALUES (1,1,?)")
            .bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
        let manual = || state.execute_manual_tick_with_clock_and_op_id(|| now, Some("final".into()));
        let scheduled = || state.execute_scheduled_tick_for_slot_with_clock(
            false, slot.timestamp() / 60, None, slot, || now,
        );
        if manual_first {
            assert_eq!(manual().await.unwrap_err(), crate::state::tick_exec::MANUAL_TICK_PENDING);
            assert_eq!(*state.manual_tick_offset.read(), 0);
        }
        let regular = scheduled().await.unwrap().unwrap();
        assert_eq!(regular.tick_number, 99);
        assert!(regular.changed_cell_count > 0);
        let aps = || sqlx::query_scalar::<_, i64>("SELECT ap FROM users ORDER BY id").fetch_all(&state.pool);
        let after = aps().await.unwrap();
        assert!(after[0] < 10);
        assert_eq!(after[1], 10);
        let final_tick = manual().await.unwrap();
        assert_eq!(final_tick.tick_number, 100);
        assert_eq!(state.phase_at(now), SeasonPhase::Frozen);
        assert_eq!(manual().await.unwrap(), final_tick);
        assert!(scheduled().await.unwrap().is_none());
        assert_eq!(aps().await.unwrap(), after);
        let ticks: Vec<i64> = sqlx::query_scalar("SELECT tick_number FROM timelapse_frames ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        assert_eq!(ticks, [99, 100]);
    }
}

#[tokio::test]
async fn issue4_manual_tick_idempotency_key_deduplicates_retry_and_allows_new_key() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().max_ticks = 2;
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 10;
        ap.refill_max = 10;
    }
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, created_at) VALUES (1, 'u1', 'h', 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    let fixed_now = Utc::now();
    // 1回目: 操作ID op-1 で Tick #1 を実行
    let s1 = state
        .execute_manual_tick_with_clock_and_op_id(move || fixed_now, Some("op-1".into()))
        .await
        .unwrap();
    assert_eq!(s1.tick_number, 1);

    // 同一操作ID op-1 で再試行: 重複確定せず同じ結果を返す
    let s1_retry = state
        .execute_manual_tick_with_clock_and_op_id(move || fixed_now, Some("op-1".into()))
        .await
        .unwrap();
    assert_eq!(s1_retry, s1);
    assert_eq!(*state.manual_tick_offset.read(), 1);
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 10, "同一ID再試行でAPが二重補充されてはいけません");

    // 別操作ID op-2 で意図した連続実行（最終Tick #2 で自動凍結）
    let s2 = state
        .execute_manual_tick_with_clock_and_op_id(move || fixed_now, Some("op-2".into()))
        .await
        .unwrap();
    assert_eq!(s2.tick_number, 2);
    assert_eq!(state.phase_at(fixed_now), SeasonPhase::Frozen);

    // 自動凍結後でも、最終Tickの同一操作ID op-2 の再試行は保存済み結果を返す
    let s2_retry = state
        .execute_manual_tick_with_clock_and_op_id(move || fixed_now, Some("op-2".into()))
        .await
        .unwrap();
    assert_eq!(s2_retry, s2);
    assert_eq!(*state.manual_tick_offset.read(), 2);
}

#[tokio::test]
async fn issue9_hourly_tick_event_includes_is_manual_flag() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let mut rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();
    let mut manual_flag = None;
    while let Ok(frame) = rx.try_recv() {
        if let Some(json_str) = std::str::from_utf8(&frame[1..]).ok() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(json_str) {
                if v.get("type").and_then(|t| t.as_str()) == Some("hourly_tick") {
                    manual_flag = v.get("is_manual").and_then(|b| b.as_bool());
                }
            }
        }
    }
    assert_eq!(manual_flag, Some(true), "手動Tickイベントは is_manual=true を含むべきです");

    state.execute_hourly_tick(false).await.unwrap();
    let mut scheduled_flag = None;
    while let Ok(frame) = rx.try_recv() {
        if let Some(json_str) = std::str::from_utf8(&frame[1..]).ok() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(json_str) {
                if v.get("type").and_then(|t| t.as_str()) == Some("hourly_tick") {
                    scheduled_flag = v.get("is_manual").and_then(|b| b.as_bool());
                }
            }
        }
    }
    assert_eq!(scheduled_flag, Some(false), "定期Tickイベントは is_manual=false を含むべきです");
}

#[tokio::test]
async fn refill_uses_tick_start_registration_boundary() {
    for max in [10, 15] {
        let state = AppState::new(test_config(), init_memory_db().await.unwrap(),
            Board::from_terrain(50,50,&[1;2500]), MapGenParams::default_with_seed(1), 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut cfg = state.ap_config.write();
            cfg.refill_min = 10;
            cfg.refill_max = max;
            cfg.max_ap = 100;
        }
        let register = |name: &'static str| sqlx::query(
            "INSERT INTO users(username,password_hash,ap,created_at) VALUES(?,'h',0,'2026')",
        ).bind(name).execute(&state.pool);
        register("before").await.unwrap();
        let gates = state.refill_gates.each_ref().map(|slot| {
            let pair = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
            *slot.lock() = Some(pair.clone());
            pair
        });
        let registrations = async {
            for ((arrived,resume), name) in gates.into_iter().zip(["during","after"]) {
                arrived.notified().await;
                register(name).await.unwrap();
                resume.notify_one();
            }
        };
        let (result, ()) = tokio::join!(state.execute_hourly_tick(true), registrations);
        result.unwrap();
        let read = || sqlx::query_scalar::<_,i64>("SELECT ap FROM users ORDER BY id").fetch_all(&state.pool);
        let first = read().await.unwrap();
        assert!((10..=max).contains(&first[0]));
        assert_eq!(&first[1..], &[0,0]);
        state.execute_hourly_tick(true).await.unwrap();
        let second = read().await.unwrap();
        assert!(second[1..].iter().all(|v| (10..=max).contains(v)));
    }
}

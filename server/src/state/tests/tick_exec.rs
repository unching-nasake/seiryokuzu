use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[tokio::test]
async fn preview_tracks_both_owners_but_ignores_unrelated_paint() {
    let state = AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1);
    let before = state.snapshot_version.load(Ordering::Acquire);
    state.bump_paint_version(1, 2, 3);
    assert!(state.preview_unchanged(before, [1, 4].into_iter()));
    assert!(!state.preview_unchanged(before, [1, 2].into_iter()));
    assert!(!state.preview_unchanged(before, [3].into_iter()));
    state.bump_board_version_n(1);
    assert_ne!(state.preview_bulk_epoch.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn hourly_tick_grants_ap_and_detects_extinct_faction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    // 壁時計の曜日・時間帯（終盤ブーストや凍結帯）に左右されず通常ActiveのTick付与を検証する
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('u1', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('u2', 'h', 9997, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, created_at) VALUES (1, '滅亡予定国', 5, 1, 10, 1, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![1]);

    let mut found_extinct_event = false;
    let mut found_hourly_tick_boost = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "hourly_tick" {
                    assert!(
                        ev["endgame_boost"].is_boolean(),
                        "hourly_tick には endgame_boost ブール値が含まれるべきです"
                    );
                    found_hourly_tick_boost = true;
                }
                if ev["type"] == "faction_extinct" {
                    assert_eq!(ev["faction_id"], 1);
                    assert_eq!(ev["faction_name"], "滅亡予定国");
                    found_extinct_event = true;
                }
            }
        }
    }
    assert!(found_hourly_tick_boost, "hourly_tick イベントがブロードキャストされるべきです");
    assert!(found_extinct_event, "滅亡時に faction_extinct イベントがブロードキャストされるべきです");

    let ap1: i64 = sqlx::query("SELECT ap FROM users WHERE username = 'u1'")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("ap");
    assert!((40..=80).contains(&ap1), "u1のAP付与が範囲外: {}", ap1);

    let ap2: i64 = sqlx::query("SELECT ap FROM users WHERE username = 'u2'")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("ap");
    assert_eq!(ap2, 10000, "AP上限10000を超えてはいけません");

    let faction_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(faction_cnt, 0, "中核0の勢力は完全解散されるべきです");

    let u1_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE username = 'u1'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u1_fid, 0, "解散された勢力のメンバーは無所属に戻るべきです");

    let log_row = sqlx::query(
        "SELECT user_id, username, faction_id, category, summary FROM player_logs WHERE faction_id = 1 AND category = 'faction'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_row.get::<i64, _>("user_id"), 0);
    assert_eq!(log_row.get::<String, _>("username"), "システム");
    assert_eq!(log_row.get::<String, _>("summary"), "勢力「滅亡予定国」が中核マスを全て失い滅亡した");
}

#[tokio::test]
async fn regenerate_map_changes_size_and_resets_state() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(10);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'old_player', 'hash', 30, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_user_session("tok1".to_string(), 1, Utc::now().timestamp() + 3600);

    let next_params = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 45,
        continent_ratio_pct: 70,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 777,
    };
    state.regenerate_map(next_params).await.unwrap();
    assert_eq!(state.board.read().width, 500);
    assert_eq!(state.current_map_params(), next_params);
    assert_eq!(state.board.read().cells.len(), 500 * 500);

    let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_count, 0);
    assert!(state.session_cache.is_empty());
}

#[tokio::test]
async fn hourly_tick_dissolves_only_factions_that_lost_all_cores() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // 勢力3: 非中核領土のみを1マス所有（例: initial_core_quota==0 で中核を一度も持っていない勢力）
    let idx3 = board.idx(10, 10);
    board.cells[idx3].faction_id = 3;
    board.cells[idx3].color_id = 6;
    board.cells[idx3].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }

    let now_str = Utc::now().to_rfc3339();
    // 勢力1: core_count=1 だったが盤面上は中核0（滅亡解散対象）
    // 勢力2: 未入植の新設勢力 (core_count=0, is_extinct=0) → 滅亡しない
    // 勢力3: 非中核領土のみ (core_count=0, is_extinct=0) → 滅亡しない
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, 1, '中核全喪失国', 4, 1, 0, 1, 0, 1, ?), (2, 1, '新設未入植国', 5, 2, 0, 0, 0, 0, ?), (3, 1, '非中核のみ国', 6, 3, 1, 0, 0, 1, ?)",
    )
    .bind(&now_str)
    .bind(&now_str)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![1]);

    let remaining_fids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM factions ORDER BY id ASC")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(remaining_fids, vec![2, 3]);
}

#[tokio::test]
async fn bump_board_version_n_returns_monotonic_range() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    assert_eq!(state.bump_board_version_n(3), (1, 3));
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 3);
    assert_eq!(state.bump_board_version_n(0), (4, 4));
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 4);
}

#[tokio::test]
async fn execute_tick_assigns_strictly_increasing_versions_across_4000_cell_chunks() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for c in board.cells.iter_mut().take(4500) {
        c.old_core_faction = 1;
        c.set_old_core_ttl(1);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    let mut rx = state.broadcast_diff_tx.subscribe();
    let ports = state.faction_port_seas_global_version.load(Ordering::Acquire);

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(state.faction_port_seas_global_version.load(Ordering::Acquire), ports);
    assert_eq!(summary.changed_cell_count, 4500);
    assert_eq!(summary.expired_old_cores, 4500);
    {
        let cache = state.snapshot_cache.read();
        let snapshot = cache.as_ref().unwrap();
        assert_eq!(snapshot.version, 2);
        let raw = crate::timelapse::reconstruct_frame_raw_from_chain(100, 100, &snapshot.gz_bytes, &[]).unwrap();
        assert_eq!(raw, state.board.read().as_bytes_le().as_ref());
    }

    let mut diff_versions = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_CELL_DIFF) && frame.len() >= 9 {
            let ver = u64::from_le_bytes(frame[1..9].try_into().unwrap());
            diff_versions.push(ver);
        }
    }
    assert_eq!(
        diff_versions,
        vec![1, 2],
        "4,000セル超の分割差分は厳密単調増加のバージョンを割り当てるべきです"
    );
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 2);
}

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
async fn flush_dirty_chunks_restores_dirty_flags_when_cancelled_before_commit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // いったん全チャンクをフラッシュしてダーティフラグをクリア
    let initial_flushed = state.flush_dirty_chunks().await.unwrap();
    assert!(initial_flushed > 0);
    assert!(state.board.read().take_dirty_chunks().is_empty());

    // 1チャンクをダーティにし、フラッシュ用 Future を1回だけポーリングして即ドロップ（キャンセル模擬）
    state.board.read().mark_chunk_dirty(10, 10);
    {
        let mut fut = Box::pin(state.flush_dirty_chunks_locked());
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let _ = std::future::Future::poll(fut.as_mut(), &mut cx);
    }

    // キャンセル後もダーティフラグが復元されていること
    let remaining_dirty = state.board.read().take_dirty_chunks();
    assert_eq!(remaining_dirty, vec![0]);

    // 正常完了時は復元されずクリアされたままになること
    state.board.read().mark_chunk_dirty_ids(&remaining_dirty);
    let flushed = state.flush_dirty_chunks().await.unwrap();
    assert_eq!(flushed, 1);
    assert!(state.board.read().take_dirty_chunks().is_empty());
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
    assert!(logs.iter().any(|(c, s)| c == "system" && s.contains("終盤 AP ブーストが発動した")));
    assert!(logs.iter().any(|(c, s)| c == "system" && s.contains("Tick #8 が完了した")));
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
    assert!(s2_logs[0].contains("マップを再生成した") && !s2_logs[0].contains("管理者が"));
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
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%フェーズへ移行した%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(phase_logs, vec!["開催フェーズへ移行した".to_string()]);

    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();
    let manual_tick_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT username, summary FROM player_logs WHERE category = 'system' AND summary LIKE '%Tick #%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(manual_tick_rows.len(), 1);
    assert_eq!(manual_tick_rows[0].0, "管理者");
    assert_eq!(manual_tick_rows[0].1, "Tick #1 が完了した");
}

#[tokio::test]
async fn boundary_tick_records_frozen_transition_log() {
    use chrono::TimeZone;
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202603, 7);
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
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%凍結（結果発表）フェーズへ移行した%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        frozen_logs,
        vec!["開催期間が終了し、凍結（結果発表）フェーズへ移行した".to_string()]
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
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = '開催フェーズへ移行した'",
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
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = '開催フェーズへ移行した'",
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
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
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
    super::helpers::set_calendar(&state, 202611, 21);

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
async fn tick_sync_and_phase_sync_broadcast_ap_unchanged_sentinel() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let mut bcast_rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();

    let mut found_tick_sync = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_TICK_SYNC) && frame.len() >= 26 {
            let ap = u32::from_le_bytes(frame[6..10].try_into().unwrap());
            assert_eq!(
                ap, AP_UNCHANGED,
                "全体ブロードキャストの tick_sync は AP_UNCHANGED を送信するべきです"
            );
            found_tick_sync = true;
        }
    }
    assert!(found_tick_sync, "OP_SERVER_TICK_SYNC が送信されるべきです");

    // フェーズ自動同期の broadcast_phase_sync でも AP_UNCHANGED が送られる
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    assert!(state.sync_phase_transition_if_needed(Utc::now()).await);
    let mut found_phase_sync = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_TICK_SYNC) && frame.len() >= 26 {
            let ap = u32::from_le_bytes(frame[6..10].try_into().unwrap());
            assert_eq!(
                ap, AP_UNCHANGED,
                "全体ブロードキャストの phase_sync は AP_UNCHANGED を送信するべきです"
            );
            found_phase_sync = true;
        }
    }
    assert!(found_phase_sync, "フェーズ同期で OP_SERVER_TICK_SYNC が送信されるべきです");
}

#[tokio::test]
async fn tick_persists_changed_chunks_in_same_transaction_with_clean_dirty_flags() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 22,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let core_idx = board.idx(20, 20);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    let adj_idx = board.idx(21, 20);
    board.cells[adj_idx].faction_id = 1;
    board.cells[adj_idx].color_id = 4;
    board.cells[adj_idx].layers = 1;
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 2, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert!(summary.changed_cell_count >= 1);
    assert!(
        state.board.read().dirty_chunk_ids().is_empty(),
        "ティック後は同一TX保存により dirty_chunks が空であるべきです"
    );

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(
        reloaded.cells[reloaded.idx(21, 20)].assimilation_ticks(),
        1
    );
}

#[tokio::test]
async fn startup_reconcile_followed_by_hourly_tick_dissolves_pending_extinct_faction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut board_mut = board;
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board_mut)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    // DB上では core_count=1・is_extinct=0 だが盤面実態は中核0・領土0の勢力1
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, 1, '不整合滅亡待ち国', 5, 1, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let ap_cfg = ApConfig::default();
    crate::db::reconcile_board_and_db_on_startup(&pool, 1, &mut board_mut, &ap_cfg)
        .await
        .unwrap();

    let (repaired_core, repaired_extinct): (i64, i64) = sqlx::query_as(
        "SELECT core_count, is_extinct FROM factions WHERE id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((repaired_core, repaired_extinct), (0, 1));

    let state = AppState::new(test_config(), pool, board_mut, params, 1);
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![1]);

    let f_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f_cnt, 0);

    let mut found_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "faction_extinct" && ev["faction_id"] == 1 {
                    found_extinct = true;
                }
            }
        }
    }
    assert!(found_extinct);
}

#[tokio::test]
async fn execute_tick_dissolves_empty_unoccupied_faction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (1, '放置空勢力', 5, 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&state.pool)
    .await
    .unwrap();

    let summary = state
        .execute_hourly_tick(true)
        .await
        .expect("ティック実行が成功するべきです");
    assert_eq!(summary.newly_extinct_factions.len(), 1);
    let rem: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem, 0, "無人・無領土の放置勢力はティックで自動解散されるべきです");
}

#[tokio::test]
async fn persist_user_notifications_for_season_skips_stale_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 0, 10, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let unread_notif = AppState::build_bulk_user_notifications(
        &[1],
        "join_request",
        "要対応通知",
        "旧シーズン通知",
        Some("join_request"),
        Some(99),
        None,
    );
    // アクティブシーズン（1）では保存されること
    assert_eq!(
        state
            .persist_user_notifications_for_season(1, &unread_notif)
            .await,
        1
    );

    // シーズンが進んだ後、旧シーズンへの遅延保存は行わない。
    state.season_id.store(2, Ordering::Release);
    assert_eq!(
        state
            .persist_user_notifications_for_season(1, &unread_notif)
            .await,
        0
    );


    let count_s1: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(count_s1, 1, "旧シーズン向けの遅延永続化は抑止されるべきです");

    let count_s2: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(count_s2, 0, "新シーズンへ旧通知が混入しないべきです");
}

#[tokio::test]
async fn persist_user_notifications_for_season_with_gen_skips_stale_map_generation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'gen_n1', 'h', 0, 10, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let items = AppState::build_bulk_user_notifications(
        &[1],
        "faction",
        "旧世代通知",
        "再生成前の通知",
        None,
        None,
        None,
    );
    let old_gen = state.map_generation.load(Ordering::Acquire);
    state.map_generation.fetch_add(1, Ordering::Release);

    assert_eq!(
        state
            .persist_user_notifications_for_season_with_gen(1, Some(old_gen), &items)
            .await,
        0
    );
    let cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cnt, 0, "map_generation 更新後の遅延通知は永続化されないべきです");
}

#[tokio::test]
async fn hourly_tick_decrements_and_expires_truces_and_clears_extinct_faction_truces() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (fid, x, y) in [(1u16, 10usize, 10usize), (2u16, 20usize, 20usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    // 勢力3は中核なしのため初回 Tick で滅亡解散される
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 't_u1', 'h', 10, 1, ?), (2, 't_u2', 'h', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '甲国', 1, 1, 1, 1, 1, ?), (2, 1, '乙国', 2, 2, 1, 1, 1, ?), (3, 1, '滅亡予定国', 3, 0, 0, 0, 1, ?)")
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    // (1, 2): 残り 2 Tick、(1, 3): 残り 1 Tick（勢力3は滅亡するため満了通知ではなく解散削除されるべき）
    sqlx::query("INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 2, ?), (1, 1, 3, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(1, "tok_t1".to_string(), tx1);

    sqlx::query("INSERT INTO alliance_cooldowns VALUES(1,1,2)").execute(&state.pool).await.unwrap();
    // 1回目 Tick: (1, 3) は滅亡解散で消え、(1, 2) は残り 1 Tick に減算
    state.execute_hourly_tick(true).await.unwrap();
    let rem_after_1: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_after_1, Some(1));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT remaining_ticks FROM alliance_cooldowns")
        .fetch_one(&state.pool).await.unwrap(), 1);
    let extinct_truce_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_truces WHERE faction_b = 3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(extinct_truce_cnt, 0);
    // 1回目では truce_expired は届かない
    while let Ok(frame) = rx1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            assert_ne!(ev["type"], "truce_expired", "滅亡解散の停戦に対して truce_expired は送信されないべきです");
        }
    }

    // 2回目 Tick: (1, 2) が満了して削除・ログ・truce_expired イベント配信される
    state.execute_hourly_tick(true).await.unwrap();
    let rem_after_2: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert!(rem_after_2.is_none());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_cooldowns")
        .fetch_one(&state.pool).await.unwrap(), 0);

    let mut saw_truce_expired = false;
    while let Ok(frame) = rx1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "truce_expired" {
                assert_eq!(ev["faction_a"], 1);
                assert_eq!(ev["faction_b"], 2);
                saw_truce_expired = true;
            }
        }
    }
    assert!(saw_truce_expired, "満了時に当事者へ truce_expired イベントが送られるべきです");

    let dip_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'diplomacy' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(dip_logs.iter().any(|s| s == "勢力「甲国」と勢力「乙国」の停戦期間が終了した"));
    assert!(!dip_logs.iter().any(|s| s.contains("滅亡予定国")));
}

#[tokio::test]
async fn dispatch_core_attacked_alert_enforces_cooldown_atomically_across_direct_calls() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 1. オフライン時（WS配信もPush投入も0件）はリアルタイム配信クールダウンがロールバックされるが、
    //    DB通知自体は連続呼び出しでも30秒クールダウンで重複生成されないこと
    let (offline_notifs, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[10, 10]],
        1,
    );
    assert_eq!(offline_notifs.len(), 1);
    assert!(
        !state.core_attack_alert_cooldown.contains_key(&(2, 1)),
        "配信・Push投入ともに0件ならクールダウンを消費しないべきです"
    );
    let (offline_dup, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[11, 10]],
        1,
    );
    assert!(
        offline_dup.is_empty(),
        "オフライン時でも連続侵略のDB通知は30秒クールダウンで重複抑止されるべきです"
    );

    // 2. オンライン時: 1回目の呼び出しが配信・通知生成し、直後の2回目はクールダウンで抑止されること
    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_atomic".to_string(), tx_def);
    state.core_attack_db_notify_cooldown.clear();

    let (first, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[11, 10]],
        1,
    );
    let (second, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[12, 10]],
        1,
    );
    assert_eq!(first.len(), 1);
    assert!(second.is_empty(), "クールダウン期間内の重複呼び出しは抑止されるべきです");
    assert!(state.core_attack_alert_cooldown.contains_key(&(2, 1)));
    assert!(rx_def.try_recv().is_ok());
    assert!(rx_def.try_recv().is_err(), "WSイベントは1回だけ送信されるべきです");

    // 3. 期限切れクールダウンが既に存在する場合も、オフライン時は直前の期限切れ値へ復元されること
    let expired = Instant::now() - std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS + 5);
    state.core_attack_alert_cooldown.insert((3, 1), expired);
    let (offline_with_prev, _) = state.dispatch_core_attacked_alert(
        &[999],
        3,
        1,
        "攻撃国",
        &[[20, 20]],
        1,
    );
    assert_eq!(offline_with_prev.len(), 1);
    assert_eq!(
        state.core_attack_alert_cooldown.get(&(3, 1)).map(|v| *v),
        Some(expired),
        "既存期限切れエントリーは未配信時に直前の値へ復元されるべきです"
    );
}

#[tokio::test]
async fn dispatch_core_attacked_alert_reports_total_count_above_highlight_cap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_over_cap".to_string(), tx_def);

    let cells: Vec<[u16; 2]> = (0..crate::db::MAX_LOG_HIGHLIGHT_CELLS)
        .map(|i| [(i % 100) as u16, (i / 100) as u16])
        .collect();
    let (notifs, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &cells,
        620,
    );
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].message, "「攻撃国」に領土を 620 マス奪われました！");

    let frame = rx_def.try_recv().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "core_attacked");
    assert_eq!(ev["captured_count"], 620);
    assert_eq!(
        ev["cells"].as_array().map(|a| a.len()),
        Some(crate::db::MAX_LOG_HIGHLIGHT_CELLS)
    );
}

#[tokio::test]
async fn flush_dirty_chunks_counts_painter_only_updates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 初期盤面のダーティチャンクを先にフラッシュしてから painter のみの更新を測る
    let _ = state.flush_dirty_chunks().await.unwrap();
    {
        let mut b = state.board.write();
        b.set_painter_in_place(5, 5, 42);
    }
    let flushed = state.flush_dirty_chunks().await.unwrap();
    assert_eq!(flushed, 1, "painter チャンクのみの保存も件数に含まれるべきです");
}

#[tokio::test]
async fn execute_hourly_tick_persists_encirclement_and_captures_after_threshold() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 50, height: 50,
        land_ratio_pct: 100,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1の本拠中核 (5,5) と 勢力2の本拠中核 (40,40)
    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 4;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 9;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    // 勢力2 の孤立非中核マス (20,20) を勢力1 が8近傍で完全包囲
    for y in 19..=21 {
        for x in 19..=21 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }
    }
    let isolated = board.idx(20, 20);
    board.cells[isolated].faction_id = 2;
    board.cells[isolated].color_id = 9;
    board.cells[isolated].layers = 3;
    board.cells[isolated].set_core(false);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.encirclement_capture_ticks = 2;
        rules.supply_cut_abandon_ticks = 0;
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, color, uid, uname) in [
        (1i64, "包囲国", 4i64, 1i64, "u1"),
        (2i64, "被包囲国", 9i64, 2i64, "u2"),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 1, 10, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1 Tick 目: 包囲カウントが 1 になり DB へ永続化される
    let s1 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s1.encircled_captures, 0);
    let db_ticks: i64 = sqlx::query_scalar(
        "SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(isolated as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_ticks, 1);

    // 2 Tick 目: 陥落して勢力1 の領土になり、DB包囲状態クリア・戦争奪取数+1・行動ログ・通知・WSリアルタイム配信が行われる
    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(16);
    state.register_ws_user_sender(2, "victim-ws-tok".to_string(), ws_tx);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    let s2 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s2.encircled_captures, 1);

    let mut received_enc_event: Option<serde_json::Value> = None;
    while let Ok(frame) = ws_rx.try_recv() {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if v.get("type").and_then(|t| t.as_str()) == Some("encirclement_captured") {
                    received_enc_event = Some(v);
                }
            }
        }
    }
    let enc_ev = received_enc_event.expect("被害勢力メンバーへ encirclement_captured が送信されるべき");
    assert_eq!(enc_ev["victim_faction_id"], 2);
    assert_eq!(enc_ev["capturing_faction_id"], 1);
    assert_eq!(enc_ev["capturing_faction_name"], "包囲国");
    assert_eq!(enc_ev["captured_count"], 1);
    assert_eq!(enc_ev["cells"], serde_json::json!([[20, 20]]));

    let mut received_collapse_event: Option<serde_json::Value> = None;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if v.get("type").and_then(|t| t.as_str()) == Some("encirclement_collapsed") {
                    received_collapse_event = Some(v);
                }
            }
        }
    }
    let col_ev = received_collapse_event
        .expect("全接続クライアントへ encirclement_collapsed がブロードキャストされるべき");
    assert_eq!(col_ev["batches"].as_array().map(|a| a.len()), Some(1));
    assert_eq!(col_ev["batches"][0]["victim_faction_id"], 2);
    assert_eq!(col_ev["batches"][0]["capturing_faction_id"], 1);
    assert_eq!(col_ev["batches"][0]["capturing_color_id"], 4);
    assert_eq!(col_ev["batches"][0]["captured_count"], 1);
    assert_eq!(col_ev["batches"][0]["cells"], serde_json::json!([[20, 20]]));
    {
        let b = state.board.read();
        assert_eq!(b.cells[isolated].faction_id, 1);
        assert_eq!(b.cells[isolated].color_id, 4);
        assert_eq!(b.cells[isolated].layers, 1);
        assert!(b.cell_encirclement.is_empty());
    }
    let rem_enc: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(rem_enc, 0);

    let cap_a: i64 = sqlx::query_scalar(
        "SELECT faction_a_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cap_a, 1);

    let (log_cat, log_target_fid, log_hl): (String, i64, Option<String>) = sqlx::query_as(
        "SELECT category, target_faction_id, highlight_cells FROM player_logs WHERE season_id = 1 AND summary LIKE '%包囲により%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cat, "war");
    assert_eq!(log_target_fid, 2);
    let hl_val: serde_json::Value =
        serde_json::from_str(log_hl.as_deref().expect("包囲陥落ログに範囲ハイライトが保存されるべき"))
            .unwrap();
    assert_eq!(hl_val, serde_json::json!({ "spans": [[20, 20, 20]] }));

    let notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 2 AND title = '包囲による領土陥落'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(notif_cnt, 1);
}

#[tokio::test]
async fn between_tick_capture_and_recapture_flushes_stale_cell_encirclement_from_db() {
    let pool = init_memory_db().await.unwrap();
    let sz = 250usize;
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);
    let target = board.idx(10, 10);
    board.cells[target].faction_id = 1;
    board.cells[target].color_id = 1;
    board.cells[target].layers = 1;
    board.cell_encirclement.insert(
        target,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 4,
        },
    );
    let state = Arc::new(AppState::new(test_config(), pool, board, params.clone(), 1));
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &state.board.read())
            .await
            .unwrap();
        let enc = state.board.read().cell_encirclement.clone();
        crate::db::replace_encirclement_in_tx(&mut tx, 1, &enc)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // 勢力2が奪取して直後に勢力1が奪還（この過程でセルは再び勢力1の非中核陸地に戻る）
    {
        let mut b = state.board.write();
        let mut c2 = b.cells[target];
        c2.faction_id = 2;
        c2.color_id = 2;
        b.apply_cell_diffs_in_place(&[(10, 10, c2)]);
        let mut c1 = b.cells[target];
        c1.faction_id = 1;
        c1.color_id = 1;
        b.apply_cell_diffs_in_place(&[(10, 10, c1)]);
        b.mark_chunk_dirty(10, 10);
        assert!(!b.cell_encirclement.contains_key(&target));
    }

    let flushed = state.flush_dirty_chunks().await.unwrap();
    assert!(flushed >= 1);

    let (reloaded, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !reloaded.cell_encirclement.contains_key(&target),
        "再ロード後に解除済みの包囲ティック数が復活しないべきです"
    );
}

#[tokio::test]
async fn regenerate_map_rejects_zero_height() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let legacy_params = MapGenParams {
        width: 250,
        height: 0,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 99,
    };
    assert!(state.regenerate_map(legacy_params).await.is_err());
    let stored = state.current_map_params();
    assert_eq!(stored.width, 250);
    assert_eq!(stored.height, 250);
}

#[tokio::test]
async fn execute_tick_deletes_pending_cleared_encirclement_cells_before_bulk_increment() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1の中核と、包囲中の2セル（セルA: 10,10 / セルB: 20,20）を配置
    let core_idx = board.idx(2, 2);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 1;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);

    let cell_a = board.idx(10, 10);
    board.cells[cell_a].faction_id = 1;
    board.cells[cell_a].color_id = 1;
    board.cells[cell_a].layers = 1;

    let cell_b = board.idx(20, 20);
    board.cells[cell_b].faction_id = 1;
    board.cells[cell_b].color_id = 1;
    board.cells[cell_b].layers = 1;

    // 勢力2の中核と、セルBを8近傍で完全包囲する勢力2領土を配置
    let f2_core = board.idx(50, 50);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((20 + dx) as usize, (20 + dy) as usize);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 2;
            board.cells[idx].layers = 1;
        }
    }

    board.cell_encirclement.insert(
        cell_a,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 1,
        },
    );
    board.cell_encirclement.insert(
        cell_b,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 1,
        },
    );

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        crate::db::sync_encirclement_diff_in_tx(
            &mut tx,
            1,
            &crate::db::prepare_encirclement_diff(&std::collections::HashMap::new(), &board.cell_encirclement),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, uid, uname) in [(1i64, "勢力1", 1i64, "u1"), (2i64, "勢力2", 2i64, "u2")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 10, 1, 0, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 5;
    state.game_rules.write().supply_cut_abandon_ticks = 0;
    {
        let mut b = state.board.write();
        let mut c2 = b.cells[cell_a];
        c2.faction_id = 2;
        c2.color_id = 2;
        b.apply_cell_diffs_in_place(&[(10, 10, c2)]);
        let mut c1 = b.cells[cell_a];
        c1.faction_id = 1;
        c1.color_id = 1;
        b.apply_cell_diffs_in_place(&[(10, 10, c1)]);
        b.mark_chunk_dirty(10, 10);
        assert!(!b.cell_encirclement.contains_key(&cell_a));
        assert!(!b.encirclement_cleared_cell_ids().is_empty());
    }

    // フラッシュなしでティック実行（セルBは包囲継続で ticks 1 -> 2 の一括加算経路に入る）
    state.execute_hourly_tick(true).await.unwrap();

    // SQLite 上からセルAの包囲行が確実に削除され、セルBのみ ticks=2 になっていること
    let row_a: Option<i64> = sqlx::query_scalar(
        "SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(cell_a as i64)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(row_a, None, "解除済みセルAがSQLiteに残留・誤加算されてはならない");

    let row_b: Option<i64> = sqlx::query_scalar(
        "SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(cell_b as i64)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(row_b, Some(2));
    assert!(state.board.read().encirclement_cleared_cell_ids().is_empty());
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
        summaries.iter().any(|s| s.starts_with("Tick #5 が完了した")),
        "自動凍結時のTick完了ログ番号は max_ticks(5) にクランプされるべき: {:?}",
        summaries
    );
    assert!(
        summaries.iter().any(|s| s.contains("最大 Tick に到達し")),
        "自動凍結移行ログが記録されるべき: {:?}",
        summaries
    );
}

#[tokio::test]
async fn encirclement_capture_extinction_records_top_capturing_faction_as_attacker() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);

    // 勢力1の中核と、勢力2の孤立非中核2マス (10,10)-(11,10) を完全包囲する勢力1マス群
    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    for y in 9..=11 {
        for x in 9..=12 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }
    for x in [10usize, 11] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'AttackerF1', 1, 1, 11, 1, 1, ?), (2, 1, 'VictimF2', 2, 2, 2, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for (uid, uname, fid) in [(1i64, "u1", 1i64), (2i64, "u2", 2i64)] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 1;
    let mut bcast_rx = state.broadcast_tx.subscribe();

    state.execute_hourly_tick(true).await.unwrap();

    let mut extinct_tick: Option<u64> = None;
    let mut collapse_tick: Option<u64> = None;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("faction_extinct") => {
                        extinct_tick = v.get("tick_number").and_then(|t| t.as_u64());
                        assert!(collapse_tick.is_none(), "faction_extinct は encirclement_collapsed より先に届くべき");
                    }
                    Some("encirclement_collapsed") => {
                        collapse_tick = v.get("tick_number").and_then(|t| t.as_u64());
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(extinct_tick.is_some(), "faction_extinct に tick_number が含まれるべき");
    assert_eq!(extinct_tick, collapse_tick, "同一Tickの滅亡と陥落で tick_number が一致するべき");

    let log_row: Option<(i64, String)> = sqlx::query_as(
        "SELECT target_faction_id, summary FROM player_logs WHERE season_id = 1 AND category = 'faction' AND faction_id = 2 ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    let (target_fid, summary) = log_row.expect("勢力2の滅亡ログが記録されているべき");
    assert_eq!(target_fid, 1, "包囲陥落で滅亡させた攻撃側勢力ID=1が記録されるべき");
    assert!(
        summary.contains("AttackerF1"),
        "滅亡ログ要約に攻撃側勢力名が含まれるべき: {}",
        summary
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
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, created_at)
                     VALUES (1,'u1','h',0,1,1,100,'all',?), (2,'u2','h',0,0,0,50,'all',?)")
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
async fn issue6_pending_extinct_faction_is_excluded_from_encirclement_and_dissolved_while_normal_revives_old_core() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1（起動復旧で解散待ち is_extinct=1, 中核0）が勢力2の孤立マス(10,10)を囲む。
    // (10,10) には勢力1の旧中核跡が残っているが、解散待ち勢力は包囲参加・旧中核復活してはならない。
    for (x, y) in [
        (9usize, 10usize), (11, 10), (10, 9), (10, 11),
        (9, 9), (11, 9), (9, 11), (11, 11),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
    }
    {
        let idx = board.idx(10, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
        board.cells[idx].old_core_faction = 1;
        board.cells[idx].set_old_core_ttl(5);
    }
    // 勢力2の本拠地（中核あり）
    {
        let idx = board.idx(50, 50);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    // 勢力3（通常勢力 is_extinct=0, 中核あり）が勢力4の孤立マス(30,30)を囲み、勢力3の旧中核跡がある
    for (x, y) in [
        (29usize, 30usize), (31, 30), (30, 29), (30, 31),
        (29, 29), (31, 29), (29, 31), (31, 31),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 3;
        board.cells[idx].color_id = 3;
        board.cells[idx].layers = 1;
    }
    let core29 = board.idx(29, 29);
    board.cells[core29].set_core(true);
    {
        let idx = board.idx(30, 30);
        board.cells[idx].faction_id = 4;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
        board.cells[idx].old_core_faction = 3;
        board.cells[idx].set_old_core_ttl(5);
    }
    {
        let idx = board.idx(70, 70);
        board.cells[idx].faction_id = 4;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES
         (1, 1, 'PendingExtinctF1', 1, 1, 8, 0, 1, 1, ?),
         (2, 1, 'EnemyF2', 2, 2, 2, 1, 0, 1, ?),
         (3, 1, 'NormalF3', 3, 3, 8, 1, 0, 1, ?),
         (4, 1, 'EnemyF4', 4, 4, 2, 1, 0, 1, ?)",
    )
    .bind(&now).bind(&now).bind(&now).bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for (uid, uname, fid) in [(1i64, "u1", 1i64), (2, "u2", 2), (3, "u3", 3), (4, "u4", 4)] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)")
            .bind(uid).bind(uname).bind(fid).bind(&now).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(uid).bind(&now).execute(&pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?), (1, 3, 4, 3, ?)",
    )
    .bind(&now).bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 1;

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert!(
        summary.newly_extinct_factions.contains(&1),
        "解散待ちの勢力1は同じTickで解散が確定されるべきです"
    );

    let b = state.board.read();
    // 勢力2のマス(10,10)は包囲陥落せず勢力2のまま維持されること（空き地にもならない）
    assert_eq!(b.cells[b.idx(10, 10)].faction_id, 2);
    // 解散した勢力1の旧領土(9,10)は空き地になること
    assert_eq!(b.cells[b.idx(9, 10)].faction_id, 0);
    // 通常勢力3は包囲陥落で(30,30)を奪い、旧中核復活を維持すること
    let c30 = b.cells[b.idx(30, 30)];
    assert_eq!(c30.faction_id, 3);
    assert!(c30.is_core(), "通常勢力の旧中核復活は維持されるべきです");
}

#[tokio::test]
async fn issue8_encirclement_capture_log_precedes_auto_paint_reinforcement_log_on_same_cell() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1が勢力2の孤立マス(10,10)を囲む（周囲は最大層数10にして、(10,10)だけ自動重ね塗り対象になるようにする）
    for (x, y) in [
        (9usize, 10usize), (11, 10), (10, 9), (10, 11),
        (9, 9), (11, 9), (9, 11), (11, 11),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 10;
    }
    let core9 = board.idx(9, 9);
    board.cells[core9].set_core(true);
    {
        let idx = board.idx(10, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
    }
    {
        let idx = board.idx(50, 50);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES
         (1, 1, 'CapturerF1', 1, 1, 8, 1, 1, 1, ?),
         (2, 1, 'VictimF2', 2, 2, 2, 1, 0, 1, ?)",
    )
    .bind(&now).bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    // ユーザー1は防衛重ね塗り設定（周囲マスは既に10層のため、包囲陥落で獲得した(10,10)だけが重ね塗り対象になる）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES
         (1, 'u1', 'h', 50, 1, 1, 100, 'all', 10, 'defend', ?),
         (2, 'u2', 'h', 10, 2, 0, 50, 'all', 0, 'default', ?)",
    )
    .bind(&now).bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for (uid, fid) in [(1i64, 1i64), (2, 2)] {
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(uid).bind(&now).execute(&pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 1;
    state.game_rules.write().max_layers = 10;

    state.execute_hourly_tick(true).await.unwrap();

    // (10,10) は包囲陥落(layer=1)後に自動重ね塗りされて layer >= 2 になっていること
    let cell = state.board.read().cells[state.board.read().idx(10, 10)];
    assert_eq!(cell.faction_id, 1);
    assert!(cell.layers >= 2, "包囲陥落後の同マスが自動重ね塗りされているべきです");

    let logs: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, category, summary FROM player_logs WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    let enc_id = logs
        .iter()
        .find(|(_, cat, sum)| cat == "war" && sum.contains("包囲により"))
        .map(|(id, _, _)| *id)
        .expect("包囲陥落ログが存在するべきです");
    let auto_id = logs
        .iter()
        .find(|(_, cat, sum)| cat == "territory" && sum.contains("自動塗り"))
        .map(|(id, _, _)| *id)
        .expect("自動塗りログが存在するべきです");
    assert!(
        enc_id < auto_id,
        "包囲陥落ログ(id={})は自動塗りログ(id={})より先に記録されるべきです",
        enc_id,
        auto_id
    );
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

async fn state_with_expiring_alliance_truce() -> AppState {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (idx_x, fid) in [(10usize, 1u16), (20, 2), (30, 3), (40, 4)] {
        let idx = board.idx(idx_x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name) in [(1i64, "AttackerA"), (2, "DefenderB"), (3, "AllyC"), (4, "Other")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 1, 1, 1, ?)",
        )
        .bind(fid).bind(name).bind(fid).bind(fid).bind(&now)
        .execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(fid).bind(format!("u{}", fid)).bind(fid).bind(&now)
        .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(fid).bind(&now)
            .execute(&pool).await.unwrap();
    }
    // 勢力2と勢力3が同盟1に所属
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'DefAlliance', 2)")
        .execute(&pool).await.unwrap();
    for (seat_id, fid, designated) in [(1i64, 2i64, 1i64), (2, 3, 0)] {
        sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id, designated) VALUES (?, 1, 1, ?, ?)")
            .bind(seat_id).bind(fid).bind(designated).execute(&pool).await.unwrap();
    }
    // 戦争 #1: 攻撃側1 vs 防衛側2（同盟1）。勢力3は不可侵(残1Tick)により war_wait 待機中。
    sqlx::query("INSERT INTO campaigns (id, season_id, started_at) VALUES (1, 1, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, attacking, joined, seat) VALUES
         (1, 1, 'AttackerA', 1, 1, NULL),
         (1, 2, 'DefenderB', 0, 1, 1),
         (1, 3, 'AllyC', 0, 1, 2)",
    )
    .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES (1, 1, 2, 1, ?, 1)",
    )
    .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO war_wait (war_id, attacker, defender) VALUES (1, 1, 3)")
        .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 3, 1, ?)",
    )
    .bind(&now).execute(&pool).await.unwrap();
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().ceasefire_duration_ticks = 20;
    state
}

#[tokio::test]
async fn simultaneous_alliance_defense_and_separate_ceasefire_broadcast_one_campaign_change() {
    let state = state_with_expiring_alliance_truce().await;
    let now = Utc::now().to_rfc3339();
    // 1と3の不可侵満了と同じTickで、別の戦争（1と4）の個別停戦が発効する。
    let mut tx = state.pool.begin().await.unwrap();
    crate::db::wars::declare(&mut tx, 1, 1, 4, &now).await.unwrap();
    sqlx::query("INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick) VALUES (1, 0, 1, 4, 1)")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let mut rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();
    let mut changes = 0;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if event["type"] == "campaign_changed" {
                changes += 1;
            }
        }
    }
    let notices: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM user_notifications WHERE user_id = 1 AND kind IN ('ceasefire', 'war') ORDER BY kind",
    )
    .fetch_all(&state.pool).await.unwrap();
    assert_eq!(notices, ["ceasefire", "war"]);
    assert_eq!(changes, 1);
}

#[tokio::test]
async fn issue10_same_tick_truce_expiry_and_joint_ceasefire_suppresses_war_start_log_and_notice() {
    let state = state_with_expiring_alliance_truce().await;
    // 同じTickで一括停戦が発効する予約を入れる（advance内で membership_clock が +1 されて 1 になる）
    sqlx::query("INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick) VALUES (1, 1, 1, 2, 1)")
        .execute(&state.pool).await.unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    // 確定後は (1, 3) は交戦しておらず、一括停戦による不可侵が再付与されていること
    let war_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_count, 0, "一括停戦発効後に (1, 3) の交戦が残ってはいけません");

    let new_truce: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 3",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(new_truce, Some(20), "一括停戦発効による不可侵再付与(20Tick)が維持されるべきです");

    // 「自動参戦」ログと「交戦を開始しました」通知が出ていないこと
    let resume_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%自動参戦%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(resume_log_count, 0, "確定時に交戦していない相手への自動参戦ログは記録されてはいけません");

    let war_start_notifs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND message LIKE '%交戦を開始しました%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_start_notifs, 0, "確定時に交戦していない相手へ交戦開始通知を出してはいけません");
}

#[tokio::test]
async fn protectorate_ap_tribute_splits_30pct_equally_across_suzerain_members_and_clamps_max_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (fid, x) in [(1u16, 10usize), (2, 20), (3, 30), (4, 40)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 100;
        ap_cfg.refill_max = 100;
        ap_cfg.max_ap = 250;
    }
    {
        let mut rules = state.game_rules.write();
        rules.protectorate_point_tribute_pct = 30;
    }
    let now = crate::db::now_rfc3339();

    // 勢力1(宗主国: メンバー2人 u1, u2), 勢力2(保護国A: メンバー2人 u3, u4),
    // 勢力3(保護国B: メンバー1人 u5), 勢力4(第三国: メンバー1人 u6), 無所属 u7
    for (uid, name, fid, start_ap) in [
        (1, "suz_1", 1, 100),
        (2, "suz_2", 1, 230), // max_ap=250 クランプ検証用
        (3, "protA_1", 2, 0),
        (4, "protA_2", 2, 0),
        (5, "protB_1", 3, 0),
        (6, "third_1", 4, 0),
        (7, "solo_1", 0, 0),
    ] {
        sqlx::query(
            "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(?,?,'x',?,?,?)",
        )
        .bind(uid)
        .bind(name)
        .bind(start_ap)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (fid, name, leader) in [(1, "宗主", 1), (2, "保護A", 3), (3, "保護B", 5), (4, "第三", 6)] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,created_at)
             VALUES(?,1,?,?,?,1,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(leader)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (fid, uid) in [(1, 1), (1, 2), (2, 3), (2, 4), (3, 5), (4, 6)] {
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,1,2,?),(1,1,3,?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO protectorate_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,4,2)")
        .execute(&state.pool)
        .await
        .unwrap();

    // AP上納は新仕様で廃止されたため、全メンバー通常補充 (100 AP) のままとなる
    state.execute_hourly_tick(true).await.unwrap();

    let aps: Vec<(i64, i64)> = sqlx::query_as("SELECT id, ap FROM users ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        aps,
        vec![
            (1, 200),
            (2, 250),
            (3, 100),
            (4, 100),
            (5, 100),
            (6, 100),
            (7, 100),
        ]
    );

    // protectorate_cooldowns も 2 -> 1 へ減算される
    let rem_cd: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM protectorate_cooldowns WHERE season_id=1 AND faction_id=4",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_cd, 1);
}

async fn setup_conditional_ceasefire_state() -> AppState {
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool, painter: u32| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 2;
        b.cells[idx].set_core(core);
        b.cell_development[idx] = 1;
        b.cell_painters[idx] = painter;
    };
    // A(1): (5..=8, 5), 中核 (5,5)
    set_cell(&mut board, 5, 5, 1, 1, true, 1);
    set_cell(&mut board, 6, 5, 1, 1, false, 1);
    set_cell(&mut board, 7, 5, 1, 1, false, 1);
    set_cell(&mut board, 8, 5, 1, 1, false, 1);
    // B(2): (9..=12, 5), 中核 (12,5)
    set_cell(&mut board, 9, 5, 2, 2, false, 2);
    set_cell(&mut board, 10, 5, 2, 2, false, 2);
    set_cell(&mut board, 11, 5, 2, 2, false, 2);
    set_cell(&mut board, 12, 5, 2, 2, true, 2);
    // D(3): B の保護国
    set_cell(&mut board, 20, 20, 3, 3, true, 3);

    let state = AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    for (id, name, color, terr, core) in [
        (1i64, "A", 1i64, 4i64, 1i64),
        (2, "B", 2, 4, 1),
        (3, "D", 3, 1, 1),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
             VALUES (?, ?, 'h', 100, ?, '2026')",
        )
        .bind(id)
        .bind(format!("u{id}"))
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(color)
        .bind(id)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 2, 3, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state
}

#[tokio::test]
async fn conditional_ceasefire_executes_territory_swap_and_protectorate_terms_atomically() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    // 戦争終了・不可侵期間開始
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 0);
    let truces: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truces, 1);

    // 盤面セル交換・色更新・塗り記録クリア・非中核維持
    {
        let board = state.board.read();
        let i8 = board.idx(8, 5);
        let i9 = board.idx(9, 5);
        assert_eq!(board.cells[i8].faction_id, 2);
        assert_eq!(board.cells[i8].color_id, 2);
        assert_eq!(board.cells[i8].layers, 2);
        assert!(!board.cells[i8].is_core());
        assert_eq!(board.cell_painters[i8], 0);
        assert_eq!(board.cells[i9].faction_id, 1);
        assert_eq!(board.cells[i9].color_id, 1);
        assert_eq!(board.cells[i9].layers, 2);
        assert!(!board.cells[i9].is_core());
        assert_eq!(board.cell_painters[i9], 0);
    }

    // 保護国関係: (2, 3) 解除・(1, 2) 成立
    let prots: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1 ORDER BY suzerain_faction_id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(prots, vec![(1, 2)]);

    // タイムラプスイベント・通知タイトル検証
    let notif_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = 1 AND user_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        notif_titles.iter().any(|t| t == "条件付き停戦発効"),
        "expected 条件付き停戦発効, got {notif_titles:?}"
    );
    let ev_kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM timelapse_events WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(ev_kinds.contains(&"war_ended".to_string()));
    assert!(ev_kinds.contains(&"cession".to_string()));
    assert!(ev_kinds.contains(&"protectorate_ended".to_string()));
    assert!(ev_kinds.contains(&"protectorate_formed".to_string()));
}

#[tokio::test]
async fn conditional_ceasefire_rolls_back_all_when_condition_becomes_unfulfillable() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    // 猶予期間中に B(2) が同盟へ加盟したため保護国化が不成立になる
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, 1, 'Ally', 9)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id) VALUES (1, 1, 2)")
        .execute(&state.pool)
        .await
        .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    // 交戦継続・不可侵なし・割譲と保護国解除も一切適用されない
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 1);
    let truces: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truces, 0);
    let prots: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(prots, vec![(2, 3)]);
    assert_eq!(state.board.read().cells[state.board.read().idx(9, 5)].faction_id, 2);
    let notif_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = 1 AND user_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        notif_titles.iter().any(|t| t == "停戦条件不成立"),
        "expected 停戦条件不成立, got {notif_titles:?}"
    );
}

#[tokio::test]
async fn conditional_ceasefire_handles_partial_loss_and_already_fulfilled_noop() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    // ケース1: 対象2マスのうち1マスが第三者に奪われても残存1マスが有効なら割譲して成立
    let state = setup_conditional_ceasefire_state().await;
    {
        let mut board = state.board.write();
        let i10 = board.idx(10, 5);
        board.cells[i10].faction_id = 3;
        board.cells[i10].color_id = 3;
        let cid = (5 / crate::board::CHUNK_SIZE) * board.chunks_x + (10 / crate::board::CHUNK_SIZE);
        board.mark_index_dirty_ids(&[cid]);
    }
    let terms = vec![CeasefireTerm::Cession {
        from_faction_id: 2,
        to_faction_id: 1,
        spans: vec![[5, 9, 10]],
        cell_count: 2,
        core_count: 0,
        bbox: Some([9, 5, 10, 5]),
    }];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    {
        let board = state.board.read();
        assert_eq!(board.cells[board.idx(9, 5)].faction_id, 1);
        assert_eq!(board.cells[board.idx(10, 5)].faction_id, 3);
    }

    // ケース2: 対象割譲が既に受取側所有＋保護国解除対象が既に解除済みなら no-op で成立
    let state2 = setup_conditional_ceasefire_state().await;
    {
        let mut board = state2.board.write();
        let i9 = board.idx(9, 5);
        board.cells[i9].faction_id = 1;
        board.cells[i9].color_id = 1;
        let cid = (5 / crate::board::CHUNK_SIZE) * board.chunks_x + (9 / crate::board::CHUNK_SIZE);
        board.mark_index_dirty_ids(&[cid]);
    }
    sqlx::query("DELETE FROM protectorates WHERE season_id = 1")
        .execute(&state2.pool)
        .await
        .unwrap();
    let noop_terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&noop_terms).unwrap())
    .execute(&state2.pool)
    .await
    .unwrap();
    state2.execute_hourly_tick(true).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state2.pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn same_tick_conditional_ceasefires_match_regardless_of_insert_order() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    async fn run_case(insert_protectorate_first: bool) -> (Vec<(i64, i64)>, Vec<(i64, i64)>, Vec<String>, Vec<String>) {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        for (x, y, fid, color, painter) in [
            (5, 5, 1u16, 1u8, 1u32), // C(1): B(2) の現宗主国
            (10, 5, 2, 2, 2),        // B(2): 保護国
            (11, 5, 3, 3, 3),        // A(3): B(2) を新たに保護国化したい（Bより上位にするため2マス・Bと隣接）
            (12, 5, 3, 3, 3),
            (20, 5, 4, 4, 4),        // D(4): A(3) の交戦相手
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = color;
            board.cells[idx].layers = 2;
            board.cells[idx].set_core(true);
            board.cell_painters[idx] = painter;
        }
        let state = AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            board,
            MapGenParams::default_with_seed(1),
            1,
        );
        *state.phase_override.write() = Some(SeasonPhase::Active);
        for (id, name, color) in [(1i64, "C", 1i64), (2, "B", 2), (3, "A", 3), (4, "D", 4)] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (?, ?, 'h', 100, ?, '2026')",
            )
            .bind(id)
            .bind(format!("u{id}"))
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
                 VALUES (?, 1, ?, ?, ?, ?, 1, 0, 1, '2026')",
            )
            .bind(id)
            .bind(name)
            .bind(color)
            .bind(id)
            .bind(if id == 3 { 2i64 } else { 1i64 })
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
                .bind(id)
                .bind(id)
                .execute(&state.pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at)
             VALUES (1, 1, 2, '2026'), (1, 3, 4, '2026')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 1, 2, '2026')",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let release_terms = serialize_terms(&[CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
            protectorate_name: Some("B".into()),
        }])
        .unwrap();
        let form_terms = serialize_terms(&[CeasefireTerm::Protectorate {
            suzerain_faction_id: 3,
            protectorate_faction_id: 2,
        }])
        .unwrap();

        let inserts = if insert_protectorate_first {
            [(3i64, 4i64, form_terms), (1i64, 2i64, release_terms)]
        } else {
            [(1i64, 2i64, release_terms), (3i64, 4i64, form_terms)]
        };
        for (sender, recipient, json) in inserts {
            sqlx::query(
                "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
                 VALUES (1, 0, ?, ?, 1, ?)",
            )
            .bind(sender)
            .bind(recipient)
            .bind(json)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        state.execute_hourly_tick(true).await.unwrap();

        let wars: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = 1 ORDER BY faction_a, faction_b",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let prots: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1 ORDER BY suzerain_faction_id, protectorate_faction_id",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let logs: Vec<String> = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE season_id = 1 ORDER BY id",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let notifs: Vec<String> = sqlx::query_scalar(
            "SELECT title || ':' || message FROM user_notifications WHERE season_id = 1 ORDER BY user_id, title, message",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        (wars, prots, logs, notifs)
    }

    let r1 = run_case(false).await;
    let r2 = run_case(true).await;

    assert_eq!(r1.0, Vec::<(i64, i64)>::new(), "両戦争とも発効すること");
    assert_eq!(r1.1, vec![(3, 2)], "C→B解放後にA→B保護国化が成立すること");
    assert_eq!(r1, r2, "保存順にかかわらず戦争・保護関係・ログ・通知が一致すること");
}

#[tokio::test]
async fn conditional_ceasefire_revalidates_protectorate_connectivity_after_cessions() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm, PROTECTORATE_CONNECTIVITY_ERR};

    // helper: A(1) の本土(2,2)/(3,2)/(4,2) と B(2) の本土(35,35) を離して配置する。
    // keep_second_contact が true なら A(1) の第2飛び地(35,36) を残す。
    // drop_before_tick が true なら発効前に唯一の飛び地(34,35) を消去する。
    async fn run_case(
        keep_second_contact: bool,
        drop_before_tick: bool,
    ) -> (bool, bool, i64, i64, u16, bool, bool) {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let mut set_cell = |x: usize, y: usize, fid: u16, color: u8, is_core: bool| {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = color;
            board.cells[idx].layers = 2;
            board.cells[idx].set_core(is_core);
            board.cell_painters[idx] = u32::from(fid);
        };
        // A(1) 本土（中核3マス）
        set_cell(2, 2, 1, 1, true);
        set_cell(3, 2, 1, 1, true);
        set_cell(4, 2, 1, 1, true);
        // A(1) の飛び地（B の中核 (35,35) に隣接する唯一の接点）
        if !drop_before_tick {
            set_cell(34, 35, 1, 1, false);
        }
        // 対照ケース用: A(1) の第2の接点
        if keep_second_contact {
            set_cell(35, 36, 1, 1, false);
        }
        // B(2) 本土（中核1マス）
        set_cell(35, 35, 2, 2, true);
        // 既存保護国関係の確認用: 離れた C(3) -> D(4)
        set_cell(45, 5, 3, 3, true);
        set_cell(46, 5, 3, 3, true);
        set_cell(5, 45, 4, 4, true);

        let state = AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            board,
            MapGenParams::default_with_seed(1),
            1,
        );
        *state.phase_override.write() = Some(SeasonPhase::Active);
        for (id, name, color, terr, core, pts) in [
            (1i64, "A", 1i64, 4i64, 3i64, 100i64),
            (2, "B", 2, 1, 1, 50),
            (3, "C", 3, 2, 1, 100),
            (4, "D", 4, 1, 1, 50),
        ] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (?, ?, 'h', 100, ?, '2026')",
            )
            .bind(id)
            .bind(format!("u{id}"))
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, is_extinct, ever_had_territory, created_at)
                 VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, '2026')",
            )
            .bind(id)
            .bind(name)
            .bind(color)
            .bind(id)
            .bind(terr)
            .bind(core)
            .bind(pts)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')",
            )
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
            .execute(&state.pool)
            .await
            .unwrap();
        // 既存の保護国関係 (C -> D): 地理的に離れていても解除されないことを確認
        sqlx::query("INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at) VALUES (1, 3, 4, '2026')")
            .execute(&state.pool)
            .await
            .unwrap();

        let terms = serialize_terms(&[
            CeasefireTerm::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[35, 34, 34]],
                cell_count: 1,
                core_count: 0,
                bbox: Some([34, 35, 34, 35]),
            },
            CeasefireTerm::PointTransfer {
                from_faction_id: 2,
                to_faction_id: 1,
                amount: 10,
            },
            CeasefireTerm::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            },
        ])
        .unwrap();
        sqlx::query(
            "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
             VALUES (1, 0, 1, 2, 1, ?)",
        )
        .bind(terms)
        .execute(&state.pool)
        .await
        .unwrap();

        state.execute_hourly_tick(true).await.unwrap();

        let war_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let ab_prot: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=2)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let cd_prot: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=1 AND suzerain_faction_id=3 AND protectorate_faction_id=4)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE season_id=1 AND id=1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE season_id=1 AND id=2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let enclave_owner = {
            let b = state.board.read();
            b.cells[b.idx(34, 35)].faction_id
        };
        let fail_logged: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM player_logs WHERE season_id=1 AND summary LIKE ?)",
        )
        .bind(format!("%{PROTECTORATE_CONNECTIVITY_ERR}%"))
        .fetch_one(&state.pool)
        .await
        .unwrap();
        (war_exists, ab_prot, a_pts, b_pts, enclave_owner, cd_prot, fail_logged)
    }

    // 1. 唯一の接点を割譲して切断 → すべて未適用・戦争継続・既存C->Dは維持
    let (war, ab, a_pts, b_pts, owner, cd, fail_log) = run_case(false, false).await;
    assert!(war, "唯一の接点を譲って切断する複合停戦は不成立で戦争継続");
    assert!(!ab, "保護国化されないこと");
    assert_eq!(owner, 1, "割譲も適用されないこと");
    assert!(b_pts >= 50 && a_pts < 110 + 30, "ポイント移譲も適用されないこと (a={a_pts}, b={b_pts})");
    assert!(cd, "既存の保護国関係は切断だけで解除されないこと");
    assert!(fail_log, "不成立理由に地理条件エラーが記録されること");

    // 2. 対照: 第2接点が残る → 割譲・保護国化・停戦がすべて成立
    let (war2, ab2, _a2, _b2, owner2, cd2, _fl2) = run_case(true, false).await;
    assert!(!war2, "接点が残る複合停戦は成立して戦争終了");
    assert!(ab2, "保護国化が成立すること");
    assert_eq!(owner2, 2, "割譲が適用されること");
    assert!(cd2, "既存の保護国関係が維持されること");

    // 3. 承認後に接点を失ったケース → 発効時に不成立・既存C->Dは維持
    let (war3, ab3, _a3, _b3, _owner3, cd3, _fl3) = run_case(false, true).await;
    assert!(war3, "承認後に接点を失った場合は不成立で戦争継続");
    assert!(!ab3, "保護国化されないこと");
    assert!(cd3, "既存の保護国関係が維持されること");
}

#[tokio::test]
async fn execute_tick_non_allied_protectorate_support_invade_succeeds_for_targeted_and_all() {
    async fn run_case(mode: &str) {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let terrain = vec![1u8; 50 * 50];
        let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

        // 宗主国(1): 敵(3)から離れた位置
        let f1_core = board.idx(2, 2);
        board.cells[f1_core].faction_id = 1;
        board.cells[f1_core].color_id = 1;
        board.cells[f1_core].layers = 1;
        board.cells[f1_core].set_core(true);

        // 保護国(2): 敵(3)と隣接
        let f2_core = board.idx(10, 10);
        board.cells[f2_core].faction_id = 2;
        board.cells[f2_core].color_id = 5;
        board.cells[f2_core].layers = 1;
        board.cells[f2_core].set_core(true);

        // 敵(3): 保護国(2)の隣に通常マス+別位置中核
        let f3_target = board.idx(11, 10);
        board.cells[f3_target].faction_id = 3;
        board.cells[f3_target].color_id = 3;
        board.cells[f3_target].layers = 1;
        let f3_core = board.idx(12, 10);
        board.cells[f3_core].faction_id = 3;
        board.cells[f3_core].color_id = 3;
        board.cells[f3_core].layers = 1;
        board.cells[f3_core].set_core(true);

        {
            let mut tx = begin_immediate(&pool).await.unwrap();
            crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        let now = Utc::now().to_rfc3339();
        for (fid, name, color, used, terr, core, uid, uname) in [
            (1i64, "宗主", 1i64, 1i64, 1i64, 1i64, 1i64, "u1"),
            (2i64, "保護", 5i64, 2i64, 1i64, 1i64, 2i64, "u2"),
            (3i64, "敵国", 3i64, 1i64, 2i64, 1i64, 3i64, "u3"),
        ] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, initial_core_used, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, allow_auto_paint, created_at)
                 VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, 1, ?)",
            )
            .bind(fid)
            .bind(name)
            .bind(color)
            .bind(used)
            .bind(uid)
            .bind(terr)
            .bind(core)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
            )
            .bind(uid)
            .bind(uname)
            .bind(fid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
                .bind(fid)
                .bind(uid)
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
        }

        // 宗主国(1)のユーザーだけ自動塗り(invade)を有効化し、同盟支援ONのまま実行する
        let targets_json = if mode == "targeted" {
            r#"{"cells":[{"x":11,"y":10}],"alliance_support":true}"#
        } else {
            r#"{"alliance_support":true}"#
        };
        sqlx::query(
            "UPDATE users
             SET auto_paint_enabled = 1,
                 auto_paint_pct = 100,
                 auto_paint_ap_mode = 'pct',
                 auto_paint_mode = ?,
                 auto_paint_targets = ?,
                 auto_paint_strategy = 'invade',
                 auto_paint_strategy_faction_id = 3
             WHERE id = 1",
        )
        .bind(mode)
        .bind(targets_json)
        .execute(&pool)
        .await
        .unwrap();

        // 非同盟の保護関係を作成
        sqlx::query(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 1, 2, ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        // 正規防衛戦: 敵(3)が保護国(2)へ宣戦し、宗主国(1)が保護関係で自動防衛参戦
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::wars::declare_at_tick(&mut tx, 1, 3, 2, &now, 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.game_rules.write().initial_core_quota = 3;
        {
            let mut ap_cfg = state.ap_config.write();
            ap_cfg.refill_min = 0;
            ap_cfg.refill_max = 0;
            ap_cfg.max_ap = 100;
        }

        let u1_ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let u2_ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let f2_used_before: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
                .fetch_one(&state.pool)
                .await
                .unwrap();

        state.execute_hourly_tick(true).await.unwrap();

        let (owner, color) = {
            let b = state.board.read();
            let c = b.cells[f3_target];
            (c.faction_id, c.color_id)
        };
        assert_eq!(owner, 2, "mode={mode}: 奪取マスは受益国(保護国2)に帰属すること");
        assert_eq!(color, 5, "mode={mode}: 奪取マスは受益国(保護国2)の色ID=5になること");

        let u1_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let u2_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let f2_used_after: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
                .fetch_one(&state.pool)
                .await
                .unwrap();

        assert!(u1_ap_after < u1_ap_before, "mode={mode}: 実行者(宗主国1)のみAPを消費すること");
        assert!(u2_ap_after >= u2_ap_before, "mode={mode}: 受益国(保護国2)のAPは消費されないこと");
        assert_eq!(f2_used_after, f2_used_before, "mode={mode}: 敵領奪取では受益国の初期中核枠は不正にリセット/消費されないこと");
    }

    run_case("targeted").await;
    run_case("all").await;
}

#[tokio::test]
async fn execute_tick_non_allied_protectorate_support_uses_beneficiary_initial_core_quota() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let terrain = vec![1u8; 50 * 50];
    let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

    // 宗主国(1): 敵(3)から離れた位置
    let f1_core = board.idx(2, 2);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    // 保護国(2): 中核(10,10) + 旧中核履歴を持つ非中核の昇格候補2マス(11,9), (11,11)
    let f2_core = board.idx(10, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 5;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let promo_a = board.idx(11, 9);
    let promo_b = board.idx(11, 11);
    for idx in [promo_a, promo_b] {
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = 1;
        board.cells[idx].old_core_faction = 2;
        board.cells[idx].set_old_core_ttl(5);
    }

    // 敵(3): (11,10) は保護国(2)の旧中核（奪還で連結昇格が発火する）
    let f3_target = board.idx(11, 10);
    board.cells[f3_target].faction_id = 3;
    board.cells[f3_target].color_id = 3;
    board.cells[f3_target].layers = 1;
    board.cells[f3_target].old_core_faction = 2;
    board.cells[f3_target].set_old_core_ttl(5);
    let f3_core = board.idx(12, 10);
    board.cells[f3_core].faction_id = 3;
    board.cells[f3_core].color_id = 3;
    board.cells[f3_core].layers = 1;
    board.cells[f3_core].set_core(true);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    // 受益国(2)は initial_core_used = 2（上限3のため残枠1）
    for (fid, name, color, used, terr, core, uid, uname) in [
        (1i64, "宗主", 1i64, 1i64, 1i64, 1i64, 1i64, "u1"),
        (2i64, "保護", 5i64, 2i64, 3i64, 1i64, 2i64, "u2"),
        (3i64, "敵国", 3i64, 1i64, 2i64, 1i64, 3i64, "u3"),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, initial_core_used, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, allow_auto_paint, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(used)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }

    sqlx::query(
        "UPDATE users
         SET auto_paint_enabled = 1,
             auto_paint_pct = 100,
             auto_paint_ap_mode = 'pct',
             auto_paint_mode = 'targeted',
             auto_paint_targets = '{\"cells\":[{\"x\":11,\"y\":10}],\"alliance_support\":true}',
             auto_paint_strategy = 'invade',
             auto_paint_strategy_faction_id = 3
         WHERE id = 1",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = begin_immediate(&pool).await.unwrap();
    crate::db::wars::declare_at_tick(&mut tx, 1, 3, 2, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().initial_core_quota = 3;
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 0;
        ap_cfg.refill_max = 0;
        ap_cfg.max_ap = 100;
    }

    state.execute_hourly_tick(true).await.unwrap();

    let (target_owner, target_color, target_is_core, promoted_count) = {
        let b = state.board.read();
        let c = b.cells[f3_target];
        let promoted = [promo_a, promo_b]
            .into_iter()
            .filter(|&idx| b.cells[idx].is_core())
            .count();
        (c.faction_id, c.color_id, c.is_core(), promoted)
    };
    assert_eq!(target_owner, 2);
    assert_eq!(target_color, 5);
    assert!(target_is_core, "受益国の旧中核奪還で中核として復活すること");
    assert_eq!(promoted_count, 1, "受益国の残枠1の分だけ連結昇格すること");

    let f1_used_after: i64 = sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let f2_used_after: i64 = sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u1_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u2_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_used_after, 1, "実行者の中核枠は変化しないこと");
    assert_eq!(f2_used_after, 3, "受益国の中核枠が2→3に消費されること");
    assert!(u1_ap_after < 50, "実行者のみAPを消費すること");
    assert_eq!(u2_ap_after, 50, "受益国のAPは消費されないこと");
}

#[tokio::test]
async fn execute_tick_skips_protectorate_tribute_when_suzerain_already_extinct_from_reconcile() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let terrain = vec![1u8; 50 * 50];
    let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

    // 保護国(2)のみ生存（中核あり）。宗主国(1)は復旧で既に is_extinct=1 済み（盤面領土0）。
    let f2_core = board.idx(10, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, terr, core, extinct, uid, uname) in [
        (1i64, "滅亡済み宗主", 0i64, 0i64, 1i64, 1i64, "u1"),
        (2i64, "生存保護国", 1i64, 1i64, 0i64, 2i64, "u2"),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .bind(extinct)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().protectorate_point_tribute_pct = 50;
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 10;
        ap_cfg.refill_max = 10;
        ap_cfg.max_ap = 100;
    }

    state.execute_hourly_tick(true).await.unwrap();

    let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u2_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u1_ap, 20, "滅亡確定済み宗主国にも通常補充分(10)が入り上納分は加算されないこと");
    assert_eq!(u2_ap, 20, "生存保護国にも通常補充分(10)がそのまま入り上納されないこと");
}

#[tokio::test]
async fn execute_tick_adds_faction_points_syncs_income_decrements_cd_and_halves_encircled_dev() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 50,
        height: 50,
        land_ratio_pct: 100,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();
    // 勢力1: 中核 (5,5) 開発度 2 -> (1+2)*3 = 9、通常 (6,5) 開発度 4 -> 5
    // 包囲用の壁 (19..=21, 19..=21) のうち8マス -> 各 1 = 8
    // 合計 9 + 5 + 8 = 22 / Tick
    let c1 = board.idx(5, 5);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(5, 5, 2);

    let n1 = board.idx(6, 5);
    board.cells[n1].faction_id = 1;
    board.cells[n1].color_id = 1;
    board.cells[n1].layers = 1;
    board.set_development_in_place(6, 5, 4);

    for y in 19..=21 {
        for x in 19..=21 {
            if x == 20 && y == 20 {
                continue;
            }
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }

    // 勢力2: 本拠中核 (40,40) 開発度 0 -> 3、孤立非中核 (20,20) 開発度 11 -> 12
    let c2 = board.idx(40, 40);
    board.cells[c2].faction_id = 2;
    board.cells[c2].color_id = 2;
    board.cells[c2].layers = 1;
    board.cells[c2].set_core(true);

    let iso = board.idx(20, 20);
    board.cells[iso].faction_id = 2;
    board.cells[iso].color_id = 2;
    board.cells[iso].layers = 1;
    board.set_development_in_place(20, 20, 11);

    for (fid, name, color, terr, core, cd) in [
        (1i64, "勢力A", 1i64, 10i64, 1i64, 3i64),
        (2i64, "勢力B", 2i64, 2i64, 1i64, 0i64),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, ap_grant_cooldown_ticks, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(cd)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 1;

    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();

    // 包囲陥落により (20,20) は勢力1へ移り、開発度 11 -> 1 (リセット)
    assert_eq!(state.board.read().cells[iso].faction_id, 1);
    assert_eq!(state.board.read().development_at(20, 20), 1);

    // 産出量: 勢力1 = 中核(2,2) dev=1 -> 10、勢力2 = 中核(40,40) dev=1 -> 10（現段階ではまだ毎Tick加算）
    let (p1, cd1): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let (p2, cd2): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cd1, 2);
    assert_eq!(cd2, 0);
    assert!(p1 >= 0 && p2 >= 0);

    // GET /api/board/development で gzip 開発度スナップショットが取得できること
    let addr: std::net::SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let resp = crate::api::board_development_snapshot(
        axum::extract::ConnectInfo(addr),
        axum::extract::State(std::sync::Arc::new(state)),
        axum::http::HeaderMap::new(),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let mut decoder = flate2::read::GzDecoder::new(&body[..]);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    assert_eq!(raw.len(), 50 * 50);
    assert_eq!(raw[5 * 50 + 5], 2);
    assert_eq!(raw[20 * 50 + 20], 1);
}

#[tokio::test]
async fn conditional_ceasefire_point_transfer_uses_post_income_and_pre_cession_income() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    state.game_rules.write().point_settlement_interval_ticks = 1;
    // A(1): 中核1(dev=1) + 占領地3 => 純利益 10 - 3 = 7。開始残高 7 + 7 = 14 >= 14 で成立。
    // B(2): 純利益 7 + 保護国D(3)純利益10の50%(=5) = 12。移譲後 (0, 12 + 14) = (0, 26)。
    sqlx::query("UPDATE factions SET points = 7 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 2,
            amount: 14,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 0);
    let a_pts: i64 =
        sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let b_pts: i64 =
        sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((a_pts, b_pts), (0, 26));
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 2);
}

#[tokio::test]
async fn conditional_ceasefire_point_transfer_fails_when_insufficient_even_after_income() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    state.game_rules.write().point_settlement_interval_ticks = 1;
    // A(1): 開始残高 6 + 今 Tick 純利益 7 = 13 < 14 のため停戦不成立・戦争継続
    sqlx::query("UPDATE factions SET points = 6 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 2,
            amount: 14,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 1, "残高不足の賠償条件では戦争が継続するべき");
    let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(a_pts, 13);
    assert_eq!(b_pts, 12);
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 1);
}

#[tokio::test]
async fn unknown_or_corrupt_ceasefire_terms_do_not_execute_unconditional_or_partial() {
    // 1) 未知タグ混在（割譲 + 未知タグ）は不成立となり、戦争継続・割譲未適用・ポイント移譲なし
    let state = setup_conditional_ceasefire_state().await;
    sqlx::query("UPDATE factions SET points = 20 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 5 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '[{\"kind\":\"cession\",\"from_faction_id\":1,\"to_faction_id\":2,\"spans\":[[5,8,8]],\"cell_count\":1,\"core_count\":0,\"bbox\":[8,5,8,5]},{\"kind\":\"future_reparation\",\"amount\":10}]')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 1, "未知タグ混在の停戦は無条件成立や一部適用をせず戦争を継続するべき");
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 1);
    let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!((a_pts, b_pts), (20, 5));

    // 2) 壊れた非空 JSON も無条件停戦にせず戦争を継続する
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '{broken')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let wars_after_corrupt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(wars_after_corrupt, 1);

    // 3) 明示的な "[]"（正式な無条件停戦）は従来どおり成立する
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '[]')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let wars_after_uncond: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(wars_after_uncond, 0);
}

#[tokio::test]
async fn settlement_runs_every_10_ticks_with_step1_core_expiring_old_core_and_excludes_auto_paint() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1: 本拠中核 (10,10) dev=1 (+10)
    //        (11,10) 自然中核化まであと1Tick (tick=9, 10Tick目で昇格 -> 今回から+10)
    //        (12,10) 戦争相手2の旧中核 (old_core_ttl=1 -> 10Tick目の決算では2倍維持費=2、その後Step3でTTL失効)
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(10, 10, 1);

    let promoting = board.idx(11, 10);
    board.cells[promoting].faction_id = 1;
    board.cells[promoting].color_id = 1;
    board.cells[promoting].layers = 1;
    board.cells[promoting].set_assimilation_ticks(9);
    board.set_development_in_place(11, 10, 1);

    let expiring = board.idx(12, 10);
    board.cells[expiring].faction_id = 1;
    board.cells[expiring].color_id = 1;
    board.cells[expiring].layers = 1;
    board.cells[expiring].old_core_faction = 2;
    board.cells[expiring].set_old_core_ttl(10); // Tick1..9で1減りTick10開始時に1
    board.set_development_in_place(12, 10, 1);

    // 勢力2: 離れた本拠中核 (40,40) dev=1
    let c2 = board.idx(40, 40);
    board.cells[c2].faction_id = 2;
    board.cells[c2].color_id = 2;
    board.cells[c2].layers = 1;
    board.cells[c2].set_core(true);
    board.set_development_in_place(40, 40, 1);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.assimilation_required_ticks = 19; // Tick1..9ではまだ昇格せず、Tick10で19に到達(9+10)
        r.point_settlement_interval_ticks = 10;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
        ap.max_ap = 100;
    }
    for (fid, name, terr, core) in [(1i64, "F1", 3i64, 1i64), (2i64, "F2", 1i64, 1i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 0, ?, ?)",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // Tick 1..9: 決算なし
    for t in 1..=9u16 {
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), t);
        let pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(pts, 0, "Tick {t} では決算しないべき");
    }
    assert_eq!(state.board.read().cells[expiring].old_core_ttl(), 1);
    assert!(!state.board.read().cells[promoting].is_core());

    // Tick 10 だけ勢力1のユーザーに自動塗りを有効化し、Step5での拡張分が今回決算に含まれないことを確認する
    let auto_targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 13, "y": 10}]
    })
    .to_string();
    sqlx::query(
        "UPDATE users SET ap = 10, auto_paint_enabled = 1, auto_paint_pct = 100, auto_paint_mode = 'targeted', auto_paint_target_layers = 1, auto_paint_targets = ? WHERE id = 1",
    )
    .bind(&auto_targets)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();

    // Tick 10 決算: 中核 (10,10)=+10, Step1昇格 (11,10)=+10, 失効直前敵旧中核 (12,10)=-2 => +18 (自動塗り(13,10)は除外)
    let pts10: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts10, 18);
    assert_eq!(state.board.read().cells[promoting].is_core(), true);
    assert_eq!(state.board.read().cells[expiring].old_core_ttl(), 0);
    assert_eq!(state.board.read().cells[expiring].old_core_faction, 0);
    let auto_idx = state.board.read().idx(13, 10);
    assert_eq!(state.board.read().cells[auto_idx].faction_id, 1);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);

    let mut saw_settled = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if v["type"] == "hourly_tick" {
                    assert_eq!(v["settled"], true);
                    assert_eq!(v["next_point_settlement_in_ticks"], 10);
                    saw_settled = true;
                }
            }
        }
    }
    assert!(saw_settled);

    // Tick 11: 決算なし
    state.execute_hourly_tick(true).await.unwrap();
    let pts11: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts11, 18);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn deficit_halves_ap_refill_same_tick_for_players_and_auto_paint_and_recovers_on_surplus() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1: 中核1(dev=1 -> +10) + 占領地12(距離<=15 -> -12) => 純増減 -2
    let core = board.idx(10, 10);
    board.cells[core].faction_id = 1;
    board.cells[core].color_id = 1;
    board.cells[core].layers = 1;
    board.cells[core].set_core(true);
    board.set_development_in_place(10, 10, 1);
    for dx in 1..=12usize {
        let idx = board.idx(10 + dx, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.point_settlement_interval_ticks = 1;
        r.assimilation_required_ticks = 100;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 15;
        ap.refill_max = 15;
        ap.max_ap = 100;
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, created_at)
         VALUES (1, 1, 'Deficit', 1, 1, 13, 1, 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // u1: 自動塗りなし(補充APそのまま確認)、u2: 自動塗り100%(7APのみ使えることを確認)
    let auto_targets = serde_json::json!({
        "rects": [{ "x1": 10, "y1": 11, "x2": 21, "y2": 11 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (2, 'u2', 'h', 0, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&auto_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (1, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1Tick目: 残高 0 + 10 - 12 = -2 -> 同一Tickの補充 15 -> 7 (切り捨て)、自動塗りも最大7マス
    state.execute_hourly_tick(true).await.unwrap();
    let pts1: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts1, -2);
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 7, "赤字確定Tickから補充APは15->7に切り捨て半減するべき");
    assert_eq!(ap2, 0, "自動塗りも7AP全額を消費しているべき");
    let painted_row11 = (10..=21usize)
        .filter(|&x| state.board.read().cells[state.board.read().idx(x, 11)].faction_id == 1)
        .count();
    assert_eq!(painted_row11, 7, "自動塗りに使われた予算も半減後の7APであるべき");

    // 2Tick目: 残高を 20 へ戻して黒字着地すると同一Tickから通常補充 15 AP に復帰する
    sqlx::query("UPDATE factions SET points = 20 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 0, auto_paint_enabled = 0 WHERE id IN (1, 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let ap1_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1_after, 15, "残高が0以上に復帰したTickから通常補充15APに戻るべき");
}

#[tokio::test]
async fn protectorate_settlement_transfers_50pct_positive_net_profit_only_and_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 宗主国1: 中核(5,5) dev=1 (+10)
    let c1 = board.idx(5, 5);
    board.cells[c1].faction_id = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(5, 5, 1);

    // 保護国2(黒字奇数): 中核(15,15) dev=4 (+100) + (16,15) dev=1 (+10) - 占領地9マス (-9) => 純利益 101 -> 宗主50 / 保護51
    let c2a = board.idx(15, 15);
    board.cells[c2a].faction_id = 2;
    board.cells[c2a].set_core(true);
    board.set_development_in_place(15, 15, 4);
    let c2b = board.idx(16, 15);
    board.cells[c2b].faction_id = 2;
    board.cells[c2b].set_core(true);
    board.set_development_in_place(16, 15, 1);
    for dx in 1..=9usize {
        let idx = board.idx(16 + dx, 15);
        board.cells[idx].faction_id = 2;
    }

    // 保護国3(赤字): 中核(30,30) dev=1 (+10) - 占領地11マス (-11) => 純利益 -1 -> 移転なし
    let c3 = board.idx(30, 30);
    board.cells[c3].faction_id = 3;
    board.cells[c3].set_core(true);
    board.set_development_in_place(30, 30, 1);
    for dx in 1..=11usize {
        let idx = board.idx(30 + dx, 30);
        board.cells[idx].faction_id = 3;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.point_settlement_interval_ticks = 1;
        r.protectorate_point_tribute_pct = 50;
        r.assimilation_required_ticks = 100;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 20;
        ap.refill_max = 20;
        ap.max_ap = 100;
    }
    for (fid, name, terr, core) in [(1i64, "宗主", 1i64, 1i64), (2, "保護黒字", 11, 2), (3, "保護赤字", 12, 1)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 0, ?, ?)")
            .bind(fid)
            .bind(format!("p{fid}"))
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?), (1, 1, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let pts: Vec<(i64, i64)> = sqlx::query_as("SELECT id, points FROM factions ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts, vec![(1, 60), (2, 51), (3, -1)]);

    let aps: Vec<(i64, i64)> = sqlx::query_as("SELECT id, ap FROM users ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(aps, vec![(1, 20), (2, 20), (3, 10)], "AP上納なし・赤字保護国3のみ半減");

    let transfer_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%純利益 50 ポイントが移転された%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(transfer_logs, 1);
}

#[tokio::test]
async fn settlement_persists_across_restart_manual_tick_and_resets_on_rollover() {
    let dir = std::env::temp_dir().join(format!("seiryokuzu-settle-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("test.sqlite");
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(10, 10, 1);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, created_at)
         VALUES (1, 1, 'Persist', 1, 1, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE game_settings SET value = '9' WHERE key = 'point_settlement_elapsed_ticks'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let reopened = crate::db::init_db(&db_path).await.unwrap();
    let (loaded_board, loaded_params) = crate::db::load_or_init_board(&reopened, 1, None).await.unwrap();
    let state = AppState::new(test_config(), reopened, loaded_board, loaded_params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let elapsed_saved: u16 = crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks")
        .await
        .unwrap()
        .parse()
        .unwrap();
    state.point_settlement_elapsed_ticks.store(elapsed_saved, Ordering::Release);
    state.game_rules.write().point_settlement_interval_ticks = 10;

    // 手動Tick1回でelapsed=9->10到達し決算される
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();
    let pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts, 10);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);
    assert_eq!(
        crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks").await.as_deref(),
        Some("0")
    );

    // マップ再生成／シーズンリセットで elapsed が 0 にリセットされる
    state.point_settlement_elapsed_ticks.store(7, Ordering::Release);
    crate::db::save_setting(&state.pool, "point_settlement_elapsed_ticks", "7").await.unwrap();
    state.regenerate_map(loaded_params.clone()).await.unwrap();
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);
    assert_eq!(
        crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks").await.as_deref(),
        Some("0")
    );
    drop(state);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn extinction_loot_awards_half_positive_and_zero_for_non_positive_across_encirclement_and_auto_paint() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1(攻撃): (10,10) 中核 + (20,20) の包囲壁（(19,19)を中核にして壁が補給切れしないようにする）
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    let w_core = board.idx(19, 19);
    board.cells[w_core].faction_id = 1;
    board.cells[w_core].color_id = 1;
    board.cells[w_core].layers = 1;
    board.cells[w_core].set_core(true);
    for y in 19..=21usize {
        for x in 19..=21usize {
            if x != 20 || y != 20 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                board.cells[idx].layers = 1;
            }
        }
    }
    // 勢力2(包囲滅亡対象, 残高101 -> +50): 孤立非中核 (20,20) のみ（中核なし）
    let v2 = board.idx(20, 20);
    board.cells[v2].faction_id = 2;
    board.cells[v2].color_id = 2;
    board.cells[v2].layers = 1;
    // 勢力3(自動塗り滅亡対象, 残高-100 -> 0): 中核 (11,10)
    let v3 = board.idx(11, 10);
    board.cells[v3].faction_id = 3;
    board.cells[v3].color_id = 3;
    board.cells[v3].layers = 1;
    board.cells[v3].set_core(true);
    // 勢力4(自動塗り滅亡対象, 残高0 -> 0): 中核 (10,11)
    let v4 = board.idx(10, 11);
    board.cells[v4].faction_id = 4;
    board.cells[v4].color_id = 4;
    board.cells[v4].layers = 1;
    board.cells[v4].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.encirclement_capture_ticks = 1;
        r.supply_cut_abandon_ticks = 0;
        r.point_settlement_interval_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    for (fid, name, terr, core, pts) in [
        (1i64, "Att", 9i64, 2i64, 0i64),
        (2, "VicEncPos", 1, 1, 101),
        (3, "VicAutoNeg", 1, 1, -100),
        (4, "VicAutoZero", 1, 1, 0),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(pts)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for other in [2i64, 3, 4] {
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, ?, ?)")
            .bind(other)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 11, "y": 10}, {"x": 10, "y": 11}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (1, 'att_auto', 'h', 100, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let att_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(att_pts, 50, "包囲滅亡101->+50、自動塗り滅亡-100->0、0->0 となり合計+50になるべき");
    let loot_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%滅ぼした報酬として%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(loot_logs, 1);
}

#[tokio::test]
async fn auto_paint_mixed_independent_enemy_relieves_encirclement_when_supply_cut_off() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);

    // 勢力A(1): (5,5) 中核 + (20,20) を囲む外周8マス（(19,19)を中核にして補給維持）
    let a_core = board.idx(5, 5);
    board.cells[a_core].faction_id = 1;
    board.cells[a_core].color_id = 1;
    board.cells[a_core].layers = 1;
    board.cells[a_core].set_core(true);
    for y in 19..=21usize {
        for x in 19..=21usize {
            if x == 20 && y == 20 {
                continue;
            }
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
            if x == 19 && y == 19 {
                board.cells[idx].set_core(true);
            }
        }
    }

    // 勢力B(2): (22,20) 中核（自動塗りで A の外周 (21,20) を奪う独立勢力）
    let b_core = board.idx(22, 20);
    board.cells[b_core].faction_id = 2;
    board.cells[b_core].color_id = 2;
    board.cells[b_core].layers = 1;
    board.cells[b_core].set_core(true);

    // 勢力D(3): 本拠中核 (40,40) + 包囲されている非中核 (20,20)
    let d_core = board.idx(40, 40);
    board.cells[d_core].faction_id = 3;
    board.cells[d_core].color_id = 3;
    board.cells[d_core].layers = 1;
    board.cells[d_core].set_core(true);
    let d_enc = board.idx(20, 20);
    board.cells[d_enc].faction_id = 3;
    board.cells[d_enc].color_id = 3;
    board.cells[d_enc].layers = 1;

    // 初期包囲経過を 8/10 にしておき、Tick 1 の包囲判定で 9/10 → 同 Tick 自動塗りで B が (21,20) を奪取
    board.cell_encirclement.insert(
        d_enc,
        crate::board::CellEncirclement {
            owner_faction_id: 3,
            ticks: 8,
        },
    );

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.encirclement_capture_ticks = 10;
        r.supply_cut_abandon_ticks = 0;
        r.assimilation_required_ticks = 0;
    }
    {
        let mut c = state.cost_config.write();
        c.claim_cost = 1;
        c.enemy_normal_multiplier = 1.0;
        c.core_distance_rate = 0.0;
    }

    let now = Utc::now().to_rfc3339();
    for (id, name, color) in [(1i64, "A", 1i64), (2, "B", 2), (3, "D", 3)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, created_at)
             VALUES (?, 1, ?, ?, ?, 10, 1, 0, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(color)
        .bind(id)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // A-D, B-D, A-B の全ペアが交戦中だが同盟なし（独立した別の敵）
    for (fa, fb) in [(1i64, 3i64), (2, 3), (1, 2)] {
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
        )
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) VALUES (1, ?, 3, 8)",
    )
    .bind(d_enc as i64)
    .execute(&state.pool)
    .await
    .unwrap();

    // 勢力Bのユーザーだけが自動塗りで (21,20) を奪う
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 21, "y": 20}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (2, 'b_auto', 'h', 100, 2, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (2, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // Tick 1: 包囲 8→9 の後に自動塗りで B が (21,20) を奪い、A・B 混在で D の包囲経過が解除される
    state.execute_hourly_tick(true).await.unwrap();
    {
        let b = state.board.read();
        let wall_idx = b.idx(21, 20);
        assert_eq!(b.cells[wall_idx].faction_id, 2, "Bが自動塗りで(21,20)を奪うべき");
        assert_eq!(b.cells[d_enc].faction_id, 3, "Dは残存すべき");
        assert!(
            !b.cell_encirclement.contains_key(&d_enc),
            "独立敵混在でDのインメモリ包囲経過は解除されるべき"
        );
    }
    let db_ticks_after_t1: Option<i64> = sqlx::query_scalar(
        "SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(d_enc as i64)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_ticks_after_t1, None, "DB上のDの包囲経過も削除されるべき");

    // 次 Tick 前に A が (21,20) を奪回し、B の自動塗りは停止して A 単独包囲の 1/10 を検証する
    sqlx::query("UPDATE users SET auto_paint_enabled = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        let wall_idx = b.idx(21, 20);
        b.cells[wall_idx].faction_id = 1;
        b.cells[wall_idx].color_id = 1;
        b.cells[wall_idx].layers = 1;
        b.mark_chunk_dirty(21, 20);
    }

    // Tick 2: 再び A 単独で包囲されるが、経過は 1/10 から再開し陥落しない
    state.execute_hourly_tick(true).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[d_enc].faction_id, 3, "Dは10/10陥落せず残存すべき");
        assert_eq!(
            b.cell_encirclement.get(&d_enc).map(|e| e.ticks),
            Some(1),
            "Dのインメモリ包囲経過は 1/10 になるべき"
        );
    }
    let db_ticks_after_t2: Option<i64> = sqlx::query_scalar(
        "SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(d_enc as i64)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_ticks_after_t2, Some(1), "DB上のDの包囲経過も 1/10 になるべき");
}

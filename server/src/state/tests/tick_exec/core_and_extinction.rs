use super::*;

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
    assert_eq!(log_row.get::<String, _>("summary"), "「滅亡予定国」滅亡（中核喪失）");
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

    // 同じ領土0でも、まだ一度も入植していない勢力は初回取得できる。
    for sql in [
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
         VALUES (2, 'u2', 'h', 30, 2, '2026')",
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (2, 1, '未入植国', 6, 2, '2026')",
        "INSERT INTO faction_members (user_id, faction_id, joined_at)
         VALUES (1, 1, '2026'), (2, 2, '2026')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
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
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let paint = |uid, color_id| crate::ws::process_cell_action_for_user(
        &state, "127.0.0.1", uid, crate::protocol::ClientActionMsg {
            x: 20, y: 20, mode: crate::board::ActionMode::Paint, color_id,
            expected_faction_id: None, condition: None, confirm_war: None,
        },
    );
    let snapshot = || sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT u.ap, f.initial_core_used, (SELECT COUNT(*) FROM player_logs)
         FROM users u JOIN factions f ON f.id=u.faction_id WHERE u.id=1",
    ).fetch_one(&state.pool);
    let before = snapshot().await.unwrap();
    assert_eq!(paint(1, 5).await[1], crate::protocol::STATUS_ERROR);
    assert_eq!(snapshot().await.unwrap(), before);
    assert_eq!(state.board.read().cells[2020].faction_id, 0);
    let reply = paint(2, 6).await;
    assert_eq!(reply[1], crate::protocol::STATUS_OK, "{reply:?}");
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![1]);
    assert_eq!(state.board.read().cells[2020].faction_id, 2);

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

    // DB更新失敗時には事前に計算した所有者索引の追加も公開しない。
    assert!(state.board.read().cell_encirclement.by_owner().is_empty());
    sqlx::query("CREATE TRIGGER fail_progress BEFORE INSERT ON cell_encirclement
                 BEGIN SELECT RAISE(ABORT, 'fail progress'); END")
        .execute(&state.pool).await.unwrap();
    assert!(state.execute_hourly_tick(true).await.is_err());
    assert!(state.board.read().cell_encirclement.by_owner().is_empty());
    assert!(state.board.read().cell_encirclement.is_empty());
    sqlx::query("DROP TRIGGER fail_progress").execute(&state.pool).await.unwrap();

    // 1 Tick 目: 包囲カウントが 1 になり DB へ永続化される
    let s1 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s1.encircled_captures, 0);
    assert!(state.board.read().cell_encirclement.by_owner()[&2].contains(&isolated));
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
    assert!(!state.board.read().cell_encirclement.by_owner().contains_key(&2));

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
        "SELECT category, target_faction_id, highlight_cells FROM player_logs WHERE season_id = 1 AND summary LIKE '%包囲制圧：%'",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES
         (1, 'u1', 'h', 50, 1, 1, 0, 'all', 10, 'defend', ?),
         (2, 'u2', 'h', 10, 2, 0, 10, 'all', 0, 'default', ?)",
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
        .find(|(_, cat, sum)| cat == "war" && sum.contains("包囲制圧："))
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (2, 'b_auto', 'h', 100, 2, 1, 0, 'targeted', 1, ?, ?)",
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

#[tokio::test]
async fn natural_capture_restores_remote_supply_before_publish() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut terrain = vec![1; 62500];
    for x in 21..30 { terrain[20 * 250 + x] = 0; }
    let mut board = Board::from_terrain(250, 250, &terrain);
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
            if !board.cells[idx].is_land() { continue; }
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }
    }
    let isolated = board.idx(20, 20);
    board.cells[isolated].faction_id = 2;
    board.cells[isolated].color_id = 9;
    board.cells[isolated].layers = 3;
    board.cells[isolated].old_core_faction = 1;
    board.cells[isolated].set_old_core_ttl(10);
    let island = board.idx(30, 20);
    let unrelated = board.idx(35, 35);
    for idx in [island, unrelated] {
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].color_id = 4;
    }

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
        rules.encirclement_capture_ticks = 9;
        rules.supply_cut_abandon_ticks = 30;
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

    for _ in 0..8 { state.execute_hourly_tick(true).await.unwrap(); }
    assert_eq!(state.board.read().cell_encirclement[&island].ticks, 8);
    assert_eq!(state.execute_hourly_tick(true).await.unwrap().encircled_captures, 1);
    let (loaded, _) = crate::db::load_existing_board_only(&state.pool, 1).await.unwrap().unwrap();
    assert!(!loaded.cell_encirclement.contains_key(&island));
    assert_eq!(loaded.cell_encirclement[&unrelated].ticks, 9);
    {
        let mut b = state.board.write();
        assert!(!b.cell_encirclement.contains_key(&island));
        b.cells[isolated].set_core(false);
        b.mark_chunk_dirty(20, 20);
    }
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(state.board.read().cell_encirclement[&island].ticks, 1);
}

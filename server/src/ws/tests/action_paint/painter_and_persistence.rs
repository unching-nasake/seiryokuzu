use super::*;

#[tokio::test]
async fn action_result_distinguishes_ap_unchanged_before_db_and_actual_zero_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // (0, 0) は海、(1, 1) は陸地
    let mut terrain = vec![1u8; 100 * 100];
    terrain[0] = 0;
    let board = Board::from_terrain(100, 100, &terrain);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_zero', 'h', 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) DB 照会前エラー（海マス）は AP_UNCHANGED を返す
    let sea_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 0,
            y: 0,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(sea_reply[1], STATUS_ERROR);
    assert_eq!(
        u32::from_le_bytes([sea_reply[2], sea_reply[3], sea_reply[4], sea_reply[5]]),
        AP_UNCHANGED
    );

    // 2) DB 照会後エラー（実保有 AP=0 の不足）は実際の 0 を返す
    let ap_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 1,
            y: 1,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(ap_reply[1], STATUS_ERROR);
    assert_eq!(
        u32::from_le_bytes([ap_reply[2], ap_reply[3], ap_reply[4], ap_reply[5]]),
        0
    );
}

#[tokio::test]
async fn cell_action_persists_chunk_in_same_transaction_without_periodic_flush() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut board = Board::from_terrain(250, 250, &vec![0u8; 250 * 250]);
    // (12,13), (0,0), (49,49) を同一海域上の沿岸陸地として配置する
    for (x, y) in [(12usize, 13usize), (0, 0), (49, 49)] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_atomic', 'h', 300, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 200, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 13,
            mode: ActionMode::Paint,
            color_id: 200,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    assert!(
        state.board.read().dirty_chunk_ids().is_empty(),
        "同一TX保存後にダーティフラグが残ってはいけません"
    );

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    let cell = reloaded.cells[reloaded.idx(12, 13)];
    assert_eq!(cell.faction_id, 1);
    assert_eq!(cell.color_id, 200);
    assert_eq!(cell.layers, 1);

    // 同じチャンクの先頭・末尾に NUL と高ビットを含むセルを部分保存する。
    for pos in [0, 49] {
        assert!(!state.board.read().chunk_is_dirty(0));
        let reply = process_cell_action_for_user(
            &state, "127.0.0.1", 1,
            ClientActionMsg {
                x: pos, y: pos, mode: ActionMode::Paint, color_id: 200, confirm_war: None, expected_faction_id: None, condition: None,
            },
        ).await;
        assert_eq!(reply[1], STATUS_OK);
        let expected = state.board.read().extract_chunk_bytes(0);
        let offset = pos as usize * 51 * 8;
        assert_eq!(expected[offset + 1], 200);
        assert!(expected[offset..offset + 8].contains(&0));
        let stored: Vec<u8> = sqlx::query_scalar(
            "SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = 0",
        ).fetch_one(&state.pool).await.unwrap();
        assert_eq!(stored, expected);
    }
}

#[tokio::test]
async fn cell_painter_records_initial_claim_ignores_reinforce_and_recolor_and_updates_on_enemy_capture() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_f1_core = board.idx(10, 10);
    board.cells[idx_f1_core].faction_id = 1;
    board.cells[idx_f1_core].color_id = 5;
    board.cells[idx_f1_core].layers = 1;
    board.cells[idx_f1_core].set_core(true);
    board.set_painter_in_place(10, 10, 1);

    let idx_f2_core = board.idx(12, 10);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 10;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);
    board.set_painter_in_place(12, 10, 3);

    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'alice', 'h', 50, 1, ?), (2, 'bob', 'h', 50, 1, ?), (3, 'carol', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 100, 1, 1, 1, ?), (2, 1, 'F2', 10, 3, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 0, ?), (2, 3, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 1) alice (uid=1) が空白地 (11,10) を塗る -> painter = 1
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    assert_eq!(state.board.read().painter_at(11, 10), 1);

    // 2) 同じ勢力の bob (uid=2) が重ね塗り・色変更しても painter は 1 のまま
    let r2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);
    assert_eq!(state.board.read().painter_at(11, 10), 1);

    let r3 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 25,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r3[1], STATUS_OK);
    assert_eq!(state.board.read().painter_at(11, 10), 1);

    // 3) 別勢力の carol (uid=3) が (11,10) を奪取 -> painter = 3 に更新
    let r4 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        3,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 10,
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[1], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r4[1], STATUS_OK);
    assert_eq!(state.board.read().painter_at(11, 10), 3);

    // DB 永続化確認（5秒定期フラッシュ相当を実行後、別ボードとしてロードしても記録が残っていること）
    state.flush_dirty_chunks().await.unwrap();
    let (reloaded, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.painter_at(11, 10), 3);
}

#[tokio::test]
async fn manual_capture_tracks_war_captures_from_first_strike_and_both_sides() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 100, height: 100,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'f1u', 'h', 50, 1, ?), (2, 'f2u', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 1, 2, 1, 1, ?), (2, 1, 'F2', 10, 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // F1: (10,10) 中核, (11,10) 通常 / F2: (12,10) 通常, (13,10) 中核
    for (x, y, fid, color, is_core) in [
        (10usize, 10usize, 1u16, 5u8, true),
        (11, 10, 1, 5, false),
        (12, 10, 2, 10, false),
        (13, 10, 2, 10, true),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = color;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }

    let board = Board::from_cells(100, 100, board.cells);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 1) F1 が F2 の (12,10) を奪取して開戦（開戦1撃目も +1）
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    let (a_cap1, b_cap1): (i64, i64) = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((a_cap1, b_cap1), (1, 0));

    // 2) F2 が (12,10) と (11,10) を続けて奪い返す -> F2 側が +2
    for x in [12u16, 11u16] {
        let res = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            2,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 10,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
        )
        .await;
        assert_eq!(res[1], STATUS_OK);
    }
    let (a_cap2, b_cap2): (i64, i64) = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((a_cap2, b_cap2), (1, 2));
}

#[tokio::test]
async fn single_paint_invalidates_only_factions_cache_without_clearing_unrelated_caches() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cache_paint_u', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, created_at) VALUES (1, 1, 'F1', 5, 1, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let now_inst = std::time::Instant::now();
    *state.factions_cache.write() = Some((1, state.map_generation.load(std::sync::atomic::Ordering::Acquire), now_inst, Bytes::from_static(b"[]")));
    *state.player_rankings_cache.write() = Some((1, now_inst, Bytes::from_static(b"[]")));
    *state.online_users_cache.write() = Some((1, now_inst, Bytes::from_static(b"{}")));
    *state.diplomacy_cache.write() = Some(Arc::new(crate::state::CachedDiplomacyPublic {
        campaigns: vec![],
        alliances: vec![],
        protectorates: vec![],
        season_id: 1,
        map_generation: 0,
        clock_ticks: 0,
        cached_at: now_inst,
        wars: Vec::new(),
        ceasefire_proposals: Vec::new(),
        truces: Vec::new(),
    }));

    let fac_epoch_before = state.factions_cache_epoch.load(Ordering::Acquire);
    let rank_epoch_before = state.player_rankings_cache_epoch.load(Ordering::Acquire);
    let online_epoch_before = state.online_users_cache_epoch.load(Ordering::Acquire);
    let diplo_epoch_before = state.diplomacy_cache_epoch.load(Ordering::Acquire);

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    assert!(state.factions_cache.read().is_none(), "単セル塗りで勢力一覧キャッシュは無効化されるべき");
    assert_eq!(
        state.factions_cache_epoch.load(Ordering::Acquire),
        fac_epoch_before + 1
    );
    assert!(
        state.player_rankings_cache.read().is_some(),
        "単セル塗りでランキングキャッシュは破棄されないべき"
    );
    assert_eq!(
        state.player_rankings_cache_epoch.load(Ordering::Acquire),
        rank_epoch_before
    );
    assert!(
        state.online_users_cache.read().is_some(),
        "単セル塗りでオンライン一覧キャッシュは破棄されないべき"
    );
    assert_eq!(
        state.online_users_cache_epoch.load(Ordering::Acquire),
        online_epoch_before
    );
    assert!(
        state.diplomacy_cache.read().is_some(),
        "非戦争の単セル塗りで外交キャッシュは破棄されないべき"
    );
    assert_eq!(
        state.diplomacy_cache_epoch.load(Ordering::Acquire),
        diplo_epoch_before
    );
}

#[tokio::test]
async fn manual_paint_persists_painter_and_encirclement_clear_without_periodic_flush() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let c1_core = board.idx(10, 10);
    board.cells[c1_core].faction_id = 1;
    board.cells[c1_core].set_core(true);
    board.cells[c1_core].layers = 1;
    board.cells[c1_core].color_id = 5;

    let target_idx = board.idx(11, 10);
    board.cells[target_idx].faction_id = 1;
    board.cells[target_idx].set_core(false);
    board.cells[target_idx].layers = 1;
    board.cells[target_idx].color_id = 5;
    board.cell_encirclement.insert(
        target_idx,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 2,
        },
    );

    let c2_core = board.idx(12, 10);
    board.cells[c2_core].faction_id = 2;
    board.cells[c2_core].set_core(true);
    board.cells[c2_core].layers = 1;
    board.cells[c2_core].color_id = 10;

    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        crate::db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'alice', 'h', 50, 1, ?), (2, 'bob', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '自国', 5, 1, 100, 2, 1, 1, ?), (2, 1, '敵国', 10, 2, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 1) 敵勢力 (uid=2) が包囲中の (11,10) を奪取
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 10,
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[1], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    assert!(state.board.read().painter_dirty_chunk_ids().is_empty());
    assert!(state.board.read().encirclement_cleared_cell_ids().is_empty());

    // 定期保存なしで DB 再読み込みしても塗り手=2 と包囲解除が永続化されていること
    let (reloaded_after_capture, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded_after_capture.painter_at(11, 10), 2);
    assert!(
        !reloaded_after_capture
            .cell_encirclement
            .contains_key(&target_idx),
        "奪取直後に DB の包囲進捗が削除されているべきです"
    );

    // 2) 元勢力 (uid=1) が (11,10) を奪還（定期保存なし）
    let r2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);

    // 定期保存なしで DB 再読み込みしても塗り手=1 になり、旧包囲進捗が復活しないこと
    let (reloaded_after_recapture, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded_after_recapture.painter_at(11, 10), 1);
    assert!(
        !reloaded_after_recapture
            .cell_encirclement
            .contains_key(&target_idx),
        "奪還後の再読み込みで旧包囲進捗が復活してはいけません"
    );
}

#[tokio::test]
async fn paint_persists_ap_cell_painter_and_encirclement_clear_before_periodic_flush() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250,
        height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(10, 10);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 1;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.set_painter_in_place(10, 10, 1);

    let idx_target = board.idx(11, 10);
    board.cells[idx_target].faction_id = 2;
    board.cells[idx_target].color_id = 2;
    board.cells[idx_target].layers = 1;
    board.set_painter_in_place(11, 10, 2);
    board.cell_encirclement.insert(
        idx_target,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 2,
        },
    );

    // 勢力2が滅亡しないよう別の中核を残す
    let idx_f2_core = board.idx(20, 20);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 2;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);
    board.set_painter_in_place(20, 20, 2);

    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    crate::db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let _ = board.take_dirty_chunks();
    let _ = board.take_painter_dirty_chunks();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at)
         VALUES (1, 1, 'F1', 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 2, 2, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
         VALUES (1, 'u1', 'h', 100, 1, ?), (2, 'u2', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 塗り操作を実行（定期フラッシュ flush_dirty_chunks は呼ばない）
    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    // 定期保存前に DB をそのまま再読込しても AP・セル・塗り手・包囲解除が一致すること
    let db_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(db_ap < 100, "APがDB上で消費されていること: {db_ap}");

    let (reloaded, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.cells[idx_target].faction_id, 1);
    assert_eq!(
        reloaded.painter_at(11, 10),
        1,
        "定期保存前の再読込でも塗り手が新しい操作者へ更新されていること"
    );
    assert!(
        !reloaded.cell_encirclement.contains_key(&idx_target),
        "定期保存前の再読込でも包囲経過状態が解除されていること"
    );
    let enc_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(idx_target as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(enc_rows, 0, "cell_encirclement テーブルからも同一TXで削除されていること");
}

#[tokio::test]
async fn online_backup_after_flush_and_interleaved_paint_restores_consistent_state() {
    let dir = std::env::temp_dir().join(format!("seiryokuzu_paint_backup_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("main.db");
    let backup_path = dir.join("backup.db");

    let pool = crate::db::init_db(&db_path).await.unwrap();
    let params = MapGenParams {
        width: 250,
        height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 2,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(10, 10);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 1;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.set_painter_in_place(10, 10, 1);

    let idx_target = board.idx(11, 10);
    board.cells[idx_target].faction_id = 2;
    board.cells[idx_target].color_id = 2;
    board.cells[idx_target].layers = 1;
    board.set_painter_in_place(11, 10, 2);
    board.cell_encirclement.insert(
        idx_target,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );

    let idx_f2_core = board.idx(20, 20);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 2;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);
    board.set_painter_in_place(20, 20, 2);

    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    crate::db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let _ = board.take_dirty_chunks();
    let _ = board.take_painter_dirty_chunks();

    let mut cfg = test_config();
    cfg.db_path = db_path.clone();
    let state = AppState::new(cfg, pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at)
         VALUES (1, 1, 'F1', 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 2, 2, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
         VALUES (1, 'u1', 'h', 100, 1, ?), (2, 'u2', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 事前保存 (flush_dirty_chunks) 完了後、コピー (VACUUM INTO) 開始前に塗りが割り込む状況を再現する
    state.flush_dirty_chunks().await.unwrap();
    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    // 再フラッシュなしでオンラインバックアップを作成し、別プールから復元して整合性を確認する
    crate::db::backup_database(&state.pool, &backup_path).await.unwrap();
    let restored_pool = crate::db::init_db(&backup_path).await.unwrap();
    let restored_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&restored_pool)
        .await
        .unwrap();
    assert!(restored_ap < 100);
    let (restored_board, _) = crate::db::load_existing_board_only(&restored_pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored_board.cells[idx_target].faction_id, 1);
    assert_eq!(restored_board.painter_at(11, 10), 1);
    assert!(!restored_board.cell_encirclement.contains_key(&idx_target));
    let restored_enc: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(idx_target as i64)
    .fetch_one(&restored_pool)
    .await
    .unwrap();
    assert_eq!(restored_enc, 0);

    restored_pool.close().await;
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

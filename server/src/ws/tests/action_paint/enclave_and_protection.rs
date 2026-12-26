use super::*;

#[tokio::test]
async fn ws_initial_core_requires_adjacent_core_and_excludes_enclaves_and_noncore_neighbors() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // y=9 を海にして (10,10) 港と沿岸飛び地 (14,10), (15,10) を同一海域で結ぶ
    for x in 0..250 {
        let sea_idx = board.idx(x, 9);
        board.cells[sea_idx].terrain = 0;
    }

    // 本拠地中核 (10, 10) と隣接する非中核マス (11, 10) を配置（initial_core_used = 2 の想定）
    let idx_core = board.idx(10, 10);
    board.cells[idx_core].faction_id = 1;
    board.cells[idx_core].color_id = 5;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);

    let idx_noncore = board.idx(11, 10);
    board.cells[idx_noncore].faction_id = 1;
    board.cells[idx_noncore].color_id = 5;
    board.cells[idx_noncore].layers = 1;

    board.mark_index_dirty_ids(&[board.chunk_id(10, 10), board.chunk_id(11, 10)]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    // 総枠 5（残り 3 枠）
    state.game_rules.write().initial_core_quota = 5;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 100, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 2, 2, 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 非中核マス (11, 10) のみに隣接する空き地 (12, 10) と、飛び地 (14, 10), (15, 10) は全て非中核・initial_core_used=2 のまま
    for x in [12u16, 14u16, 15u16] {
        let reply = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
    }

    {
        let b = state.board.read();
        assert!(!b.cells[b.idx(12, 10)].is_core(), "非中核隣接の空き地は初期中核にならない");
        assert!(!b.cells[b.idx(14, 10)].is_core(), "飛び地1マス目は初期中核にならない");
        assert!(!b.cells[b.idx(15, 10)].is_core(), "飛び地2マス目も初期中核にならない");
    }
    let (terr_mid, core_mid, used_mid): (i64, i64, i64) = sqlx::query_as(
        "SELECT territory_count, core_count, initial_core_used FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((terr_mid, core_mid, used_mid), (5, 1, 2));

    // 2. 本拠地中核 (10, 10) に隣接する空き地 (10, 11) を塗ると、(10, 11) が即中核化し、
    //    8近傍で陸続きの既存非中核 (11, 10), (12, 10) も残り初期中核枠 (3 -> 残2) の範囲で連結昇格する。
    //    一方、未連結の飛び地 (14, 10), (15, 10) は昇格しない。
    let reply_core_adj = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply_core_adj[1], STATUS_OK);

    {
        let b = state.board.read();
        assert!(b.dirty_chunk_ids().is_empty());
        assert!(b.cells[b.idx(10, 11)].is_core());
        assert!(b.cells[b.idx(11, 10)].is_core(), "連結する既存非中核 (11,10) も昇格するべき");
        assert!(b.cells[b.idx(12, 10)].is_core(), "連結する既存非中核 (12,10) も昇格するべき");
        assert!(!b.cells[b.idx(14, 10)].is_core(), "未連結の飛び地 (14,10) は昇格しない");
        assert!(!b.cells[b.idx(15, 10)].is_core(), "未連結の飛び地 (15,10) は昇格しない");
    }

    let (terr_after, core_after, used_after): (i64, i64, i64) = sqlx::query_as(
        "SELECT territory_count, core_count, initial_core_used FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((terr_after, core_after, used_after), (6, 4, 5));

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert!(reloaded.cells[reloaded.idx(10, 11)].is_core());
    assert!(reloaded.cells[reloaded.idx(11, 10)].is_core());
    assert!(reloaded.cells[reloaded.idx(12, 10)].is_core());
    assert!(!reloaded.cells[reloaded.idx(14, 10)].is_core());

    let summaries: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 ORDER BY id DESC LIMIT 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        !summaries[0].contains("連結中核化"),
        "行動ログに飛び地連結中核化表記は出力されないべきです: {}",
        summaries[0]
    );
}

#[tokio::test]
async fn ws_enclave_connects_simultaneously_with_defender_extinction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 勢力1の本拠地 (20, 20) と飛び地 (22, 20)
    let idx1 = board.idx(20, 20);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);

    let idx_enc = board.idx(22, 20);
    board.cells[idx_enc].faction_id = 1;
    board.cells[idx_enc].color_id = 5;
    board.cells[idx_enc].layers = 1;

    // 勢力2の最後の1マス (21, 20)（非中核でここを奪うと勢力2が滅亡する）
    let idx_def = board.idx(21, 20);
    board.cells[idx_def].faction_id = 2;
    board.cells[idx_def].color_id = 10;
    board.cells[idx_def].layers = 1;

    board.mark_index_dirty_ids(&[
        board.chunk_id(20, 20),
        board.chunk_id(22, 20),
        board.chunk_id(21, 20),
    ]);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().initial_core_quota = 10;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 2, 1, 1, ?), (2, 1, '滅亡国', 10, 2, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 21,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    let (terr, core, used): (i64, i64, i64) = sqlx::query_as(
        "SELECT territory_count, core_count, initial_core_used FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    // 敵領土奪取も飛び地連結も初期中核化されないため (3, 1, 1) のまま
    assert_eq!((terr, core, used), (3, 1, 1));

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);

    {
        let b = state.board.read();
        assert!(b.dirty_chunk_ids().is_empty());
        assert!(!b.cells[idx_def].is_core());
        assert!(!b.cells[idx_enc].is_core());
    }
    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert!(!reloaded.cells[idx_def].is_core());
    assert!(!reloaded.cells[idx_enc].is_core());
}

#[tokio::test]
async fn ws_rejects_enclave_enemy_capture_and_allows_after_enclave_claim() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // y=6..=18 を海にして (5,5) 港と沿岸空き地 (19,19) を同一海域で結ぶ
    for y in 6..=18 {
        for x in 0..250 {
            let sea_idx = board.idx(x, y);
            board.cells[sea_idx].terrain = 0;
        }
    }

    // 勢力1の中核 (5, 5) と、離れた勢力2のマス (20, 20)
    let idx_f1 = board.idx(5, 5);
    board.cells[idx_f1].faction_id = 1;
    board.cells[idx_f1].color_id = 5;
    board.cells[idx_f1].layers = 1;
    board.cells[idx_f1].set_core(true);
    board.mark_chunk_dirty(5, 5);

    let idx_f2 = board.idx(20, 20);
    board.cells[idx_f2].faction_id = 2;
    board.cells[idx_f2].color_id = 10;
    board.cells[idx_f2].layers = 1;
    board.cells[idx_f2].set_core(true);
    board.mark_chunk_dirty(20, 20);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 非隣接の他勢力マス (20, 20) を直接奪おうとするとエラーになり、AP消費・開戦・盤面変更は起きない
    let r_err = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_err[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes([r_err[10], r_err[11]]) as usize;
    let err_msg = String::from_utf8(r_err[12..12 + msg_len].to_vec()).unwrap();
    assert!(err_msg.contains("隣接"), "エラーメッセージに隣接必須が含まれるべき: {}", err_msg);

    let ap_after_err: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_err, 50);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);
    assert_eq!(state.board.read().cells[idx_f2].faction_id, 2);

    // 2. 隣接する空き地 (19, 19) を飛び地で塗った後なら、同じ (20, 20) を奪取できる
    let r_claim = crate::ws::action::PREWARM_READS.scope(std::cell::Cell::new(0), async {
        let result = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 19,
            y: 19,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
        assert_eq!(crate::ws::action::PREWARM_READS.with(std::cell::Cell::get),1);
        result
    }).await;
    assert_eq!(r_claim[1], STATUS_OK);

    let r_cap = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_cap[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_f2].faction_id, 1);
}

#[tokio::test]
async fn cell_action_rejects_attack_during_truce_and_allows_after_expiry() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    let idx_enemy = board.idx(20, 20);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].color_id = 10;
    board.cells[idx_enemy].layers = 1;
    board.cells[idx_enemy].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'truce_att', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 1, 1, ?), (2, 1, '停戦国', 10, 2, 1, 1, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 3, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 停戦期間中は開戦権限あり・confirm_war=true でも拒否され、AP も戦争状態も変化しない
    let denied = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(denied[1], STATUS_ERROR);
    let ap_after_denied: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_denied, 50);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);

    // 停戦解除後は再び開戦確認→攻撃できる
    sqlx::query("DELETE FROM diplomacy_truces")
        .execute(&state.pool)
        .await
        .unwrap();
    let allowed = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(allowed[1], STATUS_OK);
}

#[tokio::test]
async fn cell_action_rejects_attack_on_protected_faction_and_breaks_self_protection_on_war() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 勢力1 (19, 20) の東隣 (20, 20) に保護中勢力2、西隣 (18, 20) と (17, 20) に非保護勢力3
    for (x, y, fid, color) in [
        (19usize, 20usize, 1u16, 5u8),
        (20, 20, 2, 10),
        (18, 20, 3, 15),
        (17, 20, 3, 15),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = color;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, y);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'prot_att', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, protection_remaining_ticks, created_at) VALUES (1, 1, '保護攻撃国', 5, 1, 1, 1, 1, 4, ?), (2, 1, '保護防衛国', 10, 2, 1, 1, 1, 3, ?), (3, 1, '非保護国', 15, 3, 2, 2, 1, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 保護中の勢力2への攻撃は confirm_war=true でも拒否され、自勢力保護・AP・戦争状態は変わらない
    let denied = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(denied[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes(denied[10..12].try_into().unwrap()) as usize;
    let err_msg = std::str::from_utf8(&denied[12..12 + msg_len]).unwrap();
    assert!(err_msg.contains("保護期間中"), "err_msg={}", err_msg);
    assert!(err_msg.contains("残り 3 Tick"), "err_msg={}", err_msg);

    let prot1_after_deny: i64 =
        sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(prot1_after_deny, 4);

    // 2. 保護外の勢力3への攻撃 (confirm_war=false) は自勢力保護解除の警告付き STATUS_WAR_CONFIRM を返す
    let confirm = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 18,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(confirm[1], STATUS_WAR_CONFIRM);
    let c_len = u16::from_le_bytes(confirm[10..12].try_into().unwrap()) as usize;
    let confirm_msg = std::str::from_utf8(&confirm[12..12 + c_len]).unwrap();
    assert!(
        confirm_msg.contains("保護期間（残り 4 Tick）が解除されます"),
        "confirm_msg={}",
        confirm_msg
    );

    // 3. confirm_war=true で開戦実行すると自勢力の保護が即時解除され、war_declared と保護解除ログが記録される
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let ok_res = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 18,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(3, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[3], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(ok_res[1], STATUS_OK);

    let prot1_after_war: i64 =
        sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(prot1_after_war, 0);

    let mut saw_war_declared = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "war_declared" {
                assert_eq!(ev["attacker_protection_broken"], true);
                saw_war_declared = true;
            }
        }
    }
    assert!(saw_war_declared, "war_declared イベントが配信されるべきです");

    let prot_break_log: Option<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE faction_id = 1 AND category = 'faction' ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        prot_break_log.as_deref(),
        Some("「保護攻撃国」保護解除（開戦）")
    );
}

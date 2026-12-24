use super::*;

#[tokio::test]
async fn initial_core_does_not_exceed_initial_core_quota() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().initial_core_quota = 2;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, created_at) VALUES (1, 1, 'F1', 5, 1, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 隣接マスを3回塗る（クォータ=2 なので最初の2マスのみ初期中核になり、3マス目は通常領土になる）
    for x in 10u16..=12u16 {
        let msg = ClientActionMsg {
            x,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        };
        let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
        assert_eq!(reply[1], STATUS_OK);
    }

    {
        let b = state.board.read();
        assert!(b.cells[b.idx(10, 10)].is_core(), "1マス目は初期中核になるべきです");
        assert!(b.cells[b.idx(11, 10)].is_core(), "2マス目は初期中核になるべきです");
        assert!(!b.cells[b.idx(12, 10)].is_core(), "3マス目はクォータ超過のため初期中核になってはいけません");
    }

    let used: i64 = sqlx::query("SELECT initial_core_used FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("initial_core_used");
    assert_eq!(used, 2);

    let log_summaries: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category = 'territory' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_summaries.len(), 3);
    assert_eq!(log_summaries[0], "(10,10) 空き地 (-1 AP)");
    assert_eq!(log_summaries[1], "(11,10) 空き地 (-1 AP)");
    assert_eq!(log_summaries[2], "(12,10) 空き地 (-1 AP)");
    assert!(
        log_summaries.iter().all(|s| !s.contains("初期中核")),
        "空き地塗抹の行動ログに初期中核表記が含まれてはいけません: {:?}",
        log_summaries
    );
}

#[tokio::test]
async fn board_cell_unchanged_when_ap_is_insufficient() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx_home = board.idx(5, 5);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 5;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);
    board.mark_chunk_dirty(5, 5);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 中核 (5, 5) からチェビシェフ距離 25 の (30, 30) は中核距離コストにより 2 AP 必要だが保有 AP=1 のため失敗する
    let msg = ClientActionMsg {
        x: 30,
        y: 30,
        mode: ActionMode::Paint,
        color_id: 5,
        confirm_war: None, expected_faction_id: None, condition: None,
    };
    let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
    assert_eq!(reply[1], STATUS_ERROR, "AP不足時はエラーになるべきです");

    let cell = {
        let b = state.board.read();
        b.cells[b.idx(30, 30)]
    };
    assert_eq!(cell.faction_id, 0, "AP不足時に盤面セルが変更されてはいけません");

    let user_ap: i64 = sqlx::query("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("ap");
    assert_eq!(user_ap, 1, "AP不足時に保有APが減ってはいけません");
}

#[tokio::test]
async fn capture_enemy_normal_does_not_consume_initial_core_quota_and_stays_non_core() {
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
    // 非中核マス

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_core', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 1, 0, 1, ?)")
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

    let reply = process_cell_action_for_user(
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
    assert_eq!(reply[1], STATUS_OK);

    {
        let b = state.board.read();
        assert!(
            !b.cells[b.idx(20, 20)].is_core(),
            "敵通常マス奪取は初期中核枠が残っていても即時中核化しないべきです"
        );
    }

    let (terr_cnt, core_cnt, init_used): (i64, i64, i64) = sqlx::query_as(
        "SELECT territory_count, core_count, initial_core_used FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(terr_cnt, 2);
    assert_eq!(core_cnt, 1, "敵通常マス奪取では core_count は増えないべきです");
    assert_eq!(init_used, 1, "敵通常マス奪取では initial_core_used は消費されないべきです");

    let log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category = 'war'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(
        !log_summary.contains("初期中核"),
        "敵通常マス奪取時の行動ログに初期中核表記は含まれないべきです: {}",
        log_summary
    );
    assert!(
        log_summary.contains("「防衛国」領土奪取"),
        "奪取内容の記録は維持されるべきです: {}",
        log_summary
    );
}

#[tokio::test]
async fn capturing_last_core_dissolves_faction_and_clears_remaining_territory_and_old_core_history() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(11);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 攻撃側(勢力1)の中核
    let idx_att = board.idx(19, 20);
    board.cells[idx_att].faction_id = 1;
    board.cells[idx_att].color_id = 5;
    board.cells[idx_att].layers = 1;
    board.cells[idx_att].set_core(true);

    // 防衛側(勢力2)の最後の中核 (20, 20)
    let idx_def_core = board.idx(20, 20);
    board.cells[idx_def_core].faction_id = 2;
    board.cells[idx_def_core].color_id = 10;
    board.cells[idx_def_core].layers = 1;
    board.cells[idx_def_core].set_core(true);

    // 防衛側の残存通常領土1: 第三勢力(3)の旧中核履歴付き
    let idx_norm1 = board.idx(30, 30);
    board.cells[idx_norm1].faction_id = 2;
    board.cells[idx_norm1].color_id = 10;
    board.cells[idx_norm1].layers = 3;
    board.cells[idx_norm1].set_assimilation_ticks(2);
    board.cells[idx_norm1].old_core_faction = 3;
    board.cells[idx_norm1].set_old_core_ttl(5);

    // 防衛側の残存通常領土2
    let idx_norm2 = board.idx(31, 30);
    board.cells[idx_norm2].faction_id = 2;
    board.cells[idx_norm2].color_id = 10;
    board.cells[idx_norm2].layers = 2;

    // 空き地に残る防衛側(2)の旧中核履歴
    let idx_old_core = board.idx(40, 40);
    board.cells[idx_old_core].old_core_faction = 2;
    board.cells[idx_old_core].set_old_core_ttl(6);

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
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_u', 'h', 100, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_mode, auto_paint_targets, created_at) VALUES (2, 'def_leader', 'h', 50, 2, 1, 'targeted', '{\"rects\":[],\"cells\":[{\"x\":30,\"y\":30}]}', ?), (3, 'def_mem', 'h', 50, 2, 1, 'all', '{}', ?), (4, 'applicant', 'h', 50, 0, 0, 'all', '{}', ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 3, 1, 1, ?), (3, 1, '第三国', 15, 99, 1, 0, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?), (2, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (2, 4, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_join_request_cooldowns (season_id, faction_id, user_id, expires_at_unix) VALUES (1, 2, 4, 4102444800)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at) VALUES (1, 2, 3, 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def".to_string(), tx_def);
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();

    let ap = sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
    for confirmed in [
        WarConfirm::new(0, 0, u16::MAX),
        WarConfirm::new(2, 0, u16::MAX),
        WarConfirm::new(3, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[3], &[])),
        WarConfirm::new(2, 3, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[])),
        WarConfirm { target_faction: 2, actor_faction: 1, max_cost_ap: None, war_scope_version: None },
    ] {
        let rejected = process_cell_action_for_user(
            &state, "127.0.0.1", 1,
            ClientActionMsg { x: 20, y: 20, mode: ActionMode::Paint, color_id: 5, confirm_war: Some(confirmed), expected_faction_id: None, condition: None },
        ).await;
        assert_eq!(rejected[1], STATUS_ERROR);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap(), ap);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(), 0);
    }

    // 非戦争状態から confirm_war: true で最後の中核を奪取（開戦同時滅亡）
    let reply = process_cell_action_for_user(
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
    assert_eq!(reply[1], STATUS_OK);

    // 滅亡時は core_attacked ではなく faction_extinct へ一本化されること
    assert!(
        rx_def.try_recv().is_err(),
        "滅亡時は core_attacked 個別アラートを送らないべきです"
    );

    let mut events_order: Vec<String> = Vec::new();
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            events_order.push(ev["type"].as_str().unwrap().to_string());
            if ev["type"] == "faction_extinct" {
                assert_eq!(ev["faction_id"], 2);
                assert_eq!(ev["faction_name"], "防衛国");
                assert_eq!(ev["destroyed_by_faction_id"], 1);
                assert_eq!(ev["destroyed_by_faction_name"], "攻撃国");
            }
        }
    }
    assert_eq!(
        events_order,
        vec![
            "war_declared".to_string(),
            "faction_extinct".to_string(),
        ],
        "重要イベントチャネルでは war_declared -> faction_extinct の順で配信されるべきです"
    );
    let mut diff_count = 0usize;
    while let Ok(frame) = bcast_diff_rx.try_recv() {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_CELL_DIFF) {
            diff_count += 1;
        }
    }
    assert!(
        diff_count > 0,
        "盤面差分チャネルへ OP_SERVER_CELL_DIFF が配信されるべきです"
    );

    // メモリ盤面・永続化チャンクの検証
    {
        let b = state.board.read();
        assert!(b.dirty_chunk_ids().is_empty());
        let c_cap = b.cells[idx_def_core];
        assert_eq!(c_cap.faction_id, 1);
        assert_eq!(c_cap.old_core_faction, 0, "滅亡勢力の旧中核履歴は奪取セルにも残らないべきです");
        assert_eq!(c_cap.old_core_ttl(), 0);

        let c_n1 = b.cells[idx_norm1];
        assert_eq!(c_n1.faction_id, 0);
        assert_eq!(c_n1.layers, 0);
        assert!(!c_n1.is_core());
        assert_eq!(c_n1.assimilation_ticks(), 0);
        assert_eq!(c_n1.old_core_faction, 3, "第三勢力の旧中核履歴は維持されるべきです");
        assert_eq!(c_n1.old_core_ttl(), 5);

        let c_n2 = b.cells[idx_norm2];
        assert_eq!(c_n2.faction_id, 0);
        assert_eq!(c_n2.layers, 0);

        let c_old = b.cells[idx_old_core];
        assert_eq!(c_old.old_core_faction, 0);
        assert_eq!(c_old.old_core_ttl(), 0);
    }

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded.cells[idx_def_core].faction_id, 1);
    assert_eq!(reloaded.cells[idx_def_core].old_core_faction, 0);
    assert_eq!(reloaded.cells[idx_norm1].faction_id, 0);
    assert_eq!(reloaded.cells[idx_norm1].old_core_faction, 3);
    assert_eq!(reloaded.cells[idx_old_core].old_core_faction, 0);

    // DB テーブルの完全解散検証
    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);
    let mem2_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_members WHERE faction_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(mem2_cnt, 0);
    let req2_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(req2_cnt, 0);
    let jrc_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE faction_id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(jrc_cnt, 0);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);
    let cease_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cease_cnt, 0);

    for uid in [2i64, 3i64] {
        let (fid, ap_en, ap_mode, ap_tgt): (i64, i64, String, String) = sqlx::query_as(
            "SELECT faction_id, auto_paint_enabled, auto_paint_mode, auto_paint_targets FROM users WHERE id = ?",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!((fid, ap_en, ap_mode.as_str(), ap_tgt.as_str()), (0, 0, "all", "{}"));
    }

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE faction_id = 2 AND target_faction_id = 1 AND category = 'faction' AND summary = '「防衛国」滅亡（中核喪失・原因:「攻撃国」）'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1);
}

#[tokio::test]
async fn capturing_one_of_two_cores_or_non_core_does_not_dissolve_faction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(12);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_att = board.idx(19, 20);
    board.cells[idx_att].faction_id = 1;
    board.cells[idx_att].color_id = 5;
    board.cells[idx_att].layers = 1;
    board.cells[idx_att].set_core(true);
    board.mark_chunk_dirty(19, 20);

    // 勢力2: 非中核 (20, 20) と 中核2マス (21, 20), (30, 30)
    let idx_non_core = board.idx(20, 20);
    board.cells[idx_non_core].faction_id = 2;
    board.cells[idx_non_core].color_id = 10;
    board.cells[idx_non_core].layers = 1;
    board.mark_chunk_dirty(20, 20);

    for (x, y) in [(21usize, 20usize), (30usize, 30usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, y);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_u', 'h', 100, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '生存国', 10, 2, 100, 3, 2, 1, ?)",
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

    // 1) 非中核マスを奪取しても滅亡しない
    let r1 = process_cell_action_for_user(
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
    assert_eq!(r1[1], STATUS_OK);

    // 2) 中核を1つ奪取してもまだ1つ残っているため滅亡しない
    let r2 = process_cell_action_for_user(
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
    assert_eq!(r2[1], STATUS_OK);

    let (terr, core): (i64, i64) =
        sqlx::query_as("SELECT territory_count, core_count FROM factions WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((terr, core), (1, 1));
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(30, 30)].faction_id, 2);
    }
}

#[tokio::test]
async fn capturing_last_non_core_territory_dissolves_faction_with_no_territory_reason() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_att = board.idx(19, 20);
    board.cells[idx_att].faction_id = 1;
    board.cells[idx_att].color_id = 5;
    board.cells[idx_att].layers = 1;
    board.cells[idx_att].set_core(true);

    // 防衛側(勢力2)は非中核マス1つのみ所有（例: 他勢力の中核を奪取した直後や初期中核枠0）
    let idx_def = board.idx(20, 20);
    board.cells[idx_def].faction_id = 2;
    board.cells[idx_def].color_id = 10;
    board.cells[idx_def].layers = 1;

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
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_u', 'h', 100, 1, ?), (2, 'def_u', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '非中核小国', 10, 2, 100, 1, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)",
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

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let reply = process_cell_action_for_user(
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
    assert_eq!(reply[1], STATUS_OK);

    let mut found_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "faction_extinct" && ev["faction_id"] == 2 {
                    assert_eq!(ev["reason"], "no_territory");
                    assert_eq!(ev["destroyed_by_faction_id"], 1);
                    found_extinct = true;
                }
            }
        }
    }
    assert!(found_extinct);

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);

    let u2_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u2_fid, 0);

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE faction_id = 2 AND category = 'faction' AND summary = '「非中核小国」滅亡（全領土喪失・原因:「攻撃国」）'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1);
}

#[tokio::test]
async fn capturing_last_non_core_preserves_third_faction_old_core_history() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(params.width, params.width, &vec![1u8; params.width * params.width]);

    // 攻撃側(勢力1)の中核
    let idx_att = board.idx(19, 20);
    board.cells[idx_att].faction_id = 1;
    board.cells[idx_att].color_id = 5;
    board.cells[idx_att].layers = 1;
    board.cells[idx_att].set_core(true);

    // 防衛側(勢力2)は非中核1マスのみ所有し、生存中の第三勢力(勢力3)の旧中核履歴が付与されている
    let idx_def = board.idx(20, 20);
    board.cells[idx_def].faction_id = 2;
    board.cells[idx_def].color_id = 10;
    board.cells[idx_def].layers = 1;
    board.cells[idx_def].old_core_faction = 3;
    board.cells[idx_def].set_old_core_ttl(5);

    // 第三勢力(勢力3)は別座標で生存
    let idx_third = board.idx(50, 50);
    board.cells[idx_third].faction_id = 3;
    board.cells[idx_third].color_id = 15;
    board.cells[idx_third].layers = 1;
    board.cells[idx_third].set_core(true);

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
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def', 'h', 50, 2, ?), (3, 'third', 'h', 50, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 1, 0, 1, ?), (3, 1, '第三国', 15, 3, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?), (3, 3, ?)")
        .bind(&now)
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
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0, "防衛国は滅亡しているべきです");

    {
        let b = state.board.read();
        let c = b.cells[idx_def];
        assert_eq!(c.faction_id, 1);
        assert!(!c.is_core());
        assert_eq!(
            c.old_core_faction, 3,
            "滅亡勢力と無関係な第三勢力の旧中核履歴は奪取セル上に維持されるべきです"
        );
        assert_eq!(c.old_core_ttl(), 5);
    }

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded.cells[idx_def].old_core_faction, 3);
    assert_eq!(reloaded.cells[idx_def].old_core_ttl(), 5);
}

#[tokio::test]
async fn direct_capture_with_remaining_quota_preserves_third_faction_old_core_and_db_counts() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(params.width, params.width, &vec![1u8; params.width * params.width]);

    // 攻撃側(勢力1)の中核
    let idx_att = board.idx(19, 20);
    board.cells[idx_att].faction_id = 1;
    board.cells[idx_att].color_id = 5;
    board.cells[idx_att].layers = 1;
    board.cells[idx_att].set_core(true);

    // 防衛側(勢力2)の非中核マスに第三勢力(勢力3)の有効な旧中核履歴が付与されている
    let idx_def = board.idx(20, 20);
    board.cells[idx_def].faction_id = 2;
    board.cells[idx_def].color_id = 10;
    board.cells[idx_def].layers = 1;
    board.cells[idx_def].old_core_faction = 3;
    board.cells[idx_def].set_old_core_ttl(7);

    // 防衛側(勢力2)の別の中核（滅亡させないため）
    let idx_def_core = board.idx(40, 40);
    board.cells[idx_def_core].faction_id = 2;
    board.cells[idx_def_core].color_id = 10;
    board.cells[idx_def_core].layers = 1;
    board.cells[idx_def_core].set_core(true);

    // 第三勢力(勢力3)は別座標で生存
    let idx_third = board.idx(50, 50);
    board.cells[idx_third].faction_id = 3;
    board.cells[idx_third].color_id = 15;
    board.cells[idx_third].layers = 1;
    board.cells[idx_third].set_core(true);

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
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def', 'h', 50, 2, ?), (3, 'third', 'h', 50, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 攻撃側は initial_core_used = 0（初期中核枠が残存）
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 0, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 2, 1, 1, ?), (3, 1, '第三国', 15, 3, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?), (3, 3, ?)")
        .bind(&now)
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
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    // 初期中核枠が残っていても DB の initial_core_used / core_count は増えない
    let f1_row = sqlx::query("SELECT initial_core_used, territory_count, core_count FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_row.get::<i64, _>("initial_core_used"), 0);
    assert_eq!(f1_row.get::<i64, _>("territory_count"), 2);
    assert_eq!(f1_row.get::<i64, _>("core_count"), 1);

    // 盤面および永続化チャンク双方で非中核・第三勢力旧中核履歴保持を確認
    {
        let b = state.board.read();
        let c = b.cells[idx_def];
        assert_eq!(c.faction_id, 1);
        assert!(!c.is_core());
        assert_eq!(c.old_core_faction, 3);
        assert_eq!(c.old_core_ttl(), 7);
    }
    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert!(!reloaded.cells[idx_def].is_core());
    assert_eq!(reloaded.cells[idx_def].old_core_faction, 3);
    assert_eq!(reloaded.cells[idx_def].old_core_ttl(), 7);
}

#[tokio::test]
async fn old_core_reclaim_logs_omit_core_revival_label() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1の拠点中核 (10, 10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 5;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);

    // 勢力1の旧中核履歴が残る空き地 (11, 10), (13, 10), (14, 10)
    for x in [11usize, 13, 14] {
        let idx = board.idx(x, 10);
        board.cells[idx].old_core_faction = 1;
        board.cells[idx].set_old_core_ttl(5);
    }

    // 勢力1の旧中核履歴が残る勢力2の通常領土 (12, 10) と、勢力2の滅亡防止用中核 (20, 20)
    let idx_enemy_norm = board.idx(12, 10);
    board.cells[idx_enemy_norm].faction_id = 2;
    board.cells[idx_enemy_norm].color_id = 10;
    board.cells[idx_enemy_norm].layers = 1;
    board.cells[idx_enemy_norm].old_core_faction = 1;
    board.cells[idx_enemy_norm].set_old_core_ttl(5);

    let idx_enemy_core = board.idx(20, 20);
    board.cells[idx_enemy_core].faction_id = 2;
    board.cells[idx_enemy_core].color_id = 10;
    board.cells[idx_enemy_core].layers = 1;
    board.cells[idx_enemy_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'reclaimer', 'h', 50, 1, ?), (2, 'defender', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '自国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '相手国', 10, 2, 100, 1, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (2, 2, 0, ?)")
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

    // 1. 単一操作: 旧中核履歴付き空き地の再占領
    let reply_neutral = process_cell_action_for_user(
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
    assert_eq!(reply_neutral[1], STATUS_OK);

    // 2. 単一操作: 旧中核履歴付き敵通常領土の奪還
    let reply_enemy = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply_enemy[1], STATUS_OK);

    // 3. バッチ操作: 旧中核履歴付き空き地2マスの再占領
    let mut active_batch: Option<ActivePaintBatch> = None;
    for x in [13u16, 14u16] {
        let (reply, deferred) = process_cell_action_batch_inner(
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
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.expect("バッチ処理中は遅延ログが返るべきです");
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(50, log));
        }
    }
    flush_active_batch(&state, &mut active_batch).await;

    {
        let b = state.board.read();
        for x in [11usize, 12, 13, 14] {
            let cell = b.cells[b.idx(x, 10)];
            assert_eq!(cell.faction_id, 1);
            assert!(cell.is_core(), "({}, 10) は旧中核履歴により中核として復活するべきです", x);
        }
    }

    let log_summaries: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category IN ('territory', 'war') ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_summaries.len(), 3);
    assert_eq!(log_summaries[0], "(11,10) 空き地 (-1 AP)");
    assert_eq!(log_summaries[1], "(12,10) 「相手国」領土奪取 (-1 AP)");
    assert_eq!(log_summaries[2], "2マス塗り (-2 AP)");
    assert!(
        log_summaries.iter().all(|s| !s.contains("中核復活")),
        "行動ログ出力に「中核復活」表記が含まれてはいけません: {:?}",
        log_summaries
    );
}

#[tokio::test]
async fn manual_paint_extinction_records_timelapse_event_for_owner_faction_without_duplicates_or_rollback_leak() {
    check_manual_extinction(false).await;
}

#[tokio::test]
async fn offline_extinction_history_survives_stop_before_live_delivery() {
    check_manual_extinction(true).await;
}

async fn check_manual_extinction(stop_after_commit: bool) {
    struct TempDbCleanup(std::path::PathBuf);
    impl Drop for TempDbCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_manual_extinct_{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let _cleanup = TempDbCleanup(tmp_dir.clone());
    let db_path = tmp_dir.join("timelapse_extinct.db");

    let pool = crate::db::init_db(&db_path).await.unwrap();
    let now = Utc::now().to_rfc3339();

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    // 勢力1 (操作者): (1,1) に中核1マス
    let idx1 = board.idx(1, 1);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 1;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);
    // 勢力2 (同盟国・領土帰属先): (10,10) に中核1マス
    let idx2 = board.idx(10, 10);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 2;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);
    // 勢力3 (滅亡対象): (11,10) に中核1マスのみ（勢力2に隣接、勢力1には非隣接）
    let idx3 = board.idx(11, 10);
    board.cells[idx3].faction_id = 3;
    board.cells[idx3].color_id = 3;
    board.cells[idx3].layers = 1;
    board.cells[idx3].set_core(true);

    for (uid, fid, name, cid) in [(1i64, 1i64, "操作国", 1i64), (2, 2, "同盟帰属国", 2), (3, 3, "滅亡対象国", 3)] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 100, ?, ?)")
            .bind(uid)
            .bind(format!("u_ext_{uid}"))
            .bind(fid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 1, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(cid)
        .bind(uid)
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
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '同盟A', 10)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (alliance_id, season_id, faction_id, designated) VALUES (1, 1, 1, 1), (1, 1, 2, 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at, war_id) VALUES (1, 1, 3, ?, 50), (1, 2, 3, ?, 50)")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) SELECT 50, faction_id, 'ally', id, 1, 1 FROM alliance_members WHERE alliance_id = 1")
        .execute(&pool)
        .await
        .unwrap();

    let state = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.capture_timelapse_frame(0).await.unwrap();

    state.init_vapid_keys().await.unwrap();
    let mut pushes = state.take_push_receiver().unwrap();
    let attack = || process_cell_action_for_user(
        &state, "127.0.0.1", 1,
        ClientActionMsg {
            x: 11, y: 10, mode: ActionMode::Paint, color_id: 1,
            confirm_war: None, expected_faction_id: Some(1),
            condition: Some(PaintCondition { disable_alliance_support: false, ..Default::default() }),
        },
    );

    // 1) AP上限拒否時（max_cost_ap=0）は faction_extinct が記録されないこと
    let fail_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                max_cost_ap: Some(0),
                disable_alliance_support: false,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(fail_reply[1], STATUS_ERROR);
    let cnt_after_fail: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_events WHERE season_id = 1 AND kind = 'faction_extinct'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cnt_after_fail, 0, "AP上限拒否時は faction_extinct を記録しないこと");

    // 2) イベントINSERT後・コミット前に決定的に失敗させ、滅亡・セル・AP・イベントがすべてロールバックされること
    sqlx::query(
        "CREATE TRIGGER test_abort_after_extinct_event_insert
         BEFORE INSERT ON chunks
         WHEN EXISTS(SELECT 1 FROM timelapse_events WHERE season_id = 1 AND kind = 'faction_extinct')
         BEGIN
             SELECT RAISE(ABORT, 'injected_failure_after_timelapse_event_insert');
         END",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_abort_after_extinct_event_update
         BEFORE UPDATE ON chunks
         WHEN EXISTS(SELECT 1 FROM timelapse_events WHERE season_id = 1 AND kind = 'faction_extinct')
         BEGIN
             SELECT RAISE(ABORT, 'injected_failure_after_timelapse_event_update');
         END",
    )
    .execute(&pool)
    .await
    .unwrap();

    let post_insert_fail_reply = attack().await;
    assert_eq!(
        post_insert_fail_reply[1], STATUS_ERROR,
        "イベントINSERT後・コミット前エラーは失敗応答になること"
    );

    sqlx::query("DROP TRIGGER test_abort_after_extinct_event_insert")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER test_abort_after_extinct_event_update")
        .execute(&pool)
        .await
        .unwrap();

    let defender_still_exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 3 AND season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(defender_still_exists, 1, "ロールバック時は防衛勢力が滅亡していないこと");
    let actor_ap_after_rollback: i64 =
        sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actor_ap_after_rollback, 100, "ロールバック時はAPが消費されていないこと");
    {
        let b = state.board.read();
        assert_eq!(
            b.cells[b.idx(11, 10)].faction_id, 3,
            "ロールバック時はメモリ盤面のセル所有も変化しないこと"
        );
    }
    let chunk_rows_after_rollback: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chunks WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(chunk_rows_after_rollback, 0, "ロールバック時は盤面チャンクも確定していないこと");
    // 通知 INSERT 単独の障害でも盤面・所属・AP は確定しない。
    sqlx::query("CREATE TRIGGER fail_extinction BEFORE INSERT ON user_notifications
                 WHEN NEW.title = '自勢力滅亡' BEGIN SELECT RAISE(ABORT, 'blocked'); END")
        .execute(&pool).await.unwrap();
    let post_insert_fail_reply = attack().await;
    assert_eq!(post_insert_fail_reply[1], STATUS_ERROR);
    sqlx::query("DROP TRIGGER fail_extinction").execute(&pool).await.unwrap();
    let cnt_after_rollback: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_events WHERE season_id = 1 AND kind = 'faction_extinct'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cnt_after_rollback, 0, "ロールバック時は faction_extinct が確定していないこと");

    // 3) 同盟支援による手動塗りで勢力3を滅亡させる
    let mut rx = state.broadcast_tx.subscribe();
    assert!(pushes.try_recv().is_err());
    state.stop_after_extinction_commit.store(stop_after_commit, std::sync::atomic::Ordering::Relaxed);
    let ok_reply = attack().await;
    if stop_after_commit {
        assert_eq!(ok_reply[1], STATUS_ERROR);
        assert!(pushes.try_recv().is_err());
        drop(rx);
        drop(state);
        pool.close().await;
        let reopened = crate::db::init_db(&db_path).await.unwrap();
        let (history, _) = crate::db::list_user_notifications(&reopened, 1, 3, 100).await.unwrap();
        assert_eq!(history.iter().filter(|n| n.title == "自勢力滅亡").count(), 1);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT faction_id FROM users WHERE id=3")
            .fetch_one(&reopened).await.unwrap(), 0);
        reopened.close().await;
        return;
    }
    let push = pushes.try_recv().unwrap();
    assert_eq!(push.user_ids, vec![3]);
    assert_eq!(push.payload.title, "自勢力滅亡");
    assert!(pushes.try_recv().is_err());
    assert_eq!(
        ok_reply[1],
        STATUS_OK,
        "manual paint extinction failed: {}",
        String::from_utf8_lossy(&ok_reply[10..])
    );
    let len = u16::from_le_bytes([ok_reply[10], ok_reply[11]]) as usize;
    assert_eq!(&ok_reply[12..12 + len], b"support:2");
    assert!(crate::protocol::decode_action_result_ap_version(&ok_reply).is_some());

    let mut live_extinct: Option<serde_json::Value> = None;
    while let Ok(bytes) = rx.try_recv() {
        if bytes.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes[1..]) {
                if v["type"] == "faction_extinct" && v["faction_id"] == 3 {
                    live_extinct = Some(v);
                }
            }
        }
    }
    let live_ev = live_extinct.expect("ライブ通知の faction_extinct が配信されるべき");
    assert_eq!(live_ev["destroyed_by_faction_id"], 2, "同盟支援時は領土帰属先(2)が攻撃勢力になること");

    // 4) 次のタイムラプス撮影後、一時ファイルDBを閉じて再オープンしても攻撃勢力付きイベントを1件だけ取得できること
    state.capture_timelapse_frame(1).await.unwrap();
    drop(rx);
    drop(state);
    pool.close().await;

    let reopened_pool = crate::db::init_db(&db_path).await.unwrap();
    let restarted_state = AppState::new(
        test_config(),
        reopened_pool.clone(),
        Board::from_terrain(50, 50, &vec![1u8; 2500]),
        MapGenParams::default_with_seed(1),
        1,
    );
    let (history, _) = crate::db::list_user_notifications(&reopened_pool, 1, 3, 100).await.unwrap();
    assert_eq!(history.iter().filter(|n| n.title == "自勢力滅亡").count(), 1);
    let (_snaps, events) = {
        let mut conn = restarted_state.pool.acquire().await.unwrap();
        crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut conn, 1)
            .await
            .unwrap()
    };
    let extinct_events: Vec<_> = events.iter().filter(|e| e.kind == "faction_extinct").collect();
    assert_eq!(extinct_events.len(), 1, "faction_extinct は重複せず 1 件のみ記録されること");
    let ev = extinct_events[0];
    assert_eq!(ev.faction_a, Some(3));
    assert_eq!(ev.faction_b, Some(2), "操作者所属(1)ではなく領土帰属先(2)が記録されること");
    assert_eq!(ev.payload["faction_id"], 3);
    assert_eq!(ev.payload["attacker_id"], 2);
    assert_eq!(ev.payload["reason"], live_ev["reason"]);

    let last_event_id: Option<i64> = sqlx::query_scalar(
        "SELECT last_event_id FROM timelapse_frames WHERE season_id = 1 ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&restarted_state.pool)
    .await
    .unwrap();
    assert!(last_event_id.unwrap_or(0) >= ev.id);

    drop(restarted_state);
    reopened_pool.close().await;
}

#[tokio::test]
async fn manual_capture_extinction_loot_awards_half_positive_and_ignores_negative() {
    for (victim_pts, expected_loot) in [(101i64, 50i64), (-100i64, 0i64)] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let a_idx = board.idx(10, 10);
        board.cells[a_idx].faction_id = 1;
        board.cells[a_idx].color_id = 1;
        board.cells[a_idx].layers = 1;
        board.cells[a_idx].set_core(true);
        let v_idx = board.idx(11, 10);
        board.cells[v_idx].faction_id = 2;
        board.cells[v_idx].color_id = 2;
        board.cells[v_idx].layers = 1;
        board.cells[v_idx].set_core(true);
        {
            let mut tx = begin_immediate(&pool).await.unwrap();
            crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
            tx.commit().await.unwrap();
        }
        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let now = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 100, 1, ?)")
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, ever_had_territory, created_at)
             VALUES (1, 1, 'Att', 1, 1, 1, 1, 10, 1, ?), (2, 1, 'Vic', 2, 2, 1, 1, ?, 1, ?)",
        )
        .bind(&now)
        .bind(victim_pts)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();

        let mut rx = state.broadcast_tx.subscribe();
        let reply = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 11,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None,
                expected_faction_id: None,
                condition: None,
            },
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);

        let att_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(att_pts, 10 + expected_loot);

        let mut saw_pts_event = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                    if v["type"] == "faction_points_updated" {
                        saw_pts_event = true;
                    }
                }
            }
        }
        assert_eq!(saw_pts_event, expected_loot > 0);
    }
}

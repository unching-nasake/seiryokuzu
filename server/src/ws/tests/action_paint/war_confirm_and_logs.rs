use super::*;

#[tokio::test]
async fn war_confirm_returns_server_evaluated_cost_ap_in_10byte_header() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // (19, 20) に勢力1の隣接マスを配置し、(20, 20) を勢力2の通常領土にする
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    let idx = board.idx(20, 20);
    board.cells[idx].faction_id = 2;
    board.cells[idx].color_id = 10;
    board.cells[idx].layers = 1;
    board.mark_chunk_dirty(20, 20);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let msg = ClientActionMsg {
        x: 20,
        y: 20,
        mode: ActionMode::Paint,
        color_id: 5,
        confirm_war: None, expected_faction_id: None, condition: None,
    };
    let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
    assert!(reply.len() >= 12, "ヘッダは12バイト以上であるべきです");
    assert_eq!(reply[1], STATUS_WAR_CONFIRM);
    let target_faction = u16::from_le_bytes([reply[6], reply[7]]);
    let cost_ap = u16::from_le_bytes([reply[8], reply[9]]);
    let msg_len = u16::from_le_bytes([reply[10], reply[11]]) as usize;
    assert_eq!(target_faction, 2);
    assert!(cost_ap > 0, "STATUS_WAR_CONFIRM にはサーバー評価コストが含まれるべきです");
    assert_eq!(reply.len(), 12 + msg_len);
}

#[tokio::test]
async fn capture_enemy_core_notifies_defender_with_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    for (x, y) in [(20usize, 20usize), (21usize, 20usize), (22usize, 20usize)] {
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
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (2, 'def_u', 'h', 100, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '防衛国', 10, 2, ?)")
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def".to_string(), tx_def);

    // 1回目の中核奪取 -> 防衛側メンバーへ core_attacked が届く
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
    let f1 = rx_def.try_recv().expect("中核奪取時に防衛側へ通知が届くべきです");
    assert_eq!(f1.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev1: serde_json::Value = serde_json::from_slice(&f1[1..]).unwrap();
    assert_eq!(ev1["type"], "core_attacked");
    assert_eq!(ev1["defender_faction_id"], 2);
    assert_eq!(ev1["attacker_faction_id"], 1);
    assert_eq!(ev1["attacker_name"], "攻撃国");
    assert_eq!(ev1["cells"], serde_json::json!([[20, 20]]));

    let (def_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(def_notifs.len(), 1);
    assert_eq!(def_notifs[0].title, "侵略された！");
    assert_eq!(def_notifs[0].message, "「攻撃国」に領土を奪われました！");
    assert_eq!(def_notifs[0].highlight_cells, Some(vec![[20, 20]]));

    // 2回目の中核奪取（クールダウン内） -> 重複通知は送られない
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
    assert!(rx_def.try_recv().is_err(), "クールダウン中は重複通知されないべきです");

    let logs: Vec<(String, String)> = sqlx::query_as(
        "SELECT category, summary FROM player_logs ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(logs
        .iter()
        .any(|(c, s)| c == "war" && s.contains("「防衛国」中核奪取")));
}

#[tokio::test]
async fn war_declare_and_last_core_capture_records_logs_in_chronological_order() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    let idx = board.idx(20, 20);
    board.cells[idx].faction_id = 2;
    board.cells[idx].color_id = 10;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    board.mark_chunk_dirty(20, 20);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_u', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 1, 1, ?), (2, 1, '対象国', 10, 2, 1, 1, 1, ?)")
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

    let logs: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, category, summary FROM player_logs ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    let dip_idx = logs
        .iter()
        .position(|(_, c, s)| c == "diplomacy" && s == "「対象国」へ宣戦布告")
        .expect("宣戦布告ログが記録されるべきです");
    let terr_idx = logs
        .iter()
        .position(|(_, c, s)| c == "war" && s.contains("「対象国」中核奪取"))
        .expect("中核奪取ログが記録されるべきです");
    let extinct_idx = logs
        .iter()
        .position(|(_, c, s)| {
            c == "faction" && s == "「対象国」滅亡（中核喪失・原因:「攻撃国」）"
        })
        .expect("滅亡ログが記録されるべきです");
    assert!(
        dip_idx < terr_idx && terr_idx < extinct_idx,
        "開戦同時滅亡時は 宣戦布告 -> 中核奪取 -> 滅亡 の順で記録されるべきです: {:?}",
        logs
    );

    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0, "滅亡した勢力との戦争レコードは削除されるべきです");
}

#[tokio::test]
async fn capture_enemy_core_does_not_consume_cooldown_when_defender_offline() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    for (x, y) in [(20usize, 20usize), (21usize, 20usize), (22usize, 20usize)] {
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
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (2, 'def_u', 'h', 100, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '防衛国', 10, 2, ?)")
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1回目: 防衛側オフラインのためクールダウンは消費されない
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
    assert!(
        !state.core_attack_alert_cooldown.contains_key(&(2, 1)),
        "防衛側オフライン時はクールダウンを記録しないべきです"
    );

    // 防衛側がオンラインになった直後の2マス目奪取では通知が届く
    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def".to_string(), tx_def);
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
    let f2 = rx_def.try_recv().expect("オンライン化後の奪取では通知が届くべきです");
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["type"], "core_attacked");
    assert_eq!(ev2["cells"], serde_json::json!([[21, 20]]));
}

#[tokio::test]
async fn declare_war_broadcasts_actor_user_id() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    let idx = board.idx(20, 20);
    board.cells[idx].faction_id = 2;
    board.cells[idx].color_id = 10;
    board.cells[idx].layers = 1;
    board.mark_chunk_dirty(20, 20);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, '管理者', 'h', 100, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '攻撃国', 5, 1, ?), (2, 1, '防衛国', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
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

    let mut found_war_event = None;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "war_declared" {
                found_war_event = Some(ev);
                break;
            }
        }
    }
    let ev = found_war_event.expect("開戦時に war_declared がブロードキャストされるべきです");
    assert_eq!(ev["attacker_faction_id"], 1);
    assert_eq!(ev["defender_faction_id"], 2);
    assert_eq!(ev["actor_user_id"], 1);
}

#[tokio::test]
async fn capture_enemy_core_does_not_consume_cooldown_when_defender_channel_full() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);
    for (x, y) in [(20usize, 20usize), (21usize, 20usize), (22usize, 20usize)] {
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
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (2, 'def_u', 'h', 100, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '防衛国', 10, 2, ?)")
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 防衛側チャネルを事前に満杯にする
    let (tx_def, mut rx_def) = mpsc::channel(1);
    tx_def
        .try_send(Bytes::from_static(b"prefilled"))
        .unwrap();
    let overflowed = Arc::new(AtomicBool::new(false));
    let overflow_notify = Arc::new(Notify::new());
    state.register_ws_user_sender_with_overflow(
        2,
        "tok_def_full".to_string(),
        i64::MAX,
        tx_def,
        Arc::clone(&overflowed),
        overflow_notify,
    );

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
    assert!(overflowed.load(Ordering::Acquire));
    assert!(
        !state.core_attack_alert_cooldown.contains_key(&(2, 1)),
        "全接続が満杯ドロップされた場合はクールダウンを消費しないべきです"
    );

    // 滞留フレームを空にした後の2回目奪取では通知され、クールダウンも記録される
    assert_eq!(rx_def.try_recv().unwrap(), Bytes::from_static(b"prefilled"));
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
    let f2 = rx_def.try_recv().expect("空き後の2回目奪取では通知されるべきです");
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["type"], "core_attacked");
    assert!(state.core_attack_alert_cooldown.contains_key(&(2, 1)));
}

async fn setup_normal_invasion() -> AppState {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_self = board.idx(19, 20);
    board.cells[idx_self].faction_id = 1;
    board.cells[idx_self].color_id = 5;
    board.cells[idx_self].layers = 1;
    board.cells[idx_self].set_core(true);
    board.mark_chunk_dirty(19, 20);

    // 奪取対象 (20, 20) は非中核の通常領土、離れ (50, 50) に中核を残して滅亡しないようにする
    let idx_norm = board.idx(20, 20);
    board.cells[idx_norm].faction_id = 2;
    board.cells[idx_norm].color_id = 10;
    board.cells[idx_norm].layers = 1;
    board.cells[idx_norm].set_core(false);
    board.mark_chunk_dirty(20, 20);

    for x in [21, 22] {
        let idx = board.idx(x, 20);
        board.cells[idx] = board.cells[idx_norm];
        board.mark_chunk_dirty(x, 20);
    }
    let idx_core = board.idx(50, 50);
    board.cells[idx_core].faction_id = 2;
    board.cells[idx_core].color_id = 10;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);
    board.mark_chunk_dirty(50, 50);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_n', 'h', 100, 1, ?), (2, 'def_n', 'h', 100, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 4, 1, 1, ?)")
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    state
}

#[tokio::test]
async fn invasion_retries_history_without_repeating_live_alert() {
    let state = setup_normal_invasion().await;
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (3, 'offline', 'h', 100, 2, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (2, 3, '2026')")
        .execute(&state.pool).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "online".into(), tx);
    state.init_vapid_keys().await.unwrap();
    let mut pushes = state.take_push_receiver().unwrap();
    let capture = |x| process_cell_action_for_user(
        &state, "127.0.0.1", 1,
        ClientActionMsg {
            x, y: 20, mode: ActionMode::Paint, color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    );
    sqlx::query("CREATE TRIGGER fail_invasion BEFORE INSERT ON user_notifications
                 WHEN NEW.title = '侵略された！' BEGIN SELECT RAISE(ABORT, 'blocked'); END")
        .execute(&state.pool).await.unwrap();
    assert_eq!(capture(20).await[1], STATUS_OK);
    let first = rx.try_recv().unwrap();
    let event: serde_json::Value = serde_json::from_slice(&first[1..]).unwrap();
    assert_eq!(event["type"], "core_attacked");
    assert_eq!(event["cells"], serde_json::json!([[20, 20]]));
    assert_eq!(pushes.try_recv().unwrap().payload.title, "侵略された！");
    assert!(state.core_attack_alert_cooldown.contains_key(&(2, 1)));
    assert!(!state.core_attack_db_notify_cooldown.contains_key(&(2, 1)));
    sqlx::query("DROP TRIGGER fail_invasion").execute(&state.pool).await.unwrap();

    assert_eq!(capture(21).await[1], STATUS_OK);
    assert_eq!(capture(22).await[1], STATUS_OK);
    assert!(rx.try_recv().is_err());
    assert!(pushes.try_recv().is_err());
    for uid in [2, 3] {
        let (history, _) = crate::db::list_user_notifications(&state.pool, 1, uid, 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "侵略された！");
        assert_eq!(history[0].highlight_cells, Some(vec![[21, 20]]));
    }
}

#[tokio::test]
async fn capture_enemy_normal_territory_notifies_defender() {
    let state = setup_normal_invasion().await;
    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_n".to_string(), tx_def);

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);

    let frame = rx_def.try_recv().expect("通常領土奪取時も防衛側へ通知が届くべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "core_attacked");
    assert_eq!(ev["cells"], serde_json::json!([[20, 20]]));

    let (notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].title, "侵略された！");
    assert_eq!(notifs[0].message, "「攻撃国」に領土を奪われました！");
    assert_eq!(notifs[0].highlight_cells, Some(vec![[20, 20]]));
}

#[tokio::test]
async fn war_declaration_records_attacker_faction_id_regardless_of_pair_order() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 勢力1（中核2マスで滅亡しない）、勢力2（中核2マス）、勢力3（中核2マス）を配置
    for (x, y, fid, color) in [
        (10usize, 10usize, 1u16, 5u8),
        (10, 11, 1, 5),
        (11, 10, 2, 10),
        (12, 10, 2, 10),
        (30, 30, 3, 15),
        (30, 31, 3, 15),
        (31, 30, 4, 20),
        (32, 30, 4, 20),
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att2', 'h', 50, 2, ?), (2, 'att3', 'h', 50, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 101, 2, 2, 1, ?), (2, 1, 'F2', 10, 1, 2, 2, 1, ?), (3, 1, 'F3', 15, 2, 2, 2, 1, ?), (4, 1, 'F4', 20, 104, 2, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 勢力2 -> 勢力1（攻撃側ID > 防衛側ID）
    let res_2_to_1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 10,
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[1], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res_2_to_1[1], STATUS_OK);

    // 勢力3 -> 勢力4（攻撃側ID < 防衛側ID）
    let res_3_to_4 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 31,
            y: 30,
            mode: ActionMode::Paint,
            color_id: 15,
            confirm_war: Some(WarConfirm::new(4, 3, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[4], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res_3_to_4[1], STATUS_OK);

    let att_12: Option<i64> = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(att_12, Some(2));

    let att_34: Option<i64> = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 3 AND faction_b = 4",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(att_34, Some(3));
}

#[tokio::test]
async fn war_confirm_rejects_after_faction_switch_annexation_or_non_enemy_kind() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1(10,10), 勢力2(11,10), 勢力3(12,10) を隣接配置
    for (x, fid, cid) in [(10usize, 1u16, 1u8), (11, 2, 2), (12, 3, 3)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    // 勢力2の非中核 (11,11)
    let target_idx = board.idx(11, 11);
    board.cells[target_idx].faction_id = 2;
    board.cells[target_idx].color_id = 2;
    board.cells[target_idx].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    for (uid, name, fid) in [(1i64, "wc_u1", 1i64), (2, "wc_u2", 2), (3, "wc_u3", 3)] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory, allow_member_declare_war) VALUES (?, 1, ?, ?, ?, ?, 2, 1, 1, 1)",
        )
        .bind(fid)
        .bind(format!("WcF{}", fid))
        .bind(fid as i64)
        .bind(uid)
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

    // 1) 勢力1として勢力2への開戦確認を得た後、勢力1が勢力2へ併合されたケース:
    //    (11,11) は自領の重ね塗り (Reinforce) になり target_faction==2 だが、流用せず AP 消費なしで拒否する
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::annex_faction_in_tx(&mut tx, 1, 1, 2).await.unwrap();
        tx.commit().await.unwrap();
    }
    let r_annexed_to_target = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 2,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_annexed_to_target[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[target_idx].layers, 1);
    let ap_after_1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_1, 50);

    // 2) ユーザー1が勢力3へ移籍したケース（勢力3は勢力2と非戦争、開戦権限あり）:
    //    旧所属(勢力1)の開戦確認 (2, 1) で勢力3→勢力2の別開戦が通らないこと
    sqlx::query("UPDATE users SET faction_id = 3 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO faction_members (faction_id, user_id, joined_at) VALUES (3, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let r_other_war = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 3,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_other_war[1], STATUS_ERROR);
    let ap_after_2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_2, 50);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);

    // 3) 自勢力(3)として(11,11)を自領に変わった後に (3, 3) で確認を流用しても、Reinforce は拒否されること
    {
        let mut b = state.board.write();
        b.cells[target_idx].faction_id = 3;
        b.cells[target_idx].color_id = 3;
    }
    let r_self_reinforce = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 3,
            confirm_war: Some(WarConfirm::new(3, 3, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[3], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_self_reinforce[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[target_idx].layers, 1);
    let ap_after_3: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_3, 50);
}

#[tokio::test]
async fn war_confirm_rejects_cost_increase_and_legacy_without_mutating_state() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1 (10,10) と 勢力2 (11,10 1層通常マス, 12,10 中核マス) を隣接配置
    let idx_a = board.idx(10, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 1;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);

    let idx_target = board.idx(11, 10);
    board.cells[idx_target].faction_id = 2;
    board.cells[idx_target].color_id = 2;
    board.cells[idx_target].layers = 1;

    let idx_b_core = board.idx(12, 10);
    board.cells[idx_b_core].faction_id = 2;
    board.cells[idx_b_core].color_id = 2;
    board.cells[idx_b_core].layers = 1;
    board.cells[idx_b_core].set_core(true);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    for (fid, name, color, terr, cores) in [(1i64, "A", 1i64, 1i64, 1i64), (2i64, "B", 2i64, 2i64, 1i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(&now)
        .bind(terr)
        .bind(cores)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 1, 100, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) 初回開戦確認で提示された額を取得
    let first_confirm = process_cell_action_for_user(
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
    assert_eq!(first_confirm[1], STATUS_WAR_CONFIRM);
    let initial_cost = u16::from_le_bytes([first_confirm[8], first_confirm[9]]);
    assert!(initial_cost > 0);

    // 2) 旧形式（max_cost_ap = None）は AP・盤面・外交を変更せず STATUS_ERROR で拒否される
    let legacy_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm {
                target_faction: 2,
                actor_faction: 1,
                max_cost_ap: None,
                war_scope_version: None,
            }), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(legacy_reply[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        100
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );

    // 3) 確認中に相手勢力が同じマスを重ね塗りして層が増えた場合:
    //    承認額 initial_cost では確定せず、AP・盤面・外交を変更せず新しい額で STATUS_WAR_CONFIRM を返す
    {
        let mut b = state.board.write();
        b.cells[idx_target].layers = 4;
    }
    let layer_bumped_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, initial_cost).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(layer_bumped_reply[1], STATUS_WAR_CONFIRM);
    let bumped_cost = u16::from_le_bytes([layer_bumped_reply[8], layer_bumped_reply[9]]);
    assert!(bumped_cost > initial_cost);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 2);
    assert_eq!(state.board.read().cells[idx_target].layers, 4);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        100
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );

    // 4) さらに確認中にコスト設定が引き上げられた場合も、前回承認額 bumped_cost では確定せず再確認を返す
    {
        let mut cfg = state.cost_config.write();
        cfg.enemy_normal_multiplier += 1.0;
    }
    let config_bumped_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, bumped_cost).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(config_bumped_reply[1], STATUS_WAR_CONFIRM);
    let final_cost = u16::from_le_bytes([config_bumped_reply[8], config_bumped_reply[9]]);
    assert!(final_cost > bumped_cost);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        100
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );

    // 5) 新しい額 final_cost で再承認すれば確定し、AP・盤面・外交が更新される
    let ok_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, final_cost).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(ok_reply[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        100 - i64::from(final_cost)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
}

/// 課題3: 交戦中の単発塗りで、表示AP(上限)より実請求額が高くなった場合は
/// 宣戦確認(STATUS_WAR_CONFIRM)ではなく STATUS_ERROR で拒否し、AP・所有者・層・戦果を変更しない。
/// 同額・値下がりの場合はそのまま確定できる。
#[tokio::test]
async fn single_paint_at_war_enforces_max_cost_ap_without_war_confirm() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let idx_a = board.idx(10, 10);
    let idx_b = board.idx(11, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 1;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);
    board.cells[idx_b].faction_id = 2;
    board.cells[idx_b].color_id = 2;
    board.cells[idx_b].layers = 2;
    board.cells[idx_b].set_core(false);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = crate::db::now_rfc3339();
    for (fid, name, color) in [(1i64, "A", 1i64), (2i64, "B", 2i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)",
        )
        .bind(fid).bind(name).bind(color).bind(fid).bind(&now)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'hash', 50, ?, ?)",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid).bind(&now)
        .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(fid).bind(&now)
            .execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at) VALUES(1,1,2,1,?)")
        .bind(&now).execute(&state.pool).await.unwrap();

    let ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool).await.unwrap();

    // 上限 1 AP で送信 -> 実額が 1 AP を超えるため STATUS_ERROR（宣戦確認ではない）
    let rejected = process_cell_action_for_user(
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
                expected_owner: None,
                disable_alliance_support: false,
                target_layers: 0,
                start_layers: None,
                reinforce_only: false,
                max_cost_ap: Some(1),
            }),
        },
    )
    .await;
    assert_eq!(rejected[1], STATUS_ERROR);
    let quoted_cost = u16::from_le_bytes([rejected[8], rejected[9]]);
    assert!(quoted_cost > 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap(),
        ap_before
    );
    assert_eq!(state.board.read().cells[idx_b].faction_id, 2);
    assert_eq!(state.board.read().cells[idx_b].layers, 2);
    let captures: i64 = sqlx::query_scalar("SELECT faction_a_captures FROM diplomacy_wars WHERE faction_a=1 AND faction_b=2")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(captures, 0);

    // 対照: 提示された新コスト（同額）またはそれ以上（値下がり相当）なら確定成功
    let ok = process_cell_action_for_user(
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
                expected_owner: None,
                disable_alliance_support: false,
                target_layers: 0,
                start_layers: None,
                reinforce_only: false,
                max_cost_ap: Some(quoted_cost),
            }),
        },
    )
    .await;
    assert_eq!(ok[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_a].faction_id, 1);
    assert_eq!(state.board.read().cells[idx_b].faction_id, 1);
}

#[tokio::test]
async fn single_paint_colored_at_war_enforces_max_cost_ap_without_war_confirm() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let idx_a = board.idx(10, 10);
    let idx_b = board.idx(11, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 1;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);
    board.cells[idx_b].faction_id = 2;
    board.cells[idx_b].color_id = 2;
    board.cells[idx_b].layers = 2;
    board.cells[idx_b].set_core(false);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = crate::db::now_rfc3339();
    for (fid, name, color) in [(1i64, "A", 1i64), (2i64, "B", 2i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)",
        )
        .bind(fid).bind(name).bind(color).bind(fid).bind(&now)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'hash', 50, ?, ?)",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid).bind(&now)
        .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(fid).bind(&now)
            .execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at) VALUES(1,1,2,1,?)")
        .bind(&now).execute(&state.pool).await.unwrap();

    let ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool).await.unwrap();

    // 色指定通常塗り(PaintColored): 上限 1 AP を超えるなら STATUS_ERROR で AP・盤面を変更しない
    let rejected = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 9,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                target_layers: 0,
                start_layers: None,
                reinforce_only: false,
                max_cost_ap: Some(1),
            }),
        },
    )
    .await;
    assert_eq!(rejected[1], STATUS_ERROR);
    let quoted_cost = u16::from_le_bytes([rejected[8], rejected[9]]);
    assert!(quoted_cost > 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap(),
        ap_before
    );
    assert_eq!(state.board.read().cells[idx_b].faction_id, 2);
    assert_eq!(state.board.read().cells[idx_b].color_id, 2);
    assert_eq!(state.board.read().cells[idx_b].layers, 2);

    // 同額上限なら指定色(9)で成功
    let ok = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 9,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                target_layers: 0,
                start_layers: None,
                reinforce_only: false,
                max_cost_ap: Some(quoted_cost),
            }),
        },
    )
    .await;
    assert_eq!(ok[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_b].faction_id, 1);
    assert_eq!(state.board.read().cells[idx_b].color_id, 9);

    // 無料の色変更(Recolor)は max_cost_ap なしでも維持される
    let recolor_ok = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(recolor_ok[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_b].color_id, 5);
}

/// 課題2: 開戦確認後に防衛同盟へ新勢力が加盟した場合、単発開戦は STATUS_WAR_CONFIRM で拒否され、
/// 交戦・待機・AP・盤面・設立保護が一切変更されないことを検証。
#[tokio::test]
async fn single_declare_war_rejects_changed_war_scope_without_mutation() {
    check_single_declare_war_scope(false).await;
}

#[tokio::test]
async fn single_declare_war_broadcasts_only_actual_protection_changes() {
    check_single_declare_war_scope(true).await;
}

async fn check_single_declare_war_scope(with_wait: bool) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let idx_a = board.idx(10, 10);
    let idx_b = board.idx(11, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 1;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);
    board.cells[idx_b].faction_id = 2;
    board.cells[idx_b].color_id = 2;
    board.cells[idx_b].layers = 1;
    board.cells[idx_b].set_core(false);
    for (x, fid) in [(12,2), (20,3)] {
        let idx = board.idx(x,10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'DEF',2)")
        .execute(&state.pool).await.unwrap();
    for (fid, name, color, prot) in [(1i64, "A", 1i64, 5i64), (2i64, "B", 2i64, 0i64), (3i64, "C", 3i64, 4i64), (4, "D", 4, 7), (5, "E", 5, 8)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, protection_remaining_ticks) VALUES (?, 1, ?, ?, ?, ?, ?)",
        )
        .bind(fid).bind(name).bind(color).bind(fid).bind(&now).bind(prot)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'hash', 50, ?, ?)",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid).bind(&now)
        .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(fid).bind(&now)
            .execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2)")
        .execute(&state.pool).await.unwrap();
    let waiting: &[i64] = if with_wait { &[4] } else { &[] };
    if with_wait {
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)").execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_truces VALUES(1,1,4,5,'2026')").execute(&state.pool).await.unwrap();
    use crate::ws::tests::e2e::TestWsClient;
    let state=std::sync::Arc::new(state);
    sqlx::query("INSERT INTO sessions(token,user_id,expires_at_unix,created_at) VALUES(?,1,unixepoch()+3600,?)")
        .bind(crate::auth::hash_session_token("war_scope_cookie")).bind(&now).execute(&state.pool).await.unwrap();
    let app=axum::Router::new().route("/ws",axum::routing::get(crate::ws::ws_handler)).with_state(state.clone());
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr=listener.local_addr().unwrap();
    let server=tokio::spawn(async move {
        axum::serve(listener,app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
    });
    let mut client=TestWsClient::connect(addr,Some("seiryokuzu_session=war_scope_cookie")).await;
    async fn paint(client: &mut TestWsClient,scope:Option<u64>) -> Vec<u8> {
        let mut msg=vec![crate::protocol::OP_CLIENT_ACTION,11,0,10,0,0,1,1,2,0,1,0,50,0];
        if let Some(version)=scope {
            msg.extend_from_slice(&[0,0]);
            msg.extend_from_slice(&version.to_le_bytes());
        }
        client.send_binary(&msg).await;
        client.recv_binary_matching(std::time::Duration::from_secs(10),|b|b.first()==Some(&crate::protocol::OP_SERVER_ACTION_RESULT)).await
    }
    let mut rx = state.broadcast_tx.subscribe();
    let old_scope = crate::db::wars::compute_war_scope_version(&[2], waiting);

    // 確認後に新勢力 C(3) が防衛同盟に加盟
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();

    let legacy = paint(&mut client,None).await;
    assert_eq!(legacy[1], STATUS_ERROR);
    assert!(String::from_utf8_lossy(&legacy).contains("再読み込み"));
    let rejected = paint(&mut client,Some(old_scope)).await;
    assert_eq!(rejected[1], STATUS_WAR_CONFIRM);
    // 外交情報の再取得完了前の再確認
    let rejected = paint(&mut client,Some(old_scope)).await;
    assert_eq!(rejected[1], STATUS_WAR_CONFIRM);
    assert_eq!(state.board.read().cells[idx_b].faction_id, 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap(),
        50
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT protection_remaining_ticks FROM factions WHERE id=1")
            .fetch_one(&state.pool).await.unwrap(),
        5
    );
    let fresh = crate::db::wars::compute_war_scope_version(&[2,3], waiting);
    let accepted = paint(&mut client,Some(fresh)).await;
    assert_eq!(accepted[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&accepted));
    assert_eq!(state.board.read().cells[idx_b].faction_id, 1);
    assert!(sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap() < 50);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(), 2);
    let remaining: Vec<i64> = sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions ORDER BY id")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(remaining, vec![0,0,0,7,8]);
    let mut events = vec![];
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "war_declared" { events.push(ev); }
        }
    }
    server.abort();
    assert_eq!(events.len(),1);
    assert_eq!(events[0]["protection_broken_faction_ids"], serde_json::json!([1,3]));
}

use super::super::{action::*, batch_log::*};
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::{begin_immediate, init_memory_db};
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, PaintCondition, WarConfirm, AP_UNCHANGED, STATUS_ERROR, STATUS_OK, STATUS_WAR_CONFIRM};
use crate::season::SeasonPhase;
use crate::state::AppState;
use axum::body::Bytes;
use chrono::Utc;
use sqlx::Row;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Notify};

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
    assert_eq!(log_summaries[0], "(10, 10) の空き地を塗った (-1 AP)");
    assert_eq!(log_summaries[1], "(11, 10) の空き地を塗った (-1 AP)");
    assert_eq!(log_summaries[2], "(12, 10) の空き地を塗った (-1 AP)");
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        .any(|(c, s)| c == "war" && s.contains("「防衛国」中核を奪った")));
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        .position(|(_, c, s)| c == "diplomacy" && s == "勢力「対象国」へ宣戦布告した")
        .expect("宣戦布告ログが記録されるべきです");
    let terr_idx = logs
        .iter()
        .position(|(_, c, s)| c == "war" && s.contains("「対象国」中核を奪った"))
        .expect("中核奪取ログが記録されるべきです");
    let extinct_idx = logs
        .iter()
        .position(|(_, c, s)| {
            c == "faction" && s == "勢力「対象国」が勢力「攻撃国」によって中核マスを全て失い滅亡した"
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        log_summary.contains("「防衛国」領土を奪った"),
        "奪取内容の記録は維持されるべきです: {}",
        log_summary
    );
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);
    let f2 = rx_def.try_recv().expect("空き後の2回目奪取では通知されるべきです");
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["type"], "core_attacked");
    assert!(state.core_attack_alert_cooldown.contains_key(&(2, 1)));
}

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
        WarConfirm::new(3, 1, u16::MAX),
        WarConfirm::new(2, 3, u16::MAX),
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        "SELECT COUNT(*) FROM player_logs WHERE faction_id = 2 AND target_faction_id = 1 AND category = 'faction' AND summary = '勢力「防衛国」が勢力「攻撃国」によって中核マスを全て失い滅亡した'",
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        "SELECT COUNT(*) FROM player_logs WHERE faction_id = 2 AND category = 'faction' AND summary = '勢力「非中核小国」が勢力「攻撃国」によって全領土を失い滅亡した'",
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
    let r_claim = process_cell_action_for_user(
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r_cap[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_f2].faction_id, 1);
}

#[tokio::test]
async fn capture_enemy_normal_territory_notifies_defender() {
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
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 2, 1, 1, ?)")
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(allowed[1], STATUS_OK);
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
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(4, 3, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(3, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
        Some("他勢力への開戦により勢力「保護攻撃国」の保護期間が解除された")
    );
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
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
    *state.factions_cache.write() = Some((1, now_inst, Bytes::from_static(b"[]")));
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
    assert_eq!(log_summaries[0], "(11, 10) の空き地を塗った (-1 AP)");
    assert_eq!(log_summaries[1], "(12, 10) の「相手国」領土を奪った (-1 AP)");
    assert_eq!(log_summaries[2], "2 マス塗った (-2 AP)");
    assert!(
        log_summaries.iter().all(|s| !s.contains("中核復活")),
        "行動ログ出力に「中核復活」表記が含まれてはいけません: {:?}",
        log_summaries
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
            confirm_war: Some(WarConfirm::new(1, 2, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(3, 3, u16::MAX)), expected_faction_id: None, condition: None,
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

async fn setup_alliance_paint() -> AppState {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1(10,10) と 勢力2(11,10, 唯一の中核) を隣接配置。勢力3は勢力1の同盟国。
    // 勢力4(20,10, 唯一の中核) と 勢力5(30,10) は同盟国（勢力1の別拠点(19,10)から勢力4を初撃滅亡させても戦役が残るケース用）
    for (x, fid, cid) in [
        (10usize, 1u16, 1u8),
        (11, 2, 2),
        (15, 3, 3),
        (19, 1, 1),
        (20, 4, 4),
        (30, 5, 5),
    ] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    for (uid, name, fid, terr, cores) in [
        (1i64, "cta_u1", 1i64, 2i64, 2i64),
        (2, "cta_u2", 2, 1, 1),
        (3, "cta_u3", 3, 1, 1),
        (4, "cta_u4", 4, 1, 1),
        (5, "cta_u5", 5, 1, 1),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 100, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1)",
        )
        .bind(fid)
        .bind(format!("CtaF{}", fid))
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .bind(terr)
        .bind(cores)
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

    // 攻撃側同盟 (1, 3) と 防衛側同盟 (4, 5) を作成
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'AtkAlly', 10), (2, 1, 'DefAlly', 20)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (alliance_id, season_id, faction_id, designated) VALUES (1, 1, 1, 1), (1, 1, 3, 0), (2, 1, 4, 1), (2, 1, 5, 0)")
        .execute(&state.pool)
        .await
        .unwrap();

    state
}

#[tokio::test]
async fn alliance_paint_assigns_the_cell_to_the_route_owner_and_charges_the_player() {
    let state = setup_alliance_paint().await;
    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
                 VALUES (1,1,2,?,50), (1,2,3,?,50)")
        .bind(&now).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
                 SELECT 50, faction_id, 'ally', id, 1, 1 FROM alliance_members WHERE alliance_id=1")
        .execute(&state.pool).await.unwrap();
    // 勢力3の(15,10)だけが隣接する敵マス。
    {
        let mut board = state.board.write();
        let idx = board.idx(16,10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(16,10);
    }
    let mut msg = ClientActionMsg {
        x: 16, y: 10, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: Some(1),
        condition: Some(PaintCondition { disable_alliance_support: true, ..Default::default() }),
    };
    let rejected = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
    assert_eq!(rejected[1], STATUS_ERROR);
    // 見積もり後に自国の隣接が増えた場合と、失われた場合。
    for (neighbor, expected) in [(1, 3), (0, 1)] {
        {
            let mut board = state.board.write();
            let idx = board.idx(17, 10);
            board.cells[idx].faction_id = neighbor;
            board.mark_chunk_dirty(17, 10);
        }
        msg.condition = Some(PaintCondition { expected_owner: Some(expected), ..Default::default() });
        let result = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
        assert_eq!(result[1], STATUS_ERROR);
        assert!(String::from_utf8_lossy(&result).contains("再見積もり"));
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 100);
        let board = state.board.read();
        assert_eq!(board.cells[board.idx(16,10)].faction_id, 2);
    }
    msg.condition = Some(PaintCondition { expected_owner: Some(3), ..Default::default() });
    use crate::ws::connection::{finish_client_batch_end, ActiveBatchEndContext, BatchEndOutcome};
    let mut discount = None;
    let (accepted, log) = process_cell_action_batch_with_discount(
        &state, "127.0.0.1", 1, msg, false, 42, &mut discount, None,
    ).await;
    assert_eq!(accepted[1], STATUS_OK);
    assert!(discount.is_none());
    let log = log.unwrap();
    assert_eq!(log.faction_id, 3);
    let mut end = ActiveBatchEndContext::from_log(42, &log);
    assert_eq!(end.as_ref().unwrap().faction_id, 1);
    let mut active = Some(ActivePaintBatch::from_first(42, log));
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    assert_eq!(finish_client_batch_end(&state, 42, &mut active, &mut discount, &mut end, Some(&tx)).await,
        BatchEndOutcome::Handled);
    let ack: serde_json::Value = serde_json::from_slice(&rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ack["batch_id"], 42);
    assert_eq!(ack["user_id"], 1);
    assert_eq!(ack["faction_id"], 1);
    assert!(rx.try_recv().is_err());
    let cell = { let b = state.board.read(); b.cells[b.idx(16,10)] };
    assert_eq!((cell.faction_id, cell.color_id), (3,3));
    let stats: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT f.territory_count, u.ap FROM factions f JOIN users u ON u.faction_id=f.id
         WHERE f.id IN (1,3) ORDER BY f.id")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(stats[0].0, 2);
    assert!(stats[0].1 < 100);
    assert_eq!(stats[1], (2,100));
}

#[tokio::test]
async fn ally_expected_owner_mismatch_takes_precedence_over_target_layers_reached() {
    let state = setup_alliance_paint().await;
    {
        let mut board = state.board.write();
        let idx = board.idx(16, 10);
        // 味方が自国領1層として先取りした状態
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(16, 10);
    }

    let mismatch_msg = ClientActionMsg {
        x: 16,
        y: 10,
        mode: ActionMode::Paint,
        color_id: 1,
        confirm_war: None,
        expected_faction_id: Some(1),
        condition: Some(PaintCondition {
            target_layers: 1,
            expected_owner: Some(3),
            ..Default::default()
        }),
    };
    let res = process_cell_action_for_user(&state, "127.0.0.1", 1, mismatch_msg).await;
    assert_eq!(res[1], STATUS_ERROR);
    let text = String::from_utf8_lossy(&res);
    assert!(
        text.contains("領有者が変わりました"),
        "expected owner mismatch error, got: {text}"
    );
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap, 100);
    let cell = {
        let b = state.board.read();
        b.cells[b.idx(16, 10)]
    };
    assert_eq!((cell.faction_id, cell.layers), (1, 1));

    // 対照ケース: 予定領有者が一致する通常の目標層到達済み判定は維持される
    let matched_msg = ClientActionMsg {
        condition: Some(PaintCondition {
            target_layers: 1,
            expected_owner: Some(1),
            ..Default::default()
        }),
        ..mismatch_msg
    };
    let res_ok_skip = process_cell_action_for_user(&state, "127.0.0.1", 1, matched_msg).await;
    assert_eq!(res_ok_skip[1], STATUS_ERROR);
    let text_skip = String::from_utf8_lossy(&res_ok_skip);
    assert!(
        text_skip.contains("目標1層に到達済みです"),
        "expected target layers reached error, got: {text_skip}"
    );
}

#[tokio::test]
async fn first_strike_extinction_suppresses_call_to_arms_only_when_campaign_ends() {
    let state = setup_alliance_paint().await;
    // ケース1: 勢力1 -> 勢力2（防衛同盟なし）を初撃滅亡 -> 戦役は終了するため参戦要請は出ない
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);

    // WS の war_declared イベントに campaign_ended=true が付与されていること
    let mut saw_war_ended = false;
    let mut saw_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.len() > 1 && frame[0] == crate::protocol::OP_SERVER_EVENT_JSON {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if v["type"] == "war_declared" && v["defender_faction_id"] == 2 {
                assert_eq!(v["campaign_ended"], serde_json::json!(true));
                assert_eq!(v["attacker_allies"], serde_json::json!([]));
                assert_eq!(v["defender_allies"], serde_json::json!([]));
                saw_war_ended = true;
            }
            if v["type"] == "faction_extinct" && v["faction_id"] == 2 {
                saw_extinct = true;
            }
        }
    }
    assert!(saw_war_ended, "war_declared イベントが配信されるべき");
    assert!(saw_extinct, "faction_extinct イベントが配信されるべき");

    // 攻撃側同盟 (uid=3) へ「参戦要請」の保存通知は作成されないこと（当事者の開戦通知は維持）
    let ally_cta_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 3 AND title = '参戦要請'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(ally_cta_cnt, 0);
    let direct_war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 2 AND title = '開戦！'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(direct_war_cnt, 1);

    // ケース2: 勢力1 -> 勢力4（防衛同盟5あり）を初撃滅亡 -> 勢力5との戦役が残るため参戦要請が出る
    let mut bcast_rx2 = state.broadcast_tx.subscribe();
    let r2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(4, 1, u16::MAX)), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);

    let mut saw_active_war = false;
    while let Ok(frame) = bcast_rx2.try_recv() {
        if frame.len() > 1 && frame[0] == crate::protocol::OP_SERVER_EVENT_JSON {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if v["type"] == "war_declared" && v["defender_faction_id"] == 4 {
                assert!(v.get("campaign_ended").is_none());
                assert_eq!(v["attacker_allies"], serde_json::json!([3]));
                assert_eq!(v["defender_allies"], serde_json::json!([5]));
                saw_active_war = true;
            }
        }
    }
    assert!(saw_active_war);
    let ally_cta_cnt_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 3 AND title = '参戦要請'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(ally_cta_cnt_after, 1);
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
            confirm_war: Some(WarConfirm::new(2, 1, initial_cost)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, bumped_cost)), expected_faction_id: None, condition: None,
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
            confirm_war: Some(WarConfirm::new(2, 1, final_cost)), expected_faction_id: None, condition: None,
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

#[tokio::test]
async fn conditional_batch_reinforce_respects_target_layers_and_never_turns_into_capture() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1 (10,10: 2層, 10,11: 中核) と 勢力2 (11,10: 中核) を配置
    let idx_target = board.idx(10, 10);
    board.cells[idx_target].faction_id = 1;
    board.cells[idx_target].color_id = 1;
    board.cells[idx_target].layers = 2;

    let idx_f1_core = board.idx(10, 11);
    board.cells[idx_f1_core].faction_id = 1;
    board.cells[idx_f1_core].color_id = 1;
    board.cells[idx_f1_core].layers = 1;
    board.cells[idx_f1_core].set_core(true);

    let idx_f2_core = board.idx(11, 10);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 2;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    for (fid, name, color) in [(1i64, "A", 1i64), (2i64, "B", 2i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, 2, 1, 1)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (uid, uname) in [(1i64, "u1"), (2i64, "ally")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (?, ?, 'h', 1, 50, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 1) 味方(uid=2)が先に (10,10) を 2層→3層 へ補強する
    let ally_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(ally_reply[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_target].layers, 3);

    // 2) 後続の u1 が目標3層・重ね塗り限定で送った操作は、既に3層到達済みのため無変更スキップし AP を消費しない
    let skipped_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(skipped_reply[1], STATUS_ERROR);
    assert_eq!(u16::from_le_bytes([skipped_reply[8], skipped_reply[9]]), 0);
    assert_eq!(state.board.read().cells[idx_target].layers, 3);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        50
    );

    // 3) 所有者が敵勢力(2)に変わった場合も、重ね塗り限定のため奪取や開戦確認に化けず AP を消費しない
    {
        let mut b = state.board.write();
        b.cells[idx_target].faction_id = 2;
        b.cells[idx_target].color_id = 2;
        b.cells[idx_target].layers = 1;
    }
    let owner_changed_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(owner_changed_reply[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 2);
    assert_eq!(state.board.read().cells[idx_target].layers, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        50
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn first_strike_extinction_action_result_carries_extinct_faction_id() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    for (x, y, fid, cid) in [(10usize, 10usize, 1u16, 1u8), (11, 10, 2, 2)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    for (uid, name, fid) in [(1i64, "ext_att", 1i64), (2, "ext_def", 2)] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)")
            .bind(uid)
            .bind(name)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, 1, 1, 1)")
            .bind(fid)
            .bind(format!("ExtF{}", fid))
            .bind(fid)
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

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX)),
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let target_faction = u16::from_le_bytes([reply[6], reply[7]]);
    assert_eq!(
        target_faction, 2,
        "開戦と同時に相手勢力が滅亡した成功応答では target_faction に滅亡勢力IDを載せるべき"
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

/// 課題2: 開戦確認後に防衛同盟へ新勢力が加盟した場合、単発開戦は STATUS_WAR_CONFIRM で拒否され、
/// 交戦・待機・AP・盤面・設立保護が一切変更されないことを検証。
#[tokio::test]
async fn single_declare_war_rejects_changed_war_scope_without_mutation() {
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
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'DEF',2)")
        .execute(&state.pool).await.unwrap();
    for (fid, name, color, prot) in [(1i64, "A", 1i64, 5i64), (2i64, "B", 2i64, 0i64), (3i64, "C", 3i64, 0i64)] {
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
    let old_scope = crate::db::wars::compute_war_scope_version(&[2], &[]);

    // 確認後に新勢力 C(3) が防衛同盟に加盟
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();

    let rejected = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, 50).with_scope(old_scope)),
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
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
}

#[tokio::test]
async fn ally_support_capture_clears_old_painter_and_matches_ranking_and_db() {
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, layers: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = layers;
        b.cells[idx].set_core(core);
    };
    // 勢力1（操作者）: (1,1) のみ
    set_cell(&mut board, 1, 1, 1, 1, 1, true);
    board.set_painter_in_place(1, 1, 1);
    // 勢力2（同盟国）: (10,10)
    set_cell(&mut board, 10, 10, 2, 2, 1, true);
    board.set_painter_in_place(10, 10, 2);
    // 勢力3（敵）: (11,10) に旧敵塗り手 uid=3
    set_cell(&mut board, 11, 10, 3, 3, 1, false);
    board.set_painter_in_place(11, 10, 3);
    set_cell(&mut board, 12, 10, 3, 3, 1, true);
    board.set_painter_in_place(12, 10, 3);
    // 空き地 (2,1): 自力取得の対照セル
    let now = crate::db::now_rfc3339();
    for (uid, fid, name) in [(1i64, 1i64, "u1"), (2i64, 2i64, "u2"), (3i64, 3i64, "u3")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)")
            .bind(fid)
            .bind(format!("F{}", fid))
            .bind(fid)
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
    // 1-2 同盟、1-3 戦争、2-3 戦争（同一戦役 war_id=50）
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '同盟1', 10)")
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
    // 初期盤面と塗り手を DB に保存（DB再読込確認の前提）
    {
        let board = state.board.read();
        let chunk_payloads = board.extract_chunks_bytes_with_diffs(&[]);
        let painter_payloads: Vec<(usize, Vec<u8>)> =
            vec![(0, board.extract_painter_chunk_bytes(0))];
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        if !chunk_payloads.is_empty() {
            crate::db::save_chunks_in_tx(&mut tx, 1, &chunk_payloads).await.unwrap();
        }
        crate::db::save_painter_chunks_in_tx(&mut tx, 1, &painter_payloads).await.unwrap();
        tx.commit().await.unwrap();
    }

    // 1) 同盟支援で旧敵塗り手(uid=3)のいる (11,10) を同盟国(fid=2)帰属で奪取
    let ally_reply = process_cell_action_for_user(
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
                disable_alliance_support: false,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(
        ally_reply[1],
        STATUS_OK,
        "ally support failed: {}",
        String::from_utf8_lossy(&ally_reply[10..])
    );
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 2);
        assert_eq!(
            b.painter_at(11, 10),
            0,
            "同盟支援で同盟国に帰属したセルの旧敵塗り手はクリアされ、操作者UIDも入らないこと"
        );
    }

    // 2) 対照: 自力取得 (2,1) は操作者 uid=1 が塗り手になる
    let self_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 2,
            y: 1,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(self_reply[1], STATUS_OK);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(2, 1)].faction_id, 1);
        assert_eq!(b.painter_at(2, 1), 1);
        let counts = b.collect_painter_counts();
        assert_eq!(counts.get(&1).copied().unwrap_or(0), 2, "自勢力初期1 + 自力取得1 のみ");
        assert_eq!(counts.get(&2).copied().unwrap_or(0), 1, "同盟支援分は誰の個人保有数にも加算しない");
        assert_eq!(counts.get(&3).copied().unwrap_or(0), 1, "奪われた (11,10) の旧敵塗り手カウントは消える");
    }

    // 3) DBから塗り手チャンクを再読込しても一致すること
    let mut reloaded = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let saved_painters: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT chunk_id, data FROM cell_painter_chunks WHERE season_id = 1")
            .fetch_all(&pool)
            .await
            .unwrap();
    for (cid, blob) in saved_painters {
        reloaded.load_painter_chunk_bytes(cid as usize, &blob).unwrap();
    }
    assert_eq!(reloaded.painter_at(11, 10), 0);
    assert_eq!(reloaded.painter_at(2, 1), 1);
}

#[tokio::test]
async fn manual_paint_extinction_records_timelapse_event_for_owner_faction_without_duplicates_or_rollback_leak() {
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

    let post_insert_fail_reply = process_cell_action_for_user(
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
                disable_alliance_support: false,
                ..Default::default()
            }),
        },
    )
    .await;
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
    let cnt_after_rollback: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_events WHERE season_id = 1 AND kind = 'faction_extinct'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cnt_after_rollback, 0, "ロールバック時は faction_extinct が確定していないこと");

    // 3) 同盟支援による手動塗りで勢力3を滅亡させる
    let mut rx = state.broadcast_tx.subscribe();
    let ok_reply = process_cell_action_for_user(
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
                disable_alliance_support: false,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(
        ok_reply[1],
        STATUS_OK,
        "manual paint extinction failed: {}",
        String::from_utf8_lossy(&ok_reply[10..])
    );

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

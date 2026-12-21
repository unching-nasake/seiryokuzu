use super::super::action::process_cell_action_for_user;
use super::helpers::test_config;
use crate::board::{ActionMode, Board};
use crate::db::{begin_immediate, init_memory_db};
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, PaintCondition, OP_SERVER_DEV_DIFF, STATUS_ERROR, STATUS_OK};
use crate::season::SeasonPhase;
use crate::state::AppState;
use chrono::Utc;

#[tokio::test]
async fn develop_action_uses_stepped_ap_updates_income_broadcasts_diff_and_enforces_guards() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(11);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // 勢力1: 中核 (10,10) 開発度 1 (次コスト 100 AP -> 開発度 2)、通常 (11,10) 開発度 3 (次コスト 300 AP)
    // ※非中核の開発禁止はフェーズ3で導入する
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 1;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    board.set_development_in_place(10, 10, 1);

    let normal_idx = board.idx(11, 10);
    board.cells[normal_idx].faction_id = 1;
    board.cells[normal_idx].color_id = 1;
    board.cells[normal_idx].layers = 1;
    board.set_development_in_place(11, 10, 3);

    // 勢力2: (20,20)
    let other_idx = board.idx(20, 20);
    board.cells[other_idx].faction_id = 2;
    board.cells[other_idx].color_id = 2;
    board.cells[other_idx].layers = 1;
    board.cells[other_idx].set_core(true);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_development = 5;
    }

    let now = Utc::now().to_rfc3339();
    // 100 + 300 + 400 = 800 AP でちょうど3回開発可能
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'dev_user', 'h', 800, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 2, 1, 100, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, ever_had_territory, created_at) VALUES (2, 1, 'F2', 2, 2, 1, 1, 0, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut diff_rx = state.broadcast_diff_tx.subscribe();

    // 1) 中核 (10,10) 1 -> 2: コスト 100 AP、勢力ポイントは消費しない
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                target_layers: 3,
                max_cost_ap: Some(100),
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    assert_eq!(u32::from_le_bytes(r1[2..6].try_into().unwrap()), 700);
    assert_eq!(u16::from_le_bytes(r1[8..10].try_into().unwrap()), 100);
    assert_eq!(state.board.read().development_at(10, 10), 2);

    let pts: i64 =
        sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(pts, 100, "開発はAPのみ消費し勢力ポイントは減らない");

    let mut saw_dev_diff = false;
    while let Ok(frame) = diff_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_DEV_DIFF) {
            assert_eq!(u32::from_le_bytes(frame[9..13].try_into().unwrap()), 1);
            assert_eq!(u16::from_le_bytes(frame[13..15].try_into().unwrap()), 10);
            assert_eq!(u16::from_le_bytes(frame[15..17].try_into().unwrap()), 10);
            assert_eq!(frame[17], 2);
            saw_dev_diff = true;
        }
    }
    assert!(saw_dev_diff, "OP_SERVER_DEV_DIFF がブロードキャストされること");

    // 2) 同じ中核 (10,10) 2 -> 3: コスト 200 AP（max_cost_ap=100 なら拒否）
    let r_cost_mismatch = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                target_layers: 5,
                max_cost_ap: Some(100),
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(r_cost_mismatch[1], STATUS_ERROR);

    // 3) 通常 (11,10) 3 -> 4: コスト 300 AP
    let r2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                target_layers: 4,
                max_cost_ap: Some(300),
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);
    assert_eq!(u32::from_le_bytes(r2[2..6].try_into().unwrap()), 400);
    assert_eq!(state.board.read().development_at(11, 10), 4);

    // 4) 目標開発度到達済みは拒否
    let r_target = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                target_layers: 4,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(r_target[1], STATUS_ERROR);

    // 5) 4 -> 5 は 400 AP（残り 400 AP -> 0 AP）、5 -> 6 は max_development 到達で拒否
    let r3 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(r3[1], STATUS_OK);
    let r_max = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(r_max[1], STATUS_ERROR);

    // 6) AP 不足・他勢力マスは拒否
    let r_no_ap = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(r_no_ap[1], STATUS_ERROR);
    let r_enemy = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 20,
            mode: ActionMode::Develop,
            color_id: 0,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(r_enemy[1], STATUS_ERROR);

    // DB 永続化確認
    let (restored, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.development_at(10, 10), 2);
    assert_eq!(restored.development_at(11, 10), 5);
}

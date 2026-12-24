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
async fn develop_action_requires_core_uses_linear_ap_and_enforces_guards() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(11);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // 勢力1: 中核 (10,10) 開発度 1 (1→5に 100+200+300+400=1000 AP)、通常 (11,10) 開発度 1（開発不可）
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
    board.set_development_in_place(11, 10, 1);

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
    state.game_rules.write().max_development = 5;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'dev_user', 'h', 1000, 1, ?)")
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

    state.game_rules.write().protectorate_point_tribute_pct = 50;
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,2,1,?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut events = state.broadcast_tx.subscribe();
    let mut diff_rx = state.broadcast_diff_tx.subscribe();

    // 0) 非中核マス (11,10) は開発不可で AP を消費しない
    let r_non_core = process_cell_action_for_user(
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
    assert_eq!(r_non_core[1], STATUS_ERROR);
    assert_eq!(u32::from_le_bytes(r_non_core[2..6].try_into().unwrap()), 1000);
    assert_eq!(state.board.read().development_at(11, 10), 1);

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
                target_layers: 5,
                max_cost_ap: Some(100),
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(event["affected_faction_ids"], serde_json::json!([1, 2]));
    assert_eq!(u32::from_le_bytes(r1[2..6].try_into().unwrap()), 900);
    assert_eq!(u16::from_le_bytes(r1[8..10].try_into().unwrap()), 100);
    assert_eq!(state.board.read().development_at(10, 10), 2);

    let pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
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

    // 2) 中核 (10,10) 2 -> 3: コスト 200 AP（max_cost_ap=100 なら拒否）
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

    // 3) 2 -> 3 (200), 3 -> 4 (300), 4 -> 5 (400) で合計ちょうど 1000 AP 消費
    for (expected_after, expected_cost, expected_rem) in [(3u8, 200u16, 700u32), (4, 300, 400), (5, 400, 0)] {
        let r = process_cell_action_for_user(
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
                    max_cost_ap: Some(expected_cost),
                    ..Default::default()
                }),
            },
        )
        .await;
        assert_eq!(r[1], STATUS_OK);
        assert_eq!(u32::from_le_bytes(r[2..6].try_into().unwrap()), expected_rem);
        assert_eq!(u16::from_le_bytes(r[8..10].try_into().unwrap()), expected_cost);
        assert_eq!(state.board.read().development_at(10, 10), expected_after);
    }

    // 4) 目標開発度・上限到達済み、他勢力マスは拒否
    for (x, y, cond) in [
        (10, 10, Some(PaintCondition { target_layers: 5, ..Default::default() })),
        (10, 10, None),
        (20, 20, None),
    ] {
        let r = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Develop,
                color_id: 0,
                confirm_war: None,
                expected_faction_id: Some(1),
                condition: cond,
            },
        )
        .await;
        assert_eq!(r[1], STATUS_ERROR);
    }

    // DB 永続化確認
    let (restored, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.development_at(10, 10), 5);
    assert_eq!(restored.development_at(11, 10), 1);
}

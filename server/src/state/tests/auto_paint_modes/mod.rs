use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

mod diplomatic_borders;
mod dissolution_and_cores;
mod expansion_and_priority;
mod recolor_and_defense;

async fn check_member_paint_order(mode: &str, strategy: &str) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // (15, 15) の自領に他勢力を隣接させ、両メンバーが重ね塗りできるようにする
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx = board.idx(15, 15);
    board.cells[idx].terrain = 1;
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 4;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let neighbor = board.idx(16, 15);
    board.cells[neighbor].terrain = 1;
    board.cells[neighbor].faction_id = 2;
    board.cells[neighbor].layers = 1;
    board.cells[neighbor].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = 5;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // メンバー1: target_layers = 2（2層までしか塗らない）、メンバー2: target_layers = 0（上限5層まで塗る）
    sqlx::query(
        r#"INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap,
            auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_targets, created_at)
            VALUES (1, 'm1', 'h', 10, 1, 1, 0, ?, 2, ?, '{"cells":[{"x":15,"y":15}]}', ?),
                   (2, 'm2', 'h', 10, 1, 1, 0, 'all', 0, 'default', '{}', ?)"#,
    )
    .bind(mode)
    .bind(strategy)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(
            b.cells[b.idx(15, 15)].layers, 5,
            "メンバー1が2層で止めても後続メンバー2が上限5層まで重ね塗りできるべきです"
        );
    }
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 9);
    assert_eq!(ap2, 7);
}

async fn check_targeted_recolor_cap(ap: i64) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);

    for y in 0..10 {
        for x in 0..23 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 10;
            board.cells[idx].layers = 1;
            if x == 0 && y == 0 {
                board.cells[idx].set_core(true);
            }
        }
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, allow_member_recolor, ever_had_territory, created_at) VALUES (1, 1, 'RecolorCap', 2, 1, 230, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 22, "y2": 9, "color_id": 30 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'rc_cap_u', 'h', ?, 1, 1, 0, 'targeted', 2, ?, ?)",
    )
    .bind(ap)
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    let recolored_total = (0..10)
        .flat_map(|y| (0..23).map(move |x| (x, y)))
        .filter(|&(x, y)| b.cells[b.idx(x, y)].color_id == 30)
        .count();
    let reinforced_total = (0..10)
        .flat_map(|y| (0..23).map(move |x| (x, y)))
        .filter(|&(x, y)| b.cells[b.idx(x, y)].layers == 2)
        .count();
    assert_eq!(reinforced_total, ap as usize);
    assert_eq!(
        recolored_total,
        crate::state::auto_paint::MAX_AUTO_RECOLOR_PER_TICK
    );
    drop(b);

    // APを使い切っても次のTickで残りの色合わせは完了する。
    assert_eq!(state.run_auto_paint_tick(1).await.unwrap().len(), 30);
}

use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[tokio::test]
async fn auto_paint_shares_candidates_and_core_quota_across_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // 勢力1の既存領土を (50, 50) に1マス配置
    let idx = board.idx(50, 50);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 2;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.initial_core_quota = 3;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    for (uid, uname) in [(1, "m1"), (2, "m2")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_target_layers, created_at) VALUES (?, ?, 'h', 20, 1, 1, 10, 1, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(!changed.is_empty());

    // 初期中核枠3を超えて消費されていないことを確認
    let core_used: i64 = sqlx::query("SELECT initial_core_used FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("initial_core_used");
    assert!(
        core_used <= 3,
        "複数メンバー同時自動塗りで初期中核枠(3)を超えてはいけません: {}",
        core_used
    );

    // 2人とも既存領土からの連結拡大（隣接マス1AP）で塗れているため、高コストな飛び地ばかりになっていないことを確認
    let terr_count = state
        .board
        .read()
        .cells
        .iter()
        .filter(|c| c.faction_id == 1)
        .count();
    assert!(
        terr_count >= 15,
        "2人目も既存領土に隣接して塗れるべきです: terr_count={}",
        terr_count
    );
}

#[tokio::test]
async fn auto_paint_bridge_promotes_connected_enclave_within_initial_core_quota() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 1x6 の細い陸地回廊: (10,10)[中核] - (11,10)[空き] - (12,10)[飛び地] - (13,10)[飛び地] - (14,10)[飛び地] - (15,10)[空き]
    let mut terrain = vec![0u8; 250 * 250];
    for x in 10..=15 {
        terrain[10 * 250 + x] = 1;
    }
    let mut board = Board::from_terrain(250, 250, &terrain);
    let idx_core = board.idx(10, 10);
    board.cells[idx_core].faction_id = 1;
    board.cells[idx_core].color_id = 2;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);
    for x in 12..=14 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        // 総枠 4（使用済み 1 -> 残り 3: 橋渡し(11,10)で1 + 飛び地(12,10),(13,10)で2、計3消費）
        rules.initial_core_quota = 4;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 2, 1, 1, 4, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_target_layers, created_at) VALUES (1, 'm1', 'h', 10, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(!changed.is_empty());

    {
        let b = state.board.read();
        assert!(b.cells[b.idx(11, 10)].is_core(), "橋渡しマスは初期中核化する");
        assert!(b.cells[b.idx(12, 10)].is_core(), "連結した飛び地1マス目は昇格する");
        assert!(b.cells[b.idx(13, 10)].is_core(), "連結した飛び地2マス目も残枠内で昇格する");
        assert!(!b.cells[b.idx(14, 10)].is_core(), "枠上限超過の3マス目は非中核のまま");
        assert_eq!(
            b.cells[b.idx(15, 10)].faction_id,
            1,
            "未昇格の連結飛び地 (14,10) にも中核連結が伝播し、同一Tickで先の空き地 (15,10) まで拡張する"
        );
        assert!(!b.cells[b.idx(15, 10)].is_core(), "枠上限超過のため (15,10) も非中核のまま");
        let board_core_count = b
            .cells
            .iter()
            .filter(|c| c.faction_id == 1 && c.is_core())
            .count();
        assert_eq!(board_core_count, 4);
    }
    let core_used: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(core_used, 4);
}

#[tokio::test]
async fn execute_hourly_tick_notifies_auto_paint_result() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(50, 50);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 2;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 2, 1, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'ap_u1', 'h', 20, 1, 1, 10, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(1, "tok_ap_u1".to_string(), tx);

    state.execute_hourly_tick(true).await.unwrap();
    let frame = rx.try_recv().expect("自動塗り実行後に本人へ通知が届くべきです");
    assert_eq!(frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "auto_paint_executed");
    assert!(ev["spent_ap"].as_i64().unwrap() > 0);
    assert!(ev["painted_cells"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn auto_paint_zero_territory_with_1ap_does_not_infinite_loop() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
        state.cost_config.write().claim_cost = 2;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F0', 3, 1, 0, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'low_ap', 'h', 1, 1, 1, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    // 領土0（初回空き地コスト2AP）に対して予算1APのユーザーが無限ループせず正常終了すること
    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(changed.is_empty());
}

#[tokio::test]
async fn auto_paint_seed_skips_other_faction_active_old_core_cells() {
    // 1. 全陸地が他勢力(2)の有効な旧中核跡のとき、領土0勢力(1)はシード配置せずスキップする
    let pool_all_old = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board_all_old = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    for c in &mut board_all_old.cells {
        c.old_core_faction = 2;
        c.set_old_core_ttl(5);
    }
    let state_all_old = AppState::new(test_config(), pool_all_old, board_all_old, params.clone(), 1);
    {
        let mut rules = state_all_old.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 3, 1, 0, 1, ?), (2, 1, 'F2', 4, 2, 1, 0, ?)",
    )
    .bind(&now_str)
    .bind(&now_str)
    .execute(&state_all_old.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'seed_user', 'h', 10, 1, 1, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state_all_old.pool)
    .await
    .unwrap();

    let changed_all_old = state_all_old.run_auto_paint_tick(1).await.unwrap();
    assert!(
        changed_all_old.is_empty(),
        "他勢力の有効な旧中核跡空き地のみの場合はシード配置しないべきです"
    );

    // 2. 一部が通常空き地・残りが他勢力旧中核跡のとき、シードには必ず通常空き地が選ばれ初期中核化する
    let pool_mixed = init_memory_db().await.unwrap();
    let mut board_mixed = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    for y in 0..50 {
        for x in 0..50 {
            // 4分の1 (x,yとも偶数) のみ通常空き地、残り4分の3は他勢力旧中核跡
            if !(x % 2 == 0 && y % 2 == 0) {
                let idx = board_mixed.idx(x, y);
                board_mixed.cells[idx].old_core_faction = 2;
                board_mixed.cells[idx].set_old_core_ttl(5);
            }
        }
    }
    let state_mixed = AppState::new(test_config(), pool_mixed, board_mixed, params, 1);
    {
        let mut rules = state_mixed.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 3, 1, 0, 1, ?), (2, 1, 'F2', 4, 2, 1, 0, ?)",
    )
    .bind(&now_str)
    .bind(&now_str)
    .execute(&state_mixed.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'seed_user', 'h', 1, 1, 1, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state_mixed.pool)
    .await
    .unwrap();

    let changed_mixed = state_mixed.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed_mixed.len(), 1);
    let (sx, sy, scell) = changed_mixed[0];
    assert!(scell.is_core(), "通常空き地をシードとして選び初期中核化するべきです");
    assert_eq!(scell.old_core_faction, 0);
    assert_eq!(sx % 2, 0);
    assert_eq!(sy % 2, 0);
}

#[tokio::test]
async fn auto_freeze_tick_skips_ap_refill_and_auto_paint() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    state.game_rules.write().max_ticks = 100;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 99;
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'u_freeze', 'h', 20, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '凍結勢力', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let jst = crate::season::jst_offset();
    let slot_dt = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let slot_mk = slot_dt.timestamp() / 60;
    let summary = state
        .execute_scheduled_tick(false, slot_mk, None, slot_dt)
        .await
        .unwrap()
        .expect("Tick 100 が実行されるべきです");
    assert_eq!(summary.tick_number, 100);
    assert_eq!(state.current_phase(), SeasonPhase::Frozen);

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 20, "最終Tick自動凍結時はAP補充も自動塗りもスキップされるべきです");

    let refill_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'ap' AND summary LIKE '%AP 補充を実施した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(refill_logs, 0);
}

#[tokio::test]
async fn auto_start_minute_skips_both_ap_refill_and_auto_paint() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(50, 50);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 2;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
    }
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 2, 1, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'u_start_auto', 'h', 20, 1, 1, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let jst = crate::season::jst_offset();
    // デフォルト開幕時刻（土曜 00:00 JST）
    let sat_0000 = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let guard = state.action_mutex.lock().await;
    let summary = state
        .execute_tick_locked(
            guard,
            false,
            false,
            None,
            None,
            Some(sat_0000),
            Some(sat_0000),
            None,
        )
        .await
        .unwrap();
    assert_eq!(summary.changed_cell_count, 0, "開幕瞬間は自動塗りもスキップされるべきです");

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 20, "開幕瞬間はAP補充も自動塗り消費も起きないべきです");
}

#[tokio::test]
async fn auto_paint_shuffles_faction_order_and_propagates_same_tick_capture_candidates() {
    let mut saw_f1_first = false;
    let mut saw_f2_first = false;

    for _ in 0..48 {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

        // (10,10): 勢力1の5層中核（奪取コスト10AP > 1AP）
        let idx1 = board.idx(10, 10);
        board.cells[idx1].terrain = 1;
        board.cells[idx1].faction_id = 1;
        board.cells[idx1].color_id = 4;
        board.cells[idx1].layers = 5;
        board.cells[idx1].set_core(true);

        // (11,10): 勢力2の1層非中核（奪取コスト1AP）
        let idx2 = board.idx(11, 10);
        board.cells[idx2].terrain = 1;
        board.cells[idx2].faction_id = 2;
        board.cells[idx2].color_id = 8;
        board.cells[idx2].layers = 1;

        // (12,10): 勢力2の5層中核（奪取コスト10AP > 1AP）
        let idx3 = board.idx(12, 10);
        board.cells[idx3].terrain = 1;
        board.cells[idx3].faction_id = 2;
        board.cells[idx3].color_id = 8;
        board.cells[idx3].layers = 5;
        board.cells[idx3].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 500, 1, ?), (2, 1, 'F2', 8, 2, 500, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'u1', 'h', 1, 1, 1, 0, 'all', 1, ?), (2, 'u2', 'h', 1, 2, 1, 0, 'all', 1, ?)",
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

        state.run_auto_paint_tick(1).await.unwrap();
        let owner = state.board.read().cells[idx2].faction_id;
        let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        if ap2 == 0 {
            // 勢力1が先に (11,10) を奪取し、続けて勢力2が同一Tick内で奪還した
            assert_eq!(owner, 2, "先行勢力に奪われたマスを後続の被害側勢力が同一Tick内で奪還できるべきです");
            saw_f1_first = true;
        } else {
            // 勢力2が先に実行（奪える1APマスなし）-> 勢力1が (11,10) を奪取
            assert_eq!(owner, 1);
            saw_f2_first = true;
        }
        if saw_f1_first && saw_f2_first {
            break;
        }
    }
    assert!(saw_f1_first && saw_f2_first, "勢力間の実行順が公平にシャッフルされるべきです");
}

#[tokio::test]
async fn auto_paint_zero_ap_and_total_scan_budget_caps_work() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // (0,0)..(199,199) = 40,000 セルがすべて勢力1(色1)だが、AP=0 ユーザーは先頭 2,000 セル走査で打ち切られる
    // 矩形内は (y, x) 昇順走査されるため、先頭 (0, 0) 側が色変更され、末尾 (199, 199) 側は上限到達で未変更となる
    for y in 0..200 {
        for x in 0..200 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }
    let core_idx = board.idx(0, 0);
    board.cells[core_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, allow_member_recolor, ever_had_territory, created_at) VALUES (1, 1, 'ZeroApCap', 1, 1, 40000, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 199, "y2": 199, "color_id": 9 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'zero_ap_u', 'h', 0, 1, 1, 0, 'targeted', ?, ?)",
    )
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

    let summary = state.execute_hourly_tick(true).await.unwrap();
    let b = state.board.read();
    let recolored_count = b.cells.iter().filter(|c| c.color_id == 9).count();
    assert!(
        summary.changed_cell_count > 0
            && recolored_count > 0
            && recolored_count <= crate::state::auto_paint::MAX_AUTO_RECOLOR_PER_TICK,
        "AP=0 ユーザーの色変更セル数は 1..={} の範囲であるべきです (actual={}, total_changed={})",
        crate::state::auto_paint::MAX_AUTO_RECOLOR_PER_TICK,
        recolored_count,
        summary.changed_cell_count
    );
    assert_eq!(b.cells[b.idx(0, 0)].color_id, 9);
    assert_eq!(b.cells[b.idx(199, 199)].color_id, 1);
}

#[tokio::test]
async fn execute_tick_preserves_auto_paint_old_core_ttl_and_does_not_immediately_assimilate() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 海越え自然中核化の影響を受けない全面陸盤面で、自動塗り直後の同Tick同化・TTL減算が起きないことを検証する
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1: 中核 (18, 20) と隣接空き地 (19, 20)、さらに非中核の飛び地/前線 (20, 20)
    let idx_f1_core = board.idx(18, 20);
    board.cells[idx_f1_core].terrain = 1;
    board.cells[idx_f1_core].faction_id = 1;
    board.cells[idx_f1_core].color_id = 5;
    board.cells[idx_f1_core].layers = 10;
    board.cells[idx_f1_core].set_core(true);

    let idx_empty = board.idx(19, 20);
    board.cells[idx_empty].terrain = 1;

    let idx_f1_front = board.idx(20, 20);
    board.cells[idx_f1_front].terrain = 1;
    board.cells[idx_f1_front].faction_id = 1;
    board.cells[idx_f1_front].color_id = 5;
    board.cells[idx_f1_front].layers = 10;

    // 戦争中の勢力2の中核2マス: (21, 20)（1層・奪取対象）と (40, 40)（生存維持用）
    let idx_f2_target = board.idx(21, 20);
    board.cells[idx_f2_target].terrain = 1;
    board.cells[idx_f2_target].faction_id = 2;
    board.cells[idx_f2_target].color_id = 10;
    board.cells[idx_f2_target].layers = 1;
    board.cells[idx_f2_target].set_core(true);

    let idx_f2_keep = board.idx(40, 40);
    board.cells[idx_f2_keep].terrain = 1;
    board.cells[idx_f2_keep].faction_id = 2;
    board.cells[idx_f2_keep].color_id = 10;
    board.cells[idx_f2_keep].layers = 1;
    board.cells[idx_f2_keep].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;
    {
        let mut rules = state.game_rules.write();
        rules.initial_core_quota = 1;
        rules.assimilation_required_ticks = 1;
        rules.assimilation_max_distance = 5;
        rules.old_core_ttl_ticks = 1;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 2, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 2, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [
            { "x": 19, "y": 20 },
            { "x": 21, "y": 20 }
        ]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'att_u', 'h', 3, 1, 1, 0, 'targeted', 1, ?, ?)",
    )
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1回目のTick: 盤面ティック後に自動塗りが走るため、同Tick内のTTL減算・即同化昇格が起きないこと
    let s1 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s1.promoted_cores, 0);
    assert_eq!(s1.expired_old_cores, 0);
    {
        let b = state.board.read();
        let c_empty = b.cells[idx_empty];
        assert_eq!(c_empty.faction_id, 1);
        assert!(!c_empty.is_core(), "自動塗り獲得直後の非中核マスは同Tickで即中核化しないべきです");
        assert_eq!(c_empty.assimilation_ticks(), 0);

        let c_cap = b.cells[idx_f2_target];
        assert_eq!(c_cap.faction_id, 1);
        assert!(!c_cap.is_core());
        assert_eq!(c_cap.old_core_faction, 2);
        assert_eq!(c_cap.old_core_ttl(), 1, "自動塗り奪取直後の旧中核TTLは同Tickで減算されないべきです");
    }

    // 2回目は履歴のない2マスだけが昇格し、奪取したマスは履歴が消える。
    sqlx::query("UPDATE users SET auto_paint_enabled = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let s2 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s2.promoted_cores, 2);
    assert_eq!(s2.expired_old_cores, 1);
    let s2_tick_log: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE 'T#2 %'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        s2_tick_log,
        "T#2 完了（自然中核化2マス / 旧中核消滅1マス）"
    );
    {
        let b = state.board.read();
        let c_empty = b.cells[idx_empty];
        assert!(c_empty.is_core());
        assert_eq!(c_empty.assimilation_ticks(), 0);

        let c_front = b.cells[idx_f1_front];
        assert!(c_front.is_core());
        assert_eq!(c_front.assimilation_ticks(), 0);

        let c_cap = b.cells[idx_f2_target];
        assert!(!c_cap.is_core());
        assert_eq!(c_cap.assimilation_ticks(), 0);
        assert_eq!(c_cap.old_core_faction, 0);
        assert_eq!(c_cap.old_core_ttl(), 0);
    }

    let s3 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s3.promoted_cores, 1);
    assert_eq!(s3.expired_old_cores, 0);
    assert!(state.board.read().cells[idx_f2_target].is_core());
    let s3_tick_log: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE 'T#3 %'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(s3_tick_log, "T#3 完了（自然中核化1マス）");
}

#[tokio::test]
async fn auto_paint_promotes_enclave_cluster_priority_when_bridged_in_same_tick() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // (10,10)=中核, (11,10)=橋渡し空き地(Tier0), (12,10)=旧飛び地非中核, (13,10)=旧飛び地隣空き地(連結後Tier1)
    // (50,50)=別の非中核飛び地, (51,50)=その隣空き地(Tier2のまま)
    for (x, y) in [(10usize, 10usize), (11, 10), (12, 10), (13, 10), (50, 50), (51, 50)] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }
    let c_core = board.idx(10, 10);
    board.cells[c_core].faction_id = 1;
    board.cells[c_core].color_id = 4;
    board.cells[c_core].layers = 1;
    board.cells[c_core].set_core(true);

    let c_bridge_enc = board.idx(12, 10);
    board.cells[c_bridge_enc].faction_id = 1;
    board.cells[c_bridge_enc].color_id = 4;
    board.cells[c_bridge_enc].layers = 1;

    let c_other_enc = board.idx(50, 50);
    board.cells[c_other_enc].faction_id = 1;
    board.cells[c_other_enc].color_id = 4;
    board.cells[c_other_enc].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_BRIDGE', 4, 1, 100, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'bridge_u', 'h', 2, 1, 1, 0, 'all', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1, "1AP目で中核直隣の橋渡しマスが塗られるべき");
    assert_eq!(b.cells[b.idx(13, 10)].faction_id, 1, "連結によりTier1へ昇格した旧飛び地隣が2AP目で優先されるべき");
    assert_eq!(b.cells[b.idx(51, 50)].faction_id, 0, "未連結の別飛び地隣(Tier2)は後回しになるべき");
}

#[tokio::test]
async fn auto_paint_falls_back_to_lower_tier_when_core_adjacent_exceeds_budget() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    for (x, y) in [(9usize, 10usize), (10, 10), (11, 10), (12, 10)] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }
    // 勢力1: (10,10)=中核, (11,10)=非中核, (12,10)=空き地(Tier1, コスト1AP)
    let c_core = board.idx(10, 10);
    board.cells[c_core].faction_id = 1;
    board.cells[c_core].color_id = 4;
    board.cells[c_core].layers = 1;
    board.cells[c_core].set_core(true);

    let c_non_core = board.idx(11, 10);
    board.cells[c_non_core].faction_id = 1;
    board.cells[c_non_core].color_id = 4;
    board.cells[c_non_core].layers = 1;

    // 勢力2: (9,10)=敵中核5層(Tier0, コスト10AP)
    let c_enemy = board.idx(9, 10);
    board.cells[c_enemy].faction_id = 2;
    board.cells[c_enemy].color_id = 8;
    board.cells[c_enemy].layers = 5;
    board.cells[c_enemy].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_core_multiplier = 2.0;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_ATK', 4, 1, 100, 2, 1, 1, 1, ?), (2, 1, 'F_DEF', 8, 3, 100, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 目標層数1の低APメンバー(1AP)が先に、目標層数2の高APメンバー(10AP)が後に実行される
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'low_ap_u', 'h', 1, 1, 1, 0, 'all', 1, ?), (2, 'high_ap_u', 'h', 10, 1, 1, 0, 'all', 2, ?), (3, 'def_u', 'h', 0, 2, 0, 10, 'all', 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(
            b.cells[b.idx(12, 10)].faction_id, 1,
            "低APメンバーは高コストTier0をスキップしてTier1の空き地を塗れるべき"
        );
        assert_eq!(
            b.cells[b.idx(9, 10)].faction_id, 1,
            "退避されたTier0候補を後続の高APメンバーが奪取できるべき"
        );
    }
    let low_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let high_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(low_ap, 0);
    assert_eq!(high_ap, 0);
}

#[test]
fn tiered_candidates_weighted_pop_prefers_higher_adjacency_within_same_tier() {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    let mut rng = StdRng::seed_from_u64(42);
    let mut high_adj_picks = 0usize;
    let mut low_adj_picks = 0usize;
    let trials = 2000usize;

    for _ in 0..trials {
        let mut cand = TieredCandidates::default();
        cand.upsert((1, 1), 0, 1); // 重み 1
        cand.upsert((2, 2), 0, 4); // 重み 16
        let (pos, tier, adj) = cand.pop_weighted(&mut rng).unwrap();
        assert_eq!(tier, 0);
        if pos == (2, 2) {
            assert_eq!(adj, 4);
            high_adj_picks += 1;
        } else if pos == (1, 1) {
            assert_eq!(adj, 1);
            low_adj_picks += 1;
        } else {
            panic!("予期しない座標が選ばれました: {:?}", pos);
        }
    }

    assert!(
        high_adj_picks >= 1750,
        "adj=4（重み16）が adj=1（重み1）より圧倒的に多く選ばれるべきです: high={}, low={}",
        high_adj_picks,
        low_adj_picks
    );
    assert!(
        low_adj_picks >= 1,
        "adj=1 でも確率が 0 にならず選ばれるべきです: high={}, low={}",
        high_adj_picks,
        low_adj_picks
    );
}

#[test]
fn tiered_candidates_weighted_pop_strictly_preserves_tier_priority() {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    let mut rng = StdRng::seed_from_u64(7);
    let mut cand = TieredCandidates::default();
    cand.upsert((10, 10), 2, 8);
    cand.upsert((11, 11), 1, 8);
    cand.upsert((12, 12), 0, 1);

    let first = cand.pop_weighted(&mut rng).unwrap();
    let second = cand.pop_weighted(&mut rng).unwrap();
    let third = cand.pop_weighted(&mut rng).unwrap();
    assert_eq!(first, ((12, 12), 0, 1));
    assert_eq!(second, ((11, 11), 1, 8));
    assert_eq!(third, ((10, 10), 2, 8));
    assert!(cand.pop_weighted(&mut rng).is_none());
    assert!(cand.is_empty());
}

#[test]
fn tiered_candidates_upsert_and_remove_keep_index_consistent() {
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    let mut rng = StdRng::seed_from_u64(123);
    let mut cand = TieredCandidates::default();

    assert_eq!(cand.upsert((1, 1), 1, 1), None);
    assert_eq!(cand.upsert((1, 2), 1, 1), None);
    assert_eq!(cand.upsert((1, 3), 1, 1), None);
    assert_eq!(cand.upsert((2, 1), 2, 3), None);

    // 同一 (tier, adj) 再挿入でも重複しない
    assert_eq!(cand.upsert((1, 1), 1, 1), Some(1));
    // adj 増加および tier 昇格
    assert_eq!(cand.upsert((1, 2), 1, 4), Some(1));
    assert_eq!(cand.upsert((2, 1), 0, 2), Some(2));
    // 削除
    assert!(cand.remove(&(1, 1)));
    assert!(!cand.remove(&(1, 1)));
    assert!(!cand.contains(&(1, 1)));

    let mut popped = Vec::new();
    while let Some((pos, tier, adj)) = cand.pop_weighted(&mut rng) {
        popped.push((pos, tier, adj));
    }
    assert!(cand.is_empty());
    assert_eq!(
        popped,
        vec![((2, 1), 0, 2), ((1, 2), 1, 4), ((1, 3), 1, 1)]
    );
}

#[tokio::test]
async fn auto_paint_log_uses_nuttamasu_wording_instead_of_tomatsu() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 4;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'word_u', 'h', 5, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '表現確認国', 4, 1, ?)")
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

    let summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category = 'territory' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(
        summary.contains("マス塗り"),
        "自動塗りログは「塗った」表現であるべきです: {}",
        summary
    );
    assert!(
        !summary.contains("塗抹"),
        "自動塗りログに「塗抹」が含まれてはいけません: {}",
        summary
    );
}

#[tokio::test]
async fn auto_paint_reserve_mode_spends_only_excess_and_preserves_reserve() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let core_idx = board.idx(20, 20);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'ReserveF', 4, 1, 1, 1, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // u1: 温存60AP・所持70AP → 余剰10APのみ消費し残り60APになること
    // u2: 温存60AP・所持50AP → AP消費0（かつ targeted + カスタム色でAP0色合わせのみ実行）
    // u3: 温存0AP・所持8AP   → 全額消費可能
    let u2_targets = serde_json::json!({
        "rects": [],
        "cells": [
            { "x": 20, "y": 20, "color_id": 15 },
            { "x": 19, "y": 20, "color_id": 15 }
        ]
    })
    .to_string();
    sqlx::query(
        r#"
        INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_ap_mode, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
        VALUES
          (1, 'res_u1', 'h', 70, 1, 1, 25, 'reserve', 60, 'all', 1, '{}', ?),
          (2, 'res_u2', 'h', 50, 1, 1, 25, 'reserve', 60, 'targeted', 1, ?, ?),
          (3, 'res_u3', 'h', 8,  1, 0, 25, 'reserve', 0,  'all', 1, '{}', ?)
        "#,
    )
    .bind(&now)
    .bind(&u2_targets)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();

    let (ap1, ap2): (i64, i64) = (
        sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
    );
    assert_eq!(ap1, 60, "温存60AP・所持70APでは余剰10APのみ消費して60AP残るべきです");
    assert_eq!(ap2, 50, "温存60AP・所持50APではAPを消費しないべきです");
    {
        let b = state.board.read();
        assert_eq!(
            b.cells[b.idx(20, 20)].color_id, 15,
            "所持AP<=温存APでも targeted の色変更は AP0 で実行されるべきです"
        );
    }

    // u1・u2 は無効化し、u3 (温存0AP・所持8AP) で全AP消費を確認
    sqlx::query("UPDATE users SET auto_paint_enabled = 0 WHERE id IN (1, 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET auto_paint_enabled = 1 WHERE id = 3")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    let ap3: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 3")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap3, 0, "温存0APのときは所持APをすべて自動塗りに消費できるべきです");

    // Tick 補充後の値に対して温存ラインが適用されること（55AP + 固定10AP補充 = 65AP、温存60AP → 余剰5AP消費して60AP残る）
    sqlx::query("UPDATE users SET auto_paint_enabled = 0 WHERE id = 3")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET auto_paint_enabled = 1, ap = 55, auto_paint_reserve_ap = 60 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.ap_config.write().refill_min = 10;
    state.ap_config.write().refill_max = 10;
    state.execute_hourly_tick(true).await.unwrap();
    let ap1_after_tick: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ap1_after_tick, 60,
        "Tick補充後(55+10=65AP)に対して温存60APが適用され余剰5APのみ消費されるべきです"
    );
}

#[tokio::test]
async fn auto_paint_zero_ap_skips_already_matching_cells_to_reach_later_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // (0,0)..(199,199) = 40,000 セルをすべて勢力1にし、先頭 2,500 マスは既に目標色9、残りは旧色1にする
    for y in 0..200 {
        for x in 0..200 {
            let idx = board.idx(x, y);
            let flat = y * 200 + x;
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = if flat < 2_500 { 9 } else { 1 };
            board.cells[idx].layers = 1;
        }
    }
    let core_idx = board.idx(0, 0);
    board.cells[core_idx].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, allow_member_recolor, ever_had_territory, created_at) VALUES (1, 1, 'ZeroApSkip', 1, 1, 40000, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 199, "y2": 199, "color_id": 9 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'zero_ap_skip', 'h', 0, 1, 1, 0, 'targeted', ?, ?)",
    )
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

    state.execute_hourly_tick(true).await.unwrap();
    let b = state.board.read();
    let newly_recolored = (2_500..40_000)
        .filter(|&flat| {
            let x = flat % 200;
            let y = flat / 200;
            b.cells[b.idx(x, y)].color_id == 9
        })
        .count();
    assert_eq!(
        newly_recolored, 200,
        "先頭2,500マスが色一致済みでも2,501マス目以降から200マスが色合わせされるべきです"
    );
}

#[tokio::test]
async fn auto_paint_deferred_users_stay_at_front_after_shuffle_and_survive_simulate_before_commit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 0, 0, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 10人を登録し、ユーザー9と10を繰越リストに設定。全員が塗れるよう十分な空白地に、1マスだけ空き地があると全員は塗れないので、先頭側だけ塗れる状況を作る
    for uid in 1..=10_i64 {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at) VALUES (?, ?, 'h', 10, 1, 1, 0, 'all', ?)",
        )
        .bind(uid)
        .bind(format!("u{}", uid))
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 勢力1に(25,25)中核を置き、周囲1マス(26,25)のみ塗れるよう残りを海にする
    {
        let mut b = state.board.write();
        for c in &mut b.cells {
            c.terrain = 0;
        }
        let idx_core = b.idx(25, 25);
        b.cells[idx_core].terrain = 1;
        b.cells[idx_core].faction_id = 1;
        b.cells[idx_core].color_id = 1;
        b.cells[idx_core].layers = 1;
        b.cells[idx_core].set_core(true);
        let idx_open = b.idx(26, 25);
        b.cells[idx_open].terrain = 1;
    }
    // 最大層数1にして重ね塗りも防ぐことで、先頭の1人目だけが (26,25) を塗れる
    state.game_rules.write().max_layers = 1;

    for _ in 0..10 {
        *state.auto_paint_deferred_user_ids.lock() = vec![9, 10];
        let (sz, cells, painters) = {
            let b = state.board.read();
            (b.width, b.cells.clone(), b.cell_painters.clone())
        };
        let sim = state
            .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
            .await
            .unwrap();
        // 1) simulate_auto_paint 単体（コミット前）では元の繰越リストが消えないこと
        assert_eq!(*state.auto_paint_deferred_user_ids.lock(), vec![9, 10]);
        // 2) シャッフル後も繰越先頭の uid=9 が常に最初に (26,25) を塗ること
        assert_eq!(sim.user_updates.len(), 1);
        assert_eq!(sim.user_updates[0].uid, 9);
    }
}

#[tokio::test]
async fn auto_paint_zero_ap_step_skips_unaffordable_neutral_candidates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 100usize;
    // 全面陸地にして、中核周囲の Tier 0/1 空き地候補が大量にある状況を作る
    let terrain = vec![1u8; sz * sz];
    let mut board = Board::from_terrain(sz, sz, &terrain);

    // 勢力1の中核と横長の領土帯を配置し、隣接空き地候補を 2,100 マス以上作る
    for y in (1..70).step_by(2) {
        for x in 1..95 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
            if y == 1 && x == 1 {
                board.cells[idx].set_core(true);
            }
        }
    }
    // 中核から離れた位置（Tier 3 非連結飛び地側）に勢力1で包囲された勢力2の2マスを配置
    for y in 85..=87 {
        for x in 85..=88 {
            let idx = board.idx(x, y);
            if y == 86 && (x == 86 || x == 87) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
                if x == 85 && y == 85 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }
    let f2_core = board.idx(98, 98);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        // 空き地は 2 AP、敵通常マスは生 1 AP（包囲 -30% で 2 マス計 1 AP）
        cc.claim_cost = 2;
        cc.enemy_normal_multiplier = 0.5;
        cc.core_distance_rate = 0.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 500, 1, 3300, 1, 1, ?), (2, 1, 'F2', 2, 2, 500, 0, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // デフォルト方針・保有 AP 1（空き地コスト 2 AP 未満）でも空き地を空振りせず包囲敵2マスを奪取できること
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'skip_neutral', 'h', 1, 1, 1, 0, 'all', 1, 'default', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (sz_b, cells, painters) = {
        let b = state.board.read();
        (b.width, b.cells.clone(), b.cell_painters.clone())
    };
    let sim = state
        .simulate_auto_paint(1, sz_b, sz_b, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim.updated_cells[sz_b * 86 + 86].faction_id, 1);
    assert_eq!(sim.updated_cells[sz_b * 86 + 87].faction_id, 1);
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.used_ap, 1);
    assert_eq!(upd.painted, 2);
}

#[tokio::test]
async fn auto_paint_continues_for_fractional_rounding_down_step() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 100usize;
    let mut terrain = vec![0u8; sz * sz];
    terrain[50 * sz + 50] = 1;
    for y in 19..=21 {
        for x in 19..=22 {
            terrain[y * sz + x] = 1;
        }
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    for y in 19..=21 {
        for x in 19..=22 {
            let idx = board.idx(x, y);
            if y == 20 && (x == 20 || x == 21) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
            }
        }
    }
    let f1_core = board.idx(19, 19);
    board.cells[f1_core].set_core(true);
    let f2_core = board.idx(50, 50);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 10;
        cc.enemy_normal_multiplier = 1.0;
        // 単発では round(6.5) = 7 AP だが、2マス合計では round(13.0) = 13 AP（2マス目は 6 AP）
        cc.encirclement_attack_discount_pct = 35;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 11, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'frac_enc', 'h', 13, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (sz_b, cells, painters) = {
        let b = state.board.read();
        (b.width, b.cells.clone(), b.cell_painters.clone())
    };
    let sim = state
        .simulate_auto_paint(1, sz_b, sz_b, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim.updated_cells[sz_b * 20 + 20].faction_id, 1);
    assert_eq!(sim.updated_cells[sz_b * 20 + 21].faction_id, 1);
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(
        upd.used_ap, 13,
        "1マス目7 AP消費後の残6 APでも2マス目(6 AP)を奪取し合計13 APになるべきです"
    );
}

#[test]
fn core_proximity_mask_mark_core_updates_in_place_within_bbox() {
    let mut mask = crate::state::auto_paint::CoreProximityMask::build(
        50,
        50,
        &[(10, 10), (30, 30)],
        2,
    );
    assert!(mask.is_within(11, 11));
    assert!(!mask.is_within(20, 20));
    assert!(
        mask.mark_core(20, 20, 50, 50),
        "既存 bbox 内の新規中核はインプレース更新できるべきです"
    );
    assert!(mask.is_within(22, 22));
    assert!(!mask.is_within(23, 20));
    assert!(
        mask.mark_core(2, 2, 50, 50),
        "既存 bbox 外でも上限までは extra_cores としてインプレース保持できるべきです"
    );
    assert!(mask.is_within(4, 4));
    assert!(!mask.is_within(5, 2));
    for i in 0..63 {
        assert!(mask.mark_core(45 + i / 50, i % 50, 50, 50));
    }
    assert!(
        !mask.mark_core(49, 49, 50, 50),
        "extra_cores 上限超過時は false を返しフォールバック対象にすべきです"
    );
}

#[test]
fn core_proximity_mask_keeps_working_outside_initial_bbox_and_simple_point_skips_split() {
    let mut mask = crate::state::auto_paint::CoreProximityMask::build(
        100,
        100,
        &[(10, 10)],
        5,
    );
    assert!(mask.is_within(15, 15));
    assert!(!mask.is_within(40, 40));
    // 初期 bbox 外に新中核を追加しても上限まではマスクを破棄せず維持する
    assert!(mask.mark_core(40, 40, 100, 100));
    assert!(mask.is_within(44, 44));
    assert!(mask.is_within(15, 15));

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut is_conn = vec![false; 50 * 50];
    // 外周葉マス・角マスの喪失は 3×3 局所窓内で単一連結成分なので simple point = true
    for (x, y) in [(10usize, 10usize), (11, 10), (10, 11), (11, 11)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        is_conn[idx] = true;
    }
    assert!(
        crate::state::auto_paint::is_local_simple_point_for_faction(
            &board, &is_conn, 11, 11, 1
        )
    );
    // 橋渡しセル (20,20) が左右 (19,20) と (21,20) を繋ぐ場合は 2 成分に分断されるため false
    for (x, y) in [(19usize, 20usize), (20, 20), (21, 20)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        is_conn[idx] = true;
    }
    assert!(
        !crate::state::auto_paint::is_local_simple_point_for_faction(
            &board, &is_conn, 20, 20, 1
        )
    );
}

#[tokio::test]
async fn auto_paint_only_user_is_recorded_in_board_painted_user_ids() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'AutoOnlyF', 4, 42, 1, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (42, 'auto_only_u', 'h', 5, 1, 1, 0, 'auto', 1, '[]', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    assert!(!state.board.read().has_painted_user(42));
    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(!changed.is_empty(), "自動塗りで1マス以上塗られるべきです");
    assert!(
        state.board.read().has_painted_user(42),
        "自動塗り後の盤面差し替えで painted_user_ids へ登録されるべきです"
    );
}

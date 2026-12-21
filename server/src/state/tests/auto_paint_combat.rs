use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[tokio::test]
async fn auto_paint_capture_enemy_core_notifies_defender_with_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    // 勢力1の隣接領土 (20, 20) と 勢力2の隣接中核マス (21, 20), (22, 20) のみ陸地にして確実に奪取させる
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);
    for x in [21usize, 22usize] {
        let idx = board.idx(x, 20);
        board.cells[idx].terrain = 1;
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    // 全中核喪失による即時滅亡を回避するため、離れた陸地に予備の中核を配置（海越え奪取されない高層）
    let idx_keep = board.idx(50, 50);
    board.cells[idx_keep].terrain = 1;
    board.cells[idx_keep].faction_id = 2;
    board.cells[idx_keep].color_id = 10;
    board.cells[idx_keep].layers = 100;
    board.cells[idx_keep].set_core(true);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'att_auto', 'h', 100, 1, 1, 100, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (2, 'def_auto', 'h', 100, 2, 0, 50, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '自動防衛国', 10, 2, ?)")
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

    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_auto".to_string(), tx_def);

    state.execute_hourly_tick(true).await.unwrap();

    let mut core_alerts = Vec::new();
    while let Ok(frame) = rx_def.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "core_attacked" {
                    core_alerts.push(ev);
                }
            }
        }
    }
    assert_eq!(core_alerts.len(), 1, "自動塗りによる敵中核奪取時もクールダウンにより1件だけ通知されるべきです");
    assert_eq!(core_alerts[0]["defender_faction_id"], 2);
    assert_eq!(core_alerts[0]["attacker_faction_id"], 1);
    assert_eq!(core_alerts[0]["attacker_name"], "自動攻撃国");
    assert_eq!(core_alerts[0]["cells"], serde_json::json!([[21, 20], [22, 20]]));

    let (def_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(def_notifs.len(), 1);
    assert_eq!(def_notifs[0].title, "侵略された！");
    assert_eq!(def_notifs[0].message, "「自動攻撃国」に領土を 2 マス奪われました！");
    assert_eq!(def_notifs[0].highlight_cells, Some(vec![[21, 20], [22, 20]]));
}

#[tokio::test]
async fn auto_paint_capture_enemy_core_does_not_consume_cooldown_when_defender_offline() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);
    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);
    // 防衛側の滅亡を防ぐための予備中核
    let idx_keep = board.idx(50, 50);
    board.cells[idx_keep].terrain = 1;
    board.cells[idx_keep].faction_id = 2;
    board.cells[idx_keep].color_id = 10;
    board.cells[idx_keep].layers = 100;
    board.cells[idx_keep].set_core(true);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 初期100 APと2回分の補充の合計を、予備中核の基本奪取コスト（150 AP）未満に保つ。
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
    }
    let assert_capture = |x| {
        let board = state.board.read();
        assert_eq!(
            board.cells[board.idx(x, 20)].faction_id, 1,
            "({x}, 20) を奪取できていません"
        );
        let reserve = board.cells[idx_keep];
        assert_eq!(reserve.faction_id, 2, "予備中核が奪取されました");
        assert!(reserve.is_core(), "防衛側の予備中核が失われました");
    };

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'att_off', 'h', 100, 1, 1, 100, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (2, 'def_off', 'h', 100, 2, 0, 50, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '自動防衛国', 10, 2, ?)")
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

    // 1回目: 防衛側オフラインなのでクールダウンは記録されない
    state.execute_hourly_tick(true).await.unwrap();
    assert_capture(21);
    assert!(
        !state.core_attack_alert_cooldown.contains_key(&(2, 1)),
        "防衛側オフライン時はクールダウンを消費しないべきです"
    );

    // 2回目: 防衛側がオンラインになった状態で別の中核マスを自動奪取すると通知が届く
    {
        let mut b = state.board.write();
        let idx3 = b.idx(22, 20);
        b.cells[idx3].terrain = 1;
        b.cells[idx3].faction_id = 2;
        b.cells[idx3].color_id = 10;
        b.cells[idx3].layers = 1;
        b.cells[idx3].set_core(true);
    }
    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_online".to_string(), tx_def);
    state.execute_hourly_tick(true).await.unwrap();
    assert_capture(22);

    let mut core_alerts = 0usize;
    while let Ok(frame) = rx_def.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "core_attacked" {
                    core_alerts += 1;
                }
            }
        }
    }
    assert_eq!(core_alerts, 1, "オンライン復帰後の次の中核奪取では通知されるべきです");
}

#[tokio::test]
async fn auto_paint_enemy_capture_records_target_faction_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 周囲を海(0)にし、(20,20) と (21,20) のみ陸地(1)にして自動塗りが確実に敵領土を奪取するようにする
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);
    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'att_log', 'h', 50, 1, 1, 100, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, 1, '自動防衛国', 10, 1, ?)")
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

    state.execute_hourly_tick(true).await.unwrap();

    let log_rows = sqlx::query(
        "SELECT faction_id, target_faction_id, category, summary FROM player_logs WHERE user_id = 1 AND category = 'war' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_rows.len(), 1);
    assert_eq!(log_rows[0].get::<i64, _>("faction_id"), 1);
    assert_eq!(log_rows[0].get::<i64, _>("target_faction_id"), 2);
    assert!(log_rows[0].get::<String, _>("summary").contains("自動防衛国"));
}

#[tokio::test]
async fn auto_paint_targeted_never_paints_unwarred_enemy_and_works_with_zero_territory() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 未開戦勢力2のマスを (40, 40) に配置
    let enemy_idx = board.idx(40, 40);
    board.cells[enemy_idx].faction_id = 2;
    board.cells[enemy_idx].color_id = 8;
    board.cells[enemy_idx].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    // 勢力1は領土0
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 0, 1, ?), (2, 1, 'F2', 8, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [{ "x1": 40, "y1": 40, "x2": 41, "y2": 40 }],
        "cells": []
    })
    .to_string();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'zero_u1', 'h', 10, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(40, 40)].faction_id, 2, "未開戦敵地は奪わない");
        assert_eq!(b.cells[b.idx(41, 40)].faction_id, 1, "指定内の空き地に拠点を作成すべき");
    }
}

#[tokio::test]
async fn tick_extinction_broadcasts_faction_extinct_before_diffs_and_skips_auto_paint_notice_for_extinct_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // 勢力1の中核 (20, 20) と 勢力2の最後の中核 (21, 20)
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 10;
    board.cells[idx1].set_core(true);

    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);

    // 勢力2の離れた陸地（(50, 50) のみに隣接空き地なし・自動塗り対象外にしないよう (50, 50) が防衛中核の反対側にあると想定）
    // 勢力2メンバーが AP=1 で空き地 (51, 50) を塗れるようにしつつ、中核 (21, 20) は 10AP 未満で守れない
    // → 中核 (21, 20) を 1層(2AP) にし、勢力2は AP=1 で自動塗り可能・隣接空き地 (51, 50) を持つ形にする
    let idx_base2 = board.idx(50, 50);
    board.cells[idx_base2].terrain = 1;
    board.cells[idx_base2].faction_id = 2;
    board.cells[idx_base2].color_id = 10;
    board.cells[idx_base2].layers = 1;
    let idx_empty2 = board.idx(51, 50);
    board.cells[idx_empty2].terrain = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    // AP補充0にして実行APをテスト制御する
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '滅亡国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, created_at) VALUES (1, 'att_u', 'h', 50, 1, 1, 100, 'all', ?), (2, 'def_u', 'h', 1, 2, 1, 100, 'all', ?)",
    )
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
    state.register_ws_user_sender(2, "tok_def".to_string(), tx_def);
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    let mut order: Vec<String> = Vec::new();
    while let Ok(frame) = bcast_rx.try_recv() {
        match frame.first().copied() {
            Some(crate::protocol::OP_SERVER_EVENT_JSON) => {
                let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                order.push(ev["type"].as_str().unwrap().to_string());
            }
            Some(crate::protocol::OP_SERVER_TICK_SYNC) => {
                order.push("tick_sync".to_string());
            }
            _ => {}
        }
    }
    assert_eq!(
        order,
        vec![
            "faction_extinct".to_string(),
            "tick_sync".to_string(),
            "hourly_tick".to_string(),
        ],
        "Tick滅亡時は重要イベントチャネルで faction_extinct -> tick_sync -> hourly_tick の順で配信されるべきです: {:?}",
        order
    );
    let mut diff_count = 0usize;
    while let Ok(frame) = bcast_diff_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_CELL_DIFF) {
            diff_count += 1;
        }
    }
    assert!(diff_count > 0, "Tick滅亡時は差分チャネルへ OP_SERVER_CELL_DIFF が配信されるべきです");

    // 滅亡した勢力2メンバーには auto_paint_executed が送られないこと
    while let Ok(frame) = rx_def.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            assert_ne!(
                ev["type"], "auto_paint_executed",
                "同一Tickで滅亡した勢力メンバーに auto_paint_executed は送信されるべきではありません"
            );
        }
    }
}

#[tokio::test]
async fn auto_paint_extinction_preserves_third_faction_old_core_history_on_captured_cell() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // 勢力1の中核 (20, 20)
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 10;
    board.cells[idx1].set_core(true);

    // 勢力2は非中核マス (21, 20) のみ所有し、生存中の第三勢力(3)の旧中核履歴が付いている
    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].old_core_faction = 3;
    board.cells[idx2].set_old_core_ttl(5);

    // 第三勢力(3)の中核 (50, 50)
    let idx3 = board.idx(50, 50);
    board.cells[idx3].terrain = 1;
    board.cells[idx3].faction_id = 3;
    board.cells[idx3].color_id = 15;
    board.cells[idx3].layers = 1;
    board.cells[idx3].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '非中核小国', 10, 2, 100, 1, 0, 1, 1, ?), (3, 1, '第三国', 15, 3, 100, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, created_at) VALUES (1, 'att_u', 'h', 50, 1, 1, 100, 'all', ?)",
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    let b = state.board.read();
    let c = b.cells[idx2];
    assert_eq!(c.faction_id, 1);
    assert!(!c.is_core());
    assert_eq!(
        c.old_core_faction, 3,
        "自動塗りで非中核小国を滅亡させても、奪取セル上の第三勢力の旧中核履歴は維持されるべきです"
    );
    // 盤面ティックが先行するため 5 -> 4 に減算された状態で維持される
    assert_eq!(c.old_core_ttl(), 4);
}

#[tokio::test]
async fn auto_paint_targeted_skips_non_adjacent_enemy_and_captures_after_enclave_claim() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // y=9(x=0..=29) を海にして (10,10) 港と沿岸空き地 (29,10) を結びつつ、敵 (30,10) は内陸のまま保つ
    for x in 0..=29 {
        let sea_idx = board.idx(x, 9);
        board.cells[sea_idx].terrain = 0;
    }
    let base_idx = board.idx(10, 10);
    board.cells[base_idx].faction_id = 1;
    board.cells[base_idx].color_id = 4;
    board.cells[base_idx].layers = 1;
    board.cells[base_idx].set_core(true);

    // 離れた勢力2の通常領土 (30, 10)（非中核）と中核 (35, 10)（滅亡防止）
    for (x, y, is_core) in [(30usize, 10usize, false), (35usize, 10usize, true)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.core_distance_rate = 0.0;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 100, 1, 1, 1, 1, ?), (2, 1, 'F2', 8, 2, 100, 2, 1, 0, 1, ?)",
    )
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

    // 1. 交戦中勢力の非隣接マス (30, 10) のみ指定 → 奪取されず AP も消費されない
    let enemy_only_targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 30, "y": 10}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_u', 'h', 20, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&enemy_only_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed1 = state.run_auto_paint_tick(1).await.unwrap();
    assert!(changed1.is_empty(), "非隣接の他勢力マスは自動塗りでも奪取されないべきです");
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 20);
    assert_eq!(state.board.read().cells[state.board.read().idx(30, 10)].faction_id, 2);

    // 2. 非隣接空き地 (29, 10) と隣接する敵マス (30, 10) を指定 → 空き地を飛び地塗り後に敵マスを連鎖奪取
    let bridge_and_enemy_targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 29, "y": 10}, {"x": 30, "y": 10}]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&bridge_and_enemy_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    let changed2 = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed2.len(), 2);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(29, 10)].faction_id, 1, "空き地 (29, 10) が飛び地塗りされるべき");
        assert_eq!(b.cells[b.idx(30, 10)].faction_id, 1, "空き地隣接後の敵マス (30, 10) が連鎖奪取されるべき");
    }
    // 飛び地 (29, 10): 1 AP、隣接奪取 (30, 10): 1 AP -> 計 2 AP 消費
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap2, 18);
}

#[tokio::test]
async fn auto_paint_invade_targets_only_enemies_and_conserves_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1 (10,10) 中核、隣に勢力2 (11,10) 1マス・勢力3 (9,10) 1マス、他は空き地
    // 勢力2・3には遠くにも中核を残し、滅亡しないようにする
    for (fid, x, y, core) in [
        (1u16, 10usize, 10usize, true),
        (2u16, 11usize, 10usize, false),
        (2u16, 40usize, 40usize, true),
        (3u16, 9usize, 10usize, false),
        (3u16, 45usize, 45usize, true),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(core);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'Inv1', 1, 1, 1, 1, 1, ?), (2, 1, 'Inv2', 2, 0, 1, 2, 1, ?), (3, 1, 'Inv3', 3, 0, 1, 2, 1, ?)")
        .bind(&now).bind(&now).bind(&now)
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?), (1, 1, 3, ?)")
        .bind(&now).bind(&now)
        .execute(&state.pool).await.unwrap();

    // 1. All モード × invade（特定勢力 2 指定）: 勢力 2 の (11,10) のみ奪取し、勢力 3 (9,10)・空き地・重ね塗りは行わず AP 温存
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'inv_u', 'h', 20, 1, 1, 100, 'all', 5, '{}', 'invade', 2, ?)")
        .bind(&now)
        .execute(&state.pool).await.unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1, "指定敵勢力2の領土は奪取されるべき");
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 3, "他敵勢力3は塗られず温存されるべき");
        assert_eq!(b.cells[b.idx(10, 9)].faction_id, 0, "空き地は塗られず温存されるべき");
        assert_eq!(b.cells[b.idx(10, 10)].layers, 1, "重ね塗りもせず温存されるべき");
    }
    let ap_after_1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap_after_1, 19, "1マス分(1 AP)のみ消費して残APは温存されるべき");

    // 2. All モード × invade（ランダム = 0）: 残っている敵勢力 3 の (9,10) だけ奪取し、空き地や重ね塗りはしない
    sqlx::query("UPDATE users SET auto_paint_strategy_faction_id = 0 WHERE id = 1")
        .execute(&state.pool).await.unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 1, "ランダム侵攻で残存敵勢力3が奪取されるべき");
        assert_eq!(b.cells[b.idx(10, 9)].faction_id, 0, "敵地が尽きても空き地は塗らない");
        assert_eq!(b.cells[b.idx(10, 10)].layers, 1, "敵地が尽きても重ね塗りはしない");
    }
    let ap_after_2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap_after_2, 18);

    // 3. Targeted モードでは DB に invade が残っていても方針は無視され、範囲内の勢力2・勢力3・空き地・重ね塗り・AP0色合わせが通常通り動作する
    {
        let mut b = state.board.write();
        for (fid, x, y) in [(1u16, 20usize, 20usize), (2u16, 21usize, 20usize), (3u16, 20usize, 21usize)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = fid as u8;
            b.cells[idx].layers = 1;
        }
    }
    let targets = serde_json::json!({
        "rects": [],
        "cells": [
            {"x": 20, "y": 20, "color_id": 15},
            {"x": 21, "y": 20},
            {"x": 20, "y": 21},
            {"x": 20, "y": 19}
        ]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_mode = 'targeted', auto_paint_targets = ?, auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 2 WHERE id = 1")
        .bind(&targets)
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool).await.unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(21, 20)].faction_id, 1, "範囲モードでは侵攻方針を無視し勢力2も奪取されるべき");
        assert_eq!(b.cells[b.idx(20, 21)].faction_id, 1, "範囲モードでは侵攻方針を無視し勢力3も奪取されるべき");
        assert_eq!(b.cells[b.idx(20, 19)].faction_id, 1, "範囲モードでは侵攻方針を無視し空き地も獲得されるべき");
        assert!(b.cells[b.idx(20, 20)].layers > 1, "範囲モードでは侵攻方針を無視し重ね塗りも行われるべき");
        assert_eq!(b.cells[b.idx(20, 20)].color_id, 15, "AP0色合わせは維持されるべき");
    }
    let ap_after_3: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap_after_3, 0, "拡張3マス+重ね塗りで残り18 APが使い切られるべき");
}

#[tokio::test]
async fn auto_paint_increments_war_capture_counts() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // F1: (10,10) 中核 / F2: (11,10), (12,10), (15,10)中核
    for (x, y, fid, color, is_core) in [
        (10usize, 10usize, 1u16, 4u8, true),
        (11, 10, 2, 8, false),
        (12, 10, 2, 8, false),
        (15, 10, 2, 8, true),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = color;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'APF1', 4, 1, 1, 1, 1, 1, 1, ?), (2, 1, 'APF2', 8, 2, 1, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let targets = serde_json::json!({
        "rects": [[11, 10, 12, 10]],
        "cells": [],
        "cell_colors": {},
        "rect_colors": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_ap_mode, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'ap_u1', 'h', 20, 1, 1, 100, 'ratio', 'targeted', 1, ?, 'invade', ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();

    let (a_cap, b_cap): (i64, i64) = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((a_cap, b_cap), (2, 0));
}

#[tokio::test]
async fn auto_paint_extinction_updates_candidates_and_removes_extinct_enemy() {
    // 1) FactionCandidates::remove_enemy_faction の単体検証
    let mut fc = crate::state::auto_paint::FactionCandidates::default();
    fc.upsert((1, 1), 2, 0, 2);
    fc.upsert((2, 2), 3, 1, 1);
    assert!(fc.has_enemy_for(Some(2), true));
    assert!(fc.has_enemy_for(Some(3), true));
    fc.remove_enemy_faction(2);
    assert!(!fc.has_enemy_for(Some(2), true));
    assert!(fc.has_enemy_for(Some(3), true));
    assert!(!fc.contains(&(1, 1)));
    assert!(fc.contains(&(2, 2)));

    // 2) 同一Tick内で勢力2を滅亡させた際、元勢力2の遠方飛び地と隣接残存領土が空き地候補へ昇格し後続処理で塗られること
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    // 勢力1: (10,10) 中核 / 勢力2: (11,10) 中核(唯一), (9,10) 非中核, (30,30) 非中核飛び地
    // 周りは海なので、勢力2滅亡前は (9,10) も (30,30) も勢力1とは戦争中の敵だが、(9,10) のみ隣接・(30,30) は非隣接
    for (x, y) in [(9usize, 10usize), (10, 10), (11, 10), (30, 30)] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }
    {
        let idx = board.idx(10, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 10;
        board.cells[idx].set_core(true);
    }
    {
        let idx = board.idx(11, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    for (x, y) in [(9usize, 10usize), (30, 30)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 8;
        board.cells[idx].layers = 1;
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'ExtA', 4, 1, 100, 1, 1, 1, 1, ?), (2, 1, 'ExtB', 8, 3, 100, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // u1 (target_layers=1, Targeted): (11,10) だけ指定して勢力2を滅亡させる
    // u2 (target_layers=2, All): 同一勢力1の後続ユーザーとして空き地化した (9,10) を獲得する
    // さらに u1 のターゲットに (30,30) も含め、非隣接敵地→滅亡空き地化→enclave_expand で塗られることも確認
    let u1_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 11, "y": 10 }, { "x": 30, "y": 30 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'ext_u1', 'h', 50, 1, 1, 100, 'targeted', 1, ?, 'default', ?), (2, 'ext_u2', 'h', 50, 1, 1, 100, 'all', 2, '{}', 'default', ?)",
    )
    .bind(&u1_targets)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();

    let b = state.board.read();
    assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1, "(11,10) は u1 が奪取しているべき");
    assert_eq!(
        b.cells[b.idx(30, 30)].faction_id, 1,
        "勢力2滅亡で空き地化した非隣接マス (30,30) も同一Tick内で u1 が獲得できるべき"
    );
    assert_eq!(
        b.cells[b.idx(9, 10)].faction_id, 1,
        "勢力2滅亡で空き地化した隣接マス (9,10) が候補更新により後続の全画面モード u2 に塗られるべき"
    );
}

#[tokio::test]
async fn auto_paint_extinction_preserves_survivor_core_connectivity_on_cleared_old_core_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力2: 中核 (10, 10) のみ保有（勢力1との戦争で滅亡対象）
    let c2 = board.idx(10, 10);
    board.cells[c2].faction_id = 2;
    board.cells[c2].layers = 1;
    board.cells[c2].color_id = 2;
    board.cells[c2].set_core(true);

    // 勢力1: (9, 10) を中核として持つ
    let idx_1_core = board.idx(9, 10);
    board.cells[idx_1_core].faction_id = 1;
    board.cells[idx_1_core].layers = 1;
    board.cells[idx_1_core].color_id = 1;
    board.cells[idx_1_core].set_core(true);

    // 勢力3（生存勢力）: (20, 20) を中核、周囲を海で囲み唯一の連結前線 (21, 20) に old_core_faction=2 を設定
    // (21, 20) の唯一の空き地隣が (22, 20)（(22, 19..=21) のうち (22,19)/(22,21) も海にしておく）
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let x = (20isize + dx) as usize;
            let y = (20isize + dy) as usize;
            let sea_idx = board.idx(x, y);
            board.cells[sea_idx].terrain = 0;
        }
    }
    let s1 = board.idx(22, 19);
    board.cells[s1].terrain = 0;
    let s2 = board.idx(22, 21);
    board.cells[s2].terrain = 0;

    let idx_3_core = board.idx(20, 20);
    board.cells[idx_3_core].faction_id = 3;
    board.cells[idx_3_core].layers = 1;
    board.cells[idx_3_core].color_id = 3;
    board.cells[idx_3_core].set_core(true);

    let idx_3_front = board.idx(21, 20);
    board.cells[idx_3_front].terrain = 1;
    board.cells[idx_3_front].faction_id = 3;
    board.cells[idx_3_front].layers = 1;
    board.cells[idx_3_front].color_id = 3;
    board.cells[idx_3_front].old_core_faction = 2;
    board.cells[idx_3_front].set_old_core_ttl(10);

    let idx_3_enclave = board.idx(35, 35);
    board.cells[idx_3_enclave].faction_id = 3;
    board.cells[idx_3_enclave].layers = 1;
    board.cells[idx_3_enclave].color_id = 3;

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 500, 1, 1, 1, 1, ?), (2, 1, 'F2', 2, 2, 500, 0, 1, 1, 1, ?), (3, 1, 'F3', 3, 3, 500, 1, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, created_at) VALUES (1, 'u1_ext', 'h', 50, 1, 1, 100, 'all', 'invade', ?), (2, 'u2_ext', 'h', 0, 2, 0, 50, 'all', 'default', ?), (3, 'u3_surv', 'h', 1, 3, 1, 100, 'all', 'default', ?)",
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
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    *state.auto_paint_deferred_user_ids.lock() = vec![1, 3];
    let (sz_b, cells, painters) = {
        let b = state.board.read();
        (b.width, b.cells.clone(), b.cell_painters.clone())
    };
    let sim = state
        .simulate_auto_paint(1, sz_b, sz_b, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert!(
        sim.extinct_factions.iter().any(|&(fid, _, _)| fid == 2),
        "勢力2が滅亡するべきです"
    );
    assert_eq!(sim.updated_cells[sz_b * 20 + 21].old_core_faction, 0);
    assert_eq!(sim.updated_cells[sz_b * 20 + 21].faction_id, 3);
    assert_eq!(
        sim.updated_cells[sz_b * 20 + 22].faction_id,
        3,
        "生存勢力の前線連結が維持されていれば Tier 1 の (22, 20) が100%選ばれるべきです"
    );
    let enclave_painted = [
        (34, 34), (35, 34), (36, 34),
        (34, 35),           (36, 35),
        (34, 36), (35, 36), (36, 36),
    ]
    .into_iter()
    .filter(|&(x, y)| sim.updated_cells[sz_b * y + x].faction_id == 3)
    .count();
    assert_eq!(
        enclave_painted, 0,
        "非連結飛び地 (35,35) の周囲は塗られないべきです"
    );
}

#[tokio::test]
async fn simulate_auto_paint_applies_encirclement_attack_discount() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力1の中核 (10,10) と、勢力2の孤立占領地 (20,20) を8近傍包囲する勢力1マス群
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((20isize + dx) as usize, (20isize + dy) as usize);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
        }
    }
    let target_idx = board.idx(20, 20);
    board.cells[target_idx].faction_id = 2;
    board.cells[target_idx].layers = 1;
    board.cells[target_idx].color_id = 2;

    // 勢力2の本拠中核 (40,40)（滅亡しないように配置）
    let f2_core = board.idx(40, 40);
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
        cc.encirclement_attack_discount_pct = 30;
    }
    // 包囲陥落無効 (encirclement_capture_ticks = 0) でも包囲攻撃ボーナス有効なら自動塗りに割引が適用される
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 9, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 残 AP 7（通常コスト 10 AP 未満だが包囲ボーナス -30% で 7 AP なら奪取可能）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'enc_att', 'h', 7, 1, 1, 100, 'all', 1, 'invade', 2, ?)",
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
    assert_eq!(
        sim.updated_cells[sz_b * 20 + 20].faction_id,
        1,
        "残APが通常コスト未満でも包囲割引適用後APで包囲中の敵マスを奪取できるべきです"
    );
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.used_ap, 7);
}

#[tokio::test]
async fn simulate_auto_paint_applies_stepped_encirclement_discount_by_elapsed_ticks() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((20isize + dx) as usize, (20isize + dy) as usize);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
        }
    }
    let target_idx = board.idx(20, 20);
    board.cells[target_idx].faction_id = 2;
    board.cells[target_idx].layers = 1;
    board.cells[target_idx].color_id = 2;

    let f2_core = board.idx(40, 40);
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
        cc.encirclement_attack_discount_pct = 30;
    }
    // 5 Tick 陥落設定: 0 Tick = 0% (10 AP), 2 Tick = 15% (9 AP), 3 Tick = 23% (8 AP)
    state.game_rules.write().encirclement_capture_ticks = 5;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 9, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 残 AP 8: 0 Tick (10 AP) / 2 Tick (9 AP) では奪取不可、3 Tick (8 AP) で奪取可能
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'step_att', 'h', 8, 1, 1, 100, 'all', 1, 'invade', 2, ?)",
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

    // 0 Tick 経過: 割引 0% (10 AP) で奪取不可
    let sim0 = state
        .simulate_auto_paint(1, sz_b, sz_b, cells.clone(), painters.clone(), &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim0.updated_cells[target_idx].faction_id, 2);

    // 2 Tick 経過: 割引 15% (9 AP) で残 AP 8 では奪取不可
    let mut enc2 = HashMap::new();
    enc2.insert(
        target_idx,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 2,
        },
    );
    let sim2 = state
        .simulate_auto_paint(1, sz_b, sz_b, cells.clone(), painters.clone(), &enc2, None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim2.updated_cells[target_idx].faction_id, 2);

    // 3 Tick 経過: 割引 23% (8 AP) でちょうど奪取成功
    let mut enc3 = HashMap::new();
    enc3.insert(
        target_idx,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );
    let sim3 = state
        .simulate_auto_paint(1, sz_b, sz_b, cells, painters, &enc3, None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim3.updated_cells[target_idx].faction_id, 1);
    let upd = sim3.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.used_ap, 8);
}

#[tokio::test]
async fn auto_paint_defender_receives_only_encirclement_discount() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 候補が侵略側2マスのみになるよう必要箇所だけ陸地にする
    let mut terrain = vec![0u8; 100 * 100];
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            let x = (20isize + dx) as usize;
            let y = (20isize + dy) as usize;
            terrain[y * 100 + x] = 1;
        }
    }
    terrain[10 * 100 + 10] = 1;
    terrain[10 * 100 + 11] = 1;
    terrain[40 * 100 + 40] = 1;
    let mut board = Board::from_terrain(100, 100, &terrain);

    // 防衛側の中核と侵略側の非包囲中核（10 AP）
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    let f2_adj_core = board.idx(11, 10);
    board.cells[f2_adj_core].faction_id = 2;
    board.cells[f2_adj_core].layers = 1;
    board.cells[f2_adj_core].color_id = 2;
    board.cells[f2_adj_core].set_core(true);

    // 包囲された通常マス（-30%で7 AP）
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((20isize + dx) as usize, (20isize + dy) as usize);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
        }
    }
    let encircled_idx = board.idx(20, 20);
    board.cells[encircled_idx].faction_id = 2;
    board.cells[encircled_idx].layers = 1;
    board.cells[encircled_idx].color_id = 2;

    // 勢力2の予備中核 (40,40)（滅亡防止）
    let f2_reserve_core = board.idx(40, 40);
    board.cells[f2_reserve_core].faction_id = 2;
    board.cells[f2_reserve_core].layers = 1;
    board.cells[f2_reserve_core].color_id = 2;
    board.cells[f2_reserve_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 10;
        cc.enemy_normal_multiplier = 1.0;
        cc.enemy_core_multiplier = 1.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'Def', 1, 1, 10, 1, 9, 1, 1, ?), (2, 1, 'Att', 2, 2, 10, 0, 3, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 包囲7 AP + 中核10 AP
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_auto', 'h', 17, 1, 1, 100, 'all', 1, 'invade', 2, ?)",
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
    // 勢力2が侵略側（attacker_faction_id = 2）、勢力1が防衛側
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 2, ?)",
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
    assert_eq!(
        sim.updated_cells[sz_b * 20 + 20].faction_id,
        1,
        "包囲された通常マスを奪取できるべきです"
    );
    assert_eq!(
        sim.updated_cells[sz_b * 10 + 11].faction_id,
        1,
        "中核は通常コストで奪取できるべきです"
    );
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.used_ap, 17);
}

#[tokio::test]
async fn auto_paint_applies_total_ap_discount_for_one_ap_cells_and_zero_ap_steps() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 100usize;
    // 必要な陸地のみ配置（勢力1の中核、勢力2の予備中核、包囲された勢力2の10マスと周囲の勢力1包囲壁）
    let mut terrain = vec![0u8; sz * sz];
    terrain[5 * sz + 5] = 1;
    terrain[50 * sz + 50] = 1;
    // (10..20, 20) の横一列10マスを勢力2にし、その周囲1マスを勢力1で8近傍包囲する
    for y in 19..=21 {
        for x in 9..=20 {
            terrain[y * sz + x] = 1;
        }
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    for y in 19..=21 {
        for x in 9..=20 {
            let idx = board.idx(x, y);
            if y == 20 && (10..=19).contains(&x) {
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
    let f2_core = board.idx(50, 50);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 27, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 11, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 保有 AP 7（元コスト 1 AP × 10 マス = 10 AP に -30% の合計割引適用でちょうど 7 AP）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'batch_enc', 'h', 7, 1, 1, 100, 'all', 1, 'invade', 2, ?)",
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
        .simulate_auto_paint(1, sz_b, sz_b, cells.clone(), painters.clone(), &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    let captured_10 = (10..=19)
        .filter(|&x| sim.updated_cells[sz_b * 20 + x].faction_id == 1)
        .count();
    assert_eq!(
        captured_10, 10,
        "1 AP×10マスに包囲 -30% の合計割引が適用され、7 AP で全10マス奪取できるべきです"
    );
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.used_ap, 7);
    assert_eq!(upd.painted, 10);

    // 保有 AP 1 でも 1マス目(1 AP) + 2マス目(0 AP ステップ) の計2マスを奪取できること
    sqlx::query("UPDATE users SET ap = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let sim_one = state
        .simulate_auto_paint(1, sz_b, sz_b, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    let captured_2 = (10..=19)
        .filter(|&x| sim_one.updated_cells[sz_b * 20 + x].faction_id == 1)
        .count();
    assert_eq!(
        captured_2, 2,
        "残予算 0 になった後も 0 AP ステップにより 2マス目を奪取できるべきです"
    );
    let upd_one = sim_one.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd_one.used_ap, 1);
    assert_eq!(upd_one.painted, 2);
}

#[tokio::test]
async fn auto_paint_targeted_mode_applies_weighted_total_discount_and_ignores_skipped_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 100usize;
    let mut terrain = vec![0u8; sz * sz];
    terrain[5 * sz + 5] = 1;
    terrain[50 * sz + 50] = 1;
    // 隣接する非包囲マスと包囲マスを用意する

    // さらに予算不足でスキップされる高コスト敵中核 (10,11) を配置
    terrain[10 * sz + 10] = 1;
    terrain[10 * sz + 11] = 1;
    terrain[11 * sz + 10] = 1;
    for y in 19..=21 {
        for x in 19..=21 {
            terrain[y * sz + x] = 1;
        }
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    // 非包囲の通常マス（1 AP）
    let non_enc_normal = board.idx(11, 10);
    board.cells[non_enc_normal].faction_id = 2;
    board.cells[non_enc_normal].layers = 1;
    board.cells[non_enc_normal].color_id = 2;

    // 予算不足の中核（10 AP）
    let expensive_core = board.idx(10, 11);
    board.cells[expensive_core].faction_id = 2;
    board.cells[expensive_core].layers = 1;
    board.cells[expensive_core].color_id = 2;
    board.cells[expensive_core].set_core(true);

    // 包囲された通常マス（-30%）
    for y in 19..=21 {
        for x in 19..=21 {
            let idx = board.idx(x, y);
            if x == 20 && y == 20 {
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

    let f2_reserve_core = board.idx(50, 50);
    board.cells[f2_reserve_core].faction_id = 2;
    board.cells[f2_reserve_core].layers = 1;
    board.cells[f2_reserve_core].color_id = 2;
    board.cells[f2_reserve_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.enemy_core_multiplier = 10.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'Def', 1, 1, 10, 1, 9, 1, 1, ?), (2, 1, 'Att', 2, 2, 10, 0, 4, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 目標指定モードで高コスト中核、非包囲マス、包囲マスを指定。
    // 中核をスキップして残り2マスに2 APを消費する
    let targets_json = r#"{"rects":[],"cells":[{"x":10,"y":11},{"x":11,"y":10},{"x":20,"y":20}]}"#;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_disc', 'h', 2, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(targets_json)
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
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 2, ?)",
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
    assert_eq!(
        sim.updated_cells[sz_b * 11 + 10].faction_id,
        2,
        "予算不足の敵中核はスキップされるべきです"
    );
    assert_eq!(sim.updated_cells[sz_b * 10 + 11].faction_id, 1);
    assert_eq!(sim.updated_cells[sz_b * 20 + 20].faction_id, 1);
    let upd = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
    assert_eq!(upd.painted, 2);
    assert_eq!(
        upd.used_ap, 2,
        "スキップされた敵中核が累積割引を汚染せず、2マスの加重合計割引 2 AP が適用されるべきです"
    );
}

#[tokio::test]
async fn auto_paint_default_war_border_priority_fallback_and_starvation_guard() {
    // ケース1: 戦争中のデフォルト方針は交戦中の敵勢力に接する国境を空き地側外周より優先して重ね塗りする
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![0u8; 50 * 50]);
        // 細長い1行陸地: (24,25)=空き地, (25,25)..=(27,25)=勢力1(1層), (28,25)=敵勢力2(5層中核: 奪取10APで予算超過)
        for x in 24usize..=28 {
            let idx = board.idx(x, 25);
            board.cells[idx].terrain = 1;
        }
        for x in 25usize..=27 {
            let idx = board.idx(x, 25);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
            if x == 26 {
                board.cells[idx].set_core(true);
            }
        }
        let eidx = board.idx(28, 25);
        board.cells[eidx].faction_id = 2;
        board.cells[eidx].color_id = 8;
        board.cells[eidx].layers = 5;
        board.cells[eidx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'WarF1', 4, 1, 100, 3, 1, 1, 1, ?), (2, 1, 'WarF2', 8, 0, 100, 1, 1, 0, 1, ?)",
        )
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
        // AP=3 (拡張基本枠2APで空き地(24,25)を1AP獲得 → 残り2APで防衛重ね塗り)
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'war_bal_u', 'h', 3, 1, 1, 100, 'all', 3, 'default', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        {
            let b = state.board.read();
            assert_eq!(b.cells[b.idx(24, 25)].faction_id, 1, "空き地(24,25)が拡張されるべき");
            assert_eq!(
                b.cells[b.idx(27, 25)].layers, 3,
                "交戦敵国境(27,25)が空き地側外周より優先して3層まで補強されるべき"
            );
            assert_eq!(b.cells[b.idx(24, 25)].layers, 1);
            assert_eq!(b.cells[b.idx(25, 25)].layers, 1);
        }
    }

    // ケース2: 防衛で余った予算は Phase 3 で再拡張へ自動融通される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let base = board.idx(25, 25);
        board.cells[base].faction_id = 1;
        board.cells[base].color_id = 4;
        board.cells[base].layers = 2; // 既に目標2層到達済み
        board.cells[base].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 2;
            cc.reinforce_cost = 1;
        }
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'FallF', 4, 1, 100, 1, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        // AP=10, claim=2, reinforce=1, target_layers=2:
        // Phase 1(拡張枠5AP): 2マス拡張(4AP消費, 残6AP) -> Phase 2(防衛): 新規2マスを2層化(2AP消費, 残4AP) -> Phase 3(再拡張): 残4APで2マス拡張
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'fall_u', 'h', 10, 1, 1, 100, 'all', 2, 'default', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        {
            let b = state.board.read();
            let owned: Vec<_> = b.cells.iter().filter(|c| c.faction_id == 1).collect();
            let total_layers: u32 = owned.iter().map(|c| c.layers as u32).sum();
            assert_eq!(owned.len(), 1 + 4, "Phase 1(2マス) + Phase 3(2マス) = 計4マス拡張されるべき");
            assert_eq!(total_layers, 2 + 4 + 2, "既存2層 + 新規4マス(1層) + 防衛2回 = 計8層であるべき");
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0, "全10APが無駄なく使い切られるべき");
    }

    // ケース3: 高コスト敵マス(8AP)は予算10APの半分(5AP)を超えても1マス救済で奪取でき、残2APが防衛へ回る
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![0u8; 50 * 50]);
        for x in [20usize, 21usize] {
            let idx = board.idx(x, 20);
            board.cells[idx].terrain = 1;
        }
        let own = board.idx(20, 20);
        board.cells[own].faction_id = 1;
        board.cells[own].color_id = 4;
        board.cells[own].layers = 1;
        board.cells[own].set_core(true);

        let enemy = board.idx(21, 20);
        board.cells[enemy].faction_id = 2;
        board.cells[enemy].color_id = 8;
        board.cells[enemy].layers = 5; // 敵中核5層は 5 × 1.5 を切り上げて 8 AP
        board.cells[enemy].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'Starve1', 4, 1, 100, 1, 1, 1, 1, ?), (2, 1, 'Starve2', 8, 0, 100, 1, 1, 0, 1, ?)",
        )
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
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'starve_u', 'h', 10, 1, 1, 100, 'all', 3, 'default', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        {
            let b = state.board.read();
            assert_eq!(
                b.cells[b.idx(21, 20)].faction_id, 1,
                "予算半額超(8AP)の高コスト敵中核も1マス救済で奪取できるべき"
            );
            let total_layers = b.cells[b.idx(20, 20)].layers + b.cells[b.idx(21, 20)].layers;
            assert_eq!(total_layers, 4, "残り2APで防衛重ね塗りが2回行われるべき");
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }

    // ケース4: target_layers = 1（重ね塗りなし）では100%拡張に使われる
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let base = board.idx(25, 25);
        board.cells[base].faction_id = 1;
        board.cells[base].color_id = 4;
        board.cells[base].layers = 1;
        board.cells[base].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'NoReinf', 4, 1, 100, 1, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'no_reinf_u', 'h', 10, 1, 1, 100, 'all', 1, 'default', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        {
            let b = state.board.read();
            let owned: Vec<_> = b.cells.iter().filter(|c| c.faction_id == 1).collect();
            assert_eq!(owned.len(), 11, "target_layers=1では10APすべてが拡張に使われるべき");
            assert!(owned.iter().all(|c| c.layers == 1), "重ね塗りは行われないべき");
        }
    }
}

#[tokio::test]
async fn encirclement_state_is_pruned_when_auto_paint_captures_encircled_cell_in_same_tick() {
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

    // 勢力2 の孤立非中核マス (20,20) を勢力1 の通常領土で8近傍包囲
    // ただし自動塗りで奪取できるよう (19,20) に隣接して (18,20) ではなく (19,20) 自体を勢力1 の通常領土にしておく
    // （自動塗りは勢力1 のどの領土の隣接からでも侵略できる）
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
    board.cells[isolated].layers = 1;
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
    state.game_rules.write().encirclement_capture_ticks = 5;
    state.game_rules.write().supply_cut_abandon_ticks = 0;

    let now = Utc::now().to_rfc3339();
    for (fid, name, color, uid, uname, auto_en, targets) in [
        (
            1i64,
            "自動侵攻国",
            4i64,
            1i64,
            "u1",
            1i64,
            r#"{"rects":[],"cells":[{"x": 20, "y": 20}]}"#,
        ),
        (2i64, "被包囲国", 9i64, 2i64, "u2", 0i64, r#"{"rects":[],"cells":[]}"#),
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_targets, created_at) VALUES (?, ?, 'h', 50, ?, ?, 100, 'targeted', ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(auto_en)
        .bind(targets)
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

    let s = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(s.encircled_captures, 0);
    {
        let b = state.board.read();
        assert_eq!(b.cells[isolated].faction_id, 1, "自動塗りで勢力1が奪取するべき");
        assert!(
            !b.cell_encirclement.contains_key(&isolated),
            "同Tick内の自動塗りで所有変更したセルの包囲経過は即時除去されるべき"
        );
    }
    let db_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(isolated as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_cnt, 0);
}

#[tokio::test]
async fn encirclement_wipeout_of_zero_core_faction_cannot_warp_via_same_tick_auto_paint() {
    let pool = init_memory_db().await.unwrap();
    let sz = 50usize;
    let mut params = MapGenParams::default_with_seed(1);
    params.width = sz;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);
    // 勢力1が中核付きで (25,25) の勢力2（0中核）を8近傍包囲し、経過ティック=encirclement_capture_ticks-1 にしておく
    let f1_core = board.idx(20, 20);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((25isize + dx) as usize, (25isize + dy) as usize);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }
    let target = board.idx(25, 25);
    board.cells[target].faction_id = 2;
    board.cells[target].color_id = 2;
    board.cells[target].layers = 1;
    board.cell_encirclement.insert(
        target,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 4,
        },
    );

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.encirclement_capture_ticks = 5;
        rules.initial_core_quota = 5;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 1, 0, 5, 1, 1, ?), (2, 1, 'F2', 2, 2, 0, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, created_at) VALUES (1, 'u1', 'h', 10, 1, 0, 100, 'all', ?), (2, 'u2', 'h', 50, 2, 1, 100, 'all', ?)",
    )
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
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.encircled_captures, 1);
    assert!(
        summary.newly_extinct_factions.contains(&2),
        "包囲全滅した勢力2が同一Tick自動塗りでワープ復活せず滅亡するべきです"
    );
    let f2_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_count, 0);
    let f2_cells = {
        let b = state.board.read();
        b.cells.iter().filter(|c| c.faction_id == 2).count()
    };
    assert_eq!(f2_cells, 0, "盤面上に勢力2のワープ領土が残らないべきです");
}

#[tokio::test]
async fn auto_paint_cross_sea_via_ally_port_without_own_territory() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![0u8; 50 * 50];
    terrain[5 * 50 + 5] = 1; // 同盟港
    terrain[5 * 50 + 8] = 1; // 空き地（侵攻方針では塗らない）
    terrain[5 * 50 + 12] = 1; // 敵沿岸（通常）
    terrain[5 * 50 + 13] = 1; // 敵沿岸（中核）
    let mut board = Board::from_terrain(50, 50, &terrain);
    // 操作者勢力1は自国領・自国港を持たない
    let ally_port = board.idx(5, 5);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].color_id = 3;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].set_core(true);
    for (x, is_core) in [(12usize, false), (13usize, true)] {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 2.0;
        cc.core_distance_rate = 0.0;
    }
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'NoLandF1', 4, 1, 100, 0, 0, 1, 1, ?), (2, 1, 'SeaEnemyF2', 8, 2, 100, 2, 1, 0, 1, ?), (3, 1, 'AllyPortF3', 3, 3, 100, 1, 1, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 1), (21, 1, 10, 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, war_id, started_at) VALUES (1, 1, 2, 100, ?), (1, 2, 3, 100, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'NoLandF1', 20, 1, 1), (100, 3, 'AllyPortF3', 21, 1, 1)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at) VALUES (1, 'noland_u', 'h', 2, 1, 1, 100, 'all', 'invade', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 1);
    let operator_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(operator_ap, 0, "APは操作者本人が負担するべきです");
    let b = state.board.read();
    assert_eq!(b.cells[b.idx(8, 5)].faction_id, 0, "侵攻方針では空き地を塗らないべきです");
    let captured = b.cells[b.idx(12, 5)];
    assert_eq!(captured.faction_id, 3, "取得マスの帰属先は同盟国になるべきです");
    assert_eq!(captured.color_id, 3);
    assert_eq!(
        b.cells.iter().filter(|c| c.faction_id == 1).count(),
        0,
        "操作者勢力に領土が増えないべきです"
    );
}

#[tokio::test]
async fn auto_paint_zero_territory_active_faction_crosses_sea_via_allied_port_on_normal_tick() {
    // 領土を一度も持っていない現役勢力（ever_had_territory=0、所属メンバー行あり）が
    // 通常Tickの滅亡判定を通したうえで、自国領・自国港ゼロでも共同参戦中の同盟港だけで敵沿岸を取得できることを確認する。
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![0u8; 50 * 50];
    terrain[5 * 50 + 5] = 1; // 同盟国(3)の港
    terrain[5 * 50 + 12] = 1; // 敵(2)の沿岸
    terrain[5 * 50 + 13] = 1; // 敵(2)の中核
    let mut board = Board::from_terrain(50, 50, &terrain);

    // 勢力1（操作者の所属勢力）は自国領・自国港ゼロ
    let ally_port = board.idx(5, 5);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].color_id = 3;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].set_core(true);
    for (x, is_core) in [(12usize, false), (13usize, true)] {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 2.0;
        cc.core_distance_rate = 0.0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, is_extinct, created_at) VALUES (1, 1, 'ZeroTerrF1', 4, 1, 0, 0, 0, 1, 0, 0, ?), (2, 1, 'EnemyF2', 8, 2, 100, 2, 1, 0, 1, 0, ?), (3, 1, 'AllyF3', 3, 3, 100, 1, 1, 1, 1, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'zero_terr_actor', 'h', 2, 1, 1, 100, 'all', 'invade', 1, '{\"alliance_support\":true}', ?), (3, 'ally_owner', 'h', 10, 3, 0, 0, 'all', 'invade', 1, '{}', ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (3, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 1), (21, 1, 10, 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (war_id, season_id, faction_a, faction_b, started_at) VALUES (100, 1, 1, 2, ?), (100, 1, 2, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'ZeroTerrF1', 20, 1, 1), (100, 3, 'AllyF3', 21, 1, 1)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert!(
        !summary.newly_extinct_factions.contains(&1),
        "領土未保有の現役勢力1は通常Tickの滅亡判定で滅亡してはならない"
    );

    let f1_extinct: i64 = sqlx::query_scalar("SELECT is_extinct FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_extinct, 0, "勢力1は現役のまま維持されるべき");

    let ap: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id, ap FROM users WHERE id IN (1, 3) ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(ap, vec![(1, 0), (3, 10)], "AP負担は操作者(user 1)のみであるべき");

    let b = state.board.read();
    let captured = b.cells[b.idx(12, 5)];
    assert_eq!(captured.faction_id, 3, "取得先は共同参戦中の同盟国(3)であるべき");
    assert_eq!(captured.color_id, 3, "取得セルの色は同盟国(3)の色であるべき");
}

#[tokio::test]
async fn auto_paint_invade_and_targeted_modes_cross_sea_to_war_enemy_coast() {
    // 1. 通常モード（侵攻方針）: 陸続き敵国境がなくても同一海域の戦争相手沿岸へ海越え侵攻する（空き地は無視）
    for allied in [false, true] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut terrain = vec![0u8; 50 * 50];
        terrain[5 * 50 + 5] = 1;
        terrain[5 * 50 + 8] = 1;
        terrain[5 * 50 + 12] = 1;
        terrain[5 * 50 + 13] = 1;
        if allied {
            // 自国港は別海域。支援オフでも海域の探索まで進み、候補なしが記録される。
            for y in 0..50 { terrain[y * 50 + 3] = 1; }
            terrain[5 * 50 + 1] = 1;
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        if allied {
            let port = board.idx(1, 5);
            board.cells[port].faction_id = 1;
            board.cells[port].color_id = 4;
            board.cells[port].layers = 1;
            board.cells[port].set_core(true);
        }
        let a_idx = board.idx(5, 5);
        board.cells[a_idx].faction_id = if allied { 3 } else { 1 };
        board.cells[a_idx].color_id = if allied { 3 } else { 4 };
        board.cells[a_idx].layers = 1;
        board.cells[a_idx].set_core(true);
        for (x, is_core) in [(12usize, false), (13usize, true)] {
            let idx = board.idx(x, 5);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(is_core);
        }

        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 1;
            cc.enemy_normal_multiplier = 2.0;
            cc.core_distance_rate = 0.0;
        }
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'InvSeaF1', 4, 1, 100, 1, 1, 1, 1, ?), (2, 1, 'InvSeaF2', 8, 2, 100, 2, 1, 0, 1, ?)",
        )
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
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at) VALUES (1, 'inv_sea_u', 'h', 2, 1, 1, 100, 'all', 'invade', 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        if allied {
            sqlx::query(r#"INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at)
                VALUES (4, 'off_first', 'h', 2, 1, 1, 100, 'all', 'invade', 1, '{"alliance_support":false}', ?)"#)
                .bind(&now).execute(&state.pool).await.unwrap();
            state.auto_paint_deferred_user_ids.lock().push(4);
            sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (3, 1, 'Ally', 3, 3, 1, 1, ?)")
                .bind(&now).execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 2)")
                .execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 1), (21, 1, 10, 3)")
                .execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 2, 3, ?)")
                .bind(&now).execute(&state.pool).await.unwrap();
            sqlx::query("UPDATE diplomacy_wars SET war_id=100")
                .execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'F1', 20, 1, 1), (100, 3, 'F3', 21, 1, 1)")
                .execute(&state.pool).await.unwrap();
        }
        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 1);
        if allied {
            let ap: Vec<(i64,i64)> = sqlx::query_as("SELECT id,ap FROM users WHERE id IN (1,4) ORDER BY id")
                .fetch_all(&state.pool).await.unwrap();
            assert_eq!(ap, vec![(1,0), (4,2)]);
        }
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(8, 5)].faction_id, 0, "侵攻方針では空き地を塗らないべきです");
        let captured = b.cells[b.idx(12, 5)];
        assert_eq!(captured.faction_id, if allied { 3 } else { 1 });
        assert_eq!(captured.color_id, if allied { 3 } else { 4 });
    }

    // 2. 範囲モード: 指定範囲内の非隣接な戦争中敵沿岸マスを海越え奪取し、続けて隣接敵マスへ連鎖する
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut terrain = vec![0u8; 50 * 50];
        terrain[5 * 50 + 5] = 1;
        terrain[5 * 50 + 12] = 1;
        terrain[5 * 50 + 13] = 1;
        terrain[5 * 50 + 14] = 1;
        let mut board = Board::from_terrain(50, 50, &terrain);
        let a_idx = board.idx(5, 5);
        board.cells[a_idx].faction_id = 1;
        board.cells[a_idx].color_id = 4;
        board.cells[a_idx].layers = 1;
        board.cells[a_idx].set_core(true);
        for (x, is_core) in [(12usize, false), (13usize, false), (14usize, true)] {
            let idx = board.idx(x, 5);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(is_core);
        }

        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 1;
            cc.enemy_normal_multiplier = 2.0;
            cc.core_distance_rate = 0.0;
        }
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'TgtSeaF1', 4, 1, 100, 1, 1, 1, 1, ?), (2, 1, 'TgtSeaF2', 8, 2, 100, 3, 1, 0, 1, ?)",
        )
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
        let targets = serde_json::json!({
            "rects": [],
            "cells": [{"x": 12, "y": 5}, {"x": 13, "y": 5}]
        })
        .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_sea_u', 'h', 4, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 2, "海越え敵沿岸奪取と続く隣接敵マス奪取で2マス塗られるべきです");
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(12, 5)].faction_id, 1);
        assert_eq!(b.cells[b.idx(13, 5)].faction_id, 1);
    }
}

async fn overseas_paint_state(mode: &str, board: Board) -> AppState {
    let pool = init_memory_db().await.unwrap();
    let targets = serde_json::json!({
        "rects": [{"x1": 0, "y1": 0, "x2": board.width - 1, "y2": board.height - 1}]
    });
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at)
                 VALUES (1, 1, 'A', 1, 1, 1, '2026'), (2, 1, 'B', 2, 2, 0, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at)
                 VALUES (1, 1, 2, 2, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                 auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at)
                 VALUES (1, 'sailor', 'h', 1, 1, 1, 100, ?, 'invade', 1, ?, '2026')")
        .bind(mode).bind(targets.to_string()).execute(&state.pool).await.unwrap();
    state
}

async fn setup_joint_defense(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) {
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                 VALUES (3, 1, 'Ally', 3, 3, '2026')")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '連合', 2)")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 1, 1), (1, 1, 3)")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2")
        .execute(&mut **tx).await.unwrap();
    crate::db::wars::declare(tx, 1, 2, 1, "2026").await.unwrap();
}

#[tokio::test]
async fn auto_paint_logs_split_own_and_allied_captures_against_one_enemy() {
    for include_own in [false, true] {
        let mut board = Board::from_terrain(50, 50, &vec![1; 50 * 50]);
        for (x, fid) in [(5, 1), (6, 2), (15, 3), (16, 2), (30, 2)] {
            if !include_own && x == 6 { continue; }
            let i = board.idx(x, 5);
            board.cells[i].faction_id = fid;
            board.cells[i].layers = 1;
            board.cells[i].set_core(true);
        }
        let state = overseas_paint_state("all", board).await;
        {
            let mut cost = state.cost_config.write();
            cost.claim_cost = 1;
            cost.enemy_core_multiplier = 1.0;
            cost.core_distance_rate = 0.0;
        }
        let mut tx = state.pool.begin().await.unwrap();
        setup_joint_defense(&mut tx).await;
        sqlx::query("UPDATE users SET ap=2 WHERE id=1").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        let count = if include_own { 2 } else { 1 };
        assert_eq!(changed.len(), count);
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT faction_id, target_faction_id, highlight_cells FROM player_logs
             WHERE user_id=1 AND category='war' ORDER BY faction_id"
        ).fetch_all(&state.pool).await.unwrap();
        assert_eq!(rows.len(), count);
        assert_eq!(rows.last().unwrap(), &(3, 2, "[[16,5]]".into()));
        if include_own {
            assert_eq!(rows[0], (1, 2, "[[6,5]]".into()));
        }
        // 取得先別の戦争ログに分けても、操作したユーザーの消費 AP は二重計上しない。
        let costs: Vec<(i64, String)> = sqlx::query_as(
            "SELECT faction_id, summary FROM player_logs WHERE user_id=1 AND summary LIKE '% AP%'"
        ).fetch_all(&state.pool).await.unwrap();
        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0].0, 1);
        assert!(costs[0].1.contains(&format!("-{count} AP")));
    }
}

#[tokio::test]
async fn auto_paint_support_off_reaches_own_sea_route_past_many_ally_only_candidates() {
    // 同盟国(3)経由でのみ隣接する敵地を通常の試行上限(2000)より多く用意する。
    // 内陸の敵地は海に接さず、自国(1)の港から狙える敵地は対岸の1マスだけ。
    let mut terrain = vec![0; 100 * 100];
    terrain[..6000].fill(1);
    terrain[7001] = 1;
    terrain[7004] = 1;
    let mut board = Board::from_terrain(100, 100, &terrain);
    for (i, cell) in board.cells[..6000].iter_mut().enumerate() {
        cell.faction_id = if (i / 100) % 2 == 0 { 2 } else { 3 };
        cell.layers = 1;
        cell.set_core(true);
    }
    for (idx, fid) in [(7001, 1), (7004, 2)] {
        board.cells[idx].faction_id = fid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(fid == 1);
    }
    let state = overseas_paint_state("all", board).await;
    {
        let mut cost = state.cost_config.write();
        cost.claim_cost = 1;
        cost.enemy_normal_multiplier = 1.0;
        cost.enemy_core_multiplier = 1.0;
        cost.core_distance_rate = 0.0;
    }
    let mut tx = state.pool.begin().await.unwrap();
    setup_joint_defense(&mut tx).await;
    sqlx::query(r#"UPDATE users SET auto_paint_targets='{"alliance_support":false}' WHERE id=1"#)
        .execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                 auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at)
                 VALUES (4, 'supporter', 'h', 1, 1, 1, 100, 'all', 'invade', 1, '2026')")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    state.auto_paint_deferred_user_ids.lock().extend([1, 4]);

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    assert_eq!(b.cells[7004].faction_id, 1, "支援オフの先行メンバーは自国港から攻撃する");
    assert_eq!(b.cells[..6000].iter().filter(|c| c.faction_id == 3).count(), 3001,
        "支援オンの後続メンバーには同盟経由の候補が残る");
}

#[tokio::test]
async fn auto_paint_overseas_stops_at_zero_ap_without_encirclement() {
    for mode in ["all", "targeted"] {
        let mut terrain = vec![0u8; 50 * 50];
        for x in [5, 8, 11, 14] {
            terrain[5 * 50 + x] = 1;
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        for (x, fid, layers) in [(5, 1, 1), (8, 2, 1), (11, 2, 10), (14, 2, 10)] {
            let idx = board.idx(x, 5);
            board.cells[idx].faction_id = fid;
            board.cells[idx].layers = layers;
            board.cells[idx].set_core(fid == 1);
        }
        let state = overseas_paint_state(mode, board).await;

        // 非包囲の海越え攻撃は最初の1マスで予算を使い切る。
        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 1, "{mode}");
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 0);
    }
}

#[tokio::test]
async fn auto_paint_overseas_continues_only_for_zero_ap_steps() {
    for mode in ["all", "targeted"] {
        // 各島に勢力2とのみ交戦する勢力3を隣接させ、海越えの攻撃対象を包囲する。
        let mut terrain = vec![0u8; 50 * 50];
        terrain[5 * 50 + 5] = 1;
        for x in [8, 11, 14] {
            terrain[5 * 50 + x] = 1;
            terrain[6 * 50 + x] = 1;
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        let port = board.idx(5, 5);
        board.cells[port].faction_id = 1;
        board.cells[port].layers = 1;
        board.cells[port].set_core(true);
        for x in [8, 11, 14] {
            let target = board.idx(x, 5);
            board.cells[target].faction_id = 2;
            board.cells[target].layers = 6;
            let neighbor = board.idx(x, 6);
            board.cells[neighbor].faction_id = 3;
            board.cells[neighbor].layers = 1;
        }
        let state = overseas_paint_state(mode, board).await;
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at)
                     VALUES (3, 1, 'C', 3, 3, 0, '2026')")
            .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at)
                     VALUES (1, 2, 3, 3, '2026')")
            .execute(&state.pool).await.unwrap();
        state.game_rules.write().encirclement_capture_ticks = 0;
        state.cost_config.write().encirclement_attack_discount_pct = 90;

        // 選択順によらず、包囲割引後の累積消費は 0.6 → 1.2 → 1.8 を丸めて 1 → 1 → 2 AP。
        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 2, "{mode}");
        assert_ne!(changed[0].0, changed[1].0, "{mode}");
        for &(x, y, ..) in &changed {
            assert!(matches!((x, y), (8 | 11 | 14, 5)), "{mode}");
        }
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 0, "{mode}");
    }
}

#[tokio::test]
async fn auto_paint_overseas_rotates_past_unaffordable_coasts() {
    for mode in ["all", "targeted"] {
        // 同じ海域の先頭に遠方の敵沿岸2058マス、末尾に1 APで届く島を配置。
        let mut terrain = vec![0u8; 100 * 100];
        for y in (1..=41).step_by(2) {
            terrain[y * 100 + 1..y * 100 + 99].fill(1);
        }
        terrain[87 * 100 + 50] = 1;
        let port = 90 * 100 + 50;
        terrain[port] = 1;
        let mut board = Board::from_terrain(100, 100, &terrain);
        for cell in board.cells.iter_mut().filter(|c| c.is_land()) {
            cell.faction_id = 2;
            cell.layers = 1;
        }
        board.cells[port].faction_id = 1;
        board.cells[port].set_core(true);
        let state = overseas_paint_state(mode, board).await;
        assert!(state.run_auto_paint_tick(1).await.unwrap().is_empty(), "{mode}");
        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 1, "{mode}");
        assert_eq!((changed[0].0, changed[0].1), (50, 87));
    }
}

#[tokio::test]
async fn invade_switches_for_both_the_last_attacker_and_next_member_only_after_last_war() {
    for (target, distant_enemy) in [(0, false), (2, false), (0, true)] {
        let mut board = Board::from_terrain(50, 50, &[1; 2500]);
        for (fid, x) in [(1, 5), (2, 6), (3, 40)] {
            let i = board.idx(x, 5);
            board.cells[i].faction_id = fid;
            board.cells[i].layers = 1;
            board.cells[i].set_core(true);
        }
        let state = AppState::new(test_config(), init_memory_db().await.unwrap(), board,
            MapGenParams::default_with_seed(1), 1);
        {
            let mut costs = state.cost_config.write();
            costs.claim_cost = 1;
            costs.enemy_core_multiplier = 2.0;
            costs.encirclement_attack_discount_pct = 0;
        }
        let now = Utc::now().to_rfc3339();
        for fid in 1..=3 {
            sqlx::query("INSERT INTO factions (id,season_id,name,color_id,leader_user_id,initial_core_used,territory_count,core_count,allow_auto_paint,ever_had_territory,created_at)
                         VALUES (?,1,?,?,?,100,1,1,1,1,?)")
                .bind(fid).bind(format!("F{fid}")).bind(fid).bind(fid).bind(&now)
                .execute(&state.pool).await.unwrap();
            if fid == 2 || (fid == 3 && distant_enemy) {
                sqlx::query("INSERT INTO diplomacy_wars (season_id,faction_a,faction_b,started_at) VALUES (1,1,?,?)")
                    .bind(fid).bind(&now).execute(&state.pool).await.unwrap();
            }
        }
        for uid in [1, 4] {
            sqlx::query("INSERT INTO users (id,username,password_hash,ap,faction_id,auto_paint_enabled,auto_paint_pct,auto_paint_mode,auto_paint_strategy,auto_paint_strategy_faction_id,auto_paint_target_layers,created_at)
                         VALUES (?,?,'h',6,1,1,100,'all','invade',?,1,?)")
                .bind(uid).bind(format!("U{uid}")).bind(target).bind(&now)
                .execute(&state.pool).await.unwrap();
        }
        // 繰越順を利用して、1 が最後の中核を奪い、直後に 4 が行動するよう固定する。
        *state.auto_paint_deferred_user_ids.lock() = vec![1, 4];
        state.run_auto_paint_tick(1).await.unwrap();
        let aps: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        let board = state.board.read();
        assert_eq!(board.cell_painters[board.idx(6, 5)], 1);
        if distant_enemy {
            assert_eq!(aps, [4, 6]);
        } else {
            assert_eq!(aps, [0, 0]);
            for uid in [1, 4] {
                assert!(board.cell_painters.iter().enumerate()
                    .any(|(i, &p)| p == uid && i != board.idx(6, 5)));
            }
        }
    }
}

#[tokio::test]
async fn auto_paint_invade_continues_to_other_war_opponent_after_target_extinction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1 (自勢力) の中核: (5,5)
    // 勢力2 (標的) の最後の中核: (6,5)
    // 勢力3 (別の交戦相手) の中核: (5,6) と (5,7)
    {
        let i1 = board.idx(5, 5);
        board.cells[i1].faction_id = 1;
        board.cells[i1].layers = 1;
        board.cells[i1].set_core(true);

        let i2 = board.idx(6, 5);
        board.cells[i2].faction_id = 2;
        board.cells[i2].layers = 1;
        board.cells[i2].set_core(true);

        for &(x, y) in &[(5, 6), (5, 7)] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 3;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
        }
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    {
        let mut cost = state.cost_config.write();
        cost.claim_cost = 1;
        cost.enemy_core_multiplier = 2.0;
        cost.enemy_normal_multiplier = 1.0;
        cost.encirclement_attack_discount_pct = 0;
    }
    let now = Utc::now().to_rfc3339();
    for (fid, name, terr, core) in [(1i64, "A", 1i64, 1i64), (2, "B", 1, 1), (3, "C", 2, 2)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 100, ?, ?, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 勢力1は勢力2・勢力3の両方と交戦中
    for (a, b) in [(1i64, 2i64), (1, 3)] {
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
        )
        .bind(a)
        .bind(b)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 勢力2を標的に指定した Invade ユーザーに十分な AP (6) を持たせる
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_strategy_faction_id, auto_paint_target_layers, created_at) VALUES (1, 'invader', 'h', 6, 1, 1, 100, 'all', 'invade', 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let _ = state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    assert_eq!(b.cells[b.idx(6, 5)].faction_id, 1, "標的勢力2の最終セルを奪取して滅亡させること");
    assert_eq!(
        b.cells[b.idx(5, 6)].faction_id, 1,
        "標的滅亡後も残りAPで別の交戦相手(勢力3)への侵攻を継続すること"
    );
}

#[tokio::test]
async fn auto_paint_skips_pre_extinct_faction_ghost_cells_without_wasting_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // 勢力1は (5,5) に中核、勢力2は (6,5) に非中核のみ（prev_core > 0 だが現盤面で中核 0 ＝ 滅亡確定）
    let idx1 = board.idx(5, 5);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].set_core(true);
    board.cells[idx1].layers = 1;
    let idx2 = board.idx(6, 5);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].set_core(false);
    board.cells[idx2].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '勢力A', 1, 1, 1, 1, 1, 1, ?), (2, 1, '滅亡予定勢力B', 2, 2, 1, 1, 1, 1, ?)",
    )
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
    // 勢力1のユーザーは (6,5) を標的指定した自動塗り（AP=10）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_targets, auto_paint_target_layers, created_at) VALUES (1, 'attacker', 'h', 10, 1, 1, 100, 'targeted', '[[6,5]]', 1, ?), (2, 'doomed', 'h', 0, 2, 0, 100, 'all', '[]', 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let _ = state.execute_hourly_tick(false).await.unwrap();

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ap_after, 10,
        "Tick時点で滅亡確定した勢力の残留マスへ自動塗りが AP を消費してはいけない"
    );
    let b = state.board.read();
    assert_eq!(
        b.cells[b.idx(6, 5)].faction_id, 0,
        "滅亡確定勢力の残留マスは中立化されること"
    );
}

#[tokio::test]
async fn simulate_auto_paint_respects_allied_sea_supply_and_rechecks_after_leave_or_port_loss() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut terrain = vec![1u8; sz * sz];
    // y=2 のみ海(0)
    for x in 0..sz {
        terrain[2 * sz + x] = 0;
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    // 勢力1の中核 (10,10) と、勢力2の沿岸橋頭堡 (4,3) を陸側から包囲する勢力1マス群
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    for y in 3..=4 {
        for x in 3..=5 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
        }
    }
    let beach = board.idx(4, 3);
    board.cells[beach].faction_id = 2;
    board.cells[beach].layers = 1;
    board.cells[beach].color_id = 2;
    // 勢力2の内陸本拠 (40,40)
    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);
    // 対岸 (4,1) に参戦同盟・勢力3の発進港（中核）
    let ally_port = board.idx(4, 1);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].color_id = 3;
    board.cells[ally_port].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 10;
        cc.enemy_normal_multiplier = 1.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 6, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 2, 1, 1, ?), (3, 1, 'F3', 3, 3, 10, 0, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 残 AP 7（通常 10 AP 未満、包囲ボーナス -30% の 7 AP なら奪取可能）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'enc_att', 'h', 7, 1, 1, 100, 'all', 1, 'invade', 2, ?)",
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
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 2), (21, 1, 10, 3)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES (1, 1, 2, 1, ?, 100), (1, 1, 3, 1, ?, 100)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'F1', NULL, 1, 1), (100, 2, 'F2', 20, 0, 1), (100, 3, 'F3', 21, 0, 1)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 参戦同盟あり・発進港あり: 包囲割引なし (10 AP) のため AP 7 では奪取されない
    let (cells_a, painters_a) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let sim_a = state
        .simulate_auto_paint(1, sz, sz, cells_a, painters_a, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        sim_a.updated_cells[beach].faction_id, 2,
        "参戦同盟の発進港から海上補給がある間は自動塗りの包囲割引が効いてはいけない"
    );

    // 2. 発進港喪失後: 包囲割引 (-30% = 7 AP) が効いて奪取される
    let (mut cells_b, painters_b) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    cells_b[ally_port].faction_id = 0;
    cells_b[ally_port].set_core(false);
    let sim_b = state
        .simulate_auto_paint(1, sz, sz, cells_b, painters_b, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        sim_b.updated_cells[beach].faction_id, 1,
        "参戦同盟の発進港喪失後は自動塗りの包囲割引が効いて奪取できるべき"
    );

    // 3. 発進港ありのまま同盟離脱: 包囲割引が効いて奪取される
    sqlx::query("DELETE FROM alliance_members WHERE season_id = 1 AND faction_id = 3")
        .execute(&state.pool)
        .await
        .unwrap();
    let (cells_c, painters_c) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let sim_c = state
        .simulate_auto_paint(1, sz, sz, cells_c, painters_c, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        sim_c.updated_cells[beach].faction_id, 1,
        "同盟離脱後は自動塗りの包囲割引が効いて奪取できるべき"
    );
}

#[tokio::test]
async fn auto_paint_capture_and_recapture_in_same_tick_clears_encirclement_progress() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力1の中核 (5,5) と、勢力2の孤立非中核 (10,10) を周囲8マスで完全包囲する勢力1マス群
    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 4;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    for y in 9..=11 {
        for x in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }
    }
    let contested = board.idx(10, 10);
    board.cells[contested].faction_id = 2;
    board.cells[contested].color_id = 8;
    board.cells[contested].layers = 1;
    // 勢力2が (10,10) を奪還できるよう (11,10) は勢力2の隣接非中核にしつつ、勢力2の中核は離れた (25,25) に置く
    // 盤面Tickで (10,10) が陥落しないよう encirclement_capture_ticks=5 かつ初期 ticks=3 に設定
    let f2_adj = board.idx(11, 10);
    board.cells[f2_adj].faction_id = 2;
    board.cells[f2_adj].color_id = 8;
    board.cells[f2_adj].layers = 1;
    let f2_core = board.idx(25, 25);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 8;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);
    // (11,10) の周囲も勢力1で囲んでクラスタ全体 (10,10)-(11,10) が包囲状態になるようにする
    for y in 9..=11 {
        let idx = board.idx(12, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
    }
    board.cell_encirclement.insert(
        contested,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.core_distance_rate = 0.0;
    }
    {
        let mut rules = state.game_rules.write();
        rules.encirclement_capture_ticks = 5;
        rules.supply_cut_abandon_ticks = 0;
        rules.assimilation_required_ticks = 50;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 100, 11, 1, 1, 1, ?), (2, 1, 'F2', 8, 2, 100, 3, 1, 1, 1, ?)",
    )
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

    // 勢力1(u1)と勢力2(u2)の双方が (10,10) のみを target_layers=1 で指定し、u1 が先行するよう繰越優先を設定
    let target_json = serde_json::json!({
        "rects": [],
        "cells": [{"x": 10, "y": 10}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'u1', 'h', 10, 1, 1, 100, 'targeted', 1, ?, ?), (2, 'u2', 'h', 10, 2, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&target_json)
    .bind(&now)
    .bind(&target_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    state.auto_paint_deferred_user_ids.lock().push(1);

    state.execute_hourly_tick(true).await.unwrap();

    let b = state.board.read();
    assert_eq!(
        b.cells[contested].faction_id, 2,
        "同一Tick内で勢力1が奪取した直後に勢力2が奪還しているべき"
    );
    assert!(
        !b.cell_encirclement.contains_key(&contested),
        "同一Tick内で一度所有が失われたセルの包囲経過Tickはリセットされるべき"
    );
}

#[tokio::test]
async fn ally_advance_in_same_tick_opens_attack_candidate_for_joint_participant() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut terrain = vec![0u8; sz * sz];
    // 1本の陸地回廊: (10,10)=同盟B(F3中核) - (11,10)=空き地 - (12,10)=敵(F2中核)
    // 自国の港からも侵攻できるケースを除外するため、F1の中核は内陸に置く。
    for (x, y) in [(1, 2), (3, 2), (2, 1), (2, 3)] {
        terrain[y * sz + x] = 1;
    }
    for (x, y) in [(2, 2), (10, 10), (11, 10), (12, 10)] {
        terrain[y * sz + x] = 1;
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);
    for (x, y, fid, cid) in [(2, 2, 1u16, 1u8), (10, 10, 3u16, 3u8), (12, 10, 2u16, 2u8)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_core_multiplier = 2.0;
        cc.core_distance_rate = 0.0;
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, uid) in [(1i64, "AllyA", 1i64), (2, "Enemy", 2), (3, "AllyB", 3)] {
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, 1, ?, 1, 1, 1)")
            .bind(fid)
            .bind(name)
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    // 同盟A(F1)とF3は同盟で、共にF2と戦争（同一戦役に参加済み）
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'Coalition', 1)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (10, 1, 1, 1), (11, 1, 1, 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES (1, 1, 2, 1, ?, 50), (1, 2, 3, 3, ?, 50)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO campaigns (id, season_id, started_at) VALUES (50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (50, 1, 'AllyA', 10, 1, 1), (50, 3, 'AllyB', 11, 1, 1), (50, 2, 'Enemy', NULL, 0, 1)")
        .execute(&state.pool)
        .await
        .unwrap();

    // ユーザー3(AllyB): AP 1（(11,10) の空き地を1マス前進するだけ）
    // ユーザー1(AllyA): invade 方針・AP 10（同盟Bの前進で開いた (12,10) への攻撃経路を同Tick内で拾う）
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES \
         (3, 'ally_b_u', 'h', 1, 3, 1, 100, 'all', 1, 'default', 0, ?),\
         (1, 'ally_a_u', 'h', 10, 1, 1, 100, 'all', 1, 'invade', 2, ?),\
         (2, 'enemy_u', 'h', 0, 2, 0, 100, 'all', 1, 'default', 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // ユーザー3を先行実行させる
    state.auto_paint_deferred_user_ids.lock().push(3);

    let (cells, painters) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let sim = state
        .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();

    assert_eq!(sim.updated_cells[10 * sz + 11].faction_id, 3, "同盟Bが空き地(11,10)へ前進しているべき");
    assert_eq!(
        sim.updated_cells[10 * sz + 12].faction_id, 3,
        "F1が同盟B経由で奪取したマスは同盟Bの領土になる"
    );
    assert_eq!(sim.user_updates.iter().find(|u| u.uid == 1).unwrap().war_captures.get(&(3, 2)), Some(&1));
    sqlx::query(r#"UPDATE users SET auto_paint_targets='{"alliance_support":false}' WHERE id=1"#)
        .execute(&state.pool).await.unwrap();
    state.auto_paint_deferred_user_ids.lock().push(3);
    let (cells, painters) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let off = state.simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
        .await.unwrap();
    assert_eq!(off.updated_cells[10 * sz + 11].faction_id, 3);
    assert_eq!(off.updated_cells[10 * sz + 12].faction_id, 2);
}

#[tokio::test]
async fn extinct_enemy_cleared_cells_invalidate_deferred_in_all_and_targeted_modes() {
    for mode in ["all", "targeted"] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let sz = 50usize;
        let mut terrain = vec![0u8; sz * sz];
        // 3マスだけの陸地:
        // (10,10)=F1中核, (11,10)=F2高層通常マス(layers=5 -> 敵奪取コスト10 AP), (10,11)=F2唯一の中核(layers=1 -> 敵中核コスト3 AP)
        for (x, y) in [(10, 10), (11, 10), (10, 11)] {
            terrain[y * sz + x] = 1;
        }
        let mut board = Board::from_terrain(sz, sz, &terrain);
        let idx_own = board.idx(10, 10);
        board.cells[idx_own].faction_id = 1;
        board.cells[idx_own].color_id = 1;
        board.cells[idx_own].layers = 1;
        board.cells[idx_own].set_core(true);

        let idx_expensive = board.idx(11, 10);
        board.cells[idx_expensive].faction_id = 2;
        board.cells[idx_expensive].color_id = 2;
        board.cells[idx_expensive].layers = 5;
        board.cells[idx_expensive].set_core(false);

        let idx_last_core = board.idx(10, 11);
        board.cells[idx_last_core].faction_id = 2;
        board.cells[idx_last_core].color_id = 2;
        board.cells[idx_last_core].layers = 1;
        board.cells[idx_last_core].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 1;
            cc.enemy_normal_multiplier = 2.0;
            cc.enemy_core_multiplier = 3.0;
            cc.core_distance_rate = 0.0;
        }

        let now = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at, territory_count, core_count, ever_had_territory) VALUES (1, 1, 'F1', 1, 1, 1, ?, 1, 1, 1), (2, 1, 'F2', 2, 2, 1, ?, 2, 1, 1)")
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

        let targets_json = serde_json::json!({
            "rects": [],
            "cells": [{"x": 11, "y": 10}, {"x": 10, "y": 11}]
        })
        .to_string();
        // AP=4: (11,10)は敵10APで保留 -> (10,11)を3APで奪取しF2滅亡 -> (11,10)が空き地1APになり残り1APで確保できる
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'att', 'h', 4, 1, 1, 100, ?, 1, ?, 'default', ?), (2, 'def', 'h', 0, 2, 0, 100, 'all', 1, '{}', 'default', ?)",
        )
        .bind(mode)
        .bind(&targets_json)
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let (cells, painters) = {
            let b = state.board.read();
            (b.cells.clone(), b.cell_painters.clone())
        };
        let sim = state
            .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
            .await
            .unwrap();

        assert_eq!(
            sim.updated_cells[idx_last_core].faction_id, 1,
            "mode={mode}: 敵の最後の中核(10,11)を3APで奪取しているべき"
        );
        assert_eq!(
            sim.updated_cells[idx_expensive].faction_id, 1,
            "mode={mode}: 敵滅亡で10APから1AP(空き地)に下がった(11,10)が保留解除され残り1APで塗られるべき"
        );
    }
}

#[tokio::test]
async fn auto_paint_adjacent_attempt_limit_preserves_lower_tiers() {
    for mode in ["all", "targeted"] {
        let pool = init_memory_db().await.unwrap();
        // 交互に並ぶ中核の列で、Tier 0 の敵中核を 70 × 30 マス用意する。
        let mut terrain = vec![0; 100 * 100];
        for y in 0..60 {
            terrain[y * 100..y * 100 + 70].fill(1);
        }
        terrain[70..=71].fill(1);
        let mut board = Board::from_terrain(100, 100, &terrain);
        for y in 0..60 {
            for x in 0..70 {
                let c = &mut board.cells[y * 100 + x];
                c.faction_id = 1 + (y % 2) as u16;
                c.color_id = c.faction_id as u8;
                c.layers = 1;
                c.set_core(true);
            }
        }
        // (71,0) は非中核の (70,0) だけに隣接する Tier 1 の空き地。
        board.cells[70].faction_id = 1;
        board.cells[70].color_id = 1;
        board.cells[70].layers = 1;
        let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut cost = state.cost_config.write();
            cost.claim_cost = 1;
            cost.enemy_core_multiplier = 2.0;
            cost.core_distance_rate = 0.0;
        }
        let now = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at, territory_count, core_count, ever_had_territory) VALUES (1, 1, 'F1', 1, 1, 1, ?, 2101, 2100, 1), (2, 1, 'F2', 2, 2, 1, ?, 2100, 2100, 1)")
            .bind(&now).bind(&now).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
            .bind(&now).execute(&state.pool).await.unwrap();
        let targets = serde_json::json!({
            "rects": [{"x1": 0, "y1": 0, "x2": 71, "y2": 59}], "cells": []
        });
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'att', 'h', 2, 1, 1, 100, ?, 1, ?, ?)")
            .bind(mode).bind(targets.to_string()).bind(&now).execute(&state.pool).await.unwrap();

        for ap in [2, 1] {
            sqlx::query("UPDATE users SET ap = ? WHERE id = 1")
                .bind(ap).execute(&state.pool).await.unwrap();
            let (cells, painters) = {
                let b = state.board.read();
                (b.cells.clone(), b.cell_painters.clone())
            };
            let sim = state
                .simulate_auto_paint(1, 100, 100, cells, painters, &HashMap::new(), None, &HashSet::new())
                .await
                .unwrap();
            let enemies = sim.updated_cells.iter().filter(|c| c.faction_id == 2).count();
            assert_eq!(enemies, if ap == 2 { 2099 } else { 2100 }, "{mode} AP={ap}");
            assert_eq!(sim.updated_cells[71].faction_id, u16::from(ap == 1), "{mode} AP={ap}");
        }
    }
}

#[tokio::test]
async fn auto_paint_refreshes_dirty_ally_connectivity_before_supporter_turn() {
    for mode in ["all", "targeted"] {
        for bridge_cut in [false, true] {
            let pool = init_memory_db().await.unwrap();
            let sz = 50usize;
            let mut terrain = vec![0u8; sz * sz];
            let idx = |x: usize, y: usize| y * sz + x;
            // 同盟B(fid=2): 中核(2,2) - 陸橋(3,2) - 前線(4,2)
            // 敵C(fid=3): 中核(3,1)（(3,2)の唯一の陸橋に隣接）
            // 敵D(fid=4): B前線隣(5,2)（B中核から距離3<=閾値3）、A前線隣(7,10)（A中核から距離5>閾値3）、別中核(18,18)
            // 支援A(fid=1): 中核(2,10) - 非中核(3,10)..(6,10)
            for &(x, y) in &[
                (2, 2), (3, 2), (4, 2), (5, 2),
                (3, 1),
                (2, 10), (3, 10), (4, 10), (5, 10), (6, 10), (7, 10),
                (18, 18),
            ] {
                terrain[idx(x, y)] = 1;
            }
            let mut board = Board::from_terrain(sz, sz, &terrain);
            let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, core: bool| {
                let c = &mut b.cells[y * sz + x];
                c.faction_id = fid;
                c.color_id = fid as u8;
                c.layers = 1;
                c.set_core(core);
            };
            // F1: Supporter A
            set_cell(&mut board, 2, 10, 1, true);
            for x in 3..=6 {
                set_cell(&mut board, x, 10, 1, false);
            }
            // F2: Ally B
            set_cell(&mut board, 2, 2, 2, true);
            set_cell(&mut board, 3, 2, 2, false);
            set_cell(&mut board, 4, 2, 2, false);
            // F3: Enemy C
            set_cell(&mut board, 3, 1, 3, true);
            // F4: Enemy D
            set_cell(&mut board, 5, 2, 4, false);
            set_cell(&mut board, 7, 10, 4, false);
            set_cell(&mut board, 18, 18, 4, true);

            let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
            *state.phase_override.write() = Some(SeasonPhase::Active);
            {
                let mut cost = state.cost_config.write();
                cost.claim_cost = 10;
                cost.enemy_normal_multiplier = 1.0;
                cost.enemy_core_multiplier = 2.0;
                cost.core_distance_rate = 0.01;
                cost.core_distance_threshold = 3;
                cost.encirclement_attack_discount_pct = 0;
            }
            {
                let mut rules = state.game_rules.write();
                rules.initial_core_quota = 0;
                rules.max_layers = 1;
            }
            let now = Utc::now().to_rfc3339();
            for (fid, name, leader, tc, cc) in [
                (1i64, "A", 1i64, 5i64, 1i64),
                (2, "B", 2, 3, 1),
                (3, "C", 3, 1, 1),
                (4, "D", 4, 3, 1),
            ] {
                sqlx::query(
                    "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, 1, ?, ?, ?, 1)",
                )
                .bind(fid).bind(name).bind(fid).bind(leader).bind(&now).bind(tc).bind(cc)
                .execute(&state.pool).await.unwrap();
            }
            // A(1) と B(2) は同盟で、共に D(4) と同一戦役(50)で交戦中
            sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'Coalition', 1)")
                .execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (10, 1, 1, 1), (11, 1, 1, 2)")
                .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES \
                 (1, 1, 4, 1, ?, 50), (1, 2, 4, 2, ?, 50), (1, 2, 3, 3, ?, 60)",
            )
            .bind(&now).bind(&now).bind(&now).execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO campaigns (id, season_id, started_at) VALUES (50, 1, ?), (60, 1, ?)")
                .bind(&now).bind(&now).execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES \
                 (50, 1, 'A', 10, 1, 1), (50, 2, 'B', 11, 1, 1), (50, 4, 'D', NULL, 0, 1),\
                 (60, 3, 'C', NULL, 1, 1), (60, 2, 'B', NULL, 0, 1)",
            )
            .execute(&state.pool).await.unwrap();

            let c_targets = serde_json::json!({
                "rects": [],
                "cells": [{"x": 3, "y": 2}]
            }).to_string();
            let a_targets = if mode == "targeted" {
                serde_json::json!({
                    "rects": [],
                    "cells": [{"x": 5, "y": 2}, {"x": 7, "y": 10}]
                }).to_string()
            } else {
                "{}".to_string()
            };
            let c_ap = if bridge_cut { 10 } else { 0 };
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES \
                 (3, 'enemy_c', 'h', ?, 3, 1, 100, 'targeted', 1, ?, 'default', ?),\
                 (1, 'ally_a', 'h', 11, 1, 1, 100, ?, 1, ?, 'default', ?),\
                 (2, 'ally_b', 'h', 0, 2, 1, 100, 'all', 1, '{}', 'default', ?),\
                 (4, 'enemy_d', 'h', 0, 4, 0, 100, 'all', 1, '{}', 'default', ?)",
            )
            .bind(c_ap).bind(&c_targets).bind(&now)
            .bind(mode).bind(&a_targets).bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&state.pool).await.unwrap();

            // 手番順を 敵C(3) -> 支援A(1) -> 同盟B(2) に固定する
            *state.auto_paint_deferred_user_ids.lock() = vec![3, 1, 2];

            let (cells, painters) = {
                let b = state.board.read();
                (b.cells.clone(), b.cell_painters.clone())
            };
            let sim = state
                .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
                .await
                .unwrap();

            if bridge_cut {
                assert_eq!(sim.updated_cells[idx(3, 2)].faction_id, 3, "mode={mode}: 敵Cが陸橋を奪うこと");
                assert_eq!(sim.updated_cells[idx(7, 10)].faction_id, 1, "mode={mode}: 陸橋喪失後は中核連結の自前線側(7,10)を優先すべき");
                assert_eq!(sim.updated_cells[idx(5, 2)].faction_id, 4, "mode={mode}: 切断された同盟前線側(5,2)は後回しにされるべき");
            } else {
                assert_eq!(sim.updated_cells[idx(3, 2)].faction_id, 2, "mode={mode}: 対照では陸橋が残ること");
                assert_eq!(sim.updated_cells[idx(5, 2)].faction_id, 2, "mode={mode}: 陸橋残存時はTier1の同盟前線側(5,2)を優先すべき");
                assert_eq!(sim.updated_cells[idx(7, 10)].faction_id, 4, "mode={mode}: AP1操作分のため(7,10)は未取得であるべき");
            }
        }
    }
}

#[tokio::test]
async fn support_off_member_reclassifies_lost_enclave_enemy_candidate_for_support_on_member() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);

    // 自国(1)の本拠地は離れた位置 (1,1) に置き、飛び地 (4,5) が敵(2)の (5,5) に隣接している
    let home_idx = board.idx(1, 1);
    board.cells[home_idx].faction_id = 1;
    board.cells[home_idx].color_id = 1;
    board.cells[home_idx].layers = 1;
    board.cells[home_idx].set_core(true);

    let enclave_idx = board.idx(4, 5);
    board.cells[enclave_idx].faction_id = 1;
    board.cells[enclave_idx].color_id = 1;
    board.cells[enclave_idx].layers = 1;

    // 敵(2)の領地 (5,5) は飛び地 (4,5) と同盟国(3)の (6,5) の両方に隣接している
    let enemy_idx = board.idx(5, 5);
    board.cells[enemy_idx].faction_id = 2;
    board.cells[enemy_idx].color_id = 2;
    board.cells[enemy_idx].layers = 1;
    board.cells[enemy_idx].set_core(true);

    // 敵(2)が滅亡して (4,5) が空き地化しないよう、離れた位置に別の中核を持たせる
    let enemy_home_idx = board.idx(20, 20);
    board.cells[enemy_home_idx].faction_id = 2;
    board.cells[enemy_home_idx].color_id = 2;
    board.cells[enemy_home_idx].layers = 1;
    board.cells[enemy_home_idx].set_core(true);

    // 同盟国(3)の領地 (6,5) は (5,5) にのみ隣接し、奪われる (4,5) には隣接しない
    let ally_idx = board.idx(6, 5);
    board.cells[ally_idx].faction_id = 3;
    board.cells[ally_idx].color_id = 3;
    board.cells[ally_idx].layers = 1;
    board.cells[ally_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 2.0;
        cc.enemy_core_multiplier = 2.0;
        cc.core_distance_rate = 0.0;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES
         (1, 1, 'F1', 1, 10, 1, 2, 1, 1, ?),
         (2, 1, 'F2', 2, 2, 1, 2, 2, 1, ?),
         (3, 1, 'Ally', 3, 3, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 同盟 (1, 3) と共同戦争 (1, 3) vs (2)
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 1), (21, 1, 10, 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, war_id, faction_a, faction_b, started_at) VALUES (1, 100, 1, 2, ?), (1, 100, 2, 3, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'F1', 20, 1, 1), (100, 3, 'Ally', 21, 1, 1)")
        .execute(&state.pool)
        .await
        .unwrap();

    // 敵(2)は飛び地 (4,5) だけを奪う。自国(1)は支援OFF(10)→支援ON(11)の順で実行を固定する。
    let enemy_targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 4, "y": 5}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at) VALUES
         (2, 'enemy_u', 'h', 2, 2, 1, 100, 'targeted', 'invade', 1, ?, ?),
         (10, 'off_u', 'h', 2, 1, 1, 100, 'all', 'invade', 1, '{\"alliance_support\":false}', ?),
         (11, 'on_u', 'h', 2, 1, 1, 100, 'all', 'invade', 1, '{\"alliance_support\":true}', ?)",
    )
    .bind(&enemy_targets)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // Tick内順序を 敵(2) → 支援OFF(10) → 支援ON(11) に固定
    *state.auto_paint_deferred_user_ids.lock() = vec![2, 10, 11];

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(!changed.is_empty());

    let ap_rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id, ap FROM users WHERE id IN (2, 10, 11) ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(ap_rows, vec![(2, 0), (10, 2), (11, 0)], "支援OFF側は消費せず、支援ON側のみ消費すること");

    let b = state.board.read();
    // 奪われた飛び地 (4,5) は敵(2)のもの
    assert_eq!(b.cells[b.idx(4, 5)].faction_id, 2);
    // 敵(2)の (5,5) は支援ONメンバーが味方(3)経由で奪取し、経由した同盟国(3)に帰属する
    assert_eq!(b.cells[b.idx(5, 5)].faction_id, 3);
    assert_eq!(b.cells[b.idx(5, 5)].color_id, 3);
}

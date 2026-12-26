use super::*;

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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'att_auto', 'h', 100, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (2, 'def_auto', 'h', 100, 2, 0, 10, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'att_off', 'h', 100, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (2, 'def_off', 'h', 100, 2, 0, 10, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'att_log', 'h', 50, 1, 1, 0, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'zero_u1', 'h', 10, 1, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at) VALUES (1, 'att_u', 'h', 50, 1, 1, 0, 'all', ?), (2, 'def_u', 'h', 1, 2, 1, 0, 'all', ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at) VALUES (1, 'att_u', 'h', 50, 1, 1, 0, 'all', ?)",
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

    use std::sync::Arc;
    use tokio::sync::Notify;
    state.board.write().set_painter_in_place(20, 20, 1);
    let state = Arc::new(state);
    let counted = Arc::new(Notify::new());
    let query = Arc::new(Notify::new());
    let committed = Arc::new(Notify::new());
    let publish = Arc::new(Notify::new());
    *state.rankings_counted_hook.lock() = Some((counted.clone(), query.clone()));
    *state.tick_extinction_committed_hook.lock() = Some((committed.clone(), publish.clone()));
    let rankings = || crate::api::get_player_rankings(
        axum::extract::ConnectInfo("127.0.0.1:10001".parse().unwrap()),
        axum::extract::State(state.clone()), axum::http::HeaderMap::new(),
    );
    let summary = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let read = tokio::spawn(rankings());
        counted.notified().await;
        let st = state.clone();
        let tick = tokio::spawn(async move { st.execute_hourly_tick(true).await.unwrap() });
        committed.notified().await;
        query.notify_one();
        assert_eq!(read.await.unwrap().status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert!(state.read_player_rankings_cache(1, std::time::Duration::from_secs(60)).is_err());
        publish.notify_one();
        tick.await.unwrap()
    }).await.unwrap();
    assert_eq!(rankings().await.status(), axum::http::StatusCode::OK);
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_u', 'h', 20, 1, 1, 0, 'targeted', 1, ?, ?)",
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
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'inv_u', 'h', 20, 1, 1, 0, 'all', 5, '{}', 'invade', 2, ?)")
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
            if fid == 1 {
                b.cells[idx].set_core(true);
            }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_ap_mode, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'ap_u1', 'h', 20, 1, 1, 0, 'reserve', 'targeted', 1, ?, 'invade', ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'ext_u1', 'h', 50, 1, 1, 0, 'targeted', 1, ?, 'default', ?), (2, 'ext_u2', 'h', 50, 1, 1, 0, 'all', 2, '{}', 'default', ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, created_at) VALUES (1, 'u1_ext', 'h', 50, 1, 1, 0, 'all', 'invade', ?), (2, 'u2_ext', 'h', 0, 2, 0, 10, 'all', 'default', ?), (3, 'u3_surv', 'h', 1, 3, 1, 0, 'all', 'default', ?)",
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

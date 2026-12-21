use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[tokio::test]
async fn auto_paint_capture_normal_and_core_highlights_all_captured_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);

    // (21,20) は通常領土、(22,20) は中核マス
    let idx_norm = board.idx(21, 20);
    board.cells[idx_norm].terrain = 1;
    board.cells[idx_norm].faction_id = 2;
    board.cells[idx_norm].color_id = 10;
    board.cells[idx_norm].layers = 1;
    board.cells[idx_norm].set_core(false);

    let idx_core = board.idx(22, 20);
    board.cells[idx_core].terrain = 1;
    board.cells[idx_core].faction_id = 2;
    board.cells[idx_core].color_id = 10;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);

    // 滅亡回避用の残存中核（海越え奪取されない高層）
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'att_mix', 'h', 100, 1, 1, 100, ?), (2, 'def_mix', 'h', 100, 2, 0, 50, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, ?), (2, 1, '自動防衛国', 10, 2, ?)")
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

    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_mix_auto".to_string(), tx_def);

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
    assert_eq!(core_alerts.len(), 1);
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
async fn auto_paint_reinforces_own_cells_up_to_max_layers_when_no_expansion() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 周囲を海(0)にし、(20, 20) のみ陸地(1)にして拡大先が存在しない盤面を作る
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx = board.idx(20, 20);
    board.cells[idx].terrain = 1;
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 15; // 勢力色(2)とは異なるカスタム色
    board.cells[idx].layers = 8;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, ever_had_territory, created_at) VALUES (1, 1, '重ね塗り国', 2, 1, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'reinf_u1', 'h', 5, 1, 1, 100, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx, mut rx) = mpsc::channel(16);
    state.register_ws_user_sender(1, "tok_reinf_u1".to_string(), tx);

    // 1回目: layers 8 -> 10 まで 2 回重ね塗りされ、2 AP 消費・カスタム色 15 が維持される
    state.execute_hourly_tick(true).await.unwrap();
    {
        let b = state.board.read();
        let c = b.cells[b.idx(20, 20)];
        assert_eq!(c.faction_id, 1);
        assert_eq!(c.layers, 10);
        assert_eq!(c.color_id, 15, "重ね塗りで既存マスの色が上書きされてはいけません");
    }
    let ap_after_first: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_first, 3);

    let mut auto_ev: Option<serde_json::Value> = None;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "auto_paint_executed" {
                    auto_ev = Some(ev);
                }
            }
        }
    }
    let auto_ev = auto_ev.expect("重ね塗り実行後に auto_paint_executed が届くべきです");
    assert_eq!(auto_ev["spent_ap"], 2);
    assert_eq!(auto_ev["painted_cells"], 2);
    assert_eq!(auto_ev["reinforced_cells"], 2);

    let log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category = 'territory' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(
        log_summary.contains("重ね塗り"),
        "行動ログに重ね塗り記録が残るべきです: {}",
        log_summary
    );

    // 2回目: 既に上限(10)に達しているため重ね塗りせず、APも消費されない
    let summary2 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary2.changed_cell_count, 0);
    let ap_after_second: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_second, 3);
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                assert_ne!(
                    ev["type"], "auto_paint_executed",
                    "全マス上限時は auto_paint_executed が送信されてはいけません"
                );
            }
        }
    }
}

#[tokio::test]
async fn auto_paint_prioritizes_expansion_then_reinforces_with_remaining_budget() {
    // ケースA: 空き地を優先して全て獲得した後、残余予算で自勢力マスを重ね塗りする
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
        for x in [20usize, 21usize, 22usize] {
            let idx = board.idx(x, 20);
            board.cells[idx].terrain = 1;
        }
        let base_idx = board.idx(20, 20);
        board.cells[base_idx].faction_id = 1;
        board.cells[base_idx].color_id = 4;
        board.cells[base_idx].layers = 1;
        board.cells[base_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut rules = state.game_rules.write();
            rules.max_layers = 5;
        }

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, '拡張重ね塗り国', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'exp_reinf', 'h', 10, 1, 1, 100, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert!(!changed.is_empty());

        let (total_layers, owned_count) = {
            let b = state.board.read();
            let mut sum = 0u32;
            let mut cnt = 0usize;
            for x in [20usize, 21usize, 22usize] {
                let c = b.cells[b.idx(x, 20)];
                if c.faction_id == 1 {
                    cnt += 1;
                    sum += c.layers as u32;
                    assert!(c.layers <= 5);
                }
            }
            (sum, cnt)
        };
        assert_eq!(owned_count, 3, "先に空き地2マスすべてが拡張されるべきです");
        assert_eq!(total_layers, 11, "2APで拡張後、残余8APで計8回重ね塗りされるべきです");

        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }

    // ケースB: 戦争中敵地が高コストで予算不足の場合、残余予算で自勢力マスを重ね塗りする
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
        let own_idx = board.idx(30, 30);
        board.cells[own_idx].terrain = 1;
        board.cells[own_idx].faction_id = 1;
        board.cells[own_idx].color_id = 4;
        board.cells[own_idx].layers = 1;
        board.cells[own_idx].set_core(true);

        // 敵勢力2の5層中核マス（奪取コスト 5 * 1 * 2 = 10 AP）
        let enemy_idx = board.idx(31, 30);
        board.cells[enemy_idx].terrain = 1;
        board.cells[enemy_idx].faction_id = 2;
        board.cells[enemy_idx].color_id = 8;
        board.cells[enemy_idx].layers = 5;
        board.cells[enemy_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, ?), (2, 1, 'F2', 8, 2, 1, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'low_budget_u', 'h', 3, 1, 1, 100, ?)",
        )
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
            assert_eq!(b.cells[b.idx(31, 30)].faction_id, 2, "予算不足の敵マスは奪われない");
            assert_eq!(b.cells[b.idx(30, 30)].layers, 4, "残余3APで自勢力マスが1->4層へ重ね塗りされるべきです");
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }
}

#[tokio::test]
async fn auto_paint_targeted_prioritizes_adjacent_over_enclave_then_chains() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // y=9 を海にして (10,10) 港と (45,10)..(46,10) の沿岸飛び地を同一海域で結ぶ
    for x in 0..100 {
        let sea_idx = board.idx(x, 9);
        board.cells[sea_idx].terrain = 0;
    }

    // 自勢力拠点 (10, 10)
    let base_idx = board.idx(10, 10);
    board.cells[base_idx].faction_id = 1;
    board.cells[base_idx].color_id = 4;
    board.cells[base_idx].layers = 1;
    board.cells[base_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 指定対象:
    // - 隣接個別マス: (11, 10)（コスト 1 AP）
    // - 飛び地矩形: (45, 10)〜(46, 10)（中核(10,10)から距離35〜36 -> 中核距離コスト各 2 AP）
    let targets_json = serde_json::json!({
        "rects": [{ "x1": 45, "y1": 10, "x2": 46, "y2": 10 }],
        "cells": [{"x": 11, "y": 10}]
    })
    .to_string();

    // AP = 7 なので、先に隣接(11,10)[1AP・即中核化]を塗り、残り6APで飛び地矩形の2マス[(45,10),(46,10):中核(11,10)から距離34〜35 -> 各3AP]を塗れる
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_u1', 'h', 7, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 3);

    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1, "隣接指定マスが塗られるべき");
        assert_eq!(b.cells[b.idx(45, 10)].faction_id, 1, "飛び地矩形マスが塗られるべき");
        assert_eq!(b.cells[b.idx(46, 10)].faction_id, 1, "飛び地から隣接連鎖で隣も塗られるべき");
        // 指定外の隣接マスは一切塗られない
        assert_eq!(b.cells[b.idx(10, 11)].faction_id, 0);
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 0);
    }

    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 0);
}

#[tokio::test]
async fn auto_paint_targeted_prioritizes_nearer_core_distance_enclave() {
    // ケース1: しきい値内飛び地 (20, 10)[距離10・1AP] と 遠距離飛び地 (70, 10)[距離60・3AP] が混在するとき、AP=1 でも近い飛び地を優先する
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for x in 0..100 {
            let sea_idx = board.idx(x, 9);
            board.cells[sea_idx].terrain = 0;
        }
        let base_idx = board.idx(10, 10);
        board.cells[base_idx].faction_id = 1;
        board.cells[base_idx].color_id = 4;
        board.cells[base_idx].layers = 1;
        board.cells[base_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let targets_json = serde_json::json!({
            "rects": [],
            "cells": [{"x": 70, "y": 10}, {"x": 20, "y": 10}]
        })
        .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_near_enc', 'h', 1, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets_json)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 1);
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(20, 10)].faction_id, 1, "しきい値内の近い飛び地が優先して塗られるべき");
        assert_eq!(b.cells[b.idx(70, 10)].faction_id, 0);
    }

    // ケース2: 両方しきい値超過の飛び地 (35, 10)[距離25・2AP] と (75, 10)[距離65・4AP] を指定し、AP=2 で近い低コスト側を優先する
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for x in 0..100 {
            let sea_idx = board.idx(x, 9);
            board.cells[sea_idx].terrain = 0;
        }
        let base_idx = board.idx(10, 10);
        board.cells[base_idx].faction_id = 1;
        board.cells[base_idx].color_id = 4;
        board.cells[base_idx].layers = 1;
        board.cells[base_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let targets_json = serde_json::json!({
            "rects": [],
            "cells": [{"x": 75, "y": 10}, {"x": 35, "y": 10}]
        })
        .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_mid_enc', 'h', 2, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets_json)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 1);
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(35, 10)].faction_id, 1, "中核に近い低コストの飛び地が優先して塗られるべき");
        assert_eq!(b.cells[b.idx(75, 10)].faction_id, 0);
    }
}

#[tokio::test]
async fn auto_paint_targeted_respects_target_layers_and_preserves_remaining_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 指定内の自勢力マス (20, 20) と 指定外の自勢力マス (25, 25)
    for (x, y) in [(20usize, 20usize), (25usize, 25usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = 10;
    }
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 矩形 (20,20)-(21,20) のみ指定、目標層数 = 3
    let targets_json = serde_json::json!({
        "rects": [{ "x1": 20, "y1": 20, "x2": 21, "y2": 20 }],
        "cells": []
    })
    .to_string();

    // 十分すぎる AP (20) を持たせるが、(21,20)獲得[1AP] + (20,20)を1->3[2AP] + (21,20)を1->3[2AP] = 計5APのみ消費して15AP温存
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'layer_u1', 'h', 20, 1, 1, 100, 'targeted', 3, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(20, 20)].layers, 3);
        assert_eq!(b.cells[b.idx(21, 20)].faction_id, 1);
        assert_eq!(b.cells[b.idx(21, 20)].layers, 3);
        assert_eq!(b.cells[b.idx(25, 25)].layers, 1, "指定外の自勢力マスは重ね塗りされない");
        assert_eq!(b.cells[b.idx(22, 20)].faction_id, 0, "指定外の空き地は塗られない");
    }
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 15);
}

#[tokio::test]
async fn auto_paint_targeted_applies_core_distance_penalty_and_stops_on_insufficient_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // (10, 10) を中核、(11..=54, 10) を非中核自勢力領土として配置
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    for x in 11..=54 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    // 初期中核枠はすべて使い切り済み (500/500)
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 500, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // (55, 10) は (54, 10) に隣接しているが、中核 (10, 10) から距離 45 → 倍率 1 + (30/10)*0.5 = 2.5 → 3 AP 必要
    // (56, 10) は距離 46 → 倍率 1 + (31/10)*0.5 = 2.55 → 3 AP 必要
    // 所持 AP = 5 のとき (55, 10) のみ塗られて 4 AP 消費し、残り 1 AP では (56, 10) は塗れずに停止する
    let targets_json = serde_json::json!({
        "rects": [{ "x1": 55, "y1": 10, "x2": 56, "y2": 10 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'far_u1', 'h', 5, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 1);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(55, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(56, 10)].faction_id, 0);
    }
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 1);
}

#[tokio::test]
async fn auto_paint_all_prioritizes_within_core_distance_over_far_core_connected() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // (10, 10) を中核、(11..=54, 10) を非中核自勢力領土、近距離空き地 (16, 11) と遠距離空き地 (55, 10) のみ陸地にする
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].terrain = 1;
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    for x in 11..=54 {
        let idx = board.idx(x, 10);
        board.cells[idx].terrain = 1;
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
    }
    let near_idx = board.idx(16, 11);
    board.cells[near_idx].terrain = 1;
    let far_idx = board.idx(55, 10);
    board.cells[far_idx].terrain = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F1', 4, 1, 500, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // AP=3 で実行すると、Tier 1 (距離6・1 AP) の (16, 11) が Tier 2 (距離45・3 AP) の (55, 10) より優先され、
    // 先に (16, 11) が塗られたあと残り 2 AP では (55, 10) が塗れずに停止する
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'all_near', 'h', 3, 1, 1, 100, 'all', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 1);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(16, 11)].faction_id, 1);
        assert_eq!(b.cells[b.idx(55, 10)].faction_id, 0);
    }
}

#[tokio::test]
async fn auto_paint_targeted_reevaluates_deferred_cell_after_core_increase_in_same_tick() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1: (10, 10) 中核、(11..=54, 10) 非中核、(40, 13) 非中核飛び地
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    for x in 11..=54 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 4;
        board.cells[idx].layers = 1;
    }
    let enc_idx = board.idx(40, 13);
    board.cells[enc_idx].faction_id = 1;
    board.cells[enc_idx].color_id = 4;
    board.cells[enc_idx].layers = 1;

    // (40, 12) は勢力1の旧中核復帰マス（飛び地隣接 Tier 3、初期距離30 -> 2 AP）
    let reclaim_idx = board.idx(40, 12);
    board.cells[reclaim_idx].old_core_faction = 1;
    board.cells[reclaim_idx].set_old_core_ttl(5);

    // 勢力2（戦争中）: (55, 10) に 2 層通常領土（Tier 2、初期距離45 -> 2 * 2.5 = 5 AP）
    let enemy_idx = board.idx(55, 10);
    board.cells[enemy_idx].faction_id = 2;
    board.cells[enemy_idx].color_id = 8;
    board.cells[enemy_idx].layers = 2;
    let enemy_core = board.idx(80, 80);
    board.cells[enemy_core].faction_id = 2;
    board.cells[enemy_core].color_id = 8;
    board.cells[enemy_core].layers = 1;
    board.cells[enemy_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 500, 1, 46, 1, 1, ?), (2, 1, 'F2', 8, 2, 500, 0, 2, 1, 1, ?)",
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

    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 55, "y": 10 }, { "x": 40, "y": 12 }]
    })
    .to_string();
    // AP=7, core_distance_rate=2.0: Tier 2 の (55, 10) は 8 AP (2+3*2) のため一旦 defer され、Tier 3 の (40, 12) を 5 AP (1+2*2) で塗って中核復帰する。
    // 中核増加により (55, 10) が距離 15 (2 AP) へ下がるため、同一ティック内で再評価されて残 2 AP で塗られる。
    state.cost_config.write().core_distance_rate = 2.0;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 're_u1', 'h', 7, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 2);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(40, 12)].faction_id, 1);
        assert!(b.cells[b.idx(40, 12)].is_core());
        assert_eq!(b.cells[b.idx(55, 10)].faction_id, 1);
    }
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 0);
}

#[tokio::test]
async fn auto_paint_all_mode_target_layers_does_not_starve_other_faction_members() {
    check_member_paint_order("all", "default").await;
}

#[tokio::test]
async fn auto_paint_targeted_order_ignores_saved_defend_strategy() {
    check_member_paint_order("targeted", "defend").await;
}

async fn check_member_paint_order(mode: &str, strategy: &str) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 周囲を海にし、(15, 15) だけ自勢力陸地にする
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx = board.idx(15, 15);
    board.cells[idx].terrain = 1;
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 4;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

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
        r#"INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct,
            auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_targets, created_at)
            VALUES (1, 'm1', 'h', 10, 1, 1, 100, ?, 2, ?, '{"cells":[{"x":15,"y":15}]}', ?),
                   (2, 'm2', 'h', 10, 1, 1, 100, 'all', 0, 'default', '{}', ?)"#,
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

#[tokio::test]
async fn auto_paint_targeted_applies_custom_colors_with_cell_over_rect_priority_and_zero_ap_recolor() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 既存の自勢力マス:
    // (10, 10) は別色 5（矩形の色 10 にAP0で色合わせされる）
    // (10, 11) はカスタム色 15（矩形とは別で色未指定セル上 -> 重ね塗りしても 15 が維持される）
    let idx_a = board.idx(10, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 5;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);

    let idx_b = board.idx(10, 11);
    board.cells[idx_b].faction_id = 1;
    board.cells[idx_b].color_id = 15;
    board.cells[idx_b].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, created_at) VALUES (1, 1, 'F1', 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 矩形 (10,10)-(12,10) に色 10、個別マス (11,10) に色 20、色未指定の個別マス (10,11) を指定
    let targets_json = serde_json::json!({
        "rects": [{ "x1": 10, "y1": 10, "x2": 12, "y2": 10, "color_id": 10 }],
        "cells": [
            { "x": 11, "y": 10, "color_id": 20 },
            { "x": 10, "y": 11 }
        ]
    })
    .to_string();

    // AP = 3 で (11,10)[1AP], (12,10)[1AP] 獲得 + (10,11)[1AP] 重ね塗り + (10,10)[0AP] 色合わせ
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'art_u1', 'h', 3, 1, 1, 100, 'targeted', 2, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].color_id, 10, "既存の自勢力マスもAP0で矩形色10へ色合わせされるべき");
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(11, 10)].color_id, 20, "個別マス指定色20が矩形色10より優先されるべき");
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(12, 10)].color_id, 10, "矩形指定色10で獲得されるべき");
        assert_eq!(b.cells[b.idx(10, 11)].color_id, 15, "色未指定のマスは重ね塗りしても既存色15を維持すべき");
    }

    // AP = 0 の状態でも、新しい色合わせ対象があれば AP 0 で色変更のみ実行されること
    let targets_json_zero = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 10, "y": 10, "color_id": 45 }]
    })
    .to_string();
    sqlx::query("UPDATE users SET ap = 0, auto_paint_targets = ? WHERE id = 1")
        .bind(&targets_json_zero)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].color_id, 45, "AP0でも色合わせのみ実行されるべき");
    }
}

#[tokio::test]
async fn auto_paint_targeted_custom_color_falls_back_to_faction_color_without_recolor_permission() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let base_idx = board.idx(20, 20);
    board.cells[base_idx].faction_id = 1;
    board.cells[base_idx].color_id = 2; // 勢力代表色
    board.cells[base_idx].layers = 1;
    board.cells[base_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    // 勢力主はユーザー2、メンバー1は色変更権限なし (allow_member_recolor=0)
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, created_at) VALUES (1, 1, 'F_NORC', 2, 2, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [
            { "x": 20, "y": 20, "color_id": 50 },
            { "x": 21, "y": 20, "color_id": 50 }
        ]
    })
    .to_string();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'no_rc_m', 'h', 5, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(20, 20)].color_id, 2, "権限なしでは既存マスの色変更は行われない");
        assert_eq!(b.cells[b.idx(21, 20)].faction_id, 1);
        assert_eq!(b.cells[b.idx(21, 20)].color_id, 2, "権限なしではカスタム色を無視し勢力代表色2で塗る");
    }
}

#[tokio::test]
async fn auto_paint_targeted_frontmost_none_color_overrides_underlying_custom_color_and_caps_legacy_scan() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(300, 300, &vec![1u8; 300 * 300]);

    // 既存自勢力マス:
    // (10, 10): 色15（上に勢力色指定(None)の矩形を重ねても色維持されるべき）
    // (12, 10): 色15（上に勢力色指定(None)の個別マスを重ねても色維持されるべき）
    for x in [10usize, 12usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 15;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, created_at) VALUES (1, 1, 'F_FRONT', 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 下層矩形 (10,10)-(13,10) 色30
    // 2. 上層矩形 (10,10)-(11,10) 勢力色(color_id: None) -> (11,10) は新規獲得で勢力色2、(10,10) は色15維持
    // 3. 個別マス (12,10) 勢力色(color_id: None) -> 下層矩形の色30を打ち消し、(12,10) は色15維持
    // 4. DBに異常巨大矩形(300x300 = 90,000マス)が先行していても MAX_AUTO_PAINT_TOTAL_CELLS ガードで安全に完了すること
    let targets_json = serde_json::json!({
        "rects": [
            { "x1": 0, "y1": 0, "x2": 299, "y2": 299, "color_id": 40 },
            { "x1": 10, "y1": 10, "x2": 13, "y2": 10, "color_id": 30 },
            { "x1": 10, "y1": 10, "x2": 11, "y2": 10 }
        ],
        "cells": [
            { "x": 12, "y": 10 }
        ]
    })
    .to_string();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'front_u', 'h', 2, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 後ろの矩形・個別マスから優先走査されるため、最後の矩形(10..11, 10)と(12,10)および(13,10)が確実に処理される
    // まずガード付き通常ケース(異常巨大矩形なし)で色打ち消しを厳密検証
    let normal_targets_json = serde_json::json!({
        "rects": [
            { "x1": 10, "y1": 10, "x2": 13, "y2": 10, "color_id": 30 },
            { "x1": 10, "y1": 10, "x2": 11, "y2": 10 }
        ],
        "cells": [
            { "x": 12, "y": 10 }
        ]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&normal_targets_json)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].color_id, 15, "最前面の勢力色指定矩形は既存マスを色変更しない");
        assert_eq!(b.cells[b.idx(12, 10)].color_id, 15, "最前面の勢力色指定セルは下層矩形の色を打ち消す");
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(11, 10)].color_id, 2, "最前面の勢力色指定矩形は勢力代表色2で獲得する");
        assert_eq!(b.cells[b.idx(13, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(13, 10)].color_id, 30, "重ならない部分は下層矩形のカスタム色30で獲得する");
    }

    // 巨大矩形がDBに残っていても走査ガードによりパニック・ハングせず正常終了すること
    sqlx::query("UPDATE users SET ap = 2, auto_paint_targets = ? WHERE id = 1")
        .bind(&targets_json)
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
}

#[tokio::test]
async fn auto_paint_uses_8_neighbor_adjacency_in_all_and_targeted_modes() {
    // ケースA: 全体モードで斜め隣接のみの陸地へ拡張できること
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
        for (x, y) in [(10usize, 10usize), (11usize, 11usize)] {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
        let base_idx = board.idx(10, 10);
        board.cells[base_idx].faction_id = 1;
        board.cells[base_idx].color_id = 4;
        board.cells[base_idx].layers = 1;
        board.cells[base_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F_DIAG', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'diag_all', 'h', 1, 1, 1, 100, 'all', 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 11)].faction_id, 1, "全体モードでも斜め隣接マスへ拡張できるべきです");
    }

    // ケースB: 範囲指定モードで斜め隣接マスが遠距離飛び地より優先して通常コストで塗られること
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        let base_idx = board.idx(10, 10);
        board.cells[base_idx].faction_id = 1;
        board.cells[base_idx].color_id = 4;
        board.cells[base_idx].layers = 1;
        board.cells[base_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F_DIAG_T', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let targets_json = serde_json::json!({
            "rects": [],
            "cells": [{"x": 11, "y": 11}, {"x": 50, "y": 50}]
        })
        .to_string();
        // AP=1 なので斜め隣接 (11,11)[1AP] のみ塗れ、飛び地 (50,50) より必ず優先される
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'diag_tgt', 'h', 1, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets_json)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 11)].faction_id, 1, "斜め隣接マスが優先して通常コストで塗られるべきです");
        assert_eq!(b.cells[b.idx(50, 50)].faction_id, 0);
    }
}

#[tokio::test]
async fn auto_paint_avoids_starvation_in_reinforce_buckets_and_high_cost_expansion() {
    // ケースA: 2層以上の領土が400マスあっても、target_layers=2 のユーザーが1層マス1個を確実に重ね塗りできる
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
        for y in 10..30usize {
            for x in 10..30usize {
                let idx = board.idx(x, y);
                board.cells[idx].terrain = 1;
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 4;
                board.cells[idx].layers = 2;
            }
        }
        // (10, 10) だけ 1 層にする
        let target_idx = board.idx(10, 10);
        board.cells[target_idx].layers = 1;
        board.cells[target_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F_BUCKET', 4, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'bucket_u', 'h', 1, 1, 1, 100, 'all', 2, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].layers, 2, "層数別バケットによりハズレなしで1層マスが重ね塗りされるべきです");
    }

    // ケースB: 予算不足の高コスト敵地が300マス隣接していても、塗れる空き地1マスを確実に獲得できる
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
        // 上下2段に自勢力1を並べ、周囲に300マス以上の敵高層マスと1マスの空き地を配置
        for x in 10..60usize {
            for y in [10usize, 11usize, 20usize, 21usize, 30usize, 31usize] {
                let idx = board.idx(x, y);
                board.cells[idx].terrain = 1;
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 4;
                board.cells[idx].layers = 1;
            }
            for y in [9usize, 12usize, 19usize, 22usize, 29usize, 32usize] {
                let idx = board.idx(x, y);
                board.cells[idx].terrain = 1;
                board.cells[idx].faction_id = 2;
                board.cells[idx].color_id = 8;
                board.cells[idx].layers = 5;
                board.cells[idx].set_core(true);
            }
        }
        // (10, 8) ではなく (9, 10) に空き地を1マスだけ配置
        let free_idx = board.idx(9, 10);
        board.cells[free_idx].terrain = 1;
        board.cells[free_idx].faction_id = 0;

        let state = AppState::new(test_config(), pool, board, params, 1);
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, created_at) VALUES (1, 1, 'F_EXP1', 4, 1, 1, 1, ?), (2, 1, 'F_EXP2', 8, 2, 1, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'exp_starve', 'h', 1, 1, 1, 100, 'all', 1, ?)",
        )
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
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 1, "高コスト敵地が300マスあっても空き地が確実に塗られるべきです");
    }
}

#[tokio::test]
async fn auto_paint_records_faction_only_log_for_zero_ap_recolor_and_mixed_actions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 2;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, created_at) VALUES (1, 1, 'F_LOG_RC', 2, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) AP=0 で既存自勢力マスの色変更のみ実行した場合に自勢力限定ログが残ること
    let recolor_only_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 10, "y": 10, "color_id": 18 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'rc_log_u', 'h', 0, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&recolor_only_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let logs1: Vec<(String, i64)> = sqlx::query_as(
        "SELECT summary, visibility FROM player_logs WHERE user_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs1.len(), 1);
    assert!(logs1[0].0.contains("色を変更した"), "ログ内容: {}", logs1[0].0);
    assert_eq!(logs1[0].1, LOG_VISIBILITY_FACTION);

    // 2) painted > 0 かつ recolored > 0 の場合に通常公開ログと自勢力限定色変更ログの両方が記録されること
    let mixed_targets = serde_json::json!({
        "rects": [],
        "cells": [
            { "x": 10, "y": 10, "color_id": 25 },
            { "x": 11, "y": 10, "color_id": 26 }
        ]
    })
    .to_string();
    sqlx::query("UPDATE users SET ap = 1, auto_paint_targets = ? WHERE id = 1")
        .bind(&mixed_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let logs2: Vec<(String, i64)> = sqlx::query_as(
        "SELECT summary, visibility FROM player_logs WHERE user_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs2.len(), 3);
    assert_eq!(logs2[1].1, crate::db::LOG_VISIBILITY_PUBLIC);
    assert!(logs2[2].0.contains("色を変更した"));
    assert_eq!(logs2[2].1, LOG_VISIBILITY_FACTION);
}

#[tokio::test]
async fn auto_paint_all_dissolves_faction_immediately_when_last_core_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // 勢力1の中核 (20, 20) と 勢力2の最後の中核 (21, 20) のみ隣接陸地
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

    // 離れた海上に勢力2の通常領土 (50, 50) と 旧中核履歴空き地 (60, 60)
    let idx_rem = board.idx(50, 50);
    board.cells[idx_rem].terrain = 1;
    board.cells[idx_rem].faction_id = 2;
    board.cells[idx_rem].color_id = 10;
    board.cells[idx_rem].layers = 2;

    let idx_old = board.idx(60, 60);
    board.cells[idx_old].terrain = 1;
    board.cells[idx_old].old_core_faction = 2;
    board.cells[idx_old].set_old_core_ttl(5);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '自動防衛国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 滅亡後の離島の消去を観察できるよう、攻撃側の AP は最後の中核 1 マス分に限定する。
    // 防衛側は先に動いても AP=1 では相手の中核を奪えない。
    {
        let mut cost = state.cost_config.write();
        cost.claim_cost = 1;
        cost.enemy_core_multiplier = 2.0;
        cost.encirclement_attack_discount_pct = 0;
    }
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_strategy, created_at) VALUES (1, 'att_u', 'h', 2, 1, 1, 100, 'all', 'invade', ?), (2, 'def_u', 'h', 1, 2, 1, 100, 'all', 'invade', ?)",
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

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    let mut found_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "faction_extinct" && ev["faction_id"] == 2 {
                    assert_eq!(ev["faction_name"], "自動防衛国");
                    assert_eq!(ev["destroyed_by_faction_id"], 1);
                    assert_eq!(ev["destroyed_by_faction_name"], "自動攻撃国");
                    found_extinct = true;
                }
            }
        }
    }
    assert!(found_extinct);

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx2].faction_id, 1);
        assert_eq!(b.cells[idx2].old_core_faction, 0);
        assert_eq!(b.cells[idx_rem].faction_id, 0);
        assert_eq!(b.cells[idx_rem].layers, 0);
        assert_eq!(b.cells[idx_old].old_core_faction, 0);
        assert_eq!(b.cells[idx_old].old_core_ttl(), 0);
    }

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);

    let (def_fid, def_ap_en): (i64, i64) =
        sqlx::query_as("SELECT faction_id, auto_paint_enabled FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((def_fid, def_ap_en), (0, 0));

    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);
}

#[tokio::test]
async fn auto_paint_targeted_dissolves_faction_when_last_core_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx1 = board.idx(20, 20);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);

    let idx2 = board.idx(21, 20);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);

    let idx_rem = board.idx(55, 55);
    board.cells[idx_rem].faction_id = 2;
    board.cells[idx_rem].color_id = 10;
    board.cells[idx_rem].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 21, "y": 20 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '狙撃攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '狙撃防衛国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'att_tgt', 'h', 50, 1, 1, 100, 'targeted', ?, ?)",
    )
    .bind(&targets)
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

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx2].faction_id, 1);
        assert_eq!(b.cells[idx2].old_core_faction, 0);
        assert_eq!(b.cells[idx_rem].faction_id, 0);
    }

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);
}

#[tokio::test]
async fn auto_paint_all_dissolves_faction_when_last_non_core_territory_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 10;
    board.cells[idx1].set_core(true);

    // 勢力2は非中核マス (21, 20) 1つのみ所有
    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '非中核小国', 10, 2, 100, 1, 0, 1, 1, ?)",
    )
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

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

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
}

#[tokio::test]
async fn auto_paint_targeted_only_cores_core_adjacent_neutral_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // y=9 を海にして (10,10) 港と沿岸飛び地 (12,10) を同一海域で結ぶ
    for x in 0..100 {
        let sea_idx = board.idx(x, 9);
        board.cells[sea_idx].terrain = 0;
    }

    // 本拠地中核 (10, 10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 4;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);

    // 戦争相手の非中核マス (10, 11) と維持用中核 (50, 50)
    let idx_enemy = board.idx(10, 11);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].color_id = 10;
    board.cells[idx_enemy].layers = 1;
    let idx_f2_core = board.idx(50, 50);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 10;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    state.game_rules.write().initial_core_quota = 5;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 10, 2, 1, 2, 1, 1, 1, ?)",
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

    // 1. 飛び地マス (12, 10) のみを指定して自動塗り → 飛び地のため初期中核枠を消費せず非中核になる
    let enclave_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 12, "y": 10 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'ap_enc', 'h', 50, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&enclave_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        let c_enc = b.cells[b.idx(12, 10)];
        assert_eq!(c_enc.faction_id, 1);
        assert!(
            !c_enc.is_core(),
            "自動塗りで獲得した飛び地マスは初期中核枠が残っていても非中核になるべきです"
        );
    }
    let used_mid: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_mid, 1);

    // 2. 本拠地と飛び地を繋ぐ (11, 10) を指定して自動塗り → (11, 10) が即中核化し、連結した飛び地 (12, 10) も残枠内で昇格する
    let bridge_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 11, "y": 10 }]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&bridge_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert!(b.cells[b.idx(11, 10)].is_core());
        assert!(
            b.cells[b.idx(12, 10)].is_core(),
            "本拠地と連結した既存の飛び地マスも初期中核枠内で昇格するべきです"
        );
    }
    let used_after_bridge: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_after_bridge, 3);

    // 3. 中核隣接の敵通常マス (10, 11) 奪取と、その非中核マス (10, 11) のみに隣接する空き地 (10, 12) はどちらも非中核かつ枠消費なし
    let extra_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 10, "y": 11 }, { "x": 10, "y": 12 }]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&extra_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 11)].faction_id, 1);
        assert!(
            !b.cells[b.idx(10, 11)].is_core(),
            "中核に隣接する敵通常マス奪取は初期中核にならないべきです"
        );
        assert_eq!(b.cells[b.idx(10, 12)].faction_id, 1);
        assert!(
            !b.cells[b.idx(10, 12)].is_core(),
            "非中核のみに隣接する空き地は初期中核にならないべきです"
        );
    }
    let used_final: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_final, 3);
}

#[tokio::test]
async fn auto_paint_all_prioritizes_core_adjacent_then_core_cluster_then_enclave_cluster() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    for (x, y) in [(9usize, 10usize), (10, 10), (11, 10), (12, 10), (50, 50), (51, 50)] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }
    // 本土中核 (10,10) と本土非中核 (11,10)、飛び地非中核 (50,50)
    let c_core = board.idx(10, 10);
    board.cells[c_core].faction_id = 1;
    board.cells[c_core].color_id = 4;
    board.cells[c_core].layers = 1;
    board.cells[c_core].set_core(true);

    let c_cluster = board.idx(11, 10);
    board.cells[c_cluster].faction_id = 1;
    board.cells[c_cluster].color_id = 4;
    board.cells[c_cluster].layers = 1;

    let c_enclave = board.idx(50, 50);
    board.cells[c_enclave].faction_id = 1;
    board.cells[c_enclave].color_id = 4;
    board.cells[c_enclave].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_TIER_ALL', 4, 1, 100, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'tier_all_u', 'h', 1, 1, 1, 100, 'all', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1AP目: Tier 0（中核直隣 (9,10)）のみが塗られる
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 1, "中核マス直隣が最優先で塗られるべき");
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 0);
    }

    // 2AP目: Tier 1（中核連結クラスタ隣 (12,10)）が飛び地隣より優先して塗られる
    sqlx::query("UPDATE users SET ap = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 1, "中核連結クラスタの隣が次に塗られるべき");
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 0);
    }

    // 3AP目: Tier 2（非中核飛び地クラスタ隣 (51,50)、中核(10,10)からチェビシェフ距離41で 4 AP）が塗られる
    sqlx::query("UPDATE users SET ap = 4 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 1, "最後に非中核飛び地クラスタの隣が塗られるべき");
    }
}

#[tokio::test]
async fn auto_paint_targeted_prioritizes_core_adjacent_then_core_cluster_then_enclave_cluster() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    for (x, y) in [
        (9usize, 10usize),
        (10, 10),
        (11, 10),
        (12, 10),
        (50, 50),
        (51, 50),
        (80, 80),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
    }

    let c_core = board.idx(10, 10);
    board.cells[c_core].faction_id = 1;
    board.cells[c_core].color_id = 4;
    board.cells[c_core].layers = 1;
    board.cells[c_core].set_core(true);

    let c_cluster = board.idx(11, 10);
    board.cells[c_cluster].faction_id = 1;
    board.cells[c_cluster].color_id = 4;
    board.cells[c_cluster].layers = 1;

    let c_enclave = board.idx(50, 50);
    board.cells[c_enclave].faction_id = 1;
    board.cells[c_enclave].color_id = 4;
    board.cells[c_enclave].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_TIER_TGT', 4, 1, 100, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [{"x": 9, "y": 10}, {"x": 12, "y": 10}, {"x": 51, "y": 50}, {"x": 80, "y": 80}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tier_tgt_u', 'h', 1, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1AP目: Tier 0 (9,10)
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 0);
        assert_eq!(b.cells[b.idx(80, 80)].faction_id, 0);
    }

    // 2AP目: Tier 1 (12,10)
    sqlx::query("UPDATE users SET ap = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(12, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 0);
        assert_eq!(b.cells[b.idx(80, 80)].faction_id, 0);
    }

    // 3回目: Tier 2 (51,50) は中核(10,10)からチェビシェフ距離41のため 4 AP 必要
    sqlx::query("UPDATE users SET ap = 4 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(51, 50)].faction_id, 1);
        assert_eq!(b.cells[b.idx(80, 80)].faction_id, 0);
    }

    // 4回目: 非隣接飛び地 (80,80)
    sqlx::query("UPDATE users SET ap = 50 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(80, 80)].faction_id, 1);
    }
}

#[tokio::test]
async fn auto_paint_all_prefers_multi_adjacent_cells_while_preserving_tier_priority() {
    let now = Utc::now().to_rfc3339();

    // 1. 同一 Tier 1 内で 5方向隣接の凹みマス (11,11) と 1方向隣接の先端マス (14,10) を比較
    let mut concave_wins = 0usize;
    let mut tip_wins = 0usize;
    let trials = 50usize;
    for _ in 0..trials {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![0u8; 50 * 50]);
        // 中核 (8,10)、本土非中核群 (9,10)..(13,10) などで凹み (11,11) を5方向隣接、先端 (14,10) を1方向隣接にする
        let land_coords = [
            (8usize, 10usize),
            (9, 10),
            (10, 10),
            (11, 10),
            (12, 10),
            (13, 10),
            (14, 10), // 候補B: Tier 1, adj = 1 ((13,10)のみ)
            (10, 11),
            (12, 11),
            (11, 11), // 候補A: Tier 1, adj = 5 ((10,10),(11,10),(12,10),(10,11),(12,11))
        ];
        for (x, y) in land_coords {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
        // 中核は (8,10) のみ（候補A・B のどちらにも隣接しない）
        let core_idx = board.idx(8, 10);
        board.cells[core_idx].faction_id = 1;
        board.cells[core_idx].color_id = 4;
        board.cells[core_idx].layers = 1;
        board.cells[core_idx].set_core(true);

        for (x, y) in [
            (9usize, 10usize),
            (10, 10),
            (11, 10),
            (12, 10),
            (13, 10),
            (10, 11),
            (12, 11),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }

        let state = AppState::new(test_config(), pool, board, params, 1);
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_ADJ_ALL', 4, 1, 100, 8, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'adj_all_u', 'h', 1, 1, 1, 100, 'all', 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        let b = state.board.read();
        if b.cells[b.idx(11, 11)].faction_id == 1 {
            concave_wins += 1;
        } else if b.cells[b.idx(14, 10)].faction_id == 1 {
            tip_wins += 1;
        }
    }
    assert_eq!(concave_wins + tip_wins, trials);
    assert!(
        concave_wins >= 40,
        "多方向隣接の凹みマス (adj=5) が先端マス (adj=1) より大幅に多く選ばれるべきです: concave={}, tip={}",
        concave_wins,
        tip_wins
    );

    // 2. Tier 0 (adj=1) が存在すれば、Tier 1 (adj=8) より必ず優先される
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![0u8; 50 * 50]);
    for y in 9..=11 {
        for x in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
            if !(x == 10 && y == 10) {
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 4;
                board.cells[idx].layers = 1;
            }
        }
    }
    // 中核を離れた (6,10) へ置き、その隣 (5,10) を Tier 0 (adj=1) に、また (7,10),(8,10) で連結させ (10,10) を Tier 1 (adj=8) にする
    for x in 5..=8 {
        let idx = board.idx(x, 10);
        board.cells[idx].terrain = 1;
        if x >= 6 {
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
            if x == 6 {
                board.cells[idx].set_core(true);
            }
        }
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_TIER_PRIO', 4, 1, 100, 11, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'prio_u', 'h', 1, 1, 1, 100, 'all', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    assert_eq!(
        b.cells[b.idx(5, 10)].faction_id, 1,
        "Tier 0 (adj=1) は Tier 1 (adj=8) より常に優先されるべきです"
    );
    assert_eq!(b.cells[b.idx(10, 10)].faction_id, 0);
}

#[tokio::test]
async fn auto_paint_targeted_prefers_multi_adjacent_cells() {
    let now = Utc::now().to_rfc3339();
    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [{"x": 11, "y": 11}, {"x": 14, "y": 10}]
    })
    .to_string();

    let mut concave_wins = 0usize;
    let mut tip_wins = 0usize;
    let trials = 50usize;
    for _ in 0..trials {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);

        let core_idx = board.idx(8, 10);
        board.cells[core_idx].faction_id = 1;
        board.cells[core_idx].color_id = 4;
        board.cells[core_idx].layers = 1;
        board.cells[core_idx].set_core(true);

        for (x, y) in [
            (9usize, 10usize),
            (10, 10),
            (11, 10),
            (12, 10),
            (13, 10),
            (10, 11),
            (12, 11),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }

        let state = AppState::new(test_config(), pool, board, params, 1);
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_ADJ_TGT', 4, 1, 100, 8, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'adj_tgt_u', 'h', 1, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets_json)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        let b = state.board.read();
        if b.cells[b.idx(11, 11)].faction_id == 1 {
            concave_wins += 1;
        } else if b.cells[b.idx(14, 10)].faction_id == 1 {
            tip_wins += 1;
        }
    }
    assert_eq!(concave_wins + tip_wins, trials);
    assert!(
        concave_wins >= 40,
        "Targeted モードでも多方向隣接マス (adj=5) が先端マス (adj=1) より大幅に多く選ばれるべきです: concave={}, tip={}",
        concave_wins,
        tip_wins
    );
}

#[tokio::test]
async fn auto_paint_targeted_scans_max_rect_area_plus_max_cells_without_truncation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![0u8; 250 * 250];
    // 自勢力拠点 (249, 200) と、50,000マス矩形の末尾セル (249, 199) のみ陸地にする
    terrain[200 * 250 + 249] = 1;
    terrain[199 * 250 + 249] = 1;
    let mut board = Board::from_terrain(250, 250, &terrain);

    let core_idx = board.idx(249, 200);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    let mut cells = Vec::new();
    for x in 0..10 {
        cells.push(serde_json::json!({ "x": x, "y": 210 }));
    }
    let targets_json = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 249, "y2": 199 }],
        "cells": cells
    })
    .to_string();

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F_SCAN', 4, 1, 100, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'scan_u', 'h', 1, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    assert_eq!(
        b.cells[b.idx(249, 199)].faction_id, 1,
        "矩形合計 50,000 マスと個別マスを併用しても末尾セルまで走査されて塗られるべきです"
    );
}

#[tokio::test]
async fn auto_paint_targeted_fair_share_prevents_starvation_of_other_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let terrain = vec![1u8; 250 * 250];
    let mut board = Board::from_terrain(250, 250, &terrain);

    // 勢力 1..=10: それぞれ 50,000 セルの巨大矩形を指定
    for fid in 1u16..=10 {
        let idx = board.idx((fid as usize - 1) * 10, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    // 勢力 11: 正当な小規模 Targeted ユーザー (10x10)
    let idx11 = board.idx(10, 210);
    board.cells[idx11].faction_id = 11;
    board.cells[idx11].color_id = 11;
    board.cells[idx11].layers = 1;
    board.cells[idx11].set_core(true);

    // 勢力 12: 正当な All モードユーザー
    let idx12 = board.idx(100, 230);
    board.cells[idx12].faction_id = 12;
    board.cells[idx12].color_id = 12;
    board.cells[idx12].layers = 1;
    board.cells[idx12].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    let heavy_targets = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 249, "y2": 199 }],
        "cells": []
    })
    .to_string();
    let light_targets = serde_json::json!({
        "rects": [{ "x1": 10, "y1": 210, "x2": 19, "y2": 219 }],
        "cells": []
    })
    .to_string();

    for uid in 1i64..=10 {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 100, 1, 1, 1, 1, ?)",
        )
        .bind(uid)
        .bind(format!("Heavy{}", uid))
        .bind(uid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (?, ?, 'h', 10, ?, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(uid)
        .bind(format!("heavy_u_{}", uid))
        .bind(uid)
        .bind(&heavy_targets)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (11, 1, 'LightTgt', 11, 11, 100, 1, 1, 1, 1, ?), (12, 1, 'AllUser', 12, 12, 100, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (11, 'light_u', 'h', 5, 11, 1, 100, 'targeted', 1, ?, ?), (12, 'all_u', 'h', 5, 12, 1, 100, 'all', 1, '{}', ?)",
    )
    .bind(&light_targets)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    let f11_terr = b.cells.iter().filter(|c| c.faction_id == 11).count();
    let f12_terr = b.cells.iter().filter(|c| c.faction_id == 12).count();
    assert!(
        f11_terr > 1,
        "50,000セル矩形ユーザー10人がいても後続Targetedユーザーが餓死せず塗れるべきです: f11_terr={}",
        f11_terr
    );
    assert!(
        f12_terr > 1,
        "50,000セル矩形ユーザー10人がいてもAllモードユーザーが餓死せず塗れるべきです: f12_terr={}",
        f12_terr
    );
}

#[tokio::test]
async fn auto_paint_records_highlight_cells_for_painted_and_recolored_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 4;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);

    let idx_recolor = board.idx(11, 10);
    board.cells[idx_recolor].faction_id = 1;
    board.cells[idx_recolor].color_id = 4;
    board.cells[idx_recolor].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 11, "y": 10, "color_id": 19}, {"x": 12, "y": 10, "color_id": 22}, {"x": 13, "y": 10, "color_id": 22}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'hl_auto', 'h', 10, 1, 1, 100, 'targeted', 1, ?, ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_member_recolor, created_at) VALUES (1, 1, '範囲確認国', 4, 1, 1, ?)")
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

    let rows = sqlx::query(
        "SELECT summary, visibility, highlight_cells FROM player_logs WHERE user_id = 1 AND category = 'territory' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "塗りログと色合わせログの2件が記録されるべき");

    let paint_cells: Vec<[u16; 2]> =
        serde_json::from_str(rows[0].get::<Option<String>, _>("highlight_cells").unwrap().as_str())
            .unwrap();
    assert_eq!(paint_cells, vec![[12, 10], [13, 10]]);

    let recolor_cells: Vec<[u16; 2]> =
        serde_json::from_str(rows[1].get::<Option<String>, _>("highlight_cells").unwrap().as_str())
            .unwrap();
    assert_eq!(recolor_cells, vec![[11, 10]]);
}

#[tokio::test]
async fn auto_paint_defend_reinforces_outer_shell_first_and_border_priority() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 1. 3x3 自勢力領土 (10..=12, 10..=12)、中央 (11,11) のみ深さ 1、外周 8 マスが深さ 0（全層 1）
    for y in 10usize..=12 {
        for x in 10usize..=12 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
            if x == 11 && y == 11 {
                board.cells[idx].set_core(true);
            }
        }
    }
    // 別勢力 2 を離れた場所 (30,30) に配置（国境テスト用に後で使用）
    let idx2 = board.idx(30, 30);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 2;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'Def1', 1, 1, 1, 9, 1, ?), (2, 1, 'Def2', 2, 0, 1, 1, 1, ?)")
        .bind(&now).bind(&now)
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_u', 'h', 8, 1, 1, 100, 'all', 3, '{}', 'defend', 0, ?)")
        .bind(&now)
        .execute(&state.pool).await.unwrap();

    // 1回目: AP 8 → 外周 8 マスがすべて層 2 になり、中央 (11,11) は層 1 のまま
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        for y in 10usize..=12 {
            for x in 10usize..=12 {
                if x == 11 && y == 11 {
                    assert_eq!(b.cells[b.idx(x, y)].layers, 1, "外周1周目では中央はまだ1層であるべき");
                } else {
                    assert_eq!(b.cells[b.idx(x, y)].layers, 2, "外周({},{})が2層になるべき", x, y);
                }
            }
        }
    }

    // 2回目: AP 8 → 外周 8 マスがすべて層 3 になり、中央 (11,11) はまだ層 1 のまま
    sqlx::query("UPDATE users SET ap = 8 WHERE id = 1")
        .execute(&state.pool).await.unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        for y in 10usize..=12 {
            for x in 10usize..=12 {
                if x == 11 && y == 11 {
                    assert_eq!(b.cells[b.idx(x, y)].layers, 1, "外周3層到達直後では中央はまだ1層であるべき");
                } else {
                    assert_eq!(b.cells[b.idx(x, y)].layers, 3, "外周({},{})が3層になるべき", x, y);
                }
            }
        }
    }

    // 3回目: AP 5 → 中央 (11,11) のみ層 3（2消費）になり、周囲の空き地へは拡張せず AP 3 温存
    sqlx::query("UPDATE users SET ap = 5 WHERE id = 1")
        .execute(&state.pool).await.unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 11)].layers, 3, "外周完了後に中央が目標3層になるべき");
        assert_eq!(b.cells[b.idx(9, 10)].faction_id, 0, "防衛方針は隣接空き地へ拡張しない");
    }
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(rem_ap, 3, "防衛完了後の残余APは温存されるべき");

    // 2a. 通常モード（all）での特定勢力 B(2) との国境優先（縦深防御）
    // (25,25), (26,25), (27,25) を勢力1（層1）、(28,25) を勢力2 とし、strategy_faction_id = 2 で AP 4 実行
    {
        let mut b = state.board.write();
        for x in 25usize..=27 {
            let idx = b.idx(x, 25);
            b.cells[idx].faction_id = 1;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
        }
        let b_idx = b.idx(28, 25);
        b.cells[b_idx].faction_id = 2;
        b.cells[b_idx].color_id = 2;
        b.cells[b_idx].layers = 1;
    }
    sqlx::query("UPDATE users SET ap = 4, auto_paint_mode = 'all', auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = 2 WHERE id = 1")
        .execute(&state.pool).await.unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(27, 25)].layers, 3, "国境最前線(27,25)が先に3層まで固められるべき");
        assert_eq!(b.cells[b.idx(26, 25)].layers, 3, "次に国境から1マス内側(26,25)が3層まで固められるべき");
        assert_eq!(b.cells[b.idx(25, 25)].layers, 1, "2マス内側(25,25)はまだ1層のまま");
        assert_eq!(b.cells[b.idx(24, 25)].faction_id, 0, "通常モード防衛では空き地(24,25)へ拡張しない");
    }

    // 2b. 範囲モード（targeted）では DB に defend が残っていても防衛方針は無視され、範囲内の空き地へ拡張する
    let tgt_json = serde_json::json!({
        "rects": [{"x1": 24, "y1": 25, "x2": 27, "y2": 25}],
        "cells": []
    })
    .to_string();
    sqlx::query("UPDATE users SET ap = 1, auto_paint_mode = 'targeted', auto_paint_targets = ? WHERE id = 1")
        .bind(&tgt_json)
        .execute(&state.pool).await.unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(24, 25)].faction_id, 1, "範囲モードでは防衛方針を無視し空き地(24,25)へ拡張されるべき");
    }
}

#[tokio::test]
async fn auto_paint_records_painter_for_claims_and_preserves_on_reinforce_and_recolor() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![0u8; 100 * 100];
    terrain[10 * 100 + 10] = 1;
    terrain[10 * 100 + 11] = 1;
    let mut board = Board::from_terrain(100, 100, &terrain);
    let idx10 = board.idx(10, 10);
    board.cells[idx10].faction_id = 1;
    board.cells[idx10].color_id = 4;
    board.cells[idx10].layers = 1;
    board.cells[idx10].set_core(true);
    board.set_painter_in_place(10, 10, 1);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, allow_member_recolor, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // ユーザー2: (10,10) の重ね塗りと色変更（AP0）＋隣接空き地 (11,10) への塗り
    let targets_json = serde_json::json!({
        "rects": [],
        "cells": [
            { "x": 10, "y": 10, "color_id": 19 },
            { "x": 11, "y": 10, "color_id": 22 }
        ]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'ap_u1', 'h', 0, 1, 0, 100, 'all', 0, '{}', ?), (2, 'ap_u2', 'h', 2, 1, 1, 100, 'targeted', 2, ?, ?)",
    )
    .bind(&now)
    .bind(&targets_json)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    // (10,10) はユーザー1が最初に塗ったマスのため、ユーザー2の重ね塗り・色変更後も 1 のまま
    assert_eq!(b.cells[b.idx(10, 10)].color_id, 19);
    assert_eq!(b.painter_at(10, 10), 1);
    // (11,10) はユーザー2が空白地を取得したため 2 が記録される
    assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1);
    assert_eq!(b.cells[b.idx(11, 10)].color_id, 22);
    assert_eq!(b.painter_at(11, 10), 2);
}

#[tokio::test]
async fn auto_paint_defend_handles_fully_occupied_island_with_mainland() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // 本土: (10,10) 勢力1中核（すでに目標2層済み）と (11,10) 勢力2中核（陸地隣接あり）
    for (x, y, fid, color, layers) in [
        (10usize, 10usize, 1u16, 4u8, 2u8),
        (11, 10, 2, 8, 1),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = color;
        board.cells[idx].layers = layers;
        board.cells[idx].set_core(true);
    }

    // 完全占領孤島: (50..=54, 50..=54) の 5x5 をすべて勢力1 (1層) で占領（周囲は海）
    for y in 50..=54 {
        for x in 50..=54 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
        }
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'IslA', 4, 1, 26, 1, 1, 1, ?), (2, 1, 'IslB', 8, 2, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 通常モード（all）で AP=16（5x5 外周16マスちょうど分）の防衛を実行
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'isl_u', 'h', 16, 1, 1, 100, 'all', 2, '{}', 'defend', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();

    let b = state.board.read();
    // 外周16マスはすべて 2層になり、内側9マス (51..=53, 51..=53) は 1層のまま残るべき
    for y in 50..=54 {
        for x in 50..=54 {
            let is_outer = x == 50 || x == 54 || y == 50 || y == 54;
            let expected_layers = if is_outer { 2 } else { 1 };
            assert_eq!(
                b.cells[b.idx(x, y)].layers,
                expected_layers,
                "孤島 ({}, {}) の層数が外周優先ルールと一致しません",
                x,
                y
            );
        }
    }
}

#[tokio::test]
async fn auto_paint_default_prefers_tier0_neutral_when_initial_core_remaining() {
    for mode in ["all", "targeted"] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![0u8; 50 * 50]);
        // (25,25)=勢力1中核、(26,25)=空き地、(24,25)=交戦中の勢力2領土、(40,40)=勢力2予備中核
        for (x, y, fid, is_core) in [
            (25usize, 25usize, 1u16, true),
            (26, 25, 0, false),
            (24, 25, 2, false),
            (40, 40, 2, true),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = if fid == 0 { 0 } else { fid as u8 };
            board.cells[idx].layers = if fid == 0 { 0 } else { 1 };
            board.cells[idx].set_core(is_core);
        }
        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.game_rules.write().initial_core_quota = 10;

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 2, 2, 1, 0, 2, 1, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let targets = serde_json::json!({
            "rects": [{ "x1": 24, "y1": 25, "x2": 26, "y2": 25 }],
            "cells": []
        })
        .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'u1', 'h', 1, 1, 1, 100, ?, ?, ?)",
        )
        .bind(mode)
        .bind(if mode == "targeted" { targets.as_str() } else { "{}" })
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

        // 初期中核枠が残っている間は、同 Tier 0 の交戦敵地よりも中核隣接の空き地を優先して即時中核化する
        for _ in 0..8 {
            let (sz, cells, painters) = {
                let b = state.board.read();
                (b.width, b.cells.clone(), b.cell_painters.clone())
            };
            let sim = state
                .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
                .await
                .unwrap();
            let open_cell = sim.updated_cells[sz * 25 + 26];
            let enemy_cell = sim.updated_cells[sz * 25 + 24];
            assert_eq!(open_cell.faction_id, 1, "mode={} で空き地が優先されるべきです", mode);
            assert!(open_cell.is_core(), "mode={} で空き地が即時中核化されるべきです", mode);
            assert_eq!(enemy_cell.faction_id, 2, "mode={} で1AP時は敵地が残るべきです", mode);
        }

        // 初期中核枠を使い切っている場合は空き地優先せず敵地も抽選対象になる
        sqlx::query("UPDATE factions SET initial_core_used = 10 WHERE id = 1")
            .execute(&state.pool)
            .await
            .unwrap();
        let mut picked_enemy = false;
        for _ in 0..32 {
            let (sz, cells, painters) = {
                let b = state.board.read();
                (b.width, b.cells.clone(), b.cell_painters.clone())
            };
            let sim = state
                .simulate_auto_paint(1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new())
                .await
                .unwrap();
            if sim.updated_cells[sz * 25 + 24].faction_id == 1 {
                picked_enemy = true;
                break;
            }
        }
        assert!(picked_enemy, "mode={} で初期中核枠0のときは敵地も候補になるべきです", mode);
    }
}

#[tokio::test]
async fn auto_paint_defense_reinforce_prioritizes_border_and_layers_across_multiple_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);
    for y in 5..15 {
        for x in 5..15 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].color_id = 1;
            if x == 10 && y == 10 {
                board.cells[idx].set_core(true);
            }
        }
    }
    for y in 5..15 {
        let idx = board.idx(15, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].layers = 1;
        board.cells[idx].color_id = 2;
        if y == 10 {
            board.cells[idx].set_core(true);
        }
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 100, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 10, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_u1', 'h', 10, 1, 1, 100, 'all', 3, 'defend', 2, ?), (2, 'def_u2', 'h', 10, 1, 1, 100, 'all', 3, 'defend', 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (1, 2, ?)")
        .bind(&now)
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
    for y in 5..15 {
        assert_eq!(
            sim.updated_cells[sz_b * y + 14].layers,
            3,
            "国境セル (14, {}) が優先して3層になるべきです",
            y
        );
        assert_eq!(
            sim.updated_cells[sz_b * y + 13].layers,
            1,
            "国境セルが目標層数に達するまで2層目外周 (13, {}) は塗られないべきです",
            y
        );
    }
}

#[tokio::test]
async fn auto_paint_targeted_rotates_scan_offset_to_reach_trailing_cells_across_ticks() {
    // Targeted ユーザーが多数いて 1 ティックの fair_share が矩形面積より小さくても、前半完了後に複数ティックのローテーションで後半セルへ到達すること
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 450usize;
    let mut terrain = vec![0u8; sz * sz];
    for y in 0..200usize {
        for x in 0..200usize {
            terrain[y * sz + x] = 1;
        }
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    // 前半領域 (y=0..99) は既に勢力 1 が所有済みとし、後半 (y=150) にも中核を配置する
    for y in 0..100usize {
        for x in 0..200usize {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 2;
            board.cells[idx].layers = 1;
            if x == 0 && y == 0 {
                board.cells[idx].set_core(true);
            }
        }
    }
    let trailing_core_idx = board.idx(10, 150);
    board.cells[trailing_core_idx].faction_id = 1;
    board.cells[trailing_core_idx].color_id = 2;
    board.cells[trailing_core_idx].layers = 1;
    board.cells[trailing_core_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = Utc::now().to_rfc3339();
    // 対象勢力 1: 200x200 = 40,000 セル（26人で fair_share ≈ 19,230 のため 1 ティック目は y=0..96 のみ走査）
    let large_targets = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 0, "x2": 199, "y2": 199 }],
        "cells": []
    })
    .to_string();
    // 他 25 人は海領域の 200x200 矩形を指定して fair_share 予算だけを分割消費させる
    let filler_targets = serde_json::json!({
        "rects": [{ "x1": 0, "y1": 250, "x2": 199, "y2": 449 }],
        "cells": []
    })
    .to_string();

    for fid in 1i64..=26 {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 100, 1, 1, 1, 1, ?)",
        )
        .bind(fid)
        .bind(format!("RotF{}", fid))
        .bind(fid % 63 + 1)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let ap = if fid == 1 { 500 } else { 1 };
        let targets_str = if fid == 1 { &large_targets } else { &filler_targets };
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (?, ?, 'h', ?, ?, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(fid)
        .bind(format!("rot_u_{}", fid))
        .bind(ap)
        .bind(fid)
        .bind(targets_str)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 1 ティック目 (round=0) は y=0..96 のみ走査され未到達。2 ティック目のローテーションで y>=100 の新規マスが塗られること
    let _ = state.run_auto_paint_tick(1).await.unwrap();
    let _ = state.run_auto_paint_tick(1).await.unwrap();
    let b = state.board.read();
    let trailing_painted_count = (100..200)
        .flat_map(|y| (0..200).map(move |x| (x, y)))
        .filter(|&(x, y)| b.cells[b.idx(x, y)].faction_id == 1)
        .count();
    assert!(
        trailing_painted_count > 1,
        "fair_share 打ち切り環境でも複数ティックのローテーションにより後半領域 (y>=100) が塗られるべきです: count={}",
        trailing_painted_count
    );
}

#[tokio::test]
async fn auto_paint_targeted_recolor_hits_200_even_when_overlapping_with_reinforce() {
    check_targeted_recolor_cap(50).await;
    check_targeted_recolor_cap(230).await;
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'rc_cap_u', 'h', ?, 1, 1, 100, 'targeted', 2, ?, ?)",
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

#[tokio::test]
async fn auto_paint_reinforces_up_to_max_layers_limit_in_default_and_defend_modes() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let limit = crate::board::MAX_LAYERS_LIMIT;
    // 周囲を海(0)にし、2勢力それぞれ1マス陸地を配置して拡大先なしの重ね塗り上限到達を検証
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = limit - 2;
    board.cells[idx1].set_core(true);

    let idx2 = board.idx(40, 40);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 6;
    board.cells[idx2].layers = limit - 2;
    board.cells[idx2].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = limit;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, color_id, uid) in [
        (1_i64, "通常上限層国", 5_i64, 1_i64),
        (2_i64, "防衛上限層国", 6_i64, 2_i64),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 1, 1, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color_id)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // ユーザー1: 通常方針で目標上限層
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'reinf_max_default', 'h', 5, 1, 1, 100, ?, 'default', ?)",
    )
    .bind(limit as i64)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // ユーザー2: 防衛方針で目標上限層
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (2, 'reinf_max_defend', 'h', 5, 2, 1, 100, ?, 'defend', ?)",
    )
    .bind(limit as i64)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(20, 20)].layers, limit);
        assert_eq!(b.cells[b.idx(40, 40)].layers, limit);
    }
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 3);
    assert_eq!(ap2, 3);

    // 上限層到達後の再実行ではこれ以上重ね塗りされない
    let summary2 = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary2.changed_cell_count, 0);
}

#[tokio::test]
async fn auto_paint_default_balances_expansion_and_outer_shell_defense() {
    // ケースA: 中予算 (10AP) で拡張5マス・外周優先重ね塗り5回に50:50配分され、内陸マスより外周が優先される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        // 3x3 自勢力領土 (20..=22, 20..=22)、中央 (21,21) のみ内陸（深さ1・中核）、外周8マスが深さ0
        for y in 20usize..=22 {
            for x in 20usize..=22 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 4;
                board.cells[idx].layers = 1;
                if x == 21 && y == 21 {
                    board.cells[idx].set_core(true);
                }
            }
        }

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut rules = state.game_rules.write();
            rules.max_layers = 5;
        }
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'BalF', 4, 1, 100, 9, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'bal_u', 'h', 10, 1, 1, 100, 'all', 3, 'default', ?)",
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
            assert_eq!(owned.len(), 9 + 5, "10APのうち5APが拡張(5マス)に使われるべき");
            assert_eq!(total_layers, (9 + 5) + 5, "残り5APが重ね塗り(5回)に使われるべき");
            assert_eq!(
                b.cells[b.idx(21, 21)].layers, 1,
                "外周が1層残っている間は内陸(21,21)は重ね塗りされないべき"
            );
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }

    // ケースB: AP潤沢 (200AP) 時も保有AP全額が 拡張100AP : 防衛100AP にバランス配分される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for y in 30usize..=34 {
            for x in 30usize..=34 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 4;
                board.cells[idx].layers = 1;
                if x == 32 && y == 32 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut rules = state.game_rules.write();
            rules.max_layers = 5;
        }
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'CapF', 4, 1, 100, 25, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'cap_u', 'h', 200, 1, 1, 100, 'all', 5, 'default', ?)",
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
            assert_eq!(owned.len(), 25 + 100, "200APのうち100APが拡張に使われるべき");
            assert_eq!(
                total_layers,
                (25 + 100) + 100,
                "残り100APが重ね塗りに使われるべき"
            );
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0, "拡張100AP + 防衛100AP = 計200APすべて消費されるべき");
    }
}

#[tokio::test]
async fn auto_paint_uses_all_held_ap_beyond_50_actions_in_all_defend_and_targeted_modes() {
    // 1. 通常モード（デフォルト方針・100%消費・保有AP 120）で50回上限なく全額消費されること
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let core_idx = board.idx(25, 25);
        board.cells[core_idx].faction_id = 1;
        board.cells[core_idx].color_id = 4;
        board.cells[core_idx].layers = 1;
        board.cells[core_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 1;
            cc.reinforce_cost = 1;
            cc.core_distance_rate = 0.0;
        }
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'AllFullF', 4, 1, 100, 1, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'all_full_u', 'h', 120, 1, 1, 100, 'all', 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 120, "通常モードで保有AP120をすべて使い切るべきです");
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }

    // 2. 防衛方針（0 AP温存・保有AP 80）で50回上限なく重ね塗りされること
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        for x in 10..20 {
            let idx = board.idx(x, 10);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 4;
            board.cells[idx].layers = 1;
            if x == 10 {
                board.cells[idx].set_core(true);
            }
        }
        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut rules = state.game_rules.write();
            rules.max_layers = 10;
        }
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'DefFullF', 4, 1, 100, 10, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_ap_mode, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at) VALUES (1, 'def_full_u', 'h', 80, 1, 1, 'reserve', 0, 'all', 'defend', 10, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 80, "防衛方針で保有AP80をすべて重ね塗りに使い切るべきです");
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }

    // 3. 範囲モード（100%消費・保有AP 90）で50回上限なく指定矩形を塗り切ること
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let core_idx = board.idx(10, 10);
        board.cells[core_idx].faction_id = 1;
        board.cells[core_idx].color_id = 4;
        board.cells[core_idx].layers = 1;
        board.cells[core_idx].set_core(true);

        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut cc = state.cost_config.write();
            cc.claim_cost = 1;
            cc.core_distance_rate = 0.0;
        }
        let now = chrono::Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'TgtFullF', 4, 1, 100, 1, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let targets = serde_json::json!({
            "rects": [{ "x1": 10, "y1": 10, "x2": 19, "y2": 19 }],
            "cells": []
        })
        .to_string();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_full_u', 'h', 90, 1, 1, 100, 'targeted', 1, ?, ?)",
        )
        .bind(&targets)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        assert_eq!(changed.len(), 90, "範囲モードで保有AP90をすべて使い切るべきです");
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0);
    }
}

#[tokio::test]
async fn auto_paint_all_mode_crosses_sea_to_nearest_cheapest_coast_and_chains() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![0u8; 50 * 50];
    terrain[5 * 50 + 5] = 1;
    terrain[5 * 50 + 10] = 1;
    terrain[5 * 50 + 11] = 1;
    terrain[5 * 50 + 30] = 1;
    let mut board = Board::from_terrain(50, 50, &terrain);
    let a_idx = board.idx(5, 5);
    board.cells[a_idx].faction_id = 1;
    board.cells[a_idx].color_id = 4;
    board.cells[a_idx].layers = 1;
    board.cells[a_idx].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.core_distance_threshold = 10;
        cc.core_distance_step = 5;
        cc.core_distance_rate = 2.0;
    }
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'SeaHopF', 4, 1, 100, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'seahop_u', 'h', 2, 1, 1, 100, 'all', 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(changed.len(), 2, "島Bへの海越え上陸と隣接拡張で2マス塗られるべきです");
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 5)].faction_id, 1, "近い島Bの沿岸 (10, 5) へ海越え上陸するべきです");
        assert_eq!(b.cells[b.idx(11, 5)].faction_id, 1, "上陸後に隣接マス (11, 5) へ連鎖拡張するべきです");
        assert_eq!(b.cells[b.idx(30, 5)].faction_id, 0, "遠い島C (30, 5) は塗られないべきです");
    }
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 0);
}

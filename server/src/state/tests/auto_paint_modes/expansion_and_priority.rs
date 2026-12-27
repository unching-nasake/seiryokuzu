use super::*;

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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'att_mix', 'h', 100, 1, 1, 0, ?), (2, 'def_mix', 'h', 100, 2, 0, 10, ?)",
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
    // (20, 20) は他勢力と接しており、拡張先の空き地はない
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    let idx = board.idx(20, 20);
    board.cells[idx].terrain = 1;
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 15; // 勢力色(2)とは異なるカスタム色
    board.cells[idx].layers = 8;
    board.cells[idx].set_core(true);

    let neighbor = board.idx(21, 20);
    board.cells[neighbor].terrain = 1;
    board.cells[neighbor].faction_id = 2;
    board.cells[neighbor].layers = 1;
    board.cells[neighbor].set_core(true);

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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'reinf_u1', 'h', 5, 1, 1, 0, ?)",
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
    // ケースA: 空き地を全て獲得しても他勢力と接しなければ残余予算を温存する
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'exp_reinf', 'h', 10, 1, 1, 0, ?)",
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
        assert_eq!(total_layers, 3, "国境のない島では重ね塗りしない");

        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 8);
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, created_at) VALUES (1, 'low_budget_u', 'h', 3, 1, 1, 0, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_u1', 'h', 7, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_near_enc', 'h', 1, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'target_mid_enc', 'h', 2, 1, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'layer_u1', 'h', 20, 1, 1, 0, 'targeted', 3, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'far_u1', 'h', 5, 1, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'all_near', 'h', 3, 1, 1, 0, 'all', 1, ?)",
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
    // (40, 13) に隣接する勢力1の中核 (40, 14) を置かず、中核(10,10)から(40,10)→(41,11)→(41,12)→(40,13)で補給を通す
    let enc_idx = board.idx(40, 13);
    board.cells[enc_idx].faction_id = 1;
    board.cells[enc_idx].color_id = 4;
    board.cells[enc_idx].layers = 1;
    for (lx, ly) in [(41, 11), (41, 12)] {
        let lidx = board.idx(lx, ly);
        board.cells[lidx].faction_id = 1;
        board.cells[lidx].color_id = 4;
        board.cells[lidx].layers = 1;
    }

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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 're_u1', 'h', 7, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'diag_all', 'h', 1, 1, 1, 0, 'all', 1, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'diag_tgt', 'h', 1, 1, 1, 0, 'targeted', 1, ?, ?)",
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

        let neighbor = board.idx(9, 10);
        board.cells[neighbor].terrain = 1;
        board.cells[neighbor].faction_id = 2;
        board.cells[neighbor].layers = 1;
        board.cells[neighbor].set_core(true);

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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'bucket_u', 'h', 1, 1, 1, 0, 'all', 2, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'exp_starve', 'h', 1, 1, 1, 0, 'all', 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'tier_all_u', 'h', 1, 1, 1, 0, 'all', 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tier_tgt_u', 'h', 1, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'adj_all_u', 'h', 1, 1, 1, 0, 'all', 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'prio_u', 'h', 1, 1, 1, 0, 'all', 1, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'adj_tgt_u', 'h', 1, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'u1', 'h', 1, 1, 1, 0, ?, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'seahop_u', 'h', 2, 1, 1, 0, 'all', 1, ?)",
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

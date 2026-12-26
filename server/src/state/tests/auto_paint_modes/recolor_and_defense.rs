use super::*;

#[tokio::test]
async fn auto_paint_large_recolor_preserves_reserve_and_mixed_claim() {
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    let core = board.idx(999, 499);
    board.cells[core].faction_id = 1;
    board.cells[core].color_id = 5;
    board.cells[core].layers = 1;
    board.cells[core].set_core(true);
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at)
         VALUES (1, 1, 'F1', 2, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
          auto_paint_ap_mode, auto_paint_reserve_ap, auto_paint_mode, created_at)
         VALUES (1, 'artist', 'h', 10, 1, 1, 'reserve', 10, 'targeted', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    for (color, mixed) in [(5, false), (7, false), (7, true)] {
        if mixed {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                  auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at)
                 VALUES (2, 'painter', 'h', 1, 1, 1, 0, 'targeted', ?, ?)",
            )
            .bind(serde_json::json!({"cells":[{"x":998,"y":499}]}).to_string())
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
            .bind(serde_json::json!({"cells":[{"x":999,"y":499,"color_id":color}]}).to_string())
            .execute(&state.pool)
            .await
            .unwrap();
        let cells = state.board.read().cells.clone();
        let sim = state.simulate_auto_paint(
            1, 1000, 500, cells, vec![0; 500_000], &Default::default(), None, &Default::default(),
        ).await.unwrap();
        assert!(sim.deferred_user_ids.is_empty());
        assert_eq!(sim.updated_cells[core].color_id, color);
        assert_eq!(sim.updated_cells[core].layers, 1);
        assert_eq!(sim.updated_cells[core - 1].faction_id, u16::from(mixed));
        assert_eq!(sim.stats_changed, mixed);
        assert_eq!(sim.changed_cells.len(), usize::from(color != 5) + usize::from(mixed));
        assert_eq!(sim.user_updates.len(), sim.changed_cells.len());
        if color != 5 {
            let update = sim.user_updates.iter().find(|u| u.uid == 1).unwrap();
            assert_eq!((update.used_ap, update.recolored), (0, 1));
            assert_eq!(update.recolored_cells, vec![[999, 499]]);
        }
    }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'art_u1', 'h', 3, 1, 1, 0, 'targeted', 2, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'no_rc_m', 'h', 5, 1, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'front_u', 'h', 2, 1, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'rc_log_u', 'h', 0, 1, 1, 0, 'targeted', 1, ?, ?)",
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
    assert!(logs1[0].0.contains("色変更"), "ログ内容: {}", logs1[0].0);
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
    assert!(logs2[2].0.contains("色変更"));
    assert_eq!(logs2[2].1, LOG_VISIBILITY_FACTION);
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'scan_u', 'h', 1, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (?, ?, 'h', 10, ?, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (11, 'light_u', 'h', 5, 11, 1, 0, 'targeted', 1, ?, ?), (12, 'all_u', 'h', 5, 12, 1, 0, 'all', 1, '{}', ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'hl_auto', 'h', 10, 1, 1, 0, 'targeted', 1, ?, ?)",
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
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_u', 'h', 8, 1, 1, 0, 'all', 3, '{}', 'defend', 0, ?)")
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
            if x == 25 {
                b.cells[idx].set_core(true);
            }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'ap_u1', 'h', 0, 1, 0, 0, 'all', 0, '{}', ?), (2, 'ap_u2', 'h', 2, 1, 1, 0, 'targeted', 2, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'isl_u', 'h', 16, 1, 1, 0, 'all', 2, '{}', 'defend', ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_u1', 'h', 10, 1, 1, 0, 'all', 3, 'defend', 2, ?), (2, 'def_u2', 'h', 10, 1, 1, 0, 'all', 3, 'defend', 2, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (?, ?, 'h', ?, ?, 1, 0, 'targeted', 1, ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'reinf_max_default', 'h', 5, 1, 1, 0, ?, 'default', ?)",
    )
    .bind(limit as i64)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // ユーザー2: 防衛方針で目標上限層
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (2, 'reinf_max_defend', 'h', 5, 2, 1, 0, ?, 'defend', ?)",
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
async fn auto_paint_default_prioritizes_expansion_until_touching_another_faction() {
    // ケースA: 未交戦の他勢力に斜めで接していれば、拡張5マス・外周優先重ね塗り5回に配分する
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        // 他勢力の上下左右は海で固定し、どこへ拡張しても直交接触できないようにする。
        let mut terrain = vec![1u8; 50 * 50];
        for (x, y) in [(18, 19), (20, 19), (19, 18), (19, 20)] {
            terrain[y * 50 + x] = 0;
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        // 3x3 自勢力領土 (20..=22, 20..=22)、中央 (21,21) のみ内陸（深さ1・中核）、外周8マスが深さ0
        let neighbor = board.idx(19, 19);
        board.cells[neighbor].faction_id = 2;
        board.cells[neighbor].color_id = 8;
        board.cells[neighbor].layers = 1;
        board.cells[neighbor].set_core(true);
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
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'BalF', 4, 1, 100, 9, 1, 1, 1, ?), (2, 1, 'Diagonal', 8, 0, 100, 1, 1, 0, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'bal_u', 'h', 10, 1, 1, 0, 'all', 3, 'default', ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.run_auto_paint_tick(1).await.unwrap();
        {
            let b = state.board.read();
            assert_eq!(b.cells[neighbor].faction_id, 2);
            assert_eq!(b.cells[b.idx(20, 20)].faction_id, 1);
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

    // ケースB: 周囲が空き地だけなら、上限5層でも全額を拡張に使う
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
        state.cost_config.write().core_distance_rate = 0.0;
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'CapF', 4, 1, 100, 25, 1, 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'cap_u', 'h', 200, 1, 1, 0, 'all', 5, 'default', ?)",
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
            assert_eq!(owned.len(), 25 + 200);
            assert_eq!(total_layers, 25 + 200, "重ね塗りせず全マスが1層のまま");
        }
        let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(rem_ap, 0, "拡張だけで200APを消費する");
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, created_at) VALUES (1, 'all_full_u', 'h', 120, 1, 1, 0, 'all', 1, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_full_u', 'h', 90, 1, 1, 0, 'targeted', 1, ?, ?)",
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

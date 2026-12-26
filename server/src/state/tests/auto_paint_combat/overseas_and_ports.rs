use super::*;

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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at) VALUES (1, 'noland_u', 'h', 2, 1, 1, 0, 'all', 'invade', 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'zero_terr_actor', 'h', 2, 1, 1, 0, 'all', 'invade', 1, '{\"alliance_support\":true}', ?), (3, 'ally_owner', 'h', 10, 3, 0, 0, 'all', 'invade', 1, '{}', ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at) VALUES (1, 'inv_sea_u', 'h', 2, 1, 1, 0, 'all', 'invade', 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        if allied {
            sqlx::query(r#"INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at)
                VALUES (4, 'off_first', 'h', 2, 1, 1, 0, 'all', 'invade', 1, '{"alliance_support":false}', ?)"#)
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_sea_u', 'h', 4, 1, 1, 0, 'targeted', 1, ?, ?)",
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
                 auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, created_at)
                 VALUES (4, 'supporter', 'h', 1, 1, 1, 0, 'all', 'invade', 1, '2026')")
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
            if x == 3 && y == 4 {
                board.cells[idx].set_core(true);
            }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'enc_att', 'h', 7, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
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
async fn auto_paint_all_invade_keeps_overseas_candidate_when_only_unsupplied_own_is_adjacent() {
    check_isolated_coast(false).await;
}

#[tokio::test]
async fn auto_paint_all_ignores_isolated_port_on_another_sea() {
    check_isolated_coast(true).await;
}

async fn check_isolated_coast(second_sea: bool) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut terrain = vec![1u8; sz * sz];
    // y=2 のみ海(0)
    for x in 0..sz {
        terrain[2 * sz + x] = 0;
    }
    if second_sea { terrain[5 * sz + 20] = 0; }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    // 敵の唯一の沿岸マス (20, 3)（1層）、内陸側に無補給の自領 (20, 4)
    let enemy_beach = board.idx(20, 3);
    board.cells[enemy_beach].faction_id = 2;
    board.cells[enemy_beach].layers = 1;
    board.cells[enemy_beach].color_id = 2;
    let unsupplied_own = board.idx(20, 4);
    board.cells[unsupplied_own].faction_id = 1;
    board.cells[unsupplied_own].layers = 1;
    board.cells[unsupplied_own].color_id = 1;
    // 敵の別中核（滅亡防止）
    let enemy_core = board.idx(40, 40);
    board.cells[enemy_core].faction_id = 2;
    board.cells[enemy_core].layers = 1;
    board.cells[enemy_core].color_id = 2;
    board.cells[enemy_core].set_core(true);
    // 勢力1の内陸中核 (5, 10)（初期状態: 発進港なし）
    let f1_inland_core = board.idx(5, 10);
    board.cells[f1_inland_core].faction_id = 1;
    board.cells[f1_inland_core].layers = 1;
    board.cells[f1_inland_core].color_id = 1;
    board.cells[f1_inland_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.cost_config.write().core_distance_rate = 0.0;
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, allow_auto_paint, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 10, 1, 2, 1, 1, ?), (2, 1, 'F2', 2, 2, 10, 0, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'inv_ov', 'h', 10, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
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
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 正規港なし: 無補給隣接のみなので取得不可
    let (cells_no_port, painters_no_port) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let sim_no_port = state
        .simulate_auto_paint(1, sz, sz, cells_no_port, painters_no_port, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(sim_no_port.updated_cells[enemy_beach].faction_id, 2);

    // 2. 離れた自国中核港 (5, 3) を追加: 無補給隣接があっても海越え候補から除外されず奪取できる
    {
        let mut b = state.board.write();
        let port = b.idx(5, 3);
        b.cells[port].faction_id = 1;
        b.cells[port].layers = 1;
        b.cells[port].color_id = 1;
        b.cells[port].set_core(true);
        b.mark_chunk_dirty(5, 3);
    }
    let (cells_with_port, painters_with_port) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let sim_with_port = state
        .simulate_auto_paint(1, sz, sz, cells_with_port, painters_with_port, &HashMap::new(), None, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        sim_with_port.updated_cells[enemy_beach].faction_id, 1,
        "無補給自領が隣接していても正規港があれば海越え侵略できるべき"
    );
    let cost = state.board.read().evaluate_action_with_all(
        20, 3, 1, crate::board::ActionMode::Paint, 1,
        &state.cost_config.read(), &state.game_rules.read(),
    ).unwrap().cost as i64;
    assert_eq!(sim_with_port.user_updates[0].used_ap, cost);
    sqlx::query("UPDATE users SET auto_paint_mode='targeted', auto_paint_targets=? WHERE id=1")
        .bind(serde_json::json!({"rects":[],"cells":[{"x":20,"y":3}]}).to_string())
        .execute(&state.pool).await.unwrap();
    let (cells, painters) = {
        let b = state.board.read();
        (b.cells.clone(), b.cell_painters.clone())
    };
    let targeted = state.simulate_auto_paint(
        1, sz, sz, cells, painters, &HashMap::new(), None, &HashSet::new(),
    ).await.unwrap();
    assert_eq!(targeted.updated_cells[enemy_beach].faction_id, 1);
    assert_eq!(targeted.user_updates[0].used_ap, cost);
    sqlx::query("UPDATE users SET auto_paint_mode='all' WHERE id=1")
        .execute(&state.pool).await.unwrap();
    state.run_auto_paint_tick(1).await.unwrap();
    assert_eq!(state.board.read().cells[enemy_beach].faction_id, 1);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap, 10 - cost);
}

#[tokio::test]
async fn targeted_reinforcement_requires_supply_but_recolor_is_free() {
    for open in [false, true] {
        let mut terrain = vec![1; 2500];
        terrain[100..150].fill(0);
        let mut board = Board::from_terrain(50, 50, &terrain);
        for (x,y,core) in [(4,usize::from(open),true),(20,3,false)] {
            let i = board.idx(x,y);
            board.cells[i].faction_id = 1;
            board.cells[i].color_id = 1;
            board.cells[i].layers = 1;
            board.cells[i].set_core(core);
        }
        let state = overseas_paint_state("targeted",board).await;
        state.cost_config.write().reinforce_cost = 1;
        sqlx::query("UPDATE users SET auto_paint_target_layers=2, auto_paint_targets=? WHERE id=1")
            .bind(serde_json::json!({"rects":[],"cells":[{"x":20,"y":3,"color_id":5},{"x":35,"y":35}]}).to_string())
            .execute(&state.pool).await.unwrap();
        state.run_auto_paint_tick(1).await.unwrap();
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        let b = state.board.read();
        let cell = b.cells[b.idx(20,3)];
        assert_eq!(cell.layers, if open { 2 } else { 1 });
        assert_eq!(cell.color_id, 5);
        assert_eq!(ap, i64::from(!open));
        assert_eq!(b.cells[b.idx(35,35)].faction_id, 0);
    }
}

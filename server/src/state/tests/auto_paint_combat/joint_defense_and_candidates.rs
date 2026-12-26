use super::*;

#[tokio::test]
async fn auto_paint_logs_split_own_and_allied_captures_against_one_enemy() {
    for (include_own, protectorate) in [(false,false), (true,false), (false,true)] {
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
        if protectorate {
            sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                VALUES (3, 1, 'Ally', 3, 3, '2026')").execute(&mut *tx).await.unwrap();
            sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2")
                .execute(&mut *tx).await.unwrap();
            sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                VALUES(1,1,3,'2026')").execute(&mut *tx).await.unwrap();
            crate::db::wars::declare(&mut tx, 1, 2, 3, "2026").await.unwrap();
        } else {
            setup_joint_defense(&mut tx).await;
        }
        sqlx::query("UPDATE users SET ap=2 WHERE id=1").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        let changed = state.run_auto_paint_tick(1).await.unwrap();
        let count = if include_own { 2 } else { 1 };
        assert_eq!(changed.len(), count);
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT faction_id, target_faction_id, highlight_cells FROM player_logs
             WHERE user_id=1 AND category='war' ORDER BY faction_id"
        ).fetch_all(&state.pool).await.unwrap();
        let summary: String = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE user_id=1 AND category='war' AND faction_id=3"
        ).fetch_one(&state.pool).await.unwrap();
        assert!(summary.contains("支援元「勢力#1」"), "{summary}");
        assert!(!summary.contains("同盟支援"));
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
            sqlx::query("INSERT INTO users (id,username,password_hash,ap,faction_id,auto_paint_enabled,auto_paint_reserve_ap,auto_paint_mode,auto_paint_strategy,auto_paint_strategy_faction_id,auto_paint_target_layers,created_at)
                         VALUES (?,?,'h',6,1,1,0,'all','invade',?,1,?)")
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_strategy_faction_id, auto_paint_target_layers, created_at) VALUES (1, 'invader', 'h', 6, 1, 1, 0, 'all', 'invade', 2, 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, auto_paint_target_layers, created_at) VALUES (1, 'attacker', 'h', 10, 1, 1, 0, 'targeted', '[[6,5]]', 1, ?), (2, 'doomed', 'h', 0, 2, 0, 0, 'all', '[]', 1, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES \
         (3, 'ally_b_u', 'h', 1, 3, 1, 0, 'all', 1, 'default', 0, ?),\
         (1, 'ally_a_u', 'h', 10, 1, 1, 0, 'all', 1, 'invade', 2, ?),\
         (2, 'enemy_u', 'h', 0, 2, 0, 0, 'all', 1, 'default', 0, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES (1, 'att', 'h', 4, 1, 1, 0, ?, 1, ?, 'default', ?), (2, 'def', 'h', 0, 2, 0, 0, 'all', 1, '{}', 'default', ?)",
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
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'att', 'h', 2, 1, 1, 0, ?, 1, ?, ?)")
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
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, auto_paint_strategy, created_at) VALUES \
                 (3, 'enemy_c', 'h', ?, 3, 1, 0, 'targeted', 1, ?, 'default', ?),\
                 (1, 'ally_a', 'h', 11, 1, 1, 0, ?, 1, ?, 'default', ?),\
                 (2, 'ally_b', 'h', 0, 2, 1, 0, 'all', 1, '{}', 'default', ?),\
                 (4, 'enemy_d', 'h', 0, 4, 0, 0, 'all', 1, '{}', 'default', ?)",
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
    check_support_order(true, true).await;
}

#[tokio::test]
async fn support_off_preserves_unsupplied_candidate_for_next_member() {
    check_support_order(false, true).await;
    check_support_order(false, false).await;
}

async fn check_support_order(lose_enclave: bool, off_first: bool) {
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at) VALUES
         (2, 'enemy_u', 'h', 2, 2, 1, 0, 'targeted', 'invade', 1, ?, ?),
         (10, 'off_u', 'h', 2, 1, 1, 0, 'all', 'invade', 1, '{\"alliance_support\":false}', ?),
         (11, 'on_u', 'h', 2, 1, 1, 0, 'all', 'invade', 1, '{\"alliance_support\":true}', ?)",
    )
    .bind(&enemy_targets)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    if !lose_enclave {
        sqlx::query("UPDATE users SET auto_paint_enabled=0 WHERE id=2")
            .execute(&state.pool).await.unwrap();
    }
    if !off_first {
        sqlx::query("UPDATE users SET auto_paint_enabled=0 WHERE id=10")
            .execute(&state.pool).await.unwrap();
    }
    *state.auto_paint_deferred_user_ids.lock() = vec![2, 10, 11];

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(!changed.is_empty());

    let ap_rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id, ap FROM users WHERE id IN (2, 10, 11) ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(ap_rows, vec![(2, if lose_enclave { 0 } else { 2 }), (10, 2), (11, 0)], "支援OFF側は消費せず、支援ON側のみ消費すること");

    let b = state.board.read();
    assert_eq!(b.cells[b.idx(4, 5)].faction_id, if lose_enclave { 2 } else { 1 });
    // 敵(2)の (5,5) は支援ONメンバーが味方(3)経由で奪取し、経由した同盟国(3)に帰属する
    assert_eq!(b.cells[b.idx(5, 5)].faction_id, 3);
    assert_eq!(b.cells[b.idx(5, 5)].color_id, 3);
}

#[tokio::test]
async fn defense_retries_after_joint_port_opens() {
    for (open, joint) in [(true,true), (false,true), (true,false)] {
        let mut terrain = vec![1;2500];
        terrain[100..150].fill(0);
        let mut board = Board::from_terrain(50,50,&terrain);
        for (x,y,fid,core) in [(5,10,1,true),(20,3,1,false),(21,3,2,true),(4,0,3,true)] {
            let idx = board.idx(x,y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].layers = if core { 2 } else { 1 };
            board.cells[idx].set_core(core);
        }
        let state = overseas_paint_state("all",board).await;
        {
            let mut cfg = state.cost_config.write();
            cfg.claim_cost = 1;
            cfg.reinforce_cost = 1;
            cfg.core_distance_rate = 0.0;
        }
        let mut tx = state.pool.begin().await.unwrap();
        setup_joint_defense(&mut tx).await;
        if !joint {
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=3").execute(&mut *tx).await.unwrap();
        }
        sqlx::query("UPDATE factions SET allow_auto_paint=1,initial_core_used=10 WHERE id=3")
            .execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE users SET auto_paint_strategy='defend',auto_paint_target_layers=2,auto_paint_targets='{}' WHERE id=1")
            .execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,auto_paint_enabled,auto_paint_reserve_ap,
            auto_paint_mode,auto_paint_strategy,auto_paint_target_layers,auto_paint_targets,created_at) VALUES
            (3,'port','h',1,3,?,0,'targeted','default',1,?,'2026'),
            (4,'second','h',1,1,1,0,'all','defend',2,'{}','2026')")
            .bind(open).bind(serde_json::json!({"rects":[],"cells":[{"x":4,"y":1}]}).to_string())
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        *state.auto_paint_deferred_user_ids.lock() = vec![1,3,4];
        state.run_auto_paint_tick(1).await.unwrap();
        let ap: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users WHERE id IN (1,4) ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(4,1)].faction_id == 3, open);
        assert_eq!(b.cells[b.idx(20,3)].layers, if open && joint { 2 } else { 1 });
        assert_eq!(ap, vec![1, i64::from(!(open && joint))]);
    }
}

#[tokio::test]
async fn invade_retries_inland_enemy_after_remote_port_opens() {
    for destination in [Some((4,1)), Some((5,0)), None] {
        let mut terrain = vec![1;2500];
        terrain[100..150].fill(0);
        let mut board = Board::from_terrain(50,50,&terrain);
        for (x,y,fid,core) in [(4,0,1,true),(20,3,1,false),(20,4,2,true),(40,40,2,true)] {
            let i = board.idx(x,y);
            board.cells[i].faction_id = fid;
            board.cells[i].layers = 1;
            board.cells[i].set_core(core);
        }
        let state = overseas_paint_state("all",board).await;
        {
            let mut cfg = state.cost_config.write();
            cfg.claim_cost = 1;
            cfg.enemy_core_multiplier = 1.0;
            cfg.core_distance_rate = 0.0;
        }
        let (x,y) = destination.unwrap_or((4,1));
        sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,auto_paint_enabled,auto_paint_reserve_ap,
            auto_paint_mode,auto_paint_strategy,auto_paint_target_layers,auto_paint_targets,created_at) VALUES
            (3,'port','h',1,1,?,0,'targeted','default',1,?,'2026'),
            (4,'second','h',1,1,1,0,'all','invade',1,'{}','2026')")
            .bind(destination.is_some()).bind(serde_json::json!({"cells":[{"x":x,"y":y}],"rects":[]}).to_string())
            .execute(&state.pool).await.unwrap();
        *state.auto_paint_deferred_user_ids.lock() = vec![1,3,4];
        state.run_auto_paint_tick(1).await.unwrap();
        let ap: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        let b = state.board.read();
        let open = destination == Some((4,1));
        assert_eq!(b.cells[b.idx(20,4)].faction_id == 1, open);
        assert_eq!(ap, vec![1, i64::from(destination.is_none()), i64::from(!open)]);
    }
}

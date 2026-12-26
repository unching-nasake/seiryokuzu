use super::*;

#[tokio::test]
async fn simulate_auto_paint_applies_encirclement_attack_discount() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力1の中核 (10,10) と、勢力2の孤立占領地 (20,20) を8近傍包囲する勢力1マス群（1マス中核にして補給を通す）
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
            if dx == -1 && dy == -1 {
                board.cells[idx].set_core(true);
            }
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
            if dx == -1 && dy == -1 {
                board.cells[idx].set_core(true);
            }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'step_att', 'h', 8, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'def_auto', 'h', 17, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES (1, 'batch_enc', 'h', 7, 1, 1, 0, 'all', 1, 'invade', 2, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'tgt_disc', 'h', 2, 1, 1, 0, 'targeted', 1, ?, ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'war_bal_u', 'h', 3, 1, 1, 0, 'all', 3, 'default', ?)",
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

    // ケース2: 他勢力に接している場合、防衛で余った予算は Phase 3 で再拡張へ自動融通される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let base = board.idx(25, 25);
        board.cells[base].faction_id = 1;
        board.cells[base].color_id = 4;
        board.cells[base].layers = 2; // 既に目標2層到達済み
        board.cells[base].set_core(true);
        let neighbor = board.idx(26, 25);
        board.cells[neighbor].faction_id = 2;
        board.cells[neighbor].layers = 1;
        board.cells[neighbor].set_core(true);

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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'fall_u', 'h', 10, 1, 1, 0, 'all', 2, 'default', ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'starve_u', 'h', 10, 1, 1, 0, 'all', 3, 'default', ?)",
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_strategy, created_at) VALUES (1, 'no_reinf_u', 'h', 10, 1, 1, 0, 'all', 1, 'default', ?)",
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
            if x == 19 && y == 19 {
                board.cells[idx].set_core(true);
            }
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
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at) VALUES (?, ?, 'h', 50, ?, ?, 0, 'targeted', ?, ?)",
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at) VALUES (1, 'u1', 'h', 10, 1, 0, 0, 'all', ?), (2, 'u2', 'h', 50, 2, 1, 0, 'all', ?)",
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
            if x == 9 && y == 9 {
                board.cells[idx].set_core(true);
            }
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'u1', 'h', 10, 1, 1, 0, 'targeted', 1, ?, ?), (2, 'u2', 'h', 10, 2, 1, 0, 'targeted', 1, ?, ?)",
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
    // 勢力2の (11,10) は完全包囲下で補給が届いていないため奪還できず、勢力1が奪取したまま包囲経過がクリアされる
    assert_eq!(
        b.cells[contested].faction_id, 1,
        "補給が届かない孤立ポケット内からは奪還できないため勢力1の所有が維持されるべき"
    );
    assert!(
        !b.cell_encirclement.contains_key(&contested),
        "同一Tick内で一度所有が失われたセルの包囲経過Tickはリセットされるべき"
    );
}

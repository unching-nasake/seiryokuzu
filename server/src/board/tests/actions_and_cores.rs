use super::*;

#[test]
fn neutral_claim_checks_island_once() {
    for sea in [false, true] {
        let mut terrain = vec![1; 500000];
        if sea {
            for x in 101..400 { terrain[50000+x] = 0; }
        }
        let mut b = Board::from_terrain(1000,500,&terrain);
        for y in 0..100 {
            for x in 0..100 {
                b.cells[y*1000+x].faction_id = 1;
                b.mark_chunk_dirty(x,y);
            }
        }
        b.cells[50400].faction_id = 1;
        b.cells[50400].set_core(true);
        b.mark_chunk_dirty(400,50);
        SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
        for _ in 0..2 { assert!(!b.has_supplied_adjacent_faction(100,50,1,None)); }
        SUPPLY_SEARCHES.with(|v| assert_eq!(v.take().len(),2));
        let result = b.evaluate_action(100,50,1,ActionMode::Paint,1);
        SUPPLY_SEARCHES.with(|v| assert_eq!(v.take().len(),1));
        if sea {
            let eval = result.unwrap();
            assert!(eval.is_enclave);
            assert_eq!(eval.kind,ActionKind::ClaimNeutral);
        } else {
            assert!(matches!(result, Err(ActionError::NeutralRequiresAdjacencyOrSupply)));
        }
    }
}


#[test]
fn own_supply_precedes_large_isolated_ally() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for y in 0..100 {
        for x in 0..100 {
            let i = board.idx(x, y);
            board.cells[i].faction_id = 1;
            board.cells[i].layers = 1;
            board.mark_chunk_dirty(x, y);
        }
    }
    for (x, y, id) in [(400, 400, 1), (450, 450, 2), (101, 50, 2), (100, 50, 3)] {
        let i = board.idx(x, y);
        board.cells[i].faction_id = id;
        board.cells[i].layers = 1;
        board.cells[i].set_core(id != 3);
        board.mark_chunk_dirty(x, y);
    }
    board.support.insert((2, 3), vec![1, 2].into());
    SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
    assert_eq!(board.evaluate_action(100, 50, 2, ActionMode::Paint, 0).unwrap().support_owner, None);
    SUPPLY_SEARCHES.with(|v| assert!(v.borrow().is_empty(), "{:?}", v.borrow()));
    let own = board.idx(101, 50);
    let ally = board.idx(99, 50);
    board.cells[own].set_core(false);
    board.cells[ally].set_core(true);
    board.mark_chunk_dirty(101, 50);
    board.mark_chunk_dirty(99, 50);
    assert_eq!(board.evaluate_action(100, 50, 2, ActionMode::Paint, 0).unwrap().support_owner, Some(1));
}

#[test]
fn alliance_support_shares_attack_adjacency_and_distance_only() {
    let mut board = flat_land_board(100);
    // y=0(x=0..=79) を海にして (1,1) 港と (79,1) の沿岸空き地を結びつつ、(81,1) は内陸のまま保つ
    for x in 0..=79 {
        let sea_idx = board.idx(x, 0);
        board.cells[sea_idx].terrain = 0;
    }
    for (x, id) in [(1, 1), (80, 2), (81, 3), (82, 4)] {
        let idx = board.idx(x, 1);
        board.cells[idx].faction_id = id;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(id != 3);
        board.mark_chunk_dirty(x, 1);
    }
    // 内陸かつ自領非隣接の空き地 (80,2) は同盟国隣接でも塗れない
    assert_eq!(
        board.evaluate_action(80, 2, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );
    // 同一海域の沿岸空き地 (79,1) は自勢力港から距離計算され、支援適用後は同盟中核 (80,1) 基準で 1 AP
    let before = board.evaluate_action(79, 1, 1, ActionMode::Paint, 0).unwrap();
    assert!(before.cost > 1);
    board.support.insert((1, 0), vec![1, 2].into());
    assert_eq!(board.evaluate_action(79, 1, 1, ActionMode::Paint, 0).unwrap().cost, 1);
    assert!(board.evaluate_action(81,1,1,ActionMode::Paint,0).is_err());
    board.support.insert((1,3),vec![1,2].into());
    let attack=board.evaluate_action(81,1,1,ActionMode::Paint,0).unwrap();
    assert_eq!(attack.cost,board.evaluate_action(81,1,2,ActionMode::Paint,0).unwrap().cost);
    assert!(!attack.is_enclave);
    assert_eq!(attack.support_owner, Some(2));
    board.disable_alliance_support = true;
    assert!(board.evaluate_action(81,1,1,ActionMode::Paint,0).is_err());
    board.disable_alliance_support = false;
    let own = board.idx(81,2);
    board.cells[own].faction_id = 1;
    board.cells[own].set_core(true);
    board.mark_chunk_dirty(81, 2);
    assert_eq!(board.evaluate_action(81,1,1,ActionMode::Paint,0).unwrap().support_owner, None);
    assert!(board.evaluate_action(80,1,1,ActionMode::Recolor,3).is_err());
}

#[test]
fn action_costs_enclave_recolor_and_recapture() {
    let mut board = flat_land_board(250);

    // 1. 領土0からの初回打設（非飛び地扱いなので 1 AP、初期中核消費）
    let e1 = board.evaluate_action(10, 10, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(e1.cost, 1);
    assert!(!e1.is_enclave);
    let (c1, consumed) = board.apply_evaluated_action(10, 10, 1, 5, 5, e1, true);
    assert!(consumed);
    assert!(c1.is_core());
    assert_eq!(c1.layers, 1);

    // 既存領土がある状態での内陸非隣接空き地は飛び地塗り禁止で拒否される
    assert_eq!(
        board.evaluate_action(13, 10, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 2. 隣接打設（飛び地でないので 1 AP）
    for (nx, ny) in [(9, 10), (11, 10), (10, 9), (10, 11)] {
        let e = board.evaluate_action(nx, ny, 1, ActionMode::Paint, 0).unwrap();
        assert_eq!(e.cost, 1);
        assert!(!e.is_enclave);
        board.apply_evaluated_action(nx, ny, 1, 5, 5, e, true);
    }

    // 3. 重ね塗り（1 AP, 最大100層）
    for expected_layer in 2..=100 {
        let e = board.evaluate_action(10, 10, 1, ActionMode::Paint, 0).unwrap();
        assert_eq!(e.cost, 1);
        let (c, _) = board.apply_evaluated_action(10, 10, 1, 5, 5, e, false);
        assert_eq!(c.layers, expected_layer);
    }
    assert_eq!(
        board.evaluate_action(10, 10, 1, ActionMode::Paint, 0),
        Err(ActionError::MaxLayersReached)
    );

    // 4. マス色変更（AP不要, 層数10維持）
    let re = board.evaluate_action(10, 10, 1, ActionMode::Recolor, 42).unwrap();
    assert_eq!(re.cost, 0);
    let (rc, _) = board.apply_evaluated_action(10, 10, 1, 5, 42, re, false);
    assert_eq!(rc.color_id, 42);
    assert_eq!(rc.layers, 100);

    // 囲まれていない自勢力マスでも色変更可能（AP不要）
    let re_edge = board.evaluate_action(9, 10, 1, ActionMode::Recolor, 42).unwrap();
    assert_eq!(re_edge.cost, 0);

    // 5. 敵勢力2が自勢力マスを持たない状態で勢力1の100層中核ドットを飛び地で奪うことはできない
    assert_eq!(
        board.evaluate_action(10, 10, 2, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );
    // 勢力2が斜め隣接 (9, 9) に拠点を持っていれば隣接奪取できる: 100 * 1.5 = 150 AP
    let adj2_idx = board.idx(9, 9);
    board.cells[adj2_idx].faction_id = 2;
    board.cells[adj2_idx].layers = 1;
    board.mark_chunk_dirty(9, 9);
    let cap = board.evaluate_action(10, 10, 2, ActionMode::Paint, 0).unwrap();
    assert_eq!(cap.kind, ActionKind::CaptureEnemyCore);
    assert!(!cap.is_enclave);
    assert_eq!(cap.cost, 150);
    let (cc, consumed2) = board.apply_evaluated_action(10, 10, 2, 12, 12, cap, true);
    // 敵マス奪取は初期中核を消費しない
    assert!(!consumed2);
    assert!(!cc.is_core());
    assert_eq!(cc.faction_id, 2);
    assert_eq!(cc.color_id, 12);
    assert_eq!(cc.layers, 1);
    assert_eq!(cc.old_core_faction, 1);
    assert_eq!(cc.old_core_ttl(), 10);

    // 6. 勢力1が12時間以内に奪還 → 即座に中核復活（隣接あり・通常1層 = 1 AP）
    let recap = board.evaluate_action(10, 10, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(recap.cost, 1);
    let (rc2, _) = board.apply_evaluated_action(10, 10, 1, 5, 5, recap, false);
    assert!(rc2.is_core());
    assert_eq!(rc2.old_core_faction, 0);
    assert_eq!(rc2.old_core_ttl(), 0);

    // 7. 内陸の非隣接空き地は海上補給がないため拒否される
    board.cells[adj2_idx].faction_id = 0;
    board.cells[adj2_idx].layers = 0;
    board.mark_chunk_dirty(9, 9);
    let far_idx = board.idx(50, 10);
    board.cells[far_idx].faction_id = 2;
    board.cells[far_idx].layers = 1;
    board.cells[far_idx].set_core(true);
    board.mark_chunk_dirty(50, 10);
    assert_eq!(
        board.evaluate_action(10, 13, 2, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );
}

#[test]
fn enemy_capture_cost_uses_claim_multiplier_and_ceil() {
    let mut board = flat_land_board(50);
    // 勢力1の通常マス(10,10)と中核マス(10,11)を用意し、勢力2の隣接マス(9,10),(9,11)を配置
    let i_norm = board.idx(10, 10);
    board.cells[i_norm].faction_id = 1;
    board.cells[i_norm].layers = 1;
    let i_core = board.idx(10, 11);
    board.cells[i_core].faction_id = 1;
    board.cells[i_core].layers = 1;
    board.cells[i_core].set_core(true);

    let a1 = board.idx(9, 10);
    board.cells[a1].faction_id = 2;
    let a2 = board.idx(9, 11);
    board.cells[a2].faction_id = 2;

    let cfg = CostConfig {
        claim_cost: 1,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.5,
        enemy_core_multiplier: 1.5,
        ..CostConfig::default()
    };

    // 1層 × 塗り基本1 × 1.5倍 = 1.5 → 切り上げ 2
    let cap_core_1 = board
        .evaluate_action_with_config(10, 11, 2, ActionMode::Paint, 0, &cfg)
        .unwrap();
    assert_eq!(cap_core_1.cost, 2);

    // 2層 × 塗り基本1 × 1.5倍 = 3.0 → 3
    board.cells[i_core].layers = 2;
    let cap_core_2 = board
        .evaluate_action_with_config(10, 11, 2, ActionMode::Paint, 0, &cfg)
        .unwrap();
    assert_eq!(cap_core_2.cost, 3);

    // 塗り基本3 × 1.2倍 × 1層 = 3.6 → 切り上げ 4、5層なら 3 × 1.2 × 5 = 18.0 → 18
    let cfg2 = CostConfig {
        claim_cost: 3,
        enemy_normal_multiplier: 1.2,
        ..cfg
    };
    let cap_norm_1 = board
        .evaluate_action_with_config(10, 10, 2, ActionMode::Paint, 0, &cfg2)
        .unwrap();
    assert_eq!(cap_norm_1.cost, 4);

    board.cells[i_norm].layers = 5;
    let cap_norm_5 = board
        .evaluate_action_with_config(10, 10, 2, ActionMode::Paint, 0, &cfg2)
        .unwrap();
    assert_eq!(cap_norm_5.cost, 18);
}

#[test]
fn diagonal_adjacent_cells_are_not_treated_as_enclave() {
    let mut board = flat_land_board(50);
    let center_idx = board.idx(20, 20);
    board.cells[center_idx].faction_id = 1;
    board.cells[center_idx].layers = 1;

    // 斜め4方向 (19,19), (21,19), (19,21), (21,21) の空き地は飛び地扱いにならない
    for (dx, dy) in [(19, 19), (21, 19), (19, 21), (21, 21)] {
        let e = board.evaluate_action(dx, dy, 1, ActionMode::Paint, 0).unwrap();
        assert!(!e.is_enclave, "斜め隣接 ({}, {}) は飛び地にならないべきです", dx, dy);
        assert_eq!(e.cost, 1);
    }

    // 斜め位置にある敵マスも飛び地扱いにならず通常奪取コストになる
    let enemy_diag = board.idx(21, 21);
    board.cells[enemy_diag].faction_id = 2;
    board.cells[enemy_diag].layers = 1;
    let cap = board.evaluate_action(21, 21, 1, ActionMode::Paint, 0).unwrap();
    assert!(!cap.is_enclave);
    assert_eq!(cap.cost, 1);
}

#[test]
fn recolor_rejects_faction_zero() {
    let board = flat_land_board(50);
    // 無所属 (faction_id == 0) で空き地を Recolor 評価しても確実に拒否される
    assert_eq!(
        board.evaluate_action(10, 10, 0, ActionMode::Recolor, 5),
        Err(ActionError::NotOwnedForRecolor)
    );
}

#[test]
fn reinforce_saturates_without_overflow_when_layers_is_max_u8() {
    let mut board = flat_land_board(50);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].layers = u8::MAX;
    let eval = EvaluatedAction {
        support_owner: None,
        kind: ActionKind::Reinforce,
        cost: 1,
        is_enclave: false,
        target_faction: 1,
        custom_color: None,
    };
    let rules = GameRulesConfig::default();
    let (next, _) = board.apply_evaluated_action_with_rules(10, 10, 1, 1, 1, eval, false, &rules);
    assert_eq!(next.layers, rules.max_layers);
}

#[test]
fn initial_core_only_allows_neutral_cells_adjacent_to_core_and_excludes_noncore_adj_and_enclaves() {
    let mut board = flat_land_board(100);
    let rules = GameRulesConfig {
        initial_core_quota: 10,
        ..GameRulesConfig::default()
    };

    // 本拠地中核 (10, 10) と、本拠地に隣接する既存の非中核マス (9, 10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 1;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);
    board.mark_chunk_dirty(10, 10);

    let idx_home_noncore = board.idx(9, 10);
    board.cells[idx_home_noncore].faction_id = 1;
    board.cells[idx_home_noncore].color_id = 1;
    board.cells[idx_home_noncore].layers = 1;
    board.mark_chunk_dirty(9, 10);

    // 1. 内陸の飛び地マス (13, 10) は新規塗り拒否される。既存の孤立非中核 (13, 10), (14, 10) を配置して昇格しないことも確認する
    assert_eq!(
        board.evaluate_action(13, 10, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );
    for x in [13usize, 14usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(x, 10);
    }

    // 2. 同一クラスタ内でも非中核マス (9, 10) のみに隣接する空き地 (8, 10): 中核非隣接のため初期中核対象外
    let e_noncore_adj = board.evaluate_action(8, 10, 1, ActionMode::Paint, 0).unwrap();
    let consume_noncore_adj =
        board.should_consume_initial_core_for_action(8, 10, 1, e_noncore_adj, 9);
    assert!(!consume_noncore_adj);
    let (c_noncore_adj, _) = board.apply_evaluated_action_with_rules(
        8,
        10,
        1,
        1,
        1,
        e_noncore_adj,
        consume_noncore_adj,
        &rules,
    );
    assert!(!c_noncore_adj.is_core());

    // 3. 中核 (10, 10) に斜め8近傍隣接する空き地 (11, 11): 初期中核化する
    let e_diag = board.evaluate_action(11, 11, 1, ActionMode::Paint, 0).unwrap();
    let consume_diag = board.should_consume_initial_core_for_action(11, 11, 1, e_diag, 9);
    assert!(consume_diag);
    let (c_diag, consumed_diag) =
        board.apply_evaluated_action_with_rules(11, 11, 1, 1, 1, e_diag, consume_diag, &rules);
    assert!(consumed_diag);
    assert!(c_diag.is_core());

    // 4. 中核 (11, 11) と飛び地 (13, 10) の間を橋渡しする空き地 (12, 10):
    //    (12, 10) 自身は中核 (11, 11) 隣接なので初期中核化するが、飛び地 (13, 10), (14, 10) や既存非中核 (9, 10) は昇格しない
    let e_bridge = board.evaluate_action(12, 10, 1, ActionMode::Paint, 0).unwrap();
    let consume_bridge = board.should_consume_initial_core_for_action(12, 10, 1, e_bridge, 3);
    assert!(consume_bridge);
    let (c_bridge, consumed_bridge) =
        board.apply_evaluated_action_with_rules(12, 10, 1, 1, 1, e_bridge, consume_bridge, &rules);
    assert!(consumed_bridge);
    assert!(c_bridge.is_core());

    assert!(!board.cells[board.idx(13, 10)].is_core());
    assert!(!board.cells[board.idx(14, 10)].is_core());
    assert!(!board.cells[idx_home_noncore].is_core());
    assert!(board.has_other_core_cell(1, 10, 10));
    assert!(board.has_other_core_cell(1, 12, 10));
}

#[test]
fn connected_initial_core_promotion_promotes_enclaves_within_quota_and_skips_other_old_core() {
    let mut board = flat_land_board(100);
    let rules = GameRulesConfig {
        initial_core_quota: 10,
        ..GameRulesConfig::default()
    };

    // 本拠地中核 (10, 10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 1;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);
    board.mark_chunk_dirty(10, 10);

    // 飛び地クラスタ: (12, 10) [通常], (13, 10) [第三勢力の有効旧中核履歴あり], (14, 10) [通常], (15, 10) [通常]
    for &(x, y) in &[(12, 10), (13, 10), (14, 10), (15, 10)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_assimilation_ticks(4);
        board.mark_chunk_dirty(x, y);
    }
    let idx_other_old = board.idx(13, 10);
    board.cells[idx_other_old].old_core_faction = 2;
    board.cells[idx_other_old].set_old_core_ttl(5);

    // 橋渡しマス (11, 10) を塗る（残り枠3: 橋渡しで1消費し、連結昇格用に残り2）
    let ev_bridge = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    assert!(board.should_consume_initial_core_for_action(11, 10, 1, ev_bridge, 3));
    let (bridge_cell, consumed) =
        board.apply_evaluated_action_with_rules(11, 10, 1, 1, 1, ev_bridge, true, &rules);
    assert!(consumed);
    assert!(bridge_cell.is_core());

    let promotions = board.collect_connected_initial_core_promotions(11, 10, 1, 2);
    // (12, 10) を昇格 -> (13, 10) は第三勢力旧中核履歴のためスキップしつつ通過 -> (14, 10) を昇格して枠2上限到達
    let promoted_coords: Vec<(u16, u16)> = promotions.iter().map(|&(x, y, _)| (x, y)).collect();
    assert_eq!(promoted_coords, vec![(12, 10), (14, 10)]);
    assert_eq!(promotions[0].2.assimilation_ticks(), 0);
    assert_eq!(promotions[1].2.assimilation_ticks(), 0);

    board.apply_initial_core_promotions_in_place(&promotions, 1);
    assert!(board.cells[board.idx(12, 10)].is_core());
    assert!(!board.cells[board.idx(13, 10)].is_core());
    assert_eq!(board.cells[board.idx(13, 10)].old_core_faction, 2);
    assert!(board.cells[board.idx(14, 10)].is_core());
    // 枠上限のため (15, 10) は非中核のまま
    assert!(!board.cells[board.idx(15, 10)].is_core());
}

#[test]
fn sparse_promotions_skip_islands_and_cross_protected_cells() {
    let mut board = flat_land_board(150);
    for cell in &mut board.cells[..150 * 75] {
        cell.faction_id = 1;
        cell.set_core(true);
    }
    board.cells[149 * 150].faction_id = 1;
    let protected = &mut board.cells[75 * 150];
    protected.faction_id = 1;
    protected.old_core_faction = 2;
    protected.set_old_core_ttl(3);
    for y in (0..150).step_by(50) {
        for x in (0..150).step_by(50) {
            board.mark_chunk_dirty(x, y);
        }
    }
    assert!(board.collect_connected_initial_core_promotions(0, 74, 1, 1).is_empty());
    board.cells[76 * 150].faction_id = 1;
    board.mark_chunk_dirty(0, 76);
    let result = board.collect_connected_initial_core_promotions(0, 74, 1, 1);
    assert_eq!((result[0].0, result[0].1), (0, 76));
}

#[test]
fn connected_initial_core_crosses_existing_cores_without_spending_quota_on_them() {
    let mut board = flat_land_board(100);
    for x in 10..=13 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].set_core(x <= 11);
        board.mark_chunk_dirty(x, 10);
    }

    let promotions = board.collect_connected_initial_core_promotions(10, 10, 1, 1);
    assert_eq!(promotions.len(), 1);
    assert_eq!((promotions[0].0, promotions[0].1), (12, 10));
    assert!(promotions[0].2.is_core());
}

#[test]
fn old_core_reclaim_requires_unexpired_history() {
    for ttl in [0, 1, 2] {
        let mut board = flat_land_board(50);
        let rules = GameRulesConfig {
            old_core_ttl_ticks: ttl,
            ..GameRulesConfig::default()
        };
        for (x, fid) in [(0, 1), (1, 2), (2, 2)] {
            board.cells[x].faction_id = fid;
            board.cells[x].layers = 1;
            board.cells[x].set_core(true);
        }
        let attack = board.evaluate_action(1, 0, 1, ActionMode::Paint, 0).unwrap();
        board.apply_evaluated_action_with_rules(1, 0, 1, 1, 1, attack, false, &rules);
        crate::tick::run_board_tick(&mut board);
        assert_eq!(board.cells[1].assimilation_ticks(), u8::from(ttl == 0));
        let reclaim = board.evaluate_action(1, 0, 2, ActionMode::Paint, 0).unwrap();
        let (cell, consumed) =
            board.apply_evaluated_action_with_rules(1, 0, 2, 2, 2, reclaim, false, &rules);
        assert_eq!(cell.is_core(), ttl == 2);
        assert!(!consumed);
        assert_eq!(cell.assimilation_ticks(), 0);
    }
}

#[test]
fn initial_core_excludes_enemy_captures_and_keeps_old_core_reclaim() {
    let mut board = flat_land_board(100);
    let rules = GameRulesConfig::default();

    // ケースA: 本拠地中核 (10, 10) に隣接する敵中核 (11, 10) および敵非中核 (10, 11)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);
    board.mark_chunk_dirty(10, 10);

    let idx_enemy_core = board.idx(11, 10);
    board.cells[idx_enemy_core].faction_id = 2;
    board.cells[idx_enemy_core].layers = 1;
    board.cells[idx_enemy_core].set_core(true);
    board.mark_chunk_dirty(11, 10);

    let idx_enemy_normal = board.idx(10, 11);
    board.cells[idx_enemy_normal].faction_id = 2;
    board.cells[idx_enemy_normal].layers = 1;
    board.mark_chunk_dirty(10, 11);

    let ev_core = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(ev_core.kind, ActionKind::CaptureEnemyCore);
    assert!(!board.should_consume_initial_core_for_action(11, 10, 1, ev_core, 5));

    let ev_normal = board.evaluate_action(10, 11, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(ev_normal.kind, ActionKind::CaptureEnemyNormal);
    assert!(!board.should_consume_initial_core_for_action(10, 11, 1, ev_normal, 5));
    // initial_core_remaining=true を渡しても敵通常マス奪取は初期中核化・枠消費されないこと
    let (c_enemy_norm, consumed_enemy_norm) =
        board.apply_evaluated_action_with_rules(10, 11, 1, 1, 1, ev_normal, true, &rules);
    assert!(!consumed_enemy_norm);
    assert!(!c_enemy_norm.is_core());

    // ケースB: 自勢力の旧中核復活マス (30, 30) は枠消費なしで中核化し、隣接する非中核 (31, 30) は昇格しない
    let idx_reclaim = board.idx(30, 30);
    board.cells[idx_reclaim].old_core_faction = 1;
    board.cells[idx_reclaim].set_old_core_ttl(4);
    let idx_enc_b = board.idx(31, 30);
    board.cells[idx_enc_b].faction_id = 1;
    board.cells[idx_enc_b].layers = 1;
    board.mark_chunk_dirty(31, 30);
    // 旧中核復活マス (30,30) を塗るための補給線として (32,30) に中核を置く
    let idx_supply_b = board.idx(32, 30);
    board.cells[idx_supply_b].faction_id = 1;
    board.cells[idx_supply_b].layers = 1;
    board.cells[idx_supply_b].set_core(true);
    board.mark_chunk_dirty(32, 30);

    let ev_reclaim = board.evaluate_action(30, 30, 1, ActionMode::Paint, 0).unwrap();
    assert!(!board.should_consume_initial_core_for_action(30, 30, 1, ev_reclaim, 1));
    let (c_reclaim, consumed_reclaim) =
        board.apply_evaluated_action_with_rules(30, 30, 1, 1, 1, ev_reclaim, false, &rules);
    assert!(!consumed_reclaim);
    assert!(c_reclaim.is_core());
    assert!(!board.cells[idx_enc_b].is_core());
}

#[test]
fn paint_colored_applies_custom_color_and_paint_preserves_existing_color_on_reinforce() {
    let mut board = flat_land_board(50);

    // 1. PaintColored で空き地を指定色(33)で塗る（勢力色は5）
    let e1 = board
        .evaluate_action(10, 10, 1, ActionMode::PaintColored, 33)
        .unwrap();
    assert_eq!(e1.kind, ActionKind::ClaimNeutral);
    assert_eq!(e1.custom_color, Some(33));
    let (c1, _) = board.apply_evaluated_action(10, 10, 1, 5, 33, e1, true);
    assert_eq!(c1.faction_id, 1);
    assert_eq!(c1.color_id, 33);
    assert_eq!(c1.layers, 1);

    // 2. 勢力色モード (Paint) で重ね塗りしても既存の指定色(33)が維持される
    let e2 = board
        .evaluate_action(10, 10, 1, ActionMode::Paint, 0)
        .unwrap();
    assert_eq!(e2.kind, ActionKind::Reinforce);
    assert_eq!(e2.custom_color, None);
    let (c2, _) = board.apply_evaluated_action(10, 10, 1, 5, 0, e2, false);
    assert_eq!(c2.layers, 2);
    assert_eq!(c2.color_id, 33);

    // 3. PaintColored で別色(42)を重ね塗りすると指定色(42)へ上書きされる（勢力色5を明示指定した場合も同様）
    let e3 = board
        .evaluate_action(10, 10, 1, ActionMode::PaintColored, 42)
        .unwrap();
    assert_eq!(e3.kind, ActionKind::Reinforce);
    assert_eq!(e3.custom_color, Some(42));
    let (c3, _) = board.apply_evaluated_action(10, 10, 1, 5, 42, e3, false);
    assert_eq!(c3.layers, 3);
    assert_eq!(c3.color_id, 42);

    let e4 = board
        .evaluate_action(10, 10, 1, ActionMode::PaintColored, 5)
        .unwrap();
    let (c4, _) = board.apply_evaluated_action(10, 10, 1, 5, 5, e4, false);
    assert_eq!(c4.layers, 4);
    assert_eq!(c4.color_id, 5);

    // 4. 敵マス奪取も PaintColored では指定色で塗られる
    let enemy_idx = board.idx(11, 10);
    board.cells[enemy_idx].faction_id = 2;
    board.cells[enemy_idx].color_id = 12;
    board.cells[enemy_idx].layers = 1;
    board.mark_chunk_dirty(11, 10);

    let e5 = board
        .evaluate_action(11, 10, 1, ActionMode::PaintColored, 51)
        .unwrap();
    assert_eq!(e5.kind, ActionKind::CaptureEnemyNormal);
    assert_eq!(e5.custom_color, Some(51));
    let (c5, _) = board.apply_evaluated_action(11, 10, 1, 5, 51, e5, false);
    assert_eq!(c5.faction_id, 1);
    assert_eq!(c5.color_id, 51);

    // 5. パレット範囲外のカラーID (256以上) は u8 では表現できないため、最大値 255 は有効
    assert!(board
        .evaluate_action(12, 10, 1, ActionMode::PaintColored, 255)
        .is_ok());
}

#[test]
fn initial_core_quota_preserves_third_faction_old_core_on_direct_paint() {
    let mut board = flat_land_board(50);

    // 自勢力(1)の中核(10,10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);
    board.mark_chunk_dirty(10, 10);

    // 第三勢力(3)の有効な旧中核履歴が残る空き地(11,10)
    let idx_neutral_old = board.idx(11, 10);
    board.cells[idx_neutral_old].old_core_faction = 3;
    board.cells[idx_neutral_old].set_old_core_ttl(6);

    let ev_neutral = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    let consume_neutral = board.should_consume_initial_core_for_action(11, 10, 1, ev_neutral, 10);
    assert!(!consume_neutral);
    let (c_neutral, consumed_neutral) = board.apply_evaluated_action(
        11,
        10,
        1,
        5,
        5,
        ev_neutral,
        consume_neutral,
    );
    assert!(!consumed_neutral);
    assert!(!c_neutral.is_core());
    assert_eq!(c_neutral.old_core_faction, 3);
    assert_eq!(c_neutral.old_core_ttl(), 6);

    // 第三勢力(3)の有効な旧中核履歴が残る非中核敵地(9,10)
    let idx_enemy_old = board.idx(9, 10);
    board.cells[idx_enemy_old].faction_id = 2;
    board.cells[idx_enemy_old].layers = 1;
    board.cells[idx_enemy_old].old_core_faction = 3;
    board.cells[idx_enemy_old].set_old_core_ttl(4);
    board.mark_chunk_dirty(9, 10);

    let ev_enemy = board.evaluate_action(9, 10, 1, ActionMode::Paint, 0).unwrap();
    let consume_enemy = board.should_consume_initial_core_for_action(9, 10, 1, ev_enemy, 10);
    assert!(!consume_enemy);
    let (c_enemy, consumed_enemy) = board.apply_evaluated_action(
        9,
        10,
        1,
        5,
        5,
        ev_enemy,
        consume_enemy,
    );
    assert!(!consumed_enemy);
    assert!(!c_enemy.is_core());
    assert_eq!(c_enemy.old_core_faction, 3);
    assert_eq!(c_enemy.old_core_ttl(), 4);

    // 自勢力(1)自身の旧中核復活(10,11)は枠消費なしで中核化する
    let idx_self_old = board.idx(10, 11);
    board.cells[idx_self_old].old_core_faction = 1;
    board.cells[idx_self_old].set_old_core_ttl(5);
    let ev_self = board.evaluate_action(10, 11, 1, ActionMode::Paint, 0).unwrap();
    let consume_self = board.should_consume_initial_core_for_action(10, 11, 1, ev_self, 10);
    assert!(!consume_self);
    let (c_self, consumed_self) = board.apply_evaluated_action(10, 11, 1, 5, 5, ev_self, false);
    assert!(!consumed_self);
    assert!(c_self.is_core());
    assert_eq!(c_self.old_core_faction, 0);
    assert_eq!(c_self.old_core_ttl(), 0);

    // 期限切れ(ttl == 0)の旧中核履歴が残る空き地(10,9)は通常通り初期中核化する
    let idx_expired = board.idx(10, 9);
    board.cells[idx_expired].old_core_faction = 3;
    board.cells[idx_expired].set_old_core_ttl(0);
    let ev_exp = board.evaluate_action(10, 9, 1, ActionMode::Paint, 0).unwrap();
    let consume_exp = board.should_consume_initial_core_for_action(10, 9, 1, ev_exp, 10);
    assert!(consume_exp);
    let (c_exp, consumed_exp) = board.apply_evaluated_action(
        10,
        9,
        1,
        5,
        5,
        ev_exp,
        consume_exp,
    );
    assert!(consumed_exp);
    assert!(c_exp.is_core());
    assert_eq!(c_exp.old_core_faction, 0);
}

#[test]
fn zero_core_faction_with_existing_territory_can_acquire_initial_core() {
    let mut board = flat_land_board(50);
    // 勢力1が非中核領土(10,10)のみを1マス保有している状態（割譲受領直後や旧中核跡入植直後を想定）
    let idx_noncore = board.idx(10, 10);
    board.cells[idx_noncore].faction_id = 1;
    board.cells[idx_noncore].layers = 1;
    board.mark_chunk_dirty(10, 10);

    // 隣接マス(11,10)の空き地を塗る場合でも中核0であれば初期中核を獲得できること
    let ev_adj = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    assert!(board.should_consume_initial_core_for_action(11, 10, 1, ev_adj, 10));

    // 内陸飛び地マス(30,30)は隣接・海上補給がないため拒否される
    assert_eq!(
        board.evaluate_action(30, 30, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 中核0状態でも敵通常マス(10,11)の奪取は初期中核の対象外であること
    let idx_enemy = board.idx(10, 11);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].layers = 1;
    board.mark_chunk_dirty(10, 11);
    let ev_enemy = board.evaluate_action(10, 11, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(ev_enemy.kind, ActionKind::CaptureEnemyNormal);
    assert!(!board.should_consume_initial_core_for_action(10, 11, 1, ev_enemy, 10));
}

#[test]
fn nearest_core_distance_uses_chebyshev_and_matches_linear_scan() {
    let mut board = flat_land_board(150);
    // y=11..=24 を海にして (10,10) と別チャンク (75,25) を同一海域で結び、海上補給経由の差分更新も検証する
    for y in 11..=24 {
        for x in 0..150 {
            let sea_idx = board.idx(x, y);
            board.cells[sea_idx].terrain = 0;
        }
    }
    // 中核がないときは None
    assert_eq!(board.nearest_core_distance(10, 10, 1), None);

    // チャンク境界 (50, 100) を跨いで中核・非中核を配置
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    board.mark_chunk_dirty(10, 10);

    let non_core = board.idx(40, 40);
    board.cells[non_core].faction_id = 1;
    board.cells[non_core].layers = 1;
    board.mark_chunk_dirty(40, 40);

    // 非中核マスは無視され、チェビシェフ距離 max(|40-10|, |40-10|) = 30
    assert_eq!(board.nearest_core_distance(40, 40, 1), Some(30));
    // 中核自身は 0、斜め隣接は 1
    assert_eq!(board.nearest_core_distance(10, 10, 1), Some(0));
    assert_eq!(board.nearest_core_distance(11, 11, 1), Some(1));

    // 差分更新で別チャンク (75, 25) に中核を追加
    let eval = board.evaluate_action(75, 25, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action(75, 25, 1, 5, 5, eval, true);
    // (65, 35) からのチェビシェフ距離は max(10, 10) = 10
    assert_eq!(board.nearest_core_distance(65, 35, 1), Some(10));

    // 線形走査と一致することを複数座標で確認
    for &(tx, ty) in &[(0usize, 0usize), (40, 40), (65, 35), (110, 110), (75, 25)] {
        let linear = (0..board.width)
            .flat_map(|y| (0..board.width).map(move |x| (x, y)))
            .filter_map(|(x, y)| {
                let c = board.cells[board.idx(x, y)];
                if c.is_land() && c.faction_id == 1 && c.is_core() {
                    Some(x.abs_diff(tx).max(y.abs_diff(ty)))
                } else {
                    None
                }
            })
            .min();
        assert_eq!(board.nearest_core_distance(tx, ty, 1), linear);
    }
}

#[test]
fn core_distance_penalty_applies_beyond_threshold_including_enclave() {
    let mut board = flat_land_board(150);
    // (10, 10) に中核、そこから (10, 10)〜(55, 10) まで自勢力領土を連結させる
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    for x in 11..=54 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
    }
    for cx in [0usize, 50usize] {
        board.mark_chunk_dirty(cx, 10);
    }

    // 1. しきい値 15 以内（(25, 11): 中核チェビシェフ距離 15、自勢力に隣接）→ 1 AP
    let within = board.evaluate_action(25, 11, 1, ActionMode::Paint, 0).unwrap();
    assert!(!within.is_enclave);
    assert_eq!(within.cost, 1);

    // 2. 距離 25（(35, 11): 超過 10、ceil(10/10)=1ステップ → 1 + 1 = 2 AP）
    let dist25 = board.evaluate_action(35, 11, 1, ActionMode::Paint, 0).unwrap();
    assert!(!dist25.is_enclave);
    assert_eq!(dist25.cost, 2);

    // 3. 距離 45（(55, 10): 超過 30、ceil(30/10)=3ステップ → 1 + 3 = 4 AP）
    let dist45 = board.evaluate_action(55, 10, 1, ActionMode::Paint, 0).unwrap();
    assert!(!dist45.is_enclave);
    assert_eq!(dist45.cost, 4);

    // 4. 遠方の自勢力マス (54, 10) への重ね塗りは中核距離ペナルティ対象外（1 AP）
    let reinforce_far = board.evaluate_action(54, 10, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(reinforce_far.kind, ActionKind::Reinforce);
    assert_eq!(reinforce_far.cost, 1);

    // 5. 遠方の敵通常マス (55, 11)（1層・自勢力に隣接）の奪取にも中核距離ペナルティ適用（1 + 3 = 4 AP）
    let enemy_idx = board.idx(55, 11);
    board.cells[enemy_idx].faction_id = 2;
    board.cells[enemy_idx].layers = 1;
    let cap_far = board.evaluate_action(55, 11, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(cap_far.kind, ActionKind::CaptureEnemyNormal);
    assert!(!cap_far.is_enclave);
    assert_eq!(cap_far.cost, 4);

    // 6. 内陸非隣接の飛び地 (75, 10) は海上補給がないため拒否される
    assert_eq!(
        board.evaluate_action(75, 10, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 7. core_distance_rate = 0.0 で無効化すると通常通り 1 AP（ただし内陸飛び地は引き続き拒否）
    let disabled_cfg = CostConfig {
        core_distance_rate: 0.0,
        ..CostConfig::default()
    };
    let dist45_disabled = board
        .evaluate_action_with_config(55, 10, 1, ActionMode::Paint, 0, &disabled_cfg)
        .unwrap();
    assert_eq!(dist45_disabled.cost, 1);
    assert_eq!(
        board.evaluate_action_with_config(75, 10, 1, ActionMode::Paint, 0, &disabled_cfg),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 8. 適用開始閾値10・ステップ5・コスト増加数1のとき、距離10=1AP、距離11〜15=2AP、距離16=3AP、3層敵地距離11=4AP
    let step_cfg = CostConfig {
        claim_cost: 1,
        core_distance_threshold: 10,
        core_distance_step: 5,
        core_distance_rate: 1.0,
        ..CostConfig::default()
    };
    assert_eq!(
        board
            .evaluate_action_with_config(20, 11, 1, ActionMode::Paint, 0, &step_cfg)
            .unwrap()
            .cost,
        1
    );
    assert_eq!(
        board
            .evaluate_action_with_config(21, 11, 1, ActionMode::Paint, 0, &step_cfg)
            .unwrap()
            .cost,
        2
    );
    assert_eq!(
        board
            .evaluate_action_with_config(25, 11, 1, ActionMode::Paint, 0, &step_cfg)
            .unwrap()
            .cost,
        2
    );
    assert_eq!(
        board
            .evaluate_action_with_config(26, 11, 1, ActionMode::Paint, 0, &step_cfg)
            .unwrap()
            .cost,
        3
    );
    let enemy3_idx = board.idx(21, 9);
    board.cells[enemy3_idx].faction_id = 2;
    board.cells[enemy3_idx].layers = 3;
    assert_eq!(
        board
            .evaluate_action_with_config(21, 9, 1, ActionMode::Paint, 0, &step_cfg)
            .unwrap()
            .cost,
        4
    );
}

#[test]
fn enemy_capture_requires_adjacent_own_cell_but_allows_via_enclave_claim() {
    let mut board = flat_land_board(50);

    // 勢力1の初期領土 (5, 5)（中核）
    let idx_f1 = board.idx(5, 5);
    board.cells[idx_f1].faction_id = 1;
    board.cells[idx_f1].layers = 1;
    board.cells[idx_f1].set_core(true);
    board.mark_chunk_dirty(5, 5);

    // 遠くの勢力2領土: (20, 20) 通常マス、(21, 20) 中核マス
    let idx_e_norm = board.idx(20, 20);
    board.cells[idx_e_norm].faction_id = 2;
    board.cells[idx_e_norm].layers = 1;
    let idx_e_core = board.idx(21, 20);
    board.cells[idx_e_core].faction_id = 2;
    board.cells[idx_e_core].layers = 1;
    board.cells[idx_e_core].set_core(true);

    // 非隣接時は通常マス・中核マスともに奪取不可（Paint / PaintColored 両方）
    assert_eq!(
        board.evaluate_action(20, 20, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );
    assert_eq!(
        board.evaluate_action(21, 20, 1, ActionMode::PaintColored, 12),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 内陸非隣接の空き地 (19, 19) は飛び地塗りで拒否される
    assert_eq!(
        board.evaluate_action(19, 19, 1, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );
    // 既存の孤立した自勢力マス (19, 19) だけでは補給がないため奪取不可
    let idx_f1_bridge = board.idx(19, 19);
    board.cells[idx_f1_bridge].faction_id = 1;
    board.cells[idx_f1_bridge].layers = 1;
    board.mark_chunk_dirty(19, 19);
    assert_eq!(
        board.evaluate_action(20, 20, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 補給の通った自勢力マス (18, 19) を中核にすると、(19, 19) 経由で (20, 20) を奪取可能
    let idx_f1_core = board.idx(18, 19);
    board.cells[idx_f1_core].faction_id = 1;
    board.cells[idx_f1_core].layers = 1;
    board.cells[idx_f1_core].set_core(true);
    board.mark_chunk_dirty(18, 19);

    let cap_norm = board.evaluate_action(20, 20, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(cap_norm.kind, ActionKind::CaptureEnemyNormal);
    assert!(!cap_norm.is_enclave);
    // 一方、まだ隣接していない (21, 20) は引き続き拒否される
    assert_eq!(
        board.evaluate_action(21, 20, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );
}

#[test]
fn auto_paint_ap_mode_pct_normalization_and_budget_work() {
    assert_eq!(AutoPaintApMode::from_db("ratio"), AutoPaintApMode::Ratio);
    assert_eq!(AutoPaintApMode::from_db("reserve"), AutoPaintApMode::Reserve);
    assert_eq!(AutoPaintApMode::from_db("unknown"), AutoPaintApMode::Ratio);
    assert_eq!(AutoPaintApMode::Ratio.as_str(), "ratio");
    assert_eq!(AutoPaintApMode::Reserve.as_str(), "reserve");

    assert!(is_valid_auto_paint_pct(25));
    assert!(is_valid_auto_paint_pct(50));
    assert!(is_valid_auto_paint_pct(75));
    assert!(is_valid_auto_paint_pct(100));
    assert!(!is_valid_auto_paint_pct(0));
    assert!(!is_valid_auto_paint_pct(30));
    assert!(!is_valid_auto_paint_pct(80));

    for (raw, expected) in [
        (0, 25),
        (1, 25),
        (25, 25),
        (37, 25),
        (38, 50),
        (50, 50),
        (62, 50),
        (63, 75),
        (75, 75),
        (87, 75),
        (88, 100),
        (100, 100),
        (120, 100),
    ] {
        assert_eq!(normalize_auto_paint_pct(raw), expected, "raw={}", raw);
    }

    // Ratio モード
    assert_eq!(compute_auto_paint_budget(100, AutoPaintApMode::Ratio, 25, 50), 25);
    assert_eq!(compute_auto_paint_budget(100, AutoPaintApMode::Ratio, 50, 50), 50);
    assert_eq!(compute_auto_paint_budget(100, AutoPaintApMode::Ratio, 75, 50), 75);
    assert_eq!(compute_auto_paint_budget(100, AutoPaintApMode::Ratio, 100, 50), 100);
    assert_eq!(compute_auto_paint_budget(5, AutoPaintApMode::Ratio, 25, 0), 1);
    assert_eq!(compute_auto_paint_budget(3, AutoPaintApMode::Ratio, 25, 0), 0);
    assert_eq!(compute_auto_paint_budget(-5, AutoPaintApMode::Ratio, 100, 0), 0);

    // Reserve モード
    assert_eq!(compute_auto_paint_budget(80, AutoPaintApMode::Reserve, 50, 50), 30);
    assert_eq!(compute_auto_paint_budget(50, AutoPaintApMode::Reserve, 50, 50), 0);
    assert_eq!(compute_auto_paint_budget(30, AutoPaintApMode::Reserve, 50, 50), 0);
    assert_eq!(compute_auto_paint_budget(30, AutoPaintApMode::Reserve, 50, 0), 30);
    assert_eq!(compute_auto_paint_budget(30, AutoPaintApMode::Reserve, 50, -10), 30);
    assert_eq!(compute_auto_paint_budget(-5, AutoPaintApMode::Reserve, 50, 0), 0);
}

#[test]
fn is_within_core_distance_distinguishes_no_cores_from_beyond_threshold() {
    let mut board = flat_land_board(200);
    // 1. 中核 0 個の勢力は距離制限判定で true を返す
    assert!(board.is_within_core_distance(150, 150, 1, 10));

    // 2. (10, 10) に中核を配置すると、閾値 10 以内は true、複数チャンク先の (150, 150) は false
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 2;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    board.mark_chunk_dirty(10, 10);

    assert!(board.is_within_core_distance(20, 20, 1, 10));
    assert!(!board.is_within_core_distance(21, 10, 1, 10));
    assert!(!board.is_within_core_distance(150, 150, 1, 10));
}

#[test]
fn auto_paint_targets_dedups_duplicate_rects_keeping_last_occurrence_frontmost() {
    let mut targets = AutoPaintTargets {
        alliance_support: None,
        rects: vec![
            AutoPaintRect {
                x1: 5,
                y1: 5,
                x2: 1,
                y2: 1,
                color_id: Some(1),
            },
            AutoPaintRect {
                x1: 3,
                y1: 3,
                x2: 7,
                y2: 7,
                color_id: Some(2),
            },
            AutoPaintRect {
                x1: 1,
                y1: 1,
                x2: 5,
                y2: 5,
                color_id: Some(3),
            },
        ],
        cells: vec![],
    };
    targets.normalize_and_validate(20, 20).unwrap();
    assert_eq!(
        targets.rects,
        vec![
            AutoPaintRect {
                x1: 3,
                y1: 3,
                x2: 7,
                y2: 7,
                color_id: Some(2),
            },
            AutoPaintRect {
                x1: 1,
                y1: 1,
                x2: 5,
                y2: 5,
                color_id: Some(3),
            },
        ]
    );
}

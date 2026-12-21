use super::*;
use std::collections::{HashSet, VecDeque};

fn flat_land_board(size: usize) -> Board {
    Board::from_terrain(size, size, &vec![1u8; size * size])
}

#[test]
fn coastal_index_includes_land_across_chunk_boundary() {
    let mut terrain = vec![1; 100 * 100];
    terrain[50] = 0;
    let board = Board::from_terrain(100, 100, &terrain);
    let topo = board.get_or_build_terrain_topology();
    assert_eq!(topo.coastal_regions[0], vec![topo.sea_region_id[50]]);
    assert_eq!(topo.coastal_regions[1], topo.coastal_regions[0]);
    assert!(topo.coastal_regions[2].is_empty());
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
    assert_eq!(board.evaluate_action(81,1,1,ActionMode::Paint,0).unwrap().support_owner, None);
    assert!(board.evaluate_action(80,1,1,ActionMode::Recolor,3).is_err());
}

#[test]
fn cell_size_is_exactly_8_bytes() {
    assert_eq!(std::mem::size_of::<Cell>(), 8);
    assert_eq!(CHUNK_BYTE_LEN, 20_000);
}

#[test]
fn flags_bit_packing_works() {
    let mut c = Cell::default();
    c.set_core(true);
    c.set_assimilation_ticks(6);
    c.set_old_core_ttl(12);
    assert!(c.is_core());
    assert_eq!(c.assimilation_ticks(), 6);
    assert_eq!(c.old_core_ttl(), 12);

    c.set_core(false);
    assert!(!c.is_core());
    assert_eq!(c.assimilation_ticks(), 6);
    assert_eq!(c.old_core_ttl(), 12);
}

#[test]
fn cell_7bit_assimilation_and_old_core_ttl_pack_independently() {
    for v in [0u8, 1, 15, 16, 32, 64, 99, 100, 127] {
        for w in [0u8, 15, 16, 100, 127] {
            let mut c = Cell::default();
            c.terrain = 1;
            c.set_core(true);
            c.set_assimilation_ticks(v);
            c.set_old_core_ttl(w);
            assert_eq!(c.assimilation_ticks(), v);
            assert_eq!(c.old_core_ttl(), w);
            assert!(c.is_land());
            assert!(c.is_core());
            let rt = Cell::from_le_bytes(c.to_le_bytes());
            assert_eq!(rt, c);
        }
    }
    let mut c = Cell::default();
    c.set_assimilation_ticks(200);
    c.set_old_core_ttl(255);
    assert_eq!(c.assimilation_ticks(), 127);
    assert_eq!(c.old_core_ttl(), 127);
    assert!(!c.is_land());
    assert!(!c.is_core());
}

#[test]
fn game_rules_validate_accepts_100_ticks_and_rejects_101() {
    let mut r = GameRulesConfig::default();
    r.assimilation_required_ticks = 100;
    r.old_core_ttl_ticks = 100;
    assert!(r.validate().is_ok());
    r.assimilation_required_ticks = 101;
    assert!(r.validate().is_err());
    r.assimilation_required_ticks = 100;
    r.old_core_ttl_ticks = 101;
    assert!(r.validate().is_err());
}

#[test]
fn chunk_extract_and_load_roundtrip() {
    let mut b1 = flat_land_board(250);
    let idx = b1.idx(134, 217);
    b1.cells[idx].faction_id = 12;
    b1.cells[idx].color_id = 33;
    b1.cells[idx].layers = 7;
    b1.cells[idx].set_core(true);
    b1.cells[idx].old_core_faction = 9;
    b1.cells[idx].set_old_core_ttl(10);

    let cid = b1.chunk_id(134, 217);
    let blob = b1.extract_chunk_bytes(cid);

    let mut b2 = flat_land_board(250);
    b2.load_chunk_bytes(cid, &blob).unwrap();
    assert_eq!(b2.cells[idx], b1.cells[idx]);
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
fn cost_config_validate_rejects_u16_overflow() {
    assert!(CostConfig::default().validate().is_ok());
    let extreme = CostConfig {
        claim_cost: 50,
        reinforce_cost: 50,
        enemy_normal_multiplier: 50.0,
        enemy_core_multiplier: 50.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..CostConfig::default()
    };
    assert!(extreme.validate().is_err());

    let invalid_core_threshold = CostConfig {
        core_distance_threshold: 501,
        ..CostConfig::default()
    };
    assert!(invalid_core_threshold.validate().is_err());

    let invalid_core_step = CostConfig {
        core_distance_step: 0,
        ..CostConfig::default()
    };
    assert!(invalid_core_step.validate().is_err());

    let invalid_core_rate = CostConfig {
        core_distance_rate: -0.1,
        ..CostConfig::default()
    };
    assert!(invalid_core_rate.validate().is_err());

    let fractional_core_rate = CostConfig {
        core_distance_rate: 0.5,
        ..CostConfig::default()
    };
    assert!(fractional_core_rate.validate().is_err());

    let core_overflow = CostConfig {
        claim_cost: 50,
        enemy_core_multiplier: 12.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..CostConfig::default()
    };
    assert!(core_overflow.validate().is_err());

    // 100層×敵倍率と中核距離加算APの合計が u16 以内であれば許可される
    let valid_high_mult = CostConfig {
        claim_cost: 1,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 13.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1.0,
        ..CostConfig::default()
    };
    assert!(valid_high_mult.validate().is_ok());

    // 100層×敵倍率と中核距離加算APの合計が u16 上限を超える場合は拒否する
    let over_max_layers_mult = CostConfig {
        claim_cost: 50,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 14.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1.0,
        ..CostConfig::default()
    };
    assert!(over_max_layers_mult.validate().is_err());

    // 直接加算方式では空き地塗り単独（海越え最大 50 + 1,998×10 = 20,030 AP）は u16 上限内に収まる
    let claim_core_within = CostConfig {
        claim_cost: 50,
        enemy_normal_multiplier: 0.1,
        enemy_core_multiplier: 0.1,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..CostConfig::default()
    };
    assert!(claim_core_within.validate().is_ok());

    // 旧上限（999マス: 55,000 + 9,990 = 64,990 <= 65,535）は通るが、海越え上限（1,998マス: 55,000 + 19,980 = 74,980 > 65,535）では拒否される境界
    let overseas_overflow = CostConfig {
        claim_cost: 50,
        enemy_core_multiplier: 11.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..CostConfig::default()
    };
    assert!(overseas_overflow.validate().is_err());
    assert!(overseas_overflow.validate_legacy_persisted().is_ok());
}

#[test]
fn game_rules_config_validate_requires_at_least_one_initial_core_quota() {
    let def = GameRulesConfig::default();
    assert_eq!(def.initial_core_quota, 100);
    assert_eq!(def.max_ticks, crate::season::SeasonSchedule::from_rules(def).max_ticks(1));
    assert!(def.validate().is_ok());

    let max_layers_ok = GameRulesConfig {
        max_layers: MAX_LAYERS_LIMIT,
        ..GameRulesConfig::default()
    };
    assert!(max_layers_ok.validate().is_ok());

    let max_layers_zero = GameRulesConfig {
        max_layers: 0,
        ..GameRulesConfig::default()
    };
    assert!(max_layers_zero.validate().is_err());

    let max_layers_over = GameRulesConfig {
        max_layers: MAX_LAYERS_LIMIT + 1,
        ..GameRulesConfig::default()
    };
    assert!(max_layers_over.validate().is_err());

    let zero_quota = GameRulesConfig {
        initial_core_quota: 0,
        ..GameRulesConfig::default()
    };
    assert!(zero_quota.validate().is_err());

    let min_quota = GameRulesConfig {
        initial_core_quota: 1,
        ..GameRulesConfig::default()
    };
    assert!(min_quota.validate().is_ok());

    let max_quota = GameRulesConfig {
        initial_core_quota: 1000,
        ..GameRulesConfig::default()
    };
    assert!(max_quota.validate().is_ok());

    let over_quota = GameRulesConfig {
        initial_core_quota: 1001,
        ..GameRulesConfig::default()
    };
    assert!(over_quota.validate().is_err());

    let max_ticks_ok = GameRulesConfig {
        max_ticks: 100_000,
        ..GameRulesConfig::default()
    };
    assert!(max_ticks_ok.validate().is_ok());

    let max_ticks_over = GameRulesConfig {
        max_ticks: 100_001,
        ..GameRulesConfig::default()
    };
    assert!(max_ticks_over.validate().is_err());

    // 色変更レート制限関連のデフォルト・境界値
    assert_eq!(def.paint_max_per_sec, DEFAULT_PAINT_MAX_PER_SEC);
    assert_eq!(def.paint_burst, DEFAULT_PAINT_BURST);
    assert_eq!(def.recolor_max_per_sec, DEFAULT_RECOLOR_MAX_PER_SEC);
    assert_eq!(def.recolor_burst, DEFAULT_RECOLOR_BURST);
    assert_eq!(def.recolor_penalty_threshold, DEFAULT_RECOLOR_PENALTY_THRESHOLD);
    assert_eq!(
        def.recolor_penalty_window_minutes,
        DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES
    );
    assert_eq!(
        def.recolor_global_max_per_sec,
        DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC
    );

    let incomplete_json = r#"{
        "max_layers": 10,
        "initial_core_quota": 500,
        "assimilation_required_ticks": 10,
        "old_core_ttl_ticks": 10
    }"#;
    assert!(serde_json::from_str::<GameRulesConfig>(incomplete_json).is_err());

    for valid in [
        GameRulesConfig {
            paint_max_per_sec: 1,
            paint_burst: 1,
            recolor_max_per_sec: 1,
            recolor_burst: 1,
            recolor_penalty_threshold: 0,
            recolor_penalty_window_minutes: 1,
            recolor_global_max_per_sec: 0,
            ..def
        },
        GameRulesConfig {
            paint_max_per_sec: MAX_ACTION_RATE_LIMIT,
            paint_burst: MAX_ACTION_RATE_LIMIT,
            recolor_max_per_sec: MAX_ACTION_RATE_LIMIT,
            recolor_burst: MAX_ACTION_RATE_LIMIT,
            recolor_penalty_threshold: 100_000,
            recolor_penalty_window_minutes: 1440,
            recolor_global_max_per_sec: 1000,
            protectorate_suzerain_rank_limit: 1000,
            ..def
        },
        GameRulesConfig {
            protectorate_suzerain_rank_limit: 0,
            ..def
        },
        GameRulesConfig {
            protectorate_suzerain_rank_limit: 5,
            ..def
        },
    ] {
        assert!(valid.validate().is_ok());
    }
    for invalid in [
        GameRulesConfig {
            paint_max_per_sec: 0,
            ..def
        },
        GameRulesConfig {
            paint_max_per_sec: MAX_ACTION_RATE_LIMIT + 1,
            ..def
        },
        GameRulesConfig {
            paint_burst: 0,
            ..def
        },
        GameRulesConfig {
            paint_burst: MAX_ACTION_RATE_LIMIT + 1,
            ..def
        },
        GameRulesConfig {
            recolor_max_per_sec: 0,
            ..def
        },
        GameRulesConfig {
            recolor_max_per_sec: MAX_ACTION_RATE_LIMIT + 1,
            ..def
        },
        GameRulesConfig {
            recolor_burst: 0,
            ..def
        },
        GameRulesConfig {
            recolor_burst: MAX_ACTION_RATE_LIMIT + 1,
            ..def
        },
        GameRulesConfig {
            recolor_penalty_threshold: 100_001,
            ..def
        },
        GameRulesConfig {
            recolor_penalty_window_minutes: 0,
            ..def
        },
        GameRulesConfig {
            recolor_penalty_window_minutes: 1441,
            ..def
        },
        GameRulesConfig {
            recolor_global_max_per_sec: 1001,
            ..def
        },
        GameRulesConfig {
            protectorate_suzerain_rank_limit: 1001,
            ..def
        },
    ] {
        assert!(invalid.validate().is_err());
    }
}

#[test]
fn faction_color_diffs_preserve_custom_and_foreign_colors() {
    let mut board = Board::from_terrain(100, 100, &vec![1; 10000]);
    for (i, fid, color) in [(0, 1, 4), (1, 1, 3), (2, 2, 4), (9999, 1, 4)] {
        board.cells[i].faction_id = fid;
        board.cells[i].color_id = color;
    }
    board.mark_chunk_dirty(0, 0);
    board.mark_chunk_dirty(99, 99);
    let diffs = board.faction_color_diffs(1, 4, 7);
    assert_eq!(diffs.iter().map(|&(x,y,c)| (x,y,c.color_id)).collect::<Vec<_>>(),
        [(0,0,7), (99,99,7)]);
}

#[test]
fn has_other_core_and_territory_match_linear_scan_across_incremental_and_dirty_rebuild() {
    let linear_other_core = |b: &Board, fid: u16, ex: usize, ey: usize| {
        if fid == 0 {
            return false;
        }
        let ex_idx = b.idx(ex, ey);
        b.cells
            .iter()
            .enumerate()
            .any(|(i, c)| i != ex_idx && c.is_land() && c.faction_id == fid && c.is_core())
    };
    let linear_other_territory = |b: &Board, fid: u16, ex: usize, ey: usize| {
        if fid == 0 {
            return false;
        }
        let ex_idx = b.idx(ex, ey);
        b.cells
            .iter()
            .enumerate()
            .any(|(i, c)| i != ex_idx && c.is_land() && c.faction_id == fid)
    };
    let assert_matches_linear = |b: &Board| {
        for fid in [0u16, 1, 2, 3] {
            for (ex, ey) in [(10, 10), (11, 10), (70, 70), (0, 0)] {
                assert_eq!(
                    b.has_other_core_cell(fid, ex, ey),
                    linear_other_core(b, fid, ex, ey),
                    "has_other_core_cell mismatch for fid={} at ({}, {})",
                    fid,
                    ex,
                    ey
                );
                assert_eq!(
                    b.has_other_territory_cell(fid, ex, ey),
                    linear_other_territory(b, fid, ex, ey),
                    "has_other_territory_cell mismatch for fid={} at ({}, {})",
                    fid,
                    ex,
                    ey
                );
            }
        }
    };

    let mut board = flat_land_board(100);
    // (10,10) 周辺と (70,70) を同一海域で結び、海上補給付き別チャンクへの差分更新を検証する
    for y in 11..=69 {
        for x in 0..100 {
            let sea_idx = board.idx(x, y);
            board.cells[sea_idx].terrain = 0;
        }
    }
    let rules = GameRulesConfig::default();

    // A. 差分更新: 初期中核・通常塗り・別チャンク初期中核・敵中核奪取
    let e1 = board.evaluate_action(10, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(10, 10, 1, 1, 1, e1, true, &rules);
    assert_matches_linear(&board);

    let e2 = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(11, 10, 1, 1, 1, e2, false, &rules);
    assert_matches_linear(&board);

    let e3 = board.evaluate_action(70, 70, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(70, 70, 1, 1, 1, e3, true, &rules);
    assert_matches_linear(&board);

    // 勢力2が隣接空き地 (9,10) を確保した上で、勢力1の中核(10,10)を上書き奪取する
    let e_adj2 = board.evaluate_action(9, 10, 2, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(9, 10, 2, 2, 1, e_adj2, true, &rules);
    assert_matches_linear(&board);

    let e4 = board.evaluate_action(10, 10, 2, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(10, 10, 2, 2, 1, e4, true, &rules);
    assert_matches_linear(&board);

    // B. ダーティチャンク再構築: セル直変更＋mark_chunk_dirty 後に O(1) 判定が再同期されること
    let idx_promo = board.idx(11, 10);
    board.cells[idx_promo].set_core(true);
    board.mark_chunk_dirty(11, 10);

    let idx_clear = board.idx(70, 70);
    board.cells[idx_clear].faction_id = 0;
    board.cells[idx_clear].layers = 0;
    board.cells[idx_clear].set_core(false);
    board.mark_chunk_dirty(70, 70);

    assert_matches_linear(&board);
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
    // 既存の孤立した自勢力マス (19, 19) があれば、斜め隣接の (20, 20) は奪取可能
    let idx_f1_bridge = board.idx(19, 19);
    board.cells[idx_f1_bridge].faction_id = 1;
    board.cells[idx_f1_bridge].layers = 1;
    board.mark_chunk_dirty(19, 19);

    // 非中核の自勢力マス (19, 19) と斜め隣接になった (20, 20) は奪取可能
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
fn overseas_coastal_capture_uses_port_core_plus_sea_distance_with_min_tiebreak() {
    // 60x60 盤面: 全体を海にし、以下の陸地を配置
    // - 敵島(対象 T=(20, 20)): 勢力2の沿岸 (20, 20) と内陸 (21, 20)
    // - T の近くに勢力1の中核 C1=(22, 20) がある別島（ただし海に面さない内陸中核にするため (21..=23, 19..=21) を陸にし、勢力1は内陸 (22, 20) のみ所有）
    // - 自勢力1の同一海域沿岸 P=(10, 20)（T から距離 10）
    // - P に最寄りの中核 C2=(2, 20)（P から距離 8）
    // 期待: T の最寄り中核 C1 との直線距離(2)ではなく、P 経由の合計距離 dist(C2, P) + dist(P, T) = 8 + 10 = 18 が使われる
    let mut board = flat_land_board(50);
    for c in &mut board.cells {
        c.terrain = 0;
    }
    // 敵島＋C1 島: (20..=24, 18..=22)
    for y in 18..=22 {
        for x in 20..=24 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    // 本土: (1..=10, 18..=22)
    for y in 18..=22 {
        for x in 1..=10 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    // 勢力2の沿岸対象 T=(20, 20)
    let idx_t = board.idx(20, 20);
    board.cells[idx_t].faction_id = 2;
    board.cells[idx_t].layers = 1;

    // 勢力1の内陸中核 C1=(22, 20)（T から直線距離 2 だが非沿岸かつ T に非隣接）
    let idx_c1 = board.idx(22, 20);
    board.cells[idx_c1].faction_id = 1;
    board.cells[idx_c1].layers = 1;
    board.cells[idx_c1].set_core(true);

    // 勢力1の同一海域沿岸 P=(10, 20)（非中核）と中核 C2=(2, 20) を陸続きに連結する
    for x in 3..=10 {
        let idx = board.idx(x, 20);
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
    }
    let idx_c2 = board.idx(2, 20);
    board.cells[idx_c2].faction_id = 1;
    board.cells[idx_c2].layers = 1;
    board.cells[idx_c2].set_core(true);

    board.mark_chunk_dirty(20, 20);
    board.mark_chunk_dirty(10, 20);
    board.mark_chunk_dirty(2, 20);

    // threshold=10, step=5, rate=1:
    // dist = 8 + 10 = 18 -> excess = 8 -> ceil(8/5) = 2 -> added_ap = 2 -> cost = 1 + 2 = 3
    let cfg = CostConfig {
        claim_cost: 1,
        enemy_normal_multiplier: 1.0,
        core_distance_threshold: 10,
        core_distance_step: 5,
        core_distance_rate: 1.0,
        ..CostConfig::default()
    };
    let ev = board
        .evaluate_action_with_config(20, 20, 1, ActionMode::Paint, 0, &cfg)
        .unwrap();
    assert_eq!(ev.kind, ActionKind::CaptureEnemyNormal);
    assert!(ev.is_enclave);
    assert_eq!(ev.cost, 3);

    // 非隣接の空き地沿岸 (20, 19) は従来通り対象マス最寄り中核 C1=(22, 20) からの距離 2（<= threshold 10）で追加コスト 0
    let ev_neutral = board
        .evaluate_action_with_config(20, 19, 1, ActionMode::Paint, 0, &cfg)
        .unwrap();
    assert_eq!(ev_neutral.kind, ActionKind::ClaimNeutral);
    assert_eq!(ev_neutral.cost, 1);

    // 同率最短の自領土沿岸 P2=(10, 30)（T=(20,20) からチェビシェフ距離 10 で同率）を追加し、
    // P2 自身を中核化すると dist(C, P2) = 0 -> 合計距離 10（<= threshold 10）で追加コスト 0 に改善される
    let idx_p2 = board.idx(10, 30);
    board.cells[idx_p2].terrain = 1;
    board.cells[idx_p2].faction_id = 1;
    board.cells[idx_p2].layers = 1;
    board.cells[idx_p2].set_core(true);
    board.clear_terrain_topology();
    board.mark_chunk_dirty(10, 30);

    let ev_tie = board
        .evaluate_action_with_config(20, 20, 1, ActionMode::Paint, 0, &cfg)
        .unwrap();
    assert_eq!(ev_tie.cost, 1);
}

#[test]
fn overseas_coastal_capture_allows_same_sea_and_rejects_other_sea_or_inland() {
    // 50x50 の盤面: 全体を海にし、本土(x=1..=4, y=1..=4)、島A(x=10..=13, y=1..=4)、
    // および内海(x=15..=17, y=15..=17)に囲まれた別島B(x=16, y=16)を配置する
    let mut board = flat_land_board(50);
    for c in &mut board.cells {
        c.terrain = 0;
    }
    // 本土: (1..=4, 1..=4)
    for y in 1..=4 {
        for x in 1..=4 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    // 島A: (10..=13, 1..=4)（本土と同じ外海に面する）
    for y in 1..=4 {
        for x in 10..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    // 陸の壁で囲まれた内海 (15..=18, 15..=18) の外周を陸地 (14..=19, 14..=19) にして外海と遮断
    for y in 14..=19 {
        for x in 14..=19 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    for y in 15..=18 {
        for x in 15..=18 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 0;
        }
    }
    // 内海の中の島 (16, 16)
    let idx_inland_island = board.idx(16, 16);
    board.cells[idx_inland_island].terrain = 1;

    // 勢力1: まず内陸マス (2, 2) のみ保有（沿岸なし）
    let idx_f1_inland = board.idx(2, 2);
    board.cells[idx_f1_inland].faction_id = 1;
    board.cells[idx_f1_inland].layers = 1;
    board.cells[idx_f1_inland].set_core(true);

    // 勢力2: 島Aの沿岸 (10, 2) 通常、(10, 3) 中核、島Aの内陸 (11, 2) 通常、内海島 (16, 16) 通常
    for (x, y, is_core) in [(10, 2, false), (10, 3, true), (11, 2, false), (16, 16, false)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
    }
    board.mark_chunk_dirty(2, 2);
    board.mark_chunk_dirty(10, 2);
    board.mark_chunk_dirty(16, 16);

    // 勢力1に沿岸領土がない状態では島Aの沿岸も奪取不可
    assert_eq!(
        board.evaluate_action(10, 2, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 勢力1に外海沿岸マス (4, 2) を追加（非中核でも任意沿岸として有効）
    let idx_f1_coast = board.idx(4, 2);
    board.cells[idx_f1_coast].faction_id = 1;
    board.cells[idx_f1_coast].layers = 1;
    board.mark_chunk_dirty(4, 2);

    // 同一海域の沿岸同士: 島Aの沿岸 (10, 2) 通常・(10, 3) 中核を飛び地として奪取可能
    let cap_coast = board.evaluate_action(10, 2, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(cap_coast.kind, ActionKind::CaptureEnemyNormal);
    assert!(cap_coast.is_enclave);

    let cap_coast_core = board.evaluate_action(10, 3, 1, ActionMode::Paint, 0).unwrap();
    assert_eq!(cap_coast_core.kind, ActionKind::CaptureEnemyCore);
    assert!(cap_coast_core.is_enclave);

    // 島Aの内陸マス (11, 2) は海に4近傍で接していないため奪取不可
    assert_eq!(
        board.evaluate_action(11, 2, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 別海域（内海）の島 (16, 16) は奪取不可
    assert_eq!(
        board.evaluate_action(16, 16, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );
}

#[test]
fn normalize_spans_merges_and_validates_bounds() {
    let merged = normalize_and_validate_spans(&[[5, 12, 10], [5, 13, 15], [3, 2, 4], [3, 3, 5]], 50, 50).unwrap();
    assert_eq!(merged, vec![[3, 2, 5], [5, 10, 15]]);
    assert!(normalize_and_validate_spans(&[[50, 0, 1]], 50, 50).is_err());
    assert!(normalize_and_validate_spans(&[[0, 10, 50]], 50, 50).is_err());
}

#[test]
fn collect_cession_diffs_preserves_layers_demotes_cores_and_filters_old_core_history() {
    let mut board = flat_land_board(50);
    // 勢力1 -> 勢力2 への割譲をテスト
    // (10,10): 中核3層・第三勢力(9)の旧中核履歴あり -> 中核割譲なので非中核化＋旧中核履歴消去
    // (11,10): 通常2層・第三勢力(9)の有効な旧中核履歴(ttl=6) -> 保持される
    // (12,10): 通常1層・割譲先(2)自身の旧中核履歴(ttl=5) -> 割譲は常に非中核のため消去
    // (13,10): 通常1層・割譲元(1)自身の旧中核履歴(ttl=5) -> 消去
    // (14,10): 通常1層・第三勢力(9)の期限切れ旧中核履歴(ttl=0) -> 消去
    // (15,10): 残存中核1層
    // (30,30): 勢力3の領土だが old_core_faction = 1 が残っているセル
    let setup = [
        (10usize, 10usize, 3u8, true, 9u16, 6u8),
        (11, 10, 2, false, 9, 6),
        (12, 10, 1, false, 2, 5),
        (13, 10, 1, false, 1, 5),
        (14, 10, 1, false, 9, 0),
        (15, 10, 1, true, 0, 0),
    ];
    for (x, y, layers, is_core, old_fac, old_ttl) in setup {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = layers;
        board.cells[idx].set_core(is_core);
        board.cells[idx].set_assimilation_ticks(4);
        board.cells[idx].old_core_faction = old_fac;
        board.cells[idx].set_old_core_ttl(old_ttl);
    }
    let idx_other = board.idx(30, 30);
    board.cells[idx_other].faction_id = 3;
    board.cells[idx_other].color_id = 8;
    board.cells[idx_other].layers = 1;
    board.cells[idx_other].old_core_faction = 1;
    board.cells[idx_other].set_old_core_ttl(5);
    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let partial = board.collect_cession_diffs(1, 2, 19, "partial", &[[10, 10, 14]], false);
    assert_eq!(partial.ceded_cell_count, 5);
    assert_eq!(partial.ceded_core_count, 1);
    assert_eq!(partial.from_remaining_territory, 1);
    assert_eq!(partial.from_remaining_cores, 1);
    assert_eq!(partial.to_new_territory, 5);
    assert_eq!(partial.to_new_cores, 0);
    assert_eq!(partial.ceded_spans, vec![[10, 10, 14]]);
    assert_eq!(partial.diffs.len(), 5);
    for &(x, y, cell) in &partial.diffs {
        assert_eq!(cell.faction_id, 2);
        assert_eq!(cell.color_id, 19);
        assert_eq!(cell.layers, board.cells[board.idx(x as usize, y as usize)].layers);
        assert!(!cell.is_core());
        assert_eq!(cell.assimilation_ticks(), 0);
        if x == 11 {
            assert_eq!(cell.old_core_faction, 9);
            assert_eq!(cell.old_core_ttl(), 6);
        } else {
            assert_eq!(cell.old_core_faction, 0);
            assert_eq!(cell.old_core_ttl(), 0);
        }
    }

    // 併合時は非中核セル(11,10)の第三勢力旧中核履歴を保持しつつ、盤面上の旧中核履歴 (30,30) はクリアされること
    let annex = board.collect_cession_diffs(1, 2, 19, "all", &[], true);
    assert_eq!(annex.ceded_cell_count, 6);
    assert_eq!(annex.ceded_core_count, 2);
    assert_eq!(annex.from_remaining_territory, 0);
    assert_eq!(annex.diffs.len(), 7);
    for &(x, y, cell) in &annex.diffs {
        assert_eq!(cell.layers, board.cells[board.idx(x as usize, y as usize)].layers);
    }
    let kept_third = annex.diffs.iter().find(|&&(x, y, _)| x == 11 && y == 10).unwrap().2;
    assert_eq!(kept_third.faction_id, 2);
    assert!(!kept_third.is_core());
    assert_eq!(kept_third.old_core_faction, 9);
    assert_eq!(kept_third.old_core_ttl(), 6);
    let cleared_rec = annex.diffs.iter().find(|&&(x, y, _)| x == 12 && y == 10).unwrap().2;
    assert_eq!(cleared_rec.old_core_faction, 0);
    assert_eq!(cleared_rec.old_core_ttl(), 0);
    let cleared_old = annex.diffs.iter().find(|&&(x, y, _)| x == 30 && y == 30).unwrap().2;
    assert_eq!(cleared_old.faction_id, 3);
    assert_eq!(cleared_old.old_core_faction, 0);
    assert_eq!(cleared_old.old_core_ttl(), 0);
}

#[test]
fn cell_painter_chunk_roundtrip_counts_and_clear_work() {
    assert!(Board::should_update_painter(ActionKind::ClaimNeutral));
    assert!(Board::should_update_painter(ActionKind::CaptureEnemyNormal));
    assert!(Board::should_update_painter(ActionKind::CaptureEnemyCore));
    assert!(!Board::should_update_painter(ActionKind::Reinforce));
    assert!(!Board::should_update_painter(ActionKind::Recolor));

    let mut board = flat_land_board(100);
    let idx1 = board.idx(10, 10);
    board.cells[idx1].faction_id = 1;
    board.set_painter_in_place(10, 10, 42);
    let idx2 = board.idx(60, 60);
    board.cells[idx2].faction_id = 2;
    board.set_painter_in_place(60, 60, 42);
    let idx3 = board.idx(12, 10);
    board.cells[idx3].faction_id = 0;
    // 空き地に誤記録があっても collect_painter_counts はカウントしない
    board.cell_painters[idx3] = 99;

    let counts = board.collect_painter_counts();
    assert_eq!(counts.get(&42), Some(&2));
    assert_eq!(counts.get(&99), None);

    let dirty = board.take_painter_dirty_chunks();
    assert_eq!(dirty, vec![0, 3]);
    assert!(board.take_painter_dirty_chunks().is_empty());

    let blob0 = board.extract_painter_chunk_bytes(0);
    let blob3 = board.extract_painter_chunk_bytes(3);
    assert_eq!(blob0.len(), PAINTER_CHUNK_BYTE_LEN);

    let mut restored = flat_land_board(100);
    restored.load_painter_chunk_bytes(0, &blob0).unwrap();
    restored.load_painter_chunk_bytes(3, &blob3).unwrap();
    assert_eq!(restored.painter_at(10, 10), 42);
    assert_eq!(restored.painter_at(60, 60), 42);
    assert_eq!(restored.painter_at(12, 10), 99);

    // 勢力1クリアで (10,10) の記録も 0 にクリアされダーティフラグが立つ
    board.clear_faction_cells_in_place(1);
    assert_eq!(board.painter_at(10, 10), 0);
    assert_eq!(board.painter_at(60, 60), 42);
    assert_eq!(board.take_painter_dirty_chunks(), vec![0]);
}

fn is_8_connected(coords: &[(u16, u16)]) -> bool {
    if coords.len() <= 1 {
        return true;
    }
    let set: HashSet<(u16, u16)> = coords.iter().copied().collect();
    let mut seen: HashSet<(u16, u16)> = HashSet::new();
    let mut q: VecDeque<(u16, u16)> = VecDeque::new();
    let start = coords[0];
    seen.insert(start);
    q.push_back(start);
    while let Some((cx, cy)) = q.pop_front() {
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = cx as i32 + dx;
                let ny = cy as i32 + dy;
                if nx >= 0 && ny >= 0 {
                    let key = (nx as u16, ny as u16);
                    if set.contains(&key) && seen.insert(key) {
                        q.push_back(key);
                    }
                }
            }
        }
    }
    seen.len() == set.len()
}

#[test]
fn plan_secession_creates_single_connected_core_cluster_and_protects_third_party_old_cores() {
    use rand::{rngs::StdRng, SeedableRng};

    let mut board = flat_land_board(100);
    // 元勢力1: (10,10) に確定中核(user=2)、(11,10)..(20,10) と (11,11)..(20,11) に非中核20マス(user=2)、
    // 飛び地 (40,40)..(45,40) に非中核6マス(user=2)、(15,12) に第三勢力99の旧中核履歴あり非中核(user=2)
    // さらに (5,5) に元勢力1の中核(user=1)を置き、元勢力が滅亡しないケースとする
    let idx_keep = board.idx(5, 5);
    board.cells[idx_keep].faction_id = 1;
    board.cells[idx_keep].color_id = 1;
    board.cells[idx_keep].layers = 1;
    board.cells[idx_keep].set_core(true);
    board.set_painter_in_place(5, 5, 1);

    let idx_fixed = board.idx(10, 10);
    board.cells[idx_fixed].faction_id = 1;
    board.cells[idx_fixed].color_id = 1;
    board.cells[idx_fixed].layers = 4;
    board.cells[idx_fixed].set_core(true);
    board.set_painter_in_place(10, 10, 2);

    for y in 10usize..=11 {
        for x in 11usize..=20 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 3;
            board.set_painter_in_place(x, y, 2);
        }
    }
    for x in 40usize..=45 {
        let idx = board.idx(x, 40);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 2;
        board.set_painter_in_place(x, 40, 2);
    }
    let idx_third = board.idx(15, 12);
    board.cells[idx_third].faction_id = 1;
    board.cells[idx_third].color_id = 1;
    board.cells[idx_third].layers = 2;
    board.cells[idx_third].old_core_faction = 99;
    board.cells[idx_third].set_old_core_ttl(5);
    board.set_painter_in_place(15, 12, 2);
    let all_cids: Vec<usize> = (0..board.total_chunks).collect();
    board.mark_index_dirty_ids(&all_cids);

    let preview = board.preview_secession(1, 2, 30, 60);
    assert_eq!(preview.secedable_cells, 28);
    assert_eq!(preview.largest_cluster, 22);
    assert_eq!(preview.secession_min_pct, 30);
    assert_eq!(preview.secession_max_pct, 60);
    assert_eq!(preview.estimated_min_secede_cells, 8);
    assert_eq!(preview.estimated_max_secede_cells, 17);
    assert_eq!(preview.fixed_core_count, 1);
    assert_eq!(preview.random_core_candidate_count, 26);
    assert_eq!(preview.protected_third_party_core_count, 1);
    assert_eq!(preview.max_cluster_random_candidates, 20);
    assert!(!preview.origin_would_extinct);
    assert!(preview.can_secede);

    for seed in 1u64..=20 {
        let mut rng = StdRng::seed_from_u64(seed);
        let plan = board.plan_secession(1, 2, 33, 2, 30, 60, &mut rng).unwrap();
        assert!(plan.origin_remaining_territory > 0);
        assert!(
            (8..=17).contains(&plan.seceded_cell_count),
            "seed={} seceded_cell_count={}",
            seed,
            plan.seceded_cell_count
        );
        assert!(plan.new_core_count >= 1);
        assert_eq!(plan.origin_remaining_territory, 29 - plan.seceded_cell_count);
        assert!(plan.origin_remaining_cores >= 1);

        let new_cores: Vec<(u16, u16)> = plan
            .diffs
            .iter()
            .filter(|&&(_, _, c)| c.is_core())
            .map(|&(x, y, _)| (x, y))
            .collect();
        assert!(
            is_8_connected(&new_cores),
            "seed={} 確定中核とランダム中核は1つの塊であるべき: {:?}",
            seed,
            new_cores
        );
        // 持ち出されたマスはすべて新勢力・層数1にリセットされること
        for &(x, y, c) in &plan.diffs {
            assert_eq!(c.faction_id, 2);
            assert_eq!(c.color_id, 33);
            assert_eq!(c.layers, 1);
            if x >= 40 {
                assert!(!c.is_core());
            }
            if x == 15 && y == 12 {
                assert!(!c.is_core());
                assert_eq!(c.old_core_faction, 99);
                assert_eq!(c.old_core_ttl(), 5);
            }
        }
        // 元勢力に残した自分の塗り記録マスはすべて cleared_painter_diffs で 0 へクリアされること
        assert_eq!(
            plan.cleared_painter_diffs.len() as u32,
            28 - plan.seceded_cell_count
        );
    }
}

#[test]
fn plan_secession_handles_zero_fixed_cores_and_never_extincts_origin() {
    use rand::{rngs::StdRng, SeedableRng};

    let mut board = flat_land_board(100);
    // 元勢力1に中核(5,5, user=1)1マスと非中核8マス(user=2)のみ配置（確定中核なし）
    let idx_orig = board.idx(5, 5);
    board.cells[idx_orig].faction_id = 1;
    board.cells[idx_orig].color_id = 1;
    board.cells[idx_orig].layers = 1;
    board.cells[idx_orig].set_core(true);
    board.set_painter_in_place(5, 5, 1);

    // 2つの非中核領域：(10,10)-(12,11) の6マス連結成分 と (30,30)-(31,30) の2マス連結成分
    for y in 10usize..=11 {
        for x in 10usize..=12 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 2;
            board.set_painter_in_place(x, y, 2);
        }
    }
    for x in 30usize..=31 {
        let idx = board.idx(x, 30);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 2;
        board.set_painter_in_place(x, 30, 2);
    }
    let all_cids: Vec<usize> = (0..board.total_chunks).collect();
    board.mark_index_dirty_ids(&all_cids);

    for seed in 1u64..=15 {
        let mut rng = StdRng::seed_from_u64(seed);
        let plan = board.plan_secession(1, 2, 12, 2, 100, 100, &mut rng).unwrap();
        assert!(plan.origin_remaining_territory > 0);
        assert_eq!(plan.seceded_cell_count, 8);
        assert_eq!(plan.fixed_core_count, 0);
        assert!(plan.random_core_count >= 1);
        let new_cores: Vec<(u16, u16)> = plan
            .diffs
            .iter()
            .filter(|&&(_, _, c)| c.is_core())
            .map(|&(x, y, _)| (x, y))
            .collect();
        assert!(is_8_connected(&new_cores));
        // 最大連結成分 (10..=12, 10..=11) のみから選ばれること
        assert!(new_cores.iter().all(|&(x, y)| (10..=12).contains(&x) && (10..=11).contains(&y)));
    }

    // 第三勢力旧中核のみのユーザー(user=3)は独立拒否
    let idx_p = board.idx(50, 50);
    board.cells[idx_p].faction_id = 1;
    board.cells[idx_p].color_id = 1;
    board.cells[idx_p].layers = 1;
    board.cells[idx_p].old_core_faction = 77;
    board.cells[idx_p].set_old_core_ttl(4);
    board.set_painter_in_place(50, 50, 3);
    board.mark_index_dirty_ids(&all_cids);
    let prev3 = board.preview_secession(1, 3, 30, 60);
    assert_eq!(prev3.secedable_cells, 1);
    assert_eq!(prev3.protected_third_party_core_count, 1);
    assert!(!prev3.can_secede);
    let mut rng = StdRng::seed_from_u64(1);
    assert!(board.plan_secession(1, 2, 12, 3, 30, 60, &mut rng).is_err());

    // 元勢力の中核 (5,5) の塗り記録を user=2 に移し、100% 持ち出し指定にしても元勢力に最低1中核が残り滅亡しないこと
    board.set_painter_in_place(5, 5, 2);
    let prev_all = board.preview_secession(1, 2, 100, 100);
    assert!(prev_all.can_secede);
    assert!(!prev_all.origin_would_extinct);
    assert_eq!(prev_all.estimated_max_secede_cells, 8);
    let plan_keep = board.plan_secession(1, 2, 12, 2, 100, 100, &mut rng).unwrap();
    assert!(plan_keep.origin_remaining_territory > 0);
    assert_eq!(plan_keep.seceded_cell_count, 8);
    assert_eq!(plan_keep.origin_remaining_cores, 1);
    assert_eq!(plan_keep.origin_remaining_territory, 2); // (5,5) と user=3 の (50,50)
    // 元勢力に残した (5,5) の塗り記録はクリアされること
    assert!(plan_keep.cleared_painter_diffs.contains(&(5, 5, 0)));

    // 元勢力全体が user=4 の1マスのみなら最低1領土を残せず分離独立不可
    let mut tiny = flat_land_board(50);
    let t_idx = tiny.idx(5, 5);
    tiny.cells[t_idx].faction_id = 1;
    tiny.cells[t_idx].color_id = 1;
    tiny.cells[t_idx].layers = 1;
    tiny.cells[t_idx].set_core(true);
    tiny.set_painter_in_place(5, 5, 4);
    let prev_tiny = tiny.preview_secession(1, 4, 30, 60);
    assert!(!prev_tiny.can_secede);
    assert!(tiny.plan_secession(1, 2, 12, 4, 30, 60, &mut rng).is_err());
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
fn is_spans_adjacent_to_faction_checks_8_neighborhood_land_only() {
    let mut board = flat_land_board(50);
    // 勢力1のスパン: (5,5)-(7,5) と (0,0)
    for x in 5..=7 {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 1;
    }
    let idx0 = board.idx(0, 0);
    board.cells[idx0].faction_id = 1;

    // 勢力2: 斜め右下 (8,6) で (7,5) に8近傍隣接
    let idx2 = board.idx(8, 6);
    board.cells[idx2].faction_id = 2;
    assert!(board.is_spans_adjacent_to_faction(&[[5, 5, 7]], 2));
    // スパンが (5,5)-(6,5) のみなら (8,6) には非隣接
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 5, 6]], 2));

    // 勢力3: 上下隣接 (6,4)
    let idx3 = board.idx(6, 4);
    board.cells[idx3].faction_id = 3;
    assert!(board.is_spans_adjacent_to_faction(&[[5, 5, 7]], 3));

    // 勢力4: 1マス空いた (9,5) -> 非隣接
    let idx4 = board.idx(9, 5);
    board.cells[idx4].faction_id = 4;
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 5, 7]], 4));

    // 勢力5: 隣接マス (4,5) だが海マス -> 非隣接
    let idx5 = board.idx(4, 5);
    board.cells[idx5].terrain &= !0x01;
    board.cells[idx5].faction_id = 5;
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 5, 7]], 5));

    // 盤面端 (0,0) と左隣なし・斜め右下 (1,1) の勢力6
    let idx6 = board.idx(1, 1);
    board.cells[idx6].faction_id = 6;
    assert!(board.is_spans_adjacent_to_faction(&[[0, 0, 0]], 6));
    // 自勢力1自身・存在しない勢力0/99
    assert!(!board.is_spans_adjacent_to_faction(&[[0, 0, 0]], 0));
    assert!(!board.is_spans_adjacent_to_faction(&[[0, 0, 0]], 99));
    // 複数スパンのうち後半が接していれば true
    assert!(board.is_spans_adjacent_to_faction(&[[0, 0, 0], [5, 5, 7]], 2));
}

#[test]
fn is_spans_adjacent_to_faction_supports_same_sea_coastal_and_blocks_inland_or_separate_sea() {
    // 50x50 盤面: 全体を海(0)で初期化し、2つの島 + 斜め1px陸壁で隔離された内陸湖を配置
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 島A: x=2..=8, y=2..=8
    for y in 2..=8 {
        for x in 2..=8 {
            terrain[y * size + x] = 1;
        }
    }
    // 島B: x=15..=21, y=2..=8
    for y in 2..=8 {
        for x in 15..=21 {
            terrain[y * size + x] = 1;
        }
    }
    // 内陸湖島C: x=30..=38, y=30..=38（中央 x=33..=35, y=33..=35 のうち斜め1px陸壁テスト用に外周を完全陸壁にする）
    for y in 30..=38 {
        for x in 30..=38 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 33..=35 {
        for x in 33..=35 {
            terrain[y * size + x] = 0;
        }
    }
    // 斜め1px陸壁テスト用の小池: (42,42) が海、周囲 (41..=43, 41..=43) のうち4近傍は陸で斜め隅 (40,40) 側が外海
    for y in 41..=43 {
        for x in 41..=43 {
            terrain[y * size + x] = 1;
        }
    }
    terrain[42 * size + 42] = 0;

    let mut board = Board::from_terrain(size, size, &terrain);

    // 勢力1（島A）: 内陸 (5,5), 沿岸 (8,5)
    for (x, y) in [(5, 5), (8, 5)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
    }
    // 勢力2（島B）: 外海沿岸 (15,5), 内陸 (18,5)
    for (x, y) in [(15, 5), (18, 5)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
    }
    // 勢力3（島Bの内陸のみ）: (18,6)
    let idx3 = board.idx(18, 6);
    board.cells[idx3].faction_id = 3;

    // 勢力4（島Cの内陸湖のみ面する）: (32,34)
    let idx4 = board.idx(32, 34);
    board.cells[idx4].faction_id = 4;

    // 勢力5（島Cの内陸湖に4近傍で接する別勢力）: (36,34)
    let idx5 = board.idx(36, 34);
    board.cells[idx5].faction_id = 5;

    // 勢力6（斜め方向 (42,42) の海のみに8近傍で接し、4近傍がすべて陸地の内陸マス）: (41,41)
    // ※ (40,41),(41,40) も海なので (41,41) 自体は外海に4近傍で接するため、完全に内陸のマスを別に用意する
    // (43,43) の周囲4近傍は (42,43),(43,42)が陸、(44,43),(43,44)が海 -> そこで外周をもう1マス広げて検証する
    for y in 40..=44 {
        for x in 40..=44 {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
    }
    // 小池 (42,42) のみ海にし、(41,41) は4近傍 (40,41),(42,41),(41,40),(41,42) すべて陸、斜めのみ小池 (42,42)
    let pond_idx = board.idx(42, 42);
    board.cells[pond_idx].terrain = 0;
    let idx6 = board.idx(41, 41);
    board.cells[idx6].faction_id = 6;
    let idx7 = board.idx(43, 42); // 小池 (42,42) に4近傍で接し、(41,41) とは非隣接の勢力7
    board.cells[idx7].faction_id = 7;
    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    // 1. 同一外海を隔てた沿岸同士: 勢力1の沿岸 (8,5) ↔ 勢力2の沿岸 (15,5) -> true
    assert!(board.is_spans_adjacent_to_faction(&[[5, 8, 8]], 2));
    // 逆方向も true
    assert!(board.is_spans_adjacent_to_faction(&[[5, 15, 15]], 1));

    // 2. 割譲元が別箇所に沿岸 (8,5) を持つが、対象スパンが内陸 (5,5) のみ -> false
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 5, 5]], 2));

    // 3. 対象スパンは沿岸 (8,5) だが、受取勢力3が内陸 (18,6) のみ -> false
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 8, 8]], 3));

    // 4. 別海域（外海 vs 内陸湖）: 勢力1 (8,5) ↔ 勢力4 (32,34) -> false
    assert!(!board.is_spans_adjacent_to_faction(&[[5, 8, 8]], 4));

    // 5. 同じ内陸湖に双方とも4近傍で接する: 勢力4 (32,34) ↔ 勢力5 (36,34) -> true
    assert!(board.is_spans_adjacent_to_faction(&[[34, 32, 32]], 5));

    // 6. 斜め方向（8近傍）のみ海に接し4近傍がすべて陸地のセル (41,41) は沿岸扱いされず false
    assert!(!board.is_spans_adjacent_to_faction(&[[41, 41, 41]], 7));
    assert!(!board.is_spans_adjacent_to_faction(&[[42, 43, 43]], 6));
}

#[test]
fn are_factions_connected_by_land_or_port_checks_adjacency_and_shared_port_seas() {
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 1. 直接隣接（チャンク境界 x=49 <-> x=50 の斜め8近傍含む）
    let mut set_cell = |x: usize, y: usize, terrain: u8, fid: u16, is_core: bool| {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = terrain;
        board.cells[idx].faction_id = fid;
        if is_core {
            board.cells[idx].set_core(true);
        }
    };

    // 勢力1と勢力2: チャンク境界を跨いで斜め隣接 (49, 10) <-> (50, 11)
    set_cell(49, 10, 1, 1, true);
    set_cell(50, 11, 1, 2, true);

    // 外海: x=9..=14, y=2..=8
    for y in 2..=8 {
        for x in 9..=14 {
            set_cell(x, y, 0, 0, false);
        }
    }
    // 勢力3: 外海の西側に中核 (7,5) + 陸続きの沿岸 (8,5) = 発進港あり
    set_cell(7, 5, 1, 3, true);
    set_cell(8, 5, 1, 3, false);
    // 勢力4: 外海の東側に中核 (15,5) = 発進港あり
    set_cell(15, 5, 1, 4, true);
    // 勢力5: 外海の東側だが内陸のみ (18,5)
    set_cell(18, 5, 1, 5, true);
    // 勢力6: 外海に接する孤立占領地 (10,1) だけ + 離れた内陸に中核 (2,20) => 発進港なし
    set_cell(10, 1, 1, 6, false);
    set_cell(2, 20, 1, 6, true);

    // 別の内陸湖: x=40..=43, y=40..=43
    for y in 40..=43 {
        for x in 40..=43 {
            set_cell(x, y, 0, 0, false);
        }
    }
    // 勢力7: 内陸湖にのみ発進港を持つ
    set_cell(39, 41, 1, 7, true);
    // 勢力8: 内陸湖の対岸に発進港を持つ
    set_cell(44, 41, 1, 8, true);

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    // 無効引数
    assert!(!board.are_factions_connected_by_land_or_port(0, 1));
    assert!(!board.are_factions_connected_by_land_or_port(1, 1));
    assert!(!board.are_factions_connected_by_land_or_port(1, 99));

    // 直接隣接（チャンク境界を跨ぐ8近傍）
    assert!(board.are_factions_connected_by_land_or_port(1, 2));
    assert!(board.are_factions_connected_by_land_or_port(2, 1));

    // 同一海域の発進港同士
    assert!(board.are_factions_connected_by_land_or_port(3, 4));
    assert!(board.are_factions_connected_by_land_or_port(4, 3));

    // 片方が内陸のみ
    assert!(!board.are_factions_connected_by_land_or_port(3, 5));
    // 片方が孤立沿岸（発進港なし）
    assert!(!board.are_factions_connected_by_land_or_port(3, 6));
    assert!(!board.are_factions_connected_by_land_or_port(4, 6));

    // 別海域同士
    assert!(!board.are_factions_connected_by_land_or_port(3, 7));
    // 同じ内陸湖同士
    assert!(board.are_factions_connected_by_land_or_port(7, 8));

    // キャッシュ版でも直接隣接・同一海域・別海域・中核非接続が通常版と完全に一致する
    let mut port_cache: HashMap<u16, HashSet<u32>> = HashMap::new();
    for (a, b) in [
        (0, 1),
        (1, 1),
        (1, 99),
        (1, 2),
        (2, 1),
        (3, 4),
        (4, 3),
        (3, 5),
        (3, 6),
        (4, 6),
        (3, 7),
        (7, 8),
    ] {
        assert_eq!(
            board.are_factions_connected_by_land_or_port_with_port_cache(a, b, &mut port_cache),
            board.are_factions_connected_by_land_or_port(a, b),
            "pair ({a}, {b}) mismatch"
        );
    }
    assert!(port_cache.contains_key(&3));
    assert!(port_cache.contains_key(&4));
    assert!(port_cache.contains_key(&6));
    assert!(port_cache.get(&6).is_some_and(|s| s.is_empty()));
}

#[test]
fn painter_scan_helpers_match_between_serial_and_parallel_sizes() {
    for size in [100usize, 500usize] {
        let mut terrain = vec![1u8; size * size];
        // 一部を海にして海マスの誤記録除外も確認する
        for x in 0..size {
            terrain[x] = 0;
        }
        let mut board = Board::from_terrain(size, size, &terrain);

        let mut expected_counts: HashMap<u32, u32> = HashMap::new();
        let mut expected_faction_1_all: Vec<(u16, u16, u32)> = Vec::new();
        let mut expected_user_7: Vec<(u16, u16, u32)> = Vec::new();

        for y in 0..size {
            for x in 0..size {
                let idx = board.idx(x, y);
                if (x + y) % 7 == 0 {
                    let fid = if y % 2 == 0 { 1 } else { 2 };
                    let uid = ((x + y) % 5 + 5) as u32;
                    if board.cells[idx].is_land() {
                        board.cells[idx].faction_id = fid;
                        *expected_counts.entry(uid).or_insert(0) += 1;
                        if fid == 1 {
                            expected_faction_1_all.push((x as u16, y as u16, 0));
                        }
                    }
                    // 海マス (y == 0) にも painter を置いて挙動差異がないか確認する
                    board.cell_painters[idx] = uid;
                    if uid == 7 {
                        expected_user_7.push((x as u16, y as u16, 0));
                    }
                }
            }
        }

        assert_eq!(board.collect_painter_counts(), expected_counts);
        assert_eq!(
            board.collect_clear_faction_diffs(1, None).1,
            expected_faction_1_all
        );
        if let Some(&(ex_x, ex_y, _)) = expected_faction_1_all.first() {
            let expected_excluded: Vec<(u16, u16, u32)> = expected_faction_1_all
                .iter()
                .copied()
                .skip(1)
                .collect();
            assert_eq!(
                board.collect_clear_faction_diffs(1, Some((ex_x as usize, ex_y as usize))).1,
                expected_excluded
            );
        }
        assert_eq!(board.collect_clear_user_painter_diffs(7), expected_user_7);
    }
}

#[test]
fn should_use_parallel_scan_respects_threshold_and_threads() {
    assert!(!should_use_parallel_scan(0));
    assert!(!should_use_parallel_scan(PARALLEL_SCAN_MIN_CELLS - 1));
    assert_eq!(
        should_use_parallel_scan(PARALLEL_SCAN_MIN_CELLS),
        rayon::current_num_threads() > 1
    );
}

#[test]
fn normalize_and_validate_spans_enforces_max_cession_spans_raw_limit() {
    let ok_spans: Vec<[u16; 3]> = (0..MAX_CESSION_SPANS)
        .map(|i| [(i / 50) as u16, (i % 50) as u16, (i % 50) as u16])
        .collect();
    assert!(normalize_and_validate_spans(&ok_spans, 100, 100).is_ok());

    let over_spans: Vec<[u16; 3]> = (0..=MAX_CESSION_SPANS)
        .map(|i| [(i / 100) as u16, (i % 100) as u16, (i % 100) as u16])
        .collect();
    assert!(normalize_and_validate_spans(&over_spans, 100, 100).is_err());
}

#[test]
fn get_or_build_terrain_topology_reuses_cached_arc_and_rebuilds_after_clear() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    terrain[5 * size + 5] = 1;
    let board = Board::from_terrain(size, size, &terrain);

    assert!(board.cached_terrain_topology().is_none());
    let topo1 = board.get_or_build_terrain_topology();
    let topo2 = board.get_or_build_terrain_topology();
    assert!(std::sync::Arc::ptr_eq(&topo1, &topo2));

    board.clear_terrain_topology();
    assert!(board.cached_terrain_topology().is_none());
    let topo3 = board.get_or_build_terrain_topology();
    assert!(!std::sync::Arc::ptr_eq(&topo1, &topo3));
    assert_eq!(topo1.fingerprint, topo3.fingerprint);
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

#[test]
fn apply_evaluated_action_clears_cell_encirclement_on_owner_change_or_core() {
    let mut board = flat_land_board(50);
    let rules = GameRulesConfig::default();

    // 勢力1 (9,10) 隣接と 勢力2 (10,10) 非中核に包囲経過を記録
    let adj_idx = board.idx(9, 10);
    board.cells[adj_idx].faction_id = 1;
    board.cells[adj_idx].color_id = 1;
    board.cells[adj_idx].layers = 1;

    let target_idx = board.idx(10, 10);
    board.cells[target_idx].faction_id = 2;
    board.cells[target_idx].color_id = 2;
    board.cells[target_idx].layers = 1;
    board.cell_encirclement.insert(
        target_idx,
        CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );

    // 同一勢力による重ね塗りでは所有者が変わらないため保持される
    let reinforce_eval = board.evaluate_action(10, 10, 2, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(10, 10, 2, 2, 2, reinforce_eval, false, &rules);
    assert_eq!(board.cell_encirclement.get(&target_idx).map(|e| e.ticks), Some(3));

    // 敵勢力1が奪取すると旧包囲状態はクリアされる
    let cap_eval = board.evaluate_action(10, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(10, 10, 1, 1, 1, cap_eval, false, &rules);
    assert!(!board.cell_encirclement.contains_key(&target_idx));
}

#[test]
fn apply_encirclement_discount_and_cost_config_validation() {
    // デフォルト割引率 30% の境界値
    assert_eq!(apply_encirclement_discount(10, 30), 7);
    assert_eq!(apply_encirclement_discount(5, 30), 4);
    assert_eq!(apply_encirclement_discount(4, 30), 3);
    assert_eq!(apply_encirclement_discount(3, 30), 2);
    assert_eq!(apply_encirclement_discount(2, 30), 1);
    assert_eq!(apply_encirclement_discount(1, 30), 1);
    // 0% 割引は変化なし
    assert_eq!(apply_encirclement_discount(10, 0), 10);
    // 最大 90% 割引でも最小 1 AP を維持
    assert_eq!(apply_encirclement_discount(10, 90), 1);
    assert_eq!(apply_encirclement_discount(100, 90), 10);

    // 合計 AP に対する割引計算（0 は 0、1 以上は最小 1 AP）
    assert_eq!(apply_encirclement_discount_total(0, 30), 0);
    assert_eq!(apply_encirclement_discount_total(1, 30), 1);
    assert_eq!(apply_encirclement_discount_total(10, 30), 7);
    assert_eq!(apply_encirclement_discount_total(20, 30), 14);
    assert_eq!(apply_encirclement_discount_total(100_000, 30), 70_000);

    // CostConfig バリデーション（0..=90 許可、91 以上拒否）
    assert!(CostConfig {
        encirclement_attack_discount_pct: 0,
        ..CostConfig::default()
    }
    .validate()
    .is_ok());
    assert!(CostConfig {
        encirclement_attack_discount_pct: 90,
        ..CostConfig::default()
    }
    .validate()
    .is_ok());
    assert!(CostConfig {
        encirclement_attack_discount_pct: 91,
        ..CostConfig::default()
    }
    .validate()
    .is_err());

    // 包囲割引率を欠く設定は引き続き拒否する
    let incomplete_json = r#"{
        "claim_cost": 1,
        "reinforce_cost": 1,
        "enemy_normal_multiplier": 1.0,
        "enemy_core_multiplier": 2.0,
        "core_distance_threshold": 15,
        "core_distance_step": 10,
        "core_distance_rate": 0.5
    }"#;
    assert!(serde_json::from_str::<CostConfig>(incomplete_json).is_err());

    assert_eq!(apply_attack_discount(10, 10), 9);
    assert_eq!(apply_attack_discount(10, 40), 6);
    assert_eq!(apply_attack_discount(1, 40), 1);

    // 段階割引の境界テスト（10 Tick 陥落・45% 設定 → 分母 9 で 1 Tick ごとに 5% 増加）
    assert_eq!(effective_encirclement_discount_pct(45, 0, 10), 0);
    assert_eq!(effective_encirclement_discount_pct(45, 1, 10), 5);
    assert_eq!(effective_encirclement_discount_pct(45, 5, 10), 25);
    assert_eq!(effective_encirclement_discount_pct(45, 9, 10), 45);
    assert_eq!(effective_encirclement_discount_pct(45, 12, 10), 45);
    // 割り切れない場合は四捨五入（5 Tick 陥落・30% 設定 → 分母 4）
    assert_eq!(effective_encirclement_discount_pct(30, 0, 5), 0);
    assert_eq!(effective_encirclement_discount_pct(30, 1, 5), 8);
    assert_eq!(effective_encirclement_discount_pct(30, 2, 5), 15);
    assert_eq!(effective_encirclement_discount_pct(30, 3, 5), 23);
    assert_eq!(effective_encirclement_discount_pct(30, 4, 5), 30);
    // 包囲陥落無効（0）時は従来通り一律適用、1 Tick 即陥落は 0%
    assert_eq!(effective_encirclement_discount_pct(30, 0, 0), 30);
    assert_eq!(effective_encirclement_discount_pct(30, 0, 1), 0);
    assert_eq!(effective_encirclement_discount_pct(30, 1, 1), 0);
    assert_eq!(effective_encirclement_discount_pct(0, 5, 10), 0);

    // 割引率の異なる包囲マスの加重合計
    assert_eq!(apply_weighted_attack_discount_total(0, 0), 0);
    assert_eq!(apply_weighted_attack_discount_total(5, 4 * 90 + 60), 4);
    assert_eq!(apply_weighted_attack_discount_total(10, 10 * 90), 9);
}

#[test]
fn cession_span_lookup_and_remaining_faction_cell_checks_work() {
    let spans = [[5u16, 10, 12], [5, 20, 20], [8, 1, 3]];
    assert!(spans_contain_cell(&spans, 10, 5));
    assert!(spans_contain_cell(&spans, 11, 5));
    assert!(spans_contain_cell(&spans, 12, 5));
    assert!(!spans_contain_cell(&spans, 9, 5));
    assert!(!spans_contain_cell(&spans, 13, 5));
    assert!(spans_contain_cell(&spans, 20, 5));
    assert!(spans_contain_cell(&spans, 2, 8));
    assert!(!spans_contain_cell(&spans, 2, 7));
    assert!(!spans_contain_cell(&[], 10, 5));

    let mut board = flat_land_board(50);
    for x in 10..=11 {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 1;
    }
    let sea_idx = board.idx(12, 5);
    board.cells[sea_idx].terrain &= !0x01;
    board.cells[sea_idx].faction_id = 1;

    let target_spans = [[5u16, 10, 12]];
    assert!(has_any_faction_cell_in_spans_slice(
        &board.cells,
        board.width,
        board.height,
        1,
        &target_spans
    ));
    let mut overrides = HashMap::new();
    overrides.insert((10, 5), 2);
    // (11,5) がまだ勢力1のままなので true
    assert!(board.has_any_faction_cell_in_spans_with_overrides(1, &target_spans, &overrides));
    // (11,5) も他勢力へ変わると陸地の勢力1マスは 0（(12,5)は海なので無視）-> false
    overrides.insert((11, 5), 2);
    assert!(!board.has_any_faction_cell_in_spans_with_overrides(1, &target_spans, &overrides));
    assert!(!has_any_faction_cell_in_spans_slice(
        &board.cells,
        board.width,
        board.height,
        2,
        &target_spans
    ));
}

#[test]
fn collect_faction_port_seas_for_faction_matches_full_scan_and_uses_core_chunks() {
    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
        for x in 12..=16 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let core_idx = board.idx(4, 4);
    board.cells[core_idx].faction_id = 2;
    board.cells[core_idx].set_core(true);
    let idx5 = board.idx(5, 4);
    board.cells[idx5].faction_id = 2;
    let idx6 = board.idx(6, 4);
    board.cells[idx6].faction_id = 2;
    // 勢力3は中核なし（沿岸に領土のみ）
    let idx12 = board.idx(12, 4);
    board.cells[idx12].faction_id = 3;
    let cid = board.chunk_id(4, 4);
    let total_chunks = board.chunks_x;
    board
        .faction_index
        .write()
        .rebuild_chunk(cid, size, total_chunks, &board.cells);

    let topo = board.get_or_build_terrain_topology();
    let single_f2: HashSet<u16> = [2u16].into_iter().collect();
    let expected_f2 = collect_faction_port_seas(&board.cells, size, size, &topo.sea_region_id, Some(&single_f2));
    let actual_f2 = collect_faction_port_seas_for_faction(&board, &topo.sea_region_id, 2);
    assert_eq!(actual_f2, expected_f2);
    assert!(!actual_f2.is_empty());

    // 中核なし勢力は空集合を返す
    let actual_f3 = collect_faction_port_seas_for_faction(&board, &topo.sea_region_id, 3);
    assert!(actual_f3.is_empty());
}

#[test]
fn collect_faction_port_seas_for_faction_syncs_dirty_index_chunks() {
    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
        for x in 12..=16 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    // 勢力2の中核を先にインデックス反映（faction_core_chunks が非空の状態を作る）
    let f2_core = board.idx(4, 4);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].set_core(true);
    let cid2 = board.chunk_id(4, 4);
    let total_chunks = board.chunks_x;
    board
        .faction_index
        .write()
        .rebuild_chunk(cid2, size, total_chunks, &board.cells);

    // 別島で勢力3が中核と沿岸を獲得し、チャンクをダーティマーク（インデックス未反映）
    let f3_core = board.idx(14, 4);
    board.cells[f3_core].faction_id = 3;
    board.cells[f3_core].set_core(true);
    let f3_coast = board.idx(16, 4);
    board.cells[f3_coast].faction_id = 3;
    let f3_mid = board.idx(15, 4);
    board.cells[f3_mid].faction_id = 3;
    let cid3 = board.chunk_id(14, 4);
    board.mark_index_dirty_ids(&[cid3]);

    let topo = board.get_or_build_terrain_topology();
    let single_f3: HashSet<u16> = [3u16].into_iter().collect();
    let expected_f3 = collect_faction_port_seas(&board.cells, size, size, &topo.sea_region_id, Some(&single_f3));
    let actual_f3 = collect_faction_port_seas_for_faction(&board, &topo.sea_region_id, 3);
    assert_eq!(actual_f3, expected_f3);
    assert!(!actual_f3.is_empty(), "ダーティチャンク同期後に勢力3の発進港海域が検出されること");
}

#[test]
fn is_obviously_not_encircled_fast_rejects_and_matches_full_inspection() {
    let size = 50;
    let mut board = Board::from_terrain(size, size, &vec![1u8; size * size]);
    let enemies: HashSet<u16> = [2u16].into_iter().collect();

    // (10, 10) を勢力1の非中核とし、周囲8近傍をすべて交戦相手(勢力2)で囲む -> 非包囲とは即断不可 (false)
    for dy in 9..=11 {
        for dx in 9..=11 {
            let idx = board.idx(dx, dy);
            board.cells[idx].faction_id = if dx == 10 && dy == 10 { 1 } else { 2 };
            board.cells[idx].layers = 1;
        }
    }
    assert!(!is_obviously_not_encircled(&board, 10, 10, 1, &enemies));

    // 周囲の1マスを空き地に戻すと即座に非包囲確定 (true)
    let open_idx = board.idx(9, 9);
    board.cells[open_idx].faction_id = 0;
    assert!(is_obviously_not_encircled(&board, 10, 10, 1, &enemies));

    // 周囲の1マスを自中核にしても即座に非包囲確定 (true)
    board.cells[open_idx].faction_id = 1;
    board.cells[open_idx].set_core(true);
    assert!(is_obviously_not_encircled(&board, 10, 10, 1, &enemies));

    // 周囲の1マスを非交戦勢力(3)にしても即座に非包囲確定 (true)
    board.cells[open_idx].set_core(false);
    board.cells[open_idx].faction_id = 3;
    assert!(is_obviously_not_encircled(&board, 10, 10, 1, &enemies));
}

#[test]
fn rectangular_board_100x50_chunks_bounds_and_actions() {
    let terrain = vec![1u8; 100 * 50];
    let mut board = Board::from_terrain(100, 50, &terrain);
    assert_eq!(board.width, 100);
    assert_eq!(board.height, 50);
    assert_eq!(board.chunks_x, 2);
    assert_eq!(board.chunks_y, 1);
    assert_eq!(board.total_chunks, 2);
    assert_eq!(board.chunk_id(0, 0), 0);
    assert_eq!(board.chunk_id(49, 49), 0);
    assert_eq!(board.chunk_id(50, 0), 1);
    assert_eq!(board.chunk_id(99, 49), 1);

    // 境界内 (99, 49) は有効、範囲外 (100, 0) / (0, 50) は OutOfBounds
    let eval_ok = board
        .evaluate_action(99, 49, 1, ActionMode::Paint, 3)
        .expect("(99, 49) は長方形盤面内");
    board.apply_evaluated_action(99, 49, 1, 3, 3, eval_ok, true);
    assert!(matches!(
        board.evaluate_action(100, 0, 1, ActionMode::Paint, 3),
        Err(ActionError::OutOfBounds)
    ));
    assert!(matches!(
        board.evaluate_action(0, 50, 1, ActionMode::Paint, 3),
        Err(ActionError::OutOfBounds)
    ));

    // チャンク1の抽出・復元ラウンドトリップ
    let chunk1 = board.extract_chunk_bytes(1);
    assert_eq!(chunk1.len(), CHUNK_BYTE_LEN);
    let mut restored = Board::from_terrain(100, 50, &vec![0u8; 100 * 50]);
    restored.load_chunk_bytes(1, &chunk1).unwrap();
    assert_eq!(restored.cells[restored.idx(99, 49)].faction_id, 1);
    assert!(restored.cells[restored.idx(99, 49)].is_core());

    // 割譲スパンの境界検証 (width=100, height=50)
    assert!(normalize_and_validate_spans(&[[49, 0, 99]], 100, 50).is_ok());
    assert!(normalize_and_validate_spans(&[[50, 0, 10]], 100, 50).is_err());
    assert!(normalize_and_validate_spans(&[[10, 0, 100]], 100, 50).is_err());
}

#[test]
fn inspect_cell_encirclement_preliminary_resolves_without_allies_unless_coastal_without_own_port() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=6, y=2..=6) と 陸塊B (x=12..=26, y=2..=12)
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 2..=12 {
        for x in 12..=26 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 勢力2 の中核 (4,4) + 発進港 (6,4)
    let core_a = board.idx(4, 4);
    let bridge_a = board.idx(5, 4);
    let port_a = board.idx(6, 4);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);
    board.cells[bridge_a].faction_id = 2;
    board.cells[port_a].faction_id = 2;

    // 1) 内陸包囲: (20,8) を勢力1 が8近傍完全包囲
    for y in 7..=9 {
        for x in 19..=21 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let inland_target = board.idx(20, 8);
    board.cells[inland_target].faction_id = 2;

    // 2) 沿岸橋頭堡 (12,4): 陸側を勢力1 で塞ぐ
    for y in 3..=5 {
        for x in 12..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let coastal_target = board.idx(12, 4);
    board.cells[coastal_target].faction_id = 2;

    let enemies: HashSet<u16> = [1u16].into_iter().collect();

    // 中核接続マス: 発進港コールバック未呼び出しで Resolved(not_encircled)
    let port_calls = AtomicUsize::new(0);
    let res_connected = inspect_cell_encirclement_preliminary(&board, 6, 4, 2, &enemies, 5, |_| {
        port_calls.fetch_add(1, Ordering::Relaxed);
        Arc::new(HashSet::new())
    });
    assert_eq!(
        res_connected,
        CellEncirclementPreliminary::Resolved(CellEncirclementDiagnosis::not_encircled(5))
    );
    assert_eq!(port_calls.load(Ordering::Relaxed), 0);

    // 内陸包囲マス: 発進港コールバック未呼び出しで Resolved(is_encircled=true)
    let res_inland = inspect_cell_encirclement_preliminary(&board, 20, 8, 2, &enemies, 5, |_| {
        port_calls.fetch_add(1, Ordering::Relaxed);
        Arc::new(HashSet::new())
    });
    match res_inland {
        CellEncirclementPreliminary::Resolved(d) => {
            assert!(d.is_encircled);
            assert!(!d.has_sea_supply);
            assert_eq!(d.capturing_faction_id, Some(1));
        }
        other => panic!("内陸包囲は Resolved になるべき: {:?}", other),
    }
    assert_eq!(port_calls.load(Ordering::Relaxed), 0);

    // 沿岸＋自勢力発進港あり: Resolved(has_sea_supply=true)
    let res_own_port =
        inspect_cell_encirclement_preliminary(&board, 12, 4, 2, &enemies, 5, |topo| {
            port_calls.fetch_add(1, Ordering::Relaxed);
            Arc::new(collect_faction_port_seas_for_faction(
                &board,
                &topo.sea_region_id,
                2,
            ))
        });
    match res_own_port {
        CellEncirclementPreliminary::Resolved(d) => {
            assert!(!d.is_encircled);
            assert!(d.has_sea_supply);
        }
        other => panic!("自勢力発進港ありは Resolved になるべき: {:?}", other),
    }
    assert_eq!(port_calls.load(Ordering::Relaxed), 1);

    // 沿岸＋自勢力発進港なし: NeedsAllySeaSupply
    board.cells[port_a].faction_id = 0;
    let res_needs_ally =
        inspect_cell_encirclement_preliminary(&board, 12, 4, 2, &enemies, 5, |topo| {
            Arc::new(collect_faction_port_seas_for_faction(
                &board,
                &topo.sea_region_id,
                2,
            ))
        });
    match res_needs_ally {
        CellEncirclementPreliminary::NeedsAllySeaSupply {
            encircled_diag,
            adjacent_enemy_fids,
        } => {
            assert!(encircled_diag.is_encircled);
            assert!(!encircled_diag.has_sea_supply);
            assert_eq!(encircled_diag.capturing_faction_id, Some(1));
            assert_eq!(adjacent_enemy_fids, [1u16].into_iter().collect());
        }
        other => panic!("沿岸かつ自勢力発進港なしは NeedsAllySeaSupply になるべき: {:?}", other),
    }
}

#[test]
fn large_encirclement_counts_each_cell_once_across_bitset_switch() {
    let mut board = flat_land_board(50);
    for (i, cell) in board.cells.iter_mut().enumerate() {
        cell.faction_id = if (1..49).contains(&(i % 50)) && (1..49).contains(&(i / 50)) { 2 } else { 1 };
    }
    let result = inspect_cell_encirclement_preliminary(
        &board, 20, 20, 2, &HashSet::from([1]), 5, |_| unreachable!(),
    );
    let CellEncirclementPreliminary::Resolved(diag) = result else { panic!("内陸の包囲判定") };
    assert!(diag.is_encircled);
    assert_eq!(diag.cluster_size, 48 * 48);
}

#[test]
fn are_enemies_same_faction_or_alliance_and_preliminary_multiple_enemies() {
    use std::sync::Arc;

    // 1勢力のみなら support なしでも true
    assert!(are_enemies_same_faction_or_alliance(2, &HashSet::from([1]), None));
    // 2勢力以上は support なしなら false
    assert!(!are_enemies_same_faction_or_alliance(
        2,
        &HashSet::from([1, 3]),
        None
    ));
    // 同一敵同盟（対2で共同参戦）なら true
    let mut support: SeaSupplySupport = HashMap::new();
    support.insert((1, 2), Arc::from([1u16, 3u16]));
    support.insert((3, 2), Arc::from([1u16, 3u16]));
    assert!(are_enemies_same_faction_or_alliance(
        2,
        &HashSet::from([1, 3]),
        Some(&support)
    ));
    // 独立敵4が混ざると false
    assert!(!are_enemies_same_faction_or_alliance(
        2,
        &HashSet::from([1, 3, 4]),
        Some(&support)
    ));

    // 宗主国(1)-保護国(5) かつ 宗主国(1)の同盟国(3) の場合:
    // 1 が全員を含むなら {1,3,5} は true、1 不在の {3,5} は false
    let mut prot_support: SeaSupplySupport = HashMap::new();
    prot_support.insert((1, 2), Arc::from([1u16, 3u16, 5u16]));
    prot_support.insert((3, 2), Arc::from([1u16, 3u16]));
    prot_support.insert((5, 2), Arc::from([1u16, 5u16]));
    assert!(are_enemies_same_faction_or_alliance(
        2,
        &HashSet::from([1, 3, 5]),
        Some(&prot_support)
    ));
    assert!(!are_enemies_same_faction_or_alliance(
        2,
        &HashSet::from([3, 5]),
        Some(&prot_support)
    ));

    // 内陸でも複数敵に囲まれている場合は preliminary が NeedsAllySeaSupply を返す
    let mut board = flat_land_board(50);
    let target = board.idx(5, 5);
    board.cells[target].faction_id = 2;
    for y in 4..=6 {
        for x in 4..=6 {
            if x == 5 && y == 5 {
                continue;
            }
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = if x == 4 { 3 } else { 1 };
        }
    }
    let res = inspect_cell_encirclement_preliminary(
        &board,
        5,
        5,
        2,
        &HashSet::from([1, 3]),
        5,
        |_| unreachable!(),
    );
    match res {
        CellEncirclementPreliminary::NeedsAllySeaSupply {
            adjacent_enemy_fids,
            ..
        } => {
            assert_eq!(adjacent_enemy_fids, HashSet::from([1, 3]));
        }
        other => panic!("複数隣接敵の内陸包囲は NeedsAllySeaSupply になるべき: {:?}", other),
    }
}

#[test]
fn relieving_corridor_clears_encirclement_immediately_without_affecting_unrelated_clusters() {
    let mut board = flat_land_board(50);
    let rules = GameRulesConfig {
        encirclement_capture_ticks: 10,
        ..GameRulesConfig::default()
    };

    // 飛び地A: (10,10) 勢力2 非中核 (9/10)、外周を勢力1が囲み、(12,10) が勢力2の中核
    for y in 9..=11 {
        for x in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }
    let enclave_a = board.idx(10, 10);
    board.cells[enclave_a].faction_id = 2;
    board.cells[enclave_a].color_id = 2;
    board.cells[enclave_a].layers = 1;
    board.cell_encirclement.insert(
        enclave_a,
        CellEncirclement {
            owner_faction_id: 2,
            ticks: 9,
        },
    );
    let core_b = board.idx(12, 10);
    board.cells[core_b].faction_id = 2;
    board.cells[core_b].color_id = 2;
    board.cells[core_b].layers = 1;
    board.cells[core_b].set_core(true);

    // 無関係な飛び地C: (30,30) 勢力2 非中核 (9/10)
    for y in 29..=31 {
        for x in 29..=31 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }
    let enclave_c = board.idx(30, 30);
    board.cells[enclave_c].faction_id = 2;
    board.cells[enclave_c].color_id = 2;
    board.cells[enclave_c].layers = 1;
    board.cell_encirclement.insert(
        enclave_c,
        CellEncirclement {
            owner_faction_id: 2,
            ticks: 9,
        },
    );

    // 対照1: 外周の敵を交戦中の別勢力3に変更しても解囲されない
    let mut enemies_map = HashMap::new();
    enemies_map.insert(2u16, HashSet::from([1u16, 3u16]));
    let mut alt_enemy = board.cells[board.idx(11, 10)];
    alt_enemy.faction_id = 3;
    let relieved_by_enemy = collect_relieved_encirclement_cells(
        &board,
        &[(11, 10, alt_enemy)],
        Some(&enemies_map),
    );
    assert!(relieved_by_enemy.is_empty());

    // 対照2: 無関係な遠方セル (40,40) を変更しても進捗は消えない
    let eval_far = board.evaluate_action(40, 40, 2, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(40, 40, 2, 2, 2, eval_far, false, &rules);
    assert_eq!(board.cell_encirclement.get(&enclave_a).map(|e| e.ticks), Some(9));
    assert_eq!(board.cell_encirclement.get(&enclave_c).map(|e| e.ticks), Some(9));

    // 本番: 回廊セル (11,10) を勢力2が奪取して中核 (12,10) へ連結 -> 飛び地Aのみ即クリア
    let eval_open = board.evaluate_action(11, 10, 2, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(11, 10, 2, 2, 2, eval_open, false, &rules);
    assert!(!board.cell_encirclement.contains_key(&enclave_a));
    assert_eq!(board.cell_encirclement.get(&enclave_c).map(|e| e.ticks), Some(9));

    // Tick を挟まず (11,10) を再び勢力1で遮断しても 0/10 のまま段階割引なし
    let eval_close = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(11, 10, 1, 1, 1, eval_close, false, &rules);
    assert!(!board.cell_encirclement.contains_key(&enclave_a));
    assert_eq!(
        effective_encirclement_discount_pct(30, 0, rules.encirclement_capture_ticks),
        0
    );
    assert!(
        effective_encirclement_discount_pct(30, 9, rules.encirclement_capture_ticks) > 0
    );
}

#[test]
fn cell_settlement_income_and_develop_ap_cost_behave_as_designed() {
    assert_eq!(cell_settlement_income(false, 1, 10), 0);
    assert_eq!(cell_settlement_income(true, 0, 10), 0);
    assert_eq!(cell_settlement_income(true, 1, 10), 10);
    assert_eq!(cell_settlement_income(true, 2, 10), 25);
    assert_eq!(cell_settlement_income(true, 3, 10), 50);
    assert_eq!(cell_settlement_income(true, 4, 10), 100);
    assert_eq!(cell_settlement_income(true, 5, 10), 200);

    let cfg = CostConfig::default();
    assert_eq!(cfg.develop_ap_cost(1), 100);
    assert_eq!(cfg.develop_ap_cost(2), 200);
    assert_eq!(cfg.develop_ap_cost(3), 300);
    assert_eq!(cfg.develop_ap_cost(4), 400);
    let total_1_to_5: u32 = (1u8..5u8).map(|d| u32::from(cfg.develop_ap_cost(d))).sum();
    assert_eq!(total_1_to_5, 1_000);

    let custom = CostConfig {
        dev_ap_base_cost: 50,
        ..CostConfig::default()
    };
    assert_eq!(custom.develop_ap_cost(1), 50);
    assert_eq!(custom.develop_ap_cost(2), 100);
    assert_eq!(custom.develop_ap_cost(3), 150);
    assert_eq!(custom.develop_ap_cost(4), 200);
    assert!(custom.validate().is_ok());

    assert!(CostConfig {
        dev_ap_base_cost: 0,
        ..CostConfig::default()
    }
    .validate()
    .is_err());
    assert!(CostConfig {
        dev_ap_base_cost: 10_001,
        ..CostConfig::default()
    }
    .validate()
    .is_err());
}

#[test]
fn development_resets_to_one_on_capture_and_zero_on_clear() {
    let mut board = flat_land_board(50);
    let rules = GameRulesConfig::default();
    let idx1 = board.idx(10, 10);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 1;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);
    let idx2 = board.idx(11, 10);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 2;
    board.cells[idx2].layers = 1;
    board.set_development_in_place(11, 10, 5);
    board.mark_index_dirty_ids(&[board.chunk_id(10, 10)]);

    let eval_capture = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(11, 10, 1, 1, 1, eval_capture, false, &rules);
    assert_eq!(board.development_at(11, 10), 1);

    // 自勢力重ね塗りでは開発度を維持する
    board.set_development_in_place(11, 10, 4);
    let eval_reinf = board.evaluate_action(11, 10, 1, ActionMode::Paint, 0).unwrap();
    board.apply_evaluated_action_with_rules(11, 10, 1, 1, 1, eval_reinf, false, &rules);
    assert_eq!(board.development_at(11, 10), 4);

    // 滅亡クリア（空白地化）で開発度が 0 に戻る
    board.clear_faction_cells_in_place(1);
    assert_eq!(board.development_at(11, 10), 0);
}

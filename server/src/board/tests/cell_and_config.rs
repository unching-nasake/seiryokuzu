use super::*;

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

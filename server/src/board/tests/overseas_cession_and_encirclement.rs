use super::*;

#[test]
fn coastal_border_checks_each_supporter_once() {
    let mut terrain = vec![0; 500_000];
    terrain[1000..3000].fill(1);
    let mut board = Board::from_terrain(1000, 500, &terrain);
    for x in 0..1000 {
        for (y, fid) in [(1, 1), (2, if x < 500 { 2 } else { 3 })] {
            let i = board.idx(x, y);

            board.cells[i].faction_id = fid;
            board.cells[i].layers = 1;
            board.cells[i].set_core(y == 2);
        }
    }
    let topo = board.get_or_build_terrain_topology();
    let wars = HashSet::from([(1, 2), (1, 3)]);
    let mut support = SeaSupplySupport::new();
    support.insert((2, 1), vec![2, 3].into());
    for enemy in [2, 3] {
        support.insert((1, enemy), vec![1, 4].into());
    }
    let scan = |sea| {
        PORT_CHECKS.with(|n| n.set(0));
        let result = find_unsupplied_clusters_with_port_seas(
            &board.cells, 1000, 500, &topo, &wars,
            Some(&HashSet::from([(4, sea)])), Some(&support), true,
        );
        PORT_CHECKS.with(|n| assert_eq!(n.get(), 2));
        result
    };
    // 従来は異海域の味方港を境界の1,000マスそれぞれで照合していた。
    let cut = scan(topo.sea_region_id[3000]);
    assert_eq!(cut.len(), 1);
    assert!(matches!(cut[0].kind, UnsuppliedClusterKind::Encircled { capturing_faction_id: 2 }));
    assert!(scan(topo.sea_region_id[0]).is_empty());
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

    // 勢力1に孤立した非中核沿岸マス (4, 2) だけでは海上補給の発進港にならないため奪取不可
    let idx_f1_coast = board.idx(4, 2);
    board.cells[idx_f1_coast].faction_id = 1;
    board.cells[idx_f1_coast].layers = 1;
    board.mark_chunk_dirty(4, 2);
    assert_eq!(
        board.evaluate_action(10, 2, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 本土中核 (2, 2) と (4, 2) を陸続き (3, 2) で繋ぐと発進港として機能する
    let idx_f1_link = board.idx(3, 2);
    board.cells[idx_f1_link].faction_id = 1;
    board.cells[idx_f1_link].layers = 1;
    board.mark_chunk_dirty(3, 2);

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
            adjacent_enemy_fids, touched_seas,
        } => {
            assert!(!touched_seas.is_empty());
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
fn overseas_port_search_shares_core_connectivity_component_and_skips_isolated_ports() {
    let w = 1050usize;
    let h = 50usize;
    let mut terrain = vec![1u8; w * h];
    // y=2 のみ海(0)
    for x in 0..w {
        terrain[2 * w + x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);

    // 勢力1: 1,000マスの孤立沿岸 (10..1010, 3)（中核なし）
    for x in 10..1010 {
        let idx = board.idx(x, 3);
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(x, 3);
    }
    // 勢力1の内陸中核 (5, 10)（海に接していないので発進港なし）
    let inland_core = board.idx(5, 10);
    board.cells[inland_core].faction_id = 1;
    board.cells[inland_core].layers = 1;
    board.cells[inland_core].set_core(true);
    board.mark_chunk_dirty(5, 10);

    // 勢力2の対岸沿岸 (10, 1)
    let enemy = board.idx(10, 1);
    board.cells[enemy].faction_id = 2;
    board.cells[enemy].layers = 1;
    board.mark_chunk_dirty(10, 1);

    // 1. 正規港なし: 1,000マス孤立沿岸でもBFS訪問数は最大1,000回（候補数×成分サイズにならない）
    let mut visits = 0usize;
    let none = board.find_nearest_overseas_coastal_cells_within_counted(10, 1, 1, None, &mut visits);
    assert!(none.is_none());
    assert!(visits <= 1000, "BFS visits should share component cache, got {visits}");
    assert_eq!(
        board.evaluate_action(10, 1, 1, ActionMode::Paint, 0),
        Err(ActionError::EnemyRequiresAdjacency)
    );

    // 2. 遠い正規港 (1015, 3)（中核）を追加すると、近い孤立沿岸を飛ばして遠い正規港だけが選ばれる
    let far_port = board.idx(1015, 3);
    board.cells[far_port].faction_id = 1;
    board.cells[far_port].layers = 1;
    board.cells[far_port].set_core(true);
    board.mark_chunk_dirty(1015, 3);

    let mut visits2 = 0usize;
    let found = board
        .find_nearest_overseas_coastal_cells_within_counted(10, 1, 1, None, &mut visits2)
        .expect("far valid port must be found");
    assert_eq!(found.1, vec![(1015, 3)]);
    assert_eq!(found.0, 1005);
    assert!(visits2 <= 1000, "BFS visits should remain O(component), got {visits2}");
    let eval = board.evaluate_action(10, 1, 1, ActionMode::Paint, 0).unwrap();
    assert!(eval.is_enclave);
    assert!(eval.cost > 1);
}

#[test]
fn reinforce_allows_allied_sea_supply_and_blocks_after_support_loss() {
    let w = 50usize;
    let h = 50usize;
    let mut terrain = vec![1u8; w * h];
    // y=2 のみ海(0)
    for x in 0..w {
        terrain[2 * w + x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);

    // 勢力2の内陸中核 (5, 10)（自国港なし）、沿岸橋頭堡 (4, 3)（1層、隣接敵は勢力1）
    let f2_core = board.idx(5, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);
    board.mark_chunk_dirty(5, 10);

    let beach = board.idx(4, 3);
    board.cells[beach].faction_id = 2;
    board.cells[beach].layers = 1;
    board.mark_chunk_dirty(4, 3);

    let enemy_adj = board.idx(5, 3);
    board.cells[enemy_adj].faction_id = 1;
    board.cells[enemy_adj].layers = 1;
    board.cells[enemy_adj].set_core(true);
    board.mark_chunk_dirty(5, 3);

    // 対岸の勢力3（同盟国）中核港 (4, 1)
    let ally_port = board.idx(4, 1);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].set_core(true);
    board.mark_chunk_dirty(4, 1);

    // 1. 共同参戦支援なし: 自国港もないため重ね塗り不可
    assert_eq!(
        board.evaluate_action(4, 3, 2, ActionMode::Paint, 0),
        Err(ActionError::RequiresSupply)
    );

    // 2. 共同参戦支援あり: 隣接敵(1)と交戦中の同盟国(3)の港から海上補給されるため重ね塗り可能
    board.support.insert((2, 1), vec![2, 3].into());
    let eval = board.evaluate_action(4, 3, 2, ActionMode::Paint, 0).unwrap();
    assert_eq!(eval.kind, ActionKind::Reinforce);

    // 3. ただし非隣接空き地 (10, 3) の新規取得は引き続き自国港必須で不可
    assert_eq!(
        board.evaluate_action(10, 3, 2, ActionMode::Paint, 0),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 4. 同盟支援喪失後: 再び重ね塗り不可
    board.support.clear();
    assert_eq!(
        board.evaluate_action(4, 3, 2, ActionMode::Paint, 0),
        Err(ActionError::RequiresSupply)
    );
}

#[test]
fn neutral_claim_does_not_merge_sea_and_joint_enemy_across_disconnected_components() {
    let w = 50usize;
    let h = 50usize;
    let mut terrain = vec![1u8; w * h];
    // y=2 のみ海(0)
    for x in 0..w {
        terrain[2 * w + x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);

    // 勢力1の内陸中核 (5, 20)（自国港なし）
    let f1_core = board.idx(5, 20);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);
    board.mark_chunk_dirty(5, 20);

    // 対象の中立 T=(10, 4)
    // 左の孤立領 L=(9, 3): 味方B(2)の正規港がある海域S(y=2)に面し、敵なし
    let left_l = board.idx(9, 3);
    board.cells[left_l].faction_id = 1;
    board.cells[left_l].layers = 1;
    board.mark_chunk_dirty(9, 3);

    // 右の孤立領 R=(11, 5): 内陸で共同交戦中の敵C(3)に接するが海に面しない（Lとは8近傍非連結）
    let right_r = board.idx(11, 5);
    board.cells[right_r].faction_id = 1;
    board.cells[right_r].layers = 1;
    board.mark_chunk_dirty(11, 5);

    let enemy_c_near_r = board.idx(12, 5);
    board.cells[enemy_c_near_r].faction_id = 3;
    board.cells[enemy_c_near_r].layers = 1;
    board.mark_chunk_dirty(12, 5);

    let enemy_c_core = board.idx(40, 40);
    board.cells[enemy_c_core].faction_id = 3;
    board.cells[enemy_c_core].layers = 1;
    board.cells[enemy_c_core].set_core(true);
    board.mark_chunk_dirty(40, 40);

    // 味方B(2)の対岸正規港 (9, 1)
    let ally_b_port = board.idx(9, 1);
    board.cells[ally_b_port].faction_id = 2;
    board.cells[ally_b_port].layers = 1;
    board.cells[ally_b_port].set_core(true);
    board.mark_chunk_dirty(9, 1);

    let mut sup = crate::board::SeaSupplySupport::new();
    sup.insert((1, 3), vec![1, 2].into());

    // 1. L/R が非連結: 海域S(L) と共同敵C(R) を合算してはならないため T=(10, 4) 取得不可
    assert_eq!(
        board.evaluate_supported_with_condition_and_ports_and_support(
            10,
            4,
            1,
            ActionMode::Paint,
            0,
            &CostConfig::default(),
            &GameRulesConfig::default(),
            &[1],
            None,
            None,
            Some(&sup),
        ),
        Err(ActionError::NeutralRequiresAdjacencyOrSupply)
    );

    // 2. 正例A: L(9, 3) に共同敵C(3) を接触させる (8, 3) -> 同一成分内に海域Sと敵Cが揃うので T=(10, 4) 可
    let enemy_c_near_l = board.idx(8, 3);
    board.cells[enemy_c_near_l].faction_id = 3;
    board.cells[enemy_c_near_l].layers = 1;
    board.mark_chunk_dirty(8, 3);
    assert!(board
        .evaluate_supported_with_condition_and_ports_and_support(
            10,
            4,
            1,
            ActionMode::Paint,
            0,
            &CostConfig::default(),
            &GameRulesConfig::default(),
            &[1],
            None,
            None,
            Some(&sup),
        )
        .is_ok());

    // 3. 正例B: (8, 3) を戻し、L(9,3) と R(11,5) を (10,3)と(10,5)? いや (10,3)と(11,4) で直接連結する -> T=(10, 4) 可
    let clear_l = board.idx(8, 3);
    board.cells[clear_l].faction_id = 0;
    board.cells[clear_l].layers = 0;
    board.mark_chunk_dirty(8, 3);
    for (lx, ly) in [(10, 3), (11, 4)] {
        let idx = board.idx(lx, ly);
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(lx, ly);
    }
    assert!(board
        .evaluate_supported_with_condition_and_ports_and_support(
            10,
            4,
            1,
            ActionMode::Paint,
            0,
            &CostConfig::default(),
            &GameRulesConfig::default(),
            &[1],
            None,
            None,
            Some(&sup),
        )
        .is_ok());
}

#[test]
fn joint_port_after_last_enemy_contact() {
    for (contact, own_port) in [(false, false), (true, false), (false, true)] {
        let mut terrain = vec![1; 2500];
        terrain[100..150].fill(0);
        let mut board = Board::from_terrain(50, 50, &terrain);
        for (x, y, owner, core) in [
            (1, 10, 1, true), (4, 3, 1, false), (5, 3, 3, false),
            (4, 1, 2, true), (10, 10, 3, true),
            (3, 3, if contact { 3 } else { 0 }, false),
            (10, 1, if own_port { 1 } else { 0 }, own_port),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = owner;
            board.cells[idx].layers = u8::from(owner != 0);
            board.cells[idx].set_core(core);
            board.mark_chunk_dirty(x, y);
        }
        board.support.insert((1, 3), vec![1, 2].into());
        let first = board.evaluate_action(5, 3, 1, ActionMode::Paint, 1).unwrap();
        let (cell, _) = board.apply_evaluated_action(5, 3, 1, 1, 1, first, false);
        assert_eq!(cell.faction_id, 1);
        // クライアントの初回取得後と同じ順で、そのマス自体を目標3層まで重ねる。
        for layer in 2..=3 {
            let extra = board.evaluate_action(5, 3, 1, ActionMode::Paint, 1);
            assert_eq!(extra.is_ok(), contact || own_port);
            if let Ok(eval) = extra {
                let (painted, _) = board.apply_evaluated_action(5, 3, 1, 1, 1, eval, false);
                assert_eq!(painted.layers, layer);
            }
        }
        let second = board.evaluate_action(6, 4, 1, ActionMode::Paint, 1);
        assert_eq!(second.is_ok(), contact || own_port);
        if let Ok(eval) = second {
            assert_eq!(board.apply_evaluated_action(6, 4, 1, 1, 1, eval, false).0.faction_id, 1);
        }
    }
}

#[test]
fn allied_territory_grants_land_and_port_supply_transit() {
    let mut terrain = vec![1; 2500];
    // y=2 を海にする
    terrain[100..150].fill(0);
    let mut board = Board::from_terrain(50, 50, &terrain);
    let put = |board: &mut Board, x: usize, y: usize, fid: u16, core: bool| {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].layers = u8::from(fid != 0);
        board.cells[idx].set_core(core);
        board.mark_chunk_dirty(x, y);
    };
    // 勢力1の孤立占領地 (2, 5) と経路外の中核 (8, 8)
    put(&mut board, 2, 5, 1, false);
    put(&mut board, 8, 8, 1, true);
    // 同盟国(勢力2)の陸橋 (3, 5), (4, 5)
    put(&mut board, 3, 5, 2, false);
    put(&mut board, 4, 5, 2, false);

    let mut sup = crate::board::SeaSupplySupport::new();
    sup.insert((1, 0), vec![1, 2].into());
    sup.insert((2, 0), vec![1, 2].into());
    let topo = board.get_or_build_terrain_topology();
    let wars = HashSet::new();

    // 1. 同盟側も孤立している場合は補給なし（重ね塗り不可・supply_cut 扱い）
    assert_eq!(
        board.evaluate_supported_with_condition_and_ports_and_support(
            2, 5, 1, ActionMode::Paint, 0, &CostConfig::default(), &GameRulesConfig::default(),
            &[1], None, None, Some(&sup),
        ),
        Err(ActionError::RequiresSupply)
    );
    let clusters_cut = find_unsupplied_clusters_with_port_seas(
        &board.cells, 50, 50, topo.as_ref(), &wars, None, Some(&sup), true,
    );
    assert!(clusters_cut.iter().any(|c| c.owner_faction_id == 1 && matches!(c.kind, UnsuppliedClusterKind::SupplyCut)));

    // 2. 同盟国に中核 (5, 5) を置くと、同盟領土経由で補給あり（重ね塗り・隣接空き地塗り・supply_cut 解消）
    put(&mut board, 5, 5, 2, true);
    assert!(board
        .evaluate_supported_with_condition_and_ports_and_support(
            2, 5, 1, ActionMode::Paint, 0, &CostConfig::default(), &GameRulesConfig::default(),
            &[1], None, None, Some(&sup),
        )
        .is_ok());
    assert!(board
        .evaluate_supported_with_condition_and_ports_and_support(
            5, 6, 1, ActionMode::Paint, 0, &CostConfig::default(), &GameRulesConfig::default(),
            &[1, 2], None, None, Some(&sup),
        )
        .is_ok());
    let clusters_ok = find_unsupplied_clusters_with_port_seas(
        &board.cells, 50, 50, topo.as_ref(), &wars, None, Some(&sup), true,
    );
    assert!(clusters_ok.is_empty());

    // 3. 同盟中核を消し、対岸 (4, 1) に同盟中核港＋陸橋を沿岸 (4, 3) へ伸ばすと、同盟領土＋同盟港経由で補給あり
    put(&mut board, 5, 5, 0, false);
    put(&mut board, 4, 4, 2, false);
    put(&mut board, 4, 3, 2, false);
    put(&mut board, 4, 1, 2, true);
    assert!(board
        .evaluate_supported_with_condition_and_ports_and_support(
            2, 5, 1, ActionMode::Paint, 0, &CostConfig::default(), &GameRulesConfig::default(),
            &[1], None, None, Some(&sup),
        )
        .is_ok());
    let clusters_port_ok = find_unsupplied_clusters_with_port_seas(
        &board.cells, 50, 50, topo.as_ref(), &wars, None, Some(&sup), true,
    );
    assert!(clusters_port_ok.is_empty());

    // 4. 支援情報なしなら再び補給不可
    assert_eq!(
        board.evaluate_supported_with_condition_and_ports_and_support(
            2, 5, 1, ActionMode::Paint, 0, &CostConfig::default(), &GameRulesConfig::default(),
            &[1], None, None, None,
        ),
        Err(ActionError::RequiresSupply)
    );
}

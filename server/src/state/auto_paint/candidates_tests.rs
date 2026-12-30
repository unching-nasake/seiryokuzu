use super::*;

#[test]
fn adjacent_attempt_limit_reserves_each_lower_tier_for_invade() {
    let mut rng = rand::thread_rng();
    for target in [None, Some(2)] {
        let mut candidates = FactionCandidates::default();
        for tier in 0..4 {
            candidates.upsert((tier, 0), 2, tier as u8, 1);
        }
        candidates.upsert((4, 0), 2, 0, 1);
        let mut attempts = AdjacentAttempts { failures: ADJ_ATTEMPT_LIMIT - 4, ..Default::default() };
        for i in 0..4 {
            let order = attempts.tier_order();
            assert_eq!(order[0], i);
            assert_eq!(attempts.tier_order(), order, "候補の除外だけでは優先枠を消費しない");
            let (_, tier, _) = candidates.pop_weighted_invade(target, attempts.tier_order(), true, &mut rng).unwrap();
            assert_eq!(tier as usize, i);
            attempts.begin();
            if i == 1 {
                attempts.succeed();
                assert_eq!(attempts.tier_order(), [0, 1, 2, 3]);
                attempts.begin();
            }
        }
        assert!(!attempts.available());
    }
}

#[test]
fn overseas_minimum_preserves_zero_steps_and_capture_choices() {
    use crate::board::{ActionKind, EvaluatedAction};
    let state = AutoPaintAttackDiscountState::default().preview_step(1, 75).1;
    let mut ev = EvaluatedAction {
        reinforce_target: None,
        support_owner: None,
        kind: ActionKind::CaptureEnemyNormal, cost: 1, is_enclave: true,
        target_faction: 2, custom_color: None,
    };
    assert_eq!(state.minimum_capture_cost(&ev, 75), 0);
    let mut searches = 0;
    for raw in [1, 2, 10, 100] {
        ev.cost = raw;
        let exact = state.preview_step(raw, 50).0;
        let possible = state.minimum_capture_cost(&ev, 75) <= 1;
        searches += usize::from(possible);
        assert_eq!(possible && exact <= 1, exact <= 1);
    }
    assert!(searches < 4);
    ev.kind = ActionKind::CaptureEnemyCore;
    assert_eq!(state.minimum_capture_cost(&ev, 75), 100);
}

#[test]
fn support_off_skips_support_only_enemy_pool_without_popping_and_promotes_on_direct_adjacency() {
    let mut fc = FactionCandidates::default();
    for i in 0..3000usize {
        fc.upsert_classified((i % 100, i / 100), 2, 1, 1, true);
    }
    assert_eq!(fc.support_only_len(), 3000);
    let mut rng = rand::thread_rng();

    // 同盟支援 OFF は同盟専用候補を一切参照・pop せず即座に None を返す
    assert!(!fc.has_enemy_for(None, false));
    assert!(!fc.has_enemy_for(Some(2), false));
    assert!(fc.pop_weighted_invade(None, [0, 1, 2, 3], false, &mut rng).is_none());
    assert!(fc.pop_weighted_default(false, [0, 1, 2, 3], false, &mut rng).is_none());
    assert_eq!(fc.support_only_len(), 3000);

    // 前線変化で直接隣接になった候補は support_enemies から enemies へ昇格する
    fc.upsert_classified((0, 0), 2, 1, 2, false);
    assert_eq!(fc.support_only_len(), 2999);
    assert!(fc.has_enemy_for(Some(2), false));
    let popped = fc.pop_weighted_invade(Some(2), [0, 1, 2, 3], false, &mut rng).unwrap();
    assert_eq!(popped.0, (0, 0));
    assert!(!fc.has_enemy_for(Some(2), false));
    assert_eq!(fc.support_only_len(), 2999);

    // 支援 ON メンバーは残りの同盟専用候補から抽選できる
    assert!(fc.has_enemy_for(Some(2), true));
    assert!(fc.pop_weighted_invade(Some(2), [0, 1, 2, 3], true, &mut rng).is_some());
    assert_eq!(fc.support_only_len(), 2998);
}

#[test]
fn enclave_shortcut_requires_an_exhaustive_minimum() {
    let mut board = Board::from_terrain(100, 100, &vec![0; 10000]);
    board.cells[0].terrain = 1;
    board.cells[0].faction_id = 1;
    board.cells[0].set_core(true);
    let mut run = |size: usize, shortcut: bool| {
        let mut cells: Vec<_> = (0..size).map(|i| (50 + i % 40, 50 + (i / 40) * 2)).collect();
        for &(x, y) in &cells {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
        }
        board.clear_terrain_topology();
        board.mark_chunk_dirty(0, 0);
        let cost = CostConfig { core_distance_rate: 10.0, core_distance_threshold: 1, ..Default::default() };
        let mut attempts = 0;
        let start = std::time::Instant::now();
        while !cells.is_empty() {
            let full = cells.len() <= ENCLAVE_FULL_SCAN_LIMIT;
            let (x, y) = pick_best_enclave_candidate(
                &board, 1, &cost, &mut cells, &FactionCandidates::default(),
                &HashSet::new(), &HashSet::new(), start, &mut rand::thread_rng(),
            ).unwrap();
            assert!(board.evaluate_action_with_all(x, y, 1, ActionMode::Paint, 1, &cost, &Default::default()).unwrap().cost > 1);
            attempts += 1;
            if shortcut && full { break; }
        }
        attempts
    };
    assert_eq!(run(16, false), 16);
    assert_eq!(run(16, true), 1);
    assert_eq!(run(257, true), 2);
}

#[test]
fn allied_core_mask_ignores_empty_partners_when_another_has_cores() {
    use super::super::preprocess::CoreProximityMask;
    let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
    board.cells[0].faction_id = 2;
    board.cells[1].faction_id = 3;
    board.support.insert((1, 2), vec![1, 3].into());
    let mut cost = CostConfig::default();
    cost.core_distance_threshold = 2;
    cost.core_distance_rate = 1.0;
    let mut masks = HashMap::from([(1, CoreProximityMask::build(50, 50, &[], 2))]);
    for (x, tier) in [(40, 2), (2, 1)] {
        masks.insert(3, CoreProximityMask::build(50, 50, &[(x, 0)], 2));
        assert_eq!(compute_adjacent_tier_and_count(&board, &[true; 2500], 0, 0, 1, &cost, &masks), Some((tier, 1)));
    }
}

#[test]
fn targeted_overseas_uses_ally_port_without_own_territory() {
    let mut terrain = vec![0; 50 * 50];
    terrain[255] = 1;
    terrain[260] = 1;
    let mut board = Board::from_terrain(50, 50, &terrain);
    board.cells[255].faction_id = 3;
    board.cells[260].faction_id = 2;
    board.support.insert((1, 0), vec![1, 3].into());
    let mut ports = OverseasPortCache::default();
    let mut pick = |board: &Board| {
        ports.prepare_allies(board, 1, &HashMap::from([(3, vec![(5, 5)])]), &HashMap::new(), std::time::Instant::now());
        pick_best_overseas_enemy_candidate(
            board, &mut ports, &[], 1, 0, &HashSet::from([war_pair(1, 2)]),
            &mut vec![(10, 5)], &FactionCandidates::default(), &HashSet::new(),
            &HashSet::new(), 100, &CostConfig::default(), 0,
            AutoPaintAttackDiscountState::default(), std::time::Instant::now(),
            |_, _| Some(1), &mut rand::thread_rng(),
        )
    };
    assert_eq!(pick(&board), None);
    board.support.insert((1, 2), vec![1, 3].into());
    assert_eq!(pick(&board), Some((10, 5)));
    let mut calls = 0;
    let expired = std::time::Instant::now() - std::time::Duration::from_millis(MAX_AUTO_PAINT_TICK_DURATION_MS);
    let result = pick_best_overseas_enemy_candidate(
        &board, &mut ports, &[], 1, 0, &HashSet::from([war_pair(1, 2)]),
        &mut vec![(10, 5)], &FactionCandidates::default(), &HashSet::new(),
        &HashSet::new(), 100, &CostConfig::default(), 0,
        AutoPaintAttackDiscountState::default(), expired,
        |_, _| { calls += 1; Some(1) }, &mut rand::thread_rng(),
    );
    assert_eq!(calls, 0);
    assert_eq!(result, None);
}

#[test]
fn shared_ports_follow_allied_ownership_revision() {
    let mut terrain = vec![0; 50 * 50];
    terrain[255] = 1;
    terrain[260] = 1;
    let mut board = Board::from_terrain(50, 50, &terrain);
    board.cells[255].faction_id = 3;
    board.cells[260].faction_id = 2;
    board.support.insert((1, 0), vec![1, 3].into());
    board.support.insert((1, 2), vec![1, 3].into());
    let mut ports = OverseasPortCache::default();
    let mut coast = SeaCoastalLandIndex::default();
    let mut pick = |board: &Board, revision| {
        ports.prepare_allies(board, 1, &HashMap::from([(3, vec![(5, 5)])]), &HashMap::from([(3, revision)]), std::time::Instant::now());
        pick_best_overseas_candidate(board, &mut coast, &mut ports, &HashSet::new(), &[], 1, 0,
            revision, 0, &HashSet::from([war_pair(1, 2)]), true, true, None,
            &HashSet::new(), 100, false, &CostConfig::default(), 0,
            AutoPaintAttackDiscountState::default(), std::time::Instant::now(),
            |_, _| Some(1), &mut rand::thread_rng()).unwrap()
    };
    assert_eq!(pick(&board, 0), Some((10, 5)));
    board.cells[255].faction_id = 0;
    assert_eq!(pick(&board, 1), None);
}

#[test]
fn pick_best_overseas_candidate_prunes_farther_same_cost_cells_before_eval() {
    let mut terrain = vec![0u8; 50 * 50];
    terrain[5 * 50 + 5] = 1; // 自勢力港
    terrain[5 * 50 + 8] = 1; // 近距離対岸 (dist=3)
    terrain[5 * 50 + 30] = 1; // 遠距離対岸 (dist=25)
    terrain[5 * 50 + 35] = 1; // さらに遠距離対岸 (dist=30)
    let mut board = Board::from_terrain(50, 50, &terrain);
    let p_idx = board.idx(5, 5);
    board.cells[p_idx].faction_id = 1;
    board.cells[p_idx].layers = 1;

    let mut sea_index = SeaCoastalLandIndex::default();
    let mut port_cache = OverseasPortCache::default();
    let owned = vec![(5, 5)];
    let wars = HashSet::new();
    let deferred = HashSet::new();
    let mut cost_cfg = CostConfig::default();
    cost_cfg.claim_cost = 1;
    let mut eval_calls = 0usize;
    let mut rng = rand::thread_rng();

    let picked = pick_best_overseas_candidate(
        &board,
        &mut sea_index,
        &mut port_cache,
        &HashSet::new(),
        &owned,
        1,
        0,
        0,
        0,
        &wars,
        false,
        false,
        None,
        &deferred,
        10,
        false,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_cx, _cy| {
            eval_calls += 1;
            Some(1)
        },
        &mut rng,
    ).unwrap();

    assert_eq!(picked, Some((8, 5)));
    assert_eq!(
        eval_calls, 1,
        "近距離の最小コスト候補が見つかった後は遠距離同コスト候補の eval をスキップするべき"
    );
}

#[test]
fn pick_best_overseas_candidate_uses_shortest_sea_when_target_touches_multiple_seas() {
    // y=25 に東西の陸地帯を置いて北側(海域1)と南側(海域2)を分断し、
    // (25, 25) が海域1・海域2の両方に接する地峡になる地形を作る
    let mut terrain = vec![0u8; 50 * 50];
    for x in 0..50 {
        terrain[25 * 50 + x] = 1;
    }
    // 地峡以外の中立陸地を海へ削って候補を絞る（x=25 のみ空き地として残し、他は他勢力非交戦領土にして候補外にする）
    // さらに海域1に遠い港 (5, 5)、海域2に近い港 (25, 28) を配置し、海域1に中距離の対岸空き地 (15, 5) を置く
    terrain[5 * 50 + 5] = 1; // 海域1の自勢力港
    terrain[5 * 50 + 15] = 1; // 海域1の中距離空き地 (dist=10)
    terrain[28 * 50 + 25] = 1; // 海域2の自勢力港 (地峡(25,25)との距離=3)

    let mut board = Board::from_terrain(50, 50, &terrain);
    for x in 0..50 {
        if x != 25 {
            let idx = board.idx(x, 25);
            board.cells[idx].faction_id = 3; // 非交戦勢力で壁にする
            board.cells[idx].layers = 1;
        }
    }
    for &(px, py) in &[(5, 5), (25, 28)] {
        let idx = board.idx(px, py);
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
    }

    let mut sea_index = SeaCoastalLandIndex::default();
    let mut port_cache = OverseasPortCache::default();
    let owned = vec![(5, 5), (25, 28)];
    let wars = HashSet::new();
    let deferred = HashSet::new();
    let mut cost_cfg = CostConfig::default();
    cost_cfg.claim_cost = 1;
    let mut rng = rand::thread_rng();

    let picked = pick_best_overseas_candidate(
        &board,
        &mut sea_index,
        &mut port_cache,
        &HashSet::new(),
        &owned,
        1,
        0,
        0,
        0,
        &wars,
        false,
        false,
        None,
        &deferred,
        10,
        false,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_cx, _cy| Some(1),
        &mut rng,
    ).unwrap();

    assert_eq!(
        picked,
        Some((25, 25)),
        "2海域に接する対岸マスは自勢力港から最短距離となる海域2(dist=3)で評価されるべき"
    );
}

#[test]
fn pick_best_overseas_enemy_candidate_skips_eval_without_shared_sea_and_prunes_by_lower_bound() {
    let mut terrain = vec![0u8; 50 * 50];
    // 内陸のみの自勢力セル (2, 2) を囲む3x3陸地
    for dy in 1..=3 {
        for dx in 1..=3 {
            terrain[dy * 50 + dx] = 1;
        }
    }
    // 海の対岸に敵沿岸2マス（低層と高層）
    terrain[10 * 50 + 20] = 1;
    terrain[10 * 50 + 25] = 1;
    let mut board = Board::from_terrain(50, 50, &terrain);
    let inland_idx = board.idx(2, 2);
    board.cells[inland_idx].faction_id = 1;
    board.cells[inland_idx].layers = 1;
    let e1 = board.idx(20, 10);
    board.cells[e1].faction_id = 2;
    board.cells[e1].layers = 1;
    let e2 = board.idx(25, 10);
    board.cells[e2].faction_id = 2;
    board.cells[e2].layers = 10;

    let wars: HashSet<(i64, i64)> = [war_pair(1, 2)].into_iter().collect();
    let adj = FactionCandidates::default();
    let tried_adj = HashSet::new();
    let tried_overseas = HashSet::new();
    let mut cost_cfg = CostConfig::default();
    cost_cfg.claim_cost = 1;
    cost_cfg.enemy_normal_multiplier = 1.0;
    let mut rng = rand::thread_rng();

    // 1. 自勢力が港を持たないときは eval_cost_fn を一度も呼ばずに None
    let mut port_cache = OverseasPortCache::default();
    let mut list = vec![(20, 10), (25, 10)];
    let mut eval_calls = 0usize;
    let res = pick_best_overseas_enemy_candidate(
        &board,
        &mut port_cache,
        &[(2, 2)],
        1,
        0,
        &wars,
        &mut list,
        &adj,
        &tried_adj,
        &tried_overseas,
        20,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_x, _y| {
            eval_calls += 1;
            Some(1)
        },
        &mut rng,
    );
    assert_eq!(res, None);
    assert_eq!(eval_calls, 0, "港がない場合はアクション評価をスキップするべき");

    // 2. 自勢力が沿岸 (1, 1) を持つと同一海域になり、1層マス評価後は10層マスの eval を枝刈りする
    let port_idx = board.idx(1, 1);
    board.cells[port_idx].faction_id = 1;
    board.cells[port_idx].layers = 1;
    let mut eval_calls = 0usize;
    let res = pick_best_overseas_enemy_candidate(
        &board,
        &mut port_cache,
        &[(2, 2), (1, 1)],
        1,
        1,
        &wars,
        &mut list,
        &adj,
        &tried_adj,
        &tried_overseas,
        20,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |x, _y| {
            eval_calls += 1;
            Some(if x == 20 { 1 } else { 10 })
        },
        &mut rng,
    );
    assert_eq!(res, Some((20, 10)));
    assert_eq!(
        eval_calls, 1,
        "低層候補(1AP)確定後は下界10APの高層候補の eval をスキップするべき"
    );
}

#[test]
fn pick_best_overseas_candidate_short_circuits_unaffordable_cap_until_board_mutates() {
    let mut terrain = vec![0u8; 50 * 50];
    terrain[5 * 50 + 5] = 1; // 自勢力港
    terrain[5 * 50 + 10] = 1; // 対岸空き地
    let mut board = Board::from_terrain(50, 50, &terrain);
    let p_idx = board.idx(5, 5);
    board.cells[p_idx].faction_id = 1;
    board.cells[p_idx].layers = 1;

    let mut sea_index = SeaCoastalLandIndex::default();
    let mut port_cache = OverseasPortCache::default();
    let owned = vec![(5, 5)];
    let wars = HashSet::new();
    let deferred = HashSet::new();
    let mut cost_cfg = CostConfig::default();
    cost_cfg.claim_cost = 1;
    let mut rng = rand::thread_rng();

    // 1回目: 必要AP 10 > cap 5 のため None、かつ (rev=0, cap=5) がキャッシュされる
    let mut eval_calls = 0usize;
    let res1 = pick_best_overseas_candidate(
        &board,
        &mut sea_index,
        &mut port_cache,
        &HashSet::new(),
        &owned,
        1,
        0,
        0,
        0,
        &wars,
        false,
        false,
        None,
        &deferred,
        5,
        false,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_cx, _cy| {
            eval_calls += 1;
            Some(10)
        },
        &mut rng,
    ).unwrap();
    assert_eq!(res1, None);
    assert_eq!(eval_calls, 1);

    // 2回目: 同じ盤面リビジョンかつ cap<=5 なら eval_cost_fn を呼ばず O(1) で None
    let res2 = pick_best_overseas_candidate(
        &board,
        &mut sea_index,
        &mut port_cache,
        &HashSet::new(),
        &owned,
        1,
        0,
        0,
        0,
        &wars,
        false,
        false,
        None,
        &deferred,
        4,
        false,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_cx, _cy| {
            eval_calls += 1;
            Some(10)
        },
        &mut rng,
    ).unwrap();
    assert_eq!(res2, None);
    assert_eq!(eval_calls, 1, "同一盤面リビジョン・低capの再探索はキャッシュで即スキップすべき");

    // 3回目: cap を 10 に上げるか盤面リビジョンが進めば再探索して取得できる
    let res3 = pick_best_overseas_candidate(
        &board,
        &mut sea_index,
        &mut port_cache,
        &HashSet::new(),
        &owned,
        1,
        0,
        0,
        0,
        &wars,
        false,
        false,
        None,
        &deferred,
        10,
        false,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_cx, _cy| {
            eval_calls += 1;
            Some(10)
        },
        &mut rng,
    ).unwrap();
    assert_eq!(res3, Some((10, 5)));
    assert_eq!(eval_calls, 2);
}

#[test]
fn port_distance_index_grid_matches_linear_scan_with_and_without_cap() {
    let board_size = 200usize;
    let mut ports = Vec::new();
    // PORT_GRID_THRESHOLD(64) を超える 120 港を複数チャンクへ分散配置
    for i in 0..120 {
        let x = (i * 13 + 5) % board_size;
        let y = (i * 29 + 7) % board_size;
        ports.push((x, y));
    }
    let grid = PortDistanceIndex::from_ports(ports.clone(), board_size, board_size, std::time::Instant::now()).unwrap();
    assert!(matches!(grid, PortDistanceIndex::Grid { .. }));

    for &(qx, qy) in &[(0, 0), (50, 50), (100, 100), (199, 199), (12, 180), (170, 3)] {
        let expected = min_chebyshev_dist_to_ports(qx, qy, &ports);
        assert_eq!(grid.min_chebyshev_dist(qx, qy, usize::MAX), expected);
        assert_eq!(grid.min_chebyshev_dist(qx, qy, expected), expected);
        if expected > 20 {
            assert!(grid.min_chebyshev_dist(qx, qy, 10) > 10);
        }
    }
}

#[test]
fn pick_best_overseas_enemy_candidate_caps_eval_calls_and_prunes_invalid() {
    use rand::SeedableRng;
    let size = 400usize;
    let mut terrain = vec![0u8; size * size];
    // x=0 は自勢力沿岸、x=1..2 は海、x=3 は敵勢力2の長い沿岸（400マス）
    for y in 0..size {
        terrain[y * size] = 1;
        terrain[y * size + 3] = 1;
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let p_idx = board.idx(0, 0);
    board.cells[p_idx].faction_id = 1;
    board.cells[p_idx].layers = 1;
    board.cells[p_idx].set_core(true);

    let mut candidates = Vec::new();
    // 先頭に無効候補（空き地・範囲外・試行済み）を混ぜる
    candidates.push((999, 999));
    let mut tried_overseas = HashSet::new();
    for y in 0..size {
        let e_idx = board.idx(3, y);
        board.cells[e_idx].faction_id = 2;
        board.cells[e_idx].layers = 1;
        candidates.push((3, y));
    }
    tried_overseas.insert((3, 0));

    let owned = vec![(0, 0)];
    let mut port_cache = OverseasPortCache::default();
    let mut wars = HashSet::new();
    wars.insert(war_pair(1, 2));
    let adj_expand = FactionCandidates::default();
    let tried_adj = HashSet::new();
    let cost_cfg = CostConfig::default();
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    let mut eval_calls = 0usize;

    let picked = pick_best_overseas_enemy_candidate(
        &board,
        &mut port_cache,
        &owned,
        1,
        0,
        &wars,
        &mut candidates,
        &adj_expand,
        &tried_adj,
        &tried_overseas,
        1000,
        &cost_cfg,
        0,
        AutoPaintAttackDiscountState::default(),
        std::time::Instant::now(),
        |_x, _y| {
            eval_calls += 1;
            Some(20)
        },
        &mut rng,
    );

    assert!(picked.is_some());
    // 1件見つかった後の追加評価上限 (256) + 初回1件 = 257回で打ち切られること
    assert_eq!(eval_calls, 257);
    // 無効候補 (999, 999) と試行済み (3, 0) はリストから除去されていること
    assert!(!candidates.contains(&(999, 999)));
    assert!(!candidates.contains(&(3, 0)));
}

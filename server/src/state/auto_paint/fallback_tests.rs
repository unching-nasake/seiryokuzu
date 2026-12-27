use super::mode_all::run_all_mode_for_user;
use super::sim_context::{SimCaches, SimConfig, SimWorld, UserTurnState};
use super::simulate::connectivity_scheduling_tests::{make_user, make_world_and_cfg};
use super::*;
use rand::SeedableRng;

fn setup(mut board: Board) -> (SimConfig, SimWorld, FactionCandidates) {
    board.support.insert((1, 0), Arc::from([1, 2]));
    board.disable_alliance_support = true;
    let (mut cfg, world, mut candidates) = make_world_and_cfg(
        board,
        HashSet::from([1]),
        HashSet::from([1]),
        HashSet::new(),
        HashMap::new(),
    );
    cfg.rules_cfg.initial_core_quota = 0;
    cfg.cost_cfg.claim_cost = 1;
    cfg.cost_cfg.reinforce_cost = 1;
    cfg.cost_cfg.core_distance_rate = 0.0;
    (cfg, world, candidates.remove(&1).unwrap_or_default())
}

fn play(
    cfg: &SimConfig,
    world: &mut SimWorld,
    candidates: &mut FactionCandidates,
    caches: &mut SimCaches,
    ap: i64,
    strategy: AutoPaintStrategy,
) -> UserTurnState {
    let user = make_user(
        1,
        1,
        AutoPaintMode::All,
        strategy,
        Some(!world.board.disable_alliance_support),
        ap,
    );
    let mut turn = UserTurnState::new(ap, ap);
    run_all_mode_for_user(
        cfg,
        world,
        caches,
        &user,
        2,
        strategy,
        None,
        candidates,
        &mut turn,
        &mut rand::rngs::StdRng::seed_from_u64(42),
    );
    turn
}

fn own(board: &mut Board, x: usize, y: usize, fid: u16, core: bool) {
    let idx = board.idx(x, y);
    board.cells[idx].faction_id = fid;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(core);
    board.mark_chunk_dirty(x, y);
}

#[test]
fn targeted_neutral_retries_only_after_recapture_opens_second_sea() {
    for recapture in [false, true] {
        let mut terrain = vec![0; 2500];
        for y in 0..50 { terrain[y * 50 + 25] = 1; }
        terrain[510] = 1;
        terrain[540] = 1;
        let mut board = Board::from_terrain(50, 50, &terrain);
        own(&mut board, 10, 10, 1, true);
        own(&mut board, 25, 10, 3, false);
        own(&mut board, 25, 20, 3, true);
        if recapture {
            board.cells[525].old_core_faction = 1;
            board.cells[525].set_old_core_ttl(5);
        }
        let (mut cfg, mut world, _) = setup(board);
        cfg.cost_cfg.enemy_normal_multiplier = 1.0;
        cfg.wars.insert(war_pair(1, 3));
        cfg.war_adj_by_faction.insert(1, HashSet::from([3]));
        world.supply_wars.insert(crate::board::war_pair_u16(1, 3));
        let mut user = make_user(1, 1, AutoPaintMode::Targeted, AutoPaintStrategy::Default, Some(false), 100);
        user.targets.rects.push(crate::board::AutoPaintRect {
            x1: 25, x2: 40, y1: 10, y2: 10, color_id: None,
        });
        let mut turn = UserTurnState::new(100, 100);
        super::mode_targeted::run_targeted_mode_for_user(
            &cfg, &mut world, &mut SimCaches::default(), &user, 1, 1, &mut 0, None,
            &mut turn, &mut rand::rngs::StdRng::seed_from_u64(42),
        );
        assert_eq!(world.board.cells[525].is_core(), recapture);
        assert_eq!(world.board.cells[540].faction_id, u16::from(recapture));
        let expected = if recapture { vec![(25, 10), (40, 10)] } else { vec![(25, 10)] };
        assert_eq!(turn.acquired_cells[&1], expected);
        assert_eq!(turn.remaining_ap, 100 - expected.len() as i64);
    }
}

#[test]
fn overseas_budget_does_not_start_the_short_scan_until_affordable() {
    // 沿岸索引は行優先。前半で右隣を取得し、後半の残り1APで距離3以内だけ買える。
    for (far, cheap, expected_calls, saved, reinforced) in [
        (299, true, 300, 0, 0),
        (300, false, 300, 1, 0),
        (2049, true, 2048, 1, 0),
        (0, false, 0, 0, 1),
    ] {
        let mut terrain = vec![0; 200 * 100];
        for i in 0..far {
            terrain[(i / 90 * 2 + 1) * 200 + i % 90 * 2 + 1] = 1;
        }
        terrain[90 * 200 + 99..=90 * 200 + 101].fill(1);
        if cheap {
            terrain[93 * 200 + 100] = 1;
        }
        let mut board = Board::from_terrain(200, 100, &terrain);
        own(&mut board, 99, 90, 2, true);
        own(&mut board, 100, 90, 1, true);
        let (mut cfg, mut world, mut candidates) = setup(board);
        cfg.cost_cfg.core_distance_threshold = 3;
        cfg.cost_cfg.core_distance_step = 1;
        cfg.cost_cfg.core_distance_rate = 1.0;
        let mut caches = SimCaches::default();
        let turn = play(
            &cfg,
            &mut world,
            &mut candidates,
            &mut caches,
            2,
            AutoPaintStrategy::Default,
        );
        assert_eq!(turn.acquired_cells[&1][0], (101, 90));
        assert_eq!(caches.overseas_evaluations, expected_calls, "far={far}");
        assert_eq!((turn.remaining_ap, turn.reinforced), (saved, reinforced));
        assert_eq!(
            world.board.cells[93 * 200 + 100].faction_id,
            u16::from(far == 299)
        );
    }
}

#[test]
fn isolated_coast_does_not_block_mainland_defense() {
    for open in [true, false] {
        let mut terrain = vec![0; 200 * 100];
        for i in 0..2049 {
            terrain[(i / 90 * 2 + 1) * 200 + i % 90 * 2 + 1] = 1;
        }
        for y in 79..=81 {
            terrain[y * 200 + 99..=y * 200 + 101].fill(1);
        }
        terrain[90 * 200 + 100] = 1;
        let mut board = Board::from_terrain(200, 100, &terrain);
        // 本土の中核は友好国に囲まれ、別島の1マスだけが海に面する。
        for y in 79..=81 {
            for x in 99..=101 {
                own(
                    &mut board,
                    x,
                    y,
                    if (x, y) == (100, 80) { 1 } else { 2 },
                    true,
                );
            }
        }
        own(&mut board, 100, 90, 1, open);
        let (cfg, mut world, mut candidates) = setup(board);
        let mut caches = SimCaches::default();
        let turn = play(
            &cfg,
            &mut world,
            &mut candidates,
            &mut caches,
            1,
            AutoPaintStrategy::Default,
        );
        eprintln!(
            "measure=coast open={open} evaluations={} reinforced={}",
            caches.overseas_evaluations, turn.reinforced
        );
        if open {
            assert_eq!(turn.acquired_cells[&1].len(), 1);
            assert_eq!(turn.reinforced, 0);
            assert!(caches.overseas_evaluations > 0);
        } else {
            assert_eq!(caches.overseas_evaluations, 0);
            assert_eq!(turn.reinforced, 1);
            assert_eq!(world.board.cells[90 * 200 + 100].layers, 1);
        }
        assert_eq!(
            world.board.cells[80 * 200 + 100].layers,
            if open { 1 } else { 2 }
        );
        assert_eq!(turn.remaining_ap, 0);
    }
}

#[test]
fn renewed_contact_reallocates_only_after_a_gap() {
    for (third_start, acquired, reinforced) in [(15, 6, 4), (10, 5, 5), (50, 10, 0)] {
        // 戦時10APの初期枠は5。最後の敵を奪ってから一本道を進み、
        // x=14で第三国に接したときは平時の残り6APを拡張2・防衛4に分け直す。
        let mut terrain = vec![0; 2500];
        terrain[510..=530].fill(1);
        terrain[550 + third_start..600].fill(1);
        let mut board = Board::from_terrain(50, 50, &terrain);
        own(&mut board, 10, 10, 1, true);
        own(&mut board, 11, 10, 3, true);
        for x in third_start..50 { own(&mut board, x, 11, 4, true); }
        let (mut cfg, mut world, mut all) = make_world_and_cfg(
            board, [1].into(), [1].into(), [war_pair(1, 3)].into(), HashMap::new(),
        );
        cfg.rules_cfg.initial_core_quota = 0;
        cfg.cost_cfg.claim_cost = 1;
        cfg.cost_cfg.enemy_core_multiplier = 1.0;
        cfg.cost_cfg.reinforce_cost = 1;
        cfg.cost_cfg.core_distance_rate = 0.0;
        cfg.war_adj_by_faction.insert(1, HashSet::from([3]));
        let user = make_user(1, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(false), 10);
        let mut turn = UserTurnState::new(10, 10);
        run_all_mode_for_user(
            &cfg, &mut world, &mut SimCaches::default(), &user, 3, AutoPaintStrategy::Default,
            None, all.get_mut(&1).unwrap(), &mut turn, &mut rand::rngs::StdRng::seed_from_u64(42),
        );
        assert!(world.extinct_set.contains(&3));
        assert_eq!(turn.acquired_cells[&1], (11..11 + acquired).map(|x| (x, 10)).collect::<Vec<_>>());
        assert_eq!((turn.reinforced, turn.remaining_ap), (reinforced, 0));
    }
}

#[test]
fn extinction_refreshes_fallback_borders_in_the_same_turn() {
    for third in [false, true] {
        // 6APの前半で空き地3マスを順に埋め、後半に海越えで最後の敵中核を奪う。
        let mut terrain = vec![0; 50 * 50];
        terrain[510..=514].fill(1);
        terrain[530] = 1;
        if third {
            terrain[531] = 1;
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        own(&mut board, 10, 10, 2, true);
        own(&mut board, 11, 10, 1, true);
        own(&mut board, 30, 10, 3, true);
        if third {
            own(&mut board, 31, 10, 4, true);
        }
        let (mut cfg, mut world, mut candidates) = setup(board);
        cfg.wars.insert(war_pair(1, 3));
        cfg.war_adj_by_faction.insert(1, HashSet::from([3]));
        world.supply_wars.insert(crate::board::war_pair_u16(1, 3));
        cfg.cost_cfg.enemy_core_multiplier = 1.0;
        let mut caches = SimCaches::default();
        let turn = play(
            &cfg,
            &mut world,
            &mut candidates,
            &mut caches,
            6,
            AutoPaintStrategy::Default,
        );
        assert_eq!(
            turn.acquired_cells[&1],
            [(12, 10), (13, 10), (14, 10), (30, 10)]
        );
        assert_eq!(world.extinct_set, HashSet::from([3]));
        assert_eq!(world.extinct_factions, [(3, 1, "no_core")]);
        assert_eq!(world.board.cells[530].faction_id, 1);
        assert_eq!(turn.extinct_cleared_events, [(3, vec![])]);
        assert_eq!(caches.borders.has_contact(1), third);
        assert_eq!(caches.borders.friendly_only(1), !third);
        let mainland: usize = world.board.cells[511..=514]
            .iter()
            .map(|c| usize::from(c.layers - 1))
            .sum();
        let captured = usize::from(world.board.cells[530].layers - 1);
        if third {
            assert_eq!(
                (mainland, captured, turn.reinforced, turn.remaining_ap),
                (0, 1, 1, 1)
            );
        } else {
            assert_eq!(
                (mainland + captured, turn.reinforced, turn.remaining_ap),
                (2, 2, 0)
            );
            assert!(mainland >= 1);
        }
    }
}

#[test]
fn restored_land_connection_reopens_neutral_frontier() {
    let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
    for y in 9..=11 {
        for x in 9..=14 { own(&mut board, x, y, 2, true); }
    }
    own(&mut board, 10, 10, 1, true);
    own(&mut board, 12, 10, 1, false);
    for x in [11, 13] { own(&mut board, x, 10, 0, false); }
    let (cfg, mut world, mut candidates) = setup(board);
    assert!(!candidates.contains(&(13, 10)));
    let mut caches = SimCaches::default();
    let turn = play(&cfg, &mut world, &mut candidates, &mut caches, 2, AutoPaintStrategy::Default);
    assert_eq!(turn.acquired_cells[&1], [(11, 10), (13, 10)]);
}

#[test]
fn isolated_neutral_frontier_does_not_starve_mainland_defense() {
    for (opening, cost) in [(false, 1), (true, 1), (true, 2)] {
        let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
        for y in 9..=11 {
            for x in 9..=11 {
                if !opening || (x, y) != (11, 10) {
                    own(&mut board, x, y, 2, true);
                }
            }
        }
        own(&mut board, 10, 10, 1, true);
        // 600個の無補給飛び地の8近傍は重ならず、合計4,800候補。
        for i in 0..600 {
            own(&mut board, 20 + i % 100 * 4, 20 + i / 100 * 4, 1, false);
        }
        board.get_or_build_terrain_topology();
        let start = std::time::Instant::now();
        let (mut cfg, mut world, mut candidates) = setup(board);
        cfg.rules_cfg.supply_cut_abandon_ticks = 0;
        cfg.cost_cfg.claim_cost = cost;
        let mut caches = SimCaches::default();
        let turn = play(&cfg, &mut world, &mut candidates, &mut caches, 1, AutoPaintStrategy::Default);
        eprintln!("frontier opening={opening} cost={cost} evaluations={} elapsed={:?}",
            caches.adjacent_evaluations, start.elapsed());
        assert_eq!(turn.reinforced, if opening { 0 } else { 1 });
        assert_eq!(world.board.cells[10010].layers, if opening { 1 } else { 2 });
        assert_eq!(turn.remaining_ap, i64::from(opening && cost == 2));
        assert_eq!(world.board.cells[10011].faction_id, if !opening { 2 } else { u16::from(cost == 1) });
        assert!(caches.adjacent_evaluations <= 2);
        if opening && cost == 2 {
            assert!(candidates.contains(&(11, 10)));
            let next = play(&cfg, &mut world, &mut candidates, &mut caches, 2, AutoPaintStrategy::Default);
            assert_eq!(next.acquired_cells[&1], [(11, 10)]);
        }
    }
}

#[test]
fn unaffordable_frontier_preserves_candidates_for_the_next_member() {
    // 長さ600の本土2本の両側に、合計2,399マスの合法な空き地を置く。
    let mut board = Board::from_terrain(600, 50, &vec![1; 600 * 50]);
    for y in [10, 30] {
        for x in 0..600 {
            own(&mut board, x, y, 1, true);
        }
    }
    own(&mut board, 0, 9, 2, true);
    let (mut cfg, mut world, mut candidates) = setup(board);
    cfg.cost_cfg.claim_cost = 5;
    let mut caches = SimCaches::default();
    let run = |uid,
               ap,
               support: bool,
               world: &mut SimWorld,
               candidates: &mut FactionCandidates,
               caches: &mut SimCaches| {
        world.board.disable_alliance_support = !support;
        let user = make_user(
            uid,
            1,
            AutoPaintMode::All,
            AutoPaintStrategy::Default,
            Some(support),
            ap,
        );
        let mut turn = UserTurnState::new(ap, ap);
        run_all_mode_for_user(
            &cfg,
            world,
            caches,
            &user,
            2,
            AutoPaintStrategy::Default,
            None,
            candidates,
            &mut turn,
            &mut rand::rngs::StdRng::seed_from_u64(uid as u64),
        );
        turn
    };
    for uid in 1..=4 {
        let turn = run(uid, 1, false, &mut world, &mut candidates, &mut caches);
        assert_eq!(
            (turn.remaining_ap, turn.painted, turn.reinforced),
            (1, 0, 0)
        );
        assert!(world.changed_cells.is_empty());
        assert!(world
            .board
            .cells
            .iter()
            .filter(|c| c.faction_id == 1)
            .all(|c| c.layers == 1));
        for y in [9, 11, 29, 31] {
            for x in 0..600 {
                if (x, y) != (0, 9) {
                    assert!(candidates.contains(&(x, y)));
                }
            }
        }
    }
    let calls = caches.adjacent_evaluations;
    eprintln!("measure=adjacent users=4 evaluations={calls}");
    let next = run(5, 5, true, &mut world, &mut candidates, &mut caches);
    assert_eq!(
        (next.remaining_ap, next.painted, next.reinforced),
        (0, 1, 0)
    );
    assert_eq!(next.acquired_cells[&1].len(), 1);
    assert_eq!(calls, 4);
}

#[test]
fn friendly_fallback_matches_explicit_outer_defense() {
    // 友好国の環の内側に5×5の自領を配置。16APなら外周だけをちょうど1層強化できる。
    let run = |strategy, support: bool| {
        let mut terrain = vec![0; 50 * 50];
        for y in 9..=15 {
            terrain[50 * y + 9..=50 * y + 15].fill(1);
        }
        let mut board = Board::from_terrain(50, 50, &terrain);
        for y in 9..=15 {
            for x in 9..=15 {
                let friend = x == 9 || x == 15 || y == 9 || y == 15;
                own(
                    &mut board,
                    x,
                    y,
                    if friend { 2 } else { 1 },
                    friend || (x, y) == (12, 12),
                );
            }
        }
        let (cfg, mut world, mut candidates) = setup(board);
        world.board.disable_alliance_support = !support;
        let mut caches = SimCaches::default();
        let turn = play(&cfg, &mut world, &mut candidates, &mut caches, 16, strategy);
        assert!(turn.acquired_cells.is_empty());
        let mut layers = Vec::new();
        for y in 10..=14 {
            for x in 10..=14 {
                let cell = world.board.cells[world.board.idx(x, y)];
                assert_eq!(cell.faction_id, 1);
                layers.push(cell.layers);
            }
        }
        (layers, turn.reinforced, 16 - turn.remaining_ap)
    };
    let defense = run(AutoPaintStrategy::Defend, false);
    let fallback = run(AutoPaintStrategy::Default, false);
    assert_eq!(fallback, defense);
    assert_eq!(
        fallback,
        (
            vec![2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 1, 1, 1, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2,],
            16,
            16
        )
    );
    assert_eq!(run(AutoPaintStrategy::Default, true), (vec![1; 25], 0, 0));
}

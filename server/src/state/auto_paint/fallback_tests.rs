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

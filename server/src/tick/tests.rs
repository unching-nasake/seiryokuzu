use super::*;
use crate::board::OLD_CORE_TTL_TICKS;
use std::sync::Arc;

#[tokio::test]
async fn natural_capture_breaks_third_party_siege_before_recapture() {
    use crate::db;
    let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
    let (s, a, p, b) = (1, 2, 3, 4);
    let wars = HashSet::from([(s,b), (a,b), (p,b)]);
    let colors = HashMap::from([(s,1), (a,2), (p,3), (b,4)]);
    let mut support = SeaSupplySupport::new();
    support.insert((s,b), Arc::from([a,p]));
    support.insert((a,b), Arc::from([s]));
    support.insert((p,b), Arc::from([s]));
    // 中央のAをBが囲み、その外周をPとSが囲む。遠方にも別のAの包囲を残す。
    for cx in [10usize, 30] {
        for y in 8usize..=12 {
            for x in cx-2..=cx+2 {
                let idx = board.idx(x,y);
                let owner = match x.abs_diff(cx).max(y.abs_diff(10)) {
                    0 => a,
                    1 => b,
                    _ if cx == 30 => continue,
                    _ if x == 8 => s,
                    _ => p,
                };
                board.cells[idx].faction_id = owner;
                board.cells[idx].layers = 1;
                board.cells[idx].set_core(owner == p || owner == s || (cx == 30 && owner == b));
                if owner == a || (owner == b && cx == 10) {
                    board.cell_encirclement.insert(idx, CellEncirclement {
                        owner_faction_id: owner, ticks: if owner == a { 5 } else { 9 },
                    });
                }
            }
        }
    }
    let center = board.idx(10,10);
    let remote = board.idx(30,10);
    let pool = db::init_memory_db().await.unwrap();
    let prev = (*board.cell_encirclement).clone();
    let mut tx = db::begin_immediate(&pool).await.unwrap();
    db::replace_encirclement_in_tx(&mut tx, 1, &prev).await.unwrap();
    let tick = |board: &mut Board| run_board_tick_step1(board, 100, 10, 10, 10, 0, &wars, &colors, Some(&support));
    let report = tick(&mut board);
    assert_eq!(report.encircled_captures, 8);
    assert_eq!(board.cells[center+1].faction_id, p);
    assert!(!board.cell_encirclement.contains_key(&center));
    assert_eq!(board.cell_encirclement[&remote].ticks, 6);
    db::sync_encirclement_diff_in_tx(&mut tx, 1, &db::prepare_encirclement_diff(&prev, &board.cell_encirclement)).await.unwrap();
    tx.commit().await.unwrap();
    let rows: Vec<i64> = sqlx::query_scalar("SELECT cell_idx FROM cell_encirclement")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(rows, vec![remote as i64]);
    for (idx, record) in prev {
        if record.owner_faction_id == b { board.cells[idx].faction_id = b; }
    }
    tick(&mut board);
    assert_eq!(board.cell_encirclement[&center].ticks, 1);
}

#[test]
fn old_core_expiry_preserves_order_and_dirty_chunks_across_threads() {
    let run = |threads| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| {
            let mut board = Board::from_terrain(500, 200, &vec![1; 100_000]);
            let _ = board.take_dirty_chunks();
            for (x, y, ttl) in [(499, 24, 1), (0, 25, 2), (1, 25, 1), (499, 199, 17)] {
                let idx = board.idx(x, y);
                board.cells[idx].old_core_faction = 7;
                board.cells[idx].set_old_core_ttl(ttl);
            }
            board.cells[0].terrain = 0;
            board.cells[0].set_old_core_ttl(1);
            let (changes, expired) = run_board_tick_expire_old_cores(&mut board);
            assert_eq!(expired, 2);
            assert_eq!(board.cells[0].old_core_ttl(), 1);
            assert_eq!(board.dirty_chunk_ids(), vec![0, 9, 39]);
            let actual: Vec<_> = changes
                .iter()
                .map(|&(x, y, c)| (x, y, c.old_core_ttl(), c.old_core_faction))
                .collect();
            assert_eq!(
                actual,
                vec![(499, 24, 0, 0), (0, 25, 1, 7), (1, 25, 0, 0), (499, 199, 16, 7)]
            );
            (board.cells, changes)
        })
    };
    assert_eq!(run(1), run(2));
}

#[test]
fn large_faction_stats_count_owned_land_and_cores() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for (i, cell) in board.cells.iter_mut().enumerate() {
        cell.faction_id = (i % 15 + 1) as u16;
        cell.set_core(i % 4 == 0);
    }
    let stats = collect_faction_stats(&board.cells, board.width);
    assert_eq!(stats.len(), 15);
    assert_eq!(stats.values().map(|s| s.0).sum::<u32>(), 500_000);
    assert_eq!(stats.values().map(|s| s.1).sum::<u32>(), 125_000);
    assert_eq!(stats[&1], (33_334, 8_334));
    assert_eq!(stats[&15], (33_333, 8_333));
}

#[test]
fn natural_assimilation_takes_10_consecutive_ticks_and_resets_when_isolated() {
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let core_idx = board.idx(10, 10);
    let adj_idx = board.idx(11, 10);
    let iso_idx = board.idx(20, 20);

    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].set_core(true);
    board.cells[adj_idx].faction_id = 1;
    board.cells[iso_idx].faction_id = 1;

    for tick in 1..=9 {
        let r = run_board_tick(&mut board);
        assert_eq!(r.promoted_cores, 0);
        assert!(!board.cells[adj_idx].is_core());
        assert_eq!(board.cells[adj_idx].assimilation_ticks(), tick);
        assert_eq!(board.cells[iso_idx].assimilation_ticks(), 0);
    }

    let r10 = run_board_tick(&mut board);
    assert_eq!(r10.promoted_cores, 1);
    assert!(board.cells[adj_idx].is_core());
    assert_eq!(board.cells[adj_idx].assimilation_ticks(), 0);
    assert_eq!(r10.faction_stats.get(&1), Some(&(3, 2)));

    // 隣接中核マスが奪われると、進行中だった自然中核化カウントは0にリセットされる
    let adj2_idx = board.idx(12, 10);
    board.cells[adj2_idx].faction_id = 1;
    run_board_tick(&mut board);
    assert_eq!(board.cells[adj2_idx].assimilation_ticks(), 1);
    board.cells[adj_idx].faction_id = 2;
    board.cells[adj_idx].set_core(false);
    run_board_tick(&mut board);
    assert_eq!(board.cells[adj2_idx].assimilation_ticks(), 0);
}

#[test]
fn assimilation_and_old_core_ttl_support_up_to_100_ticks() {
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let core_idx = board.idx(10, 10);
    let adj_idx = board.idx(11, 10);
    let old_idx = board.idx(50, 50);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].set_core(true);
    board.cells[adj_idx].faction_id = 1;
    board.cells[old_idx].faction_id = 2;
    board.cells[old_idx].old_core_faction = 1;
    board.cells[old_idx].set_old_core_ttl(100);

    for tick in 1..=99u8 {
        let r = run_board_tick_with_rules(&mut board, 100, 5, 50);
        assert_eq!(r.promoted_cores, 0);
        assert_eq!(r.expired_old_cores, 0);
        assert_eq!(board.cells[adj_idx].assimilation_ticks(), tick);
        assert_eq!(board.cells[old_idx].old_core_ttl(), 100 - tick);
    }
    let r100 = run_board_tick_with_rules(&mut board, 100, 5, 50);
    assert_eq!(r100.promoted_cores, 1);
    assert_eq!(r100.expired_old_cores, 1);
    assert!(board.cells[adj_idx].is_core());
    assert_eq!(board.cells[adj_idx].assimilation_ticks(), 0);
    assert_eq!(board.cells[old_idx].old_core_faction, 0);
    assert_eq!(board.cells[old_idx].old_core_ttl(), 0);
}

#[test]
fn natural_assimilation_starts_after_old_core_expiry() {
    let mut board = Board::from_terrain(50, 50, &[1; 50 * 50]);
    board.cells[0].faction_id = 1;
    board.cells[0].set_core(true);
    board.cells[1].faction_id = 1;
    board.cells[1].old_core_faction = 2;
    board.cells[1].set_old_core_ttl(10);

    board.cells[1].set_assimilation_ticks(9);
    for tick in 1..=20u8 {
        let r = run_board_tick_with_rules(&mut board, 10, 5, 50);
        let cell = board.cells[1];
        assert_eq!(r.expired_old_cores, if tick == 10 { 1 } else { 0 });
        assert_eq!(r.promoted_cores, if tick == 20 { 1 } else { 0 });
        assert_eq!(cell.old_core_ttl(), 10u8.saturating_sub(tick));
        assert_eq!(cell.old_core_faction, if tick < 10 { 2 } else { 0 });
        assert_eq!(cell.assimilation_ticks(), tick.saturating_sub(10) % 10);
        assert_eq!(cell.is_core(), tick == 20);
    }
}

#[test]
fn clearing_old_core_history_discards_progress_before_next_tick() {
    let mut board = Board::from_terrain(50, 50, &[1; 50 * 50]);
    board.cells[0].faction_id = 1;
    board.cells[0].set_core(true);
    board.cells[1].faction_id = 1;
    board.cells[1].old_core_faction = 2;
    board.cells[1].set_old_core_ttl(5);
    board.cells[1].set_assimilation_ticks(9);

    assert!(board.collect_clamp_old_core_ttl_diffs(10).is_empty());
    assert_eq!(board.collect_clamp_old_core_ttl_diffs(3)[0].2.old_core_ttl(), 3);
    let disabled = board.collect_clamp_old_core_ttl_diffs(0);
    let (extinct, _) = board.collect_clear_faction_diffs(2, None);
    let mut merged = Vec::new();
    board.append_clear_old_cores_diffs_for_coords(2, "all", &[], &mut merged);
    assert_eq!(disabled, merged);
    assert_eq!(disabled, extinct);
    assert_eq!(disabled, board.clear_faction_cells_in_place(2));
    assert!(!board.cells[1].is_core());
    assert_eq!(board.cells[1].assimilation_ticks(), 0);
    assert_eq!(board.cells[1].old_core_faction, 0);
    assert_eq!(board.cells[1].old_core_ttl(), 0);
    run_board_tick(&mut board);
    assert_eq!(board.cells[1].assimilation_ticks(), 1);
}

#[test]
fn old_core_history_expires_after_10_ticks() {
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(50, 50);
    board.cells[idx].faction_id = 2;
    board.cells[idx].old_core_faction = 1;
    board.cells[idx].set_old_core_ttl(OLD_CORE_TTL_TICKS);

    for _ in 0..9 {
        let r = run_board_tick(&mut board);
        assert_eq!(r.expired_old_cores, 0);
        assert_eq!(board.cells[idx].old_core_faction, 1);
    }

    let r10 = run_board_tick(&mut board);
    assert_eq!(r10.expired_old_cores, 1);
    assert_eq!(board.cells[idx].old_core_faction, 0);
    assert_eq!(board.cells[idx].old_core_ttl(), 0);
}

#[test]
fn natural_assimilation_progresses_on_diagonal_adjacent_core() {
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let core_idx = board.idx(10, 10);
    let diag_idx = board.idx(11, 11);
    let far_idx = board.idx(20, 20);

    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].set_core(true);
    board.cells[diag_idx].faction_id = 1;
    board.cells[far_idx].faction_id = 1;

    for tick in 1..=9 {
        let r = run_board_tick(&mut board);
        assert_eq!(r.promoted_cores, 0);
        assert!(!board.cells[diag_idx].is_core());
        assert_eq!(board.cells[diag_idx].assimilation_ticks(), tick);
        assert_eq!(board.cells[far_idx].assimilation_ticks(), 0);
    }

    let r10 = run_board_tick(&mut board);
    assert_eq!(r10.promoted_cores, 1);
    assert!(board.cells[diag_idx].is_core());
    assert_eq!(board.cells[diag_idx].assimilation_ticks(), 0);

    // 斜め隣接する中核を失うと進行中カウントが 0 にリセットされる
    let diag2_idx = board.idx(12, 12);
    board.cells[diag2_idx].faction_id = 1;
    run_board_tick(&mut board);
    assert_eq!(board.cells[diag2_idx].assimilation_ticks(), 1);
    board.cells[diag_idx].faction_id = 2;
    board.cells[diag_idx].set_core(false);
    run_board_tick(&mut board);
    assert_eq!(board.cells[diag2_idx].assimilation_ticks(), 0);
}

#[test]
fn overseas_assimilation_promotes_coastal_territory_across_shared_sea() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=8, y=2..=8)
    for y in 2..=8 {
        for x in 2..=8 {
            terrain[y * size + x] = 1;
        }
    }
    // 陸塊B (x=15..=25, y=2..=8)
    for y in 2..=8 {
        for x in 15..=25 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 陸塊A: 中核 (4,4) から沿岸港 (8,4) まで陸続きに領土を繋ぐ
    let core_a = board.idx(4, 4);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    for x in 5..=8 {
        let idx = board.idx(x, 4);
        board.cells[idx].faction_id = 1;
    }

    // 陸塊B: 沿岸 (15,4) に橋頭堡を確保
    let beach_b1 = board.idx(15, 4);
    board.cells[beach_b1].faction_id = 1;

    for tick in 1..=5 {
        let r = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
        assert_eq!(r.promoted_cores, 0);
        assert_eq!(board.cells[beach_b1].assimilation_ticks(), tick);
    }

    // 5 Tick 目以降、陸塊Bの別の沿岸 (25,4) にも領土を置くと同様に海越え進行する
    let beach_b2 = board.idx(25, 4);
    board.cells[beach_b2].faction_id = 1;
    for tick in 6..=9 {
        let r = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
        assert_eq!(r.promoted_cores, 0);
        assert_eq!(board.cells[beach_b1].assimilation_ticks(), tick);
        assert_eq!(board.cells[beach_b2].assimilation_ticks(), tick - 5);
    }

    // 10 Tick 目: 陸塊Aで中核と陸続きの全領土 (5..=8, 4) と海越え沿岸 (15,4) の計5マスが同時に中核へ昇格
    let r10 = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
    assert_eq!(r10.promoted_cores, 5);
    for x in 5..=8 {
        assert!(board.cells[board.idx(x, 4)].is_core());
    }
    assert!(board.cells[beach_b1].is_core());
    assert_eq!(board.cells[beach_b1].assimilation_ticks(), 0);
    assert_eq!(board.cells[beach_b2].assimilation_ticks(), 5);

    // 11 Tick 目: 陸塊Bに中核ができた後も陸上で孤立した別飛び地沿岸 (25,4) は海越え同化を継続し、
    // 中核 (15,4) と陸続きの (16,4), (17,4) は同時に通常同化が進行
    let adj_b1 = board.idx(16, 4);
    let adj_b2 = board.idx(17, 4);
    board.cells[adj_b1].faction_id = 1;
    board.cells[adj_b2].faction_id = 1;
    run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
    assert_eq!(board.cells[beach_b2].assimilation_ticks(), 6);
    assert_eq!(board.cells[adj_b1].assimilation_ticks(), 1);
    assert_eq!(board.cells[adj_b2].assimilation_ticks(), 1);
}

#[test]
fn overseas_assimilation_stops_when_port_or_supply_line_is_cut() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=8 {
        for x in 2..=8 {
            terrain[y * size + x] = 1;
        }
        for x in 15..=20 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    let core_a = board.idx(4, 4);
    let supply_a = board.idx(6, 4);
    let port_a = board.idx(8, 4);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    for x in 5..=8 {
        let idx = board.idx(x, 4);
        board.cells[idx].faction_id = 1;
    }
    let target_b = board.idx(15, 4);
    board.cells[target_b].faction_id = 1;

    // 待機中のマスも陸続き・補給線・発進港として使える。
    for idx in [supply_a, port_a, target_b] {
        board.cells[idx].old_core_faction = 2;
        board.cells[idx].set_old_core_ttl(if idx == target_b { 1 } else { 10 });
    }
    for tick in 1..=4 {
        run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
        assert_eq!(board.cells[supply_a].assimilation_ticks(), 0);
        assert_eq!(board.cells[port_a].assimilation_ticks(), 0);
        assert_eq!(board.cells[board.idx(7, 4)].assimilation_ticks(), tick);
        assert_eq!(board.cells[target_b].assimilation_ticks(), tick - 1);
    }

    // 補給線の中間マスが敵に奪われると対岸カウントは 0 にリセットされる
    board.cells[supply_a].faction_id = 2;
    run_board_tick(&mut board);
    assert_eq!(board.cells[target_b].assimilation_ticks(), 0);

    // 補給線を復旧すると再び進行し、今度は港自体を奪われると再度 0 にリセットされる
    board.cells[supply_a].faction_id = 1;
    run_board_tick(&mut board);
    run_board_tick(&mut board);
    assert_eq!(board.cells[target_b].assimilation_ticks(), 2);

    board.cells[port_a].faction_id = 2;
    run_board_tick(&mut board);
    assert_eq!(board.cells[target_b].assimilation_ticks(), 0);
}

#[test]
fn overseas_assimilation_ignores_separate_sea() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=12, y=2..=12) の内部に閉鎖内陸湖 (x=4..=8, y=4..=8) を配置し、
    // 右下 x=9..=12, y=9..=12 を海にして斜め角 (8,8)<->(9,9) だけ接する斜め1px陸壁 (8,9)/(9,8) を作る
    for y in 2..=12 {
        for x in 2..=12 {
            let is_lake = (4..=8).contains(&x) && (4..=8).contains(&y);
            let is_outer_corner = x >= 9 && y >= 9;
            if !is_lake && !is_outer_corner {
                terrain[y * size + x] = 1;
            }
        }
    }
    // 外海に浮かぶ別陸塊B (x=18..=22, y=18..=22)
    for y in 18..=22 {
        for x in 18..=22 {
            terrain[y * size + x] = 1;
        }
    }

    let mut board = Board::from_terrain(size, size, &terrain);
    // 陸塊Aの左側中核 (3,3) から内陸湖に接する港 (3,4) と外海に面する下側の飛び地沿岸 (6,12) を配置
    let core_a = board.idx(3, 3);
    let lake_port = board.idx(3, 4);
    let outer_sea_enclave = board.idx(6, 12);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    board.cells[lake_port].faction_id = 1;
    board.cells[outer_sea_enclave].faction_id = 1;

    // 陸塊Bの沿岸 (18,18) に領土を配置（港が内陸湖にしか接していないため海越え不可）
    let island_b = board.idx(18, 18);
    board.cells[island_b].faction_id = 1;

    run_board_tick(&mut board);
    assert_eq!(
        board.cells[outer_sea_enclave].assimilation_ticks(),
        0,
        "内陸湖の港から別海域（外海）に面する同陸塊の飛び地沿岸へは海越え同化しないべきです"
    );
    assert_eq!(
        board.cells[island_b].assimilation_ticks(),
        0,
        "斜め1px陸壁で隔てられた内陸湖の港から外海の別島へは海越え同化しないべきです"
    );
}

#[test]
fn overseas_assimilation_works_for_same_landmass_enclave_and_blocks_connected_coast() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 1つの大きな大陸 (x=2..=30, y=4..=16) を配置し、北側 y=0..=3 を外海、内部に閉鎖内陸湖 (x=20..=24, y=10..=14) を作る
    for y in 4..=16 {
        for x in 2..=30 {
            let is_lake = (20..=24).contains(&x) && (10..=14).contains(&y);
            if !is_lake {
                terrain[y * size + x] = 1;
            }
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 本土: 中核 (4, 6) から北の外海沿岸発進港 (4, 4) まで連結し、さらに東へ距離8 (x=5..=10, y=4) まで陸続きに伸ばす
    let core = board.idx(4, 6);
    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);
    for y in 4..=5 {
        let idx = board.idx(4, y);
        board.cells[idx].faction_id = 1;
    }
    for x in 5..=10 {
        let idx = board.idx(x, 4);
        board.cells[idx].faction_id = 1;
    }
    let connected_far_coast = board.idx(10, 4); // 中核から距離6 (max_distance=3 超の陸続き沿岸)

    // 同一大陸の飛び地1: 外海に面する沿岸 (16, 4) とその内陸 (16, 5)
    let enclave_coast = board.idx(16, 4);
    let enclave_inland = board.idx(16, 5);
    board.cells[enclave_coast].faction_id = 1;
    board.cells[enclave_inland].faction_id = 1;

    // 同一大陸の飛び地2: 別海域（内陸湖）にしか面していない沿岸 (20, 9)
    let lake_enclave = board.idx(20, 9);
    board.cells[lake_enclave].faction_id = 1;

    // 同一大陸の飛び地3: 途中で本土と陸続きになる検証用の外海沿岸 (13, 4)
    let bridge_enclave = board.idx(13, 4);
    board.cells[bridge_enclave].faction_id = 1;

    // 1〜2 Tick 目 (max_distance=3):
    // - 同一大陸の外海飛び地沿岸 (16,4), (13,4) は海越え同化が進行
    // - 飛び地内陸 (16,5)・陸続き遠方沿岸 (10,4)・別海域飛び地 (20,9) は進行しない
    for tick in 1..=2 {
        run_board_tick_with_rules(
            &mut board,
            ASSIMILATION_REQUIRED_TICKS,
            3,
            DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
        );
        assert_eq!(board.cells[enclave_coast].assimilation_ticks(), tick);
        assert_eq!(board.cells[bridge_enclave].assimilation_ticks(), tick);
        assert_eq!(board.cells[enclave_inland].assimilation_ticks(), 0);
        assert_eq!(
            board.cells[connected_far_coast].assimilation_ticks(),
            0,
            "本土と陸続きの遠方沿岸は max_distance を超えるため海越え同化しないべきです"
        );
        assert_eq!(
            board.cells[lake_enclave].assimilation_ticks(),
            0,
            "別海域（内陸湖）の飛び地沿岸は海越え同化しないべきです"
        );
    }

    // 3 Tick 目直前: (11,4), (12,4) を埋めて bridge_enclave (13,4) を本土と陸続きにすると距離制限外のためリセット
    let b1 = board.idx(11, 4);
    let b2 = board.idx(12, 4);
    board.cells[b1].faction_id = 1;
    board.cells[b2].faction_id = 1;
    run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        3,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(
        board.cells[bridge_enclave].assimilation_ticks(),
        0,
        "本土と陸続きになった遠方沿岸は飛び地でなくなるためリセットされるべきです"
    );
    assert_eq!(board.cells[enclave_coast].assimilation_ticks(), 3);

    // 10 Tick 目で同一大陸の飛び地沿岸 (16,4) が中核に昇格し、11 Tick 目から内陸 (16,5) の通常同化が始まる
    for _ in 4..=10 {
        run_board_tick_with_rules(
            &mut board,
            ASSIMILATION_REQUIRED_TICKS,
            3,
            DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
        );
    }
    assert!(board.cells[enclave_coast].is_core());
    assert_eq!(board.cells[enclave_inland].assimilation_ticks(), 0);

    run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        3,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(board.cells[enclave_inland].assimilation_ticks(), 1);
}

#[test]
fn overseas_assimilation_respects_max_distance_from_existing_core() {
    let size = 100;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=5..=15, y=5..=15) と長距離半島 (x=16..=70, y=10)
    for y in 5..=15 {
        for x in 5..=15 {
            terrain[y * size + x] = 1;
        }
    }
    for x in 16..=70 {
        terrain[10 * size + x] = 1;
    }
    // 対岸の飛び地島群:
    // - (60, 12): 既存中核 (10,10) からチェビシェフ距離 50 (y 方向は 2 だが max(|dx|,|dy|)=50)
    // - (61, 12): 距離 51
    // - (60, 60): 斜めチェビシェフ距離 50
    // - (75, 10): 発進港 (70,10) 至近だが既存中核 (10,10) から距離 65
    for &(tx, ty) in &[(60, 12), (61, 12), (60, 60), (75, 10)] {
        terrain[ty * size + tx] = 1;
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    let core_a = board.idx(10, 10);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    // 陸塊Aから発進港 (70, 10) まで陸続きで連結
    for x in 11..=70 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 1;
    }

    let target_50 = board.idx(60, 12);
    let target_51 = board.idx(61, 12);
    let target_diag_50 = board.idx(60, 60);
    let target_65_near_port = board.idx(75, 10);
    for idx in [target_50, target_51, target_diag_50, target_65_near_port] {
        board.cells[idx].faction_id = 1;
    }

    // 上限 50 マス制限: 距離 50 (target_50, target_diag_50) は進行し、51 / 65 は対象外
    run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        DEFAULT_ASSIMILATION_MAX_DISTANCE,
        50,
    );
    assert_eq!(board.cells[target_50].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_diag_50].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_51].assimilation_ticks(), 0);
    assert_eq!(
        board.cells[target_65_near_port].assimilation_ticks(),
        0,
        "発進港の近くでも既存中核から距離50を超える飛び地は海越え同化しないべきです"
    );

    // 上限を 49 に縮めると距離 50 の進行カウントは 0 にリセットされる
    run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, 49);
    assert_eq!(board.cells[target_50].assimilation_ticks(), 0);
    assert_eq!(board.cells[target_diag_50].assimilation_ticks(), 0);

    // 0（無制限）なら距離 51 / 65 も海越え同化が進行する
    run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, 0);
    assert_eq!(board.cells[target_50].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_51].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_diag_50].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_65_near_port].assimilation_ticks(), 1);
}

#[test]
fn overseas_assimilation_distance_covers_grid_lookup_full_chunk_and_lazy_indexing() {
    let size = 200; // 4x4 = 16 チャンク (CHUNK_SIZE=50)
    let mut terrain = vec![0u8; size * size];

    // 勢力1の中核を 10 チャンクに分散配置（max_dist=40 のとき range_chunks <= 9 < 10 となりグリッド走査分岐を踏む）
    let f1_cores = [
        (10usize, 10usize),
        (20, 20), // チャンク (0,0): 実境界箱 [10..=20, 10..=20]
        (60, 10), // (1,0)
        (110, 10), // (2,0)
        (160, 10), // (3,0)
        (10, 60), // (0,1)
        (60, 60), // (1,1)
        (110, 60), // (2,1)
        (160, 60), // (3,1)
        (10, 110), // (0,2)
        (51, 110), // (1,2): (60,110) と合わせて境界箱 [51..=60, 110..=110]
        (60, 110),
    ];
    // 勢力1の飛び地沿岸ターゲット（周囲が海の1マス島）:
    // - (25, 25): チャンク (0,0) の実境界箱全体が距離 15 <= 40 のため完全包含高速パスで true
    // - (100, 110): チャンク (1,2) は (51,110) が距離 49 > 40 のため境界パスへ進み、(60,110) が距離 40 で true
    // - (101, 110): 最寄り中核 (60,110) から距離 41 > 40 のため false
    let target_full_chunk_pos = (25usize, 25usize);
    let target_boundary_hit_pos = (100usize, 110usize);
    let target_boundary_miss_pos = (101usize, 110usize);

    // 勢力2: 中核＋陸続き非中核のみで飛び地沿岸なし（索引構築がスキップされるべき勢力）
    let f2_core_pos = (190usize, 190usize);
    let f2_adj_pos = (191usize, 190usize);

    for &(x, y) in f1_cores
        .iter()
        .chain(&[
            target_full_chunk_pos,
            target_boundary_hit_pos,
            target_boundary_miss_pos,
            f2_core_pos,
            f2_adj_pos,
        ])
    {
        terrain[y * size + x] = 1;
    }

    let mut board = Board::from_terrain(size, size, &terrain);
    for &(x, y) in &f1_cores {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].set_core(true);
    }
    let target_full_chunk = board.idx(target_full_chunk_pos.0, target_full_chunk_pos.1);
    let target_boundary_hit = board.idx(target_boundary_hit_pos.0, target_boundary_hit_pos.1);
    let target_boundary_miss =
        board.idx(target_boundary_miss_pos.0, target_boundary_miss_pos.1);
    for idx in [target_full_chunk, target_boundary_hit, target_boundary_miss] {
        board.cells[idx].faction_id = 1;
    }

    let f2_core = board.idx(f2_core_pos.0, f2_core_pos.1);
    let f2_adj = board.idx(f2_adj_pos.0, f2_adj_pos.1);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].set_core(true);
    board.cells[f2_adj].faction_id = 2;

    // 飛び地沿岸を持つ勢力1のみ索引化され、飛び地がない勢力2は索引スキップされること
    let (ctx, _) = build_assimilation_context(&board.cells, size, size, 5, 40, None)
        .expect("中核と非中核の両方があるためコンテキストが生成されるべきです");
    let f1_clusters: HashSet<u32> = f1_cores
        .iter()
        .map(|&(x, y)| ctx.core_cluster_id[y * size + x])
        .collect();
    let f1_indexed_cids: HashSet<usize> = f1_clusters
        .iter()
        .filter_map(|cid| ctx.cluster_core_chunks.get(cid))
        .flat_map(|m| m.keys().copied())
        .collect();
    assert_eq!(f1_indexed_cids.len(), 10);
    let f2_cluster = ctx.core_cluster_id[f2_core];
    assert!(
        !ctx.cluster_core_chunks.contains_key(&f2_cluster),
        "飛び地沿岸を持たない勢力は海越え距離索引を構築しないべきです"
    );

    run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, 40);
    assert_eq!(board.cells[target_full_chunk].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_boundary_hit].assimilation_ticks(), 1);
    assert_eq!(board.cells[target_boundary_miss].assimilation_ticks(), 0);
    assert_eq!(board.cells[f2_adj].assimilation_ticks(), 1);
}

#[test]
fn overseas_assimilation_only_targets_coastal_cells_on_target_landmass() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=8 {
        for x in 2..=8 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 10..=20 {
        for x in 15..=25 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    let core_a = board.idx(4, 4);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    for x in 5..=8 {
        let idx = board.idx(x, 4);
        board.cells[idx].faction_id = 1;
    }

    // 陸塊Bの沿岸 (15,15) と内陸 (18,15) にそれぞれ配置
    let target_coast = board.idx(15, 15);
    let target_inland = board.idx(18, 15);
    board.cells[target_coast].faction_id = 1;
    board.cells[target_inland].faction_id = 1;

    run_board_tick(&mut board);
    assert_eq!(board.cells[target_coast].assimilation_ticks(), 1);
    assert_eq!(
        board.cells[target_inland].assimilation_ticks(),
        0,
        "対岸陸塊でも海に4近傍で接していない内陸マスは海越え同化しないべきです"
    );
}

#[test]
fn natural_assimilation_progresses_across_connected_cluster_and_resets_on_cut() {
    let size = 50;
    let mut board = Board::from_terrain(size, size, &vec![1u8; size * size]);
    let core = board.idx(10, 10);
    let c1 = board.idx(11, 10);
    let c2 = board.idx(12, 11); // 斜め8近傍接続
    let c3 = board.idx(13, 11);
    let isolated = board.idx(20, 20);

    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);
    for idx in [c1, c2, c3, isolated] {
        board.cells[idx].faction_id = 1;
    }

    // 1〜3 Tick 目: 中核と陸続きの c1, c2, c3 はすべて同時に同化が進み、孤立マスは 0 のまま
    for tick in 1..=3 {
        let r = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
        assert_eq!(r.promoted_cores, 0);
        assert_eq!(board.cells[c1].assimilation_ticks(), tick);
        assert_eq!(board.cells[c2].assimilation_ticks(), tick);
        assert_eq!(board.cells[c3].assimilation_ticks(), tick);
        assert_eq!(board.cells[isolated].assimilation_ticks(), 0);
    }

    // 連結の中継点 c1 が奪われると、切り離された c2, c3 は同化カウントが 0 にリセットされる
    board.cells[c1].faction_id = 2;
    run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
    assert_eq!(board.cells[c2].assimilation_ticks(), 0);
    assert_eq!(board.cells[c3].assimilation_ticks(), 0);

    // 再度 c1 を自勢力で繋ぎ直すと、c1, c2, c3 の3マスが同時に 1..=10 で進行し一斉に中核へ昇格する
    board.cells[c1].faction_id = 1;
    board.cells[c1].set_assimilation_ticks(0);
    for tick in 1..=9 {
        let r = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
        assert_eq!(r.promoted_cores, 0);
        for idx in [c1, c2, c3] {
            assert_eq!(board.cells[idx].assimilation_ticks(), tick);
        }
    }
    let r10 = run_board_tick_with_rules(&mut board, ASSIMILATION_REQUIRED_TICKS, 5, DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE);
    assert_eq!(r10.promoted_cores, 3);
    for idx in [c1, c2, c3] {
        assert!(board.cells[idx].is_core());
        assert_eq!(board.cells[idx].assimilation_ticks(), 0);
    }
    assert!(!board.cells[isolated].is_core());
}

#[test]
fn natural_assimilation_respects_max_distance_and_resets_beyond_limit() {
    let size = 50;
    let mut board = Board::from_terrain(size, size, &vec![1u8; size * size]);
    let core = board.idx(10, 10);
    let d1 = board.idx(11, 10);
    let d2 = board.idx(12, 10);
    let d3 = board.idx(13, 10);

    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);
    for idx in [d1, d2, d3] {
        board.cells[idx].faction_id = 1;
    }

    // max_distance=2: 1〜9 Tick は距離1・2のみ進行し、距離3は0のまま
    for tick in 1..=9 {
        let r = run_board_tick_with_rules(
            &mut board,
            ASSIMILATION_REQUIRED_TICKS,
            2,
            DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
        );
        assert_eq!(r.promoted_cores, 0);
        assert_eq!(board.cells[d1].assimilation_ticks(), tick);
        assert_eq!(board.cells[d2].assimilation_ticks(), tick);
        assert_eq!(board.cells[d3].assimilation_ticks(), 0);
    }

    // 10 Tick 目で d1, d2 が昇格（d3 はこの Tick ではまだ距離3のまま未昇格）
    let r10 = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        2,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(r10.promoted_cores, 2);
    assert!(board.cells[d1].is_core());
    assert!(board.cells[d2].is_core());
    assert!(!board.cells[d3].is_core());
    assert_eq!(board.cells[d3].assimilation_ticks(), 0);

    // d2 が中核化した次の Tick から d3（距離1）の進行が開始する
    let r11 = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        2,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(r11.promoted_cores, 0);
    assert_eq!(board.cells[d3].assimilation_ticks(), 1);

    // さらに隣の d4（距離2）も進行させ、途中で上限を 1 に縮めると d4 だけ 0 にリセットされる
    let d4 = board.idx(14, 10);
    board.cells[d4].faction_id = 1;
    run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        2,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(board.cells[d3].assimilation_ticks(), 2);
    assert_eq!(board.cells[d4].assimilation_ticks(), 1);

    run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        1,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(board.cells[d3].assimilation_ticks(), 3);
    assert_eq!(board.cells[d4].assimilation_ticks(), 0);
}

#[test]
fn natural_assimilation_max_distance_zero_is_unlimited() {
    let size = 50;
    let mut board = Board::from_terrain(size, size, &vec![1u8; size * size]);
    let core = board.idx(5, 10);
    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);

    // 距離1〜10まで一列に連結
    for dx in 1..=10 {
        let idx = board.idx(5 + dx, 10);
        board.cells[idx].faction_id = 1;
    }

    let r = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        0,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(r.promoted_cores, 0);
    for dx in 1..=10 {
        assert_eq!(board.cells[board.idx(5 + dx, 10)].assimilation_ticks(), 1);
    }
}

#[test]
fn overseas_assimilation_port_ignores_max_distance_while_land_assimilation_respects_it() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=12, y=2..=8)
    for y in 2..=8 {
        for x in 2..=12 {
            terrain[y * size + x] = 1;
        }
    }
    // 陸塊B (x=18..=24, y=2..=8)
    for y in 2..=8 {
        for x in 18..=24 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 陸塊A: 中核 (6, 4) から沿岸発進港 (12, 4) まで距離6で連結
    let core_a = board.idx(6, 4);
    board.cells[core_a].faction_id = 1;
    board.cells[core_a].set_core(true);
    for x in 7..=12 {
        let idx = board.idx(x, 4);
        board.cells[idx].faction_id = 1;
    }

    // 陸塊Bの沿岸 (18, 4)
    let beach_b = board.idx(18, 4);
    board.cells[beach_b].faction_id = 1;

    // max_distance=2 でも陸塊Aの沿岸(12,4)は発進港として機能し、陸塊Bの沿岸で海越え同化が進む
    let r = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        2,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    assert_eq!(r.promoted_cores, 0);
    assert_eq!(board.cells[board.idx(7, 4)].assimilation_ticks(), 1);
    assert_eq!(board.cells[board.idx(8, 4)].assimilation_ticks(), 1);
    for x in 9..=12 {
        assert_eq!(
            board.cells[board.idx(x, 4)].assimilation_ticks(),
            0,
            "陸続き同化は max_distance=2 を超える距離では進行しないべきです (x={})",
            x
        );
    }
    assert_eq!(
        board.cells[beach_b].assimilation_ticks(),
        1,
        "海越え発進港は max_distance に制限されず有効であるべきです"
    );
}

#[test]
#[ignore]
fn bench_1000_tick_and_painter_scan() {
    let params = crate::map_gen::MapGenParams {
        width: 1000, height: 1000,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 12345,
    };
    let terrain = crate::map_gen::generate_terrain(&params);
    let mut board = Board::from_terrain(1000, 1000, &terrain);

    // 8勢力の中核・非中核領土と塗りプレイヤーIDを陸地マスへ配置
    let mut land_counter = 0usize;
    for idx in 0..board.cells.len() {
        if board.cells[idx].is_land() {
            let fid = ((land_counter % 8) + 1) as u16;
            board.cells[idx].faction_id = fid;
            if land_counter % 20 < 8 {
                board.cells[idx].set_core(true);
            }
            board.cell_painters[idx] = ((land_counter % 64) + 1) as u32;
            land_counter += 1;
        }
    }

    let t1 = std::time::Instant::now();
    let r1 = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        DEFAULT_ASSIMILATION_MAX_DISTANCE,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    let tick_cold_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = std::time::Instant::now();
    let r2 = run_board_tick_with_rules(
        &mut board,
        ASSIMILATION_REQUIRED_TICKS,
        DEFAULT_ASSIMILATION_MAX_DISTANCE,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    );
    let tick_warm_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = std::time::Instant::now();
    let painter_counts = board.collect_painter_counts();
    let painter_counts_ms = t3.elapsed().as_secs_f64() * 1000.0;

    let t4 = std::time::Instant::now();
    let clear_faction_diffs = board.collect_clear_faction_diffs(1, None).1;
    let clear_faction_ms = t4.elapsed().as_secs_f64() * 1000.0;

    let t5 = std::time::Instant::now();
    let clear_user_diffs = board.collect_clear_user_painter_diffs(1);
    let clear_user_ms = t5.elapsed().as_secs_f64() * 1000.0;

    println!(
        "bench_1000: land_cells={}, tick_cold_ms={:.2} (changed={}), tick_warm_ms={:.2} (changed={}), painter_counts_ms={:.2} (users={}), clear_faction_ms={:.2} (diffs={}), clear_user_ms={:.2} (diffs={})",
        land_counter,
        tick_cold_ms,
        r1.changed_cells.len(),
        tick_warm_ms,
        r2.changed_cells.len(),
        painter_counts_ms,
        painter_counts.len(),
        clear_faction_ms,
        clear_faction_diffs.len(),
        clear_user_ms,
        clear_user_diffs.len(),
    );
}

#[test]
fn assimilation_merges_factions_across_row_groups_and_reuses_topology() {
    let mut board = Board::from_terrain(500, 200, &vec![1; 100_000]);
    let core = board.idx(20, 24);
    let adjacent = board.idx(20, 25);
    board.cells[core].faction_id = 7;
    board.cells[core].set_core(true);
    board.cells[adjacent].faction_id = 8;
    let topology = board.get_or_build_terrain_topology();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
    let context = |cells: &[Cell]| {
        build_assimilation_context(cells, 500, 200, 3, 3, Some(&topology))
    };
    assert!(pool.install(|| context(&board.cells)).is_none());
    board.cells[adjacent].faction_id = 7;
    let (parallel, rebuilt) = pool.install(|| context(&board.cells)).unwrap();
    assert!(rebuilt.is_none());
    assert!(parallel.land_assimilatable[adjacent]);
    let serial_pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let (serial, _) = serial_pool.install(|| context(&board.cells)).unwrap();
    assert_eq!(parallel.land_assimilatable, serial.land_assimilatable);
}

#[test]
fn mixed_terrain_assimilation_reuses_and_invalidates_topology_across_pools() {
    const WIDTH: usize = 500;
    const HEIGHT: usize = 250;
    let idx = |x: usize, y: usize| y * WIDTH + x;
    // 非対称な二つの海を幅1マスの水路で結ぶ。
    let mut open = vec![1u8; WIDTH * HEIGHT];
    for y in 51..=75 {
        open[idx(19, y)..=idx(42, y)].fill(0);
    }
    for y in 76..100 {
        open[idx(37, y)] = 0;
    }
    for y in 100..=130 {
        open[idx(33, y)..=idx(87, y)].fill(0);
    }
    let mut closed = open.clone();
    closed.swap(idx(37, 88), idx(411, 219));

    let serial = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let parallel = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
    // 毎回同じ初期状態から1 Tickだけ進め、地形キャッシュだけを引き継ぐ。
    let run = |pool: &rayon::ThreadPool, terrain: &[u8], cached, connected: bool| {
        pool.install(|| {
            assert_eq!(should_use_parallel_scan(terrain.len()), pool.current_num_threads() > 1);
            let mut board = Board::from_terrain(WIDTH, HEIGHT, terrain);
            // 中核、陸上の同化対象、発進港、対岸を別々の25行グループに置く。
            for y in 24..=50 {
                board.cells[idx(37, y)].faction_id = 7;
            }
            board.cells[idx(37, 24)].set_core(true);
            board.cells[idx(68, 131)].faction_id = 7;
            if let Some(topology) = cached {
                board.set_terrain_topology(topology);
            }
            let report = run_board_tick_with_rules(&mut board, 10, 3, 150);
            let topology = board.cached_terrain_topology().unwrap();
            let source = topology.sea_region_id[idx(37, 51)];
            let target = topology.sea_region_id[idx(68, 130)];
            assert_ne!(source, 0);
            assert_ne!(target, 0);
            assert_eq!(source == target, connected);
            assert_eq!(board.cells[idx(37, 25)].assimilation_ticks(), 1);
            assert_eq!(board.cells[idx(68, 131)].assimilation_ticks(), u8::from(connected));
            (topology, report.changed_cells, board.cells)
        })
    };

    let (original, open_changes, open_cells) = run(&serial, &open, None, true);
    let (fresh, closed_changes, closed_cells) = run(&serial, &closed, None, false);
    assert_eq!(original.fingerprint.land_count, fresh.fingerprint.land_count);
    assert_ne!(original.fingerprint, fresh.fingerprint);

    for pool in [&serial, &parallel] {
        let (initial, changes, cells) = run(pool, &open, None, true);
        assert_eq!(initial.fingerprint, original.fingerprint);
        assert_eq!(initial.sea_region_id, original.sea_region_id);
        assert_eq!(changes, open_changes);
        assert_eq!(cells, open_cells);

        let (hit, changes, cells) = run(pool, &open, Some(original.clone()), true);
        assert!(Arc::ptr_eq(&hit, &original));
        assert_eq!(changes, open_changes);
        assert_eq!(cells, open_cells);

        let (rebuilt, changes, cells) = run(pool, &closed, Some(hit), false);
        assert!(!Arc::ptr_eq(&rebuilt, &original));
        assert_eq!(rebuilt.fingerprint, fresh.fingerprint);
        assert_eq!(rebuilt.sea_region_id, fresh.sea_region_id);
        assert_eq!(changes, closed_changes);
        assert_eq!(cells, closed_cells);

        let (hit, changes, cells) = run(pool, &closed, Some(rebuilt.clone()), false);
        assert!(Arc::ptr_eq(&hit, &rebuilt));
        assert_eq!(changes, closed_changes);
        assert_eq!(cells, closed_cells);
    }
}

#[test]
fn terrain_topology_cache_hits_and_matches_uncached_result() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=8 {
        for x in 2..=8 {
            terrain[y * size + x] = 1;
        }
        for x in 15..=22 {
            terrain[y * size + x] = 1;
        }
    }
    let mut cached_board = Board::from_terrain(size, size, &terrain);
    let mut uncached_board = Board::from_terrain(size, size, &terrain);
    for b in [&mut cached_board, &mut uncached_board] {
        let core = b.idx(4, 4);
        b.cells[core].faction_id = 1;
        b.cells[core].set_core(true);
        for x in 5..=8 {
            let idx = b.idx(x, 4);
            b.cells[idx].faction_id = 1;
        }
        let beach = b.idx(15, 4);
        b.cells[beach].faction_id = 1;
    }

    assert!(cached_board.cached_terrain_topology().is_none());
    let r1 = run_board_tick(&mut cached_board);
    let topo1 = cached_board
        .cached_terrain_topology()
        .expect("初回 tick でトポロジーキャッシュが生成されるべきです");

    // 2回目 tick では既存の Arc<TerrainTopology> を再利用する
    let r2 = run_board_tick(&mut cached_board);
    let topo2 = cached_board.cached_terrain_topology().unwrap();
    assert!(Arc::ptr_eq(&topo1, &topo2));

    // 毎回キャッシュクリアした場合と全セル・統計が完全一致する
    let u1 = run_board_tick(&mut uncached_board);
    uncached_board.clear_terrain_topology();
    let u2 = run_board_tick(&mut uncached_board);
    assert_eq!(r1.changed_cells, u1.changed_cells);
    assert_eq!(r1.faction_stats, u1.faction_stats);
    assert_eq!(r2.changed_cells, u2.changed_cells);
    assert_eq!(r2.faction_stats, u2.faction_stats);
    assert_eq!(cached_board.cells, uncached_board.cells);
}

#[test]
fn terrain_topology_cache_invalidates_on_direct_terrain_edit() {
    let size = 50;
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
    let core = board.idx(4, 4);
    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);
    let mid = board.idx(5, 4);
    board.cells[mid].faction_id = 1;
    let port = board.idx(6, 4);
    board.cells[port].faction_id = 1;
    let target = board.idx(12, 4);
    board.cells[target].faction_id = 1;

    run_board_tick(&mut board);
    let topo1 = board.cached_terrain_topology().unwrap();
    assert_eq!(board.cells[target].assimilation_ticks(), 1);

    // 2つの陸塊を陸橋で直接繋ぐ（board.cells[idx].terrain を直接変更）
    for x in 7..=11 {
        let idx = board.idx(x, 4);
        board.cells[idx].terrain = 1;
        board.cells[idx].faction_id = 1;
    }
    run_board_tick(&mut board);
    let topo2 = board.cached_terrain_topology().unwrap();
    assert!(
        !Arc::ptr_eq(&topo1, &topo2),
        "terrain ビット変更時はキャッシュが再構築されるべきです"
    );
    assert_ne!(topo1.fingerprint, topo2.fingerprint);
    // 陸橋で中核と陸続き（距離8 > max_distance=5）となり飛び地から外れたため海越え対象からも外れてリセット
    assert_eq!(board.cells[target].assimilation_ticks(), 0);
}

#[test]
fn terrain_topology_cache_clears_on_load_chunk_bytes() {
    let size = 50;
    let terrain = vec![1u8; size * size];
    let mut board = Board::from_terrain(size, size, &terrain);
    let core = board.idx(10, 10);
    board.cells[core].faction_id = 1;
    board.cells[core].set_core(true);
    let adj = board.idx(11, 10);
    board.cells[adj].faction_id = 1;

    run_board_tick(&mut board);
    assert!(board.cached_terrain_topology().is_some());

    let chunk_blob = board.extract_chunk_bytes(0);
    board.load_chunk_bytes(0, &chunk_blob).unwrap();
    assert!(
        board.cached_terrain_topology().is_none(),
        "load_chunk_bytes 実行後はトポロジーキャッシュがクリアされるべきです"
    );
}

#[test]
fn run_board_tick_guards_zero_and_mismatched_board_size() {
    let mut empty = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    empty.width = 0;
    empty.height = 0;
    empty.cells.clear();
    let report_zero = run_board_tick(&mut empty);
    assert!(report_zero.changed_cells.is_empty());
    assert!(report_zero.faction_stats.is_empty());
    assert_eq!(report_zero.promoted_cores, 0);
    assert_eq!(report_zero.expired_old_cores, 0);

    let mut mismatched = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    mismatched.cells.pop();
    let report_mismatch = run_board_tick(&mut mismatched);
    assert!(report_mismatch.changed_cells.is_empty());
    assert!(report_mismatch.faction_stats.is_empty());
}

#[test]
fn run_board_tick_and_faction_stats_match_serial_and_parallel_paths() {
    for size in [100usize, 500usize] {
        let mut terrain = vec![1u8; size * size];
        for x in 0..size {
            terrain[x] = 0;
        }
        let mut board = Board::from_terrain(size, size, &terrain);
        for y in 1..size {
            if y % 3 == 0 {
                let core_idx = board.idx(10, y);
                board.cells[core_idx].faction_id = 1;
                board.cells[core_idx].set_core(true);
                let adj_idx = board.idx(11, y);
                board.cells[adj_idx].faction_id = 1;
            }
            if y % 5 == 0 {
                let idx2 = board.idx(30, y);
                board.cells[idx2].faction_id = 2;
                board.cells[idx2].old_core_faction = 1;
                board.cells[idx2].set_old_core_ttl(1);
            }
        }

        let report = run_board_tick_with_rules(
            &mut board,
            1,
            5,
            DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
        );
        // changed_cells は (y, x) 昇順に整列していること
        assert!(
            report
                .changed_cells
                .windows(2)
                .all(|w| (w[0].1, w[0].0) < (w[1].1, w[1].0)),
            "changed_cells は行・列の昇順であるべきです"
        );
        assert!(report.promoted_cores > 0);
        assert!(report.expired_old_cores > 0);
        assert_eq!(
            report.faction_stats,
            collect_faction_stats(&board.cells, size)
        );
    }
}

#[test]
fn encirclement_captures_isolated_non_core_cluster_after_required_ticks() {
    use crate::board::{war_pair_u16, DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS};

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力2 の 2マス非中核クラスタ (10,10)-(11,10) を勢力1 が8近傍で完全包囲する
    for x in 9..=12 {
        for y in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 3;
            board.cells[idx].layers = 2;
        }
    }
    let target_a = board.idx(10, 10);
    let target_b = board.idx(11, 10);
    for idx in [target_a, target_b] {
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 7;
        board.cells[idx].layers = 4;
        board.cells[idx].set_core(false);
    }
    // 勢力1 の旧中核履歴を target_a に残しておく（陥落時に中核復活することを確認）
    board.cells[target_a].old_core_faction = 1;
    board.cells[target_a].set_old_core_ttl(DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS + 1);
    board.set_painter_in_place(10, 10, 99);
    board.set_painter_in_place(11, 10, 88);
    let _ = board.take_painter_dirty_chunks();

    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();

    // 1〜4 Tick 目: カウントのみ増加し、まだ陥落しない
    for t in 1..DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS {
        let r = run_board_tick_with_encirclement(&mut board, 10, 5, 50, DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS, &wars, &colors);
        assert_eq!(r.encircled_captures, 0);
        assert!(r.encirclement_changed);
        assert_eq!(board.cells[target_a].faction_id, 2);
        assert_eq!(board.cells[target_b].faction_id, 2);
        assert_eq!(board.cell_encirclement.get(&target_a).map(|e| e.ticks), Some(t));
        assert_eq!(board.cell_encirclement.get(&target_b).map(|e| e.ticks), Some(t));
    }

    // 陥落 Tick: 勢力1 へ陥落し、代表色・層数1・塗りプレイヤー0・旧中核復活が適用される
    let capture_report = run_board_tick_with_encirclement(&mut board, 10, 5, 50, DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS, &wars, &colors);
    assert_eq!(capture_report.encircled_captures, 2);
    assert!(capture_report.encirclement_changed);
    assert!(board.cell_encirclement.is_empty());
    assert_eq!(board.cells[target_a].faction_id, 1);
    assert_eq!(board.cells[target_a].color_id, 3);
    assert_eq!(board.cells[target_a].layers, 1);
    assert!(board.cells[target_a].is_core(), "旧中核履歴が残るマスは陥落時に中核復活するべき");
    assert_eq!(board.cells[target_b].faction_id, 1);
    assert_eq!(board.cells[target_b].color_id, 3);
    assert_eq!(board.cells[target_b].layers, 1);
    assert!(!board.cells[target_b].is_core());
    assert_eq!(board.painter_at(10, 10), 0);
    assert_eq!(board.painter_at(11, 10), 0);
    assert_eq!(capture_report.encirclement_capture_details.len(), 1);
    assert_eq!(capture_report.encirclement_capture_details[0].victim_faction_id, 2);
    assert_eq!(capture_report.encirclement_capture_details[0].capturing_faction_id, 1);
    assert_eq!(capture_report.encirclement_capture_details[0].coords.len(), 2);
}

#[test]
fn encirclement_ignores_core_non_war_neutral_island_and_resets_when_relieved_or_disabled() {
    use crate::board::war_pair_u16;

    let mut terrain = vec![1u8; 50 * 50];
    // (40,40) 周囲を海にして孤島を作る
    for x in 39..=41 {
        for y in 39..=41 {
            terrain[y * 50 + x] = 0;
        }
    }
    terrain[40 * 50 + 40] = 1;

    let mut board = Board::from_terrain(50, 50, &terrain);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7), (3, 9)].into_iter().collect();

    // ケース1: 中核を含むクラスタ (10,10)-(11,10) は包囲されない
    for x in 9..=12 {
        for y in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let c1a = board.idx(10, 10);
    let c1b = board.idx(11, 10);
    board.cells[c1a].faction_id = 2;
    board.cells[c1a].set_core(true);
    board.cells[c1b].faction_id = 2;

    // ケース2: 非戦争勢力3 に1マスでも接している (20,10) は包囲されない
    for x in 19..=21 {
        for y in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let c2 = board.idx(20, 10);
    board.cells[c2].faction_id = 2;
    let non_war_neighbor = board.idx(21, 11);
    board.cells[non_war_neighbor].faction_id = 3;

    // ケース3: 孤島 (40,40) は敵と接していないため包囲されない
    let island_idx = board.idx(40, 40);
    board.cells[island_idx].faction_id = 2;

    // ケース4: 完全包囲された (30,10) はカウントが進み、空き地解放で0リセット、再包囲後に0設定でクリアされる
    for x in 29..=31 {
        for y in 9..=11 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let c4 = board.idx(30, 10);
    board.cells[c4].faction_id = 2;

    run_board_tick_with_encirclement(&mut board, 10, 5, 50, 3, &wars, &colors);
    assert!(!board.cell_encirclement.contains_key(&c1a));
    assert!(!board.cell_encirclement.contains_key(&c1b));
    assert!(!board.cell_encirclement.contains_key(&c2));
    assert!(!board.cell_encirclement.contains_key(&island_idx));
    assert_eq!(board.cell_encirclement.get(&c4).map(|e| e.ticks), Some(1));

    // 1マス空き地にして包囲を解くと 0 リセット
    let corner_idx = board.idx(31, 11);
    board.cells[corner_idx].faction_id = 0;
    run_board_tick_with_encirclement(&mut board, 10, 5, 50, 3, &wars, &colors);
    assert!(!board.cell_encirclement.contains_key(&c4));

    // 再包囲して 1 Tick 進めた後、encirclement_capture_ticks = 0 で無効化するとクリアされる
    board.cells[corner_idx].faction_id = 1;
    run_board_tick_with_encirclement(&mut board, 10, 5, 50, 3, &wars, &colors);
    assert_eq!(board.cell_encirclement.get(&c4).map(|e| e.ticks), Some(1));
    let r_disabled = run_board_tick_with_encirclement(&mut board, 10, 5, 50, 0, &wars, &colors);
    assert!(r_disabled.encirclement_changed);
    assert!(board.cell_encirclement.is_empty());
}

#[test]
fn encirclement_joint_enemies_assigns_majority_and_breaks_ties_by_smallest_id() {
    use crate::board::war_pair_u16;

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // (10,10) を勢力2とし、8近傍のうち 5マスを勢力3、3マスを勢力1 で包囲 -> 勢力3 へ陥落
    let target = board.idx(10, 10);
    board.cells[target].faction_id = 2;
    let ring = [
        (9, 9), (10, 9), (11, 9),
        (9, 10),         (11, 10),
        (9, 11), (10, 11), (11, 11),
    ];
    for (i, &(x, y)) in ring.iter().enumerate() {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = if i < 5 { 3 } else { 1 };
    }
    // 同数タイケース: (20,10) を勢力2とし、4マス勢力3・4マス勢力1 -> 勢力ID最小の 1 へ陥落
    let tie_target = board.idx(20, 10);
    board.cells[tie_target].faction_id = 2;
    let tie_ring = [
        (19, 9), (20, 9), (21, 9),
        (19, 10),          (21, 10),
        (19, 11), (20, 11), (21, 11),
    ];
    for (i, &(x, y)) in tie_ring.iter().enumerate() {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = if i < 4 { 3 } else { 1 };
    }

    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2), war_pair_u16(3, 2)]
        .into_iter()
        .collect();
    let colors: HashMap<u16, u8> = [(1, 11), (2, 12), (3, 13)].into_iter().collect();

    // 独立した別の敵（共同参戦支援なし）に囲まれている場合は包囲扱いにならない
    let r_independent = run_board_tick_with_encirclement(&mut board, 10, 5, 50, 1, &wars, &colors);
    assert_eq!(r_independent.encircled_captures, 0);
    assert!(board.cell_encirclement.is_empty());
    assert_eq!(board.cells[target].faction_id, 2);
    assert_eq!(board.cells[tie_target].faction_id, 2);

    // 同じ敵同盟（対勢力2で共同参戦中）に囲まれている場合は包囲成立し、最多隣接・最小IDタイブレークで陥落する
    let mut support: crate::board::SeaSupplySupport = HashMap::new();
    support.insert((1, 2), Arc::from([1u16, 3u16]));
    support.insert((3, 2), Arc::from([1u16, 3u16]));
    let r = super::run_board_tick_with_encirclement_and_support(
        &mut board,
        10,
        5,
        50,
        1,
        &wars,
        &colors,
        Some(&support),
    );
    assert_eq!(r.encircled_captures, 2);
    assert_eq!(board.cells[target].faction_id, 3);
    assert_eq!(board.cells[target].color_id, 13);
    assert_eq!(board.cells[tie_target].faction_id, 1);
    assert_eq!(board.cells[tie_target].color_id, 11);
}

#[test]
fn encirclement_respects_sea_supply_and_natural_assimilation_priority() {
    use crate::board::war_pair_u16;

    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=6, y=2..=6) と 陸塊B (x=12..=18, y=2..=6) の間は同一海域
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
        for x in 12..=18 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();

    // 陸塊Aに勢力2 の中核＋発進港沿岸 (6,4) を配置
    let core_a = board.idx(5, 4);
    let port_a = board.idx(6, 4);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);
    board.cells[port_a].faction_id = 2;

    // 陸塊Bの沿岸 (12,4) に勢力2 の橋頭堡、その陸側周囲をすべて勢力1 で塞ぐ
    for y in 3..=5 {
        for x in 12..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let beach = board.idx(12, 4);
    board.cells[beach].faction_id = 2;

    // 発進港があるため海上補給線が通じており包囲されない（海越え同化も進む）
    let r1 = run_board_tick_with_encirclement(&mut board, 10, 5, 50, 1, &wars, &colors);
    assert_eq!(r1.encircled_captures, 0);
    assert_eq!(board.cells[beach].faction_id, 2);
    assert!(board.cell_encirclement.is_empty());

    // 発進港を奪って海上補給線を断つと、海は壁扱いとなり包囲陥落する
    board.cells[port_a].faction_id = 1;
    board.cells[core_a].faction_id = 2;
    // (5,4) は内陸で海に4近傍で接していないため発進港なし
    let r2 = run_board_tick_with_encirclement(&mut board, 10, 5, 50, 1, &wars, &colors);
    assert_eq!(r2.encircled_captures, 1);
    assert_eq!(board.cells[beach].faction_id, 1);
}

#[test]
fn encirclement_handles_promoted_core_creating_new_port_sea_supply_in_same_tick() {
    use crate::board::war_pair_u16;

    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=4, y=2..=6): 海域1 のみに面する（x=5..=7 は海1）
    // 陸塊C (x=8..=10, y=2..=6): 左端が海1、右端が別の海域2（y=0..49 x=11..13 だが陸塊Cは上下の海を塞ぐため y=0..49 の壁にする）
    // 簡潔に y=0..50 全行で x=8..=10 を陸地にし、x=0..=7（海1）と x=11..=49（海2）を完全に分離する
    for y in 0..size {
        for x in 8..=10 {
            terrain[y * size + x] = 1;
        }
    }
    // 陸塊A (x=2..=4, y=10..=14) in 海1
    for y in 10..=14 {
        for x in 2..=4 {
            terrain[y * size + x] = 1;
        }
    }
    // 陸塊B (x=15..=19, y=10..=14) in 海2
    for y in 10..=14 {
        for x in 15..=19 {
            terrain[y * size + x] = 1;
        }
    }

    let mut board = Board::from_terrain(size, size, &terrain);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();

    // 勢力2 の本拠中核 (4,12) は海1に面する
    let core_a = board.idx(4, 12);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);

    // 陸塊C の海1側沿岸 (8,12) が海越え自然中核化で今 Tick に中核へ昇格し、
    // 同じ陸塊C の海2側沿岸 (10,12) が勢力2 の通常領土 -> 昇格によって海2への発進港が開通する
    let bridge_west = board.idx(8, 12);
    let bridge_mid = board.idx(9, 12);
    let bridge_east = board.idx(10, 12);
    board.cells[bridge_west].faction_id = 2;
    board.cells[bridge_west].set_assimilation_ticks(9);
    board.cells[bridge_mid].faction_id = 2;
    board.cells[bridge_east].faction_id = 2;

    // 陸塊B の海2側沿岸橋頭堡 (15,12) を勢力1 で包囲
    for y in 11..=13 {
        for x in 15..=16 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let beach = board.idx(15, 12);
    board.cells[beach].faction_id = 2;

    // 昇格前コンテキスト（faction_port_seas）には海2が含まれないが、
    // promoted_cores == 1 なので再計算されて海2の発進港が認識され、橋頭堡は包囲陥落しない
    let r = run_board_tick_with_encirclement(&mut board, 10, 5, 50, 1, &wars, &colors);
    assert_eq!(r.promoted_cores, 1);
    assert!(board.cells[bridge_west].is_core());
    assert_eq!(r.encircled_captures, 0);
    assert_eq!(board.cells[beach].faction_id, 2);
    assert!(board.cell_encirclement.is_empty());
}

#[test]
fn overseas_assimilation_continues_for_distant_enclave_coast_after_sibling_promotes_to_core() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // 1つの大陸 (x=2..=40, y=5..=12) を配置し、北側 y=0..=4 を共通外海にする
    for y in 5..=12 {
        for x in 2..=40 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 本土拠点: 中核 (4, 6) と発進港沿岸 (4, 5)
    let home_core = board.idx(4, 6);
    let home_port = board.idx(4, 5);
    board.cells[home_core].faction_id = 1;
    board.cells[home_core].set_core(true);
    board.cells[home_port].faction_id = 1;

    // 飛び地（本土から離れた沿岸 x=20..=29, y=5 と内陸 (29, 6)）
    // 端の (20, 5) だけ先に9/10まで進んでおり、1 Tick 後に中核化する
    for x in 20..=29 {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 1;
    }
    let first_enclave = board.idx(20, 5);
    let inland_enclave = board.idx(29, 6);
    board.cells[first_enclave].set_assimilation_ticks(9);
    board.cells[inland_enclave].faction_id = 1; // 内陸マス

    // 1 Tick 目: (20, 5) が昇格し、他の沿岸 (21..=29, 5) は進捗 1 になる（内陸 (29, 6) は 0）
    let r1 = run_board_tick_with_rules(&mut board, 10, 5, 50);
    assert_eq!(r1.promoted_cores, 1);
    assert!(board.cells[first_enclave].is_core());
    for x in 21..=29 {
        assert_eq!(board.cells[board.idx(x, 5)].assimilation_ticks(), 1);
    }
    assert_eq!(board.cells[inland_enclave].assimilation_ticks(), 0);

    // 2 Tick 目: (20, 5) が中核になっても別クラスタ（本土）の海越え補給線があるため、
    // 距離5超の沿岸 (26..=29, 5) もリセットされず 2 に進む（内陸 (29, 6) は陸続き距離超のため 0）
    let r2 = run_board_tick_with_rules(&mut board, 10, 5, 50);
    assert_eq!(r2.promoted_cores, 0);
    for x in 21..=29 {
        assert_eq!(
            board.cells[board.idx(x, 5)].assimilation_ticks(),
            2,
            "飛び地内の一部が中核化しても別クラスタからの海越え同化がリセットされないこと (x={})",
            x
        );
    }
    assert_eq!(board.cells[inland_enclave].assimilation_ticks(), 0);

    // 10 Tick 目で残り沿岸 (21..=29, 5) もすべて昇格する
    for _ in 3..=10 {
        run_board_tick_with_rules(&mut board, 10, 5, 50);
    }
    for x in 21..=29 {
        assert!(board.cells[board.idx(x, 5)].is_core());
    }

    // 本土と陸続きに繋いだ後、同一クラスタ内の遠い沿岸（距離5超）は海越え対象外となりリセットされる
    for x in 5..=19 {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 1;
    }
    let far_coast = board.idx(35, 5);
    board.cells[far_coast].faction_id = 1;
    board.cells[far_coast].set_assimilation_ticks(5);
    // (35, 5) を本拠クラスタと陸続きに繋ぐ
    for x in 30..=34 {
        let idx = board.idx(x, 5);
        board.cells[idx].faction_id = 1;
    }
    run_board_tick_with_rules(&mut board, 10, 5, 50);
    assert_eq!(
        board.cells[far_coast].assimilation_ticks(),
        0,
        "発進港側と同一クラスタへ陸続きになった遠方沿岸は海越え同化対象外でリセットされること"
    );
}

#[test]
fn overseas_assimilation_distance_uses_only_cores_in_port_connected_cluster() {
    let size = 100;
    let mut terrain = vec![0u8; size * size];
    // x=0..=99 の帯のうち、y=10..=14 に横長大陸を置く（北 y=0..=9 が海域1、南に閉鎖湖を作る）
    for y in 10..=14 {
        for x in 0..size {
            terrain[y * size + x] = 1;
        }
    }
    // 大陸内部の閉鎖内陸湖（海域2）: x=10..=12, y=12..=13 を海にする
    for y in 12..=13 {
        for x in 10..=12 {
            terrain[y * size + x] = 0;
        }
    }
    // 大陸を縦断して東側にもう1つ海を作るため、x=30..=79 の範囲で y=10..=14 を陸にする一方、
    // 南に別の島 (x=10..=14, y=20..=24) ではなく北側の海域1で距離検証する:
    // - 海域1（北側 y=0..=9）に発進港を持つ遠い拠点: 中核 (80, 10)（海域1に面する）
    // - 内陸湖（海域2）にのみ面し海域1には面しない近い拠点: 中核 (10, 14)（海域2にのみ隣接、距離10）
    // ただしこの大陸は y=10..=14 が連続陸地なので、同じ勢力1の領土が接しないよう
    // 遠い拠点は (80, 10) 1マスのみ、近い拠点は (10, 14) 1マスのみにする。
    // 飛び地沿岸ターゲット: (10, 10)（海域1に4近傍で接し、近い中核 (10,14) からは距離4、遠い中核 (80,10) からは距離70）
    // (10, 14) は北 y=13 が海域2（内陸湖）、南 y=15 が海域3 なので、南の島が無い限り y=15..=99 も別海域になる:
    // y=15..=99 も陸にしておけば (10, 14) は内陸湖（海域2）にしか面さない！
    for y in 15..size {
        for x in 0..size {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 遠いクラスタ（海域1に発進港あり）
    let far_core = board.idx(80, 10);
    board.cells[far_core].faction_id = 1;
    board.cells[far_core].set_core(true);

    // 近いクラスタ（内陸湖=海域2 にのみ面しており、海域1には面していない）
    let near_core = board.idx(10, 14);
    board.cells[near_core].faction_id = 1;
    board.cells[near_core].set_core(true);

    // ターゲット（海域1に面する飛び地沿岸）: near_core から距離4だが、far_core からは距離70
    let target = board.idx(10, 10);
    board.cells[target].faction_id = 1;

    // overseas_max_distance = 50: 海域1に発進港を持つクラスタの中核 (80,10) からの距離は70なので届かない
    run_board_tick_with_rules(&mut board, 10, 5, 50);
    assert_eq!(
        board.cells[target].assimilation_ticks(),
        0,
        "別海域のみに面する近い中核との距離ではなく、発進港と同一クラスタの中核距離で制限されるべきです"
    );

    // overseas_max_distance = 70 に広げると進行する
    run_board_tick_with_rules(&mut board, 10, 5, 70);
    assert_eq!(board.cells[target].assimilation_ticks(), 1);
}

#[test]
fn encirclement_respects_allied_sea_supply() {
    let size = 50;
    let mut terrain = vec![0u8; size * size];
    // y=2 のみ海(0)、y=0..=1 と y=3..=9 は陸(1)
    for y in 0..size {
        if y == 2 {
            continue;
        }
        for x in 0..size {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let mut wars = HashSet::new();
    wars.insert(crate::board::war_pair_u16(1, 2));
    wars.insert(crate::board::war_pair_u16(1, 3));
    let colors: HashMap<u16, u8> = [(1, 1), (2, 2), (3, 3)].into_iter().collect();

    // 勢力2 の沿岸橋頭堡 (4,3) を勢力1 で包囲
    for y in 3..=4 {
        for x in 3..=5 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let beach = board.idx(4, 3);
    board.cells[beach].faction_id = 2;

    // 対岸 (4,1) に参戦同盟（勢力3）の中核（発進港）を配置
    let ally_port = board.idx(4, 1);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].set_core(true);

    // 参戦同盟あり: 勢力3 の発進港から海上補給が通り、包囲されない
    let mut support: crate::board::SeaSupplySupport = HashMap::new();
    support.insert((2, 1), std::sync::Arc::from([2u16, 3u16]));
    let r1 = super::run_board_tick_with_encirclement_and_support(
        &mut board,
        10,
        5,
        50,
        1,
        &wars,
        &colors,
        Some(&support),
    );
    assert_eq!(r1.encircled_captures, 0);
    assert_eq!(board.cells[beach].faction_id, 2);
    assert!(board.cell_encirclement.is_empty());

    // 参戦同盟なし: 海上補給が通らず包囲陥落する
    let r2 = super::run_board_tick_with_encirclement_and_support(
        &mut board,
        10,
        5,
        50,
        1,
        &wars,
        &colors,
        None,
    );
    assert_eq!(r2.encircled_captures, 1);
    assert_eq!(board.cells[beach].faction_id, 1);
}

#[test]
fn rectangular_board_tick_assimilation_and_encirclement_match_dimensions() {
    use crate::board::war_pair_u16;

    // 横長長方形盤面（width=100, height=50）で x >= height 領域の同化と包囲陥落を検証
    let (w, h) = (100usize, 50usize);
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[25 * w + x] = 0; // y=25 を海にする
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();

    // x=75 (> height=50) に勢力1の中核と隣接非中核を配置（同化が進むこと）
    let f1_core = board.idx(75, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].set_core(true);
    let f1_adj = board.idx(76, 10);
    board.cells[f1_adj].faction_id = 1;

    // 対岸 x=80, y=35 で勢力2の孤立1マスを勢力1が完全包囲（1ティックで陥落すること）
    for y in 34..=36 {
        for x in 79..=81 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let victim = board.idx(80, 35);
    board.cells[victim].faction_id = 2;

    let report = super::run_board_tick_with_encirclement_and_support(
        &mut board,
        1,
        5,
        50,
        1,
        &wars,
        &colors,
        None,
    );
    assert!(board.cells[f1_adj].is_core(), "長方形盤面の x>=height 領域で同化が完了するべき");
    assert_eq!(report.encircled_captures, 1);
    assert_eq!(board.cells[victim].faction_id, 1);
}

#[test]
fn supply_cut_abandons_after_threshold_preserving_old_core_history_and_switches_with_encirclement() {
    use crate::board::{
        inspect_cell_supply_status, war_pair_u16, CellSupplyStatus,
    };

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();
    let enemy_fids: HashSet<u16> = [2].into_iter().collect();

    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 3;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 7;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let iso = board.idx(20, 20);
    board.cells[iso].faction_id = 1;
    board.cells[iso].color_id = 3;
    board.cells[iso].layers = 2;
    board.cells[iso].old_core_faction = 2;
    board.cells[iso].set_old_core_ttl(7);
    board.set_development_in_place(20, 20, 3);

    // 1〜7 Tick 目: 非包囲のまま補給切れカウントが進行する
    for tick in 1..=7u8 {
        let r = super::run_board_tick_step1(&mut board, 10, 5, 40, 10, 10, &wars, &colors, None);
        assert_eq!(r.supply_cut_abandons, 0);
        assert_eq!(r.encircled_captures, 0);
        assert_eq!(board.cell_encirclement.get(&iso).map(|e| e.ticks), Some(tick));
        assert_eq!(
            inspect_cell_supply_status(&board, 20, 20, 1, &enemy_fids, 10, 10, |_| Arc::new(HashSet::new()), None),
            CellSupplyStatus::SupplyCut { elapsed_ticks: tick, limit_ticks: 10 }
        );
    }

    // 8 Tick 目で敵が完全包囲 → 経過Tickを引き継いだまま Encircled に切り替わる
    for y in 19..=21 {
        for x in 19..=21 {
            if x == 20 && y == 20 {
                continue;
            }
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 7;
            board.cells[idx].layers = 1;
        }
    }
    assert_eq!(
        inspect_cell_supply_status(&board, 20, 20, 1, &enemy_fids, 10, 10, |_| Arc::new(HashSet::new()), None),
        CellSupplyStatus::Encircled { elapsed_ticks: 7, limit_ticks: 10, capturing_faction_id: 2 }
    );
    let r8 = super::run_board_tick_step1(&mut board, 10, 5, 40, 10, 10, &wars, &colors, None);
    assert_eq!(r8.encircled_captures, 0);
    assert_eq!(r8.supply_cut_abandons, 0);
    assert_eq!(board.cell_encirclement.get(&iso).map(|e| e.ticks), Some(8));

    // 9 Tick 目で包囲が解けてもカウントを引き継いで SupplyCut 9 に進む
    let hole = board.idx(19, 19);
    board.cells[hole].faction_id = 0;
    board.cells[hole].color_id = 0;
    board.cells[hole].layers = 0;
    let r9 = super::run_board_tick_step1(&mut board, 10, 5, 40, 10, 10, &wars, &colors, None);
    assert_eq!(r9.supply_cut_abandons, 0);
    assert_eq!(board.cell_encirclement.get(&iso).map(|e| e.ticks), Some(9));
    assert_eq!(
        inspect_cell_supply_status(&board, 20, 20, 1, &enemy_fids, 10, 10, |_| Arc::new(HashSet::new()), None),
        CellSupplyStatus::SupplyCut { elapsed_ticks: 9, limit_ticks: 10 }
    );

    // 10 Tick 目: 空き地に戻るが旧中核履歴 (faction=2, ttl=7) は Step1 ではそのまま維持され、Step3 で 6 に減算される
    let r10 = super::run_board_tick_step1(&mut board, 10, 5, 40, 10, 10, &wars, &colors, None);
    assert_eq!(r10.supply_cut_abandons, 1);
    assert_eq!(board.cells[iso].faction_id, 0);
    assert_eq!(board.cells[iso].color_id, 0);
    assert_eq!(board.cells[iso].layers, 0);
    assert_eq!(board.development_at(20, 20), 0);
    assert_eq!(board.cells[iso].old_core_faction, 2);
    assert_eq!(board.cells[iso].old_core_ttl(), 7);
    assert!(!board.cell_encirclement.contains_key(&iso));

    let (_expired_cells, expired_cnt) = super::run_board_tick_expire_old_cores(&mut board);
    assert_eq!(expired_cnt, 0);
    assert_eq!(board.cells[iso].old_core_faction, 2);
    assert_eq!(board.cells[iso].old_core_ttl(), 6);
}

#[test]
fn isolated_expansion_inherits_elapsed_ticks_and_merge_unifies_to_max() {
    use crate::board::{plan_supply_tick_sync_after_cell_changes, CellEncirclement};

    let mut terrain = vec![1u8; 50 * 50];
    for y in 6..=19 {
        for x in 0..50 {
            terrain[y * 50 + x] = 0;
        }
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    let wars: HashSet<(u16, u16)> = HashSet::new();

    // 本土中核 (5,4) は内陸（まだ海に接していないため海上補給なし）
    let core = board.idx(5, 4);
    board.cells[core].faction_id = 1;
    board.cells[core].layers = 1;
    board.cells[core].set_core(true);

    // 対岸の孤立クラスタA (10,20: 8Tick) とクラスタB (14,20: 3Tick)
    let a = board.idx(10, 20);
    let b = board.idx(14, 20);
    for (idx, ticks) in [(a, 8u8), (b, 3u8)] {
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
        board.cell_encirclement.insert(idx, CellEncirclement { owner_faction_id: 1, ticks });
    }

    // 1. クラスタAから (11,20) へ拡張 → 8Tick を引き継ぐ
    let mut c1 = board.cells[board.idx(11, 20)];
    c1.faction_id = 1;
    c1.layers = 1;
    let plan1 = plan_supply_tick_sync_after_cell_changes(&board, &[(11, 20, c1)], &wars, None, true);
    let idx_c1 = board.idx(11, 20);
    board.cells[idx_c1] = c1;
    board.apply_supply_tick_sync_in_place(&plan1);
    assert_eq!(board.cell_encirclement.get(&board.idx(11, 20)).map(|e| e.ticks), Some(8));

    // 2. (12,20), (13,20) で A(8) と B(3) を連結 → 全マスが最大値の 8 に統一される
    let mut bridges = Vec::new();
    for x in [12u16, 13u16] {
        let mut c = board.cells[board.idx(x as usize, 20)];
        c.faction_id = 1;
        c.layers = 1;
        bridges.push((x, 20u16, c));
    }
    let plan2 = plan_supply_tick_sync_after_cell_changes(&board, &bridges, &wars, None, true);
    for &(x, y, c) in &bridges {
        let idx_b = board.idx(x as usize, y as usize);
        board.cells[idx_b] = c;
    }
    board.apply_supply_tick_sync_in_place(&plan2);
    for x in 10..=14 {
        assert_eq!(
            board.cell_encirclement.get(&board.idx(x, 20)).map(|e| e.ticks),
            Some(8),
            "統合された孤立地 ({x}, 20) は最大経過 Tick 8 に統一されるべき"
        );
    }

    // 3. 本土の沿岸港 (5,5) を復旧 → 同一海域の対岸 (10..=14, 20) の補給切れが一括解除される
    let mut port = board.cells[board.idx(5, 5)];
    port.faction_id = 1;
    port.layers = 1;
    let plan3 = plan_supply_tick_sync_after_cell_changes(&board, &[(5, 5, port)], &wars, None, true);
    let idx_port = board.idx(5, 5);
    board.cells[idx_port] = port;
    board.apply_supply_tick_sync_in_place(&plan3);
    for x in 10..=14 {
        assert!(
            !board.cell_encirclement.contains_key(&board.idx(x, 20)),
            "本土港復旧後に ({x}, 20) の補給切れ記録が残ってはいけない"
        );
    }
}

#[test]
fn inland_supply_recovery_clears_remote_island_ticks_even_if_cut_again_before_next_tick() {
    use crate::board::{
        collect_adjacent_encircled_owners, plan_supply_tick_sync_after_cell_changes,
        CellEncirclement,
    };

    // 50x50: y=10 を海峡にして北本土と南島を分離
    // 北本土: 中核 (5,4) - 内陸連絡路 (5,5..=8) - 沿岸港 (5,9)
    // 南島: 孤立占領地 (5,11) が 9/10 の補給切れ状態
    let mut terrain = vec![1u8; 50 * 50];
    for x in 0..50 {
        terrain[10 * 50 + x] = 0;
    }
    let make_board = || {
        let mut b = Board::from_terrain(50, 50, &terrain);
        let core = b.idx(5, 4);
        b.cells[core].faction_id = 1;
        b.cells[core].color_id = 1;
        b.cells[core].layers = 1;
        b.cells[core].set_core(true);
        for y in [5usize, 7, 8, 9, 11] {
            let idx = b.idx(5, y);
            b.cells[idx].faction_id = 1;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
        }
        b.cell_encirclement.insert(
            b.idx(5, 11),
            CellEncirclement {
                owner_faction_id: 1,
                ticks: 9,
            },
        );
        b
    };

    let wars: HashSet<(u16, u16)> = HashSet::new();
    let colors: HashMap<u16, u8> = [(1, 1)].into_iter().collect();

    // 1. 復旧あり: 内陸マス (5,6) を塗って中核→港を繋ぐ → 遠隔の島 (5,11) の 9/10 が消える
    let mut board = make_board();
    let idx_inland = board.idx(5, 6);
    let mut inland_cell = board.cells[idx_inland];
    inland_cell.faction_id = 1;
    inland_cell.color_id = 1;
    inland_cell.layers = 1;
    let owners = collect_adjacent_encircled_owners(&board, &[(5, 6, inland_cell)]);
    assert_eq!(owners, vec![1], "内陸変更でも遠隔の孤立所有勢力を拾うこと");
    let plan = plan_supply_tick_sync_after_cell_changes(
        &board,
        &[(5, 6, inland_cell)],
        &wars,
        None,
        true,
    );
    board.cells[idx_inland] = inland_cell;
    board.apply_supply_tick_sync_in_place(&plan);
    assert!(
        !board.cell_encirclement.contains_key(&board.idx(5, 11)),
        "内陸経由の補給復旧で遠隔の島の経過Tickが消えること"
    );

    // 次Tick前に内陸連絡路 (5,6) を再遮断 → 次Tickは 1/10 になり、島は消えない
    board.cells[idx_inland].faction_id = 0;
    board.cells[idx_inland].color_id = 0;
    board.cells[idx_inland].layers = 0;
    let rep = run_board_tick_step1(&mut board, 100, 10, 10, 10, 10, &wars, &colors, None);
    assert_eq!(board.cells[board.idx(5, 11)].faction_id, 1, "復旧後は次Tickで消滅しないこと");
    assert_eq!(
        board.cell_encirclement.get(&board.idx(5, 11)).map(|e| e.ticks),
        Some(1),
        "再遮断後の次Tickは 1/10 になること"
    );
    assert_eq!(rep.supply_cut_abandons, 0);

    // 2. 対照群: 復旧せず 9/10 のまま次Tickを迎えると 10/10 で空き地化する
    let mut ctrl_board = make_board();
    let ctrl_rep = run_board_tick_step1(&mut ctrl_board, 100, 10, 10, 10, 10, &wars, &colors, None);
    assert_eq!(ctrl_board.cells[ctrl_board.idx(5, 11)].faction_id, 0);
    assert_eq!(ctrl_rep.supply_cut_abandons, 1);
}

#[test]
fn inland_ally_port_recovery_clears_remote_island_ticks_even_if_cut_again_before_next_tick() {
    use crate::board::{plan_supply_tick_sync_after_cell_changes, war_pair_u16, CellEncirclement};

    // 50x50: y=10 を海峡にして北本土と南島を分離
    // 勢力1 (島 5,11) は敵勢力2に完全包囲 (9/10)。
    // 参戦同盟国勢力3: 本土中核 (5,4) - 内陸連絡路 (5,6 欠損) - 沿岸港 (5,9)
    let mut terrain = vec![1u8; 50 * 50];
    for x in 0..50 {
        terrain[10 * 50 + x] = 0;
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    // 勢力3の中核・内陸・港
    let c3 = board.idx(5, 4);
    board.cells[c3].faction_id = 3;
    board.cells[c3].color_id = 3;
    board.cells[c3].layers = 1;
    board.cells[c3].set_core(true);
    for y in [5usize, 7, 8, 9] {
        let idx = board.idx(5, y);
        board.cells[idx].faction_id = 3;
        board.cells[idx].color_id = 3;
        board.cells[idx].layers = 1;
    }
    // 勢力1の島 (5,11) を勢力2で陸側完全包囲
    let island = board.idx(5, 11);
    board.cells[island].faction_id = 1;
    board.cells[island].color_id = 1;
    board.cells[island].layers = 1;
    for (x, y) in [(4usize, 11usize), (6, 11), (4, 12), (5, 12), (6, 12)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
        board.cells[idx].layers = 1;
    }
    board.cell_encirclement.insert(
        island,
        CellEncirclement {
            owner_faction_id: 1,
            ticks: 9,
        },
    );

    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 1), (2, 2), (3, 3)].into_iter().collect();
    let mut support: crate::board::SeaSupplySupport = HashMap::new();
    support.insert((1, 2), std::sync::Arc::from([3u16]));

    // 同盟国勢力3が内陸マス (5,6) を塗って中核→同盟港を復旧 → 遠隔の勢力1の島 (5,11) の 9/10 が消える
    let idx_inland = board.idx(5, 6);
    let mut inland_cell = board.cells[idx_inland];
    inland_cell.faction_id = 3;
    inland_cell.color_id = 3;
    inland_cell.layers = 1;
    let plan = plan_supply_tick_sync_after_cell_changes(
        &board,
        &[(5, 6, inland_cell)],
        &wars,
        Some(&support),
        false,
    );
    board.cells[idx_inland] = inland_cell;
    board.apply_supply_tick_sync_in_place(&plan);
    assert!(
        !board.cell_encirclement.contains_key(&island),
        "同盟港経由の内陸補給復旧で遠隔の島の経過Tickが消えること（supply_cut=false でも解囲）"
    );

    // 次Tick前に同盟国の内陸連絡路を再遮断 → 次Tickは 1/10 になり領有維持
    board.cells[idx_inland].faction_id = 0;
    board.cells[idx_inland].color_id = 0;
    board.cells[idx_inland].layers = 0;
    let rep = run_board_tick_step1(&mut board, 100, 10, 10, 10, 10, &wars, &colors, Some(&support));
    assert_eq!(board.cells[island].faction_id, 1);
    assert_eq!(board.cell_encirclement.get(&island).map(|e| e.ticks), Some(1));
    assert_eq!(rep.encircled_captures, 0);
}

#[test]
fn encirclement_disabled_does_not_abandon_encircled_cluster_to_empty() {
    use crate::board::war_pair_u16;

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 2)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 7)].into_iter().collect();

    // 包囲壁 (19,19) を勢力1の中核にし、壁自身が補給切れ消滅しないようにする
    let f1_core = board.idx(19, 19);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].set_core(true);
    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].set_core(true);

    // 勢力2の完全包囲マス (20,20) と非包囲の補給切れマス (30,30)
    for y in 19..=21 {
        for x in 19..=21 {
            if x != 20 || y != 20 {
                let idx_w = board.idx(x, y);
                board.cells[idx_w].faction_id = 1;
            }
        }
    }
    let enc_cell = board.idx(20, 20);
    let cut_cell = board.idx(30, 30);
    board.cells[enc_cell].faction_id = 2;
    board.cells[cut_cell].faction_id = 2;

    let r = super::run_board_tick_step1(&mut board, 10, 5, 40, 0, 1, &wars, &colors, None);
    assert_eq!(r.encircled_captures, 0);
    assert_eq!(r.supply_cut_abandons, 1);
    assert_eq!(board.cells[enc_cell].faction_id, 2, "包囲無効時は完全包囲クラスタを空き地にしてはいけない");
    assert_eq!(board.cells[cut_cell].faction_id, 0, "非包囲の補給切れマスは空き地に戻るべき");
}

#[test]
fn supply_cut_cleared_by_war_ally_port() {
    use crate::board::{
        collect_faction_port_seas_for_faction, inspect_cell_supply_status, war_pair_u16,
        CellSupplyStatus, SeaSupplySupport,
    };

    let mut terrain = vec![1u8; 50 * 50];
    for y in 10..=19 {
        for x in 0..50 {
            terrain[y * 50 + x] = 0;
        }
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    // 勢力1の中核 (5,5) は内陸（自国港なし）、孤立沿岸 (20,20) が敵3 (21,20) と交戦隣接
    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].set_core(true);
    let f1_iso = board.idx(20, 20);
    board.cells[f1_iso].faction_id = 1;
    // 参戦同盟国2は同一海域に接する中核港 (10,9) を持つ
    let f2_port = board.idx(10, 9);
    board.cells[f2_port].faction_id = 2;
    board.cells[f2_port].set_core(true);
    let f3_enemy = board.idx(21, 20);
    board.cells[f3_enemy].faction_id = 3;
    let f3_core = board.idx(22, 20);
    board.cells[f3_core].faction_id = 3;
    board.cells[f3_core].set_core(true);

    let wars: HashSet<(u16, u16)> = [war_pair_u16(1, 3), war_pair_u16(2, 3)].into_iter().collect();
    let colors: HashMap<u16, u8> = [(1, 3), (2, 5), (3, 9)].into_iter().collect();
    let enemy_fids: HashSet<u16> = [3].into_iter().collect();
    let mut support: SeaSupplySupport = HashMap::new();
    support.insert((1, 3), Arc::from([2u16]));

    let ally_port_seas = collect_faction_port_seas_for_faction(
        &board,
        &board.get_or_build_terrain_topology().sea_region_id,
        2,
    );
    let ally_ports_arc = Arc::new(ally_port_seas);
    assert_eq!(
        inspect_cell_supply_status(&board, 20, 20, 1, &enemy_fids, 10, 10, |_| Arc::clone(&ally_ports_arc), Some(&support)),
        CellSupplyStatus::Normal
    );
    assert!(matches!(
        inspect_cell_supply_status(&board, 20, 20, 1, &enemy_fids, 10, 10, |_| Arc::new(HashSet::new()), None),
        CellSupplyStatus::SupplyCut { .. }
    ));

    let r = super::run_board_tick_step1(&mut board, 10, 5, 40, 10, 1, &wars, &colors, Some(&support));
    assert_eq!(r.supply_cut_abandons, 0);
    assert_eq!(board.cells[f1_iso].faction_id, 1);
    assert!(!board.cell_encirclement.contains_key(&f1_iso));
}

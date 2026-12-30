use super::*;

const MAX_DEFENSE_DEPTH_CACHE_ENTRIES: usize = 128;
const MAX_DEFENSE_CACHE_INCREMENTAL_ADDS: usize = 256;

/// 防衛重ね塗り時の優先国境ターゲット
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::state) enum DefenseBorderTarget {
    /// 指定なし（全外周から内側へ）
    AllOuter,
    /// 特定勢力との国境を最優先（防衛方針の勢力指定）
    SingleFaction(u16),
    /// 同盟国・宗主国・保護国を除く国境のみ。交戦相手を優先（デフォルト方針）
    DefaultBorders,
}

#[inline]
fn is_priority_neighbor(
    fid: u16,
    neighbor_fid: u16,
    border_target: DefenseBorderTarget,
    wars: &HashSet<(i64, i64)>,
) -> bool {
    match border_target {
        DefenseBorderTarget::AllOuter => false,
        DefenseBorderTarget::SingleFaction(tfid) => neighbor_fid == tfid,
        DefenseBorderTarget::DefaultBorders => {
            neighbor_fid != 0 && wars.contains(&war_pair(fid, neighbor_fid))
        }
    }
}

/// (group, depth) 昇順に事前グループ化した防衛対象セル群（計算用一時グリッドは保持せずメモリ浪費を防ぐ）
pub(in crate::state) struct DefenseShellGrid {
    shells: Vec<Vec<(usize, usize)>>,
    has_priority_border: bool,
}

/// 勢力別の防衛シェル計算結果と、目標層数ごとの完了済み先頭シェル位置を保持するキャッシュエントリ
pub(in crate::state) struct DefenseDepthCacheEntry {
    pub(in crate::state) rev: (u64, u64, u64),
    pub(in crate::state) grid: DefenseShellGrid,
    pub(in crate::state) last_used: u64,
    pub(in crate::state) first_incomplete_shell: [usize; AUTO_PAINT_LAYER_BUCKETS + 1],
    // 補給不足で見送った最初の層。港の変化時だけカーソルを戻す。
    pub(super) blocked_shell: Option<usize>,
    pub(in crate::state) initial_cell_count: usize,
    pub(in crate::state) incremental_adds: usize,
}

/// 自勢力領土の各マスについて、全外周（および指定国境）からの 8 近傍シェル深さを算出する
fn compute_defense_shell_depths(
    board: &Board,
    fid: u16,
    border_target: DefenseBorderTarget,
    wars: &HashSet<(i64, i64)>,
    owned_cells: &[(usize, usize)],
    expired: &mut impl FnMut() -> bool,
) -> Option<DefenseShellGrid> {
    const SEED_UNVISITED: u16 = u16::MAX;
    const SEED_INTERIOR: u16 = u16::MAX - 1;
    const SEED_COAST: u16 = u16::MAX - 2;

    let w = board.width;
    let h = board.height;
    let mut min_x = usize::MAX;
    let mut max_x = 0usize;
    let mut min_y = usize::MAX;
    let mut max_y = 0usize;
    for &(x, y) in owned_cells {
        if expired() { return None; }
        if x >= w || y >= h {
            continue;
        }
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    if min_x > max_x || min_y > max_y {
        return Some(DefenseShellGrid {
            shells: Vec::new(),
            has_priority_border: false,
        });
    }

    let width = max_x - min_x + 1;
    let height = max_y - min_y + 1;
    // 飛び地で外接矩形が広がるときだけ、領土数に比例する索引を使う。
    let area = width * height;
    let sparse = (area > 65_536 && owned_cells.len() < area / 16).then(|| {
        owned_cells.iter().enumerate()
            .filter(|&(_, &(x, y))| x < w && y < h)
            .map(|(i, &(x, y))| (board.idx(x, y), i))
            .collect::<HashMap<_, _>>()
    });
    let slots = if sparse.is_some() { owned_cells.len() } else { area };
    let slot = |x, y| match &sparse {
        Some(index) => index.get(&board.idx(x, y)).copied(),
        None => Some((y - min_y) * width + (x - min_x)),
    };
    let mut all_depth = vec![SEED_UNVISITED; slots];
    let mut unique_owned: Vec<(usize, usize)> = Vec::with_capacity(owned_cells.len());
    let mut all_queue: VecDeque<(usize, usize)> = VecDeque::new();
    let mut coast_or_edge_seeds: Vec<(usize, usize)> = Vec::new();
    let mut border_seeds: Vec<(usize, usize)> = Vec::new();

    for &(x, y) in owned_cells {
        if expired() { return None; }
        if x < min_x || x > max_x || y < min_y || y > max_y {
            continue;
        }
        let li = slot(x, y).unwrap();
        if all_depth[li] != SEED_UNVISITED {
            continue;
        }
        let c = board.cells[board.idx(x, y)];
        if !c.is_land() || c.faction_id != fid {
            continue;
        }
        unique_owned.push((x, y));
        let mut touches_other_land = false;
        let mut touches_sea_or_edge = false;
        let mut touches_priority_fid = false;
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if nx < 0 || ny < 0 || (nx as usize) >= w || (ny as usize) >= h {
                touches_sea_or_edge = true;
                continue;
            }
            let nc = board.cells[board.idx(nx as usize, ny as usize)];
            if !nc.is_land() {
                touches_sea_or_edge = true;
            } else if nc.faction_id != fid {
                touches_other_land = true;
                if is_priority_neighbor(fid, nc.faction_id, border_target, wars) {
                    touches_priority_fid = true;
                }
            }
        }
        if touches_other_land {
            all_depth[li] = 0;
            all_queue.push_back((x, y));
        } else if touches_sea_or_edge {
            all_depth[li] = SEED_COAST;
            coast_or_edge_seeds.push((x, y));
        } else {
            all_depth[li] = SEED_INTERIOR;
        }
        if touches_priority_fid {
            border_seeds.push((x, y));
        }
    }

    let had_land_border = !all_queue.is_empty();
    let mut max_land_depth: u16 = 0;

    while let Some((cx, cy)) = all_queue.pop_front() {
        if expired() { return None; }
        let cur_d = all_depth[slot(cx, cy).unwrap()];
        max_land_depth = max_land_depth.max(cur_d);
        let next_d = cur_d.saturating_add(1);
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = cx as isize + dx;
            let ny = cy as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let ux = nx as usize;
                let uy = ny as usize;
                if ux < min_x || ux > max_x || uy < min_y || uy > max_y {
                    continue;
                }
                let Some(nli) = slot(ux, uy) else { continue };
                let nc = board.cells[board.idx(ux, uy)];
                if nc.is_land() && nc.faction_id == fid && all_depth[nli] > next_d {
                    all_depth[nli] = next_d;
                    all_queue.push_back((ux, uy));
                }
            }
        }
    }

    // 本土で非自勢力陸地に接しない完全占領孤島も海岸線・盤面端から内側へシェル深さを設定する
    if !coast_or_edge_seeds.is_empty() {
        let island_base_depth = if had_land_border {
            max_land_depth.saturating_add(1)
        } else {
            0
        };
        let mut island_queue: VecDeque<(usize, usize)> = VecDeque::new();
        for (x, y) in coast_or_edge_seeds {
            if expired() { return None; }
            let li = slot(x, y).unwrap();
            if all_depth[li] == SEED_COAST {
                all_depth[li] = island_base_depth;
                island_queue.push_back((x, y));
            }
        }
        while let Some((cx, cy)) = island_queue.pop_front() {
            if expired() { return None; }
            let cur_d = all_depth[slot(cx, cy).unwrap()];
            let next_d = cur_d.saturating_add(1);
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let ux = nx as usize;
                    let uy = ny as usize;
                    if ux < min_x || ux > max_x || uy < min_y || uy > max_y {
                        continue;
                    }
                    let Some(nli) = slot(ux, uy) else { continue };
                    let nc = board.cells[board.idx(ux, uy)];
                    if nc.is_land() && nc.faction_id == fid && all_depth[nli] > next_d {
                        all_depth[nli] = next_d;
                        island_queue.push_back((ux, uy));
                    }
                }
            }
        }
    }

    let border_depth = if border_seeds.is_empty() {
        None
    } else {
        let mut bd = vec![u16::MAX; slots];
        let mut bq: VecDeque<(usize, usize)> = VecDeque::new();
        for (x, y) in border_seeds {
            if expired() { return None; }
            let li = slot(x, y).unwrap();
            bd[li] = 0;
            bq.push_back((x, y));
        }
        while let Some((cx, cy)) = bq.pop_front() {
            if expired() { return None; }
            let cur_d = bd[slot(cx, cy).unwrap()];
            let next_d = cur_d.saturating_add(1);
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let ux = nx as usize;
                    let uy = ny as usize;
                    if ux < min_x || ux > max_x || uy < min_y || uy > max_y {
                        continue;
                    }
                    let Some(nli) = slot(ux, uy) else { continue };
                    let nc = board.cells[board.idx(ux, uy)];
                    if nc.is_land() && nc.faction_id == fid && bd[nli] > next_d {
                        bd[nli] = next_d;
                        bq.push_back((ux, uy));
                    }
                }
            }
        }
        Some(bd)
    };

    let mut shells_map: BTreeMap<(u8, u16), Vec<(usize, usize)>> = BTreeMap::new();
    for (x, y) in unique_owned {
        if expired() { return None; }
        let li = slot(x, y).unwrap();
        let key = if let Some(d) = border_depth.as_ref().map(|bd| bd[li]).filter(|&d| d != u16::MAX) {
            (0u8, d)
        } else {
            (1u8, all_depth[li])
        };
        shells_map.entry(key).or_default().push((x, y));
    }

    Some(DefenseShellGrid {
        shells: shells_map.into_values().collect(),
        has_priority_border: border_depth.is_some(),
    })
}

/// 自勢力による新規マス獲得時に、最新だった防衛シェルキャッシュへ O(1) で追記してフル BFS の連続再計算を防ぐ
#[allow(clippy::too_many_arguments)]
pub(in crate::state) fn update_defense_cache_on_own_acquisition(
    board: &Board,
    fid: u16,
    tx: usize,
    ty: usize,
    prev_fid_rev: u64,
    new_fid_rev: u64,
    extinct_rev: u64,
    wars: &HashSet<(i64, i64)>,
    defense_depth_cache: &mut HashMap<(u16, DefenseBorderTarget), DefenseDepthCacheEntry>,
) {
    if defense_depth_cache.is_empty() || new_fid_rev == prev_fid_rev {
        return;
    }
    let w = board.width;
    let h = board.height;
    let mut to_invalidate: Vec<(u16, DefenseBorderTarget)> = Vec::new();
    for (&(entry_fid, border_target), entry) in defense_depth_cache.iter_mut() {
        if entry_fid != fid || entry.rev.0 != prev_fid_rev || entry.rev.2 != extinct_rev {
            continue;
        }
        if entry.grid.shells.is_empty() {
            to_invalidate.push((entry_fid, border_target));
            continue;
        }
        let next_adds = entry.incremental_adds + 1;
        if next_adds >= MAX_DEFENSE_CACHE_INCREMENTAL_ADDS
            || next_adds.saturating_mul(4) >= entry.initial_cell_count.max(1)
        {
            to_invalidate.push((entry_fid, border_target));
            continue;
        }

        let mut touches_priority = false;
        if !matches!(border_target, DefenseBorderTarget::AllOuter) {
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = tx as isize + dx;
                let ny = ty as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let nc = board.cells[board.idx(nx as usize, ny as usize)];
                    if nc.is_land()
                        && nc.faction_id != fid
                        && is_priority_neighbor(fid, nc.faction_id, border_target, wars)
                    {
                        touches_priority = true;
                        break;
                    }
                }
            }
        }

        if !entry.grid.has_priority_border && touches_priority {
            // 優先国境への初接触時は優先グループ構造が変わるため次回フル再計算する
            to_invalidate.push((entry_fid, border_target));
            continue;
        }

        let target_shell_idx = if entry.grid.has_priority_border && !touches_priority {
            // 優先国境が存在する状態での非優先（空き地側など）拡張は優先国境シェルへ混ぜない
            entry.grid.shells.len() - 1
        } else {
            0
        };
        entry.grid.shells[target_shell_idx].push((tx, ty));
        for cursor in &mut entry.first_incomplete_shell {
            if *cursor > target_shell_idx {
                *cursor = target_shell_idx;
            }
        }
        entry.rev.0 = new_fid_rev;
        entry.incremental_adds = next_adds;
    }
    for key in to_invalidate {
        defense_depth_cache.remove(&key);
    }
}

/// 防衛方針・デフォルト方針用の外周→内側・低層優先重ね塗りを実行する
#[allow(clippy::too_many_arguments)]
pub(in crate::state) fn run_defense_reinforce<R: Rng>(
    tmp_board: &mut Board,
    fid: u16,
    user_color_id: u8,
    user_reinforce_limit: u8,
    border_target: DefenseBorderTarget,
    wars: &HashSet<(i64, i64)>,
    faction_owned_cells: &[(usize, usize)],
    cache_rev: (u64, u64, u64),
    defense_depth_cache: &mut HashMap<(u16, DefenseBorderTarget), DefenseDepthCacheEntry>,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    budget: &mut i64,
    remaining_ap: &mut i64,
    painted: &mut usize,
    reinforced: &mut usize,
    painted_collector: &mut BoundedCellCollector,
    changed_cells: &mut Vec<(u16, u16, crate::board::Cell)>,
    mut deadline_reached: impl FnMut() -> bool,
    rng: &mut R,
) {
    let reinforce_cost_i64 = cost_cfg.reinforce_cost as i64;
    if user_reinforce_limit <= 1
        || *budget < reinforce_cost_i64
        || *remaining_ap < reinforce_cost_i64
        || faction_owned_cells.is_empty()
    {
        return;
    }

    let mut work = 0usize;
    let mut expired = || {
        work += 1;
        (work - 1) % 64 == 0 && deadline_reached()
    };
    let cache_key = (fid, border_target);
    let needs_recompute = defense_depth_cache
        .get(&cache_key)
        .is_none_or(|e| e.rev != cache_rev);
    let next_seq = defense_depth_cache
        .values()
        .map(|e| e.last_used)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    if needs_recompute {
        if defense_depth_cache.len() >= MAX_DEFENSE_DEPTH_CACHE_ENTRIES
            && !defense_depth_cache.contains_key(&cache_key)
        {
            if let Some(evict_key) = defense_depth_cache
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k)
            {
                defense_depth_cache.remove(&evict_key);
            }
        }
        let Some(grid) = compute_defense_shell_depths(
            tmp_board,
            fid,
            border_target,
            wars,
            faction_owned_cells,
            &mut expired,
        ) else { return };
        defense_depth_cache.insert(
            cache_key,
            DefenseDepthCacheEntry {
                rev: cache_rev,
                grid,
                last_used: next_seq,
                blocked_shell: None,
                first_incomplete_shell: [0; AUTO_PAINT_LAYER_BUCKETS + 1],
                initial_cell_count: faction_owned_cells.len(),
                incremental_adds: 0,
            },
        );
    }

    let max_layer_idx = (user_reinforce_limit as usize).min(AUTO_PAINT_LAYER_BUCKETS);
    let start_shell = {
        let entry = defense_depth_cache.get_mut(&cache_key).unwrap();
        entry.last_used = next_seq;
        entry.first_incomplete_shell[max_layer_idx]
    };

    // 重ね塗り中は領有・港・支援関係が不変。次の手番には持ち越さない。
    let mut supply = HashMap::new();
    let mut visited = HashSet::new();
    let mut ports = std::collections::HashMap::new();
    let mut blocked = None;
    let mut next_incomplete = start_shell;
    let mut stopped_early = false;
    {
        let grid = &defense_depth_cache.get(&cache_key).unwrap().grid;
        let mut layer_buckets: [Vec<(usize, usize)>; AUTO_PAINT_LAYER_BUCKETS] =
            std::array::from_fn(|_| Vec::new());
        'shells: for (shell_idx, shell_coords) in grid.shells.iter().enumerate().skip(start_shell) {
            if *budget < reinforce_cost_i64 || *remaining_ap < reinforce_cost_i64 {
                break;
            }
            for bucket in &mut layer_buckets[..max_layer_idx] {
                bucket.clear();
            }
            let mut any_in_shell = false;
            for &(x, y) in shell_coords {
                if expired() { break 'shells; }
                let c = tmp_board.cells[tmp_board.idx(x, y)];
                if !c.is_land() || c.faction_id != fid || c.layers >= user_reinforce_limit {
                    continue;
                }
                // 拡張・奪取で以前の国境が内陸になるため、増分キャッシュ利用時も現在の盤面で判定する。
                if border_target == DefenseBorderTarget::DefaultBorders
                    && !super::borders::touches_default_border(tmp_board, x, y, fid)
                {
                    continue;
                }
                let li = (c.layers as usize).min(AUTO_PAINT_LAYER_BUCKETS - 1);
                if li < max_layer_idx {
                    layer_buckets[li].push((x, y));
                    any_in_shell = true;
                }
            }
            if !any_in_shell {
                if shell_idx == next_incomplete {
                    next_incomplete = shell_idx + 1;
                }
                continue;
            }
            while *budget >= reinforce_cost_i64 && *remaining_ap >= reinforce_cost_i64 {
                if expired() { break 'shells; }
                let Some(layer_idx) = (0..max_layer_idx).find(|&i| !layer_buckets[i].is_empty())
                else {
                    break;
                };
                let pick = rng.gen_range(0..layer_buckets[layer_idx].len());
                let (tx, ty) = layer_buckets[layer_idx].swap_remove(pick);
                let idx = tmp_board.idx(tx, ty);
                let supplied = if let Some(&known) = supply.get(&idx) {
                    known
                } else {
                    let Ok(result) = tmp_board.search_supply(
                        idx, fid, None, None, &mut ports, &mut visited,
                        |i| if expired() { Err(()) } else if tmp_board.cells[i].faction_id == fid {
                            Ok(supply.get(&i).copied())
                        } else { Ok(None) },
                    ) else { break 'shells };
                    for i in visited.drain() {
                        if expired() { break 'shells; }
                        if tmp_board.cells[i].faction_id == fid {
                            supply.insert(i, result);
                        }
                    }
                    result
                };
                if !supplied {
                    blocked.get_or_insert(shell_idx);
                    continue;
                }
                let Ok(eval) = Board::evaluate_supplied_reinforce(
                    tmp_board.cells[idx], fid, None, cost_cfg, rules_cfg,
                ) else { continue };
                let cost_i64 = eval.cost as i64;
                if cost_i64 <= 0 || cost_i64 > *budget || cost_i64 > *remaining_ap {
                    stopped_early = true;
                    break;
                }
                let (next_cell, _) = tmp_board.apply_evaluated_action_with_rules(
                    tx,
                    ty,
                    fid,
                    user_color_id,
                    user_color_id,
                    eval,
                    false,
                    rules_cfg,
                );
                if next_cell.layers < user_reinforce_limit
                    && (next_cell.layers as usize) < max_layer_idx
                {
                    layer_buckets[next_cell.layers as usize].push((tx, ty));
                }
                *remaining_ap -= cost_i64;
                *budget -= cost_i64;
                *painted += 1;
                *reinforced += 1;
                painted_collector.push(tx, ty);
                changed_cells.push((tx as u16, ty as u16, next_cell));
            }
            let shell_done = (0..max_layer_idx).all(|i| layer_buckets[i].is_empty());
            if shell_done && shell_idx == next_incomplete {
                next_incomplete = shell_idx + 1;
            }
            if stopped_early {
                break;
            }
        }
    }
    if let Some(entry) = defense_depth_cache.get_mut(&cache_key) {
        if let Some(idx) = blocked {
            entry.blocked_shell = Some(entry.blocked_shell.map_or(idx, |prev| prev.min(idx)));
        }
        for k in 0..=max_layer_idx {
            entry.first_incomplete_shell[k] = entry.first_incomplete_shell[k].max(next_incomplete);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_islands_keep_border_priority_and_unique_cells() {
        let mut board = Board::from_terrain(300, 300, &vec![1; 300 * 300]);
        let cells = [(1, 1), (2, 1), (298, 298), (1, 1)];
        for (x, y) in cells {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
        let enemy = board.idx(0, 1);
        board.cells[enemy].faction_id = 2;
        let grid = compute_defense_shell_depths(
            &board, 1, DefenseBorderTarget::SingleFaction(2), &HashSet::new(), &cells,
            &mut || false,
        ).unwrap();
        assert_eq!(grid.shells, vec![vec![(1, 1)], vec![(2, 1)], vec![(298, 298)]]);
    }

    #[test]
    fn own_acquisition_updates_defense_cache_incrementally_and_preserves_war_border_priority() {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        // 勢力1: 4x4 領土 (5..=8, 5..=8) = 16マス、右隣 (9, 6) に交戦中の敵勢力2
        let mut owned = Vec::new();
        for y in 5..=8 {
            for x in 5..=8 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                owned.push((x, y));
            }
        }
        let enemy_idx = board.idx(9, 6);
        board.cells[enemy_idx].faction_id = 2;
        board.cells[enemy_idx].layers = 3;

        let wars: HashSet<(i64, i64)> = [war_pair(1, 2)].into_iter().collect();
        let grid = compute_defense_shell_depths(
            &board,
            1,
            DefenseBorderTarget::DefaultBorders,
            &wars,
            &owned,
            &mut || false,
        ).unwrap();
        assert!(grid.has_priority_border);
        let initial_shell0_len = grid.shells[0].len();
        let last_shell_idx = grid.shells.len() - 1;

        let mut cache: HashMap<(u16, DefenseBorderTarget), DefenseDepthCacheEntry> = HashMap::new();
        cache.insert(
            (1, DefenseBorderTarget::DefaultBorders),
            DefenseDepthCacheEntry {
                rev: (1, 0, 0),
                grid,
                last_used: 1,
                blocked_shell: None,
                first_incomplete_shell: [last_shell_idx + 1; AUTO_PAINT_LAYER_BUCKETS + 1],
                initial_cell_count: owned.len(),
                incremental_adds: 0,
            },
        );

        // 1. 敵に接しない空き地側 (4, 5) を獲得 → shells[0](敵国境) には混ぜず末尾シェルへ追記されキャッシュ維持
        let acq1 = board.idx(4, 5);
        board.cells[acq1].faction_id = 1;
        board.cells[acq1].layers = 1;
        update_defense_cache_on_own_acquisition(&board, 1, 4, 5, 1, 2, 0, &wars, &mut cache);
        let entry = cache
            .get(&(1, DefenseBorderTarget::DefaultBorders))
            .expect("増分追記中はキャッシュが維持されるべき");
        assert_eq!(entry.rev, (2, 0, 0));
        assert_eq!(entry.incremental_adds, 1);
        assert_eq!(entry.grid.shells[0].len(), initial_shell0_len);
        assert!(entry.grid.shells[last_shell_idx].contains(&(4, 5)));
        assert_eq!(entry.first_incomplete_shell[3], last_shell_idx);

        // 2. 交戦敵 (9, 6) に隣接する (9, 5) を獲得 → shells[0] へ追記されカーソルも 0 へ戻る
        let acq2 = board.idx(9, 5);
        board.cells[acq2].faction_id = 1;
        board.cells[acq2].layers = 1;
        update_defense_cache_on_own_acquisition(&board, 1, 9, 5, 2, 3, 0, &wars, &mut cache);
        let entry = cache
            .get(&(1, DefenseBorderTarget::DefaultBorders))
            .expect("上限未満はキャッシュ維持されるべき");
        assert_eq!(entry.rev, (3, 0, 0));
        assert_eq!(entry.incremental_adds, 2);
        assert!(entry.grid.shells[0].contains(&(9, 5)));
        assert_eq!(entry.first_incomplete_shell[3], 0);

        // 3. 初期領土16マスの1/4 (=4回目) に達したら精度維持のためキャッシュを破棄する
        for (step, (ax, ay)) in [(4, 6), (4, 7)].into_iter().enumerate() {
            let idx = board.idx(ax, ay);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            let prev_rev = 3 + step as u64;
            update_defense_cache_on_own_acquisition(
                &board,
                1,
                ax,
                ay,
                prev_rev,
                prev_rev + 1,
                0,
                &wars,
                &mut cache,
            );
        }
        assert!(
            !cache.contains_key(&(1, DefenseBorderTarget::DefaultBorders)),
            "増分追記が閾値に達したら次回フル再計算のためキャッシュ破棄されるべき"
        );
    }

    #[test]
    fn own_acquisition_invalidates_cache_when_first_touching_war_opponent() {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let mut owned = Vec::new();
        for y in 5..=8 {
            for x in 5..=8 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                owned.push((x, y));
            }
        }
        // 敵勢力2を1マス離した位置 (10, 6) に配置（初期状態では非接触）
        let enemy_idx = board.idx(10, 6);
        board.cells[enemy_idx].faction_id = 2;
        board.cells[enemy_idx].layers = 3;

        let wars: HashSet<(i64, i64)> = [war_pair(1, 2)].into_iter().collect();
        let grid = compute_defense_shell_depths(
            &board,
            1,
            DefenseBorderTarget::DefaultBorders,
            &wars,
            &owned,
            &mut || false,
        ).unwrap();
        assert!(!grid.has_priority_border);

        let mut cache: HashMap<(u16, DefenseBorderTarget), DefenseDepthCacheEntry> = HashMap::new();
        cache.insert(
            (1, DefenseBorderTarget::DefaultBorders),
            DefenseDepthCacheEntry {
                rev: (1, 0, 0),
                grid,
                last_used: 1,
                blocked_shell: None,
                first_incomplete_shell: [0; AUTO_PAINT_LAYER_BUCKETS + 1],
                initial_cell_count: owned.len(),
                incremental_adds: 0,
            },
        );

        // (9, 6) を獲得して初めて敵勢力2に接触 → 優先国境構造が変わるためキャッシュ破棄
        let acq = board.idx(9, 6);
        board.cells[acq].faction_id = 1;
        board.cells[acq].layers = 1;
        update_defense_cache_on_own_acquisition(&board, 1, 9, 6, 1, 2, 0, &wars, &mut cache);
        assert!(
            !cache.contains_key(&(1, DefenseBorderTarget::DefaultBorders)),
            "優先国境への初接触時はフル再計算のためキャッシュ破棄されるべき"
        );
    }

    #[test]
    fn run_defense_reinforce_stops_when_tick_duration_budget_exceeded() {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let mut owned = Vec::new();
        for y in 0..10 {
            for x in 0..10 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                owned.push((x, y));
            }
        }
        let wars: HashSet<(i64, i64)> = HashSet::new();
        let mut cache = HashMap::new();
        let mut cost_cfg = CostConfig::default();
        cost_cfg.reinforce_cost = 1;
        let rules_cfg = GameRulesConfig::default();
        let mut budget = 500i64;
        let mut remaining_ap = 500i64;
        let mut painted = 0usize;
        let mut reinforced = 0usize;
        let mut collector = BoundedCellCollector::default();
        let mut changed = Vec::new();
        let expired_start = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(
                MAX_AUTO_PAINT_TICK_DURATION_MS + 100,
            ))
            .unwrap();
        let mut rng = rand::thread_rng();

        run_defense_reinforce(
            &mut board,
            1,
            2,
            10,
            DefenseBorderTarget::AllOuter,
            &wars,
            &owned,
            (1, 0, 0),
            &mut cache,
            &cost_cfg,
            &rules_cfg,
            &mut budget,
            &mut remaining_ap,
            &mut painted,
            &mut reinforced,
            &mut collector,
            &mut changed,
            || expired_start.elapsed().as_millis() >= MAX_AUTO_PAINT_TICK_DURATION_MS as u128,
            &mut rng,
        );

        assert_eq!((painted, reinforced, budget), (0, 0, 500));
        assert!(cache.is_empty());
    }

    #[test]
    fn isolated_defense_shares_search_and_resumes_after_timeout() {
        for first in [false, true] {
            let mut board = Board::from_terrain(150, 100, &vec![1; 15000]);
            let mut owned = vec![];
            for y in 0..100 {
                for x in 0..100 {
                    let i = board.idx(x,y);
                    board.cells[i].faction_id = 1;
                    board.cells[i].layers = 2;
                    owned.push((x,y));
                }
            }
            let core = board.idx(102, 0);
            board.cells[core].faction_id = 1;
            board.cells[core].layers = if first { 2 } else { 3 };
            board.cells[core].set_core(true);
            board.mark_chunk_dirty(102, 0);
            owned.push((102,0));
            let enemy = board.idx(102, 1);
            board.cells[enemy].faction_id = 2;
            let mut cache = HashMap::new();
            let mut cfg = CostConfig::default();
            cfg.reinforce_cost = 1;
            // 旧経路と同じ単発探索で、候補ごとに必要だった訪問数と集合容量を確認。
            let mut baseline = HashSet::new();
            assert_eq!(board.search_supply(0, 1, None, None, &mut Default::default(), &mut baseline, |_| Ok(None)), Ok(false));
            assert_eq!(baseline.len(), 10000);
            assert!(baseline.capacity() >= 10000);
            let mut run = |board: &mut Board, limit, rev| {
                let mut checks = 0;
                let mut budget = 20000;
                let mut painted = 0;
                crate::board::SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
                run_defense_reinforce(board, 1, 2, 3, DefenseBorderTarget::SingleFaction(2),
                    &HashSet::new(), &owned, (rev,0,0), &mut cache, &cfg,
                    &GameRulesConfig::default(), &mut budget, &mut 20000, &mut painted,
                    &mut 0, &mut BoundedCellCollector::default(), &mut vec![],
                    || { checks += 1; checks >= limit }, &mut rand::thread_rng());
                assert_eq!(budget, 20000 - painted as i64);
                (painted, checks, crate::board::SUPPLY_SEARCHES.with(|v| v.borrow().len()))
            };
            let (painted, checks, _) = run(&mut board, 980, 1);
            assert_eq!(checks, 980);
            assert_eq!(painted, usize::from(first));
            let (_, _, searches) = run(&mut board, usize::MAX, 1);
            assert_eq!(searches, 1);
            board.cells[0].set_core(true);
            board.mark_chunk_dirty(0, 0);
            assert_eq!(run(&mut board, usize::MAX, 2).0, 10000);
        }
    }
}

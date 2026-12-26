use super::{
    cell_settlement_income, compute_protectorate_tribute, for_each_adjacent_sea_region,
    occupied_cell_upkeep, war_pair_u16, Board, Cell, CostConfig, GameRulesConfig,
    TerrainTopology,
};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

const INF_DIST: u32 = u32::MAX / 4;
const DIRECT_PAIRWISE_LIMIT: usize = 65_536;

/// 決算1回あたりの勢力収支スナップショット
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FactionEconomySnapshot {
    /// 中核マスからの総産出量
    pub income: i64,
    /// 占領地（非中核マス）の総維持費
    pub upkeep: i64,
    /// 保護国純利益移転による増減（保護国は負、宗主国は正）
    pub tribute_delta: i64,
    /// 最終純増減（income - upkeep + tribute_delta）
    pub net: i64,
}

/// 占領地1マスあたりの維持費内訳（マス情報表示・検証用）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellUpkeepDetail {
    pub upkeep: u64,
    pub distance: usize,
    pub no_own_port: bool,
    pub enemy_old_core: bool,
}

#[derive(Clone, Copy)]
pub enum UpkeepDetails {
    None,
    Cell(usize),
    /// HTTP マス詳細用。距離加算がなければ distance は未算出 (0)。
    CellAmount(usize),
    All,
}

impl From<bool> for UpkeepDetails {
    fn from(all: bool) -> Self {
        if all { Self::All } else { Self::None }
    }
}

impl UpkeepDetails {
    fn includes(self, idx: usize) -> bool {
        match self {
            Self::None => false,
            Self::Cell(target) | Self::CellAmount(target) => target == idx,
            Self::All => true,
        }
    }
}

/// 盤面全体の勢力収支計算結果（必要時のみマスごとの維持費内訳も保持）
#[derive(Clone, Debug, Default)]
pub struct BoardEconomyResult {
    pub by_faction: HashMap<u16, FactionEconomySnapshot>,
    pub cell_upkeeps: HashMap<usize, CellUpkeepDetail>,
}

/// 2パス8近傍スイープによる重み付きチェビシェフ距離変換 `min_s (init[s] + max(|x-sx|, |y-sy|))`
/// 呼び出し元は `[x0..=x1] × [y0..=y1]` のバウンディングボックス上の `dist` を用意する。
fn sweep_weighted_chebyshev_in_place(dist: &mut [u32], bw: usize, bh: usize) {
    if bw == 0 || bh == 0 {
        return;
    }
    // Pass 1: 上→下（前行3近傍）と同行の左右スイープ
    for y in 0..bh {
        let row = y * bw;
        if y > 0 {
            let prev = (y - 1) * bw;
            for x in 0..bw {
                let mut best = dist[row + x];
                if x > 0 {
                    best = best.min(dist[prev + x - 1].saturating_add(1));
                }
                best = best.min(dist[prev + x].saturating_add(1));
                if x + 1 < bw {
                    best = best.min(dist[prev + x + 1].saturating_add(1));
                }
                dist[row + x] = best;
            }
        }
        for x in 1..bw {
            let cand = dist[row + x - 1].saturating_add(1);
            if cand < dist[row + x] {
                dist[row + x] = cand;
            }
        }
        for x in (0..bw.saturating_sub(1)).rev() {
            let cand = dist[row + x + 1].saturating_add(1);
            if cand < dist[row + x] {
                dist[row + x] = cand;
            }
        }
    }
    // Pass 2: 下→上（次行3近傍）と同行の左右スイープ
    for y in (0..bh).rev() {
        let row = y * bw;
        if y + 1 < bh {
            let next = (y + 1) * bw;
            for x in 0..bw {
                let mut best = dist[row + x];
                if x > 0 {
                    best = best.min(dist[next + x - 1].saturating_add(1));
                }
                best = best.min(dist[next + x].saturating_add(1));
                if x + 1 < bw {
                    best = best.min(dist[next + x + 1].saturating_add(1));
                }
                dist[row + x] = best;
            }
        }
        for x in 1..bw {
            let cand = dist[row + x - 1].saturating_add(1);
            if cand < dist[row + x] {
                dist[row + x] = cand;
            }
        }
        for x in (0..bw.saturating_sub(1)).rev() {
            let cand = dist[row + x + 1].saturating_add(1);
            if cand < dist[row + x] {
                dist[row + x] = cand;
            }
        }
    }
}

/// 複数の重み付き始点 `(x, y, init_dist)` から対象座標群 `(x, y)` への最小 `init_dist + chebyshev` を算出する
fn compute_weighted_chebyshev_distances(
    sources: &[(usize, usize, u32)],
    targets: &[(usize, usize)],
    sweep_buf: &mut Vec<u32>,
) -> Vec<usize> {
    if targets.is_empty() {
        return Vec::new();
    }
    if sources.is_empty() {
        return vec![0; targets.len()];
    }

    let mut min_x = usize::MAX;
    let mut max_x = 0usize;
    let mut min_y = usize::MAX;
    let mut max_y = 0usize;
    for &(sx, sy, _) in sources {
        min_x = min_x.min(sx);
        max_x = max_x.max(sx);
        min_y = min_y.min(sy);
        max_y = max_y.max(sy);
    }
    for &(tx, ty) in targets {
        min_x = min_x.min(tx);
        max_x = max_x.max(tx);
        min_y = min_y.min(ty);
        max_y = max_y.max(ty);
    }
    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let bbox_area = bw.saturating_mul(bh);
    let pair_work = sources.len().saturating_mul(targets.len());

    // 疎配置または小規模では確保ゼロの直接計算が最速
    if pair_work <= DIRECT_PAIRWISE_LIMIT || bbox_area > pair_work.saturating_mul(4) {
        let mut out = Vec::with_capacity(targets.len());
        for &(tx, ty) in targets {
            let mut best = u64::MAX;
            for &(sx, sy, g) in sources {
                let d = u64::from(g) + (tx.abs_diff(sx).max(ty.abs_diff(sy)) as u64);
                if d < best {
                    best = d;
                }
            }
            out.push(best as usize);
        }
        return out;
    }

    sweep_buf.clear();
    sweep_buf.resize(bbox_area, INF_DIST);
    for &(sx, sy, g) in sources {
        let li = (sy - min_y) * bw + (sx - min_x);
        if g < sweep_buf[li] {
            sweep_buf[li] = g;
        }
    }
    sweep_weighted_chebyshev_in_place(sweep_buf, bw, bh);

    let mut out = Vec::with_capacity(targets.len());
    for &(tx, ty) in targets {
        let li = (ty - min_y) * bw + (tx - min_x);
        out.push(sweep_buf[li] as usize);
    }
    out
}

#[cfg(test)]
thread_local! {
    static HEAP_POPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SEA_ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARTNER_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 盤面内の特定勢力について、中核連結の自国出発港と海越え成分の維持費計算に使う作業データ
struct ComponentInfo {
    has_core: bool,
    cells: Vec<usize>,
}

/// 全勢力（または指定勢力集合）の決算1回あたりの収支（産出・維持費・保護国移転・純増減）を計算する。
///
/// - `abandoned_mask`: `Some` の場合、そのセルインデックス群を仮に空き地として扱う（放棄プレビュー用）。
/// - `target_factions`: `Some` の場合、該当勢力のみを集計する（保護国移転の正確性が必要な場合は宗主国・保護国を両方含めること）。
/// - `collect_cell_upkeeps`: 収支集計は変えず、指定範囲の維持費内訳だけを `cell_upkeeps` に格納する。
#[allow(clippy::too_many_arguments)]
pub fn compute_board_economy(
    cells: &[Cell],
    development: &[u8],
    width: usize,
    height: usize,
    topology: Option<&TerrainTopology>,
    wars: &HashSet<(u16, u16)>,
    protectorates: &[(u16, u16)],
    cost_cfg: &CostConfig,
    rules: &GameRulesConfig,
    abandoned_mask: Option<&HashSet<usize>>,
    target_factions: Option<&HashSet<u16>>,
    collect_cell_upkeeps: impl Into<UpkeepDetails>,
) -> BoardEconomyResult {
    let details = collect_cell_upkeeps.into();
    let mut result = BoardEconomyResult::default();
    if width == 0 || height == 0 || cells.len() != width * height || development.len() != cells.len()
    {
        return result;
    }

    let total = cells.len();
    let has_sea = topology.is_some_and(|t| t.has_sea && t.sea_region_id.len() == total);
    let sea_region_id = topology.map(|t| t.sea_region_id.as_slice()).unwrap_or(&[]);

    let effective_owner = |idx: usize| -> u16 {
        if abandoned_mask.is_some_and(|m| m.contains(&idx)) {
            return 0;
        }
        let c = cells[idx];
        if !c.is_land() {
            return 0;
        }
        let fid = c.faction_id;
        if fid == 0 {
            return 0;
        }
        if target_factions.is_some_and(|tf| !tf.contains(&fid)) {
            return 0;
        }
        fid
    };

    // 1パスで全対象勢力の8近傍連結成分を抽出
    let mut visited = vec![0u64; total.div_ceil(64)];
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut components_by_faction: HashMap<u16, Vec<ComponentInfo>> = HashMap::new();
    let mut cores_by_faction: HashMap<u16, Vec<(usize, usize, u32)>> = HashMap::new();
    let mut income_by_faction: HashMap<u16, u64> = HashMap::new();

    for start in 0..total {
        let word = visited[start / 64];
        if (word & (1u64 << (start % 64))) != 0 {
            continue;
        }
        let fid = effective_owner(start);
        if fid == 0 {
            continue;
        }
        visited[start / 64] |= 1u64 << (start % 64);
        queue.push_back(start);

        let mut comp_cells = Vec::new();
        let mut has_core = false;
        while let Some(idx) = queue.pop_front() {
            #[cfg(test)]
            if fid == 2 { PARTNER_VISITS.with(|n| n.set(n.get() + 1)); }
            comp_cells.push(idx);
            let cell = cells[idx];
            let x = idx % width;
            let y = idx / width;
            if cell.is_core() {
                has_core = true;
                cores_by_faction.entry(fid).or_default().push((x, y, 0));
                let dev = development[idx];
                *income_by_faction.entry(fid).or_insert(0) +=
                    cell_settlement_income(true, dev, rules.dev1_core_point_income);
            }

            let min_x = x.saturating_sub(1);
            let max_x = (x + 1).min(width - 1);
            let min_y = y.saturating_sub(1);
            let max_y = (y + 1).min(height - 1);
            for ny in min_y..=max_y {
                let row = ny * width;
                for nx in min_x..=max_x {
                    if nx == x && ny == y {
                        continue;
                    }
                    let nidx = row + nx;
                    let nword = &mut visited[nidx / 64];
                    let nmask = 1u64 << (nidx % 64);
                    if (*nword & nmask) == 0 && effective_owner(nidx) == fid {
                        *nword |= nmask;
                        queue.push_back(nidx);
                    }
                }
            }
        }
        components_by_faction
            .entry(fid)
            .or_default()
            .push(ComponentInfo {
                has_core,
                cells: comp_cells,
            });
    }

    // 再利用バッファ（勢力ごとに確保を繰り返さない）
    let mut sweep_buf: Vec<u32> = Vec::new();
    let mut comp_local_id = Vec::new();
    let mut comp_dist = Vec::new();
    let mut touched_indices: Vec<usize> = Vec::new();
    let mut dijkstra_heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();

    for (&fid, comps) in &components_by_faction {
        let income_u64 = income_by_faction.get(&fid).copied().unwrap_or(0);
        let cores = cores_by_faction
            .get(&fid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        // 距離を表示せず加算もない場合は、成分と正規港の海域だけで金額が確定する。
        let flat = cost_cfg.core_distance_rate == 0.0 && matches!(details, UpkeepDetails::None | UpkeepDetails::CellAmount(_));
        let mut upkeep_u64 = 0u64;
        let mut flat_cost = |idx: usize, no_own_port| {
            let c = cells[idx];
            let enemy_old_core = c.has_old_core_history()
                && wars.contains(&war_pair_u16(fid, c.old_core_faction));
            let upkeep = occupied_cell_upkeep(0, rules.occupied_base_upkeep, cost_cfg,
                no_own_port, enemy_old_core);
            if details.includes(idx) {
                result.cell_upkeeps.insert(idx, CellUpkeepDetail {
                    upkeep, distance: 0, no_own_port, enemy_old_core,
                });
            }
            upkeep
        };
        // 中核連結成分の沿岸セルを (sea_region_id -> 港座標一覧) として集める
        let mut own_ports_by_sea: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
        let mut land_occupied: Vec<(usize, usize, usize)> = Vec::new();
        let mut overseas_comps: Vec<&ComponentInfo> = Vec::new();

        for comp in comps {
            if comp.has_core {
                for &idx in &comp.cells {
                    let cell = cells[idx];
                    let x = idx % width;
                    let y = idx / width;
                    if !cell.is_core() {
                        if flat {
                            upkeep_u64 = upkeep_u64.saturating_add(flat_cost(idx, false));
                        } else {
                            land_occupied.push((idx, x, y));
                        }
                    }
                    if has_sea {
                        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
                            let list = own_ports_by_sea.entry(sid).or_default();
                            if flat { return; }
                            if list.last() != Some(&(x, y)) {
                                list.push((x, y));
                            }
                        });
                    }
                }
            } else {
                overseas_comps.push(comp);
            }
        }

        if flat {
            for comp in overseas_comps.drain(..) {
                let supplied = !own_ports_by_sea.is_empty() && comp.cells.iter().any(|&idx| {
                    let mut found = false;
                    for_each_adjacent_sea_region(sea_region_id, width, height, idx % width, idx / width,
                        |sid| found |= own_ports_by_sea.contains_key(&sid));
                    found
                });
                for &idx in &comp.cells {
                    upkeep_u64 = upkeep_u64.saturating_add(flat_cost(idx, !supplied));
                }
            }
        }

        // 1. 陸続き占領地の維持費（中核からの直接チェビシェフ距離）
        if !land_occupied.is_empty() {
            let targets: Vec<(usize, usize)> =
                land_occupied.iter().map(|&(_, x, y)| (x, y)).collect();
            let dists = compute_weighted_chebyshev_distances(cores, &targets, &mut sweep_buf);
            for (&(idx, _, _), dist) in land_occupied.iter().zip(dists.into_iter()) {
                let cell = cells[idx];
                let enemy_old_core = cell.has_old_core_history()
                    && wars.contains(&war_pair_u16(fid, cell.old_core_faction));
                let cost = occupied_cell_upkeep(
                    dist,
                    rules.occupied_base_upkeep,
                    cost_cfg,
                    false,
                    enemy_old_core,
                );
                upkeep_u64 = upkeep_u64.saturating_add(cost);
                if details.includes(idx) {
                    result.cell_upkeeps.insert(
                        idx,
                        CellUpkeepDetail {
                            upkeep: cost,
                            distance: dist,
                            no_own_port: false,
                            enemy_old_core,
                        },
                    );
                }
            }
        }

        // 2. 海外占領地（中核を含まない連結成分）の維持費
        if !overseas_comps.is_empty() {
            // 港ごとの d_core(P) は同一勢力内で1回だけ計算する
            let mut port_sources_by_sea: HashMap<u32, Vec<(usize, usize, u32)>> = HashMap::new();
            if has_sea && !own_ports_by_sea.is_empty() && !cores.is_empty() {
                let mut unique_ports: Vec<(usize, usize)> = Vec::new();
                let mut port_idx_map: HashMap<(usize, usize), usize> = HashMap::new();
                for ports in own_ports_by_sea.values() {
                    for &p in ports {
                        if !port_idx_map.contains_key(&p) {
                            port_idx_map.insert(p, unique_ports.len());
                            unique_ports.push(p);
                        }
                    }
                }
                let port_core_dists =
                    compute_weighted_chebyshev_distances(cores, &unique_ports, &mut sweep_buf);
                for (&sid, ports) in &own_ports_by_sea {
                    let mut weighted = Vec::with_capacity(ports.len());
                    for &p in ports {
                        let pi = port_idx_map[&p];
                        let d_u32 = port_core_dists[pi].min(INF_DIST as usize) as u32;
                        weighted.push((p.0, p.1, d_u32));
                    }
                    port_sources_by_sea.insert(sid, weighted);
                }
            }

            let mut no_port_cells: Vec<(usize, usize, usize)> = Vec::new();
            let mut sea_landings: HashMap<u32, Vec<(usize, usize, usize)>> = HashMap::new();
            let mut comp_landing_indices: Vec<Vec<usize>> =
                Vec::with_capacity(overseas_comps.len());

            // 同一勢力・同一海域の全海外成分の上陸点を集約し、港距離計算を海域ごとに1回へ共有する
            for comp in &overseas_comps {
                let mut landing_indices: Vec<usize> = Vec::new();
                if !port_sources_by_sea.is_empty() {
                    for &idx in &comp.cells {
                        let x = idx % width;
                        let y = idx / width;
                        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
                            if port_sources_by_sea.contains_key(&sid) {
                                let list = sea_landings.entry(sid).or_default();
                                if list.last() != Some(&(idx, x, y)) {
                                    list.push((idx, x, y));
                                }
                                if landing_indices.last() != Some(&idx) {
                                    landing_indices.push(idx);
                                }
                            }
                        });
                    }
                }
                comp_landing_indices.push(landing_indices);
            }

            // 出発港と上陸点が同じ海域にある場合に限り、全勢力で共用する作業領域を確保する。
            if !sea_landings.is_empty() && comp_dist.is_empty() {
                comp_local_id.resize(total, u32::MAX);
                comp_dist.resize(total, INF_DIST);
                #[cfg(test)]
                SEA_ALLOCATIONS.with(|n| n.set(n.get() + 1));
            }
            // 海域単位で entry_dist(L) = min_{P in own_ports(F, S)} (d_core(P) + cheb(P, L)) を算出し comp_dist へ書き戻す
            for (sid, landings) in &sea_landings {
                let sources = &port_sources_by_sea[sid];
                let targets: Vec<(usize, usize)> =
                    landings.iter().map(|&(_, x, y)| (x, y)).collect();
                let entry_dists =
                    compute_weighted_chebyshev_distances(sources, &targets, &mut sweep_buf);
                for (&(idx, _, _), ed) in landings.iter().zip(entry_dists.into_iter()) {
                    let ed_u32 = ed.min(INF_DIST as usize) as u32;
                    if ed_u32 < comp_dist[idx] {
                        comp_dist[idx] = ed_u32;
                    }
                }
            }

            for (cid, comp) in overseas_comps.iter().enumerate() {
                let marker = cid as u32;
                let landing_indices = &comp_landing_indices[cid];

                if landing_indices.is_empty() {
                    // 自勢力の出発港なし（参戦同盟国港のみ補給・補給切れ猶予中・中核ゼロ）
                    for &idx in &comp.cells {
                        no_port_cells.push((idx, idx % width, idx / width));
                    }
                    continue;
                }

                // 成分内マルチソース Dijkstra: 事前計算済みの各上陸点 entry_dist を始点に展開
                touched_indices.clear();
                for &idx in &comp.cells {
                    comp_local_id[idx] = marker;
                    touched_indices.push(idx);
                }
                dijkstra_heap.clear();
                for &idx in landing_indices {
                    dijkstra_heap.push(Reverse((comp_dist[idx], idx)));
                }
                while let Some(Reverse((d, idx))) = dijkstra_heap.pop() {
                    #[cfg(test)]
                    HEAP_POPS.set(HEAP_POPS.get()+1);
                    if d > comp_dist[idx] {
                        continue;
                    }
                    let x = idx % width;
                    let y = idx / width;
                    let nd = d.saturating_add(1);
                    let min_x = x.saturating_sub(1);
                    let max_x = (x + 1).min(width - 1);
                    let min_y = y.saturating_sub(1);
                    let max_y = (y + 1).min(height - 1);
                    for ny in min_y..=max_y {
                        let row = ny * width;
                        for nx in min_x..=max_x {
                            if nx == x && ny == y {
                                continue;
                            }
                            let nidx = row + nx;
                            if comp_local_id[nidx] == marker && nd < comp_dist[nidx] {
                                comp_dist[nidx] = nd;
                                dijkstra_heap.push(Reverse((nd, nidx)));
                            }
                        }
                    }
                }

                for &idx in &touched_indices {
                    let dist = comp_dist[idx] as usize;
                    comp_local_id[idx] = u32::MAX;
                    comp_dist[idx] = INF_DIST;
                    let cell = cells[idx];
                    let enemy_old_core = cell.has_old_core_history()
                        && wars.contains(&war_pair_u16(fid, cell.old_core_faction));
                    let cost = occupied_cell_upkeep(
                        dist,
                        rules.occupied_base_upkeep,
                        cost_cfg,
                        false,
                        enemy_old_core,
                    );
                    upkeep_u64 = upkeep_u64.saturating_add(cost);
                    if details.includes(idx) {
                        result.cell_upkeeps.insert(
                            idx,
                            CellUpkeepDetail {
                                upkeep: cost,
                                distance: dist,
                                no_own_port: false,
                                enemy_old_core,
                            },
                        );
                    }
                }
            }

            // 自勢力港なしの占領地: 直接距離×2（戦争相手旧中核ならさらに×2 = ×4）
            if !no_port_cells.is_empty() {
                let targets: Vec<(usize, usize)> =
                    no_port_cells.iter().map(|&(_, x, y)| (x, y)).collect();
                let dists = compute_weighted_chebyshev_distances(cores, &targets, &mut sweep_buf);
                for (&(idx, _, _), dist) in no_port_cells.iter().zip(dists.into_iter()) {
                    let cell = cells[idx];
                    let enemy_old_core = cell.has_old_core_history()
                        && wars.contains(&war_pair_u16(fid, cell.old_core_faction));
                    let cost = occupied_cell_upkeep(
                        dist,
                        rules.occupied_base_upkeep,
                        cost_cfg,
                        true,
                        enemy_old_core,
                    );
                    upkeep_u64 = upkeep_u64.saturating_add(cost);
                    if details.includes(idx) {
                        result.cell_upkeeps.insert(
                            idx,
                            CellUpkeepDetail {
                                upkeep: cost,
                                distance: dist,
                                no_own_port: true,
                                enemy_old_core,
                            },
                        );
                    }
                }
            }
        }

        let income = income_u64.min(i64::MAX as u64) as i64;
        let upkeep = upkeep_u64.min(i64::MAX as u64) as i64;
        result.by_faction.insert(
            fid,
            FactionEconomySnapshot {
                income,
                upkeep,
                tribute_delta: 0,
                net: income.saturating_sub(upkeep),
            },
        );
    }

    // 保護国の純利益移転を適用
    if rules.protectorate_point_tribute_pct > 0 && !protectorates.is_empty() {
        let mut transfers: Vec<(u16, u16, i64)> = Vec::new();
        for &(suzerain, protectorate) in protectorates {
            if suzerain == 0 || protectorate == 0 || suzerain == protectorate {
                continue;
            }
            if target_factions
                .is_some_and(|tf| !tf.contains(&suzerain) && !tf.contains(&protectorate))
            {
                continue;
            }
            let raw_net = result
                .by_faction
                .get(&protectorate)
                .map_or(0, |s| s.income.saturating_sub(s.upkeep));
            let (tribute, _) =
                compute_protectorate_tribute(raw_net, rules.protectorate_point_tribute_pct);
            if tribute > 0 {
                transfers.push((suzerain, protectorate, tribute));
            }
        }
        for (suzerain, protectorate, tribute) in transfers {
            if let Some(p_snap) = result.by_faction.get_mut(&protectorate) {
                p_snap.tribute_delta = p_snap.tribute_delta.saturating_sub(tribute);
                p_snap.net = p_snap
                    .income
                    .saturating_sub(p_snap.upkeep)
                    .saturating_add(p_snap.tribute_delta);
            }
            let s_snap = result.by_faction.entry(suzerain).or_default();
            s_snap.tribute_delta = s_snap.tribute_delta.saturating_add(tribute);
            s_snap.net = s_snap
                .income
                .saturating_sub(s_snap.upkeep)
                .saturating_add(s_snap.tribute_delta);
        }
    }

    result
}

/// 盤面全体の全生存勢力の決算収支を計算する便利ラッパー
pub fn compute_all_factions_economy(
    board: &Board,
    wars: &HashSet<(u16, u16)>,
    protectorates: &[(u16, u16)],
    cost_cfg: &CostConfig,
    rules: &GameRulesConfig,
) -> HashMap<u16, FactionEconomySnapshot> {
    let topo = board.get_or_build_terrain_topology();
    compute_board_economy(
        &board.cells,
        &board.cell_development,
        board.width,
        board.height,
        Some(topo.as_ref()),
        wars,
        protectorates,
        cost_cfg,
        rules,
        None,
        None,
        false,
    )
    .by_faction
}

/// 単一勢力（および必要に応じ指定セル）の維持費内訳と収支を計算する
pub fn compute_faction_economy_with_upkeep_details(
    board: &Board,
    faction_id: u16,
    wars: &HashSet<(u16, u16)>,
    protectorates: &[(u16, u16)],
    cost_cfg: &CostConfig,
    rules: &GameRulesConfig,
    abandoned_mask: Option<&HashSet<usize>>,
    details: UpkeepDetails,
) -> BoardEconomyResult {
    let mut targets = HashSet::new();
    if faction_id != 0 {
        targets.insert(faction_id);
        for &(suz, prot) in protectorates {
            if suz == faction_id || prot == faction_id {
                targets.insert(suz);
                targets.insert(prot);
            }
        }
    }
    let topo = board.get_or_build_terrain_topology();
    compute_board_economy(
        &board.cells,
        &board.cell_development,
        board.width,
        board.height,
        Some(topo.as_ref()),
        wars,
        protectorates,
        cost_cfg,
        rules,
        abandoned_mask,
        Some(&targets),
        details,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{
        cell_settlement_income, compute_protectorate_tribute, effective_ap_refill_gain,
        extinction_point_loot, occupied_cell_upkeep,
    };

    fn make_land_board(w: usize, h: usize) -> Board {
        Board::from_terrain(w, h, &vec![1u8; w * h])
    }

    fn set_cell(board: &mut Board, x: usize, y: usize, fid: u16, is_core: bool, dev: u8) {
        let idx = board.idx(x, y);
        board.cells[idx].terrain = 1;
        board.cells[idx].faction_id = fid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
        board.cell_development[idx] = dev;
    }

    #[test]
    fn cell_upkeep_skips_partner_territory() {
        let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
        for (i, cell) in board.cells.iter_mut().take(100_002).enumerate() {
            cell.faction_id = if i < 2 { 1 } else { 2 };
            cell.layers = 1;
            cell.set_core(i == 0 || i == 2);
        }
        for relation in [(1, 2), (2, 1)] {
            PARTNER_VISITS.set(0);
            let compute = |relations: &[(u16, u16)]| compute_faction_economy_with_upkeep_details(
                &board, 1, &HashSet::new(), relations, &CostConfig::default(),
                &GameRulesConfig::default(), None, UpkeepDetails::Cell(1),
            );
            let baseline = compute(&[relation]);
            assert_eq!(PARTNER_VISITS.replace(0), 100_000);
            let local = compute(&[]);
            assert_eq!(PARTNER_VISITS.get(), 0);
            assert_eq!(baseline.cell_upkeeps, local.cell_upkeeps);
            assert_eq!(local.cell_upkeeps.len(), 1);
        }
    }

    #[test]
    fn flat_overseas_matches_detailed_upkeep() {
        let mut terrain = vec![1; 500000];
        terrain[1000..2000].fill(0);
        let mut b = Board::from_terrain(1000,500,&terrain);
        set_cell(&mut b,0,0,1,true,2);
        set_cell(&mut b,1,0,1,false,1);
        for i in 2000..52000 { b.cells[i].faction_id=1; b.cells[i].layers=1; }
        b.cells[5000].old_core_faction=2;
        b.cells[5000].set_old_core_ttl(5);
        let cost = CostConfig { core_distance_rate: 0.0, ..Default::default() };
        for mask in [None, Some(HashSet::from([0,1]))] {
            let calc = |d| compute_faction_economy_with_upkeep_details(&b,1,
                &HashSet::from([(1,2)]), &[], &cost, &GameRulesConfig::default(), mask.as_ref(), d);
            SEA_ALLOCATIONS.set(0);
            HEAP_POPS.set(0);
            let reference = calc(UpkeepDetails::All);
            if mask.is_none() {
                assert_eq!(SEA_ALLOCATIONS.get(),1);
                assert_eq!(HEAP_POPS.get(),50000);
            }
            SEA_ALLOCATIONS.set(0);
            HEAP_POPS.set(0);
            assert_eq!(calc(UpkeepDetails::None).by_faction,reference.by_faction);
            let amount = calc(UpkeepDetails::CellAmount(5000));
            assert_eq!(amount.by_faction, reference.by_faction);
            assert_eq!(amount.cell_upkeeps.len(), 1);
            assert_eq!(amount.cell_upkeeps[&5000], CellUpkeepDetail {
                distance: 0, ..reference.cell_upkeeps[&5000]
            });
            assert_eq!((SEA_ALLOCATIONS.get(),HEAP_POPS.get()),(0,0));
        }
    }

    #[test]
    fn upkeep_details_limit_entries_without_changing_totals() {
        let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
        for (i, cell) in board.cells.iter_mut().take(100_001).enumerate() {
            cell.faction_id = 1;
            cell.layers = 1;
            cell.set_core(i == 0);
        }
        let compute = |details| compute_faction_economy_with_upkeep_details(
            &board, 1, &HashSet::new(), &[], &CostConfig::default(),
            &GameRulesConfig::default(), None, details,
        );
        SEA_ALLOCATIONS.set(0);
        let all = compute(UpkeepDetails::All);
        assert_eq!(all.cell_upkeeps.len(), 100_000);
        let none = compute(UpkeepDetails::None);
        assert_eq!(none.cell_upkeeps.capacity(), 0);
        assert_eq!(none.by_faction, all.by_faction);
        let one = compute(UpkeepDetails::Cell(91234));
        assert_eq!(SEA_ALLOCATIONS.get(), 0);
        assert_eq!(one.by_faction, all.by_faction);
        assert_eq!(one.cell_upkeeps, HashMap::from([(91234, all.cell_upkeeps[&91234])]));

        let mut terrain = vec![1; 2500];
        terrain[2] = 0;
        let mut coast = Board::from_terrain(50, 50, &terrain);
        set_cell(&mut coast, 0, 0, 1, true, 1);
        set_cell(&mut coast, 3, 0, 1, false, 1);
        let no_port = compute_faction_economy_with_upkeep_details(
            &coast, 1, &HashSet::new(), &[], &CostConfig::default(),
            &GameRulesConfig::default(), None, UpkeepDetails::Cell(3),
        );
        assert!(no_port.cell_upkeeps[&3].no_own_port);
        assert_eq!(SEA_ALLOCATIONS.get(), 0);
    }

    #[test]
    fn phase1_pure_economy_formulas_match_spec() {
        let cost = CostConfig::default();
        let rules = GameRulesConfig::default();

        // 開発度1→5のコスト: 50, 100, 150, 200（合計 500 AP）
        assert_eq!(cost.develop_ap_cost(1), 50);
        assert_eq!(cost.develop_ap_cost(2), 100);
        assert_eq!(cost.develop_ap_cost(3), 150);
        assert_eq!(cost.develop_ap_cost(4), 200);
        let total: u32 = (1u8..5u8).map(|d| u32::from(cost.develop_ap_cost(d))).sum();
        assert_eq!(total, 500);

        // 産出: 中核のみ 10, 25, 50, 100, 200、占領地は 0
        assert_eq!(cell_settlement_income(true, 1, rules.dev1_core_point_income), 10);
        assert_eq!(cell_settlement_income(true, 2, rules.dev1_core_point_income), 25);
        assert_eq!(cell_settlement_income(true, 3, rules.dev1_core_point_income), 50);
        assert_eq!(cell_settlement_income(true, 4, rules.dev1_core_point_income), 100);
        assert_eq!(cell_settlement_income(true, 5, rules.dev1_core_point_income), 200);
        assert_eq!(cell_settlement_income(false, 1, rules.dev1_core_point_income), 0);
        assert_eq!(cell_settlement_income(false, 5, rules.dev1_core_point_income), 0);
        assert_eq!(cell_settlement_income(true, 0, rules.dev1_core_point_income), 0);

        // 維持費: 距離15・16・25・26 → 1・2・2・3
        assert_eq!(occupied_cell_upkeep(15, 1, &cost, false, false), 1);
        assert_eq!(occupied_cell_upkeep(16, 1, &cost, false, false), 2);
        assert_eq!(occupied_cell_upkeep(25, 1, &cost, false, false), 2);
        assert_eq!(occupied_cell_upkeep(26, 1, &cost, false, false), 3);
        // 距離26・自国港なし・戦争相手旧中核 → 3 * 2 * 2 = 12
        assert_eq!(occupied_cell_upkeep(26, 1, &cost, true, true), 12);

        // 保護国移転: 純利益101 → (50, 51)、20K-8K=12K → (6000, 6000)、0以下は移転なし
        assert_eq!(compute_protectorate_tribute(101, 50), (50, 51));
        assert_eq!(compute_protectorate_tribute(12_000, 50), (6_000, 6_000));
        assert_eq!(compute_protectorate_tribute(0, 50), (0, 0));
        assert_eq!(compute_protectorate_tribute(-50, 50), (0, -50));

        // 赤字時AP半減（端数切り捨て）
        assert_eq!(effective_ap_refill_gain(15, -1), 7);
        assert_eq!(effective_ap_refill_gain(15, 0), 15);
        assert_eq!(effective_ap_refill_gain(15, 100), 15);

        // 滅亡報酬（正の残高のみ半分・端数切り捨て）
        assert_eq!(extinction_point_loot(101), 50);
        assert_eq!(extinction_point_loot(0), 0);
        assert_eq!(extinction_point_loot(-10_000), 0);
    }

    #[test]
    fn economy_calculates_land_overseas_detour_no_port_old_core_and_protectorate() {
        let mut terrain = vec![0u8; 50 * 50];
        // 本土（左）: x=1..=10, y=4..=8（(2,6)〜(9,6)は内陸で、(10,6)のみ海へ接する港）
        for y in 4..=8 {
            for x in 1..=10 {
                terrain[y * 50 + x] = 1;
            }
        }
        // 海外島（右）: x=20..=30, y=4..=12（(20,6)のみ海へ接し、内陸を迂回して(21,8)へ至る）
        for y in 4..=12 {
            for x in 20..=30 {
                terrain[y * 50 + x] = 1;
            }
        }
        let mut board = Board::from_terrain(50, 50, &terrain);

        // 勢力1の中核 (2, 6) dev=2 (25)、港 (10,6) まで陸続き占領地 (3..=10, 6)
        set_cell(&mut board, 2, 6, 1, true, 2);
        for x in 3..=10 {
            set_cell(&mut board, x, 6, 1, false, 1);
        }
        // 海外島の占領地: 上陸地点 (20,6) から内陸をコの字に迂回し (21,8) へ到達
        // (21,7), (22,7), (23,7) は中立陸地のため8近傍でも短絡できない
        let overseas_path = [
            (20, 6),
            (21, 6),
            (22, 6),
            (23, 6),
            (24, 7),
            (23, 8),
            (22, 8),
            (21, 8),
        ];
        for &(x, y) in &overseas_path {
            set_cell(&mut board, x, y, 1, false, 1);
        }
        // 海外奥地 (21, 8) は戦争相手(勢力2)の旧中核履歴あり
        let old_idx = board.idx(21, 8);
        board.cells[old_idx].old_core_faction = 2;
        board.cells[old_idx].set_old_core_ttl(5);

        let wars = HashSet::from([war_pair_u16(1, 2)]);
        let cost = CostConfig::default();
        let rules = GameRulesConfig::default();
        SEA_ALLOCATIONS.set(0);
        let detail = compute_faction_economy_with_upkeep_details(
            &board, 1, &wars, &[], &cost, &rules, None, UpkeepDetails::All,
        );
        assert_eq!(SEA_ALLOCATIONS.get(), 1);
        let amount = compute_faction_economy_with_upkeep_details(
            &board, 1, &wars, &[], &cost, &rules, None, UpkeepDetails::CellAmount(old_idx),
        );
        assert_eq!(amount.cell_upkeeps[&old_idx], detail.cell_upkeeps[&old_idx]);
        assert_eq!(SEA_ALLOCATIONS.get(), 2);
        // 出発港 (10,6): d_core = 8, 上陸地点 (20,6): cheb = 10 -> entry_dist = 18
        assert_eq!(detail.cell_upkeeps[&board.idx(20, 6)].distance, 18);
        assert_eq!(detail.cell_upkeeps[&board.idx(20, 6)].upkeep, 2);
        assert!(!detail.cell_upkeeps[&board.idx(20, 6)].no_own_port);
        // コの字の終端 (21,8): 上陸地点(20,6)から自領を7ステップ迂回 -> 18 + 7 = 25
        // 戦争相手旧中核なので基本段階2(16..=25) × 2 = 4
        let far = detail.cell_upkeeps[&board.idx(21, 8)];
        assert_eq!(far.distance, 25);
        assert!(far.enemy_old_core);
        assert!(!far.no_own_port);
        assert_eq!(far.upkeep, 4);

        // 出発港 (10,6) を仮放棄すると本土に自国港が残らないため海外島は自国港なし扱い:
        // (21,8) の直接距離 = max(21-2, 8-6) = 19 -> 基本2 × 港なし2 × 戦争旧中核2 = 8
        let abandoned = HashSet::from([board.idx(10, 6)]);
        let after = compute_faction_economy_with_upkeep_details(
            &board,
            1,
            &wars,
            &[],
            &cost,
            &rules,
            Some(&abandoned), UpkeepDetails::All,
        );
        let far_after = after.cell_upkeeps[&board.idx(21, 8)];
        assert_eq!(far_after.distance, 19);
        assert!(far_after.no_own_port);
        assert!(far_after.enemy_old_core);
        assert_eq!(far_after.upkeep, 8);
    }

    #[test]
    fn economy_applies_protectorate_net_profit_transfer() {
        let mut board = make_land_board(50, 50);
        // 勢力1（宗主国）: 中核1マス dev=1 (産出10)
        set_cell(&mut board, 5, 5, 1, true, 1);
        // 勢力2（保護国）: 中核1マス dev=3 (産出50) + 占領地1マス(距離1, 維持1) -> 純利益49
        // 50%移転切捨: 宗主国へ24、保護国に25残る
        set_cell(&mut board, 20, 20, 2, true, 3);
        set_cell(&mut board, 21, 20, 2, false, 1);

        let rules = GameRulesConfig::default();
        let cost = CostConfig::default();
        let econ = compute_all_factions_economy(&board, &HashSet::new(), &[(1, 2)], &cost, &rules);
        assert_eq!(
            econ[&1],
            FactionEconomySnapshot {
                income: 10,
                upkeep: 0,
                tribute_delta: 24,
                net: 34,
            }
        );
        assert_eq!(
            econ[&2],
            FactionEconomySnapshot {
                income: 50,
                upkeep: 1,
                tribute_delta: -24,
                net: 25,
            }
        );
    }

    #[test]
    fn sweep_matches_pairwise_for_dense_sources_and_targets() {
        let mut sources = Vec::new();
        let mut targets = Vec::new();
        for y in (0..40).step_by(2) {
            for x in (0..40).step_by(2) {
                if (x + y) % 4 == 0 {
                    sources.push((x, y, ((x * 3 + y) % 7) as u32));
                }
                targets.push((x + 1, y + 1));
            }
        }
        // スイープを強制実行して全ペア総当たりと完全一致を確認する
        let mut sweep = vec![INF_DIST; 50 * 50];
        for &(sx, sy, g) in &sources {
            sweep[sy * 50 + sx] = g;
        }
        sweep_weighted_chebyshev_in_place(&mut sweep, 50, 50);
        for &(tx, ty) in &targets {
            let expected = sources
                .iter()
                .map(|&(sx, sy, g)| u64::from(g) + (tx.abs_diff(sx).max(ty.abs_diff(sy)) as u64))
                .min()
                .unwrap();
            assert_eq!(u64::from(sweep[ty * 50 + tx]), expected, "mismatch at ({tx},{ty})");
        }
    }
}

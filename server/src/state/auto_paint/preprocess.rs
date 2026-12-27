use super::*;
use super::candidates::{compute_adjacent_tier_and_count, FactionCandidates};

const MAX_EXTRA_PROXIMITY_CORES: usize = 64;
const SPARSE_PROXIMITY_BBOX_AREA_THRESHOLD: usize = 65_536;

/// 自勢力中核からチェビシェフ距離 threshold 以内のマスを O(1) で判定するためのビットマスク
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::state) struct CoreProximityMask {
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    threshold: usize,
    pub(super) has_cores: bool,
    bits: Vec<u64>,
    extra_cores: Vec<(usize, usize)>,
}

impl CoreProximityMask {
    /// 中核シード座標群から半径 `threshold` のチェビシェフ近傍マスクを 1D 水平・垂直膨張（O(対象領域面積)）で構築する
    pub(in crate::state) fn build(
        board_width: usize,
        board_height: usize,
        core_seeds: &[(usize, usize)],
        threshold: usize,
    ) -> Self {
        if board_width == 0 || board_height == 0 || core_seeds.is_empty() {
            return Self {
                x0: 0,
                y0: 0,
                w: 0,
                h: 0,
                threshold,
                has_cores: false,
                bits: Vec::new(),
                extra_cores: Vec::new(),
            };
        }
        let mut min_x = usize::MAX;
        let mut max_x = 0usize;
        let mut min_y = usize::MAX;
        let mut max_y = 0usize;
        let mut valid_count = 0usize;
        for &(cx, cy) in core_seeds {
            if cx < board_width && cy < board_height {
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                valid_count += 1;
            }
        }
        if valid_count == 0 {
            return Self {
                x0: 0,
                y0: 0,
                w: 0,
                h: 0,
                threshold,
                has_cores: false,
                bits: Vec::new(),
                extra_cores: Vec::new(),
            };
        }
        let x0 = min_x.saturating_sub(threshold);
        let x1 = max_x.saturating_add(threshold).min(board_width - 1);
        let y0 = min_y.saturating_sub(threshold);
        let y1 = max_y.saturating_add(threshold).min(board_height - 1);
        let w = x1 - x0 + 1;
        let h = y1 - y0 + 1;
        let area = w * h;
        // 遠隔飛び地等で中核数が少ないのにバウンディングボックスだけ巨大な場合は、密配列を確保せず extra_cores で直接判定する
        if valid_count <= MAX_EXTRA_PROXIMITY_CORES && area > SPARSE_PROXIMITY_BBOX_AREA_THRESHOLD {
            let mut extra_cores = Vec::with_capacity(valid_count);
            for &(cx, cy) in core_seeds {
                if cx < board_width && cy < board_height && !extra_cores.contains(&(cx, cy)) {
                    extra_cores.push((cx, cy));
                }
            }
            return Self {
                x0: 0,
                y0: 0,
                w: 0,
                h: 0,
                threshold,
                has_cores: true,
                bits: Vec::new(),
                extra_cores,
            };
        }
        let mut buf = vec![0u8; area];
        for &(cx, cy) in core_seeds {
            if cx < board_width && cy < board_height {
                buf[(cy - y0) * w + (cx - x0)] = 1;
            }
        }
        // Pass 1: 水平方向の半径 threshold 膨張（元シード=bit0, 水平膨張=bit0|bit1）
        for ly in 0..h {
            let row = ly * w;
            let mut rem = 0usize;
            for lx in 0..w {
                let idx = row + lx;
                if (buf[idx] & 1) != 0 {
                    rem = threshold;
                } else if rem > 0 {
                    rem -= 1;
                    buf[idx] |= 2;
                }
            }
            let mut rem = 0usize;
            for lx in (0..w).rev() {
                let idx = row + lx;
                if (buf[idx] & 1) != 0 {
                    rem = threshold;
                } else if rem > 0 {
                    rem -= 1;
                    buf[idx] |= 2;
                }
            }
        }
        // Pass 2: 垂直方向の半径 threshold 膨張（水平膨張結果 bit0|bit1 を読んで bit2 へ出力）
        for lx in 0..w {
            let mut rem = 0usize;
            for ly in 0..h {
                let idx = ly * w + lx;
                if (buf[idx] & 3) != 0 {
                    rem = threshold;
                    buf[idx] |= 4;
                } else if rem > 0 {
                    rem -= 1;
                    buf[idx] |= 4;
                }
            }
            let mut rem = 0usize;
            for ly in (0..h).rev() {
                let idx = ly * w + lx;
                if (buf[idx] & 3) != 0 {
                    rem = threshold;
                } else if rem > 0 {
                    rem -= 1;
                    buf[idx] |= 4;
                }
            }
        }
        let mut bits = vec![0u64; area.div_ceil(64)];
        for (i, &val) in buf.iter().enumerate() {
            if (val & 4) != 0 {
                bits[i / 64] |= 1u64 << (i % 64);
            }
        }
        Self {
            x0,
            y0,
            w,
            h,
            threshold,
            has_cores: true,
            bits,
            extra_cores: Vec::new(),
        }
    }

    /// 新規に獲得した中核 (cx, cy) の近傍範囲を既存マスクへインプレース追加する（既存 bbox 外は上限まで extra_cores へ保持）
    pub(in crate::state) fn mark_core(
        &mut self,
        cx: usize,
        cy: usize,
        board_width: usize,
        board_height: usize,
    ) -> bool {
        if !self.has_cores || board_width == 0 || board_height == 0 {
            return false;
        }
        let rx0 = cx.saturating_sub(self.threshold);
        let rx1 = cx.saturating_add(self.threshold).min(board_width - 1);
        let ry0 = cy.saturating_sub(self.threshold);
        let ry1 = cy.saturating_add(self.threshold).min(board_height - 1);
        if rx0 < self.x0 || ry0 < self.y0 || rx1 >= self.x0 + self.w || ry1 >= self.y0 + self.h {
            if !self.extra_cores.contains(&(cx, cy)) {
                if self.extra_cores.len() >= MAX_EXTRA_PROXIMITY_CORES {
                    return false;
                }
                self.extra_cores.push((cx, cy));
            }
            return true;
        }
        for y in ry0..=ry1 {
            let row = (y - self.y0) * self.w;
            for x in rx0..=rx1 {
                let bit = row + (x - self.x0);
                self.bits[bit / 64] |= 1u64 << (bit % 64);
            }
        }
        true
    }

    #[inline]
    pub(in crate::state) fn is_within(&self, x: usize, y: usize) -> bool {
        if !self.has_cores {
            // board.is_within_core_distance と同様、自勢力中核が存在しない場合は距離加算なしの近距離扱い
            return true;
        }
        if x >= self.x0 && y >= self.y0 {
            let lx = x - self.x0;
            let ly = y - self.y0;
            if lx < self.w && ly < self.h {
                let bit = ly * self.w + lx;
                if ((self.bits[bit / 64] >> (bit % 64)) & 1) != 0 {
                    return true;
                }
            }
        }
        self.extra_cores
            .iter()
            .any(|&(cx, cy)| cx.abs_diff(x) <= self.threshold && cy.abs_diff(y) <= self.threshold)
    }
}

/// 自動塗りシミュレーション前処理（全盤面スキャン・中核連結BFS・全体モード候補構築）の結果
#[derive(Default)]
pub(in crate::state) struct AutoPaintPreprocessResult {
    pub(super) has_sea: bool,
    pub(in crate::state) candidates_by_faction: HashMap<u16, FactionCandidates>,
    pub(in crate::state) owned_cells_by_faction: HashMap<u16, Vec<(usize, usize)>>,
    pub(in crate::state) factions_with_territory: HashSet<u16>,
    pub(in crate::state) territory_counts: HashMap<u16, usize>,
    pub(in crate::state) core_counts: HashMap<u16, usize>,
    pub(in crate::state) is_core_connected: Vec<bool>,
    pub(in crate::state) core_proximity_by_faction: HashMap<u16, CoreProximityMask>,
}

/// 指定勢力の所有セル一覧から全体モード用の隣接塗抹候補集合を構築する
pub(super) fn build_faction_candidates_for_faction(
    tmp_board: &Board,
    require_core_connection: bool,
    is_core_connected: &[bool],
    owned_cells: &HashMap<u16, Vec<(usize,usize)>>,
    fid: u16,
    wars: &HashSet<(i64, i64)>,
    cost_cfg: &CostConfig,
    core_proximity: &HashMap<u16, CoreProximityMask>,
) -> FactionCandidates {
    let w = tmp_board.width;
    let h = tmp_board.height;
    let mut cand = FactionCandidates::default();
    let mut sources = vec![fid];
    if tmp_board.support.contains_key(&(fid,0)) {
        for (&(actor,enemy),ids) in &tmp_board.support {
            if actor==fid && enemy!=0 {sources.extend_from_slice(ids);}
        }
        sources.sort_unstable();
        sources.dedup();
    }
    for &(x, y) in sources.iter().filter_map(|id|owned_cells.get(id)).flatten() {
        // 海なし・中核ありなら補給源は中核連結した自領だけ。連結復旧時は
        // 昇格した全マスの近傍更新で再登録する。敵地の支援判定は従来通り。
        let skip_neutral = require_core_connection
            && (!is_core_connected[tmp_board.idx(x, y)] || tmp_board.cells[tmp_board.idx(x, y)].faction_id != fid);
        if skip_neutral && wars.is_empty() { continue; }
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let ux = nx as usize;
                let uy = ny as usize;
                if cand.contains(&(ux, uy)) {
                    continue;
                }
                let nc = tmp_board.cells[tmp_board.idx(ux, uy)];
                if skip_neutral && nc.faction_id == 0 { continue; }
                if nc.is_land()
                    && nc.faction_id != fid
                    && (nc.faction_id == 0 || wars.contains(&war_pair(fid, nc.faction_id)))
                {
                    if let Some((tier, adj)) = compute_adjacent_tier_and_count(
                        tmp_board,
                        is_core_connected,
                        ux,
                        uy,
                        fid,
                        cost_cfg,
                        core_proximity,
                    ) {
                        let is_support_only = super::candidates::is_support_only_enemy_candidate(
                            tmp_board,
                            ux,
                            uy,
                            fid,
                            nc.faction_id,
                        );
                        cand.upsert_classified((ux, uy), nc.faction_id, tier, adj, is_support_only);
                    }
                }
            }
        }
    }
    cand
}

/// 1パスで全勢力の既存領土有無・中核数・自動塗り対象勢力の中核連結元・全体モード隣接候補を一括構築する
#[cfg(test)]
pub(in crate::state) fn preprocess_auto_paint_board(
    tmp_board: &Board,
    active_auto_paint_factions: &HashSet<u16>,
    active_all_factions: &HashSet<u16>,
    wars: &HashSet<(i64, i64)>,
    cost_cfg: &CostConfig,
    use_parallel: bool,
) -> AutoPaintPreprocessResult {
    preprocess_for_consumers(tmp_board, active_auto_paint_factions, active_all_factions,
        active_auto_paint_factions, wars, cost_cfg, use_parallel)
}

pub(in crate::state) fn preprocess_for_consumers(
    tmp_board: &Board,
    active_auto_paint_factions: &HashSet<u16>,
    active_all_factions: &HashSet<u16>,
    proximity_consumers: &HashSet<u16>,
    wars: &HashSet<(i64, i64)>,
    cost_cfg: &CostConfig,
    use_parallel: bool,
) -> AutoPaintPreprocessResult {
    let w = tmp_board.width;
    let h = tmp_board.height;
    let total_cells = w * h;
    let mut owned_cells_by_faction: HashMap<u16, Vec<(usize, usize)>> = HashMap::new();
    let mut factions_with_territory: HashSet<u16> = HashSet::new();
    let mut territory_counts: HashMap<u16, usize> = HashMap::new();
    let mut core_counts: HashMap<u16, usize> = HashMap::new();
    let mut core_seeds_by_faction: HashMap<u16, Vec<(usize, usize)>> = HashMap::new();
    let run_parallel = use_parallel && crate::board::should_use_parallel_scan(total_cells);
    let mut has_sea = false;

    if run_parallel {
        #[derive(Default)]
        struct ScanChunk {
            has_sea: bool,
            pub(in crate::state) territory_counts: HashMap<u16, usize>,
            pub(in crate::state) core_counts: HashMap<u16, usize>,
            pub(in crate::state) owned_cells_by_faction: HashMap<u16, Vec<(usize, usize)>>,
            core_seeds_by_faction: HashMap<u16, Vec<(usize, usize)>>,
        }

        let num_threads = rayon::current_num_threads().max(1);
        let target_chunks = (num_threads * 2).clamp(2, 64);
        let rows_per_chunk = h.div_ceil(target_chunks).max(16);
        let chunk_len = w * rows_per_chunk;
        let parts: Vec<ScanChunk> = tmp_board
            .cells
            .par_chunks(chunk_len)
            .enumerate()
            .map(|(chunk_idx, chunk)| {
                let mut part = ScanChunk::default();
                let start_y = chunk_idx * rows_per_chunk;
                for (dy, row) in chunk.chunks(w).enumerate() {
                    let y = start_y + dy;
                    for (x, &c) in row.iter().enumerate() {
                        part.has_sea |= !c.is_land();
                        if !c.is_land() || c.faction_id == 0 {
                            continue;
                        }
                        *part.territory_counts.entry(c.faction_id).or_insert(0) += 1;
                        if c.is_core() {
                            *part.core_counts.entry(c.faction_id).or_insert(0) += 1;
                            if active_auto_paint_factions.contains(&c.faction_id) {
                                part.core_seeds_by_faction
                                    .entry(c.faction_id)
                                    .or_default()
                                    .push((x, y));
                            }
                        }
                        if active_auto_paint_factions.contains(&c.faction_id) {
                            part.owned_cells_by_faction
                                .entry(c.faction_id)
                                .or_default()
                                .push((x, y));
                        }
                    }
                }
                part
            })
            .collect();

        // マージ前に勢力ごとの総件数を集計して Vec を事前確保し、再確保を減らす
        let mut owned_reserve: HashMap<u16, usize> = HashMap::new();
        let mut seeds_reserve: HashMap<u16, usize> = HashMap::new();
        for part in &parts {
            has_sea |= part.has_sea;
            for (&fid, list) in &part.owned_cells_by_faction {
                *owned_reserve.entry(fid).or_insert(0) += list.len();
            }
            for (&fid, seeds) in &part.core_seeds_by_faction {
                *seeds_reserve.entry(fid).or_insert(0) += seeds.len();
            }
        }
        for (fid, cap) in owned_reserve {
            owned_cells_by_faction
                .entry(fid)
                .or_insert_with(|| Vec::with_capacity(cap));
        }
        for (fid, cap) in seeds_reserve {
            core_seeds_by_faction
                .entry(fid)
                .or_insert_with(|| Vec::with_capacity(cap));
        }

        // チャンク結果を行順のまま結合し、セル走査順序を直列版と一致させる
        for part in parts {
            for (fid, cnt) in part.territory_counts {
                factions_with_territory.insert(fid);
                *territory_counts.entry(fid).or_insert(0) += cnt;
            }
            for (fid, cnt) in part.core_counts {
                *core_counts.entry(fid).or_insert(0) += cnt;
            }
            for (fid, list) in part.owned_cells_by_faction {
                owned_cells_by_faction.entry(fid).or_default().extend(list);
            }
            for (fid, seeds) in part.core_seeds_by_faction {
                core_seeds_by_faction.entry(fid).or_default().extend(seeds);
            }
        }
    } else {
        for y in 0..h {
            for x in 0..w {
                let idx = tmp_board.idx(x, y);
                let c = tmp_board.cells[idx];
                has_sea |= !c.is_land();
                if !c.is_land() || c.faction_id == 0 {
                    continue;
                }
                factions_with_territory.insert(c.faction_id);
                *territory_counts.entry(c.faction_id).or_insert(0) += 1;
                if c.is_core() {
                    *core_counts.entry(c.faction_id).or_insert(0) += 1;
                    if active_auto_paint_factions.contains(&c.faction_id) {
                        core_seeds_by_faction
                            .entry(c.faction_id)
                            .or_default()
                            .push((x, y));
                    }
                }
                if active_auto_paint_factions.contains(&c.faction_id) {
                    owned_cells_by_faction
                        .entry(c.faction_id)
                        .or_default()
                        .push((x, y));
                }
            }
        }
    }

    // 中核距離倍率有効時は、拡張手番・支援先ごとの「中核からしきい値以内」マスクを O(N) で事前構築し、Step 3 や周辺更新の O(チャンク) 走査を回避する
    let core_proximity_by_faction: HashMap<u16, CoreProximityMask> =
        if cost_cfg.core_distance_rate > 0.0 {
            let threshold = cost_cfg.core_distance_threshold as usize;
            let mut prox_fids: Vec<u16> = proximity_consumers.iter().copied().collect();
            prox_fids.sort_unstable();
            if run_parallel && prox_fids.len() >= 2 {
                prox_fids
                    .par_iter()
                    .map(|&fid| {
                        let seeds = core_seeds_by_faction
                            .get(&fid)
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]);
                        (fid, CoreProximityMask::build(w, h, seeds, threshold))
                    })
                    .collect()
            } else {
                prox_fids
                    .into_iter()
                    .map(|fid| {
                        let seeds = core_seeds_by_faction
                            .get(&fid)
                            .map(|v| v.as_slice())
                            .unwrap_or(&[]);
                        (fid, CoreProximityMask::build(w, h, seeds, threshold))
                    })
                    .collect()
            }
        } else {
            HashMap::new()
        };

    // Step 2: 自動塗り対象勢力の中核クラスタ連結性を8近傍BFSで確定する
    // 勢力単位でローカルビットセット（バウンディングボックス）を用いた非アトミックBFSを実行し、最後に1度だけ盤面配列へ書き込む
    let is_core_connected: Vec<bool> = if run_parallel && core_seeds_by_faction.len() >= 2 {
        debug_assert!(total_cells <= u32::MAX as usize);
        let owned_ref = &owned_cells_by_faction;
        let seeds_vec: Vec<(u16, Vec<(usize, usize)>)> = core_seeds_by_faction.into_iter().collect();
        let per_faction_indices: Vec<Vec<u32>> = seeds_vec
            .par_iter()
            .map(|&(fid, ref seeds)| {
                let Some(owned) = owned_ref.get(&fid) else {
                    return Vec::new();
                };
                if owned.is_empty() || seeds.is_empty() {
                    return Vec::new();
                }
                let mut min_x = usize::MAX;
                let mut max_x = 0usize;
                let mut min_y = usize::MAX;
                let mut max_y = 0usize;
                for &(ox, oy) in owned {
                    if ox < min_x {
                        min_x = ox;
                    }
                    if ox > max_x {
                        max_x = ox;
                    }
                    if oy < min_y {
                        min_y = oy;
                    }
                    if oy > max_y {
                        max_y = oy;
                    }
                }
                let bw = max_x - min_x + 1;
                let bh = max_y - min_y + 1;
                let local_len = bw * bh;
                let mut visited_bits = vec![0u64; local_len.div_ceil(64)];
                let mut visited_indices = Vec::with_capacity(owned.len().min(local_len));
                let mut queue: VecDeque<(usize, usize)> = VecDeque::with_capacity(seeds.len());

                let mut mark_visited = |ux: usize, uy: usize, out: &mut Vec<u32>| -> bool {
                    if ux < min_x || ux > max_x || uy < min_y || uy > max_y {
                        return false;
                    }
                    let bit = (uy - min_y) * bw + (ux - min_x);
                    let word = bit / 64;
                    let mask = 1u64 << (bit % 64);
                    if (visited_bits[word] & mask) != 0 {
                        return false;
                    }
                    visited_bits[word] |= mask;
                    out.push(tmp_board.idx(ux, uy) as u32);
                    true
                };

                for &(sx, sy) in seeds {
                    if mark_visited(sx, sy, &mut visited_indices) {
                        queue.push_back((sx, sy));
                    }
                }
                while let Some((cx, cy)) = queue.pop_front() {
                    for (dx, dy) in AUTO_PAINT_DIRS_8 {
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                            let ux = nx as usize;
                            let uy = ny as usize;
                            if ux < min_x || ux > max_x || uy < min_y || uy > max_y {
                                continue;
                            }
                            let nidx = tmp_board.idx(ux, uy);
                            let nc = tmp_board.cells[nidx];
                            if nc.is_land()
                                && nc.faction_id == fid
                                && mark_visited(ux, uy, &mut visited_indices)
                            {
                                queue.push_back((ux, uy));
                            }
                        }
                    }
                }
                visited_indices
            })
            .collect();

        let mut connected = vec![false; total_cells];
        for indices in per_faction_indices {
            for idx in indices {
                connected[idx as usize] = true;
            }
        }
        connected
    } else {
        let mut connected = vec![false; total_cells];
        let mut core_bfs_queue: VecDeque<(usize, usize, u16)> = VecDeque::new();
        for (fid, seeds) in core_seeds_by_faction {
            for (sx, sy) in seeds {
                let sidx = tmp_board.idx(sx, sy);
                if !connected[sidx] {
                    connected[sidx] = true;
                    core_bfs_queue.push_back((sx, sy, fid));
                }
            }
        }
        while let Some((cx, cy, fid)) = core_bfs_queue.pop_front() {
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let ux = nx as usize;
                    let uy = ny as usize;
                    let nidx = tmp_board.idx(ux, uy);
                    let nc = tmp_board.cells[nidx];
                    if nc.is_land() && nc.faction_id == fid && !connected[nidx] {
                        connected[nidx] = true;
                        core_bfs_queue.push_back((ux, uy, fid));
                    }
                }
            }
        }
        connected
    };

    // Step 3: 全体モード勢力の隣接塗抹候補を Tier × 隣接数バケットへ登録する
    let mut all_fids: Vec<u16> = active_all_factions
        .iter()
        .copied()
        .filter(|fid| owned_cells_by_faction.contains_key(fid) || tmp_board.support.contains_key(&(*fid, 0)))
        .collect();
    all_fids.sort_unstable();
    let candidates_by_faction: HashMap<u16, FactionCandidates> =
        if run_parallel && all_fids.len() >= 2 {
        all_fids
            .par_iter()
            .map(|&fid| {
                (
                    fid,
                    build_faction_candidates_for_faction(
                        tmp_board,
                        !has_sea && core_counts.contains_key(&fid),
                        &is_core_connected,
                        &owned_cells_by_faction,
                        fid,
                        wars,
                        cost_cfg,
                        &core_proximity_by_faction,
                    ),
                )
            })
            .collect()
    } else {
        let mut map = HashMap::with_capacity(all_fids.len());
        for fid in all_fids {
            map.insert(
                fid,
                build_faction_candidates_for_faction(
                    tmp_board,
                    !has_sea && core_counts.contains_key(&fid),
                    &is_core_connected,
                    &owned_cells_by_faction,
                    fid,
                    wars,
                    cost_cfg,
                    &core_proximity_by_faction,
                ),
            );
        }
        map
    };

    AutoPaintPreprocessResult {
        has_sea,
        candidates_by_faction,
        owned_cells_by_faction,
        factions_with_territory,
        territory_counts,
        core_counts,
        is_core_connected,
        core_proximity_by_faction,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landless_ally_can_attack_from_joint_participant() {
        let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
        board.cells[255].faction_id = 3;
        board.cells[256].faction_id = 2;
        board.support.insert((1, 0), vec![1, 3].into());
        board.support.insert((1, 2), vec![1, 3].into());
        let result = preprocess_auto_paint_board(
            &board, &HashSet::from([1, 3]), &HashSet::from([1]),
            &HashSet::from([war_pair(1, 2)]), &CostConfig::default(), false,
        );
        assert!(result.candidates_by_faction[&1].contains(&(6, 5)));
    }

    #[test]
    fn sparse_distant_cores_skip_dense_bitset_and_preserve_queries() {
        let mut mask = CoreProximityMask::build(1000, 1000, &[(5, 5), (990, 990)], 10);
        assert!(mask.bits.is_empty(), "スパース遠隔中核では密ビットセットを確保しないべき");
        assert_eq!(mask.extra_cores.len(), 2);
        assert!(mask.is_within(15, 15));
        assert!(!mask.is_within(16, 5));
        assert!(mask.is_within(980, 995));
        assert!(!mask.is_within(500, 500));
        assert!(mask.mark_core(500, 500, 1000, 1000));
        assert!(mask.is_within(505, 495));
    }
}

#[test]
fn defense_mask_is_only_needed_for_expansion_or_support() {
    for count in [2, 65, 5000] {
        let mut board = Board::from_terrain(1000, 500, &vec![1; 500000]);
        for n in 0..count {
            let i = n * 499999usize / (count - 1);
            board.cells[i].faction_id = 1;
            board.cells[i].set_core(true);
        }
        let mut cost = CostConfig::default();
        cost.core_distance_rate = 1.0;
        let active = HashSet::from([1]);
        let run = |consumers: &HashSet<u16>| preprocess_for_consumers(&board, &active,
            &HashSet::new(), consumers, &HashSet::new(), &cost, true);
        let defense = run(&HashSet::new());
        let mixed = run(&active);
        assert!(defense.core_proximity_by_faction.is_empty());
        assert_eq!(mixed.core_proximity_by_faction.len(), 1);
        assert_eq!(mixed.owned_cells_by_faction, defense.owned_cells_by_faction);
        assert_eq!(mixed.is_core_connected, defense.is_core_connected);
        assert_eq!(mixed.core_counts, defense.core_counts);
    }
}

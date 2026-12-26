use crate::board::{
    build_terrain_topology, should_use_parallel_scan, Cell, TerrainFingerprintBuilder,
    TerrainTopology, CHUNK_SIZE, PARALLEL_SCAN_ROWS_PER_CHUNK,
};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// 海越え距離制限判定用のチャンク内中核座標＋境界箱
pub(super) struct CoreChunk {
    min_x: u16,
    max_x: u16,
    min_y: u16,
    max_y: u16,
    coords: Vec<(u16, u16)>,
}

impl CoreChunk {
    fn new(x: u16, y: u16) -> Self {
        Self {
            min_x: x,
            max_x: x,
            min_y: y,
            max_y: y,
            coords: vec![(x, y)],
        }
    }

    fn push(&mut self, x: u16, y: u16) {
        self.min_x = self.min_x.min(x);
        self.max_x = self.max_x.max(x);
        self.min_y = self.min_y.min(y);
        self.max_y = self.max_y.max(y);
        self.coords.push((x, y));
    }

    /// チャンク内の全中核マスが (x, y) からチェビシェフ距離 max_dist 以内に収まるか（O(1)）
    #[inline]
    fn is_fully_within(&self, x: usize, y: usize, max_dist: usize) -> bool {
        let max_dx = x.abs_diff(self.min_x as usize).max(x.abs_diff(self.max_x as usize));
        let max_dy = y.abs_diff(self.min_y as usize).max(y.abs_diff(self.max_y as usize));
        max_dx.max(max_dy) <= max_dist
    }

    /// チャンク内の実中核境界箱が (x, y) からチェビシェフ距離 max_dist 以内と重なり得るか（O(1)）
    #[inline]
    fn may_overlap(&self, x: usize, y: usize, max_dist: usize) -> bool {
        let min_x = self.min_x as usize;
        let max_x = self.max_x as usize;
        let min_y = self.min_y as usize;
        let max_y = self.max_y as usize;
        let min_dx = if x < min_x {
            min_x - x
        } else if x > max_x {
            x - max_x
        } else {
            0
        };
        let min_dy = if y < min_y {
            min_y - y
        } else if y > max_y {
            y - max_y
        } else {
            0
        };
        min_dx.max(min_dy) <= max_dist
    }

    /// チャンク内のいずれかの中核マスが (x, y) からチェビシェフ距離 max_dist 以内にあるか
    #[inline]
    fn contains_within(&self, x: usize, y: usize, max_dist: usize) -> bool {
        self.coords
            .iter()
            .any(|&(cx, cy)| x.abs_diff(cx as usize).max(y.abs_diff(cy as usize)) <= max_dist)
    }
}

// 少数の発進クラスタは直接照合し、逆引きの構築費を避ける。
const MIN_SPATIAL_SOURCES: usize = 16;
type FactionCoreIndex = HashMap<u16, HashMap<usize, Vec<u32>>>;

#[cfg(test)]
thread_local! {
    static CANDIDATE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 自然中核化（陸続き連結・範囲制限＋海越え港補給線モデル）用の盤面コンテキスト
pub(super) struct AssimilationContext {
    pub(super) land_assimilatable: Vec<bool>,
    /// 各セルが属する「中核と陸続き（8近傍）で連結している自勢力領土クラスタID」（0 = 非中核連結）
    pub(super) core_cluster_id: Vec<u32>,
    topology: Arc<TerrainTopology>,
    /// 包囲判定の再利用用: 勢力が発進港を持つ (勢力ID, 海域ID)
    pub(super) faction_port_seas: HashSet<(u16, u32)>,
    /// 海越え判定用: (勢力ID, 海域ID) -> その海域に発進港を持つ中核連結クラスタID一覧
    port_sea_clusters: HashMap<(u16, u32), Vec<u32>>,
    // 勢力 → 中核チャンク → クラスタID。海域ごとの座標複製を避ける。
    faction_core_index: FactionCoreIndex,
    overseas_max_distance: u16,
    /// 海越え距離制限判定用の既存中核チャンク座標マップ (クラスタID -> (チャンクID -> CoreChunk))
    pub(super) cluster_core_chunks: HashMap<u32, HashMap<usize, CoreChunk>>,
}

#[derive(Default)]
struct FactionPresence {
    core: HashSet<u16>,
    non_core: HashSet<u16>,
}

impl FactionPresence {
    fn record(&mut self, cell: &Cell) {
        if cell.is_land() && cell.faction_id != 0 {
            if cell.is_core() {
                self.core.insert(cell.faction_id);
            } else {
                self.non_core.insert(cell.faction_id);
            }
        }
    }

    fn merge(mut self, other: Self) -> Self {
        self.core.extend(other.core);
        self.non_core.extend(other.non_core);
        self
    }
}

/// 盤面全体の中核連結領土・海域(4近傍)・発進港海域を O(N) で構築する（トポロジーはキャッシュ再利用可）
pub(super) fn build_assimilation_context(
    cells: &[Cell],
    width: usize,
    height: usize,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    cached_topology: Option<&Arc<TerrainTopology>>,
) -> Option<(AssimilationContext, Option<Arc<TerrainTopology>>)> {
    if width == 0 || height == 0 || cells.len() != width * height {
        return None;
    }
    let total = cells.len();

    // 地形のフィンガープリントはセル順に依存するため、勢力集計だけを分割する。
    let mut fp_builder = TerrainFingerprintBuilder::new(width, height, total);
    let presence = if should_use_parallel_scan(total) {
        let (_, presence) = rayon::join(
            || {
                for cell in cells {
                    fp_builder.push(cell.is_land());
                }
            },
            || {
                cells
                    .par_chunks(width * PARALLEL_SCAN_ROWS_PER_CHUNK)
                    .fold(FactionPresence::default, |mut local, rows| {
                        for cell in rows {
                            local.record(cell);
                        }
                        local
                    })
                    .reduce(FactionPresence::default, FactionPresence::merge)
            },
        );
        presence
    } else {
        let mut presence = FactionPresence::default();
        for cell in cells {
            fp_builder.push(cell.is_land());
            presence.record(cell);
        }
        presence
    };
    // 別の行群に中核と非中核が分かれる場合もあるため、統合後に判定する。
    if presence.core.is_disjoint(&presence.non_core) {
        return None;
    }

    let (fingerprint, has_sea) = fp_builder.finish();
    let (topology, newly_built_topology) = match cached_topology {
        Some(cached) if cached.fingerprint == fingerprint => (Arc::clone(cached), None),
        _ => {
            let built = build_terrain_topology(cells, width, height, fingerprint, has_sea);
            (Arc::clone(&built), Some(built))
        }
    };

    // 3. 全勢力一括マルチソース BFS（8近傍）で「範囲内の中核連結占領地」「中核連結領土」「中核連結沿岸が面する海域」を収集
    let mut faction_port_seas: HashSet<(u16, u32)> = HashSet::new();
    let mut visited = vec![false; total];
    let mut land_assimilatable = vec![false; total];
    let mut core_queue: VecDeque<(usize, u16, u16)> = VecDeque::new();
    let has_sea = topology.has_sea;
    let sea_region_id = &topology.sea_region_id;
    let max_span = width.max(height);
    let need_overseas_core_index = has_sea
        && overseas_assimilation_max_distance > 0
        && (overseas_assimilation_max_distance as usize) < max_span.saturating_sub(1);

    for (idx, cell) in cells.iter().enumerate() {
        if cell.is_land() && cell.faction_id != 0 && cell.is_core() {
            let fid = cell.faction_id;
            visited[idx] = true;
            core_queue.push_back((idx, fid, 0));
        }
    }

    while let Some((idx, fid, dist)) = core_queue.pop_front() {
        let x = idx % width;
        let y = idx / width;

        // 発進側港の海域判定（陸地セルに4近傍で接する海マス、海越え発進港は距離無制限）
        if !sea_region_id.is_empty() {
            if x > 0 {
                let sid = sea_region_id[idx - 1];
                if sid != 0 {
                    faction_port_seas.insert((fid, sid));
                }
            }
            if x + 1 < width {
                let sid = sea_region_id[idx + 1];
                if sid != 0 {
                    faction_port_seas.insert((fid, sid));
                }
            }
            if y > 0 {
                let sid = sea_region_id[idx - width];
                if sid != 0 {
                    faction_port_seas.insert((fid, sid));
                }
            }
            if y + 1 < height {
                let sid = sea_region_id[idx + width];
                if sid != 0 {
                    faction_port_seas.insert((fid, sid));
                }
            }
        }

        // 中核から陸続き（8近傍）の自勢力領土へ補給線を辿る
        let next_dist = dist.saturating_add(1);
        let within_land_limit =
            assimilation_max_distance == 0 || next_dist <= assimilation_max_distance;
        let should_expand =
            has_sea || assimilation_max_distance == 0 || next_dist < assimilation_max_distance;

        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(width - 1);
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                if !visited[nidx] && cells[nidx].is_land() && cells[nidx].faction_id == fid {
                    visited[nidx] = true;
                    if within_land_limit {
                        land_assimilatable[nidx] = true;
                    }
                    if should_expand {
                        core_queue.push_back((nidx, fid, next_dist));
                    }
                }
            }
        }
    }

    // 中核連結クラスタIDの割り当て（同一飛び地内ワープ防止・クラスタ別距離制限・発進港海域紐付け）
    let mut core_cluster_id: Vec<u32> = Vec::new();
    let mut port_sea_clusters: HashMap<(u16, u32), Vec<u32>> = HashMap::new();
    let mut faction_core_index = FactionCoreIndex::new();
    let mut cluster_core_chunks: HashMap<u32, HashMap<usize, CoreChunk>> = HashMap::new();
    if has_sea && !faction_port_seas.is_empty() && !sea_region_id.is_empty() {
        core_cluster_id = vec![0u32; total];
        let mut next_cluster_id = 0u32;
        let mut cluster_queue: VecDeque<usize> = VecDeque::new();
        let mut cluster_seas: HashSet<u32> = HashSet::new();

        for start in 0..total {
            if !visited[start] || core_cluster_id[start] != 0 {
                continue;
            }
            let fid = cells[start].faction_id;
            if fid == 0 {
                continue;
            }
            next_cluster_id += 1;
            let cid = next_cluster_id;
            core_cluster_id[start] = cid;
            cluster_queue.push_back(start);
            cluster_seas.clear();

            while let Some(cidx) = cluster_queue.pop_front() {
                let cx = cidx % width;
                let cy = cidx / width;
                if cx > 0 {
                    let sid = sea_region_id[cidx - 1];
                    if sid != 0 {
                        cluster_seas.insert(sid);
                    }
                }
                if cx + 1 < width {
                    let sid = sea_region_id[cidx + 1];
                    if sid != 0 {
                        cluster_seas.insert(sid);
                    }
                }
                if cy > 0 {
                    let sid = sea_region_id[cidx - width];
                    if sid != 0 {
                        cluster_seas.insert(sid);
                    }
                }
                if cy + 1 < height {
                    let sid = sea_region_id[cidx + width];
                    if sid != 0 {
                        cluster_seas.insert(sid);
                    }
                }

                let min_x = cx.saturating_sub(1);
                let max_x = (cx + 1).min(width - 1);
                let min_y = cy.saturating_sub(1);
                let max_y = (cy + 1).min(height - 1);
                for ny in min_y..=max_y {
                    let row_start = ny * width;
                    for nx in min_x..=max_x {
                        let nidx = row_start + nx;
                        if visited[nidx]
                            && core_cluster_id[nidx] == 0
                            && cells[nidx].faction_id == fid
                        {
                            core_cluster_id[nidx] = cid;
                            cluster_queue.push_back(nidx);
                        }
                    }
                }
            }

            for &sid in &cluster_seas {
                port_sea_clusters.entry((fid, sid)).or_default().push(cid);
            }
        }

        // 海越え候補沿岸に別クラスタからの補給線が通じ得る場合のみ、その発進クラスタの中核チャンク索引を構築する
        if need_overseas_core_index && !port_sea_clusters.is_empty() {
            let mut needed_clusters: HashSet<u32> = HashSet::new();
            // (fid, sid) ごとに最初に参照した my_cluster を記録する。
            // 異なる 2 つ目の my_cluster が現れた時点でその (fid, sid) の全クラスタが必要になるため u32::MAX で打ち切る。
            let mut sea_state: HashMap<(u16, u32), u32> = HashMap::new();
            for (idx, cell) in cells.iter().enumerate() {
                if cell.is_land()
                    && cell.faction_id != 0
                    && !cell.is_core()
                    && !land_assimilatable[idx]
                {
                    let fid = cell.faction_id;
                    let my_cluster = core_cluster_id[idx];
                    let x = idx % width;
                    let y = idx / width;
                    let adj_sids = [
                        if x > 0 { sea_region_id[idx - 1] } else { 0 },
                        if x + 1 < width { sea_region_id[idx + 1] } else { 0 },
                        if y > 0 { sea_region_id[idx - width] } else { 0 },
                        if y + 1 < height { sea_region_id[idx + width] } else { 0 },
                    ];
                    let mut checked_sids = [0u32; 4];
                    let mut checked_len = 0usize;
                    for sid in adj_sids {
                        if sid == 0 || checked_sids[..checked_len].contains(&sid) {
                            continue;
                        }
                        checked_sids[checked_len] = sid;
                        checked_len += 1;
                        let key = (fid, sid);
                        match sea_state.get(&key).copied() {
                            Some(prev) if prev == u32::MAX || prev == my_cluster => continue,
                            Some(prev) => {
                                if let Some(src_clusters) = port_sea_clusters.get(&key) {
                                    if prev != 0 && src_clusters.contains(&prev) {
                                        needed_clusters.insert(prev);
                                    }
                                }
                                sea_state.insert(key, u32::MAX);
                            }
                            None => {
                                if let Some(src_clusters) = port_sea_clusters.get(&key) {
                                    if src_clusters.len() >= MIN_SPATIAL_SOURCES {
                                        faction_core_index.entry(fid).or_default();
                                    }
                                    for &src_cid in src_clusters {
                                        if src_cid != my_cluster {
                                            needed_clusters.insert(src_cid);
                                        }
                                    }
                                }
                                sea_state.insert(key, my_cluster);
                            }
                        }
                    }
                }
            }
            if !needed_clusters.is_empty() {
                let chunks_x = width.div_ceil(CHUNK_SIZE);
                for (idx, cell) in cells.iter().enumerate() {
                    if cell.is_land() && cell.faction_id != 0 && cell.is_core() {
                        let clid = core_cluster_id[idx];
                        if needed_clusters.contains(&clid) {
                            let x = idx % width;
                            let y = idx / width;
                            let cid = (y / CHUNK_SIZE) * chunks_x + (x / CHUNK_SIZE);
                            let chunk_map = cluster_core_chunks.entry(clid).or_default();
                            match chunk_map.get_mut(&cid) {
                                Some(chunk) => chunk.push(x as u16, y as u16),
                                None => {
                                    // 各クラスタ・チャンクにつき一度だけ登録する。
                                    if let Some(index) = faction_core_index.get_mut(&cell.faction_id) {
                                        index.entry(cid).or_default().push(clid);
                                    }
                                    chunk_map.insert(cid, CoreChunk::new(x as u16, y as u16));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Some((
        AssimilationContext {
            land_assimilatable,
            core_cluster_id,
            topology,
            faction_port_seas,
            port_sea_clusters,
            faction_core_index,
            overseas_max_distance: overseas_assimilation_max_distance,
            cluster_core_chunks,
        },
        newly_built_topology,
    ))
}

/// 対象セルが指定クラスタ内の既存中核マスから海越え自然中核化の許容距離内にあるか（チェビシェフ距離）を判定する
fn is_within_overseas_core_distance(
    ctx: &AssimilationContext,
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    cluster_id: u32,
) -> bool {
    let max_dist = ctx.overseas_max_distance as usize;
    if max_dist == 0 || max_dist >= width.max(height).saturating_sub(1) {
        return true;
    }
    let Some(chunks_map) = ctx.cluster_core_chunks.get(&cluster_id) else {
        return false;
    };
    let chunks_x = width.div_ceil(CHUNK_SIZE);
    let min_cx = x.saturating_sub(max_dist) / CHUNK_SIZE;
    let max_cx = (x + max_dist).min(width - 1) / CHUNK_SIZE;
    let min_cy = y.saturating_sub(max_dist) / CHUNK_SIZE;
    let max_cy = (y + max_dist).min(height - 1) / CHUNK_SIZE;

    let range_chunks = (max_cx - min_cx + 1) * (max_cy - min_cy + 1);
    if range_chunks <= chunks_map.len() {
        // パス1: 実中核境界箱全体が距離内に収まるチャンクを O(1) で先に確認する
        for cy in min_cy..=max_cy {
            let row_cid = cy * chunks_x;
            for cx in min_cx..=max_cx {
                if let Some(chunk) = chunks_map.get(&(row_cid + cx)) {
                    if chunk.is_fully_within(x, y, max_dist) {
                        return true;
                    }
                }
            }
        }
        // パス2: 距離境界にまたがるチャンクのみ個別座標を調べる
        for cy in min_cy..=max_cy {
            let row_cid = cy * chunks_x;
            for cx in min_cx..=max_cx {
                if let Some(chunk) = chunks_map.get(&(row_cid + cx)) {
                    if chunk.may_overlap(x, y, max_dist) && chunk.contains_within(x, y, max_dist) {
                        return true;
                    }
                }
            }
        }
    } else {
        for chunk in chunks_map.values() {
            if chunk.is_fully_within(x, y, max_dist) {
                return true;
            }
        }
        for chunk in chunks_map.values() {
            if chunk.may_overlap(x, y, max_dist) && chunk.contains_within(x, y, max_dist) {
                return true;
            }
        }
    }
    false
}

/// 逆引きがない場合や探索範囲が広い場合は None を返して直接照合に戻す。
fn nearby_port_core(
    ctx: &AssimilationContext,
    (width, height): (usize, usize),
    (x, y): (usize, usize),
    faction_id: u16,
    my_cluster: u32,
    sources: &[u32],
) -> Option<bool> {
    if sources.len() < MIN_SPATIAL_SOURCES {
        return None;
    }
    let index = ctx.faction_core_index.get(&faction_id)?;
    let dist = ctx.overseas_max_distance as usize;
    let min_cx = x.saturating_sub(dist) / CHUNK_SIZE;
    let max_cx = (x + dist).min(width - 1) / CHUNK_SIZE;
    let min_cy = y.saturating_sub(dist) / CHUNK_SIZE;
    let max_cy = (y + dist).min(height - 1) / CHUNK_SIZE;
    if (max_cx - min_cx + 1) * (max_cy - min_cy + 1) >= sources.len() {
        return None;
    }
    let chunks_x = width.div_ceil(CHUNK_SIZE);
    for cy in min_cy..=max_cy {
        for cx in min_cx..=max_cx {
            let key = cy * chunks_x + cx;
            let Some(ids) = index.get(&key) else { continue };
            for &id in ids {
                #[cfg(test)]
                CANDIDATE_VISITS.set(CANDIDATE_VISITS.get() + 1);
                // 海域別の発進クラスタは採番順。港と中核は別位置でもよい。
                if id == my_cluster || sources.binary_search(&id).is_err() {
                    continue;
                }
                let chunk = &ctx.cluster_core_chunks[&id][&key];
                if chunk.is_fully_within(x, y, dist)
                    || (chunk.may_overlap(x, y, dist) && chunk.contains_within(x, y, dist))
                {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}

/// 対象セルが「別の中核連結クラスタの発進港と同じ海域に4近傍で接する沿岸マス」かつ「その発進クラスタの中核から許容距離内」かを判定する
#[inline]
pub(super) fn is_overseas_assimilatable(
    ctx: &AssimilationContext,
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    faction_id: u16,
) -> bool {
    let sea_region_id = &ctx.topology.sea_region_id;
    if faction_id == 0
        || width == 0
        || height == 0
        || ctx.port_sea_clusters.is_empty()
        || sea_region_id.is_empty()
    {
        return false;
    }
    let idx = y * width + x;
    let my_cluster = ctx.core_cluster_id.get(idx).copied().unwrap_or(0);
    let mut checked_sids = [0u32; 4];
    let mut checked_len = 0usize;
    let adj_sids = [
        if x > 0 { sea_region_id[idx - 1] } else { 0 },
        if x + 1 < width { sea_region_id[idx + 1] } else { 0 },
        if y > 0 { sea_region_id[idx - width] } else { 0 },
        if y + 1 < height { sea_region_id[idx + width] } else { 0 },
    ];
    for sid in adj_sids {
        if sid == 0 || checked_sids[..checked_len].contains(&sid) {
            continue;
        }
        checked_sids[checked_len] = sid;
        checked_len += 1;
        if let Some(src_clusters) = ctx.port_sea_clusters.get(&(faction_id, sid)) {
            match nearby_port_core(
                ctx, (width, height), (x, y), faction_id, my_cluster, src_clusters,
            ) {
                Some(true) => return true,
                Some(false) => continue,
                None => {}
            }
            for &src_cluster in src_clusters {
                #[cfg(test)]
                CANDIDATE_VISITS.set(CANDIDATE_VISITS.get() + 1);
                if src_cluster != my_cluster
                    && is_within_overseas_core_distance(ctx, width, height, x, y, src_cluster)
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overseas_index_rejects_own_cluster_and_other_sea() {
        let (w, h) = (200, 100);
        let mut cells = vec![Cell::default(); w * h];
        // 無所属の陸地で左右の海域を分離する。
        for y in 0..h {
            cells[y * w + 100].terrain = 1;
        }
        let mut land = |x: usize, y: usize, core| {
            let cell = &mut cells[y * w + x];
            cell.terrain = 1;
            cell.faction_id = 1;
            cell.set_core(core);
        };
        for i in 0..20 {
            land(2 * i, 10, true);
        }
        for x in 90..=95 {
            land(x, 50, x == 90);
        }
        // 両海域に飛び地を置き、自クラスタと対岸の中核の両方を逆引きに含める。
        land(60, 50, false);
        land(102, 50, true);
        land(108, 50, false);
        let (ctx, _) = build_assimilation_context(&cells, w, h, 1, 10, None).unwrap();
        CANDIDATE_VISITS.set(0);
        assert!(!is_overseas_assimilatable(&ctx, w, h, 95, 50, 1));
        assert_eq!(CANDIDATE_VISITS.get(), 2);
        assert!(is_overseas_assimilatable(&ctx, w, h, 108, 50, 1));
    }

    #[test]
    fn overseas_candidate_visits_match_direct_scan_on_large_island_map() {
        let (w, h) = (1000, 500);
        let mut cells = vec![Cell::default(); w * h];
        let targets: Vec<_> = (200..240)
            .step_by(2)
            .flat_map(|y| (600..700).map(move |x| (x, y)))
            .collect();
        for &(x, y) in &targets {
            let cell = &mut cells[y * w + x];
            cell.terrain = 1;
            cell.faction_id = 1;
        }
        // 同一海域の遠隔100島、別勢力の近傍中核、距離境界を含む近傍0/1/2島。
        for i in 0..100 {
            let cell = &mut cells[10 * w + 3 * i];
            cell.terrain = 1;
            cell.faction_id = 1;
            cell.set_core(true);
        }
        for fid in 2..=30 {
            let cell = &mut cells[190 * w + 600 + 3 * fid];
            cell.terrain = 1;
            cell.faction_id = fid as u16;
            cell.set_core(true);
        }
        for near in 0..=2 {
            if near > 0 {
                let (x, y) = [(648, 198), (701, 240)][near - 1];
                let cell = &mut cells[y * w + x];
                cell.terrain = 1;
                cell.faction_id = 1;
                cell.set_core(true);
            }
            for dist in [50, 0, 999] {
                let (mut ctx, _) =
                    build_assimilation_context(&cells, w, h, 1, dist, None).unwrap();
                let run = |ctx: &AssimilationContext| {
                    CANDIDATE_VISITS.set(0);
                    let results: Vec<_> = targets
                        .iter()
                        .map(|&(x, y)| is_overseas_assimilatable(ctx, w, h, x, y, 1))
                        .collect();
                    (results, CANDIDATE_VISITS.get())
                };
                let (actual, after) = run(&ctx);
                let index = std::mem::take(&mut ctx.faction_core_index);
                let (expected, before) = run(&ctx);
                assert_eq!(actual, expected);
                eprintln!("near={near} dist={dist} visits={before}->{after}");
                if dist == 50 {
                    assert_eq!(index[&1].values().map(Vec::len).sum::<usize>(), 100 + near);
                    assert_eq!(before, 200_000 + after);
                    assert!(after <= near * targets.len());
                    assert_eq!(actual.iter().filter(|&&v| v).count(), [0, 1980, 2000][near]);
                } else {
                    assert!(index.is_empty());
                    assert!(actual.iter().all(|&v| v));
                    assert_eq!((before, after), (2000, 2000));
                }
            }
        }
    }
}

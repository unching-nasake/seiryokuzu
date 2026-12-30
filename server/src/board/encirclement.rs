use super::cession::for_each_adjacent_sea_region;
use super::{Board, Cell, TerrainTopology};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// セルごとの包囲経過状態（盤面インメモリおよび SQLite 疎保存用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellEncirclement {
    /// 包囲されている側の所有勢力 ID（所有変更時の自動無効化に使用）
    pub owner_faction_id: u16,
    /// 連続包囲経過 Tick 数（1..=100）
    pub ticks: u8,
}

/// 単一セルのリアルタイム包囲診断結果（マス情報 API 用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellEncirclementDiagnosis {
    pub is_encircled: bool,
    pub ticks: u8,
    pub required_ticks: u8,
    pub capturing_faction_id: Option<u16>,
    pub cluster_size: usize,
    pub has_sea_supply: bool,
}

impl CellEncirclementDiagnosis {
    pub fn not_encircled(required_ticks: u8) -> Self {
        Self {
            is_encircled: false,
            ticks: 0,
            required_ticks,
            capturing_faction_id: None,
            cluster_size: 0,
            has_sea_supply: false,
        }
    }
}

/// 戦争ペアの正規化キー（u16 版）
#[inline]
pub fn war_pair_u16(a: u16, b: u16) -> (u16, u16) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// 中核から陸続き（8近傍・距離無制限）で到達可能な沿岸が 4近傍で接する海域 ID を収集する（None なら全勢力対象）
#[cfg(test)]
pub fn collect_faction_port_seas(
    cells: &[Cell],
    width: usize,
    height: usize,
    sea_region_id: &[u32],
    target_factions: Option<&HashSet<u16>>,
) -> HashSet<(u16, u32)> {
    collect_faction_port_seas_with_mask(cells, width, height, sea_region_id, target_factions, None)
}

/// 放棄予定マスク `abandoned_mask` のセルを仮に空き地として扱い、発進港海域を収集する（盤面全コピー回避）
fn collect_faction_port_seas_with_mask(
    cells: &[Cell],
    width: usize,
    height: usize,
    sea_region_id: &[u32],
    target_factions: Option<&HashSet<u16>>,
    abandoned_mask: Option<&HashSet<usize>>,
) -> HashSet<(u16, u32)> {
    let mut faction_port_seas = HashSet::new();
    if width == 0
        || height == 0
        || cells.len() != width * height
        || sea_region_id.len() != cells.len()
        || target_factions.is_some_and(|s| s.is_empty())
    {
        return faction_port_seas;
    }

    let total = cells.len();
    let mut visited = vec![false; total];
    let mut queue: VecDeque<(usize, u16)> = VecDeque::new();

    for (idx, cell) in cells.iter().enumerate() {
        if abandoned_mask.is_some_and(|m| m.contains(&idx)) {
            continue;
        }
        if cell.is_land()
            && cell.is_core()
            && cell.faction_id != 0
            && target_factions.is_none_or(|s| s.contains(&cell.faction_id))
        {
            visited[idx] = true;
            queue.push_back((idx, cell.faction_id));
        }
    }

    while let Some((idx, fid)) = queue.pop_front() {
        let x = idx % width;
        let y = idx / width;

        // 4近傍で接する海域を発進港海域として登録
        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
            faction_port_seas.insert((fid, sid));
        });

        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(width - 1);
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                if !visited[nidx]
                    && !abandoned_mask.is_some_and(|m| m.contains(&nidx))
                    && cells[nidx].is_land()
                    && cells[nidx].faction_id == fid
                {
                    visited[nidx] = true;
                    queue.push_back((nidx, fid));
                }
            }
        }
    }

    faction_port_seas
}

/// 単一勢力の中核保有チャンク起点で陸続き（8近傍）の沿岸が 4近傍で接する海域 ID を収集する
/// （1000×1000 盤面での全セル走査・1 MiB visited 配列確保を避けるホットパス用）
pub fn collect_faction_port_seas_for_faction(
    board: &Board,
    sea_region_id: &[u32],
    faction_id: u16,
) -> HashSet<(u16, u32)> {
    let mut faction_port_seas = HashSet::new();
    let width = board.width;
    let height = board.height;
    if faction_id == 0
        || width == 0
        || height == 0
        || board.cells.len() != width * height
        || sea_region_id.len() != board.cells.len()
    {
        return faction_port_seas;
    }

    // 100万マスでも約122 KiB。探索済み判定ごとのハッシュ計算を避ける。
    let mut visited = vec![0u64; board.cells.len().div_ceil(64)];
    let mut visit = |idx: usize| {
        let word = &mut visited[idx / 64];
        let mask = 1u64 << (idx % 64);
        let fresh = *word & mask == 0;
        *word |= mask;
        fresh
    };
    let mut queue: VecDeque<usize> = VecDeque::new();

    board.sync_dirty_index_chunks();
    {
        let faction_index = board.faction_index.read();
        if let Some(core_chunks) = faction_index.faction_core_chunks.get(&faction_id) {
            let chunks_x = board.chunks_x;
            for &cid in core_chunks.keys() {
                let cx = (cid % chunks_x) * super::CHUNK_SIZE;
                let cy = (cid / chunks_x) * super::CHUNK_SIZE;
                for dy in 0..super::CHUNK_SIZE {
                    let row_start = (cy + dy) * width + cx;
                    for dx in 0..super::CHUNK_SIZE {
                        let idx = row_start + dx;
                        let cell = board.cells[idx];
                        if cell.is_land()
                            && cell.is_core()
                            && cell.faction_id == faction_id
                            && visit(idx)
                        {
                            queue.push_back(idx);
                        }
                    }
                }
            }
        } else if faction_index.faction_core_chunks.is_empty() {
            // テスト等で board.cells を直接編集して faction_index 未構築の場合のみ全走査へフォールバック
            for (idx, cell) in board.cells.iter().enumerate() {
                if cell.is_land()
                    && cell.is_core()
                    && cell.faction_id == faction_id
                    && visit(idx)
                {
                    queue.push_back(idx);
                }
            }
        } else {
            return faction_port_seas;
        }
    }

    while let Some(idx) = queue.pop_front() {
        let x = idx % width;
        let y = idx / width;

        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
            faction_port_seas.insert((faction_id, sid));
        });

        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(width - 1);
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                let nc = board.cells[nidx];
                if nc.is_land() && nc.faction_id == faction_id && visit(nidx) {
                    queue.push_back(nidx);
                }
            }
        }
    }

    faction_port_seas
}

/// セル差分 `overrides`（`idx -> (faction_id, is_core)`）を仮反映した状態で
/// 単一勢力の発進港海域集合を収集する（元の盤面は変更しない）
pub fn collect_faction_port_seas_for_faction_with_overrides(
    board: &Board,
    sea_region_id: &[u32],
    faction_id: u16,
    overrides: &HashMap<usize, (u16, bool)>,
) -> HashSet<(u16, u32)> {
    if overrides.is_empty() {
        return collect_faction_port_seas_for_faction(board, sea_region_id, faction_id);
    }
    let mut faction_port_seas = HashSet::new();
    let width = board.width;
    let height = board.height;
    if faction_id == 0
        || width == 0
        || height == 0
        || board.cells.len() != width * height
        || sea_region_id.len() != board.cells.len()
    {
        return faction_port_seas;
    }

    let eff = |idx: usize| -> (u16, bool) {
        if let Some(&ov) = overrides.get(&idx) {
            ov
        } else {
            let cell = board.cells[idx];
            (cell.faction_id, cell.is_core())
        }
    };

    let mut visited = vec![0u64; board.cells.len().div_ceil(64)];
    let mut visit = |idx: usize| {
        let word = &mut visited[idx / 64];
        let mask = 1u64 << (idx % 64);
        let fresh = *word & mask == 0;
        *word |= mask;
        fresh
    };
    let mut queue: VecDeque<usize> = VecDeque::new();

    board.sync_dirty_index_chunks();
    {
        let faction_index = board.faction_index.read();
        if let Some(core_chunks) = faction_index.faction_core_chunks.get(&faction_id) {
            let chunks_x = board.chunks_x;
            for &cid in core_chunks.keys() {
                let cx = (cid % chunks_x) * super::CHUNK_SIZE;
                let cy = (cid / chunks_x) * super::CHUNK_SIZE;
                for dy in 0..super::CHUNK_SIZE {
                    let row_start = (cy + dy) * width + cx;
                    for dx in 0..super::CHUNK_SIZE {
                        let idx = row_start + dx;
                        if board.cells[idx].is_land() {
                            let (fid, is_core) = eff(idx);
                            if fid == faction_id && is_core && visit(idx) {
                                queue.push_back(idx);
                            }
                        }
                    }
                }
            }
        } else if faction_index.faction_core_chunks.is_empty() {
            for (idx, cell) in board.cells.iter().enumerate() {
                if cell.is_land() {
                    let (fid, is_core) = eff(idx);
                    if fid == faction_id && is_core && visit(idx) {
                        queue.push_back(idx);
                    }
                }
            }
        }
    }
    for (&idx, &(fid, is_core)) in overrides {
        if idx < board.cells.len()
            && board.cells[idx].is_land()
            && fid == faction_id
            && is_core
            && visit(idx)
        {
            queue.push_back(idx);
        }
    }
    if queue.is_empty() {
        return faction_port_seas;
    }

    while let Some(idx) = queue.pop_front() {
        let x = idx % width;
        let y = idx / width;

        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
            faction_port_seas.insert((faction_id, sid));
        });

        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(width - 1);
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                if board.cells[nidx].is_land() && eff(nidx).0 == faction_id && visit(nidx) {
                    queue.push_back(nidx);
                }
            }
        }
    }

    faction_port_seas
}

/// ユニークな敵外周セル集合から最多隣接の敵勢力 ID（同数時は勢力 ID 昇順）を決定する
fn pick_capturing_faction(cells: &[Cell], enemy_border_cells: &HashSet<usize>) -> Option<u16> {
    let mut counts: HashMap<u16, usize> = HashMap::new();
    for &nidx in enemy_border_cells {
        let fid = cells[nidx].faction_id;
        if fid != 0 {
            *counts.entry(fid).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|&(fid_a, cnt_a), &(fid_b, cnt_b)| cnt_a.cmp(&cnt_b).then_with(|| fid_b.cmp(&fid_a)))
        .map(|(fid, _)| fid)
}

#[cfg(test)]
thread_local! {
    pub(crate) static PORT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub type SeaSupplySupport = HashMap<(u16, u16), Arc<[u16]>>;

/// 隣接する交戦相手勢力集合が「同一の敵勢力」または「同じ敵同盟（対 owner 共同参戦支援関係）」
/// のみで構成されているか判定する。独立した別の敵が混ざっている場合は false を返す。
pub fn are_enemies_same_faction_or_alliance(
    owner: u16,
    enemy_fids: &HashSet<u16>,
    support: Option<&SeaSupplySupport>,
) -> bool {
    if enemy_fids.is_empty() {
        return false;
    }
    if enemy_fids.len() == 1 {
        return true;
    }
    let Some(sup) = support else {
        return false;
    };
    // 1つのアンカー勢力が他の全敵勢力を対 owner 共同参戦支援集合に含むかで判定する。
    // 通常の同盟共同参戦は相互に全メンバーを含むため順序非依存で一致し、
    // 宗主国(S)-保護国(P) かつ S の同盟国(A) の場合も S が全員をカバーすれば成立、A と P のみなら不成立となる。
    enemy_fids.iter().any(|&anchor| {
        let Some(allies) = sup.get(&(anchor, owner)) else {
            return false;
        };
        enemy_fids
            .iter()
            .all(|&other| other == anchor || allies.contains(&other))
    })
}

fn are_enemy_border_cells_same_faction_or_alliance(
    cells: &[Cell],
    owner: u16,
    enemy_border_cells: &HashSet<usize>,
    support: Option<&SeaSupplySupport>,
) -> bool {
    if enemy_border_cells.is_empty() {
        return false;
    }
    let mut enemy_fids: HashSet<u16> = HashSet::new();
    for &idx in enemy_border_cells {
        let fid = cells[idx].faction_id;
        if fid != 0 {
            enemy_fids.insert(fid);
        }
    }
    are_enemies_same_faction_or_alliance(owner, &enemy_fids, support)
}

/// 同盟・保護関係（平時含む `(owner, 0)`）の領土経由補給グループを返す。
#[inline]
pub(crate) fn allied_transit_factions<'a>(
    owner: u16,
    support: Option<&'a SeaSupplySupport>,
) -> Option<&'a [u16]> {
    support
        .and_then(|s| s.get(&(owner, 0)))
        .map(|a| a.as_ref())
        .filter(|ids| ids.len() >= 2 && ids.contains(&owner))
}

/// `transit_fids` ごとの連結成分到達結果メモ（非推移性を保つため集合値そのものをキーにする）
pub(crate) type AlliedTransitMemo = HashMap<Box<[u16]>, HashMap<usize, bool>>;

/// `owner` の非中核クラスタに隣接する同盟・保護関係 (`(owner, 0)`) 領土から、
/// グループ内の陸路を経由してグループ内いずれかの勢力の中核マスまたは発進港海域に到達できるか判定する。
#[allow(clippy::too_many_arguments)]
pub(crate) fn has_allied_land_supply_with_cells<F, G>(
    width: usize,
    height: usize,
    transit_fids: &[u16],
    seed_allied_cells: &[usize],
    sea_region_id: Option<&[u32]>,
    cell_at: F,
    has_port_sea: G,
) -> bool
where
    F: Fn(usize) -> Cell,
    G: FnMut(u16, u32) -> bool,
{
    let mut memo = AlliedTransitMemo::new();
    has_allied_land_supply_with_cells_cached(
        width,
        height,
        transit_fids,
        seed_allied_cells,
        sea_region_id,
        cell_at,
        has_port_sea,
        &mut memo,
    )
}

/// 同一スナップショット内で味方領成分の到達結果を共有するメモ付き版。
#[allow(clippy::too_many_arguments)]
pub(crate) fn has_allied_land_supply_with_cells_cached<F, G>(
    width: usize,
    height: usize,
    transit_fids: &[u16],
    seed_allied_cells: &[usize],
    sea_region_id: Option<&[u32]>,
    cell_at: F,
    mut has_port_sea: G,
    memo: &mut AlliedTransitMemo,
) -> bool
where
    F: Fn(usize) -> Cell,
    G: FnMut(u16, u32) -> bool,
{
    if seed_allied_cells.is_empty() || transit_fids.len() < 2 || width == 0 || height == 0 {
        return false;
    }
    let cache_entry = memo.entry(transit_fids.into()).or_default();
    let mut visited: HashSet<usize> = HashSet::new();
    let mut comp_cells: Vec<usize> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut checked_seas: HashSet<u32> = HashSet::new();

    for &seed in seed_allied_cells {
        if let Some(&known) = cache_entry.get(&seed) {
            if known {
                return true;
            }
            continue;
        }
        let cell = cell_at(seed);
        if !cell.is_land() || !transit_fids.contains(&cell.faction_id) {
            continue;
        }
        if cell.is_core() {
            cache_entry.insert(seed, true);
            return true;
        }
        if !visited.insert(seed) {
            continue;
        }
        comp_cells.clear();
        comp_cells.push(seed);
        queue.clear();
        queue.push_back(seed);
        checked_seas.clear();

        let mut reached = false;
        while let Some(idx) = queue.pop_front() {
            #[cfg(test)]
            SYNC_VISITS.set(SYNC_VISITS.get() + 1);
            let x = idx % width;
            let y = idx / width;
            if let Some(sr) = sea_region_id {
                let mut found_port = false;
                for_each_adjacent_sea_region(sr, width, height, x, y, |sid| {
                    if !found_port && checked_seas.insert(sid) {
                        if transit_fids.iter().any(|&fid| has_port_sea(fid, sid)) {
                            found_port = true;
                        }
                    }
                });
                if found_port {
                    reached = true;
                    break;
                }
            }
            let min_x = x.saturating_sub(1);
            let max_x = (x + 1).min(width - 1);
            let min_y = y.saturating_sub(1);
            let max_y = (y + 1).min(height - 1);
            for ny in min_y..=max_y {
                let row_start = ny * width;
                for nx in min_x..=max_x {
                    if nx == x && ny == y {
                        continue;
                    }
                    let nidx = row_start + nx;
                    if let Some(&known) = cache_entry.get(&nidx) {
                        if known {
                            reached = true;
                            break;
                        }
                        continue;
                    }
                    let nc = cell_at(nidx);
                    if !nc.is_land() || !transit_fids.contains(&nc.faction_id) {
                        continue;
                    }
                    if nc.is_core() {
                        reached = true;
                        break;
                    }
                    if visited.insert(nidx) {
                        comp_cells.push(nidx);
                        queue.push_back(nidx);
                    }
                }
                if reached {
                    break;
                }
            }
            if reached {
                break;
            }
        }

        for &cidx in &comp_cells {
            cache_entry.insert(cidx, reached);
        }
        if reached {
            return true;
        }
    }
    false
}

/// 海上補給判定で発進港海域を参照すべき勢力ID一覧（`owner` 先頭＋平時同盟/保護関係＋重複なし参戦同盟）を返す
pub fn collect_sea_supply_factions(
    owner: u16,
    enemy_fids: &HashSet<u16>,
    support: Option<&SeaSupplySupport>,
) -> Vec<u16> {
    let mut fids = vec![owner];
    if let Some(sup) = support {
        if let Some(transit) = allied_transit_factions(owner, Some(sup)) {
            for &ally_fid in transit {
                if ally_fid != 0 && !fids.contains(&ally_fid) {
                    fids.push(ally_fid);
                }
            }
        }
        for &efid in enemy_fids {
            if let Some(allies) = sup.get(&(owner, efid)) {
                for &ally_fid in allies.iter() {
                    if ally_fid != 0 && !fids.contains(&ally_fid) {
                        fids.push(ally_fid);
                    }
                }
            }
        }
    }
    fids
}

/// 自勢力または隣接する敵と交戦中の参戦同盟の発進港が、クラスタの接する海域にあるか判定する。
fn has_sea_supply_with_allies(
    owner: u16,
    touched_seas: &HashSet<u32>,
    enemy_border_cells: &HashSet<usize>,
    cells: &[Cell],
    port_seas: &HashSet<(u16, u32)>,
    support: Option<&SeaSupplySupport>,
) -> bool {
    if touched_seas.is_empty() {
        return false;
    }
    if touched_seas
        .iter()
        .any(|&sid| port_seas.contains(&(owner, sid)))
    {
        return true;
    }
    let Some(sup) = support.filter(|s| !s.is_empty()) else { return false; };
    // 陥落帰属用の境界セルは保持し、港資格だけを敵・参加勢力ごとに集約する。
    let enemies = enemy_border_cells.iter().map(|&i| cells[i].faction_id).collect();
    allied_ports_reach(owner, touched_seas, port_seas, &collect_sea_supply_factions(owner, &enemies, Some(sup)))
}

pub(crate) fn allied_ports_reach(
    owner: u16, touched_seas: &HashSet<u32>, port_seas: &HashSet<(u16,u32)>, factions: &[u16],
) -> bool {
    factions.iter().copied().filter(|&fid| fid != owner).any(|fid| {
        touched_seas.iter().any(|&sid| {
            #[cfg(test)]
            {
                DIAGNOSTIC_PORT_CHECKS.set(DIAGNOSTIC_PORT_CHECKS.get() + 1);
                // GET・WS は別の blocking スレッドで走るため、専用の所有勢力だけを集計。
                if owner == 60003 {
                    REQUEST_PORT_CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            port_seas.contains(&(fid, sid))
        })
    })
}

#[cfg(test)]
pub(crate) static REQUEST_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(crate) static REQUEST_PORT_CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn diagnostic_board(n: usize, owner: u16, port: bool) -> Board {
    let mut terrain = vec![0; 500_000];
    terrain[..n].fill(1);
    terrain[1000..1000+n].fill(1);
    terrain[3000] = 1;
    terrain[8000..11_000].fill(1);
    let mut board = Board::from_terrain(1000, 500, &terrain);
    let mut put = |i: usize, id, core, layers| {
        board.cells[i].faction_id = id;
        board.cells[i].layers = layers;
        board.cells[i].color_id = if id == 60003 { 15 } else { id as u8 };
        board.cells[i].set_core(core);
        board.mark_chunk_dirty(i % 1000, i / 1000);
    };
    for i in 0..n {
        put(i, 1, true, 1);
        put(1000 + i, owner, false, 10);
    }
    put(9500, owner, true, 1);
    if port { put(3000, 14, true, 1); }
    board.cell_encirclement.insert(1000, CellEncirclement { owner_faction_id: owner, ticks: 4 });
    board
}

#[test]
fn diagnostic_port_checks_are_unique() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for cell in &mut board.cells[..1000] { cell.faction_id = 2; }
    let group: Arc<[u16]> = (3..13).collect();
    let support = SeaSupplySupport::from([((1, 2), group)]);
    for n in [1, 1000] {
        let border = (0..n).collect();
        for valid in [false, true] {
            DIAGNOSTIC_PORT_CHECKS.set(0);
            let ports = HashSet::from([(12, if valid { 1 } else { 2 })]);
            assert_eq!(has_sea_supply_with_allies(1, &HashSet::from([1]), &border,
                &board.cells, &ports, Some(&support)), valid);
            assert_eq!(DIAGNOSTIC_PORT_CHECKS.get(), 10);
            assert_eq!(pick_capturing_faction(&board.cells, &border), Some(2));
        }
    }
}

/// 補給切れクラスタの種別
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsuppliedClusterKind {
    /// 戦争相手に8近傍で完全包囲され、かつ海上補給もない（陥落対象）
    Encircled { capturing_faction_id: u16 },
    /// 陸路・海路いずれの補給もないが完全包囲されていない（空き地化対象）
    SupplyCut,
}

/// 盤面内の補給切れ・包囲クラスタ（非中核の8近傍連結成分）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsuppliedCluster {
    pub owner_faction_id: u16,
    pub kind: UnsuppliedClusterKind,
    pub cells: Vec<usize>,
}

/// 1マスのリアルタイム補給状態（セル詳細表示用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellSupplyStatus {
    Normal,
    SupplyCut {
        elapsed_ticks: u8,
        limit_ticks: u8,
    },
    Encircled {
        elapsed_ticks: u8,
        limit_ticks: u8,
        capturing_faction_id: u16,
    },
}

/// 盤面変更後に同期すべき `cell_encirclement` の削除・更新差分
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SupplyTickSyncPlan {
    pub classification_changed: bool,
    pub removed: Vec<usize>,
    pub upserts: Vec<(usize, CellEncirclement)>,
}

impl SupplyTickSyncPlan {
    pub fn changed(&self) -> bool {
        self.classification_changed || !self.removed.is_empty() || !self.upserts.is_empty()
    }
}

/// 盤面全体から「補給のない非中核クラスタ（完全包囲または補給切れ）」を抽出する（計算済みの発進港海域を再利用可）
#[allow(clippy::too_many_arguments)]
pub fn find_unsupplied_clusters_with_port_seas(
    cells: &[Cell],
    width: usize,
    height: usize,
    topology: &TerrainTopology,
    wars: &HashSet<(u16, u16)>,
    precomputed_port_seas: Option<&HashSet<(u16, u32)>>,
    support: Option<&SeaSupplySupport>,
    track_supply_cut: bool,
) -> Vec<UnsuppliedCluster> {
    find_unsupplied_clusters_with_abandoned_mask(
        cells,
        width,
        height,
        topology,
        wars,
        precomputed_port_seas,
        support,
        track_supply_cut,
        None,
    )
}

/// 放棄予定マスク `abandoned_mask` のセルを仮に空き地として扱い、未補給・包囲クラスタを抽出する（全盤面コピー回避）
#[allow(clippy::too_many_arguments)]
pub fn find_unsupplied_clusters_with_abandoned_mask(
    cells: &[Cell],
    width: usize,
    height: usize,
    topology: &TerrainTopology,
    wars: &HashSet<(u16, u16)>,
    precomputed_port_seas: Option<&HashSet<(u16, u32)>>,
    support: Option<&SeaSupplySupport>,
    track_supply_cut: bool,
    abandoned_mask: Option<&HashSet<usize>>,
) -> Vec<UnsuppliedCluster> {
    if width == 0 || height == 0 || cells.len() != width * height {
        return Vec::new();
    }
    if !track_supply_cut && wars.is_empty() {
        return Vec::new();
    }

    let mut war_factions: HashSet<u16> = HashSet::with_capacity(wars.len() * 2);
    for &(a, b) in wars {
        if a != 0 && b != 0 && a != b {
            war_factions.insert(a);
            war_factions.insert(b);
        }
    }
    if !track_supply_cut && war_factions.is_empty() {
        return Vec::new();
    }

    let total = cells.len();
    let sea_region_id = &topology.sea_region_id;
    let has_sea = topology.has_sea && sea_region_id.len() == total;
    let mut visited = vec![false; total];
    let mut queue: VecDeque<usize> = VecDeque::new();

    struct CandidateCluster {
        owner_faction_id: u16,
        cells: Vec<usize>,
        enemy_border_cells: HashSet<usize>,
        allied_border_cells: Vec<usize>,
        supply_fids: Vec<u16>,
        touched_seas: HashSet<u32>,
        is_encircled: bool,
    }

    let mut candidates: Vec<CandidateCluster> = Vec::new();
    let mut sea_check_factions: HashSet<u16> = HashSet::new();

    for start in 0..total {
        if visited[start] {
            continue;
        }
        if abandoned_mask.is_some_and(|m| m.contains(&start)) {
            continue;
        }
        let start_cell = cells[start];
        if !start_cell.is_land() || start_cell.faction_id == 0 || start_cell.is_core() {
            continue;
        }
        if !track_supply_cut && !war_factions.contains(&start_cell.faction_id) {
            continue;
        }

        let owner = start_cell.faction_id;
        let transit_fids = allied_transit_factions(owner, support);
        visited[start] = true;
        queue.push_back(start);

        let mut comp_cells: Vec<usize> = Vec::new();
        let mut has_core = false;
        let mut blocked_by_non_enemy = false;
        let mut enemy_border_cells: HashSet<usize> = HashSet::new();
        let mut allied_border_cells: Vec<usize> = Vec::new();
        let mut touched_seas: HashSet<u32> = HashSet::new();

        while let Some(idx) = queue.pop_front() {
            comp_cells.push(idx);
            let x = idx % width;
            let y = idx / width;

            // 参戦同盟港の海上補給判定にも使うため、非包囲側であっても中核未連結中は接触海域を記録する
            if has_sea && !has_core {
                for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
                    touched_seas.insert(sid);
                });
            }

            let min_x = x.saturating_sub(1);
            let max_x = (x + 1).min(width - 1);
            let min_y = y.saturating_sub(1);
            let max_y = (y + 1).min(height - 1);
            for ny in min_y..=max_y {
                let row_start = ny * width;
                for nx in min_x..=max_x {
                    if nx == x && ny == y {
                        continue;
                    }
                    let nidx = row_start + nx;
                    let nc = cells[nidx];
                    if !nc.is_land() {
                        continue;
                    }
                    let nf = if abandoned_mask.is_some_and(|m| m.contains(&nidx)) {
                        0
                    } else {
                        nc.faction_id
                    };
                    if nf == owner {
                        if !visited[nidx] {
                            visited[nidx] = true;
                            if nc.is_core() {
                                has_core = true;
                            }
                            queue.push_back(nidx);
                        }
                    } else if !has_core {
                        if nf != 0 && wars.contains(&war_pair_u16(owner, nf)) {
                            enemy_border_cells.insert(nidx);
                        } else {
                            // 空き地または非戦争勢力に隣接しているため完全包囲は不成立
                            blocked_by_non_enemy = true;
                            if nf != 0 && transit_fids.is_some_and(|ids| ids.contains(&nf)) {
                                allied_border_cells.push(nidx);
                            }
                        }
                    }
                }
            }
        }

        if has_core {
            continue;
        }
        // 陥落先には接触セル数が必要だが、外交照合は成分内の敵ごとに一度でよい。
        let enemies = enemy_border_cells.iter().map(|&i| cells[i].faction_id).collect();
        let is_encircled = !blocked_by_non_enemy
            && are_enemies_same_faction_or_alliance(owner, &enemies, support);
        if !track_supply_cut && !is_encircled {
            continue;
        }
        let supply_fids = if touched_seas.is_empty() && allied_border_cells.is_empty() {
            Vec::new()
        } else {
            let mut fids = collect_sea_supply_factions(owner, &enemies, support);
            if !allied_border_cells.is_empty() {
                if let Some(tids) = transit_fids {
                    for &fid in tids {
                        if fid != 0 && !fids.contains(&fid) {
                            fids.push(fid);
                        }
                    }
                }
            }
            sea_check_factions.extend(fids.iter().copied());
            fids
        };
        candidates.push(CandidateCluster {
            owner_faction_id: owner,
            cells: comp_cells,
            enemy_border_cells,
            allied_border_cells,
            supply_fids,
            touched_seas,
            is_encircled,
        });
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    let owned_port_seas;
    let faction_port_seas: Option<&HashSet<(u16, u32)>> =
        if !sea_check_factions.is_empty() && has_sea {
            if let Some(precomputed) = precomputed_port_seas {
                Some(precomputed)
            } else {
                owned_port_seas = collect_faction_port_seas_with_mask(
                    cells,
                    width,
                    height,
                    sea_region_id,
                    Some(&sea_check_factions),
                    abandoned_mask,
                );
                Some(&owned_port_seas)
            }
        } else {
            None
        };

    let mut result = Vec::with_capacity(candidates.len());
    let mut transit_memo = AlliedTransitMemo::new();
    for cand in candidates {
        // 発進港（自勢力または隣接敵と交戦中の参戦同盟）と同じ海域に接していれば海上補給あり
        if let Some(port_seas) = faction_port_seas {
            if cand.supply_fids.iter().any(|&fid| {
                #[cfg(test)]
                PORT_CHECKS.with(|n| n.set(n.get() + 1));
                cand.touched_seas.iter().any(|&sid| port_seas.contains(&(fid, sid)))
            }) {
                continue;
            }
        }
        // 同盟・保護関係の領土を経由して中核または発進港海域に届けば補給あり
        if !cand.allied_border_cells.is_empty() {
            if let Some(transit_fids) = allied_transit_factions(cand.owner_faction_id, support) {
                let sr_opt = has_sea.then_some(sea_region_id.as_slice());
                let supplied_via_ally = has_allied_land_supply_with_cells_cached(
                    width,
                    height,
                    transit_fids,
                    &cand.allied_border_cells,
                    sr_opt,
                    |idx| {
                        let mut c = cells[idx];
                        if abandoned_mask.is_some_and(|m| m.contains(&idx)) {
                            c.faction_id = 0;
                            c.set_core(false);
                        }
                        c
                    },
                    |fid, sid| faction_port_seas.is_some_and(|ps| ps.contains(&(fid, sid))),
                    &mut transit_memo,
                );
                if supplied_via_ally {
                    continue;
                }
            }
        }
        if cand.is_encircled {
            if let Some(capturing_faction_id) =
                pick_capturing_faction(cells, &cand.enemy_border_cells)
            {
                result.push(UnsuppliedCluster {
                    owner_faction_id: cand.owner_faction_id,
                    kind: UnsuppliedClusterKind::Encircled {
                        capturing_faction_id,
                    },
                    cells: cand.cells,
                });
            }
        } else if track_supply_cut {
            result.push(UnsuppliedCluster {
                owner_faction_id: cand.owner_faction_id,
                kind: UnsuppliedClusterKind::SupplyCut,
                cells: cand.cells,
            });
        }
    }
    result
}

/// 1セルの8近傍のみを見て、BFS を行わずに「確実に非包囲」と即断できるか O(1) 判定する。
/// （中核マス・空き地・非交戦勢力の陸地に直接隣接していれば、クラスタ全体も確実に非包囲となる）
pub fn is_obviously_not_encircled(
    board: &Board,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
) -> bool {
    if board.width == 0
        || board.height == 0
        || x >= board.width
        || y >= board.height
        || expected_owner == 0
        || enemy_fids.is_empty()
    {
        return true;
    }
    let width = board.width;
    let height = board.height;
    let start_idx = board.idx(x, y);
    let start_cell = board.cells[start_idx];
    if !start_cell.is_land() || start_cell.faction_id != expected_owner || start_cell.is_core() {
        return true;
    }
    let owner = start_cell.faction_id;
    let min_x = x.saturating_sub(1);
    let max_x = (x + 1).min(width - 1);
    let min_y = y.saturating_sub(1);
    let max_y = (y + 1).min(height - 1);
    for ny in min_y..=max_y {
        let row_start = ny * width;
        for nx in min_x..=max_x {
            if nx == x && ny == y {
                continue;
            }
            let nc = board.cells[row_start + nx];
            if !nc.is_land() {
                continue;
            }
            if nc.faction_id == owner {
                if nc.is_core() {
                    return true;
                }
            } else if nc.faction_id == 0 || !enemy_fids.contains(&nc.faction_id) {
                return true;
            }
        }
    }
    false
}

/// 参戦同盟情報なしでの 1 マス包囲事前診断結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellEncirclementPreliminary {
    /// 非包囲、内陸包囲、または自勢力発進港による海上補給ありで診断確定
    Resolved(CellEncirclementDiagnosis),
    /// 参戦同盟の海上補給確認、または複数隣接敵の同一敵同盟判定が必要
    NeedsAllySeaSupply {
        /// 参戦同盟による海上補給が成立しない場合の包囲診断結果
        encircled_diag: CellEncirclementDiagnosis,
        /// クラスタに隣接する交戦中敵勢力ID集合
        adjacent_enemy_fids: HashSet<u16>,
        touched_seas: HashSet<u32>,
    },
}

struct CellEncirclementScan {
    start_idx: usize,
    cluster_size: usize,
    enemy_border_cells: HashSet<usize>,
    touched_seas: HashSet<u32>,
    topology: Option<Arc<TerrainTopology>>,
}

fn scan_cell_encirclement_cluster(
    board: &Board,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
) -> Option<CellEncirclementScan> {
    if is_obviously_not_encircled(board, x, y, expected_owner, enemy_fids) {
        return None;
    }
    let width = board.width;
    let height = board.height;
    let start_idx = board.idx(x, y);
    let owner = expected_owner;
    // 小さな飛び地は疎集合で処理し、大きな領域だけビット列へ切り替える。
    let mut sparse = HashSet::new();
    let mut bits: Vec<u64> = Vec::new();
    let mut visit = |idx: usize| {
        if bits.is_empty() {
            if sparse.len() < 2048 {
                return sparse.insert(idx);
            }
            bits.resize(board.cells.len().div_ceil(64), 0);
            for i in sparse.drain() {
                bits[i / 64] |= 1u64 << (i % 64);
            }
        }
        let word = &mut bits[idx / 64];
        let mask = 1u64 << (idx % 64);
        let first = *word & mask == 0;
        *word |= mask;
        first
    };
    let mut cluster_size = 0;
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut enemy_border_cells: HashSet<usize> = HashSet::new();
    let mut sea_adjacent_cells: Vec<usize> = Vec::new();
    #[cfg(test)]
    if expected_owner == 60003 { REQUEST_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }

    visit(start_idx);
    queue.push_back(start_idx);

    while let Some(idx) = queue.pop_front() {
        cluster_size += 1;
        let cx = idx % width;
        let cy = idx / width;

        // 4近傍に海マスがあるか確認（海上補給線チェック要否の軽量判定）
        let touches_sea = (cx > 0 && !board.cells[idx - 1].is_land())
            || (cx + 1 < width && !board.cells[idx + 1].is_land())
            || (cy > 0 && !board.cells[idx - width].is_land())
            || (cy + 1 < height && !board.cells[idx + width].is_land());
        if touches_sea {
            sea_adjacent_cells.push(idx);
        }

        let min_x = cx.saturating_sub(1);
        let max_x = (cx + 1).min(width - 1);
        let min_y = cy.saturating_sub(1);
        let max_y = (cy + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                if nx == cx && ny == cy {
                    continue;
                }
                let nidx = row_start + nx;
                let nc = board.cells[nidx];
                if !nc.is_land() {
                    continue;
                }
                if nc.faction_id == owner {
                    if nc.is_core() {
                        // 中核マスと連結しているため即座に非包囲
                        return None;
                    }
                    if visit(nidx) {
                        queue.push_back(nidx);
                    }
                } else if nc.faction_id != 0 && enemy_fids.contains(&nc.faction_id) {
                    enemy_border_cells.insert(nidx);
                } else {
                    // 空き地または非戦争勢力に隣接しているため即座に非包囲
                    return None;
                }
            }
        }
    }

    if enemy_border_cells.is_empty() {
        return None;
    }

    let mut touched_seas: HashSet<u32> = HashSet::new();
    let mut topology: Option<Arc<TerrainTopology>> = None;

    // 4近傍で海に面している場合のみ、海域トポロジーを用いて接触海域を収集する
    if !sea_adjacent_cells.is_empty() {
        let topo = board.get_or_build_terrain_topology();
        let sea_region_id = &topo.sea_region_id;
        if topo.has_sea && sea_region_id.len() == board.cells.len() {
            for idx in sea_adjacent_cells {
                let cx = idx % width;
                let cy = idx / width;
                for_each_adjacent_sea_region(sea_region_id, width, height, cx, cy, |sid| {
                    touched_seas.insert(sid);
                });
            }
            if !touched_seas.is_empty() {
                topology = Some(topo);
            }
        }
    }

    Some(CellEncirclementScan {
        start_idx,
        cluster_size,
        enemy_border_cells,
        touched_seas,
        topology,
    })
}

fn build_encircled_diagnosis(
    board: &Board,
    start_idx: usize,
    owner: u16,
    required_ticks: u8,
    cluster_size: usize,
    enemy_border_cells: &HashSet<usize>,
) -> CellEncirclementDiagnosis {
    let capturing_faction_id = pick_capturing_faction(&board.cells, enemy_border_cells);
    let ticks = if required_ticks == 0 {
        0
    } else {
        board
            .cell_encirclement
            .get(&start_idx)
            .filter(|e| e.owner_faction_id == owner)
            .map_or(0, |e| e.ticks)
    };

    CellEncirclementDiagnosis {
        is_encircled: capturing_faction_id.is_some(),
        ticks,
        required_ticks,
        capturing_faction_id,
        cluster_size,
        has_sea_supply: false,
    }
}

/// 指定セル 1 マスのリアルタイム包囲状況を事前診断する（参戦同盟DBクエリ前の遅延判定用）
pub fn inspect_cell_encirclement_preliminary<F>(
    board: &Board,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
    required_ticks: u8,
    get_own_port_seas: F,
) -> CellEncirclementPreliminary
where
    F: FnOnce(&TerrainTopology) -> Arc<HashSet<(u16, u32)>>,
{
    let Some(scan) = scan_cell_encirclement_cluster(board, x, y, expected_owner, enemy_fids) else {
        return CellEncirclementPreliminary::Resolved(CellEncirclementDiagnosis::not_encircled(
            required_ticks,
        ));
    };

    let adjacent_enemy_fids: HashSet<u16> = scan
        .enemy_border_cells
        .iter()
        .map(|&idx| board.cells[idx].faction_id)
        .filter(|&fid| fid != 0)
        .collect();
    if let Some(topo) = scan.topology.as_deref() {
        let own_port_seas = get_own_port_seas(topo);
        if scan
            .touched_seas
            .iter()
            .any(|&sid| own_port_seas.contains(&(expected_owner, sid)))
        {
            return CellEncirclementPreliminary::Resolved(CellEncirclementDiagnosis {
                is_encircled: false,
                ticks: 0,
                required_ticks,
                capturing_faction_id: None,
                cluster_size: scan.cluster_size,
                has_sea_supply: true,
            });
        }
        let encircled_diag = build_encircled_diagnosis(
            board,
            scan.start_idx,
            expected_owner,
            required_ticks,
            scan.cluster_size,
            &scan.enemy_border_cells,
        );
        return CellEncirclementPreliminary::NeedsAllySeaSupply {
            encircled_diag,
            adjacent_enemy_fids,
            touched_seas: scan.touched_seas,
        };
    }

    let encircled_diag = build_encircled_diagnosis(
        board,
        scan.start_idx,
        expected_owner,
        required_ticks,
        scan.cluster_size,
        &scan.enemy_border_cells,
    );
    if adjacent_enemy_fids.len() >= 2 {
        return CellEncirclementPreliminary::NeedsAllySeaSupply {
            encircled_diag,
            adjacent_enemy_fids,
            touched_seas: scan.touched_seas,
        };
    }

    CellEncirclementPreliminary::Resolved(encircled_diag)
}

/// 指定セル 1 マスのリアルタイム包囲状況を診断する（所有者一致確認および外部キャッシュ発進港利用版）
pub fn inspect_cell_encirclement_with_port_seas<F>(
    board: &Board,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
    required_ticks: u8,
    get_port_seas: F,
    support: Option<&SeaSupplySupport>,
) -> CellEncirclementDiagnosis
where
    F: FnOnce(&TerrainTopology) -> Arc<HashSet<(u16, u32)>>,
{
    let Some(scan) = scan_cell_encirclement_cluster(board, x, y, expected_owner, enemy_fids) else {
        return CellEncirclementDiagnosis::not_encircled(required_ticks);
    };

    if let Some(topo) = scan.topology.as_deref() {
        let port_seas = get_port_seas(topo);
        if has_sea_supply_with_allies(
            expected_owner,
            &scan.touched_seas,
            &scan.enemy_border_cells,
            &board.cells,
            &port_seas,
            support,
        ) {
            return CellEncirclementDiagnosis {
                is_encircled: false,
                ticks: 0,
                required_ticks,
                capturing_faction_id: None,
                cluster_size: scan.cluster_size,
                has_sea_supply: true,
            };
        }
    }

    if !are_enemy_border_cells_same_faction_or_alliance(
        &board.cells,
        expected_owner,
        &scan.enemy_border_cells,
        support,
    ) {
        return CellEncirclementDiagnosis::not_encircled(required_ticks);
    }

    build_encircled_diagnosis(
        board,
        scan.start_idx,
        expected_owner,
        required_ticks,
        scan.cluster_size,
        &scan.enemy_border_cells,
    )
}

/// 盤面の経過記録。読取のみ Deref で公開し、更新時は所有者索引も同時に更新する。
/// Tick 等の一時盤面では索引を利用しない限り構築しない。
#[derive(Default, Debug)]
pub struct EncirclementRecords {
    records: HashMap<usize, CellEncirclement>,
    owners: std::sync::OnceLock<HashMap<u16, HashSet<usize>>>,
}

impl std::ops::Deref for EncirclementRecords {
    type Target = HashMap<usize, CellEncirclement>;
    fn deref(&self) -> &Self::Target { &self.records }
}

impl From<HashMap<usize, CellEncirclement>> for EncirclementRecords {
    fn from(records: HashMap<usize, CellEncirclement>) -> Self {
        Self { records, owners: Default::default() }
    }
}

impl EncirclementRecords {
    pub(crate) fn into_map(self) -> HashMap<usize, CellEncirclement> { self.records }

    // 大差分は最終値から write ロック外で構築する。経過値のみの更新は既存索引を維持。
    pub(crate) fn prepare_tick(next: HashMap<usize, CellEncirclement>, changes: &[usize]) -> Self {
        let prepared = Self::from(next);
        if prepared.is_empty() || (changes.len() >= 1024 && changes.len() >= prepared.len() / 2) {
            prepared.by_owner();
        }
        prepared
    }

    // DB 確定後にだけ公開。旧 Map は変更せず、ロック解放後に破棄する。
    pub(crate) fn publish_tick(&mut self, mut next: Self, changes: &[usize]) -> Self {
        if next.owners.get().is_none() {
            if let Some(mut owners) = self.owners.take() {
                for i in changes {
                    let old = self.records.get(i).map(|e| e.owner_faction_id);
                    let new = next.records.get(i).map(|e| e.owner_faction_id);
                    if old == new { continue; }
                    if let Some(id) = old {
                        if let Some(keys) = owners.get_mut(&id) {
                            keys.remove(i);
                            if keys.is_empty() { owners.remove(&id); }
                        }
                    }
                    if let Some(id) = new {
                        owners.entry(id).or_default().insert(*i);
                    }
                }
                next.owners = owners.into();
            } else {
                next.by_owner();
            }
        }
        std::mem::replace(self, next)
    }

    pub(crate) fn by_owner(&self) -> &HashMap<u16, HashSet<usize>> {
        self.owners.get_or_init(|| {
            let mut owners = HashMap::<u16, HashSet<usize>>::new();
            #[cfg(test)]
            PROGRESS_READS.with(|n| n.set(n.get() + self.records.len()));
            for (&i, e) in &self.records {
                owners.entry(e.owner_faction_id).or_default().insert(i);
            }
            owners
        })
    }

    pub fn remove(&mut self, i: &usize) -> Option<CellEncirclement> {
        let old = self.records.remove(i)?;
        if let Some(owners) = self.owners.get_mut() {
            if let Some(keys) = owners.get_mut(&old.owner_faction_id) {
                keys.remove(i);
                if keys.is_empty() { owners.remove(&old.owner_faction_id); }
            }
        }
        Some(old)
    }

    pub fn insert(&mut self, i: usize, entry: CellEncirclement) -> Option<CellEncirclement> {
        let old = self.remove(&i);
        self.records.insert(i, entry);
        if let Some(owners) = self.owners.get_mut() {
            owners.entry(entry.owner_faction_id).or_default().insert(i);
        }
        old
    }

    pub fn clear(&mut self) {
        self.owners.take();
        self.records.clear();
    }

    pub fn retain(&mut self, keep: impl FnMut(&usize, &mut CellEncirclement) -> bool) {
        self.owners.take();
        self.records.retain(keep);
    }

    #[cfg(test)]
    pub fn get_mut(&mut self, i: &usize) -> Option<&mut CellEncirclement> {
        self.owners.take();
        self.records.get_mut(i)
    }
}

/// 変更セルの8近傍に現在包囲経過を持つセルがある場合、その所有者勢力ID一覧を返す。
/// 包囲中の領土と無関係な通常操作では近傍8マスのハッシュ参照だけで即座に空配列を返す。
pub fn collect_adjacent_encircled_owners(
    board: &Board,
    changed_cells: &[(u16, u16, Cell)],
) -> Vec<u16> {
    if board.cell_encirclement.is_empty() || changed_cells.is_empty() {
        return Vec::new();
    }
    let width = board.width;
    let height = board.height;
    let mut owners: Vec<u16> = Vec::new();
    let enc_owners = board.cell_encirclement.by_owner();
    for &(cx_u16, cy_u16, next_cell) in changed_cells {
        let cx = cx_u16 as usize;
        let cy = cy_u16 as usize;
        if cx >= width || cy >= height {
            continue;
        }
        let cidx = board.idx(cx, cy);
        let prev_fid = board.cells[cidx].faction_id;
        // 内陸経由で中核→港の陸上接続が復旧した場合も遠隔の孤立成分を再評価するため、
        // 変更セル自身の旧・新所有勢力が経過Tick記録を持つ場合は対象に含める
        for fid in [prev_fid, next_cell.faction_id] {
            if fid != 0 && enc_owners.contains_key(&fid) && !owners.contains(&fid) {
                owners.push(fid);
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
                if let Some(enc) = board.cell_encirclement.get(&nidx) {
                    if enc.owner_faction_id != 0 && !owners.contains(&enc.owner_faction_id) {
                        owners.push(enc.owner_faction_id);
                    }
                }
            }
        }
    }
    owners
}

/// 変更後の盤面（`changed_cells` をオーバーライドとして反映）において、
/// 変更セル自身および近傍の包囲中クラスタのうち「実際に解囲された領土」のセルインデックスを返す。
///
/// - `enemies_by_owner` が `Some` の場合、中核・空き地に加えて非交戦勢力への隣接も解囲と判定する。
/// - `enemies_by_owner` が `None` の場合、確実に解囲と言える中核連結・空き地隣接のみ解囲と判定する。
/// - 変更セルに接していない無関係な包囲クラスタや、解囲されていない包囲クラスタは残す。
pub fn collect_relieved_encirclement_cells(
    board: &Board,
    changed_cells: &[(u16, u16, Cell)],
    enemies_by_owner: Option<&HashMap<u16, HashSet<u16>>>,
) -> Vec<usize> {
    if board.cell_encirclement.is_empty() || changed_cells.is_empty() {
        return Vec::new();
    }
    let width = board.width;
    let height = board.height;
    let mut overrides: HashMap<usize, Cell> = HashMap::with_capacity(changed_cells.len());
    let mut cleared: Vec<usize> = Vec::new();
    let mut seeds: Vec<(usize, u16)> = Vec::new();
    let mut seen_seeds: HashSet<usize> = HashSet::new();

    for &(cx_u16, cy_u16, next_cell) in changed_cells {
        let cx = cx_u16 as usize;
        let cy = cy_u16 as usize;
        if cx >= width || cy >= height {
            continue;
        }
        let idx = board.idx(cx, cy);
        overrides.insert(idx, next_cell);
        if let Some(enc) = board.cell_encirclement.get(&idx) {
            if !next_cell.is_land()
                || next_cell.faction_id != enc.owner_faction_id
                || next_cell.is_core()
            {
                cleared.push(idx);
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
                if let Some(enc) = board.cell_encirclement.get(&nidx) {
                    if enc.owner_faction_id != 0 && seen_seeds.insert(nidx) {
                        seeds.push((nidx, enc.owner_faction_id));
                    }
                }
            }
        }
    }

    if seeds.is_empty() {
        cleared.sort_unstable();
        cleared.dedup();
        return cleared;
    }

    let cell_at = |idx: usize| -> Cell {
        overrides.get(&idx).copied().unwrap_or(board.cells[idx])
    };
    let mut checked_enc_cells: HashSet<usize> = HashSet::new();

    for (seed_idx, owner) in seeds {
        if checked_enc_cells.contains(&seed_idx) {
            continue;
        }
        let seed_cell = cell_at(seed_idx);
        if !seed_cell.is_land() || seed_cell.faction_id != owner || seed_cell.is_core() {
            checked_enc_cells.insert(seed_idx);
            cleared.push(seed_idx);
            continue;
        }

        let enemies_opt = enemies_by_owner.and_then(|m| m.get(&owner));
        let mut visited: HashSet<usize> = HashSet::new();
        let mut queue: VecDeque<usize> = VecDeque::new();
        let mut enc_in_cluster: Vec<usize> = Vec::new();
        let mut relieved = false;

        visited.insert(seed_idx);
        queue.push_back(seed_idx);

        while let Some(idx) = queue.pop_front() {
            if board
                .cell_encirclement
                .get(&idx)
                .is_some_and(|e| e.owner_faction_id == owner)
            {
                enc_in_cluster.push(idx);
            }
            let cx = idx % width;
            let cy = idx / width;
            let min_x = cx.saturating_sub(1);
            let max_x = (cx + 1).min(width - 1);
            let min_y = cy.saturating_sub(1);
            let max_y = (cy + 1).min(height - 1);
            for ny in min_y..=max_y {
                let row_start = ny * width;
                for nx in min_x..=max_x {
                    if nx == cx && ny == cy {
                        continue;
                    }
                    let nidx = row_start + nx;
                    let nc = cell_at(nidx);
                    if !nc.is_land() {
                        continue;
                    }
                    if nc.faction_id == owner {
                        if nc.is_core() {
                            relieved = true;
                            break;
                        }
                        if visited.insert(nidx) {
                            queue.push_back(nidx);
                        }
                    } else if nc.faction_id == 0 {
                        relieved = true;
                        break;
                    } else if let Some(enemies) = enemies_opt {
                        if !enemies.contains(&nc.faction_id) {
                            relieved = true;
                            break;
                        }
                    }
                }
                if relieved {
                    break;
                }
            }
            if relieved {
                break;
            }
        }

        if relieved {
            // 早期打ち切り時に未探索の同じ飛び地内 cell_encirclement を取り残さないよう、
            // owner が一致する包囲中セルだけを辿ってクラスタ全体を無効化する。
            let mut enc_visited: HashSet<usize> = enc_in_cluster.iter().copied().collect();
            let mut enc_queue: VecDeque<usize> = enc_in_cluster.iter().copied().collect();
            while let Some(idx) = enc_queue.pop_front() {
                checked_enc_cells.insert(idx);
                cleared.push(idx);
                let cx = idx % width;
                let cy = idx / width;
                let min_x = cx.saturating_sub(1);
                let max_x = (cx + 1).min(width - 1);
                let min_y = cy.saturating_sub(1);
                let max_y = (cy + 1).min(height - 1);
                for ny in min_y..=max_y {
                    let row_start = ny * width;
                    for nx in min_x..=max_x {
                        if nx == cx && ny == cy {
                            continue;
                        }
                        let nidx = row_start + nx;
                        if board
                            .cell_encirclement
                            .get(&nidx)
                            .is_some_and(|e| e.owner_faction_id == owner)
                            && enc_visited.insert(nidx)
                        {
                            enc_queue.push_back(nidx);
                        }
                    }
                }
            }
        } else {
            for idx in enc_in_cluster {
                checked_enc_cells.insert(idx);
            }
        }
    }

    cleared.sort_unstable();
    cleared.dedup();
    cleared
}

fn collect_faction_port_seas_with_overrides(
    board: &Board,
    faction_id: u16,
    sea_region_id: &[u32],
    overrides: &HashMap<usize, Cell>,
) -> HashSet<(u16, u32)> {
    if overrides.is_empty() {
        return collect_faction_port_seas_for_faction(board, sea_region_id, faction_id);
    }
    let width = board.width;
    let height = board.height;
    let mut port_seas = HashSet::new();
    if faction_id == 0 || width == 0 || height == 0 || sea_region_id.len() != board.cells.len() {
        return port_seas;
    }
    let cell_at = |idx: usize| -> Cell { overrides.get(&idx).copied().unwrap_or(board.cells[idx]) };
    let mut visited = vec![0u64; board.cells.len().div_ceil(64)];
    let mut visit = |idx: usize| {
        let word = &mut visited[idx / 64];
        let mask = 1u64 << (idx % 64);
        let fresh = (*word & mask) == 0;
        *word |= mask;
        fresh
    };
    let mut queue = VecDeque::new();
    board.sync_dirty_index_chunks();
    {
        let faction_index = board.faction_index.read();
        if let Some(core_chunks) = faction_index.faction_core_chunks.get(&faction_id) {
            let chunks_x = board.chunks_x;
            for &cid in core_chunks.keys() {
                let cx = (cid % chunks_x) * super::CHUNK_SIZE;
                let cy = (cid / chunks_x) * super::CHUNK_SIZE;
                for dy in 0..super::CHUNK_SIZE {
                    let row_start = (cy + dy) * width + cx;
                    for dx in 0..super::CHUNK_SIZE {
                        let idx = row_start + dx;
                        let cell = cell_at(idx);
                        if cell.is_land() && cell.is_core() && cell.faction_id == faction_id && visit(idx) {
                            queue.push_back(idx);
                        }
                    }
                }
            }
        } else if faction_index.faction_core_chunks.is_empty() {
            for idx in 0..board.cells.len() {
                let cell = cell_at(idx);
                if cell.is_land() && cell.is_core() && cell.faction_id == faction_id && visit(idx) {
                    queue.push_back(idx);
                }
            }
        }
    }
    for (&idx, &cell) in overrides {
        if cell.is_land() && cell.is_core() && cell.faction_id == faction_id && visit(idx) {
            queue.push_back(idx);
        }
    }
    while let Some(idx) = queue.pop_front() {
        let x = idx % width;
        let y = idx / width;
        for_each_adjacent_sea_region(sea_region_id, width, height, x, y, |sid| {
            port_seas.insert((faction_id, sid));
        });
        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(width - 1);
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                let nc = cell_at(nidx);
                if nc.is_land() && nc.faction_id == faction_id && visit(nidx) {
                    queue.push_back(nidx);
                }
            }
        }
    }
    port_seas
}

/// 指定セル1マスのリアルタイム補給状態（通常・補給切れ・完全包囲）を診断する
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn inspect_cell_supply_status<F>(
    board: &Board,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
    encirclement_required: u8,
    supply_cut_required: u8,
    get_port_seas: F,
    support: Option<&SeaSupplySupport>,
) -> CellSupplyStatus
where
    F: FnOnce(&TerrainTopology) -> Arc<HashSet<(u16, u32)>>,
{
    let topo = board.get_or_build_terrain_topology();
    inspect_cell_supply_status_on_snapshot(
        &board.cells,
        board.width,
        board.height,
        &board.cell_encirclement,
        topo.as_ref(),
        x,
        y,
        expected_owner,
        enemy_fids,
        encirclement_required,
        supply_cut_required,
        false,
        get_port_seas,
        support,
    )
}

/// 取得済みスナップショットと地形トポロジーを再利用して1マスの補給状態を診断する
/// （ダミーの塗り手配列・開発度配列の確保や地形トポロジー再構築を避ける）
#[allow(clippy::too_many_arguments)]
pub fn inspect_cell_supply_status_on_snapshot<F>(
    cells: &[Cell],
    width: usize,
    height: usize,
    cell_encirclement: &HashMap<usize, CellEncirclement>,
    topo: &TerrainTopology,
    x: usize,
    y: usize,
    expected_owner: u16,
    enemy_fids: &HashSet<u16>,
    encirclement_required: u8,
    supply_cut_required: u8,
    discount_enabled: bool,
    get_port_seas: F,
    support: Option<&SeaSupplySupport>,
) -> CellSupplyStatus
where
    F: FnOnce(&TerrainTopology) -> Arc<HashSet<(u16, u32)>>,
{
    if width == 0
        || height == 0
        || x >= width
        || y >= height
        || expected_owner == 0
        || (encirclement_required == 0 && supply_cut_required == 0 && !discount_enabled)
    {
        return CellSupplyStatus::Normal;
    }
    let start_idx = y * width + x;
    let start_cell = cells[start_idx];
    if !start_cell.is_land() || start_cell.faction_id != expected_owner || start_cell.is_core() {
        return CellSupplyStatus::Normal;
    }
    if supply_cut_required == 0 && enemy_fids.is_empty() {
        return CellSupplyStatus::Normal;
    }

    let transit_fids = allied_transit_factions(expected_owner, support);
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut enemy_border_cells = HashSet::new();
    let mut allied_border_cells = Vec::new();
    let mut sea_adjacent_cells = Vec::new();
    let mut blocked_by_non_enemy = false;
    let mut max_ticks = 0u8;

    visited.insert(start_idx);
    queue.push_back(start_idx);
    while let Some(idx) = queue.pop_front() {
        if let Some(enc) = cell_encirclement.get(&idx) {
            if enc.owner_faction_id == expected_owner {
                max_ticks = max_ticks.max(enc.ticks);
            }
        }
        let cx = idx % width;
        let cy = idx / width;
        let touches_sea = (cx > 0 && !cells[idx - 1].is_land())
            || (cx + 1 < width && !cells[idx + 1].is_land())
            || (cy > 0 && !cells[idx - width].is_land())
            || (cy + 1 < height && !cells[idx + width].is_land());
        if touches_sea {
            sea_adjacent_cells.push(idx);
        }
        let min_x = cx.saturating_sub(1);
        let max_x = (cx + 1).min(width - 1);
        let min_y = cy.saturating_sub(1);
        let max_y = (cy + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                if nx == cx && ny == cy {
                    continue;
                }
                let nidx = row_start + nx;
                let nc = cells[nidx];
                if !nc.is_land() {
                    continue;
                }
                if nc.faction_id == expected_owner {
                    if nc.is_core() {
                        return CellSupplyStatus::Normal;
                    }
                    if visited.insert(nidx) {
                        queue.push_back(nidx);
                    }
                } else if nc.faction_id != 0 && enemy_fids.contains(&nc.faction_id) {
                    enemy_border_cells.insert(nidx);
                } else {
                    blocked_by_non_enemy = true;
                    if nc.faction_id != 0
                        && transit_fids.is_some_and(|ids| ids.contains(&nc.faction_id))
                    {
                        allied_border_cells.push(nidx);
                    }
                    if supply_cut_required == 0 {
                        return CellSupplyStatus::Normal;
                    }
                }
            }
        }
    }

    let mut cached_port_seas: Option<Arc<HashSet<(u16, u32)>>> = None;
    let mut get_port_seas = Some(get_port_seas);
    if !sea_adjacent_cells.is_empty()
        && topo.has_sea
        && topo.sea_region_id.len() == cells.len()
    {
        let mut touched_seas = HashSet::new();
        for idx in sea_adjacent_cells {
            for_each_adjacent_sea_region(
                &topo.sea_region_id,
                width,
                height,
                idx % width,
                idx / width,
                |sid| {
                    touched_seas.insert(sid);
                },
            );
        }
        if !touched_seas.is_empty() {
            let port_seas = if let Some(f) = get_port_seas.take() {
                cached_port_seas.insert(f(topo))
            } else {
                cached_port_seas.as_ref().unwrap()
            };
            if has_sea_supply_with_allies(
                expected_owner,
                &touched_seas,
                &enemy_border_cells,
                cells,
                port_seas,
                support,
            ) {
                return CellSupplyStatus::Normal;
            }
        }
    }
    if !allied_border_cells.is_empty() {
        if let Some(tids) = transit_fids {
            let sr_opt = (topo.has_sea && topo.sea_region_id.len() == cells.len())
                .then_some(topo.sea_region_id.as_slice());
            let supplied_via_ally = has_allied_land_supply_with_cells(
                width,
                height,
                tids,
                &allied_border_cells,
                sr_opt,
                |idx| cells[idx],
                |fid, sid| {
                    let ps = if let Some(existing) = cached_port_seas.as_ref() {
                        existing
                    } else if let Some(f) = get_port_seas.take() {
                        cached_port_seas.insert(f(topo))
                    } else {
                        return false;
                    };
                    ps.contains(&(fid, sid))
                },
            );
            if supplied_via_ally {
                return CellSupplyStatus::Normal;
            }
        }
    }

    let is_encircled = !blocked_by_non_enemy
        && are_enemy_border_cells_same_faction_or_alliance(
            cells,
            expected_owner,
            &enemy_border_cells,
            support,
        );
    if is_encircled {
        if let Some(capturing_faction_id) = pick_capturing_faction(cells, &enemy_border_cells) {
            return CellSupplyStatus::Encircled {
                elapsed_ticks: if encirclement_required == 0 { 0 } else { max_ticks },
                limit_ticks: encirclement_required,
                capturing_faction_id,
            };
        }
    }
    if supply_cut_required > 0 {
        return CellSupplyStatus::SupplyCut {
            elapsed_ticks: max_ticks,
            limit_ticks: supply_cut_required,
        };
    }
    CellSupplyStatus::Normal
}

#[cfg(test)]
thread_local! {
    pub(crate) static MANUAL_PORT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PROGRESS_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static DIAGNOSTIC_PORT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SUPPORT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static SYNC_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn mass_progress_swaps_unchanged_old_map() {
    let board = parking_lot::RwLock::new(Board::from_terrain(1000, 500, &vec![1; 500_000]));
    board.read().cell_encirclement.by_owner();
    for start in [0, 50_000] {
        let next: HashMap<_, _> = (start..start+50_000).map(|i| (i, CellEncirclement { owner_faction_id: 1, ticks: 1 })).collect();
        let previous = board.read().cell_encirclement.records.clone();
        let diff = crate::db::prepare_encirclement_diff(&previous, &next);
        let mut baseline = Board::from_terrain(1000, 500, &vec![1; 500_000]);
        baseline.cell_encirclement = previous.clone().into();
        baseline.cell_encirclement.by_owner();
        let baseline = parking_lot::RwLock::new(baseline);
        let copy = next.clone();
        let mut guard = baseline.write();
        let clock = std::time::Instant::now();
        for i in &diff.owner_changes {
            if let Some(&entry) = copy.get(i) { guard.cell_encirclement.insert(*i, entry); }
            else { guard.cell_encirclement.remove(i); }
        }
        guard.cell_encirclement.records = copy;
        let before = clock.elapsed();
        drop(guard);
        let prepared = EncirclementRecords::prepare_tick(next, &diff.owner_changes);
        assert!(prepared.owners.get().is_some());
        assert_eq!(board.read().cell_encirclement.records, previous);
        let mut guard = board.write();
        let clock = std::time::Instant::now();
        let old = guard.cell_encirclement.publish_tick(prepared, &diff.owner_changes);
        let after = clock.elapsed();
        drop(guard);
        eprintln!("start={start} write {before:?} -> {after:?}");
        assert_eq!(old.records, previous);
        assert_eq!(board.read().cell_encirclement.records, baseline.read().cell_encirclement.records);
        assert_eq!(board.read().cell_encirclement.by_owner(), baseline.read().cell_encirclement.by_owner());
    }
}

#[test]
fn tick_progress_reuses_owner_index() {
    let mut records = EncirclementRecords::default();
    let mut next: HashMap<_, _> = (0..50_000).map(|i| (i, CellEncirclement { owner_faction_id: 1, ticks: 1 })).collect();
    PROGRESS_READS.with(|n| n.set(0));
    records.publish_tick(next.clone().into(), &[]);
    for _ in 0..10 {
        for e in next.values_mut() { e.ticks += 1; }
        let diff = crate::db::prepare_encirclement_diff(&records, &next);
        assert!(diff.owner_changes.is_empty());
        records.publish_tick(next.clone().into(), &diff.owner_changes);
    }
    next.remove(&0);
    next.get_mut(&1).unwrap().owner_faction_id = 2;
    next.insert(50000, next[&1]);
    let diff = crate::db::prepare_encirclement_diff(&records, &next);
    assert_eq!(records.by_owner()[&1].len(), 50000);
    records.publish_tick(next.into(), &diff.owner_changes);
    assert_eq!(records.by_owner()[&2], HashSet::from([1, 50000]));
    assert_eq!(records.by_owner()[&1].len(), 49998);
    assert_eq!(PROGRESS_READS.with(|n| n.get()), 50000);
}

#[test]
fn remote_progress_skips_untracked_expansion() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for cell in &mut board.cells[..100_000] {
        cell.faction_id = 1;
        cell.layers = 1;
    }
    board.cells[499_999].faction_id = 2;
    board.cells[499_999].layers = 1;
    board.cell_encirclement.insert(499_999, CellEncirclement { owner_faction_id: 2, ticks: 3 });
    let mut support = SeaSupplySupport::new();
    let group: std::sync::Arc<[u16]> = (2..17).collect();
    for owner in 2..17 {
        for enemy in 17..32 { support.insert((owner, enemy), group.clone()); }
    }
    let index = port_beneficiaries(&support);
    assert_eq!(index[&3].len(), 14);
    SUPPORT_SCANS.set(0);
    SYNC_VISITS.set(0);
    for x in 0..200 {
        let cell = board.cells[0];
        let plan = plan_supply_indexed(
            &board, &[(x, 100, cell)], &HashSet::new(), Some(&support), true, false, Some(&index),
        );
        assert!(plan.removed.is_empty() && plan.upserts.is_empty());
        board.cells[100_000 + x as usize] = cell;
    }
    assert_eq!(SYNC_VISITS.get(), 0);
    assert_eq!(SUPPORT_SCANS.get(), 0);
}

/// 盤面変更（`changed_cells` をオーバーライドとして反映）後に、影響を受ける自領成分の
/// 包囲・補給切れ経過Tickを同期する計画を算出する。
/// - 補給あり（自中核連結・自勢力港または参戦同盟港からの海上補給）: 成分内の既存記録をすべて削除。
/// - 非補給かつ `supply_cut_enabled == false` かつ非包囲: 成分内の既存記録をすべて削除。
/// - 非補給かつ成分内 `max_ticks > 0`: 孤立拡張・複数孤立地の統合を含め、成分全体を `max_ticks` に統一。
pub fn plan_supply_tick_sync_after_cell_changes(
    board: &Board,
    changed_cells: &[(u16, u16, Cell)],
    wars: &HashSet<(u16, u16)>,
    support: Option<&SeaSupplySupport>,
    supply_cut_enabled: bool,
) -> SupplyTickSyncPlan {
    plan_supply_sync(board, changed_cells, wars, support, supply_cut_enabled, false)
}

/// 解散では外交関係も消えるため、変更マスに接しない既存経過も照合する。
pub(crate) fn plan_supply_sync(
    board: &Board,
    changed_cells: &[(u16, u16, Cell)],
    wars: &HashSet<(u16, u16)>,
    support: Option<&SeaSupplySupport>,
    supply_cut_enabled: bool,
    diplomacy_changed: bool,
) -> SupplyTickSyncPlan {
    plan_supply_indexed(board, changed_cells, wars, support, supply_cut_enabled, diplomacy_changed, None)
}

pub(crate) type PortBeneficiaries = HashMap<u16, HashSet<u16>>;

pub(crate) fn port_beneficiaries(support: &SeaSupplySupport) -> PortBeneficiaries {
    let mut result = PortBeneficiaries::new();
    let mut seen = HashSet::new();
    for (&(owner, _enemy), allies) in support {
        if !seen.insert((owner, allies.as_ptr())) { continue; }
        for &port in allies.iter() {
            if port != owner { result.entry(port).or_default().insert(owner); }
        }
    }
    result
}

pub(crate) fn plan_supply_indexed(
    board: &Board,
    changed_cells: &[(u16, u16, Cell)],
    wars: &HashSet<(u16, u16)>,
    support: Option<&SeaSupplySupport>,
    supply_cut_enabled: bool,
    diplomacy_changed: bool,
    beneficiaries: Option<&PortBeneficiaries>,
) -> SupplyTickSyncPlan {
    if board.cell_encirclement.is_empty() || (!diplomacy_changed && changed_cells.is_empty()) {
        return SupplyTickSyncPlan::default();
    }
    let width = board.width;
    let height = board.height;
    let mut overrides: HashMap<usize, Cell> = HashMap::with_capacity(changed_cells.len());
    let mut removed_set: HashSet<usize> = HashSet::new();
    let mut seeds: Vec<(usize, u16)> = Vec::new();
    let mut seen_seeds: HashSet<usize> = HashSet::new();
    let mut sea_refresh_factions: HashSet<u16> = HashSet::new();

    for &(cx_u16, cy_u16, next_cell) in changed_cells {
        let cx = cx_u16 as usize;
        let cy = cy_u16 as usize;
        if cx >= width || cy >= height {
            continue;
        }
        let idx = board.idx(cx, cy);
        let prev_faction = board.cells[idx].faction_id;
        overrides.insert(idx, next_cell);
        // 内陸マス変更でも中核→港の陸上接続が変化し得るため、変更勢力の既存経過Tick記録を再評価対象に含める
        if next_cell.faction_id != 0 {
            sea_refresh_factions.insert(next_cell.faction_id);
        }
        if prev_faction != 0 {
            sea_refresh_factions.insert(prev_faction);
        }
        if let Some(enc) = board.cell_encirclement.get(&idx) {
            if !next_cell.is_land()
                || next_cell.faction_id != enc.owner_faction_id
                || next_cell.is_core()
            {
                removed_set.insert(idx);
            }
        }
        // 経過のない成分からは削除も継承も発生しない。新領土や橋には後段で
        // 旧・新領有者の全経過記録から変更後の連結をたどって到達する。
        let min_x = cx.saturating_sub(1);
        let max_x = (cx + 1).min(width - 1);
        let min_y = cy.saturating_sub(1);
        let max_y = (cy + 1).min(height - 1);
        for ny in min_y..=max_y {
            let row_start = ny * width;
            for nx in min_x..=max_x {
                let nidx = row_start + nx;
                if let Some(enc) = board.cell_encirclement.get(&nidx) {
                    if enc.owner_faction_id != 0 && seen_seeds.insert(nidx) {
                        seeds.push((nidx, enc.owner_faction_id));
                    }
                }
            }
        }
    }

    if diplomacy_changed {
        for (&idx, enc) in board.cell_encirclement.iter() {
            if seen_seeds.insert(idx) {
                seeds.push((idx, enc.owner_faction_id));
            }
        }
    } else if !sea_refresh_factions.is_empty() {
        // 参戦同盟国の港へ至る内陸経路が変化した場合も、その同盟港を利用する遠隔の孤立成分を再評価する
        if let Some(index) = beneficiaries {
            let affected: Vec<_> = sea_refresh_factions.iter()
                .filter_map(|id| index.get(id)).collect();
            for group in affected { sea_refresh_factions.extend(group); }
        } else if let Some(sup) = support {
            #[cfg(test)]
            SUPPORT_SCANS.set(SUPPORT_SCANS.get() + sup.len());
            let mut ally_beneficiaries = Vec::new();
            for (&(beneficiary, _enemy), allies) in sup {
                if allies.iter().any(|ally| sea_refresh_factions.contains(ally)) {
                    ally_beneficiaries.push(beneficiary);
                }
            }
            for beneficiary in ally_beneficiaries {
                sea_refresh_factions.insert(beneficiary);
            }
        }
        let owners = board.cell_encirclement.by_owner();
        for fid in sea_refresh_factions {
            if let Some(indices) = owners.get(&fid) {
                for &idx in indices {
                    #[cfg(test)]
                    PROGRESS_READS.with(|n| n.set(n.get() + 1));
                    if seen_seeds.insert(idx) { seeds.push((idx, fid)); }
                }
            }
        }
    }

    plan_supply_from_seeds(board, seeds, overrides, removed_set, wars, support, supply_cut_enabled)
}

/// 外交確定後は盤面反映済み。対象勢力の経過記録を直接起点にし、変更セルを合成しない。
pub(crate) fn plan_supply_after_diplomacy(
    board: &Board,
    affected: Option<&HashSet<u16>>,
    wars: &HashSet<(u16, u16)>,
    support: &SeaSupplySupport,
    supply_cut_enabled: bool,
) -> SupplyTickSyncPlan {
    let seeds = if let Some(ids) = affected {
        let index = board.cell_encirclement.by_owner();
        ids.iter().filter_map(|&fid| index.get(&fid).map(|indices| (fid, indices)))
            .flat_map(|(fid, indices)| indices.iter().map(move |&idx| (idx, fid))).collect()
    } else {
        board.cell_encirclement.iter().map(|(&idx, enc)| (idx, enc.owner_faction_id)).collect()
    };
    plan_supply_from_seeds(
        board, seeds, HashMap::new(), HashSet::new(), wars, Some(support), supply_cut_enabled,
    )
}

fn plan_supply_from_seeds(
    board: &Board,
    seeds: Vec<(usize, u16)>,
    overrides: HashMap<usize, Cell>,
    mut removed_set: HashSet<usize>,
    wars: &HashSet<(u16, u16)>,
    support: Option<&SeaSupplySupport>,
    supply_cut_enabled: bool,
) -> SupplyTickSyncPlan {
    let (width, height) = (board.width, board.height);
    let mut plan = SupplyTickSyncPlan::default();
    if seeds.is_empty() {
        plan.removed = removed_set.into_iter().collect();
        plan.removed.sort_unstable();
        return plan;
    }

    let cell_at = |idx: usize| -> Cell { overrides.get(&idx).copied().unwrap_or(board.cells[idx]) };
    let mut visited_global: HashSet<(usize, u16)> = HashSet::new();
    let mut cached_port_seas: HashMap<u16, HashSet<(u16, u32)>> = HashMap::new();
    let mut transit_memo = AlliedTransitMemo::new();
    let mut topo_opt: Option<Arc<TerrainTopology>> = None;
    let mut upsert_map: HashMap<usize, CellEncirclement> = HashMap::new();

    for (seed_idx, owner) in seeds {
        if !visited_global.insert((seed_idx, owner)) {
            continue;
        }
        let seed_cell = cell_at(seed_idx);
        if !seed_cell.is_land() || seed_cell.faction_id != owner || seed_cell.is_core() {
            if board
                .cell_encirclement
                .get(&seed_idx)
                .is_some_and(|e| e.owner_faction_id == owner)
            {
                removed_set.insert(seed_idx);
            }
            continue;
        }

        let transit_fids = allied_transit_factions(owner, support);
        let mut comp_cells: Vec<usize> = Vec::new();
        let mut comp_enc_cells: Vec<usize> = Vec::new();
        let mut old_enemies = HashSet::new();
        let mut old_blocked = false;
        let mut border_changed = false;
        let mut queue: VecDeque<usize> = VecDeque::new();
        let mut has_core = false;
        let mut blocked_by_non_enemy = false;
        let mut enemy_border_cells: HashSet<usize> = HashSet::new();
        let mut allied_border_cells: Vec<usize> = Vec::new();
        let mut sea_adjacent_cells: Vec<usize> = Vec::new();
        let mut max_ticks = 0u8;

        queue.push_back(seed_idx);
        while let Some(idx) = queue.pop_front() {
            #[cfg(test)]
            SYNC_VISITS.set(SYNC_VISITS.get() + 1);
            comp_cells.push(idx);
            if let Some(enc) = board.cell_encirclement.get(&idx) {
                if enc.owner_faction_id == owner {
                    comp_enc_cells.push(idx);
                    max_ticks = max_ticks.max(enc.ticks);
                }
            }
            let cx = idx % width;
            let cy = idx / width;
            let touches_sea = (cx > 0 && !cell_at(idx - 1).is_land())
                || (cx + 1 < width && !cell_at(idx + 1).is_land())
                || (cy > 0 && !cell_at(idx - width).is_land())
                || (cy + 1 < height && !cell_at(idx + width).is_land());
            if touches_sea {
                sea_adjacent_cells.push(idx);
            }
            let min_x = cx.saturating_sub(1);
            let max_x = (cx + 1).min(width - 1);
            let min_y = cy.saturating_sub(1);
            let max_y = (cy + 1).min(height - 1);
            for ny in min_y..=max_y {
                let row_start = ny * width;
                for nx in min_x..=max_x {
                    if nx == cx && ny == cy {
                        continue;
                    }
                    let nidx = row_start + nx;
                    let nc = cell_at(nidx);
                    // 同じ経過のまま包囲と補給切れが切り替わる場合だけ旧境界も比較する。
                    if supply_cut_enabled && !overrides.is_empty() && nc.faction_id != owner {
                        let old = board.cells[nidx];
                        border_changed |= old.faction_id != nc.faction_id || old.is_land() != nc.is_land();
                        if old.is_land() && old.faction_id != owner && !old_blocked {
                            if old.faction_id != 0 && wars.contains(&war_pair_u16(owner, old.faction_id)) {
                                old_enemies.insert(old.faction_id);
                            } else {
                                old_blocked = true;
                            }
                        }
                    }
                    if !nc.is_land() {
                        continue;
                    }
                    if nc.faction_id == owner {
                        if nc.is_core() {
                            has_core = true;
                        } else if visited_global.insert((nidx, owner)) {
                            queue.push_back(nidx);
                        }
                    } else if nc.faction_id != 0 && wars.contains(&war_pair_u16(owner, nc.faction_id))
                    {
                        enemy_border_cells.insert(nidx);
                    } else {
                        blocked_by_non_enemy = true;
                        if nc.faction_id != 0
                            && transit_fids.is_some_and(|ids| ids.contains(&nc.faction_id))
                        {
                            allied_border_cells.push(nidx);
                        }
                    }
                }
            }
        }

        if max_ticks == 0 && comp_enc_cells.is_empty() {
            continue;
        }

        let mut supplied = has_core;
        let border_enemy_fids: HashSet<u16> = enemy_border_cells
            .iter()
            .map(|&eidx| cell_at(eidx).faction_id)
            .filter(|&fid| fid != 0)
            .collect();
        if !supplied && !sea_adjacent_cells.is_empty() {
            let topo = topo_opt.get_or_insert_with(|| board.get_or_build_terrain_topology());
            if topo.has_sea && topo.sea_region_id.len() == board.cells.len() {
                let mut touched_seas = HashSet::new();
                for idx in sea_adjacent_cells {
                    for_each_adjacent_sea_region(
                        &topo.sea_region_id,
                        width,
                        height,
                        idx % width,
                        idx / width,
                        |sid| {
                            touched_seas.insert(sid);
                        },
                    );
                }
                if !touched_seas.is_empty() {
                    let check_fids = collect_sea_supply_factions(owner, &border_enemy_fids, support);
                    supplied = check_fids.into_iter().any(|fid| {
                        let ports = cached_port_seas.entry(fid).or_insert_with(|| {
                            collect_faction_port_seas_with_overrides(
                                board, fid, &topo.sea_region_id, &overrides,
                            )
                        });
                        touched_seas.iter().any(|&sid| {
                            #[cfg(test)]
                            MANUAL_PORT_CHECKS.with(|n| n.set(n.get() + 1));
                            ports.contains(&(fid, sid))
                        })
                    });
                }
            }
        }
        if !supplied && !allied_border_cells.is_empty() {
            if let Some(tids) = transit_fids {
                let topo = topo_opt.get_or_insert_with(|| board.get_or_build_terrain_topology());
                let sr_opt = (topo.has_sea && topo.sea_region_id.len() == board.cells.len())
                    .then_some(topo.sea_region_id.as_slice());
                supplied = has_allied_land_supply_with_cells_cached(
                    width,
                    height,
                    tids,
                    &allied_border_cells,
                    sr_opt,
                    cell_at,
                    |fid, sid| {
                        let ports = cached_port_seas.entry(fid).or_insert_with(|| {
                            collect_faction_port_seas_with_overrides(
                                board, fid, &topo.sea_region_id, &overrides,
                            )
                        });
                        ports.contains(&(fid, sid))
                    },
                    &mut transit_memo,
                );
            }
        }

        let is_encircled = !blocked_by_non_enemy
            && are_enemies_same_faction_or_alliance(owner, &border_enemy_fids, support);
        if border_changed && !supplied {
            let was_encircled = !old_blocked
                && are_enemies_same_faction_or_alliance(owner, &old_enemies, support);
            plan.classification_changed |= was_encircled != is_encircled;
        }
        if supplied || (!supply_cut_enabled && !is_encircled) {
            for idx in comp_enc_cells {
                removed_set.insert(idx);
                upsert_map.remove(&idx);
            }
        } else if max_ticks > 0 {
            let unified = CellEncirclement {
                owner_faction_id: owner,
                ticks: max_ticks,
            };
            for idx in comp_cells {
                if board.cell_encirclement.get(&idx) != Some(&unified) {
                    removed_set.remove(&idx);
                    upsert_map.insert(idx, unified);
                }
            }
        }
    }

    let mut removed: Vec<usize> = removed_set
        .into_iter()
        .filter(|idx| !upsert_map.contains_key(idx))
        .collect();
    removed.sort_unstable();
    let mut upserts: Vec<(usize, CellEncirclement)> = upsert_map.into_iter().collect();
    upserts.sort_unstable_by_key(|&(idx, _)| idx);
    SupplyTickSyncPlan { removed, upserts, ..plan }
}

impl Board {
    /// `SupplyTickSyncPlan` をインメモリ `cell_encirclement` へ反映し、変更があったかを返す
    pub fn apply_supply_tick_sync_in_place(&mut self, plan: &SupplyTickSyncPlan) -> bool {
        let mut changed = false;
        for &idx in &plan.removed {
            if self.cell_encirclement.remove(&idx).is_some() {
                self.record_encirclement_cleared(idx);
                changed = true;
            }
        }
        if !plan.upserts.is_empty() {
            let upsert_ids: Vec<usize> = plan.upserts.iter().map(|&(idx, _)| idx).collect();
            self.remove_encirclement_cleared_cells(&upsert_ids);
        }
        for &(idx, entry) in &plan.upserts {
            if self.cell_encirclement.insert(idx, entry) != Some(entry) {
                changed = true;
            }
        }
        changed
    }
}

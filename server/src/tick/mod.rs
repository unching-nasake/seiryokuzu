mod assimilation;

#[cfg(test)]
mod tests;

use assimilation::{build_assimilation_context, is_overseas_assimilatable, AssimilationContext};
use crate::board::{
    find_unsupplied_clusters_with_port_seas, should_use_parallel_scan, Board, Cell,
    CellEncirclement, SeaSupplySupport, UnsuppliedClusterKind, MIN_OWNED_DEVELOPMENT,
    PARALLEL_SCAN_ROWS_PER_CHUNK,
};
#[cfg(test)]
use crate::board::{
    ASSIMILATION_REQUIRED_TICKS, DEFAULT_ASSIMILATION_MAX_DISTANCE,
    DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

/// 包囲陥落の勢力ペア別集計（行動ログ・戦争奪取統計・通知用）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncirclementCaptureBatch {
    pub victim_faction_id: u16,
    pub capturing_faction_id: u16,
    pub coords: Vec<[u16; 2]>,
}

/// 補給切れ消滅（空き地化）の勢力別集計（行動ログ用）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupplyCutAbandonBatch {
    pub owner_faction_id: u16,
    pub coords: Vec<[u16; 2]>,
}

/// 毎時00分ターンティックの盤面処理レポート
#[derive(Debug)]
pub struct TickBoardReport {
    /// 状態が変化したセル一覧（クライアント差分通知用）
    pub changed_cells: Vec<(u16, u16, Cell)>,
    /// 勢力ID -> (領土数, 中核ドット数)
    pub faction_stats: HashMap<u16, (u32, u32)>,
    /// 勢力ID -> 1 Tickあたり勢力ポイント産出量
    pub faction_incomes: HashMap<u16, u64>,
    /// 新たに自然中核化へ昇格したドット数
    pub promoted_cores: usize,
    /// 保持期間の満了で消滅した旧中核履歴数
    pub expired_old_cores: usize,
    /// 包囲により敵領土へ陥落したドット数
    pub encircled_captures: usize,
    /// 包囲陥落の勢力ペア別詳細
    pub encirclement_capture_details: Vec<EncirclementCaptureBatch>,
    /// 補給切れにより空き地に戻ったドット数
    pub supply_cut_abandons: usize,
    /// 補給切れ消滅の勢力別詳細
    pub supply_cut_abandon_details: Vec<SupplyCutAbandonBatch>,
    /// cell_encirclement マップが前回から変化したか（DB保存要否）
    pub encirclement_changed: bool,
    /// 包囲陥落・補給切れ消滅の塗りプレイヤー消去によりダーティ化したペインターチャンクID一覧
    pub painter_dirty_cids: Vec<usize>,
    /// 包囲陥落・補給切れ消滅の開発度変更によりダーティ化した開発度チャンクID一覧
    pub development_dirty_cids: Vec<usize>,
}

/// 毎時00分の盤面一括処理を rayon で並列実行する（標準設定）
#[cfg(test)]
pub fn run_board_tick(board: &mut Board) -> TickBoardReport {
    run_board_tick_with_rules(
        board,
        ASSIMILATION_REQUIRED_TICKS,
        DEFAULT_ASSIMILATION_MAX_DISTANCE,
        DEFAULT_OVERSEAS_ASSIMILATION_MAX_DISTANCE,
    )
}

type RowTickResult = (Vec<(u16, u16, Cell)>, usize, usize);

/// 指定行チャンクに対して自然中核化昇格（必要に応じ旧中核TTL減算も）を適用する
fn process_tick_rows_chunk(
    start_y: usize,
    width: usize,
    height: usize,
    chunk: &mut [Cell],
    assimilation_ctx: Option<&AssimilationContext>,
    assimilation_required_ticks: u8,
    expire_old_cores: bool,
) -> RowTickResult {
    let mut local_changes = Vec::new();
    let mut local_promoted = 0usize;
    let mut local_expired = 0usize;

    for (dy, row) in chunk.chunks_mut(width).enumerate() {
        let y = start_y + dy;
        for (x, cell) in row.iter_mut().enumerate().take(width) {
            if !cell.is_land() {
                continue;
            }
            let before = *cell;

            // 1. 旧中核履歴の経過時間更新・消滅判定（step1では決算後まで延期する）
            if expire_old_cores {
                let ttl = cell.old_core_ttl();
                if ttl > 0 {
                    let next_ttl = ttl - 1;
                    cell.set_old_core_ttl(next_ttl);
                    if next_ttl == 0 {
                        cell.old_core_faction = 0;
                        local_expired += 1;
                    }
                }
            }

            // 2. 自然中核化の昇格判定（中核と陸続きで範囲内の占領地、または港＋補給線による海越え沿岸）
            if cell.faction_id != 0 && !cell.is_core() {
                let fid = cell.faction_id;
                let idx = y * width + x;
                // 履歴が消える Tick も待機する。補給線や港の探索には影響させない。
                let can_assimilate = !before.has_old_core_history()
                    && assimilation_ctx.is_some_and(|ctx| {
                        ctx.land_assimilatable[idx]
                            || is_overseas_assimilatable(ctx, width, height, x, y, fid)
                    });
                if can_assimilate {
                    let next_ticks = cell.assimilation_ticks().saturating_add(1);
                    if next_ticks >= assimilation_required_ticks {
                        cell.set_core(true);
                        cell.set_assimilation_ticks(0);
                        cell.old_core_faction = 0;
                        cell.set_old_core_ttl(0);
                        local_promoted += 1;
                    } else {
                        cell.set_assimilation_ticks(next_ticks);
                    }
                } else if cell.assimilation_ticks() != 0 {
                    cell.set_assimilation_ticks(0);
                }
            }

            if *cell != before {
                local_changes.push((x as u16, y as u16, *cell));
            }
        }
    }

    (local_changes, local_promoted, local_expired)
}

/// 旧中核履歴の残りTickを減算し、期限到達した履歴を消去する（決算後に実行する）
pub fn run_board_tick_expire_old_cores(board: &mut Board) -> (Vec<(u16, u16, Cell)>, usize) {
    let width = board.width;
    let height = board.height;
    if width == 0 || height == 0 || board.cells.len() != width * height {
        return (Vec::new(), 0);
    }
    let mut changed = Vec::new();
    let mut expired = 0usize;
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let cell = &mut board.cells[row + x];
            if !cell.is_land() {
                continue;
            }
            let ttl = cell.old_core_ttl();
            if ttl > 0 {
                let next_ttl = ttl - 1;
                cell.set_old_core_ttl(next_ttl);
                if next_ttl == 0 {
                    cell.old_core_faction = 0;
                    expired += 1;
                }
                changed.push((x as u16, y as u16, *cell));
            }
        }
    }
    for &(x, y, _) in &changed {
        board.mark_chunk_dirty(x as usize, y as usize);
    }
    (changed, expired)
}

/// 毎時00分の盤面一括処理を動的ルール設定で実行する（包囲判定なしのテスト用）
#[cfg(test)]
pub fn run_board_tick_with_rules(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
) -> TickBoardReport {
    run_board_tick_with_encirclement(
        board,
        assimilation_required_ticks,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        0,
        &HashSet::new(),
        &HashMap::new(),
    )
}

/// 毎時00分の盤面一括処理を動的ルール設定・包囲ルール込みで実行する（テスト用ラッパー）
#[cfg(test)]
pub fn run_board_tick_with_encirclement(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    encirclement_capture_ticks: u8,
    wars: &HashSet<(u16, u16)>,
    faction_colors: &HashMap<u16, u8>,
) -> TickBoardReport {
    run_board_tick_with_encirclement_and_support(
        board,
        assimilation_required_ticks,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        encirclement_capture_ticks,
        wars,
        faction_colors,
        None,
    )
}

/// 毎時00分の盤面一括処理を実行する（テスト用ラッパー: 補給切れ消滅あり・既定値 0）
#[cfg(test)]
pub fn run_board_tick_with_encirclement_and_support(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    encirclement_capture_ticks: u8,
    wars: &HashSet<(u16, u16)>,
    faction_colors: &HashMap<u16, u8>,
    support: Option<&SeaSupplySupport>,
) -> TickBoardReport {
    run_board_tick_with_supply_rules(
        board,
        assimilation_required_ticks,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        encirclement_capture_ticks,
        0,
        wars,
        faction_colors,
        support,
    )
}

/// 盤面処理 Step1（自然中核化・包囲陥落・補給切れ消滅のみ。旧中核履歴のTTL減算は行わない）
#[allow(clippy::too_many_arguments)]
pub fn run_board_tick_step1(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    encirclement_capture_ticks: u8,
    supply_cut_abandon_ticks: u8,
    wars: &HashSet<(u16, u16)>,
    faction_colors: &HashMap<u16, u8>,
    support: Option<&SeaSupplySupport>,
) -> TickBoardReport {
    run_board_tick_internal(
        board,
        assimilation_required_ticks,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        encirclement_capture_ticks,
        supply_cut_abandon_ticks,
        wars,
        faction_colors,
        support,
        false,
    )
}

/// 毎時00分の盤面一括処理（Step1 + 旧中核履歴減算）を実行する
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn run_board_tick_with_supply_rules(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    encirclement_capture_ticks: u8,
    supply_cut_abandon_ticks: u8,
    wars: &HashSet<(u16, u16)>,
    faction_colors: &HashMap<u16, u8>,
    support: Option<&SeaSupplySupport>,
) -> TickBoardReport {
    run_board_tick_internal(
        board,
        assimilation_required_ticks,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        encirclement_capture_ticks,
        supply_cut_abandon_ticks,
        wars,
        faction_colors,
        support,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_board_tick_internal(
    board: &mut Board,
    assimilation_required_ticks: u8,
    assimilation_max_distance: u16,
    overseas_assimilation_max_distance: u16,
    encirclement_capture_ticks: u8,
    supply_cut_abandon_ticks: u8,
    wars: &HashSet<(u16, u16)>,
    faction_colors: &HashMap<u16, u8>,
    support: Option<&SeaSupplySupport>,
    expire_old_cores: bool,
) -> TickBoardReport {
    let width = board.width;
    let height = board.height;
    if width == 0 || height == 0 || board.cells.len() != width * height {
        return TickBoardReport {
            changed_cells: Vec::new(),
            faction_stats: HashMap::new(),
            faction_incomes: HashMap::new(),
            promoted_cores: 0,
            expired_old_cores: 0,
            encircled_captures: 0,
            encirclement_capture_details: Vec::new(),
            supply_cut_abandons: 0,
            supply_cut_abandon_details: Vec::new(),
            encirclement_changed: false,
            painter_dirty_cids: Vec::new(),
            development_dirty_cids: Vec::new(),
        };
    }

    let cached_topology = board.cached_terrain_topology();
    let (assimilation_ctx, newly_built_topology) = match build_assimilation_context(
        &board.cells,
        width,
        height,
        assimilation_max_distance,
        overseas_assimilation_max_distance,
        cached_topology.as_ref(),
    ) {
        Some((ctx, new_topo)) => (Some(ctx), new_topo),
        None => (None, None),
    };
    if let Some(topo) = newly_built_topology {
        board.set_terrain_topology(topo);
    }

    let (mut changed_cells, promoted_cores, expired_old_cores) =
        if should_use_parallel_scan(board.cells.len()) {
            let rows_per_chunk = PARALLEL_SCAN_ROWS_PER_CHUNK;
            let chunk_len = width * rows_per_chunk;
            let row_results: Vec<RowTickResult> = board
                .cells
                .par_chunks_mut(chunk_len)
                .enumerate()
                .map(|(chunk_idx, chunk)| {
                    process_tick_rows_chunk(
                        chunk_idx * rows_per_chunk,
                        width,
                        height,
                        chunk,
                        assimilation_ctx.as_ref(),
                        assimilation_required_ticks,
                        expire_old_cores,
                    )
                })
                .collect();

            let total_changes: usize = row_results.iter().map(|(c, _, _)| c.len()).sum();
            let mut changed_cells = Vec::with_capacity(total_changes);
            let mut promoted_cores = 0usize;
            let mut expired_old_cores = 0usize;
            for (changes, promoted, expired) in row_results {
                promoted_cores += promoted;
                expired_old_cores += expired;
                for &(x, y, _) in &changes {
                    board.mark_chunk_dirty(x as usize, y as usize);
                }
                changed_cells.extend(changes);
            }
            (changed_cells, promoted_cores, expired_old_cores)
        } else {
            let (changes, promoted, expired) = process_tick_rows_chunk(
                0,
                width,
                height,
                &mut board.cells,
                assimilation_ctx.as_ref(),
                assimilation_required_ticks,
                expire_old_cores,
            );
            for &(x, y, _) in &changes {
                board.mark_chunk_dirty(x as usize, y as usize);
            }
            (changes, promoted, expired)
        };

    // 2.5. 包囲・補給切れクラスタの共通経過カウント更新および陥落／空き地化処理（自然中核化の直後に評価）
    let mut encircled_captures = 0usize;
    let mut encirclement_capture_details: Vec<EncirclementCaptureBatch> = Vec::new();
    let mut supply_cut_abandons = 0usize;
    let mut supply_cut_abandon_details: Vec<SupplyCutAbandonBatch> = Vec::new();
    let encirclement_changed;
    let mut painter_dirty_cids: Vec<usize> = Vec::new();
    let mut development_dirty_cids: Vec<usize> = Vec::new();
    let track_supply_cut = supply_cut_abandon_ticks > 0;
    if encirclement_capture_ticks == 0 && !track_supply_cut {
        encirclement_changed = !board.cell_encirclement.is_empty();
        board.cell_encirclement.clear();
    } else if !track_supply_cut && wars.is_empty() {
        encirclement_changed = !board.cell_encirclement.is_empty();
        board.cell_encirclement.clear();
    } else {
        let topology = board.get_or_build_terrain_topology();
        // 自然中核化で新中核が誕生していない Tick では構築済みの発進港海域を再利用し全盤面 BFS を省く
        let precomputed_port_seas = if promoted_cores == 0 {
            assimilation_ctx
                .as_ref()
                .map(|ctx| &ctx.faction_port_seas)
        } else {
            None
        };
        let clusters = find_unsupplied_clusters_with_port_seas(
            &board.cells,
            width,
            height,
            &topology,
            wars,
            precomputed_port_seas,
            support,
            track_supply_cut,
        );
        let mut next_encirclement: HashMap<usize, CellEncirclement> = HashMap::new();
        let mut capture_by_pair: HashMap<(u16, u16), Vec<[u16; 2]>> = HashMap::new();
        let mut abandon_by_owner: HashMap<u16, Vec<[u16; 2]>> = HashMap::new();
        let mut supply_diffs: Vec<(u16, u16, Cell)> = Vec::new();

        for cluster in clusters {
            let owner = cluster.owner_faction_id;
            // 孤立領域内の最大経過Tickを引き継いで+1する
            let max_prev_ticks = cluster
                .cells
                .iter()
                .filter_map(|&idx| {
                    board
                        .cell_encirclement
                        .get(&idx)
                        .filter(|e| e.owner_faction_id == owner)
                        .map(|e| e.ticks)
                })
                .max()
                .unwrap_or(0);
            let next_ticks = max_prev_ticks.saturating_add(1);

            match cluster.kind {
                UnsuppliedClusterKind::Encircled {
                    capturing_faction_id: capturer,
                } => {
                    if encirclement_capture_ticks == 0 {
                        // 包囲陥落が無効なら補給切れ消滅で空き地にはせず、カウントのみ保持する
                        for idx in cluster.cells {
                            if max_prev_ticks > 0 {
                                next_encirclement.insert(
                                    idx,
                                    CellEncirclement {
                                        owner_faction_id: owner,
                                        ticks: max_prev_ticks,
                                    },
                                );
                            }
                        }
                        continue;
                    }
                    let capturer_color = faction_colors.get(&capturer).copied().unwrap_or(0);
                    for idx in cluster.cells {
                        if next_ticks >= encirclement_capture_ticks {
                            let x = idx % width;
                            let y = idx / width;
                            let cell = &mut board.cells[idx];
                            cell.faction_id = capturer;
                            cell.color_id = capturer_color;
                            cell.layers = 1;
                            cell.set_assimilation_ticks(0);
                            if cell.old_core_faction == capturer && cell.old_core_ttl() > 0 {
                                cell.set_core(true);
                                cell.old_core_faction = 0;
                                cell.set_old_core_ttl(0);
                            } else {
                                cell.set_core(false);
                            }
                            let updated_cell = *cell;
                            board.mark_chunk_dirty(x, y);
                            board.set_painter_in_place(x, y, 0);
                            board.set_development_in_place(x, y, MIN_OWNED_DEVELOPMENT);
                            supply_diffs.push((x as u16, y as u16, updated_cell));
                            capture_by_pair
                                .entry((owner, capturer))
                                .or_default()
                                .push([x as u16, y as u16]);
                            encircled_captures += 1;
                        } else {
                            next_encirclement.insert(
                                idx,
                                CellEncirclement {
                                    owner_faction_id: owner,
                                    ticks: next_ticks,
                                },
                            );
                        }
                    }
                }
                UnsuppliedClusterKind::SupplyCut => {
                    if !track_supply_cut {
                        continue;
                    }
                    for idx in cluster.cells {
                        if next_ticks >= supply_cut_abandon_ticks {
                            let x = idx % width;
                            let y = idx / width;
                            let cell = &mut board.cells[idx];
                            // 旧中核履歴 (old_core_faction / old_core_ttl) は元の期限まで維持する
                            cell.faction_id = 0;
                            cell.color_id = 0;
                            cell.layers = 0;
                            cell.set_core(false);
                            cell.set_assimilation_ticks(0);
                            let updated_cell = *cell;
                            board.mark_chunk_dirty(x, y);
                            board.set_painter_in_place(x, y, 0);
                            board.set_development_in_place(x, y, 0);
                            supply_diffs.push((x as u16, y as u16, updated_cell));
                            abandon_by_owner
                                .entry(owner)
                                .or_default()
                                .push([x as u16, y as u16]);
                            supply_cut_abandons += 1;
                        } else {
                            next_encirclement.insert(
                                idx,
                                CellEncirclement {
                                    owner_faction_id: owner,
                                    ticks: next_ticks,
                                },
                            );
                        }
                    }
                }
            }
        }

        encirclement_changed = board.cell_encirclement != next_encirclement;
        board.cell_encirclement = next_encirclement;
        if !supply_diffs.is_empty() {
            if changed_cells.is_empty() {
                changed_cells = supply_diffs;
            } else {
                let mut dedup: HashMap<(u16, u16), Cell> =
                    HashMap::with_capacity(changed_cells.len() + supply_diffs.len());
                for (x, y, cell) in changed_cells {
                    dedup.insert((x, y), cell);
                }
                for (x, y, cell) in supply_diffs {
                    dedup.insert((x, y), cell);
                }
                changed_cells = dedup
                    .into_iter()
                    .map(|((x, y), cell)| (x, y, cell))
                    .collect();
            }
            painter_dirty_cids = board.take_painter_dirty_chunks();
            development_dirty_cids = board.take_development_dirty_chunks();
        }
        if !capture_by_pair.is_empty() {
            let mut details: Vec<EncirclementCaptureBatch> = capture_by_pair
                .into_iter()
                .map(|((victim_faction_id, capturing_faction_id), mut coords)| {
                    coords.sort_unstable();
                    EncirclementCaptureBatch {
                        victim_faction_id,
                        capturing_faction_id,
                        coords,
                    }
                })
                .collect();
            details.sort_unstable_by_key(|b| (b.capturing_faction_id, b.victim_faction_id));
            encirclement_capture_details = details;
        }
        if !abandon_by_owner.is_empty() {
            let mut details: Vec<SupplyCutAbandonBatch> = abandon_by_owner
                .into_iter()
                .map(|(owner_faction_id, mut coords)| {
                    coords.sort_unstable();
                    SupplyCutAbandonBatch {
                        owner_faction_id,
                        coords,
                    }
                })
                .collect();
            details.sort_unstable_by_key(|b| b.owner_faction_id);
            supply_cut_abandon_details = details;
        }
    }

    // 3. 勢力別の領土数・中核ドット数・Tick 勢力ポイント産出量を1パスで集計
    let (faction_stats, faction_incomes) =
        collect_faction_stats_and_income(&board.cells, &board.cell_development, width);

    TickBoardReport {
        changed_cells,
        faction_stats,
        faction_incomes,
        promoted_cores,
        expired_old_cores,
        encircled_captures,
        encirclement_capture_details,
        supply_cut_abandons,
        supply_cut_abandon_details,
        encirclement_changed,
        painter_dirty_cids,
        development_dirty_cids,
    }
}

/// 盤面セル配列と開発度配列から勢力別の (領土数, 中核ドット数) と Tick ポイント産出量を 1 パスで集計する
pub fn collect_faction_stats_and_income(
    cells: &[Cell],
    development: &[u8],
    size: usize,
) -> (HashMap<u16, (u32, u32)>, HashMap<u16, u64>) {
    if !should_use_parallel_scan(cells.len()) {
        let mut stats: HashMap<u16, (u32, u32)> = HashMap::new();
        let mut incomes: HashMap<u16, u64> = HashMap::new();
        for (cell, &dev) in cells.iter().zip(development.iter()) {
            if cell.is_land() && cell.faction_id != 0 {
                let entry = stats.entry(cell.faction_id).or_insert((0, 0));
                entry.0 += 1;
                let is_core = cell.is_core();
                if is_core {
                    entry.1 += 1;
                }
                *incomes.entry(cell.faction_id).or_insert(0) +=
                    crate::board::cell_settlement_income(
                        is_core,
                        dev,
                        crate::board::DEFAULT_DEV1_CORE_POINT_INCOME,
                    );
            }
        }
        return (stats, incomes);
    }
    let chunk_len = size.max(1) * PARALLEL_SCAN_ROWS_PER_CHUNK;
    cells
        .par_chunks(chunk_len)
        .zip(development.par_chunks(chunk_len))
        .fold(
            || (HashMap::<u16, (u32, u32)>::new(), HashMap::<u16, u64>::new()),
            |(mut stats, mut incomes), (cell_chunk, dev_chunk)| {
                for (cell, &dev) in cell_chunk.iter().zip(dev_chunk.iter()) {
                    if cell.is_land() && cell.faction_id != 0 {
                        let entry = stats.entry(cell.faction_id).or_insert((0, 0));
                        entry.0 += 1;
                        let is_core = cell.is_core();
                        if is_core {
                            entry.1 += 1;
                        }
                        *incomes.entry(cell.faction_id).or_insert(0) +=
                            crate::board::cell_settlement_income(
                                is_core,
                                dev,
                                crate::board::DEFAULT_DEV1_CORE_POINT_INCOME,
                            );
                    }
                }
                (stats, incomes)
            },
        )
        .reduce(
            || (HashMap::new(), HashMap::new()),
            |(mut sa, mut ia), (sb, ib)| {
                for (fid, (terr, core)) in sb {
                    let entry = sa.entry(fid).or_insert((0, 0));
                    entry.0 += terr;
                    entry.1 += core;
                }
                for (fid, inc) in ib {
                    *ia.entry(fid).or_insert(0) += inc;
                }
                (sa, ia)
            },
        )
}

/// 盤面セル配列から勢力別の (領土数, 中核ドット数) を集計する（閾値以上かつ複数スレッド時は並列リダクション）
pub fn collect_faction_stats(cells: &[Cell], size: usize) -> HashMap<u16, (u32, u32)> {
    if !should_use_parallel_scan(cells.len()) {
        let mut stats: HashMap<u16, (u32, u32)> = HashMap::new();
        for cell in cells {
            if cell.is_land() && cell.faction_id != 0 {
                let entry = stats.entry(cell.faction_id).or_insert((0, 0));
                entry.0 += 1;
                if cell.is_core() {
                    entry.1 += 1;
                }
            }
        }
        return stats;
    }
    let chunk_len = size.max(1) * PARALLEL_SCAN_ROWS_PER_CHUNK;
    cells
        .par_chunks(chunk_len)
        .fold(HashMap::<u16, (u32, u32)>::new, |mut acc, chunk| {
            for cell in chunk {
                if cell.is_land() && cell.faction_id != 0 {
                    let entry = acc.entry(cell.faction_id).or_insert((0, 0));
                    entry.0 += 1;
                    if cell.is_core() {
                        entry.1 += 1;
                    }
                }
            }
            acc
        })
        .reduce(HashMap::new, |mut a, b| {
            for (fid, (terr, core)) in b {
                let entry = a.entry(fid).or_insert((0, 0));
                entry.0 += terr;
                entry.1 += core;
            }
            a
        })
}

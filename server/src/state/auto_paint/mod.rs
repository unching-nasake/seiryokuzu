use super::*;
use rayon::prelude::*;

/// 1ティック・1ユーザーあたりの AP=0/指定色 自動塗り色合わせ上限セル数
pub(crate) const MAX_AUTO_RECOLOR_PER_TICK: usize = 200;

/// 重複除去・上限付きで範囲ハイライト用のセル座標と実際の奪取総数を収集するヘルパー
#[derive(Default)]
struct BoundedCellCollector {
    cells: Vec<[u16; 2]>,
    seen: HashSet<(u16, u16)>,
    total_count: usize,
}

impl BoundedCellCollector {
    fn push(&mut self, x: usize, y: usize) {
        let (Ok(xu), Ok(yu)) = (u16::try_from(x), u16::try_from(y)) else {
            return;
        };
        if self.cells.len() < MAX_LOG_HIGHLIGHT_CELLS {
            if self.seen.insert((xu, yu)) {
                self.cells.push([xu, yu]);
                self.total_count += 1;
            }
        } else if !self.seen.contains(&(xu, yu)) {
            self.total_count += 1;
        }
    }
}

/// 敵領土・敵中核の奪取統計とログ用・侵略通知用ハイライト座標を記録する
fn record_auto_paint_enemy_capture(
    eval: &crate::board::EvaluatedAction,
    attacker_fid: u16,
    tx: usize,
    ty: usize,
    war_captures: &mut BTreeMap<(u16, u16), i64>,
    enemy_captured_collectors: &mut BTreeMap<(u16, u16), BoundedCellCollector>,
    captured_enemy_cells: &mut HashMap<(u16, u16), BoundedCellCollector>,
) {
    if !matches!(
        eval.kind,
        crate::board::ActionKind::CaptureEnemyNormal | crate::board::ActionKind::CaptureEnemyCore
    ) || eval.target_faction == 0
        || eval.target_faction == attacker_fid
    {
        return;
    }
    // 同じ相手からでも自国と同盟国が別々に取得するため、戦績とログを同じ組で集計する。
    let pair = (attacker_fid, eval.target_faction);
    *war_captures.entry(pair).or_default() += 1;
    enemy_captured_collectors.entry(pair).or_default().push(tx, ty);
    captured_enemy_cells
        .entry((eval.target_faction, attacker_fid))
        .or_default()
        .push(tx, ty);
}

/// 前回時間打ち切りで見送られたユーザーを識別子の出現順で先頭へ安定移動し、残りの相対順序を保つ
fn prioritize_deferred_users<T>(
    users: &mut Vec<T>,
    deferred_ids: &[i64],
    get_uid: impl Fn(&T) -> i64,
) {
    if deferred_ids.is_empty() || users.len() <= 1 {
        return;
    }
    let mut rank_by_uid: HashMap<i64, usize> = HashMap::with_capacity(deferred_ids.len());
    for (idx, &uid) in deferred_ids.iter().enumerate() {
        rank_by_uid.entry(uid).or_insert(idx);
    }
    let mut deferred_buckets: Vec<(usize, T)> = Vec::new();
    let mut rest: Vec<T> = Vec::with_capacity(users.len());
    for u in users.drain(..) {
        if let Some(&rank) = rank_by_uid.get(&get_uid(&u)) {
            deferred_buckets.push((rank, u));
        } else {
            rest.push(u);
        }
    }
    deferred_buckets.sort_by_key(|(rank, _)| *rank);
    users.extend(deferred_buckets.into_iter().map(|(_, u)| u));
    users.extend(rest);
}

/// 自動塗りのユーザー別更新・行動ログ記録用サマリ
pub(super) struct AutoPaintUserUpdate {
    pub(super) uid: i64,
    pub(super) username: String,
    pub(super) faction_id: i64,
    pub(super) used_ap: i64,
    pub(super) painted: usize,
    pub(super) reinforced: usize,
    pub(super) recolored: usize,
    pub(super) war_captures: BTreeMap<(u16, u16), i64>,
    pub(super) painted_cells: Vec<[u16; 2]>,
    pub(super) recolored_cells: Vec<[u16; 2]>,
    pub(super) enemy_captured_cells: BTreeMap<(u16, u16), Vec<[u16; 2]>>,
}

/// 自動塗りシミュレーション結果（DB・盤面反映前）
pub(super) struct AutoPaintSimulation {
    pub(super) stats_changed: bool,
    pub(super) updated_cells: Vec<crate::board::Cell>,
    pub(super) updated_painters: Vec<u32>,
    pub(super) updated_development: Vec<u8>,
    pub(super) updated_encirclement: Option<HashMap<usize, crate::board::CellEncirclement>>,
    pub(super) painter_dirty_cids: Vec<usize>,
    pub(super) development_dirty_cids: Vec<usize>,
    pub(super) changed_cells: Vec<(u16, u16, crate::board::Cell)>,
    pub(super) user_updates: Vec<AutoPaintUserUpdate>,
    pub(super) core_increments: HashMap<i64, i64>,
    pub(super) painted_factions: HashSet<i64>,
    pub(super) captured_enemy_cells: HashMap<(u16, u16), (Vec<[u16; 2]>, usize)>,
    pub(super) extinct_factions: Vec<(u16, u16, &'static str)>,
    pub(super) deferred_user_ids: Vec<i64>,
}

impl AutoPaintSimulation {
    /// 変更なしの空シミュレーション結果を生成する
    pub(super) fn empty(
        updated_cells: Vec<crate::board::Cell>,
        updated_painters: Vec<u32>,
    ) -> Self {
        let len = updated_cells.len();
        Self::empty_with_development(updated_cells, updated_painters, vec![0u8; len])
    }

    pub(super) fn empty_with_development(
        updated_cells: Vec<crate::board::Cell>,
        updated_painters: Vec<u32>,
        updated_development: Vec<u8>,
    ) -> Self {
        Self {
            stats_changed: false,
            updated_cells,
            updated_painters,
            updated_development,
            updated_encirclement: None,
            painter_dirty_cids: Vec::new(),
            development_dirty_cids: Vec::new(),
            changed_cells: Vec::new(),
            user_updates: Vec::new(),
            core_increments: HashMap::new(),
            painted_factions: HashSet::new(),
            captured_enemy_cells: HashMap::new(),
            extinct_factions: Vec::new(),
            deferred_user_ids: Vec::new(),
        }
    }
}

pub(super) const AUTO_PAINT_DIRS_8: [(isize, isize); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

/// 同一優先度内で 8 近傍の自勢力隣接数（0〜8）に応じた重み（adj=0 は領土0シード用）
pub(super) const AUTO_PAINT_ADJ_WEIGHTS: [u64; 9] = [1, 1, 4, 9, 16, 25, 36, 49, 64];

/// 自動塗りの層数別バケット配列長（0..=MAX_LAYERS_LIMIT のインデックスを安全に保持）
pub(super) const AUTO_PAINT_LAYER_BUCKETS: usize = crate::board::MAX_LAYERS_LIMIT as usize + 1;


mod candidates;
mod commit;
mod defense;
mod mode_all;
mod mode_targeted;
mod preprocess;
mod sim_context;
mod simulate;

#[cfg(test)]
pub(super) use candidates::{FactionCandidates, TieredCandidates};
pub(super) use commit::{apply_auto_paint_war_captures_in_tx, record_auto_paint_logs_tx};
#[cfg(test)]
use preprocess::preprocess_auto_paint_board;
#[cfg(test)]
pub(super) use preprocess::CoreProximityMask;
#[cfg(test)]
pub(super) use sim_context::is_local_simple_point_for_faction;

#[cfg(test)]
mod deferred_rotation_tests {
    use super::prioritize_deferred_users;

    #[test]
    fn prioritize_deferred_users_moves_deferred_to_front_in_order_and_ignores_stale_or_dups() {
        let mut users = vec![10_i64, 20, 30, 40, 50];
        // 40 と 20 が繰越対象、999 は既に削除済み、20 は重複指定
        prioritize_deferred_users(&mut users, &[40, 999, 20, 40], |&uid| uid);
        assert_eq!(users, vec![40, 20, 10, 30, 50]);
    }

    #[test]
    fn prioritize_deferred_users_keeps_order_when_deferred_is_empty() {
        let mut users = vec![1_i64, 2, 3];
        prioritize_deferred_users(&mut users, &[], |&uid| uid);
        assert_eq!(users, vec![1, 2, 3]);
    }

    #[test]
    fn auto_paint_preprocess_parallel_matches_serial() {
        use super::preprocess_auto_paint_board;
        use crate::board::{Board, CostConfig};
        use crate::db::war_pair;
        use std::collections::HashSet;

        let size = 500;
        let mut terrain = vec![1u8; size * size];
        // 一部を海にして境界・海マス混在を作る
        for y in 200..220 {
            for x in 0..size {
                terrain[y * size + x] = 0;
            }
        }
        let mut board = Board::from_terrain(size, size, &terrain);

        // 勢力1, 2（全体モード＋戦争中）、勢力3（指定モードのみ）、勢力4（自動塗り非参加の敵勢力）
        // 中核・中核連結領土・非中核飛び地・重ね塗り対象（layers=0..3, max_layers=3）を配置
        for y in 10..60 {
            for x in 10..60 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = ((x + y) % 4) as u8;
                if x == 10 && y == 10 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        // 勢力1の飛び地（非中核連結）
        for y in 80..95 {
            for x in 80..95 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
            }
        }
        // 勢力2（勢力1に隣接させ、戦争中敵地候補も含める）
        for y in 10..60 {
            for x in 60..110 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = (x % 3) as u8;
                if x == 100 && y == 30 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        // 勢力3（Targeted のみ）
        for y in 260..300 {
            for x in 260..300 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 3;
                board.cells[idx].layers = 1;
                if x == 260 && y == 260 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        // 勢力4（自動塗り非参加・勢力2と非交戦、勢力1と交戦）
        for y in 10..30 {
            for x in 5..10 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 4;
                board.cells[idx].layers = 1;
            }
        }

        let active_auto_paint: HashSet<u16> = [1, 2, 3].into_iter().collect();
        let active_all: HashSet<u16> = [1, 2].into_iter().collect();
        let wars: HashSet<(i64, i64)> = [war_pair(1, 2), war_pair(1, 4)].into_iter().collect();
        let cost_cfg = CostConfig::default();

        let serial = preprocess_auto_paint_board(
            &board,
            &active_auto_paint,
            &active_all,
            &wars,
            &cost_cfg,
            false,
        );
        let parallel = preprocess_auto_paint_board(
            &board,
            &active_auto_paint,
            &active_all,
            &wars,
            &cost_cfg,
            true,
        );

        assert_eq!(parallel.factions_with_territory, serial.factions_with_territory);
        assert_eq!(parallel.territory_counts, serial.territory_counts);
        assert_eq!(parallel.core_counts, serial.core_counts);
        assert_eq!(parallel.owned_cells_by_faction, serial.owned_cells_by_faction);
        assert_eq!(parallel.is_core_connected, serial.is_core_connected);
        assert_eq!(parallel.candidates_by_faction, serial.candidates_by_faction);
    }

    #[test]
    fn auto_paint_preprocess_parallel_matches_serial_with_diagonal_enclaves_and_borders() {
        use super::preprocess_auto_paint_board;
        use crate::board::{Board, CostConfig};
        use crate::db::war_pair;
        use std::collections::HashSet;

        let size = 500;
        let terrain = vec![1u8; size * size];
        let mut board = Board::from_terrain(size, size, &terrain);

        // 勢力1: 左上 (0..15, 0..15) に中核、右下 (485..500, 485..500) に飛び地（バウンディングボックスが盤面全体になる）
        for y in 0..15 {
            for x in 0..15 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                if x == 0 && y == 0 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        for y in 485..500 {
            for x in 485..500 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 2;
            }
        }

        // 勢力1と勢力2が市松・隣接国境で入り組む領域
        for y in 200..260 {
            for x in 200..260 {
                let idx = board.idx(x, y);
                let fid = if (x + y) % 2 == 0 { 1 } else { 2 };
                board.cells[idx].faction_id = fid;
                board.cells[idx].layers = 1;
                if x == 230 && y == 230 {
                    board.cells[idx].set_core(true);
                }
                if x == 231 && y == 230 {
                    board.cells[idx].set_core(true);
                }
            }
        }

        let active_auto_paint: HashSet<u16> = [1, 2].into_iter().collect();
        let active_all: HashSet<u16> = [1, 2].into_iter().collect();
        let wars: HashSet<(i64, i64)> = [war_pair(1, 2)].into_iter().collect();
        let cost_cfg = CostConfig::default();

        let serial = preprocess_auto_paint_board(
            &board,
            &active_auto_paint,
            &active_all,
            &wars,
            &cost_cfg,
            false,
        );
        let parallel = preprocess_auto_paint_board(
            &board,
            &active_auto_paint,
            &active_all,
            &wars,
            &cost_cfg,
            true,
        );

        assert_eq!(parallel.factions_with_territory, serial.factions_with_territory);
        assert_eq!(parallel.territory_counts, serial.territory_counts);
        assert_eq!(parallel.core_counts, serial.core_counts);
        assert_eq!(parallel.owned_cells_by_faction, serial.owned_cells_by_faction);
        assert_eq!(parallel.is_core_connected, serial.is_core_connected);
        assert_eq!(parallel.candidates_by_faction, serial.candidates_by_faction);
    }

    #[test]
    fn core_proximity_mask_matches_board_distance_for_multiple_cores() {
        use super::preprocess::CoreProximityMask;
        use crate::board::Board;

        let sz = 50usize;
        let mut terrain = vec![1u8; sz * sz];
        // 海を挟んでもチェビシェフ距離判定は一致することを確認
        for y in 12..18 {
            for x in 0..sz {
                terrain[y * sz + x] = 0;
            }
        }
        let mut board = Board::from_terrain(sz, sz, &terrain);
        let empty_mask = CoreProximityMask::build(sz, sz, &[], 3);
        assert!(empty_mask.is_within(0, 0));

        let cores = vec![(5, 5), (25, 22), (49, 49)];
        for &(cx, cy) in &cores {
            let idx = board.idx(cx, cy);
            board.cells[idx].faction_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
            board.mark_chunk_dirty(cx, cy);
        }
        for threshold in [0usize, 1, 5, 10] {
            let mask = CoreProximityMask::build(sz, sz, &cores, threshold);
            for y in 0..sz {
                for x in 0..sz {
                    assert_eq!(
                        mask.is_within(x, y),
                        board.is_within_core_distance(x, y, 1, threshold),
                        "threshold={} coord=({},{}) で一致するべきです",
                        threshold,
                        x,
                        y
                    );
                }
            }
        }
    }

    #[test]
    fn bounded_cell_collector_caps_cells_and_tracks_total_count_past_limit() {
        use super::{BoundedCellCollector, MAX_LOG_HIGHLIGHT_CELLS};

        let mut collector = BoundedCellCollector::default();
        for i in 0..620usize {
            collector.push(i % 100, i / 100);
        }
        // 上限内の重複座標は total_count に二重計上されない
        collector.push(0, 0);
        assert_eq!(collector.cells.len(), MAX_LOG_HIGHLIGHT_CELLS);
        assert_eq!(collector.total_count, 620);
    }

    #[test]
    fn auto_paint_preprocess_handles_rectangular_board() {
        use super::preprocess::preprocess_auto_paint_board;
        use crate::board::{Board, CostConfig};
        use std::collections::HashSet;

        let (w, h) = (100usize, 50usize);
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        let c1 = board.idx(80, 20);
        board.cells[c1].faction_id = 1;
        board.cells[c1].layers = 1;
        board.cells[c1].set_core(true);
        let c2 = board.idx(81, 20);
        board.cells[c2].faction_id = 2;
        board.cells[c2].layers = 1;
        board.cells[c2].set_core(true);

        let active: HashSet<u16> = [1u16, 2u16].into_iter().collect();
        let wars = HashSet::new();
        let cost_cfg = CostConfig::default();
        let res_ser = preprocess_auto_paint_board(&board, &active, &active, &wars, &cost_cfg, false);
        let res_par = preprocess_auto_paint_board(&board, &active, &active, &wars, &cost_cfg, true);
        assert_eq!(res_ser.core_counts.get(&1), Some(&1));
        assert_eq!(res_ser.core_counts.get(&2), Some(&1));
        assert_eq!(res_ser.core_counts, res_par.core_counts);
        assert_eq!(res_ser.territory_counts, res_par.territory_counts);
        assert!(res_ser.candidates_by_faction.contains_key(&1));
        assert!(res_par.candidates_by_faction.contains_key(&1));
    }
}

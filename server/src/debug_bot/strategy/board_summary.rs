use crate::board::Board;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// デバッグ Bot が部分割譲候補として返す隣接辺境（非中核）スパン
#[derive(Clone, Debug, Serialize)]
pub struct CessionBorderHint {
    pub from_fid: u16,
    pub to_fid: u16,
    pub spans: Vec<[u16; 3]>,
}


/// 1 パスの盤面走査で構築する勢力別軽量サマリ
#[derive(Default, Debug)]
pub(crate) struct BoardSummary {
    pub width: usize,
    pub height: usize,
    pub territory: HashMap<u16, usize>,
    pub cores: HashMap<u16, Vec<(u16, u16)>>,
    /// 盤面上で隣接している勢力ペア（双方向で登録）
    pub adjacent_factions: HashMap<u16, BTreeSet<u16>>,
    /// 未占領の陸地に隣接している勢力集合
    pub has_unclaimed_neighbor: HashSet<u16>,
    /// 中核セルを含む4近傍連結クラスタが、未占領の陸地に隣接している勢力集合
    pub has_core_cluster_unclaimed_neighbor: HashSet<u16>,
    /// 自国中核の近傍（4近傍）に敵領土がある勢力集合
    pub core_threatened_by: HashMap<u16, BTreeSet<u16>>,
    /// 非中核の隣接辺境セル（最大12マス）
    pub border_non_core_cells: BTreeMap<(u16, u16), Vec<(u16, u16)>>,
    /// 建国候補として利用する未占領かつ旧中核履歴のない陸地サンプル（最大8マス）
    pub unclaimed_land_samples: Vec<(u16, u16)>,
}

impl BoardSummary {
    /// 盤面全体を 1 パス O(W*H) で走査し、勢力ごとの領土・中核・隣接勢力・中核脅威を抽出する。
    pub(crate) fn from_board(board: &Board) -> Self {
        let width = board.width;
        let height = board.height;
        let mut summary = Self {
            width,
            height,
            ..Default::default()
        };
        let mut fallback_unclaimed: Vec<(u16, u16)> = Vec::new();
        let cells = &board.cells;
        for y in 0..height {
            let row_off = y * width;
            for x in 0..width {
                let cell = cells[row_off + x];
                if !cell.is_land() {
                    continue;
                }
                let fid = cell.faction_id;
                if fid == 0 {
                    if !cell.has_old_core_history() {
                        let pt = (x as u16, y as u16);
                        if summary.unclaimed_land_samples.len() < 8 && (x + y * 31) % 7 == 0 {
                            summary.unclaimed_land_samples.push(pt);
                        } else if fallback_unclaimed.len() < 8 {
                            fallback_unclaimed.push(pt);
                        }
                    }
                    continue;
                }
                *summary.territory.entry(fid).or_default() += 1;
                let is_core = cell.is_core();
                if is_core {
                    summary
                        .cores
                        .entry(fid)
                        .or_default()
                        .push((x as u16, y as u16));
                }
                // 4近傍の他勢力を隣接として記録（右・下だけでも双方向登録で十分だが、中核脅威は全4方向見る）
                let neighbors = [
                    (x.wrapping_sub(1), y, x > 0),
                    (x + 1, y, x + 1 < width),
                    (x, y.wrapping_sub(1), y > 0),
                    (x, y + 1, y + 1 < height),
                ];
                for (nx, ny, ok) in neighbors {
                    if !ok {
                        continue;
                    }
                    let ncell = cells[ny * width + nx];
                    if !ncell.is_land() {
                        continue;
                    }
                    let nfid = ncell.faction_id;
                    if nfid == 0 {
                        summary.has_unclaimed_neighbor.insert(fid);
                        continue;
                    }
                    if nfid == fid {
                        continue;
                    }
                    summary.adjacent_factions.entry(fid).or_default().insert(nfid);
                    if is_core {
                        summary.core_threatened_by.entry(fid).or_default().insert(nfid);
                    } else {
                        let entry = summary.border_non_core_cells.entry((fid, nfid)).or_default();
                        if entry.len() < 12 {
                            let pt = (x as u16, y as u16);
                            if entry.last() != Some(&pt) {
                                entry.push(pt);
                            }
                        }
                    }
                }
            }
        }
        if summary.unclaimed_land_samples.len() < 8 {
            for pt in fallback_unclaimed {
                if summary.unclaimed_land_samples.len() >= 8 {
                    break;
                }
                summary.unclaimed_land_samples.push(pt);
            }
        }
        // 未占領地に隣接している勢力のみ、中核セルを起点に4近傍BFSで
        // 「中核を含むクラスタの隣接空き地」が残っているかを判定する
        if !summary.has_unclaimed_neighbor.is_empty() {
            let mut visited = vec![false; width * height];
            let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
            for &fid in &summary.has_unclaimed_neighbor {
                let Some(cores) = summary.cores.get(&fid) else {
                    continue;
                };
                queue.clear();
                for &(cx, cy) in cores {
                    let x = usize::from(cx);
                    let y = usize::from(cy);
                    if x >= width || y >= height {
                        continue;
                    }
                    let idx = y * width + x;
                    if !visited[idx] {
                        let cell = cells[idx];
                        if cell.is_land() && cell.faction_id == fid {
                            visited[idx] = true;
                            queue.push_back((x, y));
                        }
                    }
                }
                let mut found_unclaimed = false;
                while let Some((x, y)) = queue.pop_front() {
                    let neighbors = [
                        (x.wrapping_sub(1), y, x > 0),
                        (x + 1, y, x + 1 < width),
                        (x, y.wrapping_sub(1), y > 0),
                        (x, y + 1, y + 1 < height),
                    ];
                    for (nx, ny, ok) in neighbors {
                        if !ok {
                            continue;
                        }
                        let nidx = ny * width + nx;
                        let ncell = cells[nidx];
                        if !ncell.is_land() {
                            continue;
                        }
                        if ncell.faction_id == 0 {
                            found_unclaimed = true;
                            break;
                        }
                        if ncell.faction_id == fid && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                    if found_unclaimed {
                        break;
                    }
                }
                if found_unclaimed {
                    summary.has_core_cluster_unclaimed_neighbor.insert(fid);
                }
            }
        }
        summary
    }

    /// 中核を含むクラスタの隣接空き地が埋まって拡張できなくなったため、新規開戦してよいか。
    pub(crate) fn can_declare_war_by_core_cluster(&self, fid: u16) -> bool {
        !self.has_core_cluster_unclaimed_neighbor.contains(&fid)
    }

    /// 建国候補として利用する未占領陸地座標 `[x, y]` の一覧を返す。
    pub(crate) fn build_unclaimed_land_hints(&self) -> Vec<[u16; 2]> {
        self.unclaimed_land_samples
            .iter()
            .map(|&(x, y)| [x, y])
            .collect()
    }

    /// 中核セルの有無にかかわらず隣接している有向勢力ペア `[from_fid, to_fid]` を返す。
    pub(crate) fn build_adjacent_pairs(&self) -> Vec<[u16; 2]> {
        let mut pairs: Vec<[u16; 2]> = Vec::new();
        for (&from_fid, neighbors) in &self.adjacent_factions {
            for &to_fid in neighbors {
                pairs.push([from_fid, to_fid]);
            }
        }
        pairs.sort_unstable();
        pairs
    }

    /// 非中核の隣接辺境セルを `[y, x1, x2]` スパンへ圧縮して部分割譲ヒントを生成する。
    pub(crate) fn build_cession_hints(&self) -> Vec<CessionBorderHint> {
        let mut hints = Vec::with_capacity(self.border_non_core_cells.len());
        for (&(from_fid, to_fid), cells) in &self.border_non_core_cells {
            if cells.is_empty() {
                continue;
            }
            let mut sorted: Vec<(u16, u16)> = cells.iter().map(|&(x, y)| (y, x)).collect();
            sorted.sort_unstable();
            sorted.dedup();
            let mut spans: Vec<[u16; 3]> = Vec::new();
            for (y, x) in sorted {
                if let Some(last) = spans.last_mut() {
                    if last[0] == y && last[2].saturating_add(1) == x {
                        last[2] = x;
                        continue;
                    }
                }
                spans.push([y, x, x]);
            }
            if !spans.is_empty() {
                hints.push(CessionBorderHint {
                    from_fid,
                    to_fid,
                    spans,
                });
            }
        }
        hints
    }
}

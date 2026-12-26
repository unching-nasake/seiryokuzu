use super::{Board, Cell, CHUNK_SIZE};
use std::collections::{HashMap, HashSet};

/// 割譲リクエスト/提案で扱う水平スパン配列の最大件数
pub const MAX_CESSION_SPANS: usize = 4_000;

/// 正規化・ソート済み水平スパン配列 `[y, x1, x2]` に座標 `(x, y)` が含まれるか二分探索で判定する
pub fn spans_contain_cell(spans: &[[u16; 3]], x: u16, y: u16) -> bool {
    if spans.is_empty() {
        return false;
    }
    let idx = spans.partition_point(|s| s[0] < y || (s[0] == y && s[2] < x));
    spans
        .get(idx)
        .is_some_and(|s| s[0] == y && s[1] <= x && x <= s[2])
}

fn find_remaining_cell(
    cells: &[Cell],
    board_width: usize,
    board_height: usize,
    from_fid: u16,
    spans: &[[u16; 3]],
    hint: Option<(u16, u16)>,
    mut override_at: impl FnMut(u16, u16) -> Option<u16>,
) -> Option<(u16, u16)> {
    if from_fid == 0 || board_width == 0 || board_height == 0 || cells.len() != board_width * board_height {
        return None;
    }
    // ヒント自身も今回の変更込みで再検査し、先頭側の奪還も拾うため一周する。
    let start = hint.and_then(|(x, y)| {
        let i = spans.partition_point(|s| (s[0], s[2]) < (y, x));
        let &[row, lo, hi] = spans.get(i)?;
        (row == y && lo <= x && x <= hi && (hi as usize) < board_width).then_some((i, x))
    });
    let (before, after, first, last) = match start {
        Some((i, x)) => {
            let [y, lo, hi] = spans[i];
            (&spans[..i], &spans[i + 1..], Some([y, x, hi]), (lo < x).then(|| [y, lo, x - 1]))
        }
        None => (&spans[..0], spans, None, None),
    };
    for [y, raw_x1, raw_x2] in
        first.into_iter().chain(after.iter().copied()).chain(before.iter().copied()).chain(last)
    {
        let y_us = y as usize;
        if y_us >= board_height {
            continue;
        }
        let (x1, x2) = if raw_x1 <= raw_x2 { (raw_x1, raw_x2) } else { (raw_x2, raw_x1) };
        if (x2 as usize) >= board_width {
            continue;
        }
        let row_start = y_us * board_width;
        for x in x1..=x2 {
            let c = cells[row_start + (x as usize)];
            if !c.is_land() {
                continue;
            }
            let eff_fid = override_at(x, y).unwrap_or(c.faction_id);
            if eff_fid == from_fid {
                return Some((x, y));
            }
        }
    }
    None
}

/// 盤面セル配列スライス上で、指定スパン集合内に `from_fid` 所有の陸地マスが1つでも残っているか判定する
pub fn has_any_faction_cell_in_spans_slice(
    cells: &[Cell],
    board_width: usize,
    board_height: usize,
    from_fid: u16,
    spans: &[[u16; 3]],
) -> bool {
    find_remaining_cell(cells, board_width, board_height, from_fid, spans, None, |_, _| None).is_some()
}

/// 割譲水平スパン配列 `[y, x1, x2]` の座標範囲を検証し、正規化・ソート・重なり/隣接区間を統合する
pub fn normalize_and_validate_spans(
    spans: &[[u16; 3]],
    board_width: usize,
    board_height: usize,
) -> Result<Vec<[u16; 3]>, String> {
    if spans.is_empty() {
        return Ok(Vec::new());
    }
    if spans.len() > MAX_CESSION_SPANS {
        return Err(format!(
            "割譲範囲のスパン数が上限（{}件）を超えています",
            MAX_CESSION_SPANS
        ));
    }
    let mut normalized = Vec::with_capacity(spans.len());
    for &[y, raw_x1, raw_x2] in spans {
        let (x1, x2) = if raw_x1 <= raw_x2 {
            (raw_x1, raw_x2)
        } else {
            (raw_x2, raw_x1)
        };
        if (y as usize) >= board_height || (x2 as usize) >= board_width {
            return Err(format!(
                "割譲範囲の座標が盤面サイズ ({}×{}) の範囲外です",
                board_width, board_height
            ));
        }
        normalized.push([y, x1, x2]);
    }
    normalized.sort_unstable_by(|a, b| a[0].cmp(&b[0]).then_with(|| a[1].cmp(&b[1])).then_with(|| a[2].cmp(&b[2])));

    let mut merged: Vec<[u16; 3]> = Vec::with_capacity(normalized.len());
    for span in normalized {
        if let Some(last) = merged.last_mut() {
            if last[0] == span[0] && span[1] <= last[2].saturating_add(1) {
                last[2] = last[2].max(span[2]);
                continue;
            }
        }
        merged.push(span);
    }
    Ok(merged)
}

/// 割譲提案の現時点の盤面評価結果
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CessionEvaluation {
    pub active_spans: Vec<[u16; 3]>,
    pub lost_spans: Vec<[u16; 3]>,
    pub active_cell_count: u32,
    pub active_core_count: u32,
    pub lost_cell_count: u32,
    pub from_total_territory: u32,
    pub from_total_cores: u32,
    pub bbox: Option<[u16; 4]>,
}

/// 割譲承認時の盤面差分と統計更新結果
#[derive(Clone, Debug, Default)]
pub struct CessionDiffResult {
    pub diffs: Vec<(u16, u16, Cell)>,
    pub ceded_coords: Vec<(u16, u16)>,
    pub ceded_spans: Vec<[u16; 3]>,
    pub ceded_cell_count: u32,
    pub ceded_core_count: u32,
    pub from_remaining_territory: u32,
    pub from_remaining_cores: u32,
    pub to_new_territory: u32,
    pub to_new_cores: u32,
}

fn spans_bbox(spans: &[[u16; 3]]) -> Option<[u16; 4]> {
    let mut min_x = u16::MAX;
    let mut min_y = u16::MAX;
    let mut max_x = 0u16;
    let mut max_y = 0u16;
    let mut any = false;
    for &[y, x1, x2] in spans {
        any = true;
        min_x = min_x.min(x1);
        max_x = max_x.max(x2);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    if any {
        Some([min_x, min_y, max_x, max_y])
    } else {
        None
    }
}

/// 既存スパン配列から盤面内区間のみを抽出し、座標ソート・重なり/隣接区間を統合する
fn merge_spans_in_bounds(spans: &[[u16; 3]], board_width: usize, board_height: usize) -> Vec<[u16; 3]> {
    let mut normalized = Vec::with_capacity(spans.len());
    for &[y, raw_x1, raw_x2] in spans {
        let y_us = y as usize;
        if y_us >= board_height {
            continue;
        }
        let (x1, x2) = if raw_x1 <= raw_x2 {
            (raw_x1, raw_x2)
        } else {
            (raw_x2, raw_x1)
        };
        if (x2 as usize) >= board_width {
            continue;
        }
        normalized.push([y, x1, x2]);
    }
    if normalized.is_empty() {
        return normalized;
    }
    normalized.sort_unstable_by(|a, b| {
        a[0].cmp(&b[0])
            .then_with(|| a[1].cmp(&b[1]))
            .then_with(|| a[2].cmp(&b[2]))
    });
    let mut merged: Vec<[u16; 3]> = Vec::with_capacity(normalized.len());
    for span in normalized {
        if let Some(last) = merged.last_mut() {
            if last[0] == span[0] && span[1] <= last[2].saturating_add(1) {
                last[2] = last[2].max(span[2]);
                continue;
            }
        }
        merged.push(span);
    }
    merged
}

#[inline]
fn push_run_span(spans: &mut Vec<[u16; 3]>, y: u16, x1: u16, x2: u16) {
    if let Some(last) = spans.last_mut() {
        if last[0] == y && x1 <= last[2].saturating_add(1) {
            last[2] = last[2].max(x2);
            return;
        }
    }
    spans.push([y, x1, x2]);
}

#[inline]
pub(crate) fn is_cell_coastal_4(cells: &[Cell], w: usize, h: usize, x: usize, y: usize) -> bool {
    let idx = y * w + x;
    if !cells[idx].is_land() {
        return false;
    }
    (x > 0 && !cells[idx - 1].is_land())
        || (x + 1 < w && !cells[idx + 1].is_land())
        || (y > 0 && !cells[idx - w].is_land())
        || (y + 1 < h && !cells[idx + w].is_land())
}

/// 指定セルの 4 近傍にある海域 ID（0 以外）ごとにコールバックを実行する
#[inline]
pub(crate) fn for_each_adjacent_sea_region(
    sea_region_id: &[u32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    mut f: impl FnMut(u32),
) {
    let idx = y * w + x;
    if x > 0 {
        let sid = sea_region_id[idx - 1];
        if sid != 0 {
            f(sid);
        }
    }
    if x + 1 < w {
        let sid = sea_region_id[idx + 1];
        if sid != 0 {
            f(sid);
        }
    }
    if y > 0 {
        let sid = sea_region_id[idx - w];
        if sid != 0 {
            f(sid);
        }
    }
    if y + 1 < h {
        let sid = sea_region_id[idx + w];
        if sid != 0 {
            f(sid);
        }
    }
}

#[inline]
fn collect_cell_sea_regions(
    sea_region_id: &[u32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    out: &mut HashSet<u32>,
) {
    for_each_adjacent_sea_region(sea_region_id, w, h, x, y, |sid| {
        out.insert(sid);
    });
}

#[inline]
pub(super) fn cell_touches_any_sea_region(
    sea_region_id: &[u32],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    mut matches: impl FnMut(u32) -> bool,
) -> bool {
    let idx = y * w + x;
    (x > 0 && matches(sea_region_id[idx - 1]))
        || (x + 1 < w && matches(sea_region_id[idx + 1]))
        || (y > 0 && matches(sea_region_id[idx - w]))
        || (y + 1 < h && matches(sea_region_id[idx + w]))
}

impl Board {
    /// 現在の盤面と変更予定セルの上書き `faction_id` に対して、指定スパン集合内に `from_fid` 所有の陸地マスが1つでも残っているか判定する
    #[cfg(test)]
    pub fn has_any_faction_cell_in_spans_with_overrides(
        &self,
        from_fid: u16,
        spans: &[[u16; 3]],
        overrides: &HashMap<(u16, u16), u16>,
    ) -> bool {
        find_remaining_cell(
            &self.cells,
            self.width,
            self.height,
            from_fid,
            spans,
            None,
            |x, y| overrides.get(&(x, y)).copied(),
        ).is_some()
    }

    pub(crate) fn remaining_after_loss(
        &self, fid: u16, spans: &[[u16; 3]], lost: (u16, u16), hint: Option<(u16, u16)>,
    ) -> Option<(u16, u16)> {
        find_remaining_cell(&self.cells, self.width, self.height, fid, spans, hint, |x, y| {
            ((x, y) == lost).then_some(0)
        })
    }

    pub fn has_remaining_after_transfer(
        &self, fid: u16, spans: &[[u16; 3]], transferred: &[(u16, u16)],
    ) -> bool {
        find_remaining_cell(&self.cells, self.width, self.height, fid, spans, None, |x, y| {
            transferred.binary_search_by_key(&(y, x), |&(cx, cy)| (cy, cx)).ok().map(|_| 0)
        }).is_some()
    }

    pub fn has_cession_territory(&self, fid: u16, mode: &str, spans: &[[u16; 3]]) -> bool {
        if mode == "all" {
            self.has_any_territory_cell(fid)
        } else {
            has_any_faction_cell_in_spans_slice(&self.cells, self.width, self.height, fid, spans)
        }
    }

    /// 指定勢力の現在の領土数・中核数を盤面インデックスから O(1) で集計する
    pub fn count_faction_territory_and_cores(&self, faction_id: u16) -> (u32, u32) {
        if faction_id == 0 {
            return (0, 0);
        }
        self.sync_dirty_index_chunks();
        let idx = self.faction_index.read();
        (idx.territory_count(faction_id), idx.core_count(faction_id))
    }

    /// 指定スパン集合（割譲元所有の陸地マス群想定）が `target_fid` の領土と接続しているか判定する。
    /// 直接の8近傍（上下左右＋斜め）隣接に加え、双方が同じ海域（4近傍連結）に4近傍で接する沿岸マスを持つ場合も true。
    pub fn is_spans_adjacent_to_faction(&self, spans: &[[u16; 3]], target_fid: u16) -> bool {
        if target_fid == 0
            || spans.is_empty()
            || self.width == 0
            || self.height == 0
            || self.cells.len() != self.width * self.height
        {
            return false;
        }
        let w = self.width;
        let h = self.height;
        let mut spans_have_coastal = false;
        for &[y, raw_x1, raw_x2] in spans {
            let y_us = y as usize;
            if y_us >= h {
                continue;
            }
            let (x1, x2) = if raw_x1 <= raw_x2 {
                (raw_x1 as usize, raw_x2 as usize)
            } else {
                (raw_x2 as usize, raw_x1 as usize)
            };
            if x2 >= w {
                continue;
            }
            let min_x = x1.saturating_sub(1);
            let max_x = (x2 + 1).min(w - 1);

            if y_us > 0 {
                let row = (y_us - 1) * w;
                for nx in min_x..=max_x {
                    let c = self.cells[row + nx];
                    if c.is_land() && c.faction_id == target_fid {
                        return true;
                    }
                }
            }
            if y_us + 1 < h {
                let row = (y_us + 1) * w;
                for nx in min_x..=max_x {
                    let c = self.cells[row + nx];
                    if c.is_land() && c.faction_id == target_fid {
                        return true;
                    }
                }
            }
            let cur_row = y_us * w;
            if x1 > 0 {
                let c = self.cells[cur_row + (x1 - 1)];
                if c.is_land() && c.faction_id == target_fid {
                    return true;
                }
            }
            if x2 + 1 < w {
                let c = self.cells[cur_row + (x2 + 1)];
                if c.is_land() && c.faction_id == target_fid {
                    return true;
                }
            }
            if !spans_have_coastal {
                for x in x1..=x2 {
                    if is_cell_coastal_4(&self.cells, w, h, x, y_us) {
                        spans_have_coastal = true;
                        break;
                    }
                }
            }
        }
        if !spans_have_coastal {
            return false;
        }

        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return false;
        }
        let mut span_seas: HashSet<u32> = HashSet::new();
        for &[y, raw_x1, raw_x2] in spans {
            let y_us = y as usize;
            if y_us >= h {
                continue;
            }
            let (x1, x2) = if raw_x1 <= raw_x2 {
                (raw_x1 as usize, raw_x2 as usize)
            } else {
                (raw_x2 as usize, raw_x1 as usize)
            };
            if x2 >= w {
                continue;
            }
            let row = y_us * w;
            for x in x1..=x2 {
                if self.cells[row + x].is_land() {
                    collect_cell_sea_regions(&topo.sea_region_id, w, h, x, y_us, &mut span_seas);
                }
            }
        }
        if span_seas.is_empty() {
            return false;
        }

        self.sync_dirty_index_chunks();
        let candidate_chunks: Vec<usize> = {
            let idx = self.faction_index.read();
            match idx.faction_chunks.get(&target_fid) {
                Some(chunks) if !chunks.is_empty() => chunks.keys().copied()
                    .filter(|&cid| topo.coastal_regions[cid].iter().any(|id| span_seas.contains(id)))
                    .collect(),
                _ => return false,
            }
        };
        let chunks_x = self.chunks_x;
        for cid in candidate_chunks {
            let x0 = (cid % chunks_x) * CHUNK_SIZE;
            let y0 = (cid / chunks_x) * CHUNK_SIZE;
            let x1 = (x0 + CHUNK_SIZE).min(w);
            let y1 = (y0 + CHUNK_SIZE).min(h);
            for y in y0..y1 {
                let row = y * w;
                for x in x0..x1 {
                    let c = self.cells[row + x];
                    if c.is_land()
                        && c.faction_id == target_fid
                        && cell_touches_any_sea_region(&topo.sea_region_id, w, h, x, y, |sid| {
                            span_seas.contains(&sid)
                        })
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// 2 つの勢力が直接隣接（8近傍の陸地同士）しているか判定する
    pub fn are_factions_adjacent_8(&self, a: u16, b: u16) -> bool {
        if a == 0
            || b == 0
            || a == b
            || self.width == 0
            || self.height == 0
            || self.cells.len() != self.width * self.height
        {
            return false;
        }
        let w = self.width;
        let h = self.height;
        let chunks_x = self.chunks_x;
        let chunks_y = self.chunks_y;

        self.sync_dirty_index_chunks();
        let candidate_chunks: Vec<(usize, u16, u16)> = {
            let idx = self.faction_index.read();
            let (Some(ca), Some(cb)) = (idx.faction_chunks.get(&a), idx.faction_chunks.get(&b)) else {
                return false;
            };
            if ca.is_empty() || cb.is_empty() {
                return false;
            }
            let (small_fid, small_chunks, large_fid, large_chunks) = if ca.len() <= cb.len() {
                (a, ca, b, cb)
            } else {
                (b, cb, a, ca)
            };
            let mut out = Vec::new();
            for &cid in small_chunks.keys() {
                let cx = cid % chunks_x;
                let cy = cid / chunks_x;
                let nx0 = cx.saturating_sub(1);
                let nx1 = (cx + 1).min(chunks_x.saturating_sub(1));
                let ny0 = cy.saturating_sub(1);
                let ny1 = (cy + 1).min(chunks_y.saturating_sub(1));
                let mut touches_large_chunk = false;
                'neighbor_chunks: for ncy in ny0..=ny1 {
                    let row = ncy * chunks_x;
                    for ncx in nx0..=nx1 {
                        if large_chunks.contains_key(&(row + ncx)) {
                            touches_large_chunk = true;
                            break 'neighbor_chunks;
                        }
                    }
                }
                if touches_large_chunk {
                    out.push((cid, small_fid, large_fid));
                }
            }
            out
        };

        for (cid, small_fid, large_fid) in candidate_chunks {
            let x0 = (cid % chunks_x) * CHUNK_SIZE;
            let y0 = (cid / chunks_x) * CHUNK_SIZE;
            let x1 = (x0 + CHUNK_SIZE).min(w);
            let y1 = (y0 + CHUNK_SIZE).min(h);
            for y in y0..y1 {
                let row = y * w;
                let ny0 = y.saturating_sub(1);
                let ny1 = (y + 1).min(h - 1);
                for x in x0..x1 {
                    let c = self.cells[row + x];
                    if !c.is_land() || c.faction_id != small_fid {
                        continue;
                    }
                    let nx0 = x.saturating_sub(1);
                    let nx1 = (x + 1).min(w - 1);
                    for ny in ny0..=ny1 {
                        let nrow = ny * w;
                        for nx in nx0..=nx1 {
                            if nx == x && ny == y {
                                continue;
                            }
                            let nc = self.cells[nrow + nx];
                            if nc.is_land() && nc.faction_id == large_fid {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    /// 発進港海域キャッシュを再利用しながら、2 勢力が直接隣接（8近傍）または同一海域の発進港で繋がっているか判定する
    pub fn are_factions_connected_by_land_or_port_with_port_cache(
        &self,
        a: u16,
        b: u16,
        port_cache: &mut HashMap<u16, HashSet<u32>>,
    ) -> bool {
        if a == 0
            || b == 0
            || a == b
            || self.width == 0
            || self.height == 0
            || self.cells.len() != self.width * self.height
        {
            return false;
        }
        // 1. 直接の 8 近傍隣接チェック
        if self.are_factions_adjacent_8(a, b) {
            return true;
        }
        // 2. 同じ海域で発進港（中核から陸続きの沿岸）を通して繋がっているかチェック（勢力単位キャッシュ）
        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return false;
        }
        let sea_region_id = &topo.sea_region_id;
        let ports_a = port_cache.entry(a).or_insert_with(|| {
            super::collect_faction_port_seas_for_faction(self, sea_region_id, a)
                .into_iter()
                .filter_map(|(_, sid)| (sid != 0).then_some(sid))
                .collect()
        });
        if ports_a.is_empty() {
            return false;
        }
        // ports_a を不変参照にする前に ports_b を確保する
        if !port_cache.contains_key(&b) {
            let set_b: HashSet<u32> =
                super::collect_faction_port_seas_for_faction(self, sea_region_id, b)
                    .into_iter()
                    .filter_map(|(_, sid)| (sid != 0).then_some(sid))
                    .collect();
            port_cache.insert(b, set_b);
        }
        let Some(ports_a) = port_cache.get(&a) else {
            return false;
        };
        let Some(ports_b) = port_cache.get(&b) else {
            return false;
        };
        if ports_b.is_empty() {
            return false;
        }
        let (small, large) = if ports_a.len() <= ports_b.len() {
            (ports_a, ports_b)
        } else {
            (ports_b, ports_a)
        };
        small.iter().any(|sid| large.contains(sid))
    }

    /// 2 つの勢力が直接隣接（8近傍の陸地同士）しているか、または同じ海域で発進港（中核と陸続きの沿岸）を通して繋がっているか判定する
    pub fn are_factions_connected_by_land_or_port(&self, a: u16, b: u16) -> bool {
        if a == 0
            || b == 0
            || a == b
            || self.width == 0
            || self.height == 0
            || self.cells.len() != self.width * self.height
        {
            return false;
        }
        // 1. 直接の 8 近傍隣接チェック
        if self.are_factions_adjacent_8(a, b) {
            return true;
        }
        // 2. 同じ海域で発進港（中核から陸続きの沿岸）を通して繋がっているかチェック
        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return false;
        }
        let ports_a = super::collect_faction_port_seas_for_faction(self, &topo.sea_region_id, a);
        if ports_a.is_empty() {
            return false;
        }
        let ports_b = super::collect_faction_port_seas_for_faction(self, &topo.sea_region_id, b);
        if ports_b.is_empty() {
            return false;
        }
        ports_a
            .iter()
            .any(|&(_, sid)| sid != 0 && ports_b.contains(&(b, sid)))
    }

    /// セル差分 `overrides`（`idx -> (faction_id, is_core)`）を仮反映した状態で
    /// 2 つの勢力が直接隣接（8近傍の陸地同士）しているか、または同じ海域で発進港を通して繋がっているか判定する。
    /// 元の盤面は一切変更しない。
    pub fn are_factions_connected_by_land_or_port_with_overrides(
        &self,
        a: u16,
        b: u16,
        overrides: &HashMap<usize, (u16, bool)>,
    ) -> bool {
        if overrides.is_empty() {
            return self.are_factions_connected_by_land_or_port(a, b);
        }
        if a == 0
            || b == 0
            || a == b
            || self.width == 0
            || self.height == 0
            || self.cells.len() != self.width * self.height
        {
            return false;
        }
        let w = self.width;
        let h = self.height;
        let chunks_x = self.chunks_x;
        let chunks_y = self.chunks_y;
        let eff_fid = |idx: usize| -> u16 {
            overrides
                .get(&idx)
                .map_or(self.cells[idx].faction_id, |&(fid, _)| fid)
        };

        self.sync_dirty_index_chunks();
        let candidate_chunks: Vec<(usize, u16, u16)> = {
            let idx = self.faction_index.read();
            let mut chunks_a: HashSet<usize> = idx
                .faction_chunks
                .get(&a)
                .map(|m| m.keys().copied().collect())
                .unwrap_or_default();
            let mut chunks_b: HashSet<usize> = idx
                .faction_chunks
                .get(&b)
                .map(|m| m.keys().copied().collect())
                .unwrap_or_default();
            for (&cell_idx, &(fid, _)) in overrides {
                if cell_idx >= self.cells.len() || !self.cells[cell_idx].is_land() {
                    continue;
                }
                let x = cell_idx % w;
                let y = cell_idx / w;
                let cid = (y / CHUNK_SIZE) * chunks_x + (x / CHUNK_SIZE);
                if fid == a {
                    chunks_a.insert(cid);
                } else if fid == b {
                    chunks_b.insert(cid);
                }
            }
            if chunks_a.is_empty() || chunks_b.is_empty() {
                return false;
            }
            let (small_fid, small_chunks, large_fid, large_chunks) =
                if chunks_a.len() <= chunks_b.len() {
                    (a, &chunks_a, b, &chunks_b)
                } else {
                    (b, &chunks_b, a, &chunks_a)
                };
            let mut out = Vec::new();
            for &cid in small_chunks {
                let cx = cid % chunks_x;
                let cy = cid / chunks_x;
                let nx0 = cx.saturating_sub(1);
                let nx1 = (cx + 1).min(chunks_x.saturating_sub(1));
                let ny0 = cy.saturating_sub(1);
                let ny1 = (cy + 1).min(chunks_y.saturating_sub(1));
                let mut touches_large_chunk = false;
                'neighbor_chunks: for ncy in ny0..=ny1 {
                    let row = ncy * chunks_x;
                    for ncx in nx0..=nx1 {
                        if large_chunks.contains(&(row + ncx)) {
                            touches_large_chunk = true;
                            break 'neighbor_chunks;
                        }
                    }
                }
                if touches_large_chunk {
                    out.push((cid, small_fid, large_fid));
                }
            }
            out
        };

        // 1. 直接の 8 近傍隣接チェック
        for (cid, small_fid, large_fid) in candidate_chunks {
            let x0 = (cid % chunks_x) * CHUNK_SIZE;
            let y0 = (cid / chunks_x) * CHUNK_SIZE;
            let x1 = (x0 + CHUNK_SIZE).min(w);
            let y1 = (y0 + CHUNK_SIZE).min(h);
            for y in y0..y1 {
                let row = y * w;
                let ny0 = y.saturating_sub(1);
                let ny1 = (y + 1).min(h - 1);
                for x in x0..x1 {
                    let cell_idx = row + x;
                    if !self.cells[cell_idx].is_land() || eff_fid(cell_idx) != small_fid {
                        continue;
                    }
                    let nx0 = x.saturating_sub(1);
                    let nx1 = (x + 1).min(w - 1);
                    for ny in ny0..=ny1 {
                        let nrow = ny * w;
                        for nx in nx0..=nx1 {
                            if nx == x && ny == y {
                                continue;
                            }
                            let nidx = nrow + nx;
                            if self.cells[nidx].is_land() && eff_fid(nidx) == large_fid {
                                return true;
                            }
                        }
                    }
                }
            }
        }

        // 2. 同じ海域で発進港を通して繋がっているかチェック
        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return false;
        }
        let ports_a = super::collect_faction_port_seas_for_faction_with_overrides(
            self,
            &topo.sea_region_id,
            a,
            overrides,
        );
        if ports_a.is_empty() {
            return false;
        }
        let ports_b = super::collect_faction_port_seas_for_faction_with_overrides(
            self,
            &topo.sea_region_id,
            b,
            overrides,
        );
        if ports_b.is_empty() {
            return false;
        }
        ports_a
            .iter()
            .any(|&(_, sid)| sid != 0 && ports_b.contains(&(b, sid)))
    }

    /// 割譲提案（または作成中のスパン集合）を現在の盤面状態に対して評価する
    pub fn evaluate_cession_proposal(
        &self,
        from_fid: u16,
        mode: &str,
        spans: &[[u16; 3]],
    ) -> CessionEvaluation {
        self.evaluate_cession_proposal_impl(from_fid, mode, spans, true)
    }

    /// 割譲提案作成向けの軽量評価（lost_spans 収集を省略し、不要なメモリ確保とソートを回避する）
    pub fn evaluate_cession_proposal_active_only(
        &self,
        from_fid: u16,
        mode: &str,
        spans: &[[u16; 3]],
    ) -> CessionEvaluation {
        self.evaluate_cession_proposal_impl(from_fid, mode, spans, false)
    }

    fn evaluate_cession_proposal_impl(
        &self,
        from_fid: u16,
        mode: &str,
        spans: &[[u16; 3]],
        collect_lost: bool,
    ) -> CessionEvaluation {
        if from_fid == 0 {
            return CessionEvaluation::default();
        }
        let w = self.width;
        let h = self.height;
        let (from_total_territory, from_total_cores) =
            self.count_faction_territory_and_cores(from_fid);

        let mut active_spans: Vec<[u16; 3]> = Vec::new();
        let mut lost_spans: Vec<[u16; 3]> = Vec::new();
        let mut active_cell_count = 0u32;
        let mut active_core_count = 0u32;
        let mut lost_cell_count = 0u32;

        if mode == "all" {
            if from_total_territory > 0 {
                let candidate_chunks: Vec<usize> = {
                    let fidx = self.faction_index.read();
                    match fidx.faction_chunks.get(&from_fid) {
                        Some(chunks) if !chunks.is_empty() => chunks.keys().copied().collect(),
                        _ => Vec::new(),
                    }
                };
                let chunks_x = self.chunks_x;
                let mut coords: Vec<(u16, u16)> =
                    Vec::with_capacity(from_total_territory as usize);
                for cid in candidate_chunks {
                    let x0 = (cid % chunks_x) * CHUNK_SIZE;
                    let y0 = (cid / chunks_x) * CHUNK_SIZE;
                    let x1 = (x0 + CHUNK_SIZE).min(w);
                    let y1 = (y0 + CHUNK_SIZE).min(h);
                    for y in y0..y1 {
                        let row_start = y * w;
                        for x in x0..x1 {
                            let cell = self.cells[row_start + x];
                            if cell.is_land() && cell.faction_id == from_fid {
                                active_cell_count += 1;
                                if cell.is_core() {
                                    active_core_count += 1;
                                }
                                coords.push((x as u16, y as u16));
                            }
                        }
                    }
                }
                active_spans = crate::db::compress_cells_to_spans(&coords);
            }
        } else {
            let merged_spans = merge_spans_in_bounds(spans, w, h);
            for [y, x1, x2] in merged_spans {
                let row_start = (y as usize) * w;
                let mut active_start: Option<u16> = None;
                let mut lost_start: Option<u16> = None;
                for x in x1..=x2 {
                    let cell = self.cells[row_start + (x as usize)];
                    if cell.is_land() && cell.faction_id == from_fid {
                        active_cell_count += 1;
                        if cell.is_core() {
                            active_core_count += 1;
                        }
                        if active_start.is_none() {
                            active_start = Some(x);
                        }
                        if let Some(ls) = lost_start.take() {
                            if collect_lost {
                                push_run_span(&mut lost_spans, y, ls, x - 1);
                            }
                        }
                    } else {
                        lost_cell_count += 1;
                        if let Some(as_x) = active_start.take() {
                            push_run_span(&mut active_spans, y, as_x, x - 1);
                        }
                        if collect_lost && lost_start.is_none() {
                            lost_start = Some(x);
                        }
                    }
                }
                if let Some(as_x) = active_start {
                    push_run_span(&mut active_spans, y, as_x, x2);
                }
                if let Some(ls) = lost_start {
                    if collect_lost {
                        push_run_span(&mut lost_spans, y, ls, x2);
                    }
                }
            }
        }

        let bbox = spans_bbox(&active_spans).or_else(|| spans_bbox(&lost_spans));

        CessionEvaluation {
            active_spans,
            lost_spans,
            active_cell_count,
            active_core_count,
            lost_cell_count,
            from_total_territory,
            from_total_cores,
            bbox,
        }
    }

    /// 割譲承認時の盤面変更差分と変更後統計を収集する（盤面自体は変更しない）
    pub fn collect_cession_diffs(
        &self,
        from_fid: u16,
        to_fid: u16,
        to_color_id: u8,
        mode: &str,
        spans: &[[u16; 3]],
        clear_from_old_cores: bool,
    ) -> CessionDiffResult {
        if from_fid == 0 || to_fid == 0 || from_fid == to_fid {
            return CessionDiffResult::default();
        }
        let w = self.width;
        let h = self.height;
        let (from_total_terr, from_total_core) = self.count_faction_territory_and_cores(from_fid);
        let (to_total_terr, to_total_core) = self.count_faction_territory_and_cores(to_fid);

        let mut target_indices: HashSet<usize> = HashSet::new();
        let mut diffs: Vec<(u16, u16, Cell)> = Vec::new();
        let mut ceded_coords: Vec<(u16, u16)> = Vec::new();
        let mut ceded_core_count = 0u32;

        let mut sorted_indices: Vec<usize> = if mode == "all" {
            let mut list = Vec::with_capacity(from_total_terr as usize);
            if from_total_terr > 0 {
                let candidate_chunks: Vec<usize> = {
                    let fidx = self.faction_index.read();
                    match fidx.faction_chunks.get(&from_fid) {
                        Some(chunks) if !chunks.is_empty() => chunks.keys().copied().collect(),
                        _ => Vec::new(),
                    }
                };
                let chunks_x = self.chunks_x;
                for cid in candidate_chunks {
                    let x0 = (cid % chunks_x) * CHUNK_SIZE;
                    let y0 = (cid / chunks_x) * CHUNK_SIZE;
                    let x1 = (x0 + CHUNK_SIZE).min(w);
                    let y1 = (y0 + CHUNK_SIZE).min(h);
                    for y in y0..y1 {
                        let row_start = y * w;
                        for x in x0..x1 {
                            let idx = row_start + x;
                            let cell = self.cells[idx];
                            if cell.is_land() && cell.faction_id == from_fid {
                                list.push(idx);
                            }
                        }
                    }
                }
            }
            list
        } else {
            for &[y, raw_x1, raw_x2] in spans {
                let y_us = y as usize;
                if y_us >= h {
                    continue;
                }
                let (x1, x2) = if raw_x1 <= raw_x2 {
                    (raw_x1 as usize, raw_x2 as usize)
                } else {
                    (raw_x2 as usize, raw_x1 as usize)
                };
                if x2 >= w {
                    continue;
                }
                let row_start = y_us * w;
                for x in x1..=x2 {
                    let idx = row_start + x;
                    let cell = self.cells[idx];
                    if cell.is_land() && cell.faction_id == from_fid {
                        target_indices.insert(idx);
                    }
                }
            }
            target_indices.iter().copied().collect()
        };
        sorted_indices.sort_unstable();

        for idx in sorted_indices {
            let x = (idx % w) as u16;
            let y = (idx / w) as u16;
            let old = self.cells[idx];
            if old.is_core() {
                ceded_core_count += 1;
            }
            let mut next = old;
            next.faction_id = to_fid;
            next.color_id = to_color_id;
            next.set_core(false);
            next.set_assimilation_ticks(0);
            // 非中核セルに残る第三勢力の有効な旧中核履歴のみ保持し、それ以外（中核割譲・割譲元/割譲先の旧中核・期限切れ）は消去する
            let preserve_third_party_old_core = !old.is_core()
                && old.old_core_faction != 0
                && old.old_core_faction != from_fid
                && old.old_core_faction != to_fid
                && old.old_core_ttl() > 0;
            if !preserve_third_party_old_core {
                next.old_core_faction = 0;
                next.set_old_core_ttl(0);
            }
            diffs.push((x, y, next));
            ceded_coords.push((x, y));
        }

        // 併合時は割譲元勢力が消滅するため、対象外のマスに残る旧中核履歴もすべて除去する
        if clear_from_old_cores {
            self.append_clear_old_cores_diffs(from_fid, mode, &target_indices, &mut diffs);
        }

        let ceded_cell_count = ceded_coords.len() as u32;
        let ceded_spans = crate::db::compress_cells_to_spans(&ceded_coords);
        CessionDiffResult {
            diffs,
            ceded_coords,
            ceded_spans,
            ceded_cell_count,
            ceded_core_count,
            from_remaining_territory: from_total_terr.saturating_sub(ceded_cell_count),
            from_remaining_cores: from_total_core.saturating_sub(ceded_core_count),
            to_new_territory: to_total_terr.saturating_add(ceded_cell_count),
            to_new_cores: to_total_core,
        }
    }

    /// 併合で消滅する勢力の旧中核履歴を盤面全体から除去する差分を追記する
    pub fn append_clear_old_cores_diffs_for_coords(
        &self,
        from_fid: u16,
        mode: &str,
        ceded_coords: &[(u16, u16)],
        diffs: &mut Vec<(u16, u16, Cell)>,
    ) {
        let target_indices: HashSet<usize> = if mode == "all" {
            HashSet::new()
        } else {
            ceded_coords
                .iter()
                .map(|&(x, y)| self.idx(x as usize, y as usize))
                .collect()
        };
        self.append_clear_old_cores_diffs(from_fid, mode, &target_indices, diffs);
    }

    fn append_clear_old_cores_diffs(
        &self,
        from_fid: u16,
        mode: &str,
        target_indices: &HashSet<usize>,
        diffs: &mut Vec<(u16, u16, Cell)>,
    ) {
        let w = self.width;
        let h = self.height;
        let is_all = mode == "all";
        for y in 0..h {
            let row_start = y * w;
            for x in 0..w {
                let idx = row_start + x;
                let mut cell = self.cells[idx];
                if cell.old_core_faction != from_fid {
                    continue;
                }
                if is_all {
                    if cell.is_land() && cell.faction_id == from_fid {
                        continue;
                    }
                } else if target_indices.contains(&idx) {
                    continue;
                }
                cell.clear_old_core_history();
                diffs.push((x as u16, y as u16, cell));
            }
        }
    }
}

#[test]
fn cession_row_order_loss_visits_and_recapture() {
    let mut board = Board::from_terrain(100, 100, &vec![1; 10_000]);
    for cell in &mut board.cells {
        cell.faction_id = 1;
    }
    let spans: Vec<_> = (0..100).map(|y| [y, 0, 99]).collect();
    let mut hint = None;
    let mut visits = [0usize; 2];
    for i in 0..10_000 {
        let lost = ((i % 100) as u16, (i / 100) as u16);
        let mut scan = |start, index: usize| {
            find_remaining_cell(&board.cells, 100, 100, 1, &spans, start, |x, y| {
                visits[index] += 1;
                ((x, y) == lost).then_some(2)
            })
        };
        let baseline = scan(None, 0);
        let previous = hint;
        hint = scan(previous, 1);
        assert_eq!(hint, baseline);
        assert_eq!(hint.is_none(), i == 9_999);
        assert_eq!(board.remaining_after_loss(1, &spans, lost, previous), hint);
        board.cells[i].faction_id = 2;
    }
    assert_eq!(visits, [50_014_999, 29_998]);

    // 先頭の行と、ヒントと同じ行の左側の両方に折り返せる。
    for i in [0, 9_998] {
        board.cells[i].faction_id = 1;
        let expected = Some(((i % 100) as u16, (i / 100) as u16));
        assert_eq!(board.remaining_after_loss(1, &spans, (99, 99), Some((99, 99))), expected);
        board.cells[i].faction_id = 2;
    }
    board.cells[0].faction_id = 1;
    assert_eq!(board.remaining_after_loss(1, &[[0, 1, 5]], (5, 0), Some((0, 0))), None);
}

use super::{Board, Cell, CHUNK_SIZE};
use serde::Serialize;
use std::collections::{HashSet, VecDeque};

/// 分離独立の事前見積もり結果
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SecessionPreview {
    pub largest_cluster: u32,
    pub secedable_cells: u32,
    pub secession_min_pct: u8,
    pub secession_max_pct: u8,
    pub estimated_min_secede_cells: u32,
    pub estimated_max_secede_cells: u32,
    pub fixed_core_count: u32,
    pub random_core_candidate_count: u32,
    pub protected_third_party_core_count: u32,
    pub max_cluster_random_candidates: u32,
    pub origin_remaining_territory: u32,
    pub origin_remaining_cores: u32,
    pub origin_had_cores: bool,
    pub origin_would_extinct: bool,
    pub can_secede: bool,
}

/// 分離独立の盤面更新計画（DB保存・インメモリ適用前）
#[derive(Clone, Debug)]
pub struct SecessionPlan {
    pub diffs: Vec<(u16, u16, Cell)>,
    pub cleared_painter_diffs: Vec<(u16, u16, u32)>,
    pub seceded_coords: Vec<(u16, u16)>,
    pub seceded_cell_count: u32,
    pub new_core_count: u32,
    pub fixed_core_count: u32,
    pub random_core_count: u32,
    pub origin_remaining_territory: u32,
    pub origin_remaining_cores: u32,
}

impl SecessionPlan {
    /// 仮の新勢力IDで作成した差分セルの `faction_id` を確定した勢力IDへ差し替える
    pub fn remap_new_faction_id(&mut self, actual_fid: u16) {
        for (_, _, cell) in &mut self.diffs {
            cell.faction_id = actual_fid;
        }
    }
}

pub struct SecessionAnalysis {
    orig_total_terr: u32,
    orig_total_cores: u32,
    owned_indices: Vec<usize>,
    takeable_count: usize,
    takeable_components: Vec<Vec<usize>>,
    fixed_core_set: HashSet<usize>,
    candidate_set: HashSet<usize>,
    protected_third_party_core_count: u32,
    largest_cluster: u32,
    best_cluster_len: usize,
}

impl Board {
    /// 領土と中核で同じ順序の8近傍からランダムに境界を広げる。
    fn grow_random_region<R: rand::Rng>(
        &self,
        start: usize,
        target: usize,
        allowed: &HashSet<usize>,
        selected: &mut HashSet<usize>,
        rng: &mut R,
    ) {
        let mut frontier = Vec::new();
        let mut seen = HashSet::new();
        let mut current = start;
        selected.insert(current);
        while selected.len() < target {
            let (x, y) = (current % self.width, current / self.width);
            for ny in y.saturating_sub(1)..=(y + 1).min(self.height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(self.width - 1) {
                    let idx = ny * self.width + nx;
                    if allowed.contains(&idx) && !selected.contains(&idx) && seen.insert(idx) {
                        frontier.push(idx);
                    }
                }
            }
            if frontier.is_empty() {
                break;
            }
            current = frontier.swap_remove(rng.gen_range(0..frontier.len()));
            selected.insert(current);
        }
    }

    /// 8近傍の指定セル集合を連結成分へ分解する（先頭インデックス昇順で決定論的）
    fn split_8_connected_components(&self, indices: &[usize]) -> Vec<Vec<usize>> {
        if indices.is_empty() {
            return Vec::new();
        }
        let w = self.width;
        let max_x_coord = w.saturating_sub(1);
        let max_y_coord = self.height.saturating_sub(1);
        let target_set: HashSet<usize> = indices.iter().copied().collect();
        let mut sorted: Vec<usize> = target_set.iter().copied().collect();
        sorted.sort_unstable();
        let mut visited: HashSet<usize> = HashSet::with_capacity(target_set.len());
        let mut queue: VecDeque<usize> = VecDeque::new();
        let mut components: Vec<Vec<usize>> = Vec::new();

        for &start_idx in &sorted {
            if !visited.insert(start_idx) {
                continue;
            }
            let mut comp: Vec<usize> = Vec::new();
            queue.push_back(start_idx);
            while let Some(cur) = queue.pop_front() {
                comp.push(cur);
                let cx = cur % w;
                let cy = cur / w;
                let min_x = cx.saturating_sub(1);
                let max_x = (cx + 1).min(max_x_coord);
                let min_y = cy.saturating_sub(1);
                let max_y = (cy + 1).min(max_y_coord);
                for ny in min_y..=max_y {
                    let row_start = ny * w;
                    for nx in min_x..=max_x {
                        if nx == cx && ny == cy {
                            continue;
                        }
                        let nidx = row_start + nx;
                        if target_set.contains(&nidx) && visited.insert(nidx) {
                            queue.push_back(nidx);
                        }
                    }
                }
            }
            comp.sort_unstable();
            components.push(comp);
        }
        components
    }

    /// 確定中核・候補非中核から単一クラスタ展開用の最大候補成分と始点候補を決める
    fn select_best_core_cluster(
        &self,
        fixed_core_set: &HashSet<usize>,
        candidate_set: &HashSet<usize>,
    ) -> (Vec<usize>, Vec<usize>) {
        let mut best_cluster: Vec<usize> = Vec::new();
        let mut best_start_seeds: Vec<usize> = Vec::new();
        if candidate_set.is_empty() {
            return (best_cluster, best_start_seeds);
        }
        let w = self.width;
        let max_x_coord = w.saturating_sub(1);
        let max_y_coord = self.height.saturating_sub(1);
        let has_fixed_cores = !fixed_core_set.is_empty();
        let mut sorted_candidates: Vec<usize> = candidate_set.iter().copied().collect();
        sorted_candidates.sort_unstable();
        let mut visited: HashSet<usize> = HashSet::with_capacity(candidate_set.len());
        let mut queue: VecDeque<usize> = VecDeque::new();

        for &start_idx in &sorted_candidates {
            if !visited.insert(start_idx) {
                continue;
            }
            let mut comp: Vec<usize> = Vec::new();
            let mut adj_seeds: Vec<usize> = Vec::new();
            queue.push_back(start_idx);

            while let Some(cur) = queue.pop_front() {
                comp.push(cur);
                let cx = cur % w;
                let cy = cur / w;
                let min_x = cx.saturating_sub(1);
                let max_x = (cx + 1).min(max_x_coord);
                let min_y = cy.saturating_sub(1);
                let max_y = (cy + 1).min(max_y_coord);
                let mut touches_fixed = false;

                for ny in min_y..=max_y {
                    let row_start = ny * w;
                    for nx in min_x..=max_x {
                        if nx == cx && ny == cy {
                            continue;
                        }
                        let nidx = row_start + nx;
                        if has_fixed_cores && fixed_core_set.contains(&nidx) {
                            touches_fixed = true;
                        }
                        if candidate_set.contains(&nidx) && visited.insert(nidx) {
                            queue.push_back(nidx);
                        }
                    }
                }
                if touches_fixed {
                    adj_seeds.push(cur);
                }
            }

            comp.sort_unstable();
            adj_seeds.sort_unstable();
            if has_fixed_cores && adj_seeds.is_empty() {
                // 確定中核がある場合は、飛び地の候補成分へ新規中核を分散させない
                continue;
            }

            let replace = if best_cluster.is_empty() {
                true
            } else if comp.len() != best_cluster.len() {
                comp.len() > best_cluster.len()
            } else {
                comp[0] < best_cluster[0]
            };
            if replace {
                best_start_seeds = if has_fixed_cores {
                    adj_seeds
                } else {
                    comp.clone()
                };
                best_cluster = comp;
            }
        }
        (best_cluster, best_start_seeds)
    }

    /// 分離独立対象セル（元勢力最低1領土・1中核の残留保証付き）を解析する
    pub fn analyze_secession(&self, orig_fid: u16, user_id: u32) -> SecessionAnalysis {
        let mut orig_total_terr = 0u32;
        let mut orig_total_cores = 0u32;
        let mut owned_indices: Vec<usize> = Vec::new();
        let mut owned_cores: Vec<usize> = Vec::new();
        let mut owned_plain_candidates: Vec<usize> = Vec::new();
        let mut owned_protected: Vec<usize> = Vec::new();

        if orig_fid != 0 && user_id != 0 {
            self.sync_dirty_index_chunks();
            let candidate_chunks: Vec<usize> = {
                let fidx = self.faction_index.read();
                match fidx.faction_chunks.get(&orig_fid) {
                    Some(chunks) if !chunks.is_empty() => {
                        let mut list: Vec<usize> = chunks.keys().copied().collect();
                        list.sort_unstable();
                        list
                    }
                    _ => Vec::new(),
                }
            };
            let w = self.width;
            let h = self.height;
            let chunks_x = self.chunks_x;
            let mut entries: Vec<(usize, Cell)> = Vec::new();
            for cid in candidate_chunks {
                let x0 = (cid % chunks_x) * CHUNK_SIZE;
                let y0 = (cid / chunks_x) * CHUNK_SIZE;
                let x1 = (x0 + CHUNK_SIZE).min(w);
                let y1 = (y0 + CHUNK_SIZE).min(h);
                for y in y0..y1 {
                    let row = y * w;
                    for x in x0..x1 {
                        let idx = row + x;
                        let cell = self.cells[idx];
                        if !cell.is_land() || cell.faction_id != orig_fid {
                            continue;
                        }
                        orig_total_terr += 1;
                        if cell.is_core() {
                            orig_total_cores += 1;
                        }
                        if self.cell_painters[idx] == user_id {
                            entries.push((idx, cell));
                        }
                    }
                }
            }
            entries.sort_unstable_by_key(|&(idx, _)| idx);
            for (idx, cell) in entries {
                owned_indices.push(idx);
                if cell.is_core() {
                    owned_cores.push(idx);
                } else {
                    let has_third_party_old_core = cell.old_core_faction != 0
                        && cell.old_core_faction != orig_fid
                        && cell.old_core_ttl() > 0;
                    if has_third_party_old_core {
                        owned_protected.push(idx);
                    } else {
                        owned_plain_candidates.push(idx);
                    }
                }
            }
        }

        // 元勢力が滅亡しないよう、他メンバーの領土・中核が不足する場合は自分の記録マスから最低1マスを元勢力に残す
        let other_terr = orig_total_terr.saturating_sub(owned_indices.len() as u32);
        let other_cores = orig_total_cores.saturating_sub(owned_cores.len() as u32);
        let reserved_origin_idx: Option<usize> = if owned_indices.is_empty() {
            None
        } else if orig_total_cores > 0 && other_cores == 0 {
            owned_cores.first().copied()
        } else if orig_total_cores == 0 && other_terr == 0 {
            owned_protected
                .first()
                .copied()
                .or_else(|| owned_plain_candidates.first().copied())
                .or_else(|| owned_indices.first().copied())
        } else {
            None
        };

        // 地盤は残留分も含む。残留マスがある場合だけ持ち出し用に連結を再判定する。
        let mut takeable_components = self.split_8_connected_components(&owned_indices);
        let largest_cluster = takeable_components.iter().map(Vec::len).max().unwrap_or(0) as u32;
        if let Some(reserved) = reserved_origin_idx {
            let pos = takeable_components.iter()
                .position(|c| c.binary_search(&reserved).is_ok())
                .expect("残留マスは自分の塗り記録に含まれる");
            let mut affected = takeable_components.swap_remove(pos);
            affected.retain(|&idx| idx != reserved);
            takeable_components.extend(self.split_8_connected_components(&affected));
        }
        let mut fixed_core_set: HashSet<usize> = HashSet::new();
        let mut candidate_set: HashSet<usize> = HashSet::new();
        let mut protected_third_party_core_count = 0u32;

        for &idx in &owned_indices {
            if reserved_origin_idx == Some(idx) {
                continue;
            }
            let cell = self.cells[idx];
            if cell.is_core() {
                fixed_core_set.insert(idx);
            } else {
                let has_third_party_old_core = cell.old_core_faction != 0
                    && cell.old_core_faction != orig_fid
                    && cell.old_core_ttl() > 0;
                if has_third_party_old_core {
                    protected_third_party_core_count += 1;
                } else {
                    candidate_set.insert(idx);
                }
            }
        }

        let (best_cluster, _) = self.select_best_core_cluster(&fixed_core_set, &candidate_set);

        SecessionAnalysis {
            orig_total_terr,
            orig_total_cores,
            largest_cluster,
            takeable_count: owned_indices.len() - usize::from(reserved_origin_idx.is_some()),
            owned_indices,
            takeable_components,
            fixed_core_set,
            candidate_set,
            protected_third_party_core_count,
            best_cluster_len: best_cluster.len(),
        }
    }

    /// 解析済みデータから分離独立のプレビュー情報を組み立てる
    pub fn build_secession_preview(
        a: &SecessionAnalysis,
        min_pct: u8,
        max_pct: u8,
    ) -> SecessionPreview {
        let (lo_pct, hi_pct) = {
            let a = min_pct.clamp(1, 100);
            let b = max_pct.clamp(1, 100);
            (a.min(b), a.max(b))
        };
        let secedable_cells = a.owned_indices.len() as u32;
        let max_takeable = a.takeable_count;
        let fixed_core_count = a.fixed_core_set.len() as u32;
        let random_core_candidate_count = a.candidate_set.len() as u32;
        let max_cluster_random_candidates = a.best_cluster_len as u32;
        let can_secede = max_takeable > 0 && (fixed_core_count > 0 || random_core_candidate_count > 0);

        let calc_target = |pct: u8| -> u32 {
            if !can_secede {
                return 0;
            }
            let raw = ((a.owned_indices.len() as f64) * (pct as f64 / 100.0)).round() as usize;
            raw.clamp(1, max_takeable) as u32
        };
        let estimated_min_secede_cells = calc_target(lo_pct);
        let estimated_max_secede_cells = calc_target(hi_pct);

        let origin_remaining_territory = a
            .orig_total_terr
            .saturating_sub(estimated_max_secede_cells);
        let origin_remaining_cores = if a.orig_total_cores == 0 {
            0
        } else {
            a.orig_total_cores.saturating_sub(fixed_core_count).max(1)
        };
        let origin_had_cores = a.orig_total_cores > 0;

        SecessionPreview {
            largest_cluster: a.largest_cluster,
            secedable_cells,
            secession_min_pct: lo_pct,
            secession_max_pct: hi_pct,
            estimated_min_secede_cells,
            estimated_max_secede_cells,
            fixed_core_count,
            random_core_candidate_count,
            protected_third_party_core_count: a.protected_third_party_core_count,
            max_cluster_random_candidates,
            origin_remaining_territory,
            origin_remaining_cores,
            origin_had_cores,
            origin_would_extinct: false,
            can_secede,
        }
    }

    /// 分離独立のプレビュー情報（持ち出し割合レンジ・目安マス数・元勢力残留見込み）を返す
    pub fn preview_secession(
        &self,
        orig_fid: u16,
        user_id: u32,
        min_pct: u8,
        max_pct: u8,
    ) -> SecessionPreview {
        let a = self.analyze_secession(orig_fid, user_id);
        Self::build_secession_preview(&a, min_pct, max_pct)
    }

    /// 分離独立の盤面差分・ランダム割合持ち出し・単一クラスタ中核化計画を計算する（盤面自体は変更しない）
    #[cfg(test)]
    pub fn plan_secession<R: rand::Rng>(
        &self,
        orig_fid: u16,
        new_fid: u16,
        new_color_id: u8,
        user_id: u32,
        min_pct: u8,
        max_pct: u8,
        rng: &mut R,
    ) -> Result<SecessionPlan, String> {
        let a = self.analyze_secession(orig_fid, user_id);
        self.plan_secession_from_analysis(&a, orig_fid, new_fid, new_color_id, min_pct, max_pct, rng)
    }

    /// 事前解析済みの `SecessionAnalysis` を再利用して分離独立の盤面更新計画を計算する（二重全走査を回避）
    #[allow(clippy::too_many_arguments)]
    pub fn plan_secession_from_analysis<R: rand::Rng>(
        &self,
        a: &SecessionAnalysis,
        orig_fid: u16,
        new_fid: u16,
        new_color_id: u8,
        min_pct: u8,
        max_pct: u8,
        rng: &mut R,
    ) -> Result<SecessionPlan, String> {
        if a.owned_indices.is_empty() {
            return Err("独立対象となる自分が塗ったマスがありません".into());
        }
        if a.takeable_count == 0 {
            return Err(
                "元勢力に最低1領土・1中核を残す必要があるため分離独立できません".into(),
            );
        }
        if a.fixed_core_set.is_empty() && a.candidate_set.is_empty() {
            return Err(
                "中核化できるマスがないため分離独立できません（第三勢力の旧中核履歴または元勢力残留分のみ）"
                    .into(),
            );
        }

        let (lo_pct, hi_pct) = {
            let p1 = min_pct.clamp(1, 100);
            let p2 = max_pct.clamp(1, 100);
            (p1.min(p2), p1.max(p2))
        };
        let ratio = if lo_pct == hi_pct {
            lo_pct as f64 / 100.0
        } else {
            rng.gen_range((lo_pct as f64 / 100.0)..=(hi_pct as f64 / 100.0))
        };
        let max_takeable = a.takeable_count;
        let target_take = ((a.owned_indices.len() as f64) * ratio)
            .round()
            .clamp(1.0, max_takeable as f64) as usize;

        // 持ち出し対象を8近傍連結成分へ分け、中核化可能なマスを含む成分を優先して塊として抽出する
        let w = self.width;
        let mut keyed_components: Vec<((bool, bool, usize, usize), &Vec<usize>)> = a.takeable_components
            .iter()
            .map(|comp| {
                let has_fixed = comp.iter().any(|idx| a.fixed_core_set.contains(idx));
                let has_cand = comp.iter().any(|idx| a.candidate_set.contains(idx));
                let capable = has_fixed || has_cand;
                ((capable, has_fixed, comp.len(), comp[0]), comp)
            })
            .collect();
        keyed_components.sort_by(|(ka, _), (kb, _)| {
            kb.0.cmp(&ka.0)
                .then_with(|| kb.1.cmp(&ka.1))
                .then_with(|| kb.2.cmp(&ka.2))
                .then_with(|| ka.3.cmp(&kb.3))
        });

        let mut taken_set: HashSet<usize> = HashSet::with_capacity(target_take);

        for (comp_pos, (_, comp)) in keyed_components.into_iter().enumerate() {
            if taken_set.len() >= target_take {
                break;
            }
            if comp.len() <= target_take - taken_set.len() {
                taken_set.extend(comp.iter().copied());
                continue;
            }

            let comp_set: HashSet<usize> = comp.iter().copied().collect();
            let start_candidates: Vec<usize> = if comp_pos == 0 {
                let capable: Vec<usize> = comp
                    .iter()
                    .copied()
                    .filter(|idx| a.fixed_core_set.contains(idx) || a.candidate_set.contains(idx))
                    .collect();
                if capable.is_empty() {
                    comp.clone()
                } else {
                    capable
                }
            } else {
                comp.clone()
            };
            let start_idx = start_candidates[rng.gen_range(0..start_candidates.len())];
            self.grow_random_region(start_idx, target_take, &comp_set, &mut taken_set, rng);
        }
        let mut taken_indices: Vec<_> = taken_set.iter().copied().collect();

        // 持ち出された領土群のみを対象に確定中核と単一クラスタランダム中核化を決める
        let taken_fixed_cores: HashSet<usize> = taken_indices
            .iter()
            .copied()
            .filter(|idx| a.fixed_core_set.contains(idx))
            .collect();
        let taken_candidates: HashSet<usize> = taken_indices
            .iter()
            .copied()
            .filter(|idx| a.candidate_set.contains(idx))
            .collect();
        let (best_cluster, best_start_seeds) =
            self.select_best_core_cluster(&taken_fixed_cores, &taken_candidates);

        let mut selected_random_cores: HashSet<usize> = HashSet::new();
        if !best_cluster.is_empty() && !best_start_seeds.is_empty() {
            let core_ratio: f64 = rng.gen_range(0.20_f64..=0.50_f64);
            let raw_target = ((taken_candidates.len() as f64) * core_ratio).round() as usize;
            let target_count = if taken_fixed_cores.is_empty() {
                raw_target.max(1).min(best_cluster.len())
            } else {
                raw_target.min(best_cluster.len())
            };

            if target_count > 0 {
                let cluster_set: HashSet<usize> = best_cluster.iter().copied().collect();
                let start_idx = best_start_seeds[rng.gen_range(0..best_start_seeds.len())];
                self.grow_random_region(
                    start_idx,
                    target_count,
                    &cluster_set,
                    &mut selected_random_cores,
                    rng,
                );
            }
        }

        taken_indices.sort_unstable();
        let mut diffs: Vec<(u16, u16, Cell)> = Vec::with_capacity(taken_indices.len());
        let mut seceded_coords: Vec<(u16, u16)> = Vec::with_capacity(taken_indices.len());
        let mut fixed_core_count = 0u32;
        let mut random_core_count = 0u32;

        for &idx in &taken_indices {
            let x = (idx % w) as u16;
            let y = (idx / w) as u16;
            let old = self.cells[idx];
            let mut next = old;
            next.faction_id = new_fid;
            next.color_id = new_color_id;
            // 10層要塞の持ち逃げ防止のため層数は1へリセットし、自然中核化カウントもリセット
            next.layers = 1;
            next.set_assimilation_ticks(0);

            if taken_fixed_cores.contains(&idx) {
                next.set_core(true);
                next.old_core_faction = 0;
                next.set_old_core_ttl(0);
                fixed_core_count += 1;
            } else if selected_random_cores.contains(&idx) {
                next.set_core(true);
                next.old_core_faction = 0;
                next.set_old_core_ttl(0);
                random_core_count += 1;
            } else {
                next.set_core(false);
                // 第三勢力の有効な旧中核履歴のみ保持する
                let keep_third_party = old.old_core_faction != 0
                    && old.old_core_faction != orig_fid
                    && old.old_core_faction != new_fid
                    && old.old_core_ttl() > 0;
                if !keep_third_party {
                    next.old_core_faction = 0;
                    next.set_old_core_ttl(0);
                }
            }
            diffs.push((x, y, next));
            seceded_coords.push((x, y));
        }

        // 元勢力に残った自分の塗り記録は、再加入して残余を再分割持ち逃げできないようクリアする
        let mut cleared_painter_diffs: Vec<(u16, u16, u32)> = Vec::new();
        for &idx in &a.owned_indices {
            if taken_set.contains(&idx) || self.cell_painters[idx] == 0 {
                continue;
            }
            let x = (idx % w) as u16;
            let y = (idx / w) as u16;
            cleared_painter_diffs.push((x, y, 0));
        }

        let seceded_cell_count = taken_indices.len() as u32;
        let origin_remaining_territory = a.orig_total_terr.saturating_sub(seceded_cell_count);
        let origin_remaining_cores = a.orig_total_cores.saturating_sub(fixed_core_count);

        Ok(SecessionPlan {
            diffs,
            cleared_painter_diffs,
            seceded_coords,
            seceded_cell_count,
            new_core_count: fixed_core_count + random_core_count,
            fixed_core_count,
            random_core_count,
            origin_remaining_territory,
            origin_remaining_cores,
        })
    }
}

use super::*;
use super::sim_context::AutoPaintAttackDiscountState;

#[inline]
pub(in crate::state) fn auto_paint_adjacency_weight(adj_count: u8) -> u64 {
    AUTO_PAINT_ADJ_WEIGHTS[(adj_count as usize).min(8)]
}

/// 指定マスの 8 近傍をすべて走査し、自勢力陸マスの最良優先度 Tier（0: 中核直隣, 1: 中核連結・近距離, 2: 中核連結・遠距離, 3: 非中核飛び地隣）と隣接総数（1..=8）を返す
pub(in crate::state) fn compute_adjacent_tier_and_count(
    board: &Board,
    is_core_connected: &[bool],
    x: usize,
    y: usize,
    fid: u16,
    cost_cfg: &CostConfig,
    core_proximity: &HashMap<u16, super::preprocess::CoreProximityMask>,
) -> Option<(u8, u8)> {
    let w = board.width;
    let h = board.height;
    let target=board.cells[board.idx(x,y)].faction_id;
    let ids=board.support_ids(&fid,target);
    let mut best_tier: Option<u8> = None;
    let mut adj_count: u8 = 0;
    for (dx, dy) in AUTO_PAINT_DIRS_8 {
        let nx = x as isize + dx;
        let ny = y as isize + dy;
        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
            let nidx = board.idx(nx as usize, ny as usize);
            let nc = board.cells[nidx];
            if nc.is_land() && (nc.faction_id == fid || (target!=0 && ids.contains(&nc.faction_id))) {
                adj_count += 1;
                let tier = if nc.is_core() {
                    0
                } else if is_core_connected[nidx] {
                    1
                } else {
                    3
                };
                best_tier = Some(best_tier.map_or(tier, |b| b.min(tier)));
            }
        }
    }
    best_tier.map(|tier| {
        let resolved_tier = if tier == 1 && cost_cfg.core_distance_rate > 0.0 {
            let threshold = cost_cfg.core_distance_threshold as usize;
            let within = if ids.len() == 1 {
                core_proximity.get(&fid).map_or_else(
                    || board.is_within_core_distance(x, y, fid, threshold),
                    |mask| mask.is_within(x, y),
                )
            } else if ids.iter().all(|id| core_proximity.contains_key(id)) {
                // 中核なしの近距離扱いは、支援国全体で中核がない場合だけ。
                let mut masks = ids.iter().map(|id| &core_proximity[id]).filter(|m| m.has_cores).peekable();
                masks.peek().is_none() || masks.any(|mask| mask.is_within(x, y))
            } else {
                board.nearest_supported_core(x, y, ids, threshold).is_none_or(|d| d <= threshold)
            };
            if !within {
                2
            } else {
                tier
            }
        } else {
            tier
        };
        (resolved_tier, adj_count)
    })
}

/// 範囲指定自動塗りの飛び地候補から、中核距離しきい値内または最寄り中核に近いマスを優先して取り出す
#[allow(clippy::too_many_arguments)]
pub(super) const ENCLAVE_FULL_SCAN_LIMIT: usize = 256;

pub(in crate::state) fn pick_best_enclave_candidate(
    board: &Board,
    fid: u16,
    cost_cfg: &CostConfig,
    enclave_expand: &mut Vec<(usize, usize)>,
    adj_expand: &FactionCandidates,
    tried_adj: &HashSet<(usize, usize)>,
    tried_enclave: &HashSet<(usize, usize)>,
    start: std::time::Instant,
    rng: &mut impl Rng,
) -> Option<(usize, usize)> {
    if enclave_expand.is_empty() {
        return None;
    }
    let is_valid = |pos: &(usize, usize)| {
        !adj_expand.contains(pos) && !tried_adj.contains(pos) && !tried_enclave.contains(pos)
    };
    if cost_cfg.core_distance_rate <= 0.0 {
        while !enclave_expand.is_empty() {
                if expired(start) { return None; }
            let pick = rng.gen_range(0..enclave_expand.len());
            let pos = enclave_expand.swap_remove(pick);
            if is_valid(&pos) {
                return Some(pos);
            }
        }
        return None;
    }

    let threshold = cost_cfg.core_distance_threshold as usize;
    for pass in 0..2 {
        if enclave_expand.is_empty() {
            return None;
        }
        let mut best_idx: Option<usize> = None;
        let mut found_within = false;
        let mut near_count = 0usize;
        let mut best_dist = usize::MAX;
        let mut far_count = 0usize;

        if enclave_expand.len() <= ENCLAVE_FULL_SCAN_LIMIT {
            for (idx, &pos) in enclave_expand.iter().enumerate() {
                if expired(start) { return None; }
                if !is_valid(&pos) {
                    continue;
                }
                let Some(d) =
                    board.nearest_supported_core(pos.0, pos.1, board.support_ids(&fid,0), threshold)
                else {
                    return Some(enclave_expand.swap_remove(idx));
                };
                if d <= threshold {
                    near_count += 1;
                    if !found_within || rng.gen_range(0..near_count) == 0 {
                        found_within = true;
                        best_idx = Some(idx);
                    }
                } else if !found_within {
                    if d < best_dist {
                        best_dist = d;
                        far_count = 1;
                        best_idx = Some(idx);
                    } else if d == best_dist {
                        far_count += 1;
                        if rng.gen_range(0..far_count) == 0 {
                            best_idx = Some(idx);
                        }
                    }
                }
            }
            if let Some(idx) = best_idx {
                return Some(enclave_expand.swap_remove(idx));
            }
            enclave_expand.clear();
            return None;
        }

        let mut seen = HashSet::with_capacity(64);
        let mut sampled = 0usize;
        let mut attempts = 0usize;
        while attempts < 128 && sampled < 64 {
            if expired(start) { return None; }
            attempts += 1;
            let idx = rng.gen_range(0..enclave_expand.len());
            if !seen.insert(idx) {
                continue;
            }
            let pos = enclave_expand[idx];
            if !is_valid(&pos) {
                continue;
            }
            sampled += 1;
            let Some(d) =
                board.nearest_supported_core(pos.0, pos.1, board.support_ids(&fid,0), threshold)
            else {
                return Some(enclave_expand.swap_remove(idx));
            };
            if d <= threshold {
                near_count += 1;
                if !found_within || rng.gen_range(0..near_count) == 0 {
                    found_within = true;
                    best_idx = Some(idx);
                }
            } else if !found_within {
                if d < best_dist {
                    best_dist = d;
                    far_count = 1;
                    best_idx = Some(idx);
                } else if d == best_dist {
                    far_count += 1;
                    if rng.gen_range(0..far_count) == 0 {
                        best_idx = Some(idx);
                    }
                }
            }
        }
        if let Some(idx) = best_idx {
            return Some(enclave_expand.swap_remove(idx));
        }
        if pass == 0 {
            enclave_expand.retain(is_valid);
        }
    }
    None
}

/// Tier（0: 中核直隣, 1: 中核連結・近距離, 2: 中核連結・遠距離, 3: 非中核飛び地隣）× 隣接数別の O(1) 重み付き候補集合
#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(in crate::state) struct TieredCandidates {
    buckets: [[Vec<(usize, usize)>; 9]; 4],
    loc: HashMap<(usize, usize), (u8, u8, usize)>,
}

impl TieredCandidates {
    fn remove_at(&mut self, tier: u8, adj: u8, idx: usize) {
        let bucket = &mut self.buckets[tier as usize][adj as usize];
        bucket.swap_remove(idx);
        if idx < bucket.len() {
            let moved = bucket[idx];
            self.loc.insert(moved, (tier, adj, idx));
        }
    }

    pub(in crate::state) fn upsert(&mut self, pos: (usize, usize), tier: u8, adj: u8) -> Option<u8> {
        let clamped_tier = tier.min(3);
        let clamped_adj = adj.min(8);
        if let Some(&(old_tier, old_adj, old_idx)) = self.loc.get(&pos) {
            if old_tier == clamped_tier && old_adj == clamped_adj {
                return Some(old_tier);
            }
            self.remove_at(old_tier, old_adj, old_idx);
            let bucket = &mut self.buckets[clamped_tier as usize][clamped_adj as usize];
            let new_idx = bucket.len();
            bucket.push(pos);
            self.loc.insert(pos, (clamped_tier, clamped_adj, new_idx));
            return Some(old_tier);
        }
        let bucket = &mut self.buckets[clamped_tier as usize][clamped_adj as usize];
        let new_idx = bucket.len();
        bucket.push(pos);
        self.loc.insert(pos, (clamped_tier, clamped_adj, new_idx));
        None
    }

    pub(in crate::state) fn remove(&mut self, pos: &(usize, usize)) -> bool {
        let Some((tier, adj, idx)) = self.loc.remove(pos) else {
            return false;
        };
        self.remove_at(tier, adj, idx);
        true
    }

    pub(in crate::state) fn tier_total_weight(&self, tier: usize) -> u64 {
        if tier >= 4 {
            return 0;
        }
        (0usize..=8)
            .map(|adj| {
                (self.buckets[tier][adj].len() as u64) * auto_paint_adjacency_weight(adj as u8)
            })
            .sum()
    }

    pub(in crate::state) fn pop_weighted_in_tier<R: Rng>(
        &mut self,
        tier: usize,
        rng: &mut R,
    ) -> Option<((usize, usize), u8, u8)> {
        if tier >= 4 {
            return None;
        }
        let total_weight = self.tier_total_weight(tier);
        if total_weight == 0 {
            return None;
        }
        let mut r = rng.gen_range(0..total_weight);
        for adj in 0usize..=8 {
            let len = self.buckets[tier][adj].len();
            if len == 0 {
                continue;
            }
            let bw = (len as u64) * auto_paint_adjacency_weight(adj as u8);
            if r < bw {
                let bucket = &mut self.buckets[tier][adj];
                let idx = rng.gen_range(0..bucket.len());
                let pos = bucket.swap_remove(idx);
                if idx < bucket.len() {
                    let moved = bucket[idx];
                    self.loc.insert(moved, (tier as u8, adj as u8, idx));
                }
                self.loc.remove(&pos);
                return Some((pos, tier as u8, adj as u8));
            }
            r -= bw;
        }
        None
    }

    #[cfg(test)]
    pub(in crate::state) fn pop_weighted<R: Rng>(&mut self, rng: &mut R) -> Option<((usize, usize), u8, u8)> {
        for tier in [0, 1, 2, 3] {
            if let Some(found) = self.pop_weighted_in_tier(tier, rng) {
                return Some(found);
            }
        }
        None
    }

    #[cfg(test)]
    pub(in crate::state) fn contains(&self, pos: &(usize, usize)) -> bool {
        self.loc.contains_key(pos)
    }

    pub(in crate::state) fn is_empty(&self) -> bool {
        self.loc.is_empty()
    }
}

const ADJ_ATTEMPT_LIMIT: usize = 2000;

#[derive(Default)]
pub(super) struct AdjacentAttempts {
    failures: usize,
    last_reserved: Option<usize>,
}

impl AdjacentAttempts {
    pub(super) fn available(&self) -> bool {
        self.failures < ADJ_ATTEMPT_LIMIT
    }

    // 最後の3枠は各下位 Tier を一度ずつ先に探す。成功で失敗数が据え置かれても
    // 同じ優先枠は繰り返さず、新たに塗れるようになった上位候補を優先する。
    pub(super) fn tier_order(&self) -> [usize; 4] {
        let remaining = ADJ_ATTEMPT_LIMIT.saturating_sub(self.failures);
        if self.last_reserved == Some(remaining) {
            return [0, 1, 2, 3];
        }
        match remaining {
            3 => [1, 0, 2, 3],
            2 => [2, 0, 1, 3],
            1 => [3, 0, 1, 2],
            _ => [0, 1, 2, 3],
        }
    }

    pub(super) fn begin(&mut self) {
        // 支援オフなどで候補から除外しただけのマスには優先枠を使わない。
        self.last_reserved = Some(ADJ_ATTEMPT_LIMIT.saturating_sub(self.failures));
        self.failures += 1;
    }

    pub(super) fn succeed(&mut self) {
        self.failures -= 1;
    }
}

/// 敵地候補が直接隣接を持たず、同盟支援のみを通じて隣接しているか判定する
pub(in crate::state) fn is_support_only_enemy_candidate(
    board: &Board,
    x: usize,
    y: usize,
    fid: u16,
    owner_fid: u16,
) -> bool {
    owner_fid != 0
        && !board.has_adjacent_faction(x, y, fid)
        && board.support.contains_key(&(fid, owner_fid))
}

/// 所有勢力別（空き地=0 / 直接隣接の交戦敵勢力別 / 同盟支援専用の交戦敵勢力別）に
/// Tier × 隣接数バケットを管理する候補集合
#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(in crate::state) struct FactionCandidates {
    neutral: TieredCandidates,
    enemies: BTreeMap<u16, TieredCandidates>,
    support_enemies: BTreeMap<u16, TieredCandidates>,
    owner_by_pos: HashMap<(usize, usize), u16>,
    support_only_pos: HashSet<(usize, usize)>,
}

impl FactionCandidates {
    pub(in crate::state) fn upsert(
        &mut self,
        pos: (usize, usize),
        owner_fid: u16,
        tier: u8,
        adj: u8,
    ) -> Option<u8> {
        self.upsert_classified(pos, owner_fid, tier, adj, false)
    }

    pub(in crate::state) fn upsert_classified(
        &mut self,
        pos: (usize, usize),
        owner_fid: u16,
        tier: u8,
        adj: u8,
        is_support_only: bool,
    ) -> Option<u8> {
        let next_support_only = owner_fid != 0 && is_support_only;
        if let Some(&prev_owner) = self.owner_by_pos.get(&pos) {
            let prev_support_only = self.support_only_pos.contains(&pos);
            if prev_owner != owner_fid || prev_support_only != next_support_only {
                if prev_owner == 0 {
                    self.neutral.remove(&pos);
                } else {
                    let map = if prev_support_only {
                        &mut self.support_enemies
                    } else {
                        &mut self.enemies
                    };
                    if let Some(ec) = map.get_mut(&prev_owner) {
                        ec.remove(&pos);
                        if ec.is_empty() {
                            map.remove(&prev_owner);
                        }
                    }
                }
            }
        }
        self.owner_by_pos.insert(pos, owner_fid);
        if next_support_only {
            self.support_only_pos.insert(pos);
        } else {
            self.support_only_pos.remove(&pos);
        }
        if owner_fid == 0 {
            self.neutral.upsert(pos, tier, adj)
        } else if next_support_only {
            self.support_enemies
                .entry(owner_fid)
                .or_default()
                .upsert(pos, tier, adj)
        } else {
            self.enemies
                .entry(owner_fid)
                .or_default()
                .upsert(pos, tier, adj)
        }
    }

    pub(in crate::state) fn remove(&mut self, pos: &(usize, usize)) -> bool {
        let Some(owner) = self.owner_by_pos.remove(pos) else {
            return false;
        };
        let was_support_only = self.support_only_pos.remove(pos);
        if owner == 0 {
            self.neutral.remove(pos)
        } else {
            let map = if was_support_only {
                &mut self.support_enemies
            } else {
                &mut self.enemies
            };
            if let Some(ec) = map.get_mut(&owner) {
                let removed = ec.remove(pos);
                if ec.is_empty() {
                    map.remove(&owner);
                }
                removed
            } else {
                false
            }
        }
    }

    pub(in crate::state) fn remove_enemy_faction(&mut self, enemy_fid: u16) {
        if enemy_fid == 0 {
            return;
        }
        if let Some(ec) = self.enemies.remove(&enemy_fid) {
            for pos in ec.loc.keys() {
                self.owner_by_pos.remove(pos);
                self.support_only_pos.remove(pos);
            }
        }
        if let Some(ec) = self.support_enemies.remove(&enemy_fid) {
            for pos in ec.loc.keys() {
                self.owner_by_pos.remove(pos);
                self.support_only_pos.remove(pos);
            }
        }
    }

    pub(in crate::state) fn contains(&self, pos: &(usize, usize)) -> bool {
        self.owner_by_pos.contains_key(pos)
    }

    pub(in crate::state) fn is_empty(&self) -> bool {
        self.owner_by_pos.is_empty()
    }

    #[cfg(test)]
    pub(in crate::state) fn support_only_len(&self) -> usize {
        self.support_only_pos.len()
    }

    pub(in crate::state) fn has_enemy_for(
        &self,
        target_enemy: Option<u16>,
        include_support_only: bool,
    ) -> bool {
        let has_in = |map: &BTreeMap<u16, TieredCandidates>| match target_enemy {
            Some(tfid) => map.get(&tfid).is_some_and(|c| !c.is_empty()),
            None => map.values().any(|c| !c.is_empty()),
        };
        has_in(&self.enemies) || (include_support_only && has_in(&self.support_enemies))
    }

    /// デフォルト方針：空き地と全交戦敵勢力を区別せず Tier × 隣接数重みで抽選する（初期中核枠残存時は Tier 0 の空き地を優先）
    pub(in crate::state) fn pop_weighted_default<R: Rng>(
        &mut self,
        prefer_tier0_neutral: bool,
        order: [usize; 4],
        include_support_only: bool,
        rng: &mut R,
    ) -> Option<((usize, usize), u8, u8)> {
        for tier in order {
            let neutral_w = self.neutral.tier_total_weight(tier);
            if tier == 0 && prefer_tier0_neutral && neutral_w > 0 {
                if let Some((pos, t, a)) = self.neutral.pop_weighted_in_tier(tier, rng) {
                    self.owner_by_pos.remove(&pos);
                    self.support_only_pos.remove(&pos);
                    return Some((pos, t, a));
                }
            }
            let direct_w: u64 = self
                .enemies
                .values()
                .map(|c| c.tier_total_weight(tier))
                .sum();
            let support_w: u64 = if include_support_only {
                self.support_enemies
                    .values()
                    .map(|c| c.tier_total_weight(tier))
                    .sum()
            } else {
                0
            };
            let total_w = neutral_w + direct_w + support_w;
            if total_w == 0 {
                continue;
            }
            let mut r = rng.gen_range(0..total_w);
            if r < neutral_w {
                if let Some((pos, t, a)) = self.neutral.pop_weighted_in_tier(tier, rng) {
                    self.owner_by_pos.remove(&pos);
                    self.support_only_pos.remove(&pos);
                    return Some((pos, t, a));
                }
            }
            r -= neutral_w;
            let (use_support, rem) = if r < direct_w {
                (false, r)
            } else {
                (true, r - direct_w)
            };
            let mut rem_r = rem;
            let map = if use_support {
                &mut self.support_enemies
            } else {
                &mut self.enemies
            };
            let mut picked_fid = None;
            for (&fid, ec) in map.iter() {
                let w = ec.tier_total_weight(tier);
                if w == 0 {
                    continue;
                }
                if rem_r < w {
                    picked_fid = Some(fid);
                    break;
                }
                rem_r -= w;
            }
            if let Some(fid) = picked_fid {
                if let Some(ec) = map.get_mut(&fid) {
                    if let Some((pos, t, a)) = ec.pop_weighted_in_tier(tier, rng) {
                        if ec.is_empty() {
                            map.remove(&fid);
                        }
                        self.owner_by_pos.remove(&pos);
                        self.support_only_pos.remove(&pos);
                        return Some((pos, t, a));
                    }
                }
            }
        }
        None
    }

    /// 侵攻方針：指定敵勢力（または全交戦敵勢力）のみから Tier × 隣接数重みで抽選する（空き地は対象外）
    pub(in crate::state) fn pop_weighted_invade<R: Rng>(
        &mut self,
        target_enemy: Option<u16>,
        order: [usize; 4],
        include_support_only: bool,
        rng: &mut R,
    ) -> Option<((usize, usize), u8, u8)> {
        if let Some(tfid) = target_enemy {
            for tier in order {
                let direct_w = self
                    .enemies
                    .get(&tfid)
                    .map_or(0, |ec| ec.tier_total_weight(tier));
                let support_w = if include_support_only {
                    self.support_enemies
                        .get(&tfid)
                        .map_or(0, |ec| ec.tier_total_weight(tier))
                } else {
                    0
                };
                let total_w = direct_w + support_w;
                if total_w == 0 {
                    continue;
                }
                let use_support = rng.gen_range(0..total_w) >= direct_w;
                let map = if use_support {
                    &mut self.support_enemies
                } else {
                    &mut self.enemies
                };
                if let Some((pos, t, a)) = map
                    .get_mut(&tfid)
                    .and_then(|ec| ec.pop_weighted_in_tier(tier, rng))
                {
                    if map.get(&tfid).is_some_and(|ec| ec.is_empty()) {
                        map.remove(&tfid);
                    }
                    self.owner_by_pos.remove(&pos);
                    self.support_only_pos.remove(&pos);
                    return Some((pos, t, a));
                }
            }
            return None;
        }
        for tier in order {
            let direct_w: u64 = self
                .enemies
                .values()
                .map(|c| c.tier_total_weight(tier))
                .sum();
            let support_w: u64 = if include_support_only {
                self.support_enemies
                    .values()
                    .map(|c| c.tier_total_weight(tier))
                    .sum()
            } else {
                0
            };
            let total_w = direct_w + support_w;
            if total_w == 0 {
                continue;
            }
            let r = rng.gen_range(0..total_w);
            let (use_support, mut rem_r) = if r < direct_w {
                (false, r)
            } else {
                (true, r - direct_w)
            };
            let map = if use_support {
                &mut self.support_enemies
            } else {
                &mut self.enemies
            };
            let mut picked_fid = None;
            for (&fid, ec) in map.iter() {
                let w = ec.tier_total_weight(tier);
                if w == 0 {
                    continue;
                }
                if rem_r < w {
                    picked_fid = Some(fid);
                    break;
                }
                rem_r -= w;
            }
            if let Some(fid) = picked_fid {
                if let Some(ec) = map.get_mut(&fid) {
                    if let Some((pos, t, a)) = ec.pop_weighted_in_tier(tier, rng) {
                        if ec.is_empty() {
                            map.remove(&fid);
                        }
                        self.owner_by_pos.remove(&pos);
                        self.support_only_pos.remove(&pos);
                        return Some((pos, t, a));
                    }
                }
            }
        }
        None
    }

    pub(in crate::state) fn restore_deferred(
        &mut self,
        board: &Board,
        is_core_connected: &[bool],
        fid: u16,
        cost_cfg: &CostConfig,
        core_proximity: &HashMap<u16, super::preprocess::CoreProximityMask>,
        wars: &HashSet<(i64, i64)>,
        deferred: Vec<(usize, usize)>,
    ) {
        for pos in deferred {
            let c = board.cells[board.idx(pos.0, pos.1)];
            if c.is_land()
                && c.faction_id != fid
                && (c.faction_id == 0 || wars.contains(&war_pair(fid, c.faction_id)))
            {
                if let Some((tier, adj)) = compute_adjacent_tier_and_count(
                    board,
                    is_core_connected,
                    pos.0,
                    pos.1,
                    fid,
                    cost_cfg,
                    core_proximity,
                ) {
                    let is_support_only =
                        is_support_only_enemy_candidate(board, pos.0, pos.1, fid, c.faction_id);
                    self.upsert_classified(pos, c.faction_id, tier, adj, is_support_only);
                }
            }
        }
    }
}

/// 所有権変更のあった勢力および隣接勢力のみリビジョンを加算し、無関係な防衛キャッシュ無効化を防ぐ
pub(in crate::state) fn bump_ownership_rev_around(
    board: &Board,
    tx: usize,
    ty: usize,
    prev_fid: u16,
    new_fid: u16,
    faction_ownership_rev: &mut HashMap<u16, u64>,
) {
    let mut touched = [0u16; 10];
    let mut len = 0usize;
    let mut push_fid = |fid: u16| {
        if fid == 0 || touched[..len].contains(&fid) {
            return;
        }
        if len < touched.len() {
            touched[len] = fid;
            len += 1;
        }
    };
    push_fid(prev_fid);
    push_fid(new_fid);
    let w = board.width;
    let h = board.height;
    for (dx, dy) in AUTO_PAINT_DIRS_8 {
        let nx = tx as isize + dx;
        let ny = ty as isize + dy;
        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
            let nc = board.cells[board.idx(nx as usize, ny as usize)];
            if nc.is_land() && nc.faction_id != 0 {
                push_fid(nc.faction_id);
            }
        }
    }
    for &fid in &touched[..len] {
        *faction_ownership_rev.entry(fid).or_insert(0) += 1;
    }
}

/// 海域IDごとの沿岸陸地セル一覧（遅延構築・1ティック内共有キャッシュ）
#[derive(Default)]
pub(in crate::state) struct SeaCoastalLandIndex {
    built: bool,
    has_sea: bool,
    by_sea: HashMap<u32, Vec<(usize, usize)>>,
}

impl SeaCoastalLandIndex {
    pub(in crate::state) fn ensure_built(&mut self, board: &Board) {
        if self.built {
            return;
        }
        self.built = true;
        let topo = board.get_or_build_terrain_topology();
        self.has_sea = topo.has_sea;
        if !topo.has_sea || topo.sea_region_id.len() != board.cells.len() {
            return;
        }
        let w = board.width;
    let h = board.height;
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                if !board.cells[row + x].is_land() {
                    continue;
                }
                let mut seas = [0u32; 4];
                let mut len = 0usize;
                crate::board::for_each_adjacent_sea_region(
                    &topo.sea_region_id,
                    w,
                    h,
                    x,
                    y,
                    |sid| {
                        if !seas[..len].contains(&sid) {
                            seas[len] = sid;
                            len += 1;
                        }
                    },
                );
                for &sid in &seas[..len] {
                    self.by_sea.entry(sid).or_default().push((x, y));
                }
            }
        }
    }
}

/// 指定勢力が4近傍で接している海域IDごとに、自勢力沿岸マス座標一覧を収集する
pub(super) fn expired(start: std::time::Instant) -> bool {
    start.elapsed() >= std::time::Duration::from_millis(MAX_AUTO_PAINT_TICK_DURATION_MS)
}

fn collect_faction_sea_ports(
    board: &Board,
    owned_cells: &[(usize, usize)],
    fid: u16,
    start: std::time::Instant,
) -> Option<HashMap<u32, Vec<(usize, usize)>>> {
    let mut ports_by_sea: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
    let topo = board.get_or_build_terrain_topology();
    if !topo.has_sea || topo.sea_region_id.len() != board.cells.len() {
        return Some(ports_by_sea);
    }
    let w = board.width;
    let h = board.height;
    let mut seen: HashSet<usize> = HashSet::new();
    for (i, &(x, y)) in owned_cells.iter().enumerate() {
        if i % 64 == 0 && expired(start) { return None; }
        if x >= w || y >= h {
            continue;
        }
        let idx = board.idx(x, y);
        if !seen.insert(idx) {
            continue;
        }
        let c = board.cells[idx];
        if !c.is_land() || c.faction_id != fid {
            continue;
        }
        let mut seas = [0u32; 4];
        let mut len = 0usize;
        crate::board::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, x, y, |sid| {
            if !seas[..len].contains(&sid) {
                seas[len] = sid;
                len += 1;
            }
        });
        for &sid in &seas[..len] {
            ports_by_sea.entry(sid).or_default().push((x, y));
        }
    }
    Some(ports_by_sea)
}

const PORT_GRID_CHUNK_SIZE: usize = 16;
const PORT_GRID_THRESHOLD: usize = 64;

enum PortDistanceIndex {
    Linear(Vec<(usize, usize)>),
    Grid {
        chunks_x: usize,
        chunks_y: usize,
        buckets: Vec<Vec<(usize, usize)>>,
    },
}

impl PortDistanceIndex {
    fn from_ports(ports: Vec<(usize, usize)>, board_width: usize, board_height: usize, start: std::time::Instant) -> Option<Self> {
        if ports.len() <= PORT_GRID_THRESHOLD || board_width == 0 || board_height == 0 {
            return Some(Self::Linear(ports));
        }
        let chunks_x = board_width.div_ceil(PORT_GRID_CHUNK_SIZE);
        let chunks_y = board_height.div_ceil(PORT_GRID_CHUNK_SIZE);
        let mut buckets = vec![Vec::new(); chunks_x * chunks_y];
        for (i, (px, py)) in ports.into_iter().enumerate() {
            if i % 64 == 0 && expired(start) { return None; }
            let cx = (px / PORT_GRID_CHUNK_SIZE).min(chunks_x - 1);
            let cy = (py / PORT_GRID_CHUNK_SIZE).min(chunks_y - 1);
            buckets[cy * chunks_x + cx].push((px, py));
        }
        Some(Self::Grid {
            chunks_x,
            chunks_y,
            buckets,
        })
    }

    /// `(x, y)` から最も近い港までのチェビシェフ距離を返す（`dist_cap` 超は打ち切り）
    fn min_chebyshev_dist(&self, x: usize, y: usize, dist_cap: usize) -> usize {
        match self {
            Self::Linear(ports) => min_chebyshev_dist_to_ports(x, y, ports),
            Self::Grid {
                chunks_x,
                chunks_y,
                buckets,
            } => {
                let cx_cnt = *chunks_x;
                let cy_cnt = *chunks_y;
                let cx0 = (x / PORT_GRID_CHUNK_SIZE).min(cx_cnt - 1);
                let cy0 = (y / PORT_GRID_CHUNK_SIZE).min(cy_cnt - 1);
                let max_ring = cx0
                    .max(cx_cnt - 1 - cx0)
                    .max(cy0.max(cy_cnt - 1 - cy0));
                let mut best = usize::MAX;
                let scan_bucket = |cx: usize, cy: usize, best: &mut usize| {
                    let bucket = &buckets[cy * cx_cnt + cx];
                    for &(px, py) in bucket {
                        let d = px.abs_diff(x).max(py.abs_diff(y));
                        if d < *best {
                            *best = d;
                            if d <= 2 {
                                return true;
                            }
                        }
                    }
                    false
                };
                for r in 0..=max_ring {
                    let min_possible = if r == 0 {
                        0
                    } else {
                        (r - 1) * PORT_GRID_CHUNK_SIZE + 1
                    };
                    if min_possible >= best || min_possible > dist_cap {
                        break;
                    }
                    let x_min = cx0.saturating_sub(r);
                    let x_max = (cx0 + r).min(cx_cnt - 1);
                    let y_min = cy0.saturating_sub(r);
                    let y_max = (cy0 + r).min(cy_cnt - 1);
                    if r == 0 {
                        if scan_bucket(cx0, cy0, &mut best) {
                            break;
                        }
                        continue;
                    }
                    for cx in x_min..=x_max {
                        if cy0 >= r && scan_bucket(cx, y_min, &mut best) {
                            return best;
                        }
                        if cy0 + r < cy_cnt && y_max != y_min && scan_bucket(cx, y_max, &mut best) {
                            return best;
                        }
                    }
                    let inner_y_start = if cy0 >= r { y_min + 1 } else { y_min };
                    let inner_y_end = if cy0 + r < cy_cnt { y_max } else { y_max + 1 };
                    for cy in inner_y_start..inner_y_end {
                        if cx0 >= r && scan_bucket(x_min, cy, &mut best) {
                            return best;
                        }
                        if cx0 + r < cx_cnt && x_max != x_min && scan_bucket(x_max, cy, &mut best) {
                            return best;
                        }
                    }
                }
                best
            }
        }
    }
}

#[inline]
fn min_chebyshev_dist_to_ports(x: usize, y: usize, ports: &[(usize, usize)]) -> usize {
    let mut best = usize::MAX;
    for &(px, py) in ports {
        let d = px.abs_diff(x).max(py.abs_diff(y));
        if d < best {
            best = d;
            if d <= 2 {
                break;
            }
        }
    }
    best
}

#[inline]
fn overseas_cell_cost_lower_bound(
    c: crate::board::Cell,
    discount_state: AutoPaintAttackDiscountState,
    cost_cfg: &CostConfig,
    max_normal_discount_pct: u8,
) -> i64 {
    if c.faction_id == 0 {
        i64::from(cost_cfg.claim_cost)
    } else {
        let layers = c.layers.max(1) as f64;
        let mult = if c.is_core() {
            cost_cfg.enemy_core_multiplier
        } else {
            cost_cfg.enemy_normal_multiplier
        };
        let raw = (layers * (cost_cfg.claim_cost as f64) * mult - 1e-9)
            .ceil()
            .max(1.0) as u16;
        let max_disc = if c.is_core() {
            0
        } else {
            max_normal_discount_pct
        };
        // 累積消費の最低1 APと丸めにより、追加消費が0 APになる場合もある。
        discount_state.min_next_enemy_step_cost(raw, max_disc)
    }
}

/// 同一Tick内で海越え候補探索の港距離インデックスとAP不足結果をキャッシュする
#[derive(Default)]
pub(in crate::state) struct OverseasPortCache {
    /// fid -> (faction_ownership_rev, sorted_sea_ids, port_index_by_sea)
    ports_by_faction: HashMap<u16, (u64, Vec<u32>, HashMap<u32, PortDistanceIndex>)>,
    /// (fid, is_invade, enemy_only, effective_target_fid) -> (board_mut_rev, max_failed_cap_ap)
    none_cap_by_query: HashMap<(u16, bool, bool, Option<u16>, bool), (u64, i64)>,
}

impl OverseasPortCache {
    pub(super) fn prepare_allies(
        &mut self, board: &Board, fid: u16,
        owned: &HashMap<u16, Vec<(usize, usize)>>, revisions: &HashMap<u16, u64>,
        start: std::time::Instant,
    ) -> bool {
        for &ally in board.support_ids(&fid, 0) {
            if ally == fid { continue; }
            let cells = owned.get(&ally).map(Vec::as_slice).unwrap_or_default();
            if self.get_or_build_ports(board, cells, ally, revisions.get(&ally).copied().unwrap_or(0), start).is_none() { return false; }
        }
        true
    }

    fn ports(&self, fid: u16, sea: u32) -> Option<&PortDistanceIndex> {
        self.ports_by_faction.get(&fid)?.2.get(&sea)
    }

    fn get_or_build_ports(
        &mut self,
        board: &Board,
        owned_cells: &[(usize, usize)],
        fid: u16,
        fid_rev: u64,
        start: std::time::Instant,
    ) -> Option<(&[u32], &HashMap<u32, PortDistanceIndex>)> {
        if expired(start) { return None; }
        let needs_rebuild = self
            .ports_by_faction
            .get(&fid)
            .map_or(true, |(rev, _, _)| *rev != fid_rev);
        if needs_rebuild {
            let own_ports_by_sea = collect_faction_sea_ports(board, owned_cells, fid, start)?;
            let mut sea_ids: Vec<u32> = own_ports_by_sea.keys().copied().collect();
            sea_ids.sort_unstable();
            let w = board.width;
            let h = board.height;
            let mut port_index_by_sea = HashMap::new();
            for (sid, ports) in own_ports_by_sea {
                if expired(start) { return None; }
                port_index_by_sea.insert(sid, PortDistanceIndex::from_ports(ports, w, h, start)?);
            }
            self.ports_by_faction
                .insert(fid, (fid_rev, sea_ids, port_index_by_sea));
        }
        let (_, sea_ids, port_index_by_sea) = &self.ports_by_faction[&fid];
        Some((sea_ids.as_slice(), port_index_by_sea))
    }
}

const MAX_OVERSEAS_EVAL_TOTAL: usize = 2048;
const MAX_OVERSEAS_EVAL_AFTER_FOUND: usize = 256;

pub(super) fn overseas_scan_offset(len: usize, round: usize) -> usize {
    let blocks = len.div_ceil(MAX_OVERSEAS_EVAL_TOTAL).max(1);
    (round % blocks) * MAX_OVERSEAS_EVAL_TOTAL
}

#[derive(Debug)]
pub(super) enum OverseasStop {
    Incomplete,
    Unaffordable,
}

/// 通常モード用：同一海域の対岸沿岸マス（空き地または交戦中敵地）から、必要AP最小・自勢力沿岸近距離優先で1マスを選ぶ
#[allow(clippy::too_many_arguments)]
pub(super) fn pick_best_overseas_candidate<R, F>(
    board: &Board,
    sea_index: &mut SeaCoastalLandIndex,
    port_cache: &mut OverseasPortCache,
    launch_seas: &HashSet<(u16, u32)>,
    owned_cells: &[(usize, usize)],
    fid: u16,
    fid_rev: u64,
    board_mut_rev: u64,
    scan_round: usize,
    wars: &HashSet<(i64, i64)>,
    is_invade: bool,
    enemy_only: bool,
    effective_target_fid: Option<u16>,
    deferred_set: &HashSet<(usize, usize)>,
    cap_ap: i64,
    check_unaffordable: bool,
    cost_cfg: &CostConfig,
    max_normal_discount_pct: u8,
    discount_state: AutoPaintAttackDiscountState,
    sim_started: std::time::Instant,
    mut eval_cost_fn: F,
    rng: &mut R,
) -> Result<Option<(usize, usize)>, OverseasStop>
where
    R: Rng,
    F: FnMut(usize, usize) -> Option<i64>,
{
    // 予算超過は防衛を見送る根拠にだけ使い、取得候補の順位・探索枠には含めない。
    let mut unaffordable = false;
    if cap_ap < 0 || (owned_cells.is_empty() && !board.support.contains_key(&(fid, 0))) {
        return Ok(None);
    }
    // 中立地には中核連結港が必要。敵沿岸の奪取資格は別なので距離索引は共有のまま残す。
    let restrict_neutral = board.disable_alliance_support && !is_invade && !enemy_only;
    let neutral_only = restrict_neutral && !wars.iter().any(|&(a, b)| a == i64::from(fid) || b == i64::from(fid));
    if neutral_only && launch_seas.is_empty() {
        return Ok(None);
    }
    // 同じ勢力でもユーザーごとに探索可能な港が異なる。
    let use_allied_ports = !board.disable_alliance_support && board.support.contains_key(&(fid, 0));
    let query_key = (fid, is_invade, enemy_only, effective_target_fid, use_allied_ports);
    // 割引の累積状態に依存する探索結果は他のユーザーと共有しない。
    let cacheable = !check_unaffordable && deferred_set.is_empty() && discount_state.is_empty();
    if cacheable {
        if let Some(&(cached_rev, failed_cap)) = port_cache.none_cap_by_query.get(&query_key) {
            if cached_rev == board_mut_rev && cap_ap <= failed_cap {
                return Ok(None);
            }
        }
    }
    sea_index.ensure_built(board);
    if !sea_index.has_sea {
        return Ok(None);
    }
    port_cache.get_or_build_ports(board, owned_cells, fid, fid_rev, sim_started).ok_or(OverseasStop::Incomplete)?;
    let mut all_seas = Vec::new();
    let own_seas = &port_cache.ports_by_faction[&fid].1;
    // 距離索引には孤立沿岸も含む。隣接補給は正式評価と同じ中核連結港で判定する。
    let sea_ids = if use_allied_ports {
        all_seas.extend_from_slice(own_seas);
        for (&(actor, enemy), ids) in &board.support {
            if actor != fid || enemy == 0 || effective_target_fid.is_some_and(|id| id != enemy) {
                continue;
            }
            for &ally in ids.iter().filter(|&&id| id != fid) {
                if let Some((_, seas, _)) = port_cache.ports_by_faction.get(&ally) {
                    all_seas.extend_from_slice(seas);
                }
            }
        }
        all_seas.sort_unstable();
        all_seas.dedup();
        &all_seas
    } else { own_seas };
    if sea_ids.is_empty() {
        return Ok(None);
    }

    let mut seen_pos: HashSet<(usize, usize)> = HashSet::new();
    let mut best_key: Option<(i64, usize)> = None;
    let mut best_pos: Option<(usize, usize)> = None;
    let mut tie_count: usize = 0;

    let topo = board.get_or_build_terrain_topology();
    let w = board.width;
    let h = board.height;
    let duration_limit = std::time::Duration::from_millis(MAX_AUTO_PAINT_TICK_DURATION_MS);
    let mut checked_cells = 0usize;
    let mut eval_calls = 0usize;
    let mut eval_calls_after_found = 0usize;
    let mut timed_out = false;
    let mut truncated_by_eval_cap = false;

    // 複数海域を一続きの候補列として巡回し、先頭の高コスト候補による毎回の打ち切りを防ぐ。
    let coasts = sea_ids.iter().filter_map(|&sid| {
        let neutral_ok = !restrict_neutral || launch_seas.contains(&(fid, sid));
        if neutral_only && !neutral_ok {
            return None;
        }
        sea_index.by_sea.get(&sid).map(|cells| (cells, neutral_ok))
    });
    let mut remaining: usize = coasts.clone().map(|(cells, _)| cells.len()).sum();
    let mut offset = overseas_scan_offset(remaining, scan_round);
    for (cells, neutral_ok) in coasts.cycle() {
        if remaining == 0 || timed_out || truncated_by_eval_cap {
            break;
        }
        let start = offset.min(cells.len());
        offset -= start;
        let count = remaining.min(cells.len() - start);
        remaining -= count;
        for &(cx, cy) in &cells[start..start + count] {
            checked_cells += 1;
            if checked_cells % 64 == 0 && sim_started.elapsed() >= duration_limit {
                timed_out = true;
                break;
            }
            let c = board.cells[board.idx(cx, cy)];
            if !c.is_land() || c.faction_id == fid {
                continue;
            }
            if c.faction_id == 0 {
                if is_invade || enemy_only || !neutral_ok {
                    continue;
                }
            } else {
                if !wars.contains(&war_pair(fid, c.faction_id)) {
                    continue;
                }
                if effective_target_fid.is_some_and(|tf| c.faction_id != tf) {
                    continue;
                }
            }
            if deferred_set.contains(&(cx, cy)) || !seen_pos.insert((cx, cy)) {
                continue;
            }
            // 安価なAP下限による枝刈りを、補給BFSより先に行う
            let lower_bound =
                overseas_cell_cost_lower_bound(c, discount_state, cost_cfg, max_normal_discount_pct);
            if lower_bound > cap_ap && (!check_unaffordable || unaffordable || best_pos.is_some()) {
                continue;
            }
            if let Some((best_cost, _)) = best_key {
                if lower_bound > best_cost {
                    continue;
                }
            }
            if board.has_supplied_adjacent_faction(cx, cy, fid, Some(launch_seas)) {
                continue;
            }
            // 複数海域に接する対岸マスは、自勢力が港を持つ全隣接海域のうち最短の距離を採用する
            let mut adj_seas = [0u32; 4];
            let mut adj_sea_len = 0usize;
            crate::board::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, cx, cy, |asid| {
                if !adj_seas[..adj_sea_len].contains(&asid) {
                    adj_seas[adj_sea_len] = asid;
                    adj_sea_len += 1;
                }
            });
            let dist_cap = best_key
                .and_then(|(bc, bd)| (lower_bound == bc).then_some(bd))
                .unwrap_or(usize::MAX);
            let mut sea_dist = usize::MAX;
            // 空き地は自勢力港のみ。敵地ではその相手への共同参戦国に絞る。
            let sources = if c.faction_id == 0 { std::slice::from_ref(&fid) }
                else { board.support_ids(&fid, c.faction_id) };
            for &source in sources {
                for &asid in &adj_seas[..adj_sea_len] {
                    if let Some(index) = port_cache.ports(source, asid) {
                        sea_dist = sea_dist.min(index.min_chebyshev_dist(cx, cy, sea_dist.min(dist_cap)));
                    }
                }
            }
            if sea_dist == usize::MAX {
                continue;
            }
            if let Some(bk) = best_key {
                if (lower_bound, sea_dist) > bk {
                    continue;
                }
            }

            // 中核距離ペナルティ等で下界枝刈りが効きにくい盤面でも、1ユーザーがTick予算全体を使い切らないよう詳細評価回数を制限する
            if eval_calls >= MAX_OVERSEAS_EVAL_TOTAL
                || (best_pos.is_some() && eval_calls_after_found >= MAX_OVERSEAS_EVAL_AFTER_FOUND)
            {
                truncated_by_eval_cap = true;
                break;
            }
            eval_calls += 1;
            if best_pos.is_some() {
                eval_calls_after_found += 1;
            }
            let Some(eff_cost) = eval_cost_fn(cx, cy) else {
                continue;
            };
            if eff_cost > cap_ap {
                unaffordable = true;
                continue;
            }
            let key = (eff_cost, sea_dist);
            match best_key {
                None => {
                    best_key = Some(key);
                    best_pos = Some((cx, cy));
                    tie_count = 1;
                }
                Some(bk) if key < bk => {
                    best_key = Some(key);
                    best_pos = Some((cx, cy));
                    tie_count = 1;
                }
                Some(bk) if key == bk => {
                    tie_count += 1;
                    if rng.gen_range(0..tie_count) == 0 {
                        best_pos = Some((cx, cy));
                    }
                }
                _ => {}
            }
        }
    }

    if best_pos.is_none() && !timed_out && !truncated_by_eval_cap && cacheable {
        port_cache
            .none_cap_by_query
            .entry(query_key)
            .and_modify(|(rev, failed_cap)| {
                if *rev != board_mut_rev || cap_ap > *failed_cap {
                    *rev = board_mut_rev;
                    *failed_cap = cap_ap;
                }
            })
            .or_insert((board_mut_rev, cap_ap));
    }

    // 探索の打ち切りや合法な予算超過候補を「拡張先なし」と誤認して防衛に切り替えない。
    if best_pos.is_none() && (timed_out || truncated_by_eval_cap) {
        return Err(OverseasStop::Incomplete);
    }
    if best_pos.is_none() && check_unaffordable && unaffordable {
        return Err(OverseasStop::Unaffordable);
    }
    Ok(best_pos)
}

/// 範囲モード用：指定範囲内の非隣接な戦争中敵沿岸マスから、海越え奪取可能かつ必要AP最小の1マスを選ぶ
#[allow(clippy::too_many_arguments)]
pub(super) fn pick_best_overseas_enemy_candidate<R, F>(
    board: &Board,
    port_cache: &mut OverseasPortCache,
    owned_cells: &[(usize, usize)],
    fid: u16,
    fid_rev: u64,
    wars: &HashSet<(i64, i64)>,
    overseas_enemy_expand: &mut Vec<(usize, usize)>,
    adj_expand: &FactionCandidates,
    tried_adj: &HashSet<(usize, usize)>,
    tried_overseas: &HashSet<(usize, usize)>,
    cap_ap: i64,
    cost_cfg: &CostConfig,
    max_normal_discount_pct: u8,
    discount_state: AutoPaintAttackDiscountState,
    sim_started: std::time::Instant,
    mut eval_cost_fn: F,
    rng: &mut R,
) -> Option<(usize, usize)>
where
    R: Rng,
    F: FnMut(usize, usize) -> Option<i64>,
{
    if cap_ap < 0 || overseas_enemy_expand.is_empty() {
        return None;
    }
    let topo = board.get_or_build_terrain_topology();
    if !topo.has_sea || topo.sea_region_id.len() != board.cells.len() {
        return None;
    }
    let (_, port_index_by_sea) =
        port_cache.get_or_build_ports(board, owned_cells, fid, fid_rev, sim_started)?;
    if port_index_by_sea.is_empty() && !board.support.contains_key(&(fid,0)) {
        return None;
    }

    let w = board.width;
    let h = board.height;
    let duration_limit = std::time::Duration::from_millis(MAX_AUTO_PAINT_TICK_DURATION_MS);
    let mut best_idx: Option<usize> = None;
    let mut best_cost: i64 = i64::MAX;
    let mut tie_count: usize = 0;
    let mut eval_calls: usize = 0;
    let mut eval_calls_after_found: usize = 0;

    let mut idx = 0usize;
    while idx < overseas_enemy_expand.len() {
        if sim_started.elapsed() >= duration_limit {
            return None;
        }
        let (x, y) = overseas_enemy_expand[idx];
        let invalid_or_done = if adj_expand.contains(&(x, y))
            || tried_adj.contains(&(x, y))
            || tried_overseas.contains(&(x, y))
            || x >= w
            || y >= h
        {
            true
        } else {
            let c = board.cells[board.idx(x, y)];
            !c.is_land()
                || c.faction_id == 0
                || c.faction_id == fid
                || !wars.contains(&war_pair(fid, c.faction_id))
        };
        if invalid_or_done {
            // 無効・試行済みとなった候補は次回ステップの再走査を省くためその場で除去する
            overseas_enemy_expand.swap_remove(idx);
            let moved_from = overseas_enemy_expand.len();
            if best_idx == Some(moved_from) {
                best_idx = Some(idx);
            }
            continue;
        }
        let c = board.cells[board.idx(x, y)];
        // 自勢力が同じ海域に港を持たない敵沿岸は高価なアクション評価の前に弾く（後続ステップで港を獲得し得るためリストには残す）
        let mut shares_sea = false;
        crate::board::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, x, y, |sid| {
            if board.support_ids(&fid, c.faction_id).iter().any(|&id| port_cache.ports(id, sid).is_some()) {
                shares_sea = true;
            }
        });
        if !shares_sea {
            idx += 1;
            continue;
        }
        let lower_bound =
            overseas_cell_cost_lower_bound(c, discount_state, cost_cfg, max_normal_discount_pct);
        if lower_bound > cap_ap || lower_bound > best_cost {
            idx += 1;
            continue;
        }
        // 通常モードと同様に詳細評価回数を上限で打ち切り、1ユーザーがTick予算とaction_mutexを占有するのを防ぐ
        if eval_calls >= MAX_OVERSEAS_EVAL_TOTAL
            || (best_idx.is_some() && eval_calls_after_found >= MAX_OVERSEAS_EVAL_AFTER_FOUND)
        {
            break;
        }
        eval_calls += 1;
        if best_idx.is_some() {
            eval_calls_after_found += 1;
        }
        let Some(eff_cost) = eval_cost_fn(x, y) else {
            idx += 1;
            continue;
        };
        if eff_cost > cap_ap {
            idx += 1;
            continue;
        }
        if eff_cost < best_cost {
            best_cost = eff_cost;
            best_idx = Some(idx);
            tie_count = 1;
        } else if eff_cost == best_cost {
            tie_count += 1;
            if rng.gen_range(0..tie_count) == 0 {
                best_idx = Some(idx);
            }
        }
        idx += 1;
    }

    best_idx.map(|idx| overseas_enemy_expand.swap_remove(idx))
}

#[cfg(test)]
#[path = "candidates_tests.rs"]
mod tests;

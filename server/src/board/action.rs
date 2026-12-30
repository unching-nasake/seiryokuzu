use super::{Board, Cell, CostConfig, GameRulesConfig, CHUNK_SIZE};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;

/// クライアントからのセル操作モード
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionMode {
    /// 打設・重ね塗り・敵マス上書き（対象マスの状態に応じて自動判定・勢力色）
    Paint = 0,
    /// 自勢力マスの色変更（AP不要・囲い込み制限なし）
    Recolor = 1,
    /// 指定色での打設・重ね塗り・敵マス上書き（色変更権限必須）
    PaintColored = 2,
    /// 自勢力マスの開発（AP消費のみ）
    Develop = 3,
}

impl ActionMode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Paint),
            1 => Some(Self::Recolor),
            2 => Some(Self::PaintColored),
            3 => Some(Self::Develop),
            _ => None,
        }
    }
}

/// セル操作の種別
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ActionKind {
    ClaimNeutral,
    Reinforce,
    Recolor,
    CaptureEnemyNormal,
    CaptureEnemyCore,
    Develop,
}

/// セル操作の評価結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EvaluatedAction {
    /// 陸路または最寄りの港を提供した領有勢力
    pub support_owner: Option<u16>,
    /// 一括重ね塗りで費用計算済みの到達層。通常の重ね塗りは1層ずつ増やす。
    pub reinforce_target: Option<u8>,
    pub kind: ActionKind,
    pub cost: u16,
    pub is_enclave: bool,
    pub target_faction: u16,
    /// 指定色塗り時のパレットID（None の場合は通常ルール通り勢力色／既存色維持）
    pub custom_color: Option<u8>,
}

/// セル操作のエラー種別
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    OutOfBounds,
    SeaTile,
    MaxLayersReached,
    LayersDecreased,
    ReinforceCostOverflow,
    NotOwnedForRecolor,
    SameColor,
    EnemyRequiresAdjacency,
    /// 一括塗り等の目標層条件に既に到達している
    TargetLayersReached(u8),
    /// 重ね塗り限定条件の操作だが対象マスが自勢力所有ではなくなっている
    NotOwnedForReinforce,
    /// 予定領有者と現在の領有勢力が一致しなくなっている
    ExpectedOwnerChanged,
    /// 開発度が上限に到達している
    MaxDevelopmentReached,
    /// 自勢力以外のマスを開発しようとした
    NotOwnedForDevelop,
    /// 一括開発等の目標開発度に既に到達している
    TargetDevelopmentReached(u8),
    /// 中核以外のマスは開発できない
    CoreRequiredForDevelop,
    /// 自領への隣接も自勢力中核港からの海上補給もない空き地は塗れない
    NeutralRequiresAdjacencyOrSupply,
    /// 補給（中核からの陸路または発進港からの海上補給）が届いていないマスは塗れない
    RequiresSupply,
}

/// 包囲経過 Tick 数に応じた実効包囲攻撃ボーナス割引率（%）を算出する
/// - `capture_ticks == 0`（包囲陥落無効）時は経過 Tick が進まないため、従来通り一律で設定値を適用する
/// - `capture_ticks <= 1` または `elapsed_ticks == 0`（包囲直後）は 0%（1 Tick 後から適用）
/// - `1 <= elapsed_ticks < capture_ticks - 1` は `max_pct * elapsed_ticks / (capture_ticks - 1)` を四捨五入
pub fn effective_encirclement_discount_pct(
    max_discount_pct: u8,
    elapsed_ticks: u8,
    capture_ticks: u8,
) -> u8 {
    let max_pct = max_discount_pct.min(super::MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT);
    if max_pct == 0 {
        return 0;
    }
    if capture_ticks == 0 {
        return max_pct;
    }
    if capture_ticks <= 1 || elapsed_ticks == 0 {
        return 0;
    }
    let denom = u32::from(capture_ticks - 1);
    if u32::from(elapsed_ticks) >= denom {
        return max_pct;
    }
    let scaled = (u32::from(max_pct) * u32::from(elapsed_ticks) + denom / 2) / denom;
    (scaled as u8).min(max_pct)
}

/// 割引対象マスの生コスト合計と加重合計（Σ raw_cost * (100 - pct)）から割引後合計 AP を算出する（0 は 0、1 以上は最小 1 AP）
pub fn apply_weighted_attack_discount_total(raw_cost_sum: u32, net_cost_x100_sum: u64) -> u32 {
    if raw_cost_sum == 0 {
        return 0;
    }
    let rounded = net_cost_x100_sum.saturating_add(50) / 100;
    rounded.clamp(1, u64::from(u32::MAX)) as u32
}

/// 連続攻撃（WS バッチ塗り / 自動塗り 1 ティック）における包囲ボーナス割引の累積計算状態
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttackDiscountAccumulator {
    pub raw_cost_sum: u32,
    pub net_cost_x100_sum: u64,
    pub discounted_cost_sum: u32,
}

impl AttackDiscountAccumulator {
    /// 指定された生コスト・割引率を 1 マス追加した場合の `(ステップ消費 AP, 更新後状態)` を試算する
    pub fn preview_step(self, raw_cost: u16, discount_pct: u8) -> (u16, Self) {
        let next_raw = self.raw_cost_sum.saturating_add(u32::from(raw_cost));
        let next_net_x100 = self
            .net_cost_x100_sum
            .saturating_add(u64::from(raw_cost).saturating_mul(u64::from(100 - discount_pct)));
        let next_disc = apply_weighted_attack_discount_total(next_raw, next_net_x100);
        let step_cost = next_disc
            .saturating_sub(self.discounted_cost_sum)
            .min(u32::from(u16::MAX)) as u16;
        (
            step_cost,
            Self {
                raw_cost_sum: next_raw,
                net_cost_x100_sum: next_net_x100,
                discounted_cost_sum: next_disc,
            },
        )
    }

    /// 現在状態から、生コスト `min_raw`・最大割引率 `max_discount_pct` の敵マスを 1 マス追加したときの最小ステップ AP
    pub fn min_next_enemy_step_cost(self, min_raw: u16, max_discount_pct: u8) -> i64 {
        if min_raw == 0 {
            return 0;
        }
        if max_discount_pct == 0 {
            return i64::from(min_raw);
        }
        i64::from(self.preview_step(min_raw, max_discount_pct).0)
    }
}

/// 攻撃ボーナス（コスト割引%）を合計消費 AP に適用する（0 は 0、1 以上は最小 1 AP）
pub fn apply_attack_discount_total(total_cost: u32, discount_pct: u8) -> u32 {
    let pct = discount_pct.min(super::MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT);
    if total_cost == 0 || pct == 0 || total_cost <= 1 {
        return total_cost;
    }
    let net_x100 = u64::from(total_cost).saturating_mul(u64::from(100 - pct));
    apply_weighted_attack_discount_total(total_cost, net_x100)
}

/// 攻撃ボーナス（コスト割引%）を単一マスの消費 AP に適用する（最小 1 AP）
pub fn apply_attack_discount(cost: u16, discount_pct: u8) -> u16 {
    apply_attack_discount_total(u32::from(cost), discount_pct).min(u32::from(u16::MAX)) as u16
}

/// 包囲中の敵クラスタへの攻撃ボーナス（コスト割引%）を合計消費 AP に適用する（0 は 0、1 以上は最小 1 AP）
#[cfg(test)]
pub fn apply_encirclement_discount_total(total_cost: u32, discount_pct: u8) -> u32 {
    apply_attack_discount_total(
        total_cost,
        discount_pct.min(super::MAX_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT),
    )
}

/// 包囲中の敵クラスタへの攻撃ボーナス（コスト割引%）を単一マスの消費 AP に適用する（最小 1 AP）
#[cfg(test)]
pub fn apply_encirclement_discount(cost: u16, discount_pct: u8) -> u16 {
    apply_encirclement_discount_total(u32::from(cost), discount_pct).min(u32::from(u16::MAX)) as u16
}

impl Board {
    /// 上下左右および斜め（8近傍）のいずれかに指定勢力のドットが隣接しているか判定
    pub fn has_adjacent_faction(&self, x: usize, y: usize, faction_id: u16) -> bool {
        if faction_id == 0 {
            return false;
        }
        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(self.width.saturating_sub(1));
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(self.height.saturating_sub(1));
        for ny in min_y..=max_y {
            for nx in min_x..=max_x {
                if nx == x && ny == y {
                    continue;
                }
                if self.cells[self.idx(nx, ny)].faction_id == faction_id {
                    return true;
                }
            }
        }
        false
    }

    /// 候補チャンク一覧を指定座標 (x, y) からの最小チェビシェフ距離昇順で返す
    fn sorted_chunks_by_chebyshev_dist(
        &self,
        candidate_chunks: Vec<usize>,
        x: usize,
        y: usize,
    ) -> Vec<(usize, usize, usize, usize, usize)> {
        let w = self.width;
        let h = self.height;
        let cx_chunks = self.chunks_x;
        let mut chunk_order = Vec::with_capacity(candidate_chunks.len());
        for cid in candidate_chunks {
            let cx_chunk = cid % cx_chunks;
            let cy_chunk = cid / cx_chunks;
            let y0 = cy_chunk * CHUNK_SIZE;
            let y1 = (y0 + CHUNK_SIZE).min(h);
            let min_dy = if y < y0 {
                y0 - y
            } else if y >= y1 {
                y - (y1 - 1)
            } else {
                0
            };
            let x0 = cx_chunk * CHUNK_SIZE;
            let x1 = (x0 + CHUNK_SIZE).min(w);
            let min_dx = if x < x0 {
                x0 - x
            } else if x >= x1 {
                x - (x1 - 1)
            } else {
                0
            };
            chunk_order.push((min_dx.max(min_dy), x0, x1, y0, y1));
        }
        chunk_order.sort_unstable_by_key(|item| item.0);
        chunk_order
    }

    /// 指定セルが 4 近傍で海に接する沿岸であり、かつ自勢力が同じ海域に 4 近傍で接する沿岸マスを持つ場合、
    /// 対象セルからのチェビシェフ距離が最小となる自勢力沿岸マス群と、その距離を返す
    #[cfg(test)]
    pub(crate) fn find_nearest_overseas_coastal_cells(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
    ) -> Option<(usize, Vec<(usize, usize)>)> {
        self.find_nearest_overseas_coastal_cells_within(x, y, faction_id, None)
    }

    /// `max_dist` が指定された場合、既知の最短距離を厳密に超えるチャンク・セルは走査せずに枝刈りする。
    /// 同率最短の沿岸マスをすべて収集するため、`max_dist` と同距離の候補は残す。
    pub(crate) fn find_nearest_overseas_coastal_cells_within(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        max_dist: Option<usize>,
    ) -> Option<(usize, Vec<(usize, usize)>)> {
        let mut visits = 0usize;
        self.find_nearest_overseas_coastal_cells_within_counted(
            x,
            y,
            faction_id,
            max_dist,
            &mut visits,
        )
    }

    /// 成分キャッシュを共有し、中核連結判定 BFS の総訪問セル数を計測可能な内部実装
    pub(crate) fn find_nearest_overseas_coastal_cells_within_counted(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        max_dist: Option<usize>,
        bfs_visits: &mut usize,
    ) -> Option<(usize, Vec<(usize, usize)>)> {
        if faction_id == 0
            || self.width == 0
            || self.height == 0
            || x >= self.width
            || y >= self.height
            || self.cells.len() != self.width * self.height
        {
            return None;
        }
        let w = self.width;
        let h = self.height;
        if !super::cession::is_cell_coastal_4(&self.cells, w, h, x, y) {
            return None;
        }
        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return None;
        }
        let mut target_seas = [0u32; 4];
        let mut target_sea_len = 0usize;
        super::cession::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, x, y, |sid| {
            if !target_seas[..target_sea_len].contains(&sid) {
                target_seas[target_sea_len] = sid;
                target_sea_len += 1;
            }
        });
        if target_sea_len == 0 {
            return None;
        }
        let seas = &target_seas[..target_sea_len];

        self.sync_dirty_index_chunks();
        let candidate_chunks: Vec<usize> = {
            let idx = self.faction_index.read();
            match idx.faction_chunks.get(&faction_id) {
                Some(chunks) if !chunks.is_empty() => chunks.keys().copied()
                    .filter(|&chunk| {
                        let regions = &topo.coastal_regions[chunk];
                        seas.iter().any(|id| regions.binary_search(id).is_ok())
                    })
                    .collect(),
                _ => return None,
            }
        };
        let chunk_order = self.sorted_chunks_by_chebyshev_dist(candidate_chunks, x, y);
        let needs_core_check = self.has_any_core(faction_id);
        // 単一評価内で中核連結／未連結を連結成分単位でキャッシュし、孤立成分の反復BFSを防ぐ
        let mut core_conn_cache: std::collections::HashMap<usize, bool> =
            std::collections::HashMap::new();

        let mut best_dist: Option<usize> = None;
        let mut nearest_ports: Vec<(usize, usize)> = Vec::new();
        for (min_chunk_dist, x0, x1, y0, y1) in chunk_order {
            if let Some(b) = best_dist.or(max_dist) {
                // 同率最短の沿岸マスをすべて収集するため、厳密に大きい場合のみ枝刈りする
                if min_chunk_dist > b {
                    break;
                }
            }
            for cy in y0..y1 {
                let dy = cy.abs_diff(y);
                if let Some(b) = best_dist.or(max_dist) {
                    if dy > b {
                        continue;
                    }
                }
                let row = cy * w;
                for cx in x0..x1 {
                    let d = cx.abs_diff(x).max(dy);
                    // 同じ行・チャンクでも海域照合と連結探索の前に距離で除外する。
                    if best_dist.or(max_dist).is_some_and(|limit| d > limit) {
                        continue;
                    }
                    let c = self.cells[row + cx];
                    if c.is_land()
                        && c.faction_id == faction_id
                        && super::cession::cell_touches_any_sea_region(
                            &topo.sea_region_id,
                            w,
                            h,
                            cx,
                            cy,
                            |sid| seas.contains(&sid),
                        )
                        && (!needs_core_check
                            || self.is_cell_core_connected_cached(
                                cx,
                                cy,
                                faction_id,
                                &mut core_conn_cache,
                                bfs_visits,
                            ))
                    {
                        match best_dist {
                            None => {
                                best_dist = Some(d);
                                nearest_ports.clear();
                                nearest_ports.push((cx, cy));
                            }
                            Some(b) if d < b => {
                                best_dist = Some(d);
                                nearest_ports.clear();
                                nearest_ports.push((cx, cy));
                            }
                            Some(b) if d == b => {
                                nearest_ports.push((cx, cy));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        best_dist.map(|d| (d, nearest_ports))
    }

    /// 指定セルから最も近い自勢力中核マスまでのチェビシェフ距離を返す（中核保有チャンクのみ距離順ソート＋枝刈り付き）
    #[cfg(test)]
    pub fn nearest_core_distance(&self, x: usize, y: usize, faction_id: u16) -> Option<usize> {
        self.nearest_core_distance_with_cutoff(x, y, faction_id, None)
    }

    /// 指定セルが最寄り自勢力中核マスから threshold マス以内（または中核なし）かを返す
    pub fn is_within_core_distance(&self, x: usize, y: usize, faction_id: u16, threshold: usize) -> bool {
        match self.lookup_nearest_core_distance(x, y, faction_id, Some(threshold), Some(threshold)) {
            CoreDistanceLookup::NoCoreOrInvalid => true,
            CoreDistanceLookup::Found(d) => d <= threshold,
            CoreDistanceLookup::BeyondMaxSearchDist => false,
        }
    }

    /// 指定セルから最も近い自勢力中核マスまでのチェビシェフ距離を返す（cutoff 以下検出時は即時打ち切り）
    pub(crate) fn nearest_core_distance_with_cutoff(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        cutoff: Option<usize>,
    ) -> Option<usize> {
        match self.lookup_nearest_core_distance(x, y, faction_id, cutoff, None) {
            CoreDistanceLookup::Found(d) => Some(d),
            CoreDistanceLookup::NoCoreOrInvalid | CoreDistanceLookup::BeyondMaxSearchDist => None,
        }
    }

    fn lookup_nearest_core_distance(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        cutoff: Option<usize>,
        max_search_dist: Option<usize>,
    ) -> CoreDistanceLookup {
        if faction_id == 0 || x >= self.width || y >= self.height {
            return CoreDistanceLookup::NoCoreOrInvalid;
        }
        // 指定セル自身が対象勢力の中核陸地マスであれば最短距離は 0
        let self_cell = self.cells[self.idx(x, y)];
        if self_cell.faction_id == faction_id && self_cell.is_land() && self_cell.is_core() {
            return CoreDistanceLookup::Found(0);
        }

        self.sync_dirty_index_chunks();

        let candidate_chunks: Vec<usize> = {
            let idx = self.faction_index.read();
            match idx.faction_core_chunks.get(&faction_id) {
                Some(chunks) if !chunks.is_empty() => chunks.keys().copied().collect(),
                _ => return CoreDistanceLookup::NoCoreOrInvalid,
            }
        };

        let w = self.width;

        // 対象勢力の中核が存在するチャンクのみ (x, y) からの最小チェビシェフ距離順にソート
        let chunk_order = self.sorted_chunks_by_chebyshev_dist(candidate_chunks, x, y);

        let mut best: Option<usize> = None;
        for (min_chunk_dist, x0, x1, y0, y1) in chunk_order {
            if max_search_dist.is_some_and(|lim| min_chunk_dist > lim) {
                break;
            }
            if let Some(b) = best {
                if min_chunk_dist >= b {
                    break;
                }
            }
            for cy in y0..y1 {
                let dy = cy.abs_diff(y);
                if max_search_dist.is_some_and(|lim| dy > lim) {
                    continue;
                }
                if let Some(b) = best {
                    if dy >= b {
                        continue;
                    }
                }
                let row_start = cy * w;
                for cx in x0..x1 {
                    let c = self.cells[row_start + cx];
                    if c.faction_id == faction_id && c.is_land() && c.is_core() {
                        let d = cx.abs_diff(x).max(dy);
                        if best.is_none_or(|b| d < b) {
                            best = Some(d);
                            if d <= 1 || cutoff.is_some_and(|lim| d <= lim) {
                                return CoreDistanceLookup::Found(d);
                            }
                        }
                    }
                }
            }
        }
        match best {
            Some(d) => CoreDistanceLookup::Found(d),
            None => {
                if max_search_dist.is_some() {
                    CoreDistanceLookup::BeyondMaxSearchDist
                } else {
                    CoreDistanceLookup::NoCoreOrInvalid
                }
            }
        }
    }

    /// 敵マス奪取時の基本コスト計算（層数 × 塗り基本コスト × 倍率、小数点切り上げ）
    fn compute_enemy_capture_cost(layers: u16, claim_cost: u16, multiplier: f64) -> u16 {
        let raw = (layers as f64) * (claim_cost as f64) * multiplier;
        // 浮動小数点誤差による意図しない切り上げを防ぐため微小値を引いてから ceil する
        (raw - 1e-9).ceil().max(1.0) as u16
    }

    /// 自国中核の隣接で補給と距離1を同時に保証できる場合だけ、単発1APの候補を返す。
    /// 候補が複数なら最初の勢力だけを使い、操作勢力と違えば通常の先読みに戻す。
    pub(crate) fn adjacent_one_ap_attacker(&self, x: usize, y: usize, cfg: &CostConfig) -> Option<u16> {
        let cell = self.cells[self.idx(x, y)];
        if !cell.is_land() || cell.is_core() || cell.layers != 1
            || Self::compute_enemy_capture_cost(1, cfg.claim_cost, cfg.enemy_normal_multiplier) != 1
            || Self::compute_core_distance_added_ap_from_dist(1, cfg) != 0
        {
            return None;
        }
        for ny in y.saturating_sub(1)..=(y + 1).min(self.height - 1) {
            for nx in x.saturating_sub(1)..=(x + 1).min(self.width - 1) {
                let c = self.cells[self.idx(nx, ny)];
                if c.is_land() && c.is_core() && c.faction_id != 0 && c.faction_id != cell.faction_id {
                    return Some(c.faction_id);
                }
            }
        }
        None
    }

    /// 距離値から中核距離超過による加算 AP を計算する（ステップ切り上げ）
    fn compute_core_distance_added_ap_from_dist(dist: usize, cfg: &CostConfig) -> u16 {
        let rate = cfg.core_distance_rate.round().clamp(0.0, 10.0) as usize;
        if rate == 0 {
            return 0;
        }
        let threshold = cfg.core_distance_threshold as usize;
        let excess = dist.saturating_sub(threshold);
        if excess == 0 {
            0
        } else {
            let step = cfg.core_distance_step.max(1) as usize;
            let steps = excess.div_ceil(step);
            steps.saturating_mul(rate).min(u16::MAX as usize) as u16
        }
    }

    /// 最寄り自勢力中核マスからのチェビシェフ距離超過による加算 AP を計算する（ステップ切り上げ）
    pub(crate) fn support_ids<'a>(&'a self, fid: &'a u16, target:u16) -> &'a [u16] {
        if self.disable_alliance_support { return std::slice::from_ref(fid); }
        self.support.get(&(*fid,target)).map(|v| v.as_ref()).unwrap_or_else(|| std::slice::from_ref(fid))
    }

    pub(crate) fn nearest_supported_core(&self,x:usize,y:usize,ids:&[u16],threshold:usize)->Option<usize>{
        let mut best=None;
        for &id in ids {
            if let Some(d)=self.nearest_core_distance_with_cutoff(x,y,id,Some(threshold)) {
                if d<=threshold {return Some(d);}
                best=Some(best.map_or(d,|prev:usize|prev.min(d)));
            }
        }
        best
    }

    fn compute_core_distance_added_ap(
        &self,
        x: usize,
        y: usize,
        ids: &[u16],
        cfg: &CostConfig,
    ) -> u16 {
        let rate = cfg.core_distance_rate.round().clamp(0.0, 10.0) as usize;
        if rate == 0 {
            return 0;
        }
        let threshold = cfg.core_distance_threshold as usize;
        let Some(dist) = self.nearest_supported_core(x, y, ids, threshold) else {
            return 0;
        };
        Self::compute_core_distance_added_ap_from_dist(dist, cfg)
    }

    /// 海越え沿岸奪取時の経由合計中核距離（最寄り同一海域自領土沿岸 P → 最寄り中核 C + P → 対象 T）から加算 AP を計算する
    fn compute_overseas_coastal_core_distance_added_ap(
        &self,
        ids: &[u16],
        sea_dist: usize,
        nearest_ports: &[(usize, usize)],
        cfg: &CostConfig,
    ) -> u16 {
        let rate = cfg.core_distance_rate.round().clamp(0.0, 10.0) as usize;
        if rate == 0 || nearest_ports.is_empty() {
            return 0;
        }
        let threshold = cfg.core_distance_threshold as usize;
        // 合計距離 <= threshold となる P が 1 つでも見つかれば加算 AP 0 が確定するため即時打ち切りできる
        let port_cutoff = threshold.saturating_sub(sea_dist);
        let mut best_port_core_dist: Option<usize> = None;
        'ports: for &(px, py) in nearest_ports {
            for &id in ids {
                // 既知の最短距離を改善できるチャンクだけを調べる。
                let limit = best_port_core_dist.map(|d| d - 1);
                if let CoreDistanceLookup::Found(d) =
                    self.lookup_nearest_core_distance(px, py, id, Some(port_cutoff), limit)
                {
                    best_port_core_dist = Some(best_port_core_dist.map_or(d, |prev| prev.min(d)));
                    if d <= port_cutoff {
                        break 'ports;
                    }
                }
            }
        }
        let Some(min_d_cp) = best_port_core_dist else {
            return 0;
        };
        Self::compute_core_distance_added_ap_from_dist(sea_dist.saturating_add(min_d_cp), cfg)
    }

    /// 中核距離超過による加算 AP を加味した最終アクションコストを計算する
    fn compute_action_cost(
        &self,
        x: usize,
        y: usize,
        ids: &[u16],
        base_cost: u16,
        cfg: &CostConfig,
    ) -> u16 {
        let added_ap = self.compute_core_distance_added_ap(x, y, ids, cfg);
        base_cost.saturating_add(added_ap).max(1)
    }

    /// 指定セルに対する操作の種別・APコスト・飛び地判定を評価する（標準設定）
    #[cfg(test)]
    pub fn evaluate_action(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_action_with_config(x, y, faction_id, mode, requested_color_id, &CostConfig::default())
    }

    /// 指定セルに対する操作の種別・APコスト・飛び地判定をコスト設定に基づいて評価する
    #[cfg(test)]
    pub fn evaluate_action_with_config(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_action_with_all(
            x,
            y,
            faction_id,
            mode,
            requested_color_id,
            cfg,
            &GameRulesConfig::default(),
        )
    }

    /// コスト設定とルール設定の両方に基づいてアクションを評価する
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_action_with_all(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_action_with_all_and_ports(
            x,
            y,
            faction_id,
            mode,
            requested_color_id,
            cfg,
            rules,
            None,
        )
    }

    /// 外部キャッシュ済みの自勢力発進港海域を渡してアクションを評価する高速版
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_action_with_all_and_ports(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
    ) -> Result<EvaluatedAction, ActionError> {
        if x >= self.width || y >= self.height {
            return Err(ActionError::OutOfBounds);
        }
        let ids = self.support_ids(&faction_id, self.cells[self.idx(x, y)].faction_id);
        self.evaluate_supported_with_condition_and_ports(
            x,
            y,
            faction_id,
            mode,
            requested_color_id,
            cfg,
            rules,
            ids,
            None,
            own_port_seas,
        )
    }

    /// 指定勢力が中核マスを1つでも所有しているかを返す (O(1))
    pub fn has_any_core(&self, faction_id: u16) -> bool {
        if faction_id == 0 {
            return false;
        }
        self.sync_dirty_index_chunks();
        self.faction_index.read().core_count(faction_id) > 0
    }

    /// 連結成分キャッシュを共有し、中核マスとの8近傍陸続きを判定する
    pub(crate) fn is_cell_core_connected_cached(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        cache: &mut std::collections::HashMap<usize, bool>,
        bfs_visits: &mut usize,
    ) -> bool {
        if faction_id == 0 || x >= self.width || y >= self.height {
            return false;
        }
        let start_idx = self.idx(x, y);
        let start = self.cells[start_idx];
        if !start.is_land() || start.faction_id != faction_id {
            return false;
        }
        if start.is_core() {
            cache.insert(start_idx, true);
            return true;
        }
        if let Some(&known) = cache.get(&start_idx) {
            return known;
        }
        let mut visited: Vec<usize> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut queue = VecDeque::new();
        seen.insert(start_idx);
        visited.push(start_idx);
        queue.push_back(start_idx);
        let w = self.width;
        let h = self.height;
        let mut found = false;
        'bfs: while let Some(idx) = queue.pop_front() {
            *bfs_visits += 1;
            let cx = idx % w;
            let cy = idx / w;
            let min_x = cx.saturating_sub(1);
            let max_x = (cx + 1).min(w - 1);
            let min_y = cy.saturating_sub(1);
            let max_y = (cy + 1).min(h - 1);
            for ny in min_y..=max_y {
                let row = ny * w;
                for nx in min_x..=max_x {
                    let nidx = row + nx;
                    if nidx == idx || seen.contains(&nidx) {
                        continue;
                    }
                    let nc = self.cells[nidx];
                    if nc.is_land() && nc.faction_id == faction_id {
                        if nc.is_core() {
                            found = true;
                            break 'bfs;
                        }
                        if let Some(&known) = cache.get(&nidx) {
                            found = known;
                            break 'bfs;
                        }
                        seen.insert(nidx);
                        visited.push(nidx);
                        queue.push_back(nidx);
                    }
                }
            }
        }
        // found=true 時は中核到達を確認した経路上の訪問セル、found=false 時は成分全体が確定
        for v in visited {
            cache.insert(v, found);
        }
        found
    }

    pub(crate) fn evaluate_supplied_reinforce(
        cell: super::Cell, faction_id: u16, custom_color: Option<u8>,
        cfg: &CostConfig, rules: &GameRulesConfig,
    ) -> Result<EvaluatedAction, ActionError> {
        if cell.layers >= rules.max_layers {
            return Err(ActionError::MaxLayersReached);
        }
        Ok(EvaluatedAction {
            reinforce_target: None,
            support_owner: None,
            kind: ActionKind::Reinforce,
            cost: cfg.reinforce_cost,
            is_enclave: false,
            target_faction: faction_id,
            custom_color,
        })
    }

    /// 単一の自勢力陸地連結成分について、中核との陸路または発進港（自国／同一成分で隣接する敵と共同参戦中の味方港）からの海上補給を判定する
    /// `visited_all` は同一呼び出し内で複数成分の重複走査を避けるために共有するが、海域と隣接敵は成分ごとに独立して収集する
    fn is_component_supplied_bfs(
        &self,
        start_idx: usize,
        faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
        visited_all: &mut std::collections::HashSet<usize>,
    ) -> bool {
        self.search_supply(start_idx, faction_id, own_port_seas, sea_supply_support,
            &mut Default::default(), visited_all, |_| Ok(None)).unwrap()
    }

    // 防衛では探索済みの成分に到達した時点で終了する。中断した探索結果は保存しない。
    pub(crate) fn search_supply(
        &self,
        start_idx: usize,
        faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
        // 領有・中核・港・外交の変わらない手番内だけ共有。支援資格は成分ごとに判定。
        ports: &mut std::collections::HashMap<u16, std::collections::HashSet<(u16, u32)>>,
        visited_all: &mut std::collections::HashSet<usize>,
        mut probe: impl FnMut(usize) -> Result<Option<bool>, ()>,
    ) -> Result<bool, ()> {
        #[cfg(test)]
        SUPPLY_SEARCHES.with(|v| v.borrow_mut().push(faction_id));
        if faction_id == 0 || !visited_all.insert(start_idx) {
            return Ok(false);
        }
        if self.cells[start_idx].is_core() {
            return Ok(true);
        }
        // 中核が0マスの特殊状態（割譲受領直後・既存単体テスト等）は詰み防止のため既存領土を補給扱い
        if !self.has_any_core(faction_id) {
            return Ok(true);
        }
        let w = self.width;
        let h = self.height;
        let mut queue = VecDeque::new();
        queue.push_back(start_idx);
        let mut lazy_topo: Option<std::sync::Arc<super::TerrainTopology>> = None;
        let mut touched_seas: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut adjacent_enemies: std::collections::HashSet<u16> = std::collections::HashSet::new();
        let sup = sea_supply_support.unwrap_or(&self.support);
        let transit_fids = super::allied_transit_factions(faction_id, Some(sup));
        let has_allied_transit = transit_fids.is_some();
        let has_allied_support = sup.keys().any(|&(owner, enemy)| owner == faction_id && enemy != 0);
        let mut transit_touched_seas: std::collections::HashSet<u32> = std::collections::HashSet::new();

        while let Some(idx) = queue.pop_front() {
            let is_own = self.cells[idx].faction_id == faction_id;
            if let Some(result) = probe(idx)? {
                return Ok(result);
            }
            let cx = idx % w;
            let cy = idx / w;
            if super::cession::is_cell_coastal_4(&self.cells, w, h, cx, cy) {
                let topo = lazy_topo.get_or_insert_with(|| self.get_or_build_terrain_topology());
                if topo.has_sea && topo.sea_region_id.len() == self.cells.len() {
                    let ps = if let Some(ext) = own_port_seas {
                        ext
                    } else {
                        ports.entry(faction_id).or_insert_with(|| {
                            crate::board::collect_faction_port_seas_for_faction(
                                self,
                                &topo.sea_region_id,
                                faction_id,
                            )
                        })
                    };
                    let mut supplied_by_sea = false;
                    super::cession::for_each_adjacent_sea_region(
                        &topo.sea_region_id,
                        w,
                        h,
                        cx,
                        cy,
                        |sid| {
                            if ps.contains(&(faction_id, sid)) {
                                supplied_by_sea = true;
                            }
                            if has_allied_support && is_own {
                                touched_seas.insert(sid);
                            }
                            if has_allied_transit {
                                transit_touched_seas.insert(sid);
                            }
                        },
                    );
                    if supplied_by_sea {
                        return Ok(true);
                    }
                }
            }
            let min_x = cx.saturating_sub(1);
            let max_x = (cx + 1).min(w - 1);
            let min_y = cy.saturating_sub(1);
            let max_y = (cy + 1).min(h - 1);
            for ny in min_y..=max_y {
                let row = ny * w;
                for nx in min_x..=max_x {
                    let nidx = row + nx;
                    if nidx == idx {
                        continue;
                    }
                    let nc = self.cells[nidx];
                    if nc.is_land()
                        && (nc.faction_id == faction_id
                            || transit_fids.is_some_and(|ids| ids.contains(&nc.faction_id)))
                    {
                        if nc.is_core() {
                            return Ok(true);
                        }
                        if visited_all.insert(nidx) {
                            queue.push_back(nidx);
                        }
                    } else if has_allied_support
                        && is_own
                        && nc.is_land()
                        && nc.faction_id != 0
                        && nc.faction_id != faction_id
                    {
                        adjacent_enemies.insert(nc.faction_id);
                    }
                }
            }
        }
        // 同盟・保護関係の領土経由で到達した海域に、同盟・保護関係の発進港があれば補給あり
        if let Some(tids) = transit_fids {
            if !transit_touched_seas.is_empty() {
                let topo = lazy_topo.get_or_insert_with(|| self.get_or_build_terrain_topology());
                if topo.has_sea && topo.sea_region_id.len() == self.cells.len() {
                    for &ally_fid in tids {
                        if ally_fid == faction_id {
                            continue;
                        }
                        let ally_ps = ports.entry(ally_fid).or_insert_with(|| {
                            crate::board::collect_faction_port_seas_for_faction(
                                self, &topo.sea_region_id, ally_fid,
                            )
                        });
                        if transit_touched_seas
                            .iter()
                            .any(|&sid| ally_ps.contains(&(ally_fid, sid)))
                        {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        // 自国中核・自国港がなくても、同一連結成分が接する敵と共同参戦中の味方港から海上補給が届いていれば補給あり
        if has_allied_support && !touched_seas.is_empty() && !adjacent_enemies.is_empty() {
            let topo = lazy_topo.get_or_insert_with(|| self.get_or_build_terrain_topology());
            if topo.has_sea && topo.sea_region_id.len() == self.cells.len() {
                let mut checked_allies: std::collections::HashSet<u16> =
                    std::collections::HashSet::new();
                for efid in adjacent_enemies {
                    if let Some(allies) = sup.get(&(faction_id, efid)) {
                        for &ally_fid in allies.iter() {
                            if ally_fid == faction_id || !checked_allies.insert(ally_fid) {
                                continue;
                            }
                            let ally_ps = ports.entry(ally_fid).or_insert_with(|| {
                                crate::board::collect_faction_port_seas_for_faction(
                                    self, &topo.sea_region_id, ally_fid,
                                )
                            });
                            if touched_seas
                                .iter()
                                .any(|&sid| ally_ps.contains(&(ally_fid, sid)))
                            {
                                return Ok(true);
                            }
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    pub(crate) fn local_core_supply(&self, x: usize, y: usize, fid: u16) -> bool {
        !self.has_any_core(fid) || (y.saturating_sub(1)..=(y+1).min(self.height-1)).any(|ny| {
            (x.saturating_sub(1)..=(x+1).min(self.width-1)).any(|nx| {
                let c = self.cells[self.idx(nx, ny)];
                c.is_land() && c.faction_id == fid && c.is_core()
            })
        })
    }

    /// 指定セル（自勢力陸地）が補給（中核からの陸路または発進港からの海上補給）を受けているか判定する
    pub(crate) fn is_cell_supplied_with_support(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
    ) -> bool {
        if faction_id == 0 || x >= self.width || y >= self.height {
            return false;
        }
        let idx = self.idx(x, y);
        let cell = self.cells[idx];
        if !cell.is_land() || cell.faction_id != faction_id {
            return false;
        }
        if self.local_core_supply(x, y, faction_id) { return true; }
        let mut visited_all = std::collections::HashSet::new();
        self.is_component_supplied_bfs(
            idx,
            faction_id,
            own_port_seas,
            sea_supply_support,
            &mut visited_all,
        )
    }

    /// 8近傍に補給済みの指定勢力セルが隣接しているか判定する（非連結成分ごとの独立判定）
    pub(crate) fn has_supplied_adjacent_faction(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
    ) -> bool {
        self.has_supplied_adjacent_faction_with_support(x, y, faction_id, own_port_seas, None)
    }

    /// 8近傍に補給済みの指定勢力セルが隣接しているか判定する（外部外交スナップショット対応・成分分離）
    pub(crate) fn has_supplied_adjacent_faction_with_support(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
    ) -> bool {
        if faction_id == 0 || x >= self.width || y >= self.height {
            return false;
        }
        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(self.width.saturating_sub(1));
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(self.height.saturating_sub(1));
        let mut seeds = [0usize; 8];
        let mut seed_len = 0usize;
        for ny in min_y..=max_y {
            for nx in min_x..=max_x {
                if nx == x && ny == y {
                    continue;
                }
                let nidx = self.idx(nx, ny);
                let nc = self.cells[nidx];
                if nc.is_land() && nc.faction_id == faction_id {
                    if nc.is_core() {
                        return true;
                    }
                    seeds[seed_len] = nidx;
                    seed_len += 1;
                }
            }
        }
        if seed_len == 0 {
            return false;
        }
        let mut visited_all = std::collections::HashSet::new();
        for &seed in &seeds[..seed_len] {
            if visited_all.contains(&seed) {
                continue;
            }
            if self.is_component_supplied_bfs(
                seed,
                faction_id,
                own_port_seas,
                sea_supply_support,
                &mut visited_all,
            ) {
                return true;
            }
        }
        false
    }

    /// 隣接補給と初手例外を除外済みのため、残る自国海路のみを判定する。
    fn has_neutral_sea_supply(
        &self, x: usize, y: usize, faction_id: u16,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
    ) -> bool {
        if !super::cession::is_cell_coastal_4(&self.cells, self.width, self.height, x, y) {
            return false;
        }
        let topo = self.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != self.cells.len() {
            return false;
        }
        let mut target_seas = [0u32; 4];
        let mut target_sea_len = 0usize;
        super::cession::for_each_adjacent_sea_region(
            &topo.sea_region_id,
            self.width,
            self.height,
            x,
            y,
            |sid| {
                if !target_seas[..target_sea_len].contains(&sid) {
                    target_seas[target_sea_len] = sid;
                    target_sea_len += 1;
                }
            },
        );
        if target_sea_len == 0 {
            return false;
        }
        let seas = &target_seas[..target_sea_len];
        if let Some(ps) = own_port_seas {
            return seas.iter().any(|&sid| ps.contains(&(faction_id, sid)));
        }
        let ps = crate::board::collect_faction_port_seas_for_faction(
            self,
            &topo.sea_region_id,
            faction_id,
        );
        seas.iter().any(|&sid| ps.contains(&(faction_id, sid)))
    }

    /// セル操作評価（通常版）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_supported_with_condition(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
        ids: &[u16],
        condition: Option<crate::protocol::PaintCondition>,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_supported_with_condition_and_ports(
            x,
            y,
            faction_id,
            mode,
            requested_color_id,
            cfg,
            rules,
            ids,
            condition,
            None,
        )
    }

    /// セル操作評価（外部キャッシュ済みの自勢力発進港海域を渡せる高速版）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_supported_with_condition_and_ports(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
        ids: &[u16],
        condition: Option<crate::protocol::PaintCondition>,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_supported_with_condition_and_ports_and_support(
            x,
            y,
            faction_id,
            mode,
            requested_color_id,
            cfg,
            rules,
            ids,
            condition,
            own_port_seas,
            None,
        )
    }

    /// セル操作評価（外部キャッシュ済みの自勢力発進港海域と外交補給スナップショットを渡せる版）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_supported_with_condition_and_ports_and_support(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
        ids: &[u16],
        condition: Option<crate::protocol::PaintCondition>,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
    ) -> Result<EvaluatedAction, ActionError> {
        self.evaluate_with_supply_proof(x, y, faction_id, mode, requested_color_id,
            cfg, rules, ids, condition, own_port_seas, sea_supply_support, None)
    }

    /// action_mutex を保持した同一操作の自国隣接確認のみを引き継ぐ。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_with_supply_proof(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        mode: ActionMode,
        requested_color_id: u8,
        cfg: &CostConfig,
        rules: &GameRulesConfig,
        ids: &[u16],
        condition: Option<crate::protocol::PaintCondition>,
        own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
        sea_supply_support: Option<&super::SeaSupplySupport>,
        supplied_actor: Option<(usize, usize, u16)>,
    ) -> Result<EvaluatedAction, ActionError> {
        if x>=self.width || y>=self.height {return Err(ActionError::OutOfBounds);}
        let cell = self.cells[self.idx(x, y)];
        if !cell.is_land() {
            return Err(ActionError::SeaTile);
        }

        match mode {
            ActionMode::Recolor => {
                if faction_id == 0 {
                    return Err(ActionError::NotOwnedForRecolor);
                }
                if cell.faction_id != faction_id {
                    return Err(ActionError::NotOwnedForRecolor);
                }
                if cell.color_id == requested_color_id {
                    return Err(ActionError::SameColor);
                }
                Ok(EvaluatedAction {
                    reinforce_target: None,
                    support_owner: None,
                    kind: ActionKind::Recolor,
                    cost: 0,
                    is_enclave: false,
                    target_faction: faction_id,
                    custom_color: None,
                })
            }
            ActionMode::Develop => {
                if faction_id == 0 || cell.faction_id != faction_id {
                    return Err(ActionError::NotOwnedForDevelop);
                }
                if !cell.is_core() {
                    return Err(ActionError::CoreRequiredForDevelop);
                }
                let cur_dev = self.development_at(x, y);
                if rules.max_development <= super::MIN_OWNED_DEVELOPMENT
                    || cur_dev >= rules.max_development
                {
                    return Err(ActionError::MaxDevelopmentReached);
                }
                if let Some(cond) = condition {
                    if cond.target_layers > 0 && cur_dev >= cond.target_layers {
                        return Err(ActionError::TargetDevelopmentReached(cond.target_layers));
                    }
                }
                Ok(EvaluatedAction {
                    reinforce_target: None,
                    support_owner: None,
                    kind: ActionKind::Develop,
                    cost: cfg.develop_ap_cost(cur_dev),
                    is_enclave: false,
                    target_faction: faction_id,
                    custom_color: None,
                })
            }
            ActionMode::Paint | ActionMode::PaintColored => {
                if faction_id == 0 {
                    return Err(ActionError::NotOwnedForRecolor);
                }
                let custom_color = if matches!(mode, ActionMode::PaintColored) {
                    Some(requested_color_id)
                } else {
                    None
                };
                if let Some(cond) = condition {
                    if cond.reinforce_only && cell.faction_id != faction_id {
                        return Err(ActionError::NotOwnedForReinforce);
                    }
                    if cell.faction_id == faction_id {
                        // 目標層到達済み判定より先に予定領有者の不一致を返し、味方先取り時の誤完了を防ぐ
                        if cond
                            .expected_owner
                            .is_some_and(|expected| expected != faction_id)
                        {
                            return Err(ActionError::ExpectedOwnerChanged);
                        }
                        if cond.target_layers > 0 && cell.layers >= cond.target_layers {
                            return Err(ActionError::TargetLayersReached(cond.target_layers));
                        }
                    }
                }
                if cell.faction_id == 0 {
                    // 空き地塗り: 補給済み自領・支援対象同盟領への隣接・設立直後1マス目・自勢力/支援対象同盟の中核連結港からの海上補給を許可
                    let is_adjacent = self.has_supplied_adjacent_faction_with_support(
                        x,
                        y,
                        faction_id,
                        own_port_seas,
                        sea_supply_support,
                    ) || supply_priority(ids, faction_id)
                        .filter(|&id| id != faction_id)
                        .any(|id| {
                            self.has_supplied_adjacent_faction_with_support(
                                x,
                                y,
                                id,
                                None,
                                sea_supply_support,
                            )
                        });
                    let has_territory = if is_adjacent {
                        true
                    } else {
                        self.has_any_territory_cell(faction_id)
                    };
                    if !is_adjacent
                        && has_territory
                        && !(self.has_neutral_sea_supply(x, y, faction_id, own_port_seas)
                            || supply_priority(ids, faction_id)
                                .filter(|&id| id != faction_id)
                                .any(|id| self.has_neutral_sea_supply(x, y, id, None)))
                    {
                        return Err(ActionError::NeutralRequiresAdjacencyOrSupply);
                    }
                    let is_enclave = !is_adjacent && has_territory;
                    let cost = self.compute_action_cost(x, y, ids, cfg.claim_cost, cfg);
                    Ok(EvaluatedAction {
                        reinforce_target: None,
                        support_owner: None,
                        kind: ActionKind::ClaimNeutral,
                        cost,
                        is_enclave,
                        target_faction: 0,
                        custom_color,
                    })
                } else if cell.faction_id == faction_id {
                    // 自勢力マスへの重ね塗り（補給が届いていない孤立マスは不可）
                    if !self.is_cell_supplied_with_support(
                        x,
                        y,
                        faction_id,
                        own_port_seas,
                        sea_supply_support,
                    ) {
                        return Err(ActionError::RequiresSupply);
                    }
                    let mut eval = Self::evaluate_supplied_reinforce(cell, faction_id, custom_color, cfg, rules)?;
                    if let Some(cond) = condition {
                        if let Some(start) = cond.start_layers {
                            if cell.layers < start {
                                return Err(ActionError::LayersDecreased);
                            }
                            if cond.target_layers > rules.max_layers {
                                return Err(ActionError::MaxLayersReached);
                            }
                            // 到達済みは上で除外済み。同時に増えた分は請求しない。
                            let added = cond.target_layers - cell.layers;
                            eval.cost = cfg.reinforce_cost.checked_mul(u16::from(added))
                                .ok_or(ActionError::ReinforceCostOverflow)?;
                            eval.reinforce_target = Some(cond.target_layers);
                        }
                    }
                    Ok(eval)
                } else {
                    // 他勢力マスを奪う（補給済みの自勢力マスとの8近傍隣接、または発進港と同じ海域の沿岸同士が必要）
                    let priority = |id: &u16| (*id != faction_id, *id);
                    let adjacent = supply_priority(ids, faction_id)
                        .find(|&id| {
                            if id == faction_id && supplied_actor == Some((x, y, id)) {
                                return true;
                            }
                            let ps = if id == faction_id { own_port_seas } else { None };
                            self.has_supplied_adjacent_faction_with_support(
                                x,
                                y,
                                id,
                                ps,
                                sea_supply_support,
                            )
                        });
                    let is_adjacent = adjacent.is_some();
                    let mut owner = adjacent.unwrap_or(faction_id);
                    let overseas_ports = if !is_adjacent {
                        let mut best: Option<(usize, Vec<(usize,usize)>)> = None;
                        for &id in ids {
                            let max_dist = best.as_ref().map(|(d, _)| *d);
                            if let Some((dist, ports)) = self
                                .find_nearest_overseas_coastal_cells_within(x, y, id, max_dist)
                            {
                                match &mut best {
                                    Some((d,list)) if dist==*d => {
                                        owner = [owner, id].into_iter().min_by_key(priority).unwrap();
                                        list.extend(ports);
                                    }
                                    Some((d,_)) if dist>*d => (),
                                    _ => { owner = id; best=Some((dist,ports)); }
                                }
                            }
                        }
                        Some(best.ok_or(ActionError::EnemyRequiresAdjacency)?)
                    } else {None};
                    let layers = cell.layers.max(1) as u16;
                    let (kind, base_cost) = if cell.is_core() {
                        (
                            ActionKind::CaptureEnemyCore,
                            Self::compute_enemy_capture_cost(layers, cfg.claim_cost, cfg.enemy_core_multiplier),
                        )
                    } else {
                        (
                            ActionKind::CaptureEnemyNormal,
                            Self::compute_enemy_capture_cost(layers, cfg.claim_cost, cfg.enemy_normal_multiplier),
                        )
                    };
                    let cost = if let Some((sea_dist, nearest_ports)) = overseas_ports {
                        let added_ap = self.compute_overseas_coastal_core_distance_added_ap(
                            ids,
                            sea_dist,
                            &nearest_ports,
                            cfg,
                        );
                        base_cost.saturating_add(added_ap).max(1)
                    } else {
                        self.compute_action_cost(x, y, ids, base_cost, cfg)
                    };
                    Ok(EvaluatedAction {
                        reinforce_target: None,
                        support_owner: (owner != faction_id).then_some(owner),
                        kind,
                        cost,
                        is_enclave: !is_adjacent,
                        target_faction: cell.faction_id,
                        custom_color,
                    })
                }
            }
        }
    }

    /// 評価済みアクションを盤面へ適用し、変更後のセルと初期中核消費の有無を返す
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn apply_evaluated_action(
        &mut self,
        x: usize,
        y: usize,
        faction_id: u16,
        faction_color_id: u8,
        requested_color_id: u8,
        eval: EvaluatedAction,
        initial_core_remaining: bool,
    ) -> (Cell, bool) {
        self.apply_evaluated_action_with_rules(
            x,
            y,
            faction_id,
            faction_color_id,
            requested_color_id,
            eval,
            initial_core_remaining,
            &GameRulesConfig::default(),
        )
    }

    /// 評価済みアクション適用後のセルと初期中核消費の有無を計算する（盤面自体は変更しない）
    #[allow(clippy::too_many_arguments)]
    pub fn compute_evaluated_action_with_rules(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        faction_color_id: u8,
        requested_color_id: u8,
        eval: EvaluatedAction,
        initial_core_remaining: bool,
        rules: &GameRulesConfig,
    ) -> (Cell, bool) {
        let idx = self.idx(x, y);
        let old = self.cells[idx];
        let mut next = old;
        let mut consumed_initial_core = false;

        match eval.kind {
            ActionKind::ClaimNeutral => {
                next.faction_id = faction_id;
                next.color_id = eval.custom_color.unwrap_or(faction_color_id);
                next.layers = 1;
                next.set_assimilation_ticks(0);
                let has_other_old_core =
                    old.old_core_faction != 0 && old.old_core_faction != faction_id && old.old_core_ttl() > 0;
                // 自勢力の旧中核復帰を先に判定し、第三勢力の有効な旧中核履歴が残っているセルは保護する
                if old.old_core_faction == faction_id && old.old_core_ttl() > 0 {
                    next.set_core(true);
                    next.old_core_faction = 0;
                    next.set_old_core_ttl(0);
                } else if !has_other_old_core && initial_core_remaining {
                    // 第三勢力の旧中核履歴がなく、初期中核枠が残っていれば即時中核化
                    next.set_core(true);
                    next.old_core_faction = 0;
                    next.set_old_core_ttl(0);
                    consumed_initial_core = true;
                } else {
                    next.set_core(false);
                }
            }
            ActionKind::Reinforce => {
                // 破損データ等で layers == 255 の場合でもパニック・ラップアラウンドしないよう飽和加算
                next.layers = eval.reinforce_target.unwrap_or_else(|| old.layers.saturating_add(1)).min(rules.max_layers);
                if let Some(cid) = eval.custom_color {
                    next.color_id = cid;
                }
            }
            ActionKind::Recolor => {
                next.color_id = requested_color_id;
            }
            ActionKind::Develop => {}
            ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore => {
                next.faction_id = faction_id;
                next.color_id = eval.custom_color.unwrap_or(faction_color_id);
                next.layers = 1;
                next.set_assimilation_ticks(0);

                // 旧中核履歴の判定
                if old.is_core() {
                    // 敵の中核ドットを奪取 → 保持時間が1以上の場合のみ元の勢力の中核履歴を保持
                    next.set_core(false);
                    if rules.old_core_ttl_ticks > 0 {
                        next.old_core_faction = old.faction_id;
                        next.set_old_core_ttl(rules.old_core_ttl_ticks);
                    } else {
                        next.old_core_faction = 0;
                        next.set_old_core_ttl(0);
                    }
                } else if old.old_core_faction == faction_id && old.old_core_ttl() > 0 {
                    // 旧中核履歴が有効な間に元の勢力が奪還すると即時復活する。
                    next.set_core(true);
                    next.old_core_faction = 0;
                    next.set_old_core_ttl(0);
                } else {
                    // 敵領土奪取は初期中核枠の対象外（第三国の旧中核履歴が残っていればそのまま引き継ぐ）
                    next.set_core(false);
                }
            }
        }

        (next, consumed_initial_core)
    }

    /// アクション種別に応じた開発度遷移値を返す（変更不要なら `None`）
    pub fn next_development_for_action(
        kind: ActionKind,
        current_dev: u8,
        max_development: u8,
    ) -> Option<u8> {
        let clamped_max = max_development.max(super::MIN_OWNED_DEVELOPMENT);
        match kind {
            ActionKind::ClaimNeutral
            | ActionKind::CaptureEnemyNormal
            | ActionKind::CaptureEnemyCore => Some(super::MIN_OWNED_DEVELOPMENT),
            ActionKind::Reinforce | ActionKind::Recolor => None,
            ActionKind::Develop => Some(
                current_dev
                    .max(super::MIN_OWNED_DEVELOPMENT)
                    .saturating_add(1)
                    .min(clamped_max),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_evaluated_action_with_rules(
        &mut self,
        x: usize,
        y: usize,
        faction_id: u16,
        faction_color_id: u8,
        requested_color_id: u8,
        eval: EvaluatedAction,
        initial_core_remaining: bool,
        rules: &GameRulesConfig,
    ) -> (Cell, bool) {
        self.apply_evaluated_action_with_rules_inner(
            x,
            y,
            faction_id,
            faction_color_id,
            requested_color_id,
            eval,
            initial_core_remaining,
            rules,
            true,
        )
    }

    /// 呼び出し側が戦争・同盟支援情報付きで供給同期を実行する場合のセル適用ヘルパ
    #[allow(clippy::too_many_arguments)]
    pub fn apply_evaluated_action_with_rules_without_supply_sync(
        &mut self,
        x: usize,
        y: usize,
        faction_id: u16,
        faction_color_id: u8,
        requested_color_id: u8,
        eval: EvaluatedAction,
        initial_core_remaining: bool,
        rules: &GameRulesConfig,
    ) -> (Cell, bool) {
        self.apply_evaluated_action_with_rules_inner(
            x,
            y,
            faction_id,
            faction_color_id,
            requested_color_id,
            eval,
            initial_core_remaining,
            rules,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_evaluated_action_with_rules_inner(
        &mut self,
        x: usize,
        y: usize,
        faction_id: u16,
        faction_color_id: u8,
        requested_color_id: u8,
        eval: EvaluatedAction,
        initial_core_remaining: bool,
        rules: &GameRulesConfig,
        run_fallback_supply_sync: bool,
    ) -> (Cell, bool) {
        let idx = self.idx(x, y);
        let old = self.cells[idx];
        let (next, consumed_initial_core) = self.compute_evaluated_action_with_rules(
            x,
            y,
            faction_id,
            faction_color_id,
            requested_color_id,
            eval,
            initial_core_remaining,
            rules,
        );

        let topology_changed = old.faction_id != next.faction_id
            || old.is_land() != next.is_land()
            || old.is_core() != next.is_core();
        let fallback_sync_plan = if run_fallback_supply_sync
            && topology_changed
            && !self.cell_encirclement.is_empty()
            && rules.supply_cut_abandon_ticks > 0
        {
            Some(crate::board::plan_supply_tick_sync_after_cell_changes(
                self,
                &[(x as u16, y as u16, next)],
                &std::collections::HashSet::new(),
                None,
                true,
            ))
        } else {
            None
        };
        let fallback_relieved = if run_fallback_supply_sync
            && topology_changed
            && !self.cell_encirclement.is_empty()
            && rules.supply_cut_abandon_ticks == 0
        {
            Some(crate::board::collect_relieved_encirclement_cells(
                self,
                &[(x as u16, y as u16, next)],
                None,
            ))
        } else {
            None
        };

        self.cells[idx] = next;
        if let Some(next_dev) =
            Self::next_development_for_action(eval.kind, self.cell_development[idx], rules.max_development)
        {
            self.set_development_in_place(x, y, next_dev);
        }
        if (old.faction_id != next.faction_id || !next.is_land() || next.is_core())
            && self.cell_encirclement.remove(&idx).is_some()
        {
            self.record_encirclement_cleared(idx);
        }
        if let Some(ref sync_plan) = fallback_sync_plan {
            self.apply_supply_tick_sync_in_place(sync_plan);
        } else if let Some(relieved) = fallback_relieved {
            for ridx in relieved {
                if self.cell_encirclement.remove(&ridx).is_some() {
                    self.record_encirclement_cleared(ridx);
                }
            }
        }
        let cid = self.chunk_id(x, y);
        if cid < self.total_chunks && !self.index_dirty_chunks[cid].load(Ordering::Acquire) {
            let old_fid = if old.is_land() { old.faction_id } else { 0 };
            let new_fid = if next.is_land() { next.faction_id } else { 0 };
            let old_core_fid = if old.is_land() && old.is_core() {
                old.faction_id
            } else {
                0
            };
            let new_core_fid = if next.is_land() && next.is_core() {
                next.faction_id
            } else {
                0
            };
            if old_fid != new_fid || old_core_fid != new_core_fid {
                let mut faction_idx = self.faction_index.write();
                if old_fid != new_fid {
                    if old_fid != 0 {
                        faction_idx.adjust_cell(cid, old_fid, -1);
                    }
                    if new_fid != 0 {
                        faction_idx.adjust_cell(cid, new_fid, 1);
                    }
                }
                if old_core_fid != new_core_fid {
                    if old_core_fid != 0 {
                        faction_idx.adjust_core(cid, old_core_fid, -1);
                    }
                    if new_core_fid != 0 {
                        faction_idx.adjust_core(cid, new_core_fid, 1);
                    }
                }
            }
        }
        self.mark_chunk_dirty_internal(x, y);
        (next, consumed_initial_core)
    }

    /// 塗抹操作で初期中核枠を消費して即時中核化できるかを判定する
    /// （自勢力の中核マスに8近傍隣接する空き地、または自勢力の中核が盤面上に0個のときの空き地のみ対象）
    pub fn should_consume_initial_core_for_action(
        &self,
        x: usize,
        y: usize,
        faction_id: u16,
        eval: EvaluatedAction,
        remaining_quota: u32,
    ) -> bool {
        if remaining_quota == 0
            || faction_id == 0
            || x >= self.width
            || y >= self.height
            || eval.kind != ActionKind::ClaimNeutral
        {
            return false;
        }

        let old = self.cells[self.idx(x, y)];
        let is_reclaiming_old_core =
            !old.is_core() && old.old_core_faction == faction_id && old.old_core_ttl() > 0;
        let has_other_old_core = old.old_core_faction != 0
            && old.old_core_faction != faction_id
            && old.old_core_ttl() > 0;
        if old.is_core() || is_reclaiming_old_core || has_other_old_core {
            return false;
        }

        let min_x = x.saturating_sub(1);
        let max_x = (x + 1).min(self.width.saturating_sub(1));
        let min_y = y.saturating_sub(1);
        let max_y = (y + 1).min(self.height.saturating_sub(1));
        for ny in min_y..=max_y {
            for nx in min_x..=max_x {
                if nx == x && ny == y {
                    continue;
                }
                let c = self.cells[self.idx(nx, ny)];
                if c.is_land() && c.faction_id == faction_id && c.is_core() {
                    return true;
                }
            }
        }

        // 自勢力の中核が盤面上に0個（初回打設・割譲受領直後など）のときのみ初期中核獲得を許可
        self.sync_dirty_index_chunks();
        self.faction_index.read().core_count(faction_id) == 0
    }

    /// 新たに中核化したセル `(origin_x, origin_y)` から 8 近傍で陸続きの自勢力非中核マスを
    /// 残り初期中核枠 `remaining_quota` の上限まで BFS 順（近い順）で収集する。
    /// 既存中核と第三勢力の有効な旧中核履歴が残るマスは、枠を使わずに通過する。
    pub fn collect_connected_initial_core_promotions(
        &self,
        origin_x: usize,
        origin_y: usize,
        faction_id: u16,
        remaining_quota: u32,
    ) -> Vec<(u16, u16, Cell)> {
        if remaining_quota == 0
            || faction_id == 0
            || origin_x >= self.width
            || origin_y >= self.height
        {
            return Vec::new();
        }

        let (territory, cores) = self.count_faction_territory_and_cores(faction_id);
        let quota = remaining_quota.min(territory.saturating_sub(cores)) as usize;
        if quota == 0 {
            return Vec::new();
        }
        let mut promotions: Vec<(u16, u16, Cell)> = Vec::new();
        let eligible = |cell: Cell| {
            !cell.is_core() && (cell.old_core_faction == 0
                || cell.old_core_faction == faction_id
                || cell.old_core_ttl() == 0)
        };
        // 最初の昇格候補は起点・既存中核・保護中の旧中核のいずれかに隣接する。
        // 大勢力で非中核が少ない場合だけ、非中核を含むチャンクから逆に確認する。
        if territory > 10_000 && territory - cores <= 64 {
            let index = self.faction_index.read();
            let core_chunks = index.faction_core_chunks.get(&faction_id);
            let possible = index.faction_chunks[&faction_id].iter().any(|(&id, &count)| {
                if core_chunks.and_then(|m| m.get(&id)) == Some(&count) {
                    return false;
                }
                let x0 = id % self.chunks_x * CHUNK_SIZE;
                let y0 = id / self.chunks_x * CHUNK_SIZE;
                for y in y0..y0 + CHUNK_SIZE {
                    for x in x0..x0 + CHUNK_SIZE {
                        let cell = self.cells[self.idx(x, y)];
                        if !cell.is_land() || cell.faction_id != faction_id || !eligible(cell) {
                            continue;
                        }
                        for ny in y.saturating_sub(1)..=(y + 1).min(self.height - 1) {
                            for nx in x.saturating_sub(1)..=(x + 1).min(self.width - 1) {
                                let n = self.cells[self.idx(nx, ny)];
                                if (nx, ny) == (origin_x, origin_y)
                                    || (n.is_land() && n.faction_id == faction_id && !eligible(n))
                                {
                                    return true;
                                }
                            }
                        }
                    }
                }
                false
            });
            if !possible {
                return promotions;
            }
        }
        let mut visited = vec![0u64; self.cells.len().div_ceil(64)];
        let mut visit = |idx: usize| {
            let word = &mut visited[idx / 64];
            let mask = 1u64 << (idx % 64);
            let first = *word & mask == 0;
            *word |= mask;
            first
        };
        let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

        let origin_idx = self.idx(origin_x, origin_y);
        visit(origin_idx);
        queue.push_back((origin_x, origin_y));

        while let Some((cx, cy)) = queue.pop_front() {
            let min_x = cx.saturating_sub(1);
            let max_x = (cx + 1).min(self.width.saturating_sub(1));
            let min_y = cy.saturating_sub(1);
            let max_y = (cy + 1).min(self.height.saturating_sub(1));

            for ny in min_y..=max_y {
                for nx in min_x..=max_x {
                    if nx == cx && ny == cy {
                        continue;
                    }
                    let nidx = self.idx(nx, ny);
                    if !visit(nidx) {
                        continue;
                    }
                    let cell = self.cells[nidx];
                    if !cell.is_land() || cell.faction_id != faction_id {
                        continue;
                    }

                    if eligible(cell) {
                        let mut promoted = cell;
                        promoted.set_core(true);
                        promoted.set_assimilation_ticks(0);
                        promoted.old_core_faction = 0;
                        promoted.set_old_core_ttl(0);
                        promotions.push((nx as u16, ny as u16, promoted));
                        if promotions.len() >= quota {
                            return promotions;
                        }
                    }

                    queue.push_back((nx, ny));
                }
            }
        }

        promotions
    }

    /// 連結による初期中核昇格セルをインメモリ盤面へ反映し、包囲経過状態とチャンク索引を整合更新する。
    /// 包囲経過状態のクリアが発生した場合は `true` を返す。
    pub fn apply_initial_core_promotions_in_place(
        &mut self,
        promotions: &[(u16, u16, Cell)],
        faction_id: u16,
    ) -> bool {
        if promotions.is_empty() {
            return false;
        }
        let mut encirclement_removed = false;
        let mut faction_idx = self.faction_index.write();
        for &(x, y, promoted) in promotions {
            let ux = x as usize;
            let uy = y as usize;
            if ux >= self.width || uy >= self.height {
                continue;
            }
            let idx = self.idx(ux, uy);
            let old = self.cells[idx];
            self.cells[idx] = promoted;
            if self.cell_encirclement.remove(&idx).is_some() {
                self.record_encirclement_cleared(idx);
                encirclement_removed = true;
            }
            let cid = self.chunk_id(ux, uy);
            if cid < self.total_chunks
                && !self.index_dirty_chunks[cid].load(Ordering::Acquire)
                && old.is_land()
                && old.faction_id == faction_id
                && !old.is_core()
                && promoted.is_land()
                && promoted.faction_id == faction_id
                && promoted.is_core()
            {
                faction_idx.adjust_core(cid, faction_id, 1);
            }
            self.mark_chunk_dirty_internal(ux, uy);
        }
        encirclement_removed
    }

    /// 指定座標以外に、指定勢力が所有する中核マスが存在するかを返す (O(1))
    pub fn has_other_core_cell(&self, faction_id: u16, exclude_x: usize, exclude_y: usize) -> bool {
        if faction_id == 0 || exclude_x >= self.width || exclude_y >= self.height {
            return false;
        }
        self.sync_dirty_index_chunks();
        let excluded = self.cells[self.idx(exclude_x, exclude_y)];
        let excluded_count =
            u32::from(excluded.is_land() && excluded.faction_id == faction_id && excluded.is_core());
        self.faction_index.read().core_count(faction_id) > excluded_count
    }

    /// 指定座標以外に、指定勢力が所有する領土マス（中核・非中核問わず）が存在するかを返す (O(1))
    pub fn has_other_territory_cell(
        &self,
        faction_id: u16,
        exclude_x: usize,
        exclude_y: usize,
    ) -> bool {
        if faction_id == 0 || exclude_x >= self.width || exclude_y >= self.height {
            return false;
        }
        self.sync_dirty_index_chunks();
        let excluded = self.cells[self.idx(exclude_x, exclude_y)];
        let excluded_count = u32::from(excluded.is_land() && excluded.faction_id == faction_id);
        self.faction_index.read().territory_count(faction_id) > excluded_count
    }

    /// 指定勢力が盤面上に1マスでも領土を所有しているかを返す (O(1))
    pub fn has_any_territory_cell(&self, faction_id: u16) -> bool {
        if faction_id == 0 {
            return false;
        }
        self.sync_dirty_index_chunks();
        self.faction_index.read().territory_count(faction_id) > 0
    }

    pub fn faction_color_diffs(&self, fid: u16, old: u8, new: u8) -> Vec<(u16, u16, Cell)> {
        self.sync_dirty_index_chunks();
        let mut chunks: Vec<_> = {
            let index = self.faction_index.read();
            let Some(owned) = index.faction_chunks.get(&fid) else { return Vec::new() };
            owned.keys().copied().collect()
        };
        chunks.sort_unstable();
        let mut diffs = Vec::new();
        for chunk in chunks {
            let x0 = chunk % self.chunks_x * CHUNK_SIZE;
            let y0 = chunk / self.chunks_x * CHUNK_SIZE;
            for y in y0..y0 + CHUNK_SIZE {
                for x in x0..x0 + CHUNK_SIZE {
                    let mut cell = self.cells[self.idx(x, y)];
                    if cell.faction_id == fid && cell.color_id == old {
                        cell.color_id = new;
                        diffs.push((x as u16, y as u16, cell));
                    }
                }
            }
        }
        diffs
    }

    /// 指定勢力の残存領土（空き地化）および塗り記録と旧中核履歴クリアの差分を収集する（盤面自体は変更しない）
    pub fn collect_clear_faction_diffs(
        &self,
        faction_id: u16,
        exclude: Option<(usize, usize)>,
    ) -> (Vec<(u16, u16, Cell)>, Vec<(u16, u16, u32)>) {
        if faction_id == 0 {
            return Default::default();
        }
        let w = self.width;
        let h = self.height;
        let mut painters = Vec::new();
        let mut diffs = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if exclude == Some((x, y)) {
                    continue;
                }
                let mut cell = self.cells[self.idx(x, y)];
                let mut changed = false;
                if cell.faction_id == faction_id {
                    if self.painter_at(x, y) != 0 {
                        painters.push((x as u16, y as u16, 0));
                    }
                    cell.faction_id = 0;
                    cell.color_id = 0;
                    cell.layers = 0;
                    cell.set_core(false);
                    cell.set_assimilation_ticks(0);
                    changed = true;
                }
                if cell.old_core_faction == faction_id {
                    cell.clear_old_core_history();
                    changed = true;
                }
                if changed {
                    diffs.push((x as u16, y as u16, cell));
                }
            }
        }
        (diffs, painters)
    }

    /// 指定勢力の領土および旧中核履歴を盤面上で直接クリアし、変更セル一覧を返す
    pub fn clear_faction_cells_in_place(&mut self, faction_id: u16) -> Vec<(u16, u16, Cell)> {
        if faction_id == 0 {
            return Vec::new();
        }
        let mut fids = std::collections::HashSet::with_capacity(1);
        fids.insert(faction_id);
        self.clear_factions_cells_in_place(&fids)
    }

    /// 複数勢力の領土および旧中核履歴を 1 パスで盤面上で直接クリアし、変更セル一覧を返す
    pub fn clear_factions_cells_in_place(
        &mut self,
        fids: &std::collections::HashSet<u16>,
    ) -> Vec<(u16, u16, Cell)> {
        if fids.is_empty() {
            return Vec::new();
        }
        let w = self.width;
        let h = self.height;
        let mut diffs = Vec::new();
        let mut dirty_cids = std::collections::BTreeSet::new();
        for y in 0..h {
            for x in 0..w {
                let idx = self.idx(x, y);
                let mut cell = self.cells[idx];
                let mut changed = false;
                if cell.faction_id != 0 && fids.contains(&cell.faction_id) {
                    cell.faction_id = 0;
                    cell.color_id = 0;
                    cell.layers = 0;
                    cell.set_core(false);
                    cell.set_assimilation_ticks(0);
                    if self.cell_painters[idx] != 0 {
                        self.cell_painters[idx] = 0;
                        self.mark_painter_chunk_dirty_internal(x, y);
                    }
                    if self.cell_development[idx] != 0 {
                        self.cell_development[idx] = 0;
                        self.mark_development_chunk_dirty_internal(x, y);
                    }
                    if self.cell_encirclement.remove(&idx).is_some() {
                        self.record_encirclement_cleared(idx);
                    }
                    changed = true;
                }
                if cell.old_core_faction != 0 && fids.contains(&cell.old_core_faction) {
                    cell.clear_old_core_history();
                    changed = true;
                }
                if changed {
                    self.cells[idx] = cell;
                    self.mark_chunk_dirty_internal(x, y);
                    dirty_cids.insert(self.chunk_id(x, y));
                    diffs.push((x as u16, y as u16, cell));
                }
            }
        }
        if !dirty_cids.is_empty() {
            let cids: Vec<usize> = dirty_cids.into_iter().collect();
            self.mark_index_dirty_ids(&cids);
        }
        diffs
    }

    /// 盤面上に残る旧中核履歴の残り Tick を新しいルール上限へクランプ（0 指定時は全消去）する差分を収集する
    pub fn collect_clamp_old_core_ttl_diffs(&self, max_ttl: u8) -> Vec<(u16, u16, Cell)> {
        let w = self.width;
        let h = self.height;
        let mut diffs = Vec::new();
        for y in 0..h {
            let row_start = y * w;
            for x in 0..w {
                let mut cell = self.cells[row_start + x];
                if !cell.is_land() {
                    continue;
                }
                if max_ttl == 0 {
                    if cell.old_core_faction != 0 || cell.old_core_ttl() != 0 {
                        cell.clear_old_core_history();
                        diffs.push((x as u16, y as u16, cell));
                    }
                } else if cell.old_core_ttl() > max_ttl {
                    cell.set_old_core_ttl(max_ttl);
                    diffs.push((x as u16, y as u16, cell));
                }
            }
        }
        diffs
    }
}

enum CoreDistanceLookup {
    NoCoreOrInvalid,
    Found(usize),
    BeyondMaxSearchDist,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overseas_skips_distant_isolated_cell_on_same_row() {
        let mut terrain = vec![0; 500_000];
        for x in [8, 10, 12, 25] {
            terrain[10_000 + x] = 1;
        }
        let mut board = Board::from_terrain(1000, 500, &terrain);
        for x in [8, 12, 25] {
            let cell = &mut board.cells[10_000 + x];
            cell.faction_id = 1;
            cell.layers = 1;
            cell.set_core(x != 25);
            board.mark_chunk_dirty(x, 10);
        }
        for limit in [None, Some(2)] {
            let mut visits = 0;
            let found = board.find_nearest_overseas_coastal_cells_within_counted(
                10, 10, 1, limit, &mut visits,
            );
            assert_eq!(found, Some((2, vec![(8, 10), (12, 10)])));
            assert_eq!(visits, 0);
        }
    }

    #[test]
    fn find_nearest_overseas_coastal_cells_within_prunes_strictly_farther_and_keeps_ties() {
        // 200x100 (CHUNK_SIZE=50 の倍数) の盤面で、海を挟んで複数の港を配置する
        let w = 200usize;
        let h = 100usize;
        let mut terrain = vec![0u8; w * h]; // 海
        // 対象沿岸 (10, 10)
        terrain[10 * w + 10] = 1;
        // 勢力1の近い港 (10, 15) -> 距離5
        terrain[15 * w + 10] = 1;
        // 勢力2の同距離港 (15, 10) -> 距離5
        terrain[10 * w + 15] = 1;
        // 勢力3の遠い港 (140, 10) -> 距離130 (別50x50チャンク)
        terrain[10 * w + 140] = 1;

        let mut board = Board::from_terrain(w, h, &terrain);
        board.cells[15 * w + 10].faction_id = 1;
        board.cells[10 * w + 15].faction_id = 2;
        board.cells[10 * w + 140].faction_id = 3;
        let chunks_x = w.div_ceil(CHUNK_SIZE);
        let dirty_cids: Vec<usize> = [(10usize, 15usize), (15, 10), (140, 10)]
            .into_iter()
            .map(|(x, y)| (y / CHUNK_SIZE) * chunks_x + (x / CHUNK_SIZE))
            .collect();
        board.mark_index_dirty_ids(&dirty_cids);
        board.sync_dirty_index_chunks();

        // 基準探索: 全勢力とも見つかる
        let (d1, p1) = board.find_nearest_overseas_coastal_cells(10, 10, 1).unwrap();
        assert_eq!(d1, 5);
        assert_eq!(p1, vec![(10, 15)]);
        let (d3_full, _) = board.find_nearest_overseas_coastal_cells(10, 10, 3).unwrap();
        assert_eq!(d3_full, 130);

        // max_dist = 5 を渡すと、同距離の勢力2は見つかり、厳密に遠い勢力3は枝刈りされる
        let (d2, p2) = board
            .find_nearest_overseas_coastal_cells_within(10, 10, 2, Some(d1))
            .unwrap();
        assert_eq!(d2, 5);
        assert_eq!(p2, vec![(15, 10)]);
        assert!(board
            .find_nearest_overseas_coastal_cells_within(10, 10, 3, Some(d1))
            .is_none());
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static SUPPLY_SEARCHES: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 自国を先頭にし、DB の昇順候補はそのまま利用する。
pub(crate) fn supply_priority(ids: &[u16], own: u16) -> impl Iterator<Item = u16> + '_ {
    let mut ordered = std::borrow::Cow::Borrowed(ids);
    if !ids.is_sorted() {
        ordered.to_mut().sort_unstable();
    }
    let first = ids.contains(&own).then_some(own);
    first.into_iter().chain((0..ids.len()).map(move |i| ordered[i]).filter(move |&id| id != own))
}

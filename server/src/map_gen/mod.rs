mod continent;
mod geometry;
mod islands;
mod noise;

#[cfg(test)]
mod tests;

#[cfg(test)]
use geometry::LandBody;
#[cfg(test)]
use islands::allocate_island_targets;

use rand::{rngs::StdRng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::cmp::{Ordering, Reverse};

/// 選択可能なマップサイズ一覧 (width, height)
pub const ALLOWED_MAP_DIMENSIONS: &[(usize, usize)] = &[
    (250, 250),
    (500, 500),
    (1000, 500),
    (1000, 1000),
];
/// デフォルトマップサイズ (250×250)
pub const DEFAULT_MAP_SIZE: usize = 250;
/// デフォルト陸地割合 (%)
pub const DEFAULT_LAND_RATIO_PCT: u32 = 35;
/// デフォルト大陸サイズ割合 (全陸地に対する %)
pub const DEFAULT_CONTINENT_RATIO_PCT: u32 = 95;
/// デフォルトの島数上限
pub const DEFAULT_MAX_ISLAND_COUNT: Option<u32> = Some(20);
/// デフォルトの湖数上限
pub const DEFAULT_MAX_LAKE_COUNT: Option<u32> = Some(10);
/// 全陸地に対する大陸サイズ割合の最小値 (%)
pub const MIN_CONTINENT_RATIO_PCT: u32 = 40;
/// 全陸地に対する大陸サイズ割合の最大値 (%)
pub const MAX_CONTINENT_RATIO_PCT: u32 = 100;
/// 島数上限設定の最小値（制限あり時）
pub const MIN_ISLAND_COUNT_LIMIT: u32 = 1;
/// 島数上限設定の最大値（None は「制限なし」）
pub const MAX_ISLAND_COUNT_LIMIT: u32 = 30;
/// 湖は 0 個（湖なし）から指定可能
/// 湖の最小マス数（意図的に掘る湖と自然生成の閉水域の両方に適用）
pub(super) const MIN_LAKE_SIZE: usize = 30;
pub const MAX_LAKE_COUNT_LIMIT: u32 = 30;
/// 地形生成で許容するマップ一辺の最大サイズ（整数オーバーフロー・OOM防止）
const MAX_TERRAIN_SIZE: usize = 2048;
/// JavaScript の安全な整数範囲（Number.MAX_SAFE_INTEGER）をシード上限とする
pub const MAX_SAFE_SEED: u64 = (1u64 << 53) - 1;
/// 陸塊評価の有効半径下限（1000×1000 の中小島でも falloff 勾配を維持するため 1.5px 相当に設定）
const MIN_LAND_BODY_EFF_R: f64 = 0.0015;

/// マップサイズごとの破綻しない設定範囲
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MapSizeLimits {
    pub width: usize,
    pub height: usize,
    pub min_land_ratio_pct: u32,
    pub max_land_ratio_pct: u32,
    pub min_continent_ratio_pct: u32,
    pub max_continent_ratio_pct: u32,
    pub min_island_count_limit: u32,
    pub max_island_count_limit: u32,
    pub max_lake_count_limit: u32,
}

/// マップサイズ (width, height) に応じた安全な設定範囲を返す
pub fn limits_for_dimensions(width: usize, height: usize) -> Option<MapSizeLimits> {
    if ALLOWED_MAP_DIMENSIONS.contains(&(width, height)) {
        Some(MapSizeLimits {
            width,
            height,
            min_land_ratio_pct: 15,
            max_land_ratio_pct: 70,
            min_continent_ratio_pct: MIN_CONTINENT_RATIO_PCT,
            max_continent_ratio_pct: MAX_CONTINENT_RATIO_PCT,
            min_island_count_limit: MIN_ISLAND_COUNT_LIMIT,
            max_island_count_limit: MAX_ISLAND_COUNT_LIMIT,
            max_lake_count_limit: MAX_LAKE_COUNT_LIMIT,
        })
    } else {
        None
    }
}

/// 全サイズの上限値リストを返す（管理UI向け）
pub fn all_size_limits() -> Vec<MapSizeLimits> {
    ALLOWED_MAP_DIMENSIONS
        .iter()
        .filter_map(|&(w, h)| limits_for_dimensions(w, h))
        .collect()
}

/// マップ生成パラメータ
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MapGenParams {
    /// 横幅 (250 / 500 / 1000)
    pub width: usize,
    pub height: usize,
    /// 陸地の割合 (%)
    pub land_ratio_pct: u32,
    /// 全陸地に対する大陸サイズの割合 (%)
    pub continent_ratio_pct: u32,
    /// 島の数の上限 (None = 制限なし, Some(1..=30) = 最大島数)
    #[serde(default)]
    pub max_island_count: Option<u32>,
    /// 湖の数の上限（None は面積に応じて抽選、0 は湖なし）
    #[serde(default)]
    pub max_lake_count: Option<u32>,
    #[serde(default = "crate::map_gen::default_lake_area_pct")]
    pub max_lake_area_pct: u32,
    /// 地形生成シード値
    pub seed: u64,
}

pub(crate) fn default_lake_area_pct() -> u32 {
    5
}

impl MapGenParams {
    pub fn default_with_seed(seed: u64) -> Self {
        Self {
            width: DEFAULT_MAP_SIZE,
            height: DEFAULT_MAP_SIZE,
            land_ratio_pct: DEFAULT_LAND_RATIO_PCT,
            continent_ratio_pct: DEFAULT_CONTINENT_RATIO_PCT,
            max_island_count: DEFAULT_MAX_ISLAND_COUNT,
            max_lake_count: DEFAULT_MAX_LAKE_COUNT,
            max_lake_area_pct: default_lake_area_pct(),
            seed,
        }
    }

    /// サイズや面積設定を引き継ぎつつシード値だけ差し替える
    pub fn with_seed(self, seed: u64) -> Self {
        Self { seed, ..self }
    }

    /// サイズごとの上限・下限に照らして妥当性を検証する
    pub fn validate(&self) -> Result<(), String> {
        let (width, height) = (self.width, self.height);
        let Some(lim) = limits_for_dimensions(width, height) else {
            return Err(format!(
                "未対応のマップサイズです: {}×{} (選択可能: {:?})",
                width, height, ALLOWED_MAP_DIMENSIONS
            ));
        };
        if self.land_ratio_pct < lim.min_land_ratio_pct
            || self.land_ratio_pct > lim.max_land_ratio_pct
        {
            return Err(format!(
                "サイズ {}×{} の陸地割合は {}%〜{}% の範囲で指定してください",
                width, height, lim.min_land_ratio_pct, lim.max_land_ratio_pct
            ));
        }
        if self.continent_ratio_pct < lim.min_continent_ratio_pct
            || self.continent_ratio_pct > lim.max_continent_ratio_pct
        {
            return Err(format!(
                "サイズ {}×{} の大陸割合は {}%〜{}% の範囲で指定してください",
                width, height, lim.min_continent_ratio_pct, lim.max_continent_ratio_pct
            ));
        }
        if let Some(limit) = self.max_island_count {
            if limit < lim.min_island_count_limit || limit > lim.max_island_count_limit {
                return Err(format!(
                    "サイズ {}×{} の島数上限は {}〜{} または制限なしで指定してください",
                    width, height, lim.min_island_count_limit, lim.max_island_count_limit
                ));
            }
        }
        if self
            .max_lake_count
            .is_some_and(|limit| limit > lim.max_lake_count_limit)
        {
            return Err(format!(
                "サイズ {width}×{height} の湖数上限は 0〜{} または制限なしで指定してください",
                lim.max_lake_count_limit
            ));
        }
        if !(1..=20).contains(&self.max_lake_area_pct) {
            return Err("湖1つの最大面積は1〜20%で指定してください".into());
        }
        if self.seed > MAX_SAFE_SEED {
            return Err(format!(
                "シード値が許容上限 ({}) を超えています",
                MAX_SAFE_SEED
            ));
        }
        Ok(())
    }
}

/// 固定シード設定 (`SEIRYOKUZU_MAP_SEED`) 使用時にシーズン番号ごとの決定論的シードを導出する
/// シーズン 1 以下は元シードをそのまま返し、シーズン 2 以降は SplitMix64 で 1..=MAX_SAFE_SEED へ混合する
pub fn derive_season_seed(base_seed: u64, season_id: i64) -> u64 {
    let clamped_base = base_seed.min(MAX_SAFE_SEED);
    if season_id <= 1 {
        return clamped_base;
    }
    let mut z = clamped_base ^ (season_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    1 + (z % MAX_SAFE_SEED)
}

/// 決定論的 BinaryHeap 用ラッパー（高度降順、同値時はインデックス昇順でタイブレーク）
#[derive(Clone, Copy, Debug)]
pub(super) struct HeightCell {
    pub(super) score: f32,
    pub(super) idx: usize,
}

impl PartialEq for HeightCell {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.idx == other.idx
    }
}

impl Eq for HeightCell {}

impl PartialOrd for HeightCell {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeightCell {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| Reverse(self.idx).cmp(&Reverse(other.idx)))
    }
}

pub(super) const DIRS8: &[(isize, isize)] = &[
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-1, -1),
    (-1, 1),
    (1, -1),
    (1, 1),
];

/// 指定パラメータに基づき width×height の地形配列 (0: 海, 1: 陸地) を生成する
/// 大陸は1つに固定し、半島・湾とランダムな島々・湖（最小30マス）を決定論的に生成する
pub fn generate_terrain(params: &MapGenParams) -> Vec<u8> {
    let (width, height) = (params.width, params.height);
    if width > MAX_TERRAIN_SIZE || height > MAX_TERRAIN_SIZE {
        return Vec::new();
    }
    let Some(total) = width.checked_mul(height) else {
        return Vec::new();
    };
    // 外周1pxは海にする仕様のため、幅または高さが3未満はすべて海として返す
    if width < 3 || height < 3 {
        return vec![0u8; total];
    }

    let mut rng = StdRng::seed_from_u64(params.seed);

    let land_frac = (params.land_ratio_pct as f64 / 100.0).clamp(0.10, 0.75);
    let cont_share = (params.continent_ratio_pct as f64 / 100.0).clamp(0.40, 1.00);
    let inner_total = (width - 2) * (height - 2);
    let target_total_land = (((total as f64) * land_frac).round() as usize).clamp(1, inner_total);
    let target_cont_land =
        (((target_total_land as f64) * cont_share).round() as usize).clamp(1, target_total_land);

    let mut cont =
        continent::generate_continent(params, width, height, total, target_cont_land, &mut rng);
    let actual_cont_land = cont.cont_cells.len();
    let target_island_land =
        if params.continent_ratio_pct >= 100 || params.max_island_count == Some(0) {
            0
        } else {
            target_total_land.saturating_sub(actual_cont_land)
        };
    let owners = if target_island_land > 0 {
        islands::generate_islands(
            params,
            width,
            height,
            total,
            target_island_land,
            &mut rng,
            &mut cont,
        )
    } else {
        Vec::new()
    };
    limit_lakes(
        width,
        &mut cont.terrain,
        &owners,
        params.max_lake_count.map_or(usize::MAX, |v| v as usize),
        params.max_lake_area_pct.clamp(1, 20) as usize,
        params.max_island_count,
        &mut rng,
    );
    cont.terrain
}

/// 外海島の生成・内陸島の除去が終わった時点で全ての閉水域を判定する。
fn limit_lakes(
    width: usize,
    terrain: &mut [u8],
    owners: &[u16],
    limit: usize,
    pct: usize,
    island_limit: Option<u32>,
    rng: &mut StdRng,
) {
    let regions =
        crate::board::compute_sea_region_ids(terrain, width, terrain.len() / width, |&v| v == 1);
    // 0 は陸、外周は必ず海なので 1 が外海。
    let last = regions.iter().copied().max().unwrap() as usize;
    if last <= 1 {
        return;
    }
    // 島を生成しない場合は全陸地が大陸（ID 1）。
    let owner = |i: usize| owners.get(i).copied().unwrap_or(1) as usize;
    let mut land = vec![0usize; owners.iter().copied().max().unwrap_or(1) as usize + 1];
    let mut sizes = vec![0usize; last + 1];
    let mut lakes = Vec::with_capacity(last - 1);
    for (i, &id) in regions.iter().enumerate() {
        let id = id as usize;
        // 行優先で最初に見つかる湖セルの真上は、必ず湖を囲む陸塊。
        if id > 1 && sizes[id] == 0 {
            lakes.push((id, owner(i - width)));
        }
        if id == 0 {
            land[owner(i)] += 1;
        }
        sizes[id] += 1;
    }
    // 外岸を削った後の面積は、元の陸と残す湖の和。湖中島はこの後に置く。
    lakes.sort_unstable_by_key(|&(id, _)| (Reverse(sizes[id]), id));
    // 降順なので最小サイズ未満は末尾に固まる。先に除外して枠と面積計算から外す。
    let eligible = lakes.partition_point(|&(id, _)| sizes[id] >= MIN_LAKE_SIZE);
    let mut area = land.clone();
    let mut kept = vec![false; last + 1];
    let mut filled = vec![0usize; land.len()];
    let mut next = limit.min(eligible);
    for &(id, body) in &lakes[..next] {
        kept[id] = true;
        area[body] += sizes[id];
    }
    // 大きい順なので、同じ陸塊で一度上限内になれば以降の小湖も収まる。
    // 落選した分だけ次の候補を繰り上げ、各候補を一度だけ判定する。
    for &(id, body) in &lakes[..eligible] {
        if kept[id] && sizes[id] > area[body] * pct / 100 {
            kept[id] = false;
            area[body] -= sizes[id];
            if let Some(&(other, parent)) = lakes[..eligible].get(next) {
                kept[other] = true;
                area[parent] += sizes[other];
                next += 1;
            }
        }
        if !kept[id] {
            filled[body] += sizes[id];
        }
    }
    for &(id, body) in &lakes[eligible..] {
        filled[body] += sizes[id];
    }
    if filled.iter().any(|&v| v > 0) {
        compensate_lakes(width, terrain, &regions, &kept, &mut filled, owner);
        if filled.iter().any(|&v| v > 0) {
            // 環状湖などで岸を削れない陸塊だけ全湖を埋める。元の水域から一度だけ再構築。
            for &(id, body) in &lakes {
                if filled[body] > 0 {
                    kept[id] = false;
                    area[body] = land[body];
                }
            }
            filled.fill(0);
            for &(id, body) in &lakes {
                if !kept[id] {
                    filled[body] += sizes[id];
                }
            }
            compensate_lakes(width, terrain, &regions, &kept, &mut filled, owner);
            assert!(filled.iter().all(|&n| n == 0), "湖の陸地補正が未完了");
        }
    }
    if !owners.is_empty() {
        let slots = island_limit
            .map_or(usize::MAX, |v| v as usize)
            .saturating_sub(land.iter().skip(2).filter(|&&n| n > 0).count());
        islands::place_lake_islands(
            width, terrain, owners, &regions, &sizes, &kept, &land, &area, slots, rng,
        );
    }
}

fn compensate_lakes(
    width: usize,
    terrain: &mut [u8],
    regions: &[u32],
    kept: &[bool],
    filled: &mut [usize],
    owner: impl Fn(usize) -> usize,
) {
    // 埋めた湖と同じ陸塊の外海側だけを削る。
    let mut coast = std::collections::VecDeque::new();
    for (i, &id) in regions.iter().enumerate() {
        terrain[i] = u8::from(id == 0 || (id > 1 && !kept[id as usize]));
        if id != 0 || filled.get(owner(i)).copied().unwrap_or(0) == 0 {
            continue;
        }
        if [i - width, i + width, i - 1, i + 1]
            .iter()
            .any(|&j| regions[j] == 1)
        {
            coast.push_back((i, owner(i)));
        }
    }
    // 一周で足りない場合は新しい海岸も候補にし、陸を分断しないマスだけ削る。
    while let Some((i, body)) = coast.pop_front() {
        if filled[body] == 0 || terrain[i] == 0 {
            continue;
        }
        let (up, down) = (i - width, i + width);
        // 4近傍の水が周囲で一続きなら、陸の8連結と水の4連結を保てる。
        // 斜めだけの水は削るマスに接続しないので数えない。
        let sides = [up, i + 1, down, i - 1];
        let corners = [up + 1, down + 1, down - 1, up - 1];
        let mut arcs = 0;
        for k in 0..4 {
            if terrain[sides[k]] == 0
                && (terrain[corners[k]] == 1 || terrain[sides[(k + 1) % 4]] == 1)
            {
                arcs += 1;
            }
        }
        if arcs == 1 {
            terrain[i] = 0;
            filled[body] -= 1;
            if filled[body] > 0 {
                // 斜めの変化で削れるようになった岸も再評価する。
                for j in sides {
                    if terrain[j] == 1 {
                        coast.push_back((j, body));
                    }
                }
                for (k, j) in corners.into_iter().enumerate() {
                    if terrain[j] == 1
                        && (terrain[sides[k]] == 0 || terrain[sides[(k + 1) % 4]] == 0)
                    {
                        coast.push_back((j, body));
                    }
                }
            }
        }
    }
}

// 周囲8マスで陸と水がそれぞれ一続きなら、削っても陸や水路は分断されない。
fn simple_coast(terrain: &[u8], width: usize, i: usize) -> bool {
    let (up, down) = (i - width, i + width);
    let ring = [
        up,
        up + 1,
        i + 1,
        down + 1,
        down,
        down - 1,
        i - 1,
        up - 1,
        up,
    ];
    ring.windows(2)
        .filter(|p| terrain[p[0]] != terrain[p[1]])
        .count()
        == 2
}

use super::geometry::{
    pick_organic_angle, ray_room_to_margin, sample_feature_count, sample_feature_scales,
    BayFeature, FeatureScale, LandBody, PeninsulaFeature,
};
use super::noise::{fbm_bandlimited, smooth_max, smoothstep};
use super::{HeightCell, MapGenParams, DIRS8};
use rand::{rngs::StdRng, Rng};
use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::f64::consts::{PI, TAU};

pub(super) struct ContinentResult {
    pub(super) terrain: Vec<u8>,
    pub(super) cont_cells: Vec<usize>,
    pub(super) ref_size: f64,
    pub(super) inv: f64,
    pub(super) nyquist_max_freq: f64,
    pub(super) safe_lo_x: usize,
    pub(super) safe_hi_x: usize,
    pub(super) safe_lo_y: usize,
    pub(super) safe_hi_y: usize,
}

/// 最大連結成分のセルのみを残し、他の連結成分を海に戻す
fn keep_largest_component(
    width: usize,
    height: usize,
    terrain: &mut [u8],
    lo_x: usize,
    hi_x: usize,
    lo_y: usize,
    hi_y: usize,
) -> Vec<usize> {
    let total = width * height;
    let mut visited = vec![false; total];
    let mut largest: Vec<usize> = Vec::new();
    let mut q = VecDeque::new();

    for y in lo_y..hi_y {
        for x in lo_x..hi_x {
            let idx = y * width + x;
            if terrain[idx] == 1 && !visited[idx] {
                visited[idx] = true;
                q.push_back((x, y));
                let mut comp = Vec::new();
                while let Some((cx, cy)) = q.pop_front() {
                    comp.push(cy * width + cx);
                    for &(dx, dy) in DIRS8 {
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx >= lo_x as isize
                            && nx < hi_x as isize
                            && ny >= lo_y as isize
                            && ny < hi_y as isize
                        {
                            let nidx = (ny as usize) * width + (nx as usize);
                            if terrain[nidx] == 1 && !visited[nidx] {
                                visited[nidx] = true;
                                q.push_back((nx as usize, ny as usize));
                            }
                        }
                    }
                }
                if comp.len() > largest.len() {
                    largest = comp;
                }
            }
        }
    }

    terrain.fill(0);
    for &idx in &largest {
        terrain[idx] = 1;
    }
    largest
}

/// 湖の周囲に陸を1マス以上残し、外海との接続や大陸の分断を防ぐ。
fn carve_lakes(
    width: usize,
    terrain: &mut [u8],
    cont_cells: &mut Vec<usize>,
    params: &MapGenParams,
    rng: &mut StdRng,
) -> Vec<usize> {
    let height = terrain.len() / width;
    let area = cont_cells.len();
    let cap = area * params.max_lake_area_pct.clamp(1, 20) as usize / 100;
    if params.max_lake_count == Some(0) || cap < super::MIN_LAKE_SIZE {
        return Vec::new();
    }
    // 3×3 が陸の中心だけを一度収集し、細い半島などを配置余地から除く。
    let centers: Vec<_> = cont_cells
        .iter()
        .copied()
        .filter(|&i| {
            [i - width, i, i + width]
                .iter()
                .all(|&j| !terrain[j - 1..=j + 1].contains(&0))
        })
        .collect();
    if centers.is_empty() {
        return Vec::new();
    }
    let count = match params.max_lake_count {
        Some(limit) => rng.gen_range(1..=limit.min(super::MAX_LAKE_COUNT_LIMIT)) as usize,
        None => {
            let scale = (centers.len() as f64).sqrt() / 15.0;
            (scale * rng.gen_range(0.8..=1.3)).round().max(1.0) as usize
        }
    };
    // 大盤面でも湖の合計面積が陸塊に対して過大にならないよう半径を抑える。
    let max_radius = ((area as f64 / count as f64).sqrt() * 0.12).max(2.0);
    let mut lakes = Vec::new();
    for _ in 0..count {
        let mut radius = rng.gen_range(2.0..=max_radius);
        for attempt in 0..32 {
            if radius > 1.75 && attempt > 0 && attempt % 8 == 0 {
                radius = (radius * 0.7).max(1.75);
            }
            let reach = (radius * 2.0).floor() as usize;
            let margin = reach + 1;
            let idx = centers[rng.gen_range(0..centers.len())];
            let (cx, cy) = (idx % width, idx / width);
            if cx < margin || cy < margin || cx + margin >= width || cy + margin >= height {
                continue;
            }
            if (cy - margin..=cy + margin)
                .any(|y| terrain[y * width + cx - margin..=y * width + cx + margin].contains(&0))
            {
                continue;
            }
            let lake = LandBody::new(
                cx as f64,
                cy as f64,
                radius,
                rng.gen_range(0.6..1.6),
                rng.gen_range(0.0..TAU),
                [
                    (2.0, 0.12, rng.gen_range(0.0..TAU)),
                    (3.0, 0.10, rng.gen_range(0.0..TAU)),
                    (5.0, 0.06, rng.gen_range(0.0..TAU)),
                ],
                1.0,
            );
            let start = lakes.len();
            // 中心から4近傍で掘り進め、輪郭の離れた水マスや取り残された陸を作らない。
            terrain[idx] = 0;
            lakes.push(idx);
            let mut next = start;
            while next < lakes.len() && lakes.len() - start <= cap {
                let i = lakes[next];
                next += 1;
                for j in [i - width, i + width, i - 1, i + 1] {
                    let (x, y) = (j % width, j / width);
                    if terrain[j] == 1
                        && x.abs_diff(cx) <= reach
                        && y.abs_diff(cy) <= reach
                        && lake.evaluate(x as f64, y as f64) > 0.0
                        && super::simple_coast(terrain, width, j)
                    {
                        terrain[j] = 0;
                        lakes.push(j);
                    }
                }
            }
            let carved = lakes.len() - start;
            if carved > cap || carved < super::MIN_LAKE_SIZE {
                for i in lakes.drain(start..) {
                    terrain[i] = 1;
                }
                continue;
            }
            break;
        }
    }
    cont_cells.retain(|&idx| terrain[idx] == 1);
    lakes
}

/// 確定した大陸セル群を、外周安全枠を侵さない範囲で目標中心 (target_cx, target_cy) へ平行移動する
#[allow(clippy::too_many_arguments)]
fn recenter_continent(
    width: usize,
    height: usize,
    terrain: &mut [u8],
    cont_cells: &mut [usize],
    safe_lo_x: usize,
    safe_hi_x: usize,
    safe_lo_y: usize,
    safe_hi_y: usize,
    target_cx: f64,
    target_cy: f64,
) {
    if cont_cells.is_empty() || width < 3 || height < 3 {
        return;
    }

    let mut min_x = width;
    let mut max_x = 0usize;
    let mut min_y = height;
    let mut max_y = 0usize;
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;

    for &idx in cont_cells.iter() {
        let x = idx % width;
        let y = idx / width;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        sum_x += x as f64;
        sum_y += y as f64;
    }

    let in_safe = min_x >= safe_lo_x
        && max_x < safe_hi_x
        && min_y >= safe_lo_y
        && max_y < safe_hi_y;
    let (bound_lo_x, bound_hi_x, bound_lo_y, bound_hi_y) = if in_safe {
        (safe_lo_x, safe_hi_x, safe_lo_y, safe_hi_y)
    } else {
        (1, width - 1, 1, height - 1)
    };
    if bound_hi_x <= bound_lo_x || bound_hi_y <= bound_lo_y {
        return;
    }

    let n = cont_cells.len() as f64;
    let centroid_x = sum_x / n;
    let centroid_y = sum_y / n;
    let bbox_cx = (min_x + max_x) as f64 * 0.5;
    let bbox_cy = (min_y + max_y) as f64 * 0.5;

    // 重心 65% + 外接矩形中心 35% で視覚的中心を算出（本体中央寄せと半島による端寄り抑制の両立）
    let visual_x = centroid_x * 0.65 + bbox_cx * 0.35;
    let visual_y = centroid_y * 0.65 + bbox_cy * 0.35;

    let target_x = target_cx * (width - 1) as f64;
    let target_y = target_cy * (height - 1) as f64;

    let min_dx = bound_lo_x as isize - min_x as isize;
    let max_dx = (bound_hi_x - 1) as isize - max_x as isize;
    let min_dy = bound_lo_y as isize - min_y as isize;
    let max_dy = (bound_hi_y - 1) as isize - max_y as isize;
    if min_dx > max_dx || min_dy > max_dy {
        return;
    }

    let dx = ((target_x - visual_x).round() as isize).clamp(min_dx, max_dx);
    let dy = ((target_y - visual_y).round() as isize).clamp(min_dy, max_dy);
    if dx == 0 && dy == 0 {
        return;
    }

    terrain.fill(0);
    for idx in cont_cells.iter_mut() {
        let nx = ((*idx % width) as isize + dx) as usize;
        let ny = ((*idx / width) as isize + dy) as usize;
        let nidx = ny * width + nx;
        *idx = nidx;
        terrain[nidx] = 1;
    }
}

/// フェーズ A: 半島・湾を持つ1つの大陸を生成する
pub(super) fn generate_continent(
    params: &MapGenParams,
    width: usize,
    height: usize,
    total: usize,
    target_cont_land: usize,
    rng: &mut StdRng,
) -> ContinentResult {
    let cont_area_frac = target_cont_land as f64 / total as f64;
    let cont_r = (cont_area_frac / PI).sqrt().clamp(0.08, 0.42);
    let aspect: f64 = rng.gen_range(0.65..1.55);
    let max_axis = cont_r * aspect.sqrt().max(1.0 / aspect.sqrt());
    let margin = (max_axis * 0.92).clamp(0.20, 0.42);
    let avail_offset = (0.5 - margin).max(0.0);
    let center_jitter = (avail_offset * 0.25).min(0.045);
    let (cx, cy) = if center_jitter <= 1e-6 {
        (0.5, 0.5)
    } else {
        // 中央付近へ高確率で集まる三角分布（最大 ±4.5%、平均ズレ約 1.5%）
        let ox = (rng.gen_range(-1.0..=1.0_f64) + rng.gen_range(-1.0..=1.0_f64))
            * 0.5
            * center_jitter;
        let oy = (rng.gen_range(-1.0..=1.0_f64) + rng.gen_range(-1.0..=1.0_f64))
            * 0.5
            * center_jitter;
        (0.5 + ox, 0.5 + oy)
    };
    let cont_angle = rng.gen_range(0.0..TAU);
    let continent = LandBody::new(
        cx,
        cy,
        cont_r,
        aspect,
        cont_angle,
        [
            (3.0, rng.gen_range(0.08..0.22), rng.gen_range(0.0..TAU)),
            (
                rng.gen_range(4..=6) as f64,
                rng.gen_range(0.06..0.16),
                rng.gen_range(0.0..TAU),
            ),
            (
                rng.gen_range(7..=10) as f64,
                rng.gen_range(0.03..0.10),
                rng.gen_range(0.0..TAU),
            ),
        ],
        1.0,
    );

    let peninsula_count = sample_feature_count(rng);
    let bay_count = sample_feature_count(rng);

    let peninsula_scales = sample_feature_scales(rng, peninsula_count);
    let bay_scales = sample_feature_scales(rng, bay_count);
    let mut peninsulas = Vec::with_capacity(peninsula_count);
    let mut bays = Vec::with_capacity(bay_count);
    let mut used_angles: Vec<(f64, FeatureScale)> = Vec::with_capacity(peninsula_count + bay_count);

    // 大型フィーチャから優先配置し、余白と角度クリアランスを確保する
    let mut feature_specs: Vec<(bool, FeatureScale)> = Vec::with_capacity(peninsula_count + bay_count);
    for &s in &peninsula_scales {
        feature_specs.push((true, s));
    }
    for &s in &bay_scales {
        feature_specs.push((false, s));
    }
    feature_specs.sort_by_key(|&(_, s)| match s {
        FeatureScale::Large => 0,
        FeatureScale::Medium => 1,
        FeatureScale::Small => 2,
    });

    for (is_peninsula, scale) in feature_specs {
        let theta = pick_organic_angle(
            rng,
            &used_angles,
            scale,
            cx,
            cy,
            &continent,
            is_peninsula,
        );
        let r_dir = continent.radius_at_world_angle(theta);
        let r_local = r_dir.min(cont_r * 1.15);
        let ux = theta.cos();
        let uy = theta.sin();

        if is_peninsula {
            let (mut protrude, w_base, bend_max, weight_tip) = match scale {
                FeatureScale::Small => (
                    r_local * rng.gen_range(0.16..0.30),
                    r_local * rng.gen_range(0.10..0.20),
                    0.50,
                    rng.gen_range(0.48..0.60),
                ),
                FeatureScale::Medium => (
                    r_local * rng.gen_range(0.30..0.50),
                    r_local * rng.gen_range(0.14..0.26),
                    0.70,
                    rng.gen_range(0.54..0.66),
                ),
                FeatureScale::Large => (
                    r_local * rng.gen_range(0.50..0.78),
                    r_local * rng.gen_range(0.16..0.32),
                    0.85,
                    rng.gen_range(0.58..0.70),
                ),
            };
            let w_mid = w_base * rng.gen_range(0.42..0.90);
            let w_tip = w_base * rng.gen_range(0.24..0.85);
            let weight_base = rng.gen_range(0.84..0.94);

            let avail = (ray_room_to_margin(cx, cy, ux, uy, 0.09) - r_dir).max(0.0);
            let max_protrude = (avail - w_tip * 1.25).max(0.0);
            protrude = protrude.min(max_protrude);
            if protrude < r_local * 0.08 {
                continue;
            }

            let bend_sign = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
            let bend = bend_sign * rng.gen_range(0.10..bend_max);
            let p0 = (cx + ux * r_dir * 0.72, cy + uy * r_dir * 0.72);
            let total_len = r_dir * 0.28 + protrude;
            let dir1 = theta - bend * 0.25;
            let dir2 = theta + bend;
            let p1 = (
                (p0.0 + dir1.cos() * total_len * 0.72).clamp(0.085, 0.915),
                (p0.1 + dir1.sin() * total_len * 0.72).clamp(0.085, 0.915),
            );
            let p2 = (
                (p0.0 + dir2.cos() * total_len).clamp(0.085, 0.915),
                (p0.1 + dir2.sin() * total_len).clamp(0.085, 0.915),
            );
            peninsulas.push(PeninsulaFeature::new(
                p0,
                p1,
                p2,
                w_base,
                w_mid,
                w_tip,
                weight_base,
                weight_tip,
            ));
            used_angles.push((theta, scale));
        } else {
            let (indent, depth, w_mouth) = match scale {
                FeatureScale::Small => {
                    let ind = r_local * rng.gen_range(0.14..0.26);
                    let hi = r_local * 0.24;
                    let lo = 0.024_f64.min(hi);
                    let wm = (ind * rng.gen_range(0.85..1.35)).clamp(lo, hi);
                    (ind, rng.gen_range(0.60..0.84), wm)
                }
                FeatureScale::Medium => {
                    let ind = r_local * rng.gen_range(0.26..0.43);
                    let hi = r_local * 0.34;
                    let lo = 0.034_f64.min(hi);
                    let wm = (ind * rng.gen_range(0.38..0.90)).clamp(lo, hi);
                    (ind, rng.gen_range(0.85..1.16), wm)
                }
                FeatureScale::Large => {
                    let ind = r_local * rng.gen_range(0.43..0.60);
                    let hi = r_local * 0.40;
                    let lo = 0.048_f64.min(hi);
                    let wm = (ind * rng.gen_range(0.32..0.80)).clamp(lo, hi);
                    (ind, rng.gen_range(1.15..1.50), wm)
                }
            };
            let is_gentle_inlet = scale != FeatureScale::Large && rng.gen_bool(0.15);
            let (w_mid, w_inner) = if is_gentle_inlet {
                (
                    w_mouth * rng.gen_range(0.85..1.05),
                    w_mouth * rng.gen_range(0.85..1.12),
                )
            } else {
                let mid = w_mouth * rng.gen_range(0.68..0.90);
                let inner = mid * rng.gen_range(0.45..0.78);
                (mid, inner)
            };

            let p0 = (cx + ux * r_dir * 1.12, cy + uy * r_dir * 1.12);
            let in_theta = theta + PI;
            let bend = rng.gen_range(-0.65..0.65_f64);
            let cut_len = r_dir * 0.12 + indent;
            let dir1 = in_theta + bend * 0.4;
            let dir2 = in_theta + bend;
            let p1 = (
                p0.0 + dir1.cos() * cut_len * 0.55,
                p0.1 + dir1.sin() * cut_len * 0.55,
            );
            let p2 = (
                p0.0 + dir2.cos() * cut_len,
                p0.1 + dir2.sin() * cut_len,
            );
            bays.push(BayFeature::new(
                p0, p1, p2, w_mouth, w_mid, w_inner, depth,
            ));
            used_angles.push((theta, scale));
        }
    }

    let warp_seed_x = params.seed ^ 0xA1B2_C3D4_E5F6_0123;
    let warp_seed_y = params.seed ^ 0x5E6F_7081_92A3_B4C5;
    let detail_seed = params.seed ^ 0x1357_9BDF_2468_ACE0;

    let mut cont_heights = vec![0.0_f32; total];
    let ref_size = (total as f64).sqrt();
    let inv = 1.0 / ref_size;
    let nyquist_max_freq = ref_size * 0.45;
    // 小さな大陸ほど座標の揺らぎを抑え、半島の付け根を残す。
    let warp_amp = rng.gen_range(0.055..0.14) * (cont_r / 0.30).min(1.0);
    let detail_amp = rng.gen_range(0.12..0.50);
    let edge_band = (4.0 * inv).max(0.065);
    let peninsulas_ref = &peninsulas;
    let bays_ref = &bays;
    // 大陸と半島・湾に盤面の縦横比を反映するため、各軸を個別に正規化する。
    let inv_w = 1.0 / width as f64;
    let inv_h = 1.0 / height as f64;

    cont_heights
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(y, row)| {
            let ny = (y as f64 + 0.5) * inv_h;
            let edge_y = ny.min(1.0 - ny);
            for (x, cell_h) in row.iter_mut().enumerate() {
                let nx = (x as f64 + 0.5) * inv_w;
                let wx =
                    fbm_bandlimited(nx, ny, 4.5, warp_seed_x, 3, nyquist_max_freq) * warp_amp;
                let wy = fbm_bandlimited(
                    nx + 0.69,
                    ny + 1.64,
                    4.5,
                    warp_seed_y,
                    3,
                    nyquist_max_freq,
                ) * warp_amp;
                let pnx = nx + wx;
                let pny = ny + wy;

                let base_body_h = continent.evaluate(pnx, pny);
                let mut body_h = base_body_h;
                for pen in peninsulas_ref {
                    if let Some(pv) = pen.evaluate(pnx, pny) {
                        body_h = smooth_max(body_h, pv, 0.38);
                    }
                }
                let core_shield = smoothstep(0.88, 0.60, base_body_h);
                if core_shield > 0.0 {
                    let mut max_carve = 0.0_f64;
                    let mut sum_carve = 0.0_f64;
                    for bay in bays_ref {
                        let c = bay.carve(pnx, pny);
                        if c > max_carve {
                            max_carve = c;
                        }
                        sum_carve += c;
                    }
                    let combined_carve = max_carve + (sum_carve - max_carve) * 0.35;
                    body_h -= combined_carve * core_shield;
                }

                let coast_weight = 1.0 / (1.0 + (body_h.min(0.0) * 0.9).powi(2));
                let detail =
                    fbm_bandlimited(nx, ny, 10.0, detail_seed, 4, nyquist_max_freq)
                        * detail_amp
                        * coast_weight;

                // 陸地率が高くても海岸線が盤面の辺に沿って直線化しないようにする。
                let edge_dist = nx.min(1.0 - nx).min(edge_y);
                let band = (edge_band + wx + wy).max(edge_band * 0.5);
                let edge_fall = (1.0 - edge_dist / band).max(0.0);
                let edge_penalty = edge_fall * edge_fall * 4.0;

                *cell_h = (body_h + detail - edge_penalty) as f32;
            }
        });

    // 外周2px海を維持できる場合は 2..(w-2), 2..(h-2) を基準に大陸を切り出す
    let safe_lo_x = if width >= 6 { 2 } else { 1 };
    let safe_hi_x = width - safe_lo_x;
    let safe_lo_y = if height >= 6 { 2 } else { 1 };
    let safe_hi_y = height - safe_lo_y;
    let safe_cap = (safe_hi_x - safe_lo_x) * (safe_hi_y - safe_lo_y);
    let (q_lo_x, q_hi_x, q_lo_y, q_hi_y) = if target_cont_land <= safe_cap {
        (safe_lo_x, safe_hi_x, safe_lo_y, safe_hi_y)
    } else {
        (1, width - 1, 1, height - 1)
    };

    let mut q_heights = Vec::with_capacity((q_hi_x - q_lo_x) * (q_hi_y - q_lo_y));
    for y in q_lo_y..q_hi_y {
        let row_off = y * width;
        q_heights.extend_from_slice(&cont_heights[row_off + q_lo_x..row_off + q_hi_x]);
    }
    let q_total = q_heights.len();
    let cont_sea_count = q_total.saturating_sub(target_cont_land.min(q_total));
    let cont_sea_idx = cont_sea_count.min(q_total.saturating_sub(1));
    let (_, threshold_ref, _) = q_heights.select_nth_unstable_by(cont_sea_idx, |a, b| {
        a.partial_cmp(b).unwrap_or(Ordering::Equal)
    });
    let cont_sea_level = *threshold_ref;

    let mut terrain = vec![0_u8; total];
    for y in q_lo_y..q_hi_y {
        let row_off = y * width;
        for x in q_lo_x..q_hi_x {
            let idx = row_off + x;
            if cont_heights[idx] > cont_sea_level {
                terrain[idx] = 1;
            }
        }
    }

    // 1大陸保証: 最大連結成分のみを大陸として抽出
    let mut cont_cells =
        keep_largest_component(width, height, &mut terrain, q_lo_x, q_hi_x, q_lo_y, q_hi_y);
    if cont_cells.is_empty() {
        let mut best_idx = q_lo_y * width + q_lo_x;
        let mut best_h = f32::NEG_INFINITY;
        for y in q_lo_y..q_hi_y {
            for x in q_lo_x..q_hi_x {
                let idx = y * width + x;
                if cont_heights[idx] > best_h {
                    best_h = cont_heights[idx];
                    best_idx = idx;
                }
            }
        }
        terrain[best_idx] = 1;
        cont_cells.push(best_idx);
    }

    let lakes = carve_lakes(width, &mut terrain, &mut cont_cells, params, rng);

    // 連結成分抽出で削られた分などがあれば、境界から高度降順に拡張して目標大陸面積へ精密一致させる
    if cont_cells.len() < target_cont_land {
        for &(pass_lo_x, pass_hi_x, pass_lo_y, pass_hi_y) in &[
            (safe_lo_x, safe_hi_x, safe_lo_y, safe_hi_y),
            (1, width - 1, 1, height - 1),
        ] {
            if cont_cells.len() >= target_cont_land {
                break;
            }
            let mut in_heap = vec![false; total];
            // 面積補正で湖を埋め戻さないよう、拡張候補から除外する。
            for &idx in &lakes {
                in_heap[idx] = true;
            }
            let mut heap = BinaryHeap::new();
            for &cidx in &cont_cells {
                in_heap[cidx] = true;
                let cx = cidx % width;
                let cy = cidx / width;
                for &(dx, dy) in DIRS8 {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx >= pass_lo_x as isize
                        && nx < pass_hi_x as isize
                        && ny >= pass_lo_y as isize
                        && ny < pass_hi_y as isize
                    {
                        let nidx = (ny as usize) * width + (nx as usize);
                        if terrain[nidx] == 0 && !in_heap[nidx] {
                            in_heap[nidx] = true;
                            heap.push(HeightCell {
                                score: cont_heights[nidx],
                                idx: nidx,
                            });
                        }
                    }
                }
            }
            while cont_cells.len() < target_cont_land {
                let Some(top) = heap.pop() else {
                    break;
                };
                if terrain[top.idx] == 1 {
                    continue;
                }
                terrain[top.idx] = 1;
                cont_cells.push(top.idx);
                let cx = top.idx % width;
                let cy = top.idx / width;
                for &(dx, dy) in DIRS8 {
                    let nx = cx as isize + dx;
                    let ny = cy as isize + dy;
                    if nx >= pass_lo_x as isize
                        && nx < pass_hi_x as isize
                        && ny >= pass_lo_y as isize
                        && ny < pass_hi_y as isize
                    {
                        let nidx = (ny as usize) * width + (nx as usize);
                        if terrain[nidx] == 0 && !in_heap[nidx] {
                            in_heap[nidx] = true;
                            heap.push(HeightCell {
                                score: cont_heights[nidx],
                                idx: nidx,
                            });
                        }
                    }
                }
            }
        }
    }

    // 大陸の重心・外接矩形中心が目標中央付近へ収まるよう安全枠内で平行移動補正する
    recenter_continent(
        width,
        height,
        &mut terrain,
        &mut cont_cells,
        safe_lo_x,
        safe_hi_x,
        safe_lo_y,
        safe_hi_y,
        cx,
        cy,
    );

    ContinentResult {
        terrain,
        cont_cells,
        ref_size,
        inv,
        nyquist_max_freq,
        safe_lo_x,
        safe_hi_x,
        safe_lo_y,
        safe_hi_y,
    }
}

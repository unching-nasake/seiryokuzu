use super::continent::ContinentResult;
use super::geometry::LandBody;
use super::noise::perlin2d;
use super::{HeightCell, MapGenParams, DIRS8};
use rand::{rngs::StdRng, seq::SliceRandom, Rng};
use std::collections::{BinaryHeap, VecDeque};
use std::f64::consts::{PI, TAU};

/// 指定セルが他陸塊と 8近傍で隣接しない（海を少なくとも1マス隔てる）か判定する
#[inline]
#[allow(clippy::too_many_arguments)]
fn can_place_for_owner(
    x: usize,
    y: usize,
    my_id: u16,
    width: usize,
    owner: &[u16],
    outer_sea: &[bool],
    lo_x: usize,
    hi_x: usize,
    lo_y: usize,
    hi_y: usize,
) -> bool {
    if x < lo_x || x >= hi_x || y < lo_y || y >= hi_y {
        return false;
    }
    let idx = y * width + x;
    if owner[idx] != 0 || !outer_sea[idx] {
        return false;
    }
    for &(dx, dy) in DIRS8 {
        let nx = (x as isize + dx) as usize;
        let ny = (y as isize + dy) as usize;
        let n_owner = owner[ny * width + nx];
        if n_owner != 0 && n_owner != my_id {
            return false;
        }
    }
    true
}

/// 島目標サイズ配分リストを生成する（最小1マス・最大大陸の50%未満・サイズ降順）
pub(super) fn allocate_island_targets(
    rng: &mut StdRng,
    target_island_land: usize,
    max_single_island: usize,
    size: usize,
    total: usize,
    max_island_count: Option<u32>,
) -> Vec<usize> {
    if target_island_land == 0 {
        return Vec::new();
    }
    let isl_area_frac = target_island_land as f64 / total as f64;
    let size_scale = (size as f64 / 250.0).max(0.4);
    let area_factor = (isl_area_frac / 0.08).sqrt().clamp(0.35, 2.5);

    let min_needed_for_cap = target_island_land.div_ceil(max_single_island);
    let island_count = if let Some(limit) = max_island_count {
        let effective_cap = (limit as usize).min(target_island_land).max(1);
        let min_islands = min_needed_for_cap.clamp(1, effective_cap);
        rng.gen_range(min_islands..=effective_cap)
    } else {
        let min_islands = ((3.0 * size_scale * area_factor).round() as usize)
            .max(min_needed_for_cap)
            .clamp(1, target_island_land);
        let max_islands = ((22.0 * size_scale * area_factor).round() as usize)
            .clamp(min_islands, target_island_land.min(256).max(min_islands));
        rng.gen_range(min_islands..=max_islands)
    };
    if island_count == 1 {
        return vec![target_island_land.min(max_single_island)];
    }

    let mut targets = vec![1usize; island_count];
    let mut remaining = target_island_land - island_count;

    // 一部を1マス〜数マスの極小島・岩礁枠として確保し、通常スロットで残面積を収容できる範囲に抑える
    let max_tiny_by_cap = (0..=(island_count / 3).max(1))
        .rev()
        .find(|&t| {
            let normal_slots = island_count.saturating_sub(t);
            normal_slots > 0
                && normal_slots.saturating_mul(max_single_island)
                    >= target_island_land.saturating_sub(t)
        })
        .unwrap_or(0);
    let tiny_slots = if island_count >= 3 && max_tiny_by_cap >= 1 {
        rng.gen_range(1..=max_tiny_by_cap)
    } else {
        0
    };
    let mut tiny_assigned = 0usize;
    for slot in targets.iter_mut().take(tiny_slots) {
        if remaining == 0 {
            tiny_assigned += 1;
            continue;
        }
        // 約半数は最小サイズ 1 マスのまま残し、残りは 2〜6 マスの小島にする
        if !rng.gen_bool(0.5) {
            let extra = rng.gen_range(1..=5).min(remaining).min(max_single_island - 1);
            *slot += extra;
            remaining -= extra;
        }
        tiny_assigned += 1;
    }

    let rem_slots = island_count - tiny_assigned;
    if rem_slots > 0 && remaining > 0 {
        let mut weights = Vec::with_capacity(rem_slots);
        let mut w_sum = 0.0_f64;
        for _ in 0..rem_slots {
            let u = rng.gen_range(0.0..1.0_f64);
            let w = 0.08 + u.powf(2.4);
            weights.push(w);
            w_sum += w;
        }
        let pool_rem = remaining;
        for (i, w) in weights.iter().enumerate() {
            let idx = tiny_assigned + i;
            let add = ((pool_rem as f64) * (*w / w_sum)).floor() as usize;
            let capped = add.min(max_single_island - targets[idx]).min(remaining);
            targets[idx] += capped;
            remaining -= capped;
        }
        // 端数および上限超過分を上限未満の通常スロットへ重み比で反復一括配分する
        while remaining > 0 {
            let mut active_w_sum = 0.0_f64;
            let mut active_count = 0usize;
            for (i, w) in weights.iter().enumerate() {
                let idx = tiny_assigned + i;
                if targets[idx] < max_single_island {
                    active_w_sum += *w;
                    active_count += 1;
                }
            }
            if active_count == 0 {
                break;
            }
            let pool_rem = remaining;
            let mut distributed = 0usize;
            for (i, w) in weights.iter().enumerate() {
                if remaining == 0 {
                    break;
                }
                let idx = tiny_assigned + i;
                let room = max_single_island.saturating_sub(targets[idx]);
                if room == 0 {
                    continue;
                }
                let share = if active_w_sum > 0.0 {
                    ((pool_rem as f64) * (*w / active_w_sum)).floor() as usize
                } else {
                    pool_rem / active_count
                };
                let add = share.min(room).min(remaining);
                if add > 0 {
                    targets[idx] += add;
                    remaining -= add;
                    distributed += add;
                }
            }
            if distributed == 0 {
                for i in 0..rem_slots {
                    if remaining == 0 {
                        break;
                    }
                    let idx = tiny_assigned + i;
                    if targets[idx] < max_single_island {
                        targets[idx] += 1;
                        remaining -= 1;
                    }
                }
            }
        }
        if remaining > 0 {
            for slot in targets.iter_mut().take(tiny_assigned) {
                if remaining == 0 {
                    break;
                }
                let room = max_single_island.saturating_sub(*slot);
                let add = room.min(remaining);
                *slot += add;
                remaining -= add;
            }
        }
    }

    targets.sort_unstable_by(|a, b| b.cmp(a));
    targets
}

/// フェーズ B: ランダムな数の島々（最小サイズ1マス）を海域へ配置・生成
#[allow(clippy::too_many_arguments)]
pub(super) fn generate_islands(
    params: &MapGenParams,
    width: usize,
    height: usize,
    total: usize,
    target_island_land: usize,
    rng: &mut StdRng,
    cont: &mut ContinentResult,
) -> Vec<u16> {
    let terrain = &mut cont.terrain;
    let cont_cells = &cont.cont_cells;
    let actual_cont_land = cont_cells.len();
    let ref_size = cont.ref_size;
    let inv = cont.inv;
    let nyquist_max_freq = cont.nyquist_max_freq;
    let safe_lo_x = cont.safe_lo_x;
    let safe_hi_x = cont.safe_hi_x;
    let safe_lo_y = cont.safe_lo_y;
    let safe_hi_y = cont.safe_hi_y;
    // ------------------------------------------------------------------
    // フェーズ B: ランダムな数の島々（最小サイズ1マス）を海域へ配置・生成
    // ------------------------------------------------------------------
    let mut owner = vec![0_u16; total];
    // 内陸湖内に島が生成されるのを防ぐため、外周(0,0)から4近傍で到達可能な外海のみを許可する
    let mut outer_sea = vec![false; total];
    if terrain[0] == 0 {
        let mut sea_q = VecDeque::new();
        outer_sea[0] = true;
        sea_q.push_back(0usize);
        while let Some(sidx) = sea_q.pop_front() {
            let sx = sidx % width;
            let sy = sidx / width;
            if sx > 0 {
                let n = sidx - 1;
                if terrain[n] == 0 && !outer_sea[n] {
                    outer_sea[n] = true;
                    sea_q.push_back(n);
                }
            }
            if sx + 1 < width {
                let n = sidx + 1;
                if terrain[n] == 0 && !outer_sea[n] {
                    outer_sea[n] = true;
                    sea_q.push_back(n);
                }
            }
            if sy > 0 {
                let n = sidx - width;
                if terrain[n] == 0 && !outer_sea[n] {
                    outer_sea[n] = true;
                    sea_q.push_back(n);
                }
            }
            if sy + 1 < height {
                let n = sidx + width;
                if terrain[n] == 0 && !outer_sea[n] {
                    outer_sea[n] = true;
                    sea_q.push_back(n);
                }
            }
        }
    }
    let mut cont_dist = vec![u16::MAX; total];
    let mut bfs_q = VecDeque::with_capacity(actual_cont_land.min(total));
    for &idx in cont_cells {
        owner[idx] = 1;
        cont_dist[idx] = 0;
        bfs_q.push_back(idx);
    }
    let max_cont_dist = ((ref_size * 0.28).round() as u16).clamp(48, 280);
    while let Some(cidx) = bfs_q.pop_front() {
        let next_d = cont_dist[cidx] + 1;
        if next_d > max_cont_dist {
            continue;
        }
        let cx = cidx % width;
        let cy = cidx / width;
        for &(dx, dy) in DIRS8 {
            let nx = cx as isize + dx;
            let ny = cy as isize + dy;
            if nx >= 0 && nx < width as isize && ny >= 0 && ny < height as isize {
                let nidx = (ny as usize) * width + (nx as usize);
                if cont_dist[nidx] == u16::MAX {
                    cont_dist[nidx] = next_d;
                    bfs_q.push_back(nidx);
                }
            }
        }
    }

    let base_single_island = ((actual_cont_land as f64 * 0.50).floor() as usize).max(1);
    let hard_max_single_island = actual_cont_land.saturating_sub(1).max(1);
    let max_single_island = match params.max_island_count {
        Some(limit)
            if base_single_island.saturating_mul(limit as usize) < target_island_land =>
        {
            let min_per_island = target_island_land.div_ceil(limit as usize);
            let relaxed = ((min_per_island as f64) * 1.15).ceil() as usize;
            relaxed.clamp(base_single_island, hard_max_single_island)
        }
        _ => base_single_island,
    };
    let mut island_targets = allocate_island_targets(
        rng,
        target_island_land,
        max_single_island,
        ref_size.round() as usize,
        total,
        params.max_island_count,
    );

    let mut stamp = vec![0_u32; total];
    let mut cur_stamp = 0_u32;
    let mut heap = BinaryHeap::new();
    let mut island_centers: Vec<(f64, f64, f64)> = Vec::with_capacity(island_targets.len());
    let mut fallback_pools: [Option<Vec<usize>>; 2] = [None, None];
    let max_pref_dist = (ref_size * 0.22).max(28.0);
    let mut next_owner_id = 2_u16;
    let mut placed_islands = 0usize;
    let mut extra_island_attempts = 0usize;
    let mut i = 0usize;

    while i < island_targets.len() {
        if let Some(limit) = params.max_island_count {
            if placed_islands >= limit as usize {
                break;
            }
        }
        let target_cells = island_targets[i];
        i += 1;
        if target_cells == 0 {
            continue;
        }
        let my_id = next_owner_id;
        next_owner_id = next_owner_id.saturating_add(1).max(2);
        let est_r = (target_cells as f64 / PI).sqrt();
        let preferred_cont_dist = (est_r + 2.5).ceil().min(max_pref_dist) as u16;
        let remaining_slots_after = params
            .max_island_count
            .map(|limit| (limit as usize).saturating_sub(placed_islands + 1 + (island_targets.len() - i)));
        let max_attempts = if remaining_slots_after == Some(0) && target_cells >= 8 {
            3
        } else {
            1
        };

        let mut excluded_seeds: Vec<(usize, usize)> = Vec::new();
        let min_retry_dist = (est_r * 0.8).max(4.0);
        let mut best_placed_cells: Vec<usize> = Vec::new();

        for attempt in 0..max_attempts {
            // 中心セル選定（外周接触・張り付きを避けるため safe 枠を優先、空きがなければ 1..w-1 / 1..h-1 へフォールバック）
            let mut chosen: Option<(usize, usize, usize, usize, usize, usize)> = None;
            for (pass_idx, &(pass_lo_x, pass_hi_x, pass_lo_y, pass_hi_y)) in [
                (safe_lo_x, safe_hi_x, safe_lo_y, safe_hi_y),
                (1, width - 1, 1, height - 1),
            ]
            .iter()
            .enumerate()
            {
                if pass_hi_x <= pass_lo_x || pass_hi_y <= pass_lo_y {
                    continue;
                }
                let mut best_cell: Option<(usize, usize)> = None;
                let mut best_score = f64::NEG_INFINITY;
                let tries = if target_cells > 12 { 90 } else { 55 };
                for _ in 0..tries {
                    let sx = rng.gen_range(pass_lo_x..pass_hi_x);
                    let sy = rng.gen_range(pass_lo_y..pass_hi_y);
                    if !can_place_for_owner(
                        sx, sy, my_id, width, &owner, &outer_sea, pass_lo_x, pass_hi_x, pass_lo_y,
                        pass_hi_y,
                    ) {
                        continue;
                    }
                    if excluded_seeds
                        .iter()
                        .any(|&(ex, ey)| (sx as f64 - ex as f64).hypot(sy as f64 - ey as f64) < min_retry_dist)
                    {
                        continue;
                    }
                    let idx = sy * width + sx;
                    let cd = cont_dist[idx];
                    if cd < 2 {
                        continue;
                    }
                    let mut isl_clear = f64::INFINITY;
                    for &(icx, icy, ir) in &island_centers {
                        let d = (sx as f64 - icx).hypot(sy as f64 - icy) - ir;
                        if d < isl_clear {
                            isl_clear = d;
                        }
                    }
                    let c_clear = (cd as f64).min(preferred_cont_dist as f64 * 1.6);
                    let edge_x = (sx - pass_lo_x).min((pass_hi_x - 1) - sx);
                    let edge_y = (sy - pass_lo_y).min((pass_hi_y - 1) - sy);
                    let edge_clear = edge_x.min(edge_y) as f64;
                    let e_clear = if target_cells <= 3 {
                        edge_clear + 3.0
                    } else {
                        edge_clear
                    };
                    let clearance = c_clear.min(isl_clear).min(e_clear);
                    let score = if target_cells <= 3 && cd >= 3 {
                        // 小島・1マス島は広い沖合だけでなく海岸近海にも自然に散らす
                        clearance.min(10.0) + rng.gen_range(0.0..4.0)
                    } else {
                        clearance + rng.gen_range(0.0..1.5)
                    };
                    if score > best_score {
                        best_score = score;
                        best_cell = Some((sx, sy));
                    }
                    if target_cells > 12 && clearance > est_r + 4.0 {
                        break;
                    }
                }

                if best_cell.is_none() {
                    // 高陸地率などでランダム試行が外れた場合は1パスあたり最大1回の全走査結果をキャッシュして選ぶ
                    let pool = fallback_pools[pass_idx].get_or_insert_with(|| {
                        let mut cands = Vec::new();
                        for sy in pass_lo_y..pass_hi_y {
                            for sx in pass_lo_x..pass_hi_x {
                                if can_place_for_owner(
                                    sx, sy, my_id, width, &owner, &outer_sea, pass_lo_x, pass_hi_x,
                                    pass_lo_y, pass_hi_y,
                                ) {
                                    cands.push(sy * width + sx);
                                }
                            }
                        }
                        cands.shuffle(rng);
                        cands
                    });
                    while let Some(cidx) = pool.pop() {
                        let cx = cidx % width;
                        let cy = cidx / width;
                        if can_place_for_owner(
                            cx, cy, my_id, width, &owner, &outer_sea, pass_lo_x, pass_hi_x,
                            pass_lo_y, pass_hi_y,
                        ) {
                            best_cell = Some((cx, cy));
                            break;
                        }
                    }
                }

                if let Some((sx, sy)) = best_cell {
                    chosen = Some((sx, sy, pass_lo_x, pass_hi_x, pass_lo_y, pass_hi_y));
                    break;
                }
            }

            let Some((sx, sy, pass_lo_x, pass_hi_x, pass_lo_y, pass_hi_y)) = chosen else {
                break;
            };

            if target_cells == 1 {
                let idx = sy * width + sx;
                owner[idx] = my_id;
                terrain[idx] = 1;
                best_placed_cells.push(idx);
                break;
            }

            // 島ごとの局所形状パラメータ
            let isl_seed = params
                .seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(((i + attempt * 97) as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
            let isl_warp_x = isl_seed ^ 0x4242_1357_9BDF_0246;
            let isl_warp_y = isl_seed ^ 0x2468_ACE0_FDBA_9753;

            let large_body = if target_cells > 12 {
                let body_r = (est_r * inv).max(2.0 * inv);
                Some(LandBody::new(
                    (sx as f64 + 0.5) * inv,
                    (sy as f64 + 0.5) * inv,
                    body_r,
                    rng.gen_range(1.0..2.80),
                    rng.gen_range(0.0..TAU),
                    [
                        (2.0, rng.gen_range(0.06..0.24), rng.gen_range(0.0..TAU)),
                        (3.0, rng.gen_range(0.10..0.27), rng.gen_range(0.0..TAU)),
                        (5.0, rng.gen_range(0.06..0.18), rng.gen_range(0.0..TAU)),
                    ],
                    1.0,
                ))
            } else {
                None
            };

            let eval_cell = |cx: usize, cy: usize| -> f32 {
                if let Some(ref body) = large_body {
                    let nx = (cx as f64 + 0.5) * inv;
                    let ny = (cy as f64 + 0.5) * inv;
                    let warp_scale = body.radius * 0.42;
                    let w_freq = (1.1 / body.radius).min(nyquist_max_freq * 0.5);
                    let wx = perlin2d(nx * w_freq, ny * w_freq, isl_warp_x) * warp_scale;
                    let wy = perlin2d(nx * w_freq + 1.3, ny * w_freq + 2.7, isl_warp_y) * warp_scale;
                    let base_v = body.evaluate(nx + wx, ny + wy);
                    let detail_freq = (2.8 / body.radius).min(nyquist_max_freq * 0.85);
                    let det = perlin2d(nx * detail_freq, ny * detail_freq, isl_seed) * 0.38;
                    let wall_band = (ref_size * 0.035).clamp(4.0, 20.0);
                    // 細長い島が大陸の海岸線に張り付くのを避ける。
                    let wall_d = (cx - pass_lo_x)
                        .min((pass_hi_x - 1) - cx)
                        .min((cy - pass_lo_y).min((pass_hi_y - 1) - cy))
                        .min(cont_dist[cy * width + cx] as usize) as f64;
                    let wall_fall = (1.0 - wall_d / wall_band).max(0.0);
                    let wall_penalty = wall_fall * wall_fall * 2.0;
                    (base_v + det - wall_penalty) as f32
                } else {
                    let dx = cx as f64 - sx as f64;
                    let dy = cy as f64 - sy as f64;
                    let d = dx.hypot(dy) / (est_r + 0.8);
                    let n = perlin2d(cx as f64 * 0.48, cy as f64 * 0.48, isl_seed) * 0.85;
                    (-d + n) as f32
                }
            };

            cur_stamp = cur_stamp.wrapping_add(1);
            if cur_stamp == 0 {
                stamp.fill(0);
                cur_stamp = 1;
            }
            heap.clear();

            let start_idx = sy * width + sx;
            stamp[start_idx] = cur_stamp;
            heap.push(HeightCell {
                score: eval_cell(sx, sy),
                idx: start_idx,
            });

            let mut placed_cells = Vec::with_capacity(target_cells);
            while placed_cells.len() < target_cells {
                let Some(top) = heap.pop() else {
                    break;
                };
                let cx = top.idx % width;
                let cy = top.idx / width;
                if !can_place_for_owner(
                    cx, cy, my_id, width, &owner, &outer_sea, pass_lo_x, pass_hi_x, pass_lo_y,
                    pass_hi_y,
                ) {
                    continue;
                }
                owner[top.idx] = my_id;
                terrain[top.idx] = 1;
                placed_cells.push(top.idx);

                if placed_cells.len() >= target_cells {
                    break;
                }
                for &(dx, dy) in DIRS8 {
                    let nx_i = cx as isize + dx;
                    let ny_i = cy as isize + dy;
                    if nx_i >= pass_lo_x as isize
                        && nx_i < pass_hi_x as isize
                        && ny_i >= pass_lo_y as isize
                        && ny_i < pass_hi_y as isize
                    {
                        let nx = nx_i as usize;
                        let ny = ny_i as usize;
                        let nidx = ny * width + nx;
                        if stamp[nidx] != cur_stamp
                            && can_place_for_owner(
                                nx, ny, my_id, width, &owner, &outer_sea, pass_lo_x, pass_hi_x,
                                pass_lo_y, pass_hi_y,
                            )
                        {
                            stamp[nidx] = cur_stamp;
                            heap.push(HeightCell {
                                score: eval_cell(nx, ny),
                                idx: nidx,
                            });
                        }
                    }
                }
            }

            if placed_cells.len() >= target_cells {
                best_placed_cells = placed_cells;
                break;
            }

            if placed_cells.len() > best_placed_cells.len() {
                best_placed_cells = placed_cells.clone();
            }

            if attempt + 1 < max_attempts {
                for &idx in &placed_cells {
                    owner[idx] = 0;
                    terrain[idx] = 0;
                }
                excluded_seeds.push((sx, sy));
            } else if placed_cells.len() < best_placed_cells.len() {
                for &idx in &placed_cells {
                    owner[idx] = 0;
                    terrain[idx] = 0;
                }
                for &idx in &best_placed_cells {
                    owner[idx] = my_id;
                    terrain[idx] = 1;
                }
            }
        }

        let placed = best_placed_cells.len();
        if placed == 0 {
            // 配置可能な海セルが全く存在しないため終了
            break;
        }

        let (sum_x, sum_y) = best_placed_cells.iter().fold((0.0_f64, 0.0_f64), |acc, &idx| {
            (acc.0 + (idx % width) as f64, acc.1 + (idx / width) as f64)
        });
        island_centers.push((
            sum_x / placed as f64,
            sum_y / placed as f64,
            (placed as f64 / PI).sqrt().max(1.0),
        ));
        placed_islands += 1;

        // 周囲が詰まって成長しきらなかった不足分は後続の島として再配置する
        let shortfall = target_cells.saturating_sub(placed);
        if shortfall > 0 && extra_island_attempts < 32 {
            let slots = params.max_island_count.map_or(2, |limit| {
                (limit as usize).saturating_sub(placed_islands + (island_targets.len() - i))
            });
            if slots == 0 {
                continue;
            }
            extra_island_attempts += 1;
            if slots == 1 || shortfall <= 24 {
                island_targets.push(shortfall.min(max_single_island));
            } else {
                let half = (shortfall / 2).min(max_single_island);
                let rest = (shortfall - half).min(max_single_island);
                if half > 0 {
                    island_targets.push(half);
                }
                if rest > 0 {
                    island_targets.push(rest);
                }
            }
        }
    }
    prune_non_outer_sea_islands(width, height, terrain, &mut owner);
    owner
}

/// 先行する島が閉じた内湾（島内湖）を形成した場合でも湖中島が残らないよう、
/// 外海（sea_region_id == 1）に4近傍で1マスも接しない島（owner > 1）を海へ戻す。
pub(super) fn prune_non_outer_sea_islands(
    width: usize,
    height: usize,
    terrain: &mut [u8],
    owner: &mut [u16],
) {
    let max_owner = owner.iter().copied().max().unwrap_or(0) as usize;
    if max_owner <= 1 {
        return;
    }
    let regions = crate::board::compute_sea_region_ids(terrain, width, height, |&v| v == 1);
    let mut touches_outer_sea = vec![false; max_owner + 1];
    touches_outer_sea[0] = true;
    touches_outer_sea[1] = true;
    for (idx, &oid) in owner.iter().enumerate() {
        let oid_u = oid as usize;
        if oid_u <= 1 || touches_outer_sea[oid_u] {
            continue;
        }
        let x = idx % width;
        let y = idx / width;
        let adj_outer = (x > 0 && regions[idx - 1] == 1)
            || (x + 1 < width && regions[idx + 1] == 1)
            || (y > 0 && regions[idx - width] == 1)
            || (y + 1 < height && regions[idx + width] == 1);
        if adj_outer {
            touches_outer_sea[oid_u] = true;
        }
    }
    if touches_outer_sea.iter().all(|&ok| ok) {
        return;
    }
    for (idx, oid) in owner.iter_mut().enumerate() {
        let oid_u = *oid as usize;
        if oid_u > 1 && !touches_outer_sea[oid_u] {
            *oid = 0;
            terrain[idx] = 0;
        }
    }
}

type Offset = (isize, isize);

// 上から各行の開始位置と長さ。左に広がる行は前の行と重なる位置から伸ばす。
const LAKE_SHAPES: &[&[(isize, isize)]] = &[
    &[(2, 2), (1, 4), (0, 6), (0, 6), (1, 4), (2, 2)],
    &[(0, 4), (0, 10), (0, 10)],
    &[(0, 3), (0, 2), (0, 2), (0, 3), (0, 7), (0, 7)],
];

fn lake_shape(rows: &[(isize, isize)], size: usize, orientation: u8) -> Vec<Offset> {
    rows.iter()
        .enumerate()
        .flat_map(|(y, &(x, len))| {
            let start = if y == 0 { x } else { x.max(rows[y - 1].0) };
            (start..x + len)
                .chain(x..start)
                .map(move |x| (x, y as isize))
        })
        .take(size)
        .map(|(mut x, mut y)| {
            if orientation & 1 != 0 {
                x = -x;
            }
            if orientation & 2 != 0 {
                y = -y;
            }
            if orientation & 4 != 0 {
                (y, x)
            } else {
                (x, y)
            }
        })
        .collect()
}

// 島を通っていた水路はすべてこの水帯を迂回できる。連結性は位置によらず型ごとに確認する。
fn lake_ring(shape: &[Offset]) -> Option<Vec<Offset>> {
    let mut ring = std::collections::BTreeSet::new();
    for &(x, y) in shape {
        for &(dx, dy) in DIRS8 {
            let p = (x + dx, y + dy);
            if !shape.contains(&p) {
                ring.insert(p);
            }
        }
    }
    let mut connected = vec![ring.pop_first()?];
    let mut i = 0;
    while i < connected.len() {
        let (x, y) = connected[i];
        for &(dx, dy) in &DIRS8[..4] {
            let p = (x + dx, y + dy);
            if ring.remove(&p) {
                connected.push(p);
            }
        }
        i += 1;
    }
    ring.is_empty().then_some(connected)
}

// 失敗時は岸の候補順も保ち、同じ岸から小型の島に再挑戦できるようにする。
fn take_coast(
    terrain: &mut [u8],
    w: usize,
    coast: &mut Vec<usize>,
    size: usize,
) -> Result<(), usize> {
    let mut removed = Vec::with_capacity(size);
    for k in (0..coast.len()).rev() {
        let j = coast[k];
        if super::simple_coast(terrain, w, j) {
            terrain[j] = 0;
            removed.push(j);
            if removed.len() == size {
                coast.truncate(k);
                return Ok(());
            }
        }
    }
    for &j in &removed {
        terrain[j] = 1;
    }
    Err(removed.len())
}

/// 外海島の岸から同数のマスを移す。湖を持つ島は面積上限を変えないよう対象外。
#[allow(clippy::too_many_arguments)]
pub(super) fn place_lake_islands(
    w: usize,
    terrain: &mut [u8],
    owners: &[u16],
    regions: &[u32],
    sizes: &[usize],
    kept: &[bool],
    land: &[usize],
    area: &[usize],
    mut slots: usize,
    rng: &mut StdRng,
) {
    if slots == 0 {
        return;
    }
    let mut selected: Vec<_> = (2..sizes.len())
        .filter(|&id| kept[id] && sizes[id] >= 36 && rng.gen_bool(0.25))
        .collect();
    if selected.is_empty() {
        return;
    }
    selected.shuffle(rng);
    let mut lakes = vec![None; sizes.len()];
    for &id in &selected {
        lakes[id] = Some(Vec::with_capacity(sizes[id]));
    }
    let mut coast = Vec::new();
    for (i, &id) in regions.iter().enumerate() {
        let body = owners[i] as usize;
        if body > 1
            && terrain[i] == 1
            && land[body] == area[body]
            && [i - w, i + w, i - 1, i + 1]
                .iter()
                .any(|&j| regions[j] == 1)
        {
            coast.push(i);
        }
        if let Some(cells) = &mut lakes[id as usize] {
            cells.push(i);
        }
    }
    // 外海島の上限緩和は使わず、大陸の半分までに抑える。
    let mut budget = (land[1] / 2).min(coast.len());
    let height = terrain.len() / w;
    let mut positions = Vec::new();
    for id in selected {
        if slots == 0 || budget < 4 {
            break;
        }
        let range = match sizes[id] {
            36..=99 => 4..=5,
            100..=299 => 6..=8,
            300..=999 => 10..=16,
            _ => 16..=24,
        };
        let target = rng.gen_range(range).min(sizes[id] / 8).min(budget);
        // 各サイズで1型、最後に2×2も試す。最大22回、走査対象は選んだ湖だけ。
        for (size, square) in (4..=target).rev().map(|n| (n, false)).chain([(4, true)]) {
            if size > budget {
                continue;
            }
            let rows: &[_] = if square {
                &[(0, 2), (0, 2)]
            } else {
                LAKE_SHAPES.choose(rng).unwrap()
            };
            let shape = lake_shape(rows, size, rng.gen_range(0..8));
            let Some(ring) = lake_ring(&shape) else {
                continue;
            };
            positions.clear();
            let (ax, ay) = shape[0];
            let index = |i: usize, (x, y): Offset| {
                let x = (i % w).checked_add_signed(x - ax)?;
                let y = (i / w).checked_add_signed(y - ay)?;
                (x < w && y < height).then_some(y * w + x)
            };
            for &i in lakes[id].as_ref().unwrap() {
                if shape
                    .iter()
                    .chain(&ring)
                    .all(|&p| index(i, p).is_some_and(|j| regions[j] as usize == id))
                {
                    positions.push(i);
                }
            }
            let Some(&i) = positions.choose(rng) else {
                continue;
            };
            if let Err(available) = take_coast(terrain, w, &mut coast, size) {
                budget = available;
                continue;
            }
            for p in shape {
                terrain[index(i, p).unwrap()] = 1;
            }
            slots -= 1;
            break;
        }
    }
}

use super::*;
use rand::{rngs::StdRng, SeedableRng};
use std::collections::VecDeque;
use std::f64::consts::PI;

#[test]
fn default_250_map_matches_land_ratio_and_is_deterministic() {
    let params = MapGenParams::default_with_seed(42);
    params.validate().unwrap();
    let t1 = generate_terrain(&params);
    let t2 = generate_terrain(&params);
    assert_eq!(t1.len(), 250 * 250);
    assert_eq!(t1, t2);

    assert_eq!(params.land_ratio_pct, 35);
    assert_eq!(params.continent_ratio_pct, 95);
    assert_eq!(params.max_island_count, Some(20));
    assert_eq!(params.max_lake_count, Some(10));

    let total_land = t1.iter().filter(|&&v| v == 1).count();
    let land_ratio = total_land as f64 / t1.len() as f64;
    assert!(
        (0.32..=0.38).contains(&land_ratio),
        "陸地比率が想定範囲外です: {:.4}",
        land_ratio
    );

    let comps = count_components_8(250, &t1);
    assert!(!comps.is_empty());
    let cont_share = comps[0] as f64 / total_land as f64;
    assert!(
        (0.91..=0.99).contains(&cont_share),
        "デフォルト大陸割合が想定範囲外です: {:.4} (comps={:?})",
        cont_share,
        comps
    );
}

#[test]
fn different_seeds_produce_different_random_maps() {
    let t1 = generate_terrain(&MapGenParams::default_with_seed(100));
    let t2 = generate_terrain(&MapGenParams::default_with_seed(200));
    assert_ne!(t1, t2);
}

#[test]
fn limits_validate_size_land_ratio_and_continent_ratio() {
    let ok = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 35,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    assert!(ok.validate().is_ok());

    for valid_ratio in [40, 65, 100] {
        let p = MapGenParams {
            continent_ratio_pct: valid_ratio,
            ..ok
        };
        assert!(p.validate().is_ok());
    }

    for invalid_ratio in [0, 39, 101] {
        let p = MapGenParams {
            continent_ratio_pct: invalid_ratio,
            ..ok
        };
        assert!(p.validate().is_err());
    }

    let low_land_ratio = MapGenParams {
        land_ratio_pct: 14,
        ..ok
    };
    assert!(low_land_ratio.validate().is_err());

    let high_land_ratio = MapGenParams {
        land_ratio_pct: 71,
        ..ok
    };
    assert!(high_land_ratio.validate().is_err());

    // 廃止サイズ (100 / 750) は拒否されること
    for removed_size in [100, 750] {
        let removed = MapGenParams {
            width: removed_size, height: removed_size,
            land_ratio_pct: 40,
            continent_ratio_pct: 80,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed: 1,
        };
        assert!(removed.validate().is_err());
    }

    // 選択肢一覧は 250×250 / 500×500 / 1000×500 / 1000×1000 の4種類を返すこと
    let dims: Vec<(usize, usize)> = all_size_limits()
        .into_iter()
        .map(|l| (l.width, l.height))
        .collect();
    assert_eq!(dims, vec![(250, 250), (500, 500), (1000, 500), (1000, 1000)]);
}

fn count_components_8(width: usize, terrain: &[u8]) -> Vec<usize> {
    let total = terrain.len();
    let height = total / width;
    let mut visited = vec![false; total];
    let mut sizes = Vec::new();
    let mut q = VecDeque::new();
    for y in 0..height {
        for x in 0..width {
            let idx = y * width + x;
            if terrain[idx] == 1 && !visited[idx] {
                visited[idx] = true;
                q.push_back((x, y));
                let mut cnt = 0usize;
                while let Some((cx, cy)) = q.pop_front() {
                    cnt += 1;
                    for &(dx, dy) in DIRS8 {
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx >= 0
                            && nx < width as isize
                            && ny >= 0
                            && ny < height as isize
                        {
                            let nidx = (ny as usize) * width + (nx as usize);
                            if terrain[nidx] == 1 && !visited[nidx] {
                                visited[nidx] = true;
                                q.push_back((nx as usize, ny as usize));
                            }
                        }
                    }
                }
                sizes.push(cnt);
            }
        }
    }
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes
}

fn count_border_touch(size: usize, terrain: &[u8]) -> usize {
    let mut cnt = 0;
    for y in 1..size - 1 {
        for x in 1..size - 1 {
            if (x == 1 || x == size - 2 || y == 1 || y == size - 2)
                && terrain[y * size + x] == 1
            {
                cnt += 1;
            }
        }
    }
    cnt
}

#[test]
fn generate_terrain_handles_invalid_and_overflow_inputs() {
    let zero_size = MapGenParams {
        width: 0, height: 0,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    assert!(generate_terrain(&zero_size).is_empty());

    let size_two = MapGenParams {
        width: 2, height: 2,
        ..zero_size
    };
    assert_eq!(generate_terrain(&size_two), vec![0, 0, 0, 0]);

    let huge_size = MapGenParams {
        width: usize::MAX, height: usize::MAX,
        ..zero_size
    };
    assert!(generate_terrain(&huge_size).is_empty());

    let over_limit_size = MapGenParams {
        width: MAX_TERRAIN_SIZE + 1, height: MAX_TERRAIN_SIZE + 1,
        ..zero_size
    };
    assert!(generate_terrain(&over_limit_size).is_empty());
}

#[test]
fn land_body_preserves_area() {
    let body = LandBody::new(
        0.5,
        0.5,
        0.2,
        1.35,
        0.7,
        [(2.0, 0.15, 0.3), (3.0, 0.10, 1.2), (5.0, 0.08, 2.1)],
        0.96,
    );
    assert!((body.scale_x * body.scale_y - 1.0).abs() < 1e-12);
}

#[test]
fn continent_ratio_100_generates_single_continent_without_islands() {
    for seed in [1_u64, 42, 777, 1337, 9999] {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 40,
            continent_ratio_pct: 100,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        let comps = count_components_8(250, &t);
        assert_eq!(
            comps.len(),
            1,
            "大陸割合100% seed={} で複数連結成分が発生: {:?}",
            seed,
            comps
        );
        let act_pct = comps[0] as f64 * 100.0 / t.len() as f64;
        assert!(
            (act_pct - 40.0).abs() <= 2.5,
            "大陸割合100% seed={} で陸地率乖離: {:.2}%",
            seed,
            act_pct
        );
    }
}

#[test]
fn continent_ratio_controls_continent_share_accurately() {
    for cont_pct in [40_u32, 60, 80, 95] {
        for seed in [11_u64, 42, 515] {
            let params = MapGenParams {
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: cont_pct,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&params);
            let total_land = t.iter().filter(|&&v| v == 1).count();
            let comps = count_components_8(250, &t);
            assert!(
                comps.len() >= 2,
                "cont_pct={} seed={} で島が生成されていません: {:?}",
                cont_pct,
                seed,
                comps
            );
            let actual_cont_pct = comps[0] as f64 * 100.0 / total_land as f64;
            assert!(
                (actual_cont_pct - cont_pct as f64).abs() <= 4.0,
                "cont_pct={} seed={} で大陸割合が乖離: {:.2}%",
                cont_pct,
                seed,
                actual_cont_pct
            );
            // どの島も大陸より小さいこと
            assert!(comps[1] < comps[0]);
        }
    }
}

#[test]
fn inland_lakes_vary_in_size_and_stay_at_least_min_size() {
    let mut sizes = Vec::new();
    for seed in 1..=8 {
        let params = MapGenParams {
            land_ratio_pct: 40,
            continent_ratio_pct: if seed % 2 == 0 { 100 } else { 80 },
            max_island_count: None,
            max_lake_count: None,
            ..MapGenParams::default_with_seed(seed)
        };
        let terrain = generate_terrain(&params);
        let board = crate::board::Board::from_terrain(params.width, params.height, &terrain);
        let topology = board.get_or_build_terrain_topology();
        let regions = &topology.sea_region_id;
        let mut lakes = std::collections::HashMap::new();
        for &id in regions {
            if id != 0 && id != regions[0] {
                *lakes.entry(id).or_insert(0) += 1;
            }
        }
        assert!(!lakes.is_empty(), "seed={seed} で外海から独立した湖がありません");
        sizes.extend(lakes.into_values());
        assert_eq!(terrain.iter().filter(|&&v| v == 1).count(), 25_000);
    }
    assert!(
        sizes.iter().all(|&size| size >= MIN_LAKE_SIZE),
        "最小{MIN_LAKE_SIZE}マス未満の湖があります: {sizes:?}"
    );
    let distinct_sizes: std::collections::BTreeSet<_> = sizes.iter().copied().collect();
    assert!(
        distinct_sizes.len() >= 2,
        "湖の面積が固定されています（2種類以上必要）: {sizes:?}"
    );
}

#[test]
fn filling_an_island_lake_preserves_the_original_continent() {
    let params = MapGenParams {
        land_ratio_pct: 15,
        continent_ratio_pct: 40,
        max_island_count: Some(1),
        max_lake_count: Some(0),
        ..MapGenParams::default_with_seed(87)
    };
    let (w, h) = (params.width, params.height);
    let mut rng = StdRng::seed_from_u64(params.seed);
    let original = continent::generate_continent(&params, w, h, w * h, 3750, &mut rng);
    let terrain = generate_terrain(&params);
    // 面積順に並べると大陸と島の逆転を見逃すため、生成時の大陸を直接確認する。
    let remaining = original.cont_cells.iter().filter(|&&i| terrain[i] == 1).count();
    assert_eq!(remaining, 3750);
    assert_eq!(count_components_8(w, &terrain), [3750, 3749]);
    let regions = crate::board::compute_sea_region_ids(&terrain, w, h, |&v| v == 1);
    assert!(regions.iter().all(|&id| id <= 1));
}

#[test]
fn filling_a_large_lake_can_remove_multiple_layers_of_coast() {
    let mut terrain = vec![0; 15 * 15];
    for y in 1..14 {
        for x in 1..14 {
            if x == 1 || y == 1 || x == 13 || y == 13 {
                terrain[y * 15 + x] = 1;
            }
        }
    }
    limit_lakes(15, &mut terrain, &[], 0, 5, None, &mut StdRng::seed_from_u64(1));
    assert_eq!(count_components_8(15, &terrain), [48]);
}

#[test]
fn lake_limit_applies_to_all_inland_water_with_or_without_islands() {
    let mut most_lakes = 0;
    for limit in [0, 1, 3, 30] {
        for seed in 1..=8 {
            let params = MapGenParams {
                land_ratio_pct: 40,
                continent_ratio_pct: if seed % 2 == 0 { 100 } else { 80 },
                max_island_count: None,
                max_lake_count: Some(limit),
                ..MapGenParams::default_with_seed(seed)
            };
            params.validate().unwrap();
            let terrain = generate_terrain(&params);
            let board = crate::board::Board::from_terrain(params.width, params.height, &terrain);
            let topology = board.get_or_build_terrain_topology();
            let count = topology.sea_region_id.iter().copied().max().unwrap() - 1;
            assert!(count <= limit, "seed={seed}, limit={limit}, lakes={count}");
            if limit == 1 {
                assert_eq!(count, 1);
            }
            most_lakes = most_lakes.max(count);
            assert_eq!(terrain.iter().filter(|&&v| v == 1).count(), 25_000);
            if params.continent_ratio_pct == 100 {
                assert_eq!(count_components_8(params.width, &terrain), [25_000]);
            }
        }
    }
    assert!(most_lakes > 4);
}

#[test]
fn island_count_varies_randomly_across_seeds() {
    let mut counts = std::collections::HashSet::new();
    for seed in 1_u64..=12 {
        let params = MapGenParams::default_with_seed(seed);
        let t = generate_terrain(&params);
        let comps = count_components_8(250, &t);
        let island_cnt = comps.len().saturating_sub(1);
        assert!(island_cnt >= 1, "seed={} で島が0個でした", seed);
        counts.insert(island_cnt);
    }
    assert!(
        counts.len() >= 3,
        "シードを変えても島数が十分に変化していません: {:?}",
        counts
    );
}

#[test]
fn minimum_island_size_one_cell_is_preserved_and_can_occur() {
    let mut saw_one_cell_island = false;
    let mut min_seen = usize::MAX;
    for seed in 1_u64..=40 {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 35,
            continent_ratio_pct: 75,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        let comps = count_components_8(250, &t);
        if let Some(&smallest) = comps.last() {
            min_seen = min_seen.min(smallest);
            if smallest == 1 {
                saw_one_cell_island = true;
                break;
            }
        }
    }
    assert!(
        saw_one_cell_island,
        "40シード内で最小サイズ1マスの島が生成されませんでした (最小観測値: {})",
        min_seen
    );
}

// 各辺から20マス以内で、外側が海の陸地が辺と平行に続く長さを測る。
fn longest_straight_coast_near_edge(size: usize, terrain: &[u8]) -> usize {
    let mut longest = 0;
    for d in 1..20 {
        let opposite = size - 1 - d;
        let mut runs = [0; 4];
        for i in 0..size {
            let top = d * size + i;
            let bottom = opposite * size + i;
            let left = i * size + d;
            let right = i * size + opposite;
            for (run, (land, sea)) in runs.iter_mut().zip([
                (top, top - size),
                (bottom, bottom + size),
                (left, left - 1),
                (right, right + 1),
            ]) {
                if terrain[land] == 1 && terrain[sea] == 0 {
                    *run += 1;
                    longest = longest.max(*run);
                } else {
                    *run = 0;
                }
            }
        }
    }
    longest
}

#[test]
fn high_land_ratio_and_low_continent_ratio_avoid_border_clipping_and_preserve_ratio() {
    for seed in [42_u64, 997, 1337, 2026] {
        for (land_pct, cont_pct) in [(70_u32, 100_u32), (70, 80), (70, 40)] {
            let p = MapGenParams {
                width: 250, height: 250,
                land_ratio_pct: land_pct,
                continent_ratio_pct: cont_pct,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&p);
            if cont_pct == 100 {
                let longest = longest_straight_coast_near_edge(p.width, &t);
                assert!(longest < 40, "seed={seed} で盤面端に沿う直線海岸が{longest}マス");
            }
            assert_eq!(
                count_border_touch(250, &t),
                0,
                "250x250 land={}% cont={}% seed={} で外周接触が発生",
                land_pct,
                cont_pct,
                seed
            );
            let total_land = t.iter().filter(|&&v| v == 1).count();
            let act_land_pct = total_land as f64 * 100.0 / t.len() as f64;
            assert!(
                (act_land_pct - land_pct as f64).abs() <= 3.0,
                "land={}% cont={}% seed={} で陸地率乖離: {:.2}%",
                land_pct,
                cont_pct,
                seed,
                act_land_pct
            );
            let comps = count_components_8(250, &t);
            let act_cont_pct = comps[0] as f64 * 100.0 / total_land as f64;
            assert!(
                (act_cont_pct - cont_pct as f64).abs() <= 5.0,
                "land={}% cont={}% seed={} で大陸割合乖離: {:.2}%",
                land_pct,
                cont_pct,
                seed,
                act_cont_pct
            );
        }
    }

    // 500x500 でも正常生成・外周接触なし
    let p500 = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 42,
    };
    let t500 = generate_terrain(&p500);
    assert_eq!(count_border_touch(500, &t500), 0);
    let comps500 = count_components_8(500, &t500);
    assert!(comps500.len() >= 3);
}

/// 実陸地面積を返し、等周比と外接矩形充填率は湖を埋めた外形で計測する。
fn measure_single_landmass_metrics(size: usize, terrain: &[u8]) -> (usize, f64, f64) {
    let board = crate::board::Board::from_terrain(size, size, terrain);
    let topology = board.get_or_build_terrain_topology();
    let regions = &topology.sea_region_id;
    let ocean = regions[0];
    let mut land_area = 0usize;
    let mut area = 0usize;
    let mut perimeter = 0usize;
    let mut min_x = size;
    let mut max_x = 0usize;
    let mut min_y = size;
    let mut max_y = 0usize;

    for y in 1..(size - 1) {
        for x in 1..(size - 1) {
            let idx = y * size + x;
            if regions[idx] != ocean {
                land_area += usize::from(terrain[idx] == 1);
                area += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                for neighbor in [idx - 1, idx + 1, idx - size, idx + size] {
                    perimeter += usize::from(regions[neighbor] == ocean);
                }
            }
        }
    }

    let p = perimeter.max(1) as f64;
    let iso = (4.0 * PI * area as f64) / (p * p);
    let bbox_w = max_x.saturating_sub(min_x) + 1;
    let bbox_h = max_y.saturating_sub(min_y) + 1;
    let bbox_fill = area as f64 / (bbox_w * bbox_h).max(1) as f64;
    (land_area, iso, bbox_fill)
}

#[test]
fn inland_lakes_do_not_change_continent_outline_metrics() {
    let size = DEFAULT_MAP_SIZE;
    let mut terrain = vec![0; size * size];
    for y in 10..20 {
        terrain[y * size + 10..y * size + 20].fill(1);
    }
    let (area, iso, fill) = measure_single_landmass_metrics(size, &terrain);
    terrain[15 * size + 15] = 0;
    assert_eq!(
        measure_single_landmass_metrics(size, &terrain),
        (area - 1, iso, fill)
    );
}

#[test]
fn peninsulas_and_bays_create_non_circular_single_continent() {
    let mut rugged = 0;
    for seed in 1_u64..=12 {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 40,
            continent_ratio_pct: 100,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        let comps = count_components_8(250, &t);
        assert_eq!(comps.len(), 1);

        let (area, iso, _) = measure_single_landmass_metrics(250, &t);
        assert_eq!(area, comps[0]);
        rugged += usize::from(iso < 0.32);
    }
    assert!(rugged >= 6, "起伏のある大陸が少なすぎます: {rugged}/12");
}

#[test]
fn island_outlines_vary_at_equal_area() {
    let mut rugged = 0;
    let mut compact = 0;
    for seed in 1..=12 {
        let params = MapGenParams {
            width: 250,
            height: 250,
            land_ratio_pct: 25,
            continent_ratio_pct: 80,
            max_island_count: Some(1),
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let mut terrain = generate_terrain(&params);
        for idx in largest_component(params.width, &terrain) {
            terrain[idx] = 0;
        }
        assert_eq!(count_components_8(params.width, &terrain), [3_125], "seed={seed}");
        let (_, iso, _) = measure_single_landmass_metrics(params.width, &terrain);
        rugged += usize::from(iso < 0.40);
        compact += usize::from(iso > 0.42);
    }
    assert!(rugged >= 4, "起伏のある島が少なすぎます: {rugged}/12");
    assert!(compact >= 1, "まとまった形の島がありません");
}

#[test]
fn continent_shapes_stay_natural_without_extreme_distortion() {
    for seed in 1_u64..=24 {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 40,
            continent_ratio_pct: 100,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        let comps = count_components_8(250, &t);
        assert_eq!(
            comps.len(),
            1,
            "seed={} で複数連結成分が発生: {:?}",
            seed,
            comps
        );
        let (_, iso, bbox_fill) = measure_single_landmass_metrics(250, &t);
        assert!(
            iso >= 0.16,
            "seed={} の海岸線が過度に複雑/細長すぎます: iso={:.4}",
            seed,
            iso
        );
        assert!(
            bbox_fill >= 0.42,
            "seed={} の外接矩形充填率が低すぎます（触手・分断状の歪み）: bbox_fill={:.4}",
            seed,
            bbox_fill
        );
    }
}

#[test]
fn continent_feature_complexity_varies_naturally_across_seeds() {
    let mut min_iso = f64::INFINITY;
    let mut max_iso = f64::NEG_INFINITY;
    for seed in 1_u64..=24 {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 40,
            continent_ratio_pct: 100,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        let (_, iso, _) = measure_single_landmass_metrics(250, &t);
        min_iso = min_iso.min(iso);
        max_iso = max_iso.max(iso);
    }
    assert!(
        max_iso - min_iso >= 0.08,
        "シード間で大陸形状（穏やか〜湾/半島あり）の多様性が不足しています: min={:.4}, max={:.4}",
        min_iso,
        max_iso
    );
}

#[test]
fn validate_rejects_seed_above_max_safe_seed() {
    let valid = MapGenParams::default_with_seed(MAX_SAFE_SEED);
    assert!(valid.validate().is_ok());

    let invalid = MapGenParams::default_with_seed(MAX_SAFE_SEED + 1);
    assert!(invalid.validate().is_err());
}

#[test]
fn derive_season_seed_is_deterministic_varies_by_season_and_stays_safe() {
    let base = 42_u64;
    assert_eq!(derive_season_seed(base, 0), base);
    assert_eq!(derive_season_seed(base, 1), base);

    let s2_a = derive_season_seed(base, 2);
    let s2_b = derive_season_seed(base, 2);
    let s3 = derive_season_seed(base, 3);
    let s4 = derive_season_seed(base, 4);

    assert_eq!(s2_a, s2_b);
    assert_ne!(s2_a, base);
    assert_ne!(s2_a, s3);
    assert_ne!(s3, s4);
    for s in [s2_a, s3, s4, derive_season_seed(MAX_SAFE_SEED, 999)] {
        assert!((1..=MAX_SAFE_SEED).contains(&s));
    }
}

#[test]
fn low_land_ratio_and_low_continent_ratio_do_not_panic_on_bay_generation() {
    for seed in 1_u64..=30 {
        let params = MapGenParams {
            width: 250, height: 250,
            land_ratio_pct: 15,
            continent_ratio_pct: 40,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        assert!(params.validate().is_ok());
        let t = generate_terrain(&params);
        assert_eq!(t.len(), 250 * 250);
        assert!(t.iter().any(|&v| v == 1));
    }
    let p1000 = MapGenParams {
        width: 1000, height: 1000,
        land_ratio_pct: 15,
        continent_ratio_pct: 40,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    assert!(p1000.validate().is_ok());
    let t1000 = generate_terrain(&p1000);
    assert_eq!(t1000.len(), 1000 * 1000);
}

fn largest_component(size: usize, terrain: &[u8]) -> Vec<usize> {
    let total = size * size;
    let mut visited = vec![false; total];
    let mut largest: Vec<usize> = Vec::new();
    let mut q = VecDeque::new();

    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if terrain[idx] == 1 && !visited[idx] {
                visited[idx] = true;
                q.push_back((x, y));
                let mut comp = Vec::new();
                while let Some((cx, cy)) = q.pop_front() {
                    comp.push(cy * size + cx);
                    for &(dx, dy) in DIRS8 {
                        let nx = cx as isize + dx;
                        let ny = cy as isize + dy;
                        if nx >= 0
                            && nx < size as isize
                            && ny >= 0
                            && ny < size as isize
                        {
                            let nidx = (ny as usize) * size + (nx as usize);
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

    assert!(!largest.is_empty(), "大陸連結成分が存在しません");
    largest
}

/// 最大8近傍連結成分（大陸）の正規化重心と正規化外接矩形中心を返す
fn measure_largest_continent_center(size: usize, terrain: &[u8]) -> ((f64, f64), (f64, f64)) {
    let largest = largest_component(size, terrain);
    let mut min_x = size;
    let mut max_x = 0usize;
    let mut min_y = size;
    let mut max_y = 0usize;
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    for &idx in &largest {
        let x = idx % size;
        let y = idx / size;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        sum_x += x as f64;
        sum_y += y as f64;
    }
    let n = largest.len() as f64;
    let span = (size - 1) as f64;
    let centroid = ((sum_x / n) / span, (sum_y / n) / span);
    let bbox_center = (
        ((min_x + max_x) as f64 * 0.5) / span,
        ((min_y + max_y) as f64 * 0.5) / span,
    );
    (centroid, bbox_center)
}

#[test]
fn continent_is_placed_near_map_center_across_settings_and_seeds() {
    for &(size, land_ratio_pct, continent_ratio_pct) in
        &[(250, 40, 80), (250, 15, 40), (250, 70, 100), (250, 40, 100)]
    {
        for seed in 1_u64..=24 {
            let params = MapGenParams {
                width: size,
                height: size,
                land_ratio_pct,
                continent_ratio_pct,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&params);
            assert_eq!(
                count_border_touch(size, &t),
                0,
                "size={} land={} cont={} seed={} で外周接触が発生",
                size,
                land_ratio_pct,
                continent_ratio_pct,
                seed
            );
            let ((cx_norm, cy_norm), (bx_norm, by_norm)) =
                measure_largest_continent_center(size, &t);
            assert!(
                (cx_norm - 0.5).abs() <= 0.10 && (cy_norm - 0.5).abs() <= 0.10,
                "size={} land={} cont={} seed={} で大陸重心が中央から乖離: ({:.4}, {:.4})",
                size,
                land_ratio_pct,
                continent_ratio_pct,
                seed,
                cx_norm,
                cy_norm
            );
            assert!(
                (cx_norm - 0.5).hypot(cy_norm - 0.5) <= 0.12,
                "size={} land={} cont={} seed={} で大陸重心の中心距離が過大: ({:.4}, {:.4})",
                size,
                land_ratio_pct,
                continent_ratio_pct,
                seed,
                cx_norm,
                cy_norm
            );
            assert!(
                (bx_norm - 0.5).abs() <= 0.12 && (by_norm - 0.5).abs() <= 0.12,
                "size={} land={} cont={} seed={} で外接矩形中心が中央から乖離: ({:.4}, {:.4})",
                size,
                land_ratio_pct,
                continent_ratio_pct,
                seed,
                bx_norm,
                by_norm
            );
        }
    }

    for seed in [1_u64, 42, 100] {
        let params = MapGenParams {
            width: 500, height: 500,
            land_ratio_pct: 40,
            continent_ratio_pct: 80,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        assert_eq!(count_border_touch(500, &t), 0);
        let ((cx_norm, cy_norm), (bx_norm, by_norm)) =
            measure_largest_continent_center(500, &t);
        assert!(
            (cx_norm - 0.5).abs() <= 0.10 && (cy_norm - 0.5).abs() <= 0.10,
            "500x500 seed={} で大陸重心が中央から乖離: ({:.4}, {:.4})",
            seed,
            cx_norm,
            cy_norm
        );
        assert!(
            (cx_norm - 0.5).hypot(cy_norm - 0.5) <= 0.12,
            "500x500 seed={} で大陸重心の中心距離が過大: ({:.4}, {:.4})",
            seed,
            cx_norm,
            cy_norm
        );
        assert!(
            (bx_norm - 0.5).abs() <= 0.12 && (by_norm - 0.5).abs() <= 0.12,
            "500x500 seed={} で外接矩形中心が中央から乖離: ({:.4}, {:.4})",
            seed,
            bx_norm,
            by_norm
        );
    }
}

#[test]
fn validate_checks_max_island_count_range() {
    for valid in [
        None,
        Some(MIN_ISLAND_COUNT_LIMIT),
        Some(15),
        Some(MAX_ISLAND_COUNT_LIMIT),
    ] {
        let p = MapGenParams {
            max_island_count: valid,
            ..MapGenParams::default_with_seed(1)
        };
        assert!(p.validate().is_ok(), "有効値 {:?} が拒否されました", valid);
    }
    for invalid in [Some(0), Some(MAX_ISLAND_COUNT_LIMIT + 1), Some(999)] {
        let p = MapGenParams {
            max_island_count: invalid,
            ..MapGenParams::default_with_seed(1)
        };
        assert!(p.validate().is_err(), "不正値 {:?} が受理されました", invalid);
    }
}

#[test]
fn max_island_count_one_generates_single_island_smaller_than_continent() {
    for cont_pct in [40_u32, 60, 80, 95] {
        for (land_pct, seed) in [(40_u32, 42_u64), (70, 997)] {
            let p = MapGenParams {
                width: 250, height: 250,
                land_ratio_pct: land_pct,
                continent_ratio_pct: cont_pct,
                max_island_count: Some(1),
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            p.validate().unwrap();
            let t = generate_terrain(&p);
            let comps = count_components_8(250, &t);
            assert_eq!(
                comps.len(),
                2,
                "max_island_count=1 land={} cont={} seed={} で連結成分数が2ではありません: {:?}",
                land_pct,
                cont_pct,
                seed,
                comps
            );
            assert!(
                comps[1] < comps[0],
                "単一島 ({}) が大陸 ({}) 未満である必要があります",
                comps[1],
                comps[0]
            );
        }
    }
}

#[test]
fn max_island_count_caps_generated_islands_across_sizes_and_seeds() {
    for limit in [3_u32, 5, 10] {
        for seed in [1_u64, 7, 42, 123, 777] {
            let p = MapGenParams {
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 75,
                max_island_count: Some(limit),
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&p);
            let comps = count_components_8(250, &t);
            let island_cnt = comps.len().saturating_sub(1);
            assert!(
                (1..=limit as usize).contains(&island_cnt),
                "250x250 limit={} seed={} で島数が上限外です: island_cnt={}",
                limit,
                seed,
                island_cnt
            );
            assert!(comps[1] < comps[0]);
        }
    }

    let p500 = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: Some(4),
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 42,
    };
    let t500 = generate_terrain(&p500);
    let comps500 = count_components_8(500, &t500);
    let isl500 = comps500.len().saturating_sub(1);
    assert!(
        (1..=4).contains(&isl500),
        "500x500 limit=4 で島数が上限外です: isl500={}",
        isl500
    );
}

#[test]
fn allocate_island_targets_preserves_total_land_and_respects_cap() {
    for &(target_land, max_single, max_limit) in &[
        (15_000_usize, 10_000_usize, Some(2_u32)),
        (15_000, 10_000, Some(3)),
        (15_000, 5_000, Some(5)),
        (15_000, 5_000, None),
        (26_250, 17_499, Some(2)),
    ] {
        for seed in 1_u64..=30 {
            let mut rng = StdRng::seed_from_u64(seed);
            let targets = allocate_island_targets(
                &mut rng,
                target_land,
                max_single,
                250,
                250 * 250,
                max_limit,
            );
            assert!(!targets.is_empty());
            if let Some(lim) = max_limit {
                assert!(
                    targets.len() <= lim as usize,
                    "seed={} limit={} で枠超過: len={}",
                    seed,
                    lim,
                    targets.len()
                );
            }
            let expected_total = if let Some(lim) = max_limit {
                target_land.min((lim as usize).saturating_mul(max_single))
            } else {
                target_land
            };
            let sum: usize = targets.iter().sum();
            assert_eq!(
                sum, expected_total,
                "seed={} limit={:?} で目標面積欠損: sum={}, expected={}",
                seed, max_limit, sum, expected_total
            );
            for &sz in &targets {
                assert!(
                    (1..=max_single).contains(&sz),
                    "seed={} sz={} が範囲外 (1..={})",
                    seed,
                    sz,
                    max_single
                );
            }
        }
    }
}

#[test]
fn max_island_count_two_and_three_preserve_land_and_continent_ratio() {
    for &(land_pct, limit) in &[(40_u32, 2_u32), (40, 3), (70, 2), (70, 3)] {
        for seed in 1_u64..=12 {
            let p = MapGenParams {
                width: 250, height: 250,
                land_ratio_pct: land_pct,
                continent_ratio_pct: 40,
                max_island_count: Some(limit),
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&p);
            let total_land = t.iter().filter(|&&v| v == 1).count();
            let act_land_pct = total_land as f64 * 100.0 / t.len() as f64;
            assert!(
                (act_land_pct - land_pct as f64).abs() <= 4.0,
                "land={} limit={} seed={} で陸地率乖離: {:.2}%",
                land_pct,
                limit,
                seed,
                act_land_pct
            );
            let comps = count_components_8(250, &t);
            let island_cnt = comps.len().saturating_sub(1);
            assert!(
                (1..=limit as usize).contains(&island_cnt),
                "land={} limit={} seed={} で島数異常: {:?}",
                land_pct,
                limit,
                seed,
                comps
            );
            let act_cont_pct = comps[0] as f64 * 100.0 / total_land as f64;
            assert!(
                (act_cont_pct - 40.0).abs() <= 4.5,
                "land={} limit={} seed={} で大陸割合乖離: {:.2}%",
                land_pct,
                limit,
                seed,
                act_cont_pct
            );
            if limit == 3 {
                // 島上限3では最大島も大陸サイズを大きく下回る（第2大陸化しない）こと
                assert!(
                    (comps[1] as f64) <= (comps[0] as f64) * 0.65,
                    "limit=3 seed={} で島が大きすぎます: cont={}, max_isl={}",
                    seed,
                    comps[0],
                    comps[1]
                );
            }
        }
    }
}

#[test]
fn islands_avoid_border_hugging_around_centered_continent() {
    for &(size, land_pct, cont_pct, limit) in &[
        (250_usize, 40_u32, 70_u32, Some(5_u32)),
        (250, 40, 60, Some(3)),
        (500, 40, 75, Some(5)),
    ] {
        for seed in [1_u64, 7, 42, 99, 515] {
            let p = MapGenParams {
                width: size,
                height: size,
                land_ratio_pct: land_pct,
                continent_ratio_pct: cont_pct,
                max_island_count: limit,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed,
            };
            let t = generate_terrain(&p);
            assert_eq!(count_border_touch(size, &t), 0);

            // 安全枠内周 (x/y == 2 または size - 3) への過度の張り付きがないこと
            let mut safe_edge_land = 0usize;
            for y in 2..(size - 2) {
                for x in 2..(size - 2) {
                    if (x == 2 || x == size - 3 || y == 2 || y == size - 3)
                        && t[y * size + x] == 1
                    {
                        safe_edge_land += 1;
                    }
                }
            }
            let perimeter = (size - 4) * 4;
            assert!(
                safe_edge_land <= perimeter / 10,
                "size={} seed={} で安全枠内周への張り付きが過多です: {}/{}",
                size,
                seed,
                safe_edge_land,
                perimeter
            );
        }
    }
}

#[test]
fn large_1000_map_respects_ratios_and_island_limits() {
    for &(land_pct, cont_pct, limit) in &[(40_u32, 75_u32, Some(10_u32)), (70, 40, Some(5))] {
        let p = MapGenParams {
            width: 1000, height: 1000,
            land_ratio_pct: land_pct,
            continent_ratio_pct: cont_pct,
            max_island_count: limit,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed: 42,
        };
        let t = generate_terrain(&p);
        assert_eq!(count_border_touch(1000, &t), 0);
        let total_land = t.iter().filter(|&&v| v == 1).count();
        let act_land_pct = total_land as f64 * 100.0 / t.len() as f64;
        assert!(
            (act_land_pct - land_pct as f64).abs() <= 4.0,
            "1000x1000 land={} cont={} で陸地率乖離: {:.2}%",
            land_pct,
            cont_pct,
            act_land_pct
        );
        let comps = count_components_8(1000, &t);
        let island_cnt = comps.len().saturating_sub(1);
        if let Some(lim) = limit {
            assert!(
                (1..=lim as usize).contains(&island_cnt),
                "1000x1000 limit={} で島数異常: {:?}",
                lim,
                comps
            );
        }
        let act_cont_pct = comps[0] as f64 * 100.0 / total_land as f64;
        assert!(
            (act_cont_pct - cont_pct as f64).abs() <= 4.5,
            "1000x1000 land={} cont={} で大陸割合乖離: {:.2}%",
            land_pct,
            cont_pct,
            act_cont_pct
        );
    }
}

#[test]
fn rectangular_continents_follow_map_aspect_ratio() {
    let seeds = [1, 7, 42, 123, 456, 789, 2024, 12345];
    let mut sum = 0.0;
    for seed in seeds {
        // 島を除き、大陸だけの外接矩形を測る。
        let params = MapGenParams {
            width: 1000,
            height: 500,
            land_ratio_pct: 40,
            continent_ratio_pct: 100,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed,
        };
        let terrain = generate_terrain(&params);
        let (mut left, mut right, mut top, mut bottom) = (params.width, 0, params.height, 0);
        for (i, &cell) in terrain.iter().enumerate() {
            if cell == 1 {
                let (x, y) = (i % params.width, i / params.width);
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
        let ratio = (right - left + 1) as f64 / (bottom - top + 1) as f64;
        sum += ratio;
    }
    let mean = sum / seeds.len() as f64;
    assert!((1.6..=2.4).contains(&mean), "平均縦横比: {mean}");
}

#[test]
fn rectangular_1000x500_map_generates_valid_terrain_and_validates() {
    // 1000x500 が許容サイズとして検証通過し、500x1000 は未対応として拒否されること
    let params = MapGenParams {
        width: 1000,
        height: 500,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: Some(6),
        max_lake_count: Some(2),
        max_lake_area_pct: 5,
        seed: 12345,
    };
    assert!(params.validate().is_ok());
    assert!(limits_for_dimensions(1000, 500).is_some());
    assert!(limits_for_dimensions(500, 1000).is_none());

    assert!(serde_json::from_str::<MapGenParams>(
        r#"{"size":250,"land_ratio_pct":40,"continent_ratio_pct":80,"seed":42}"#,
    ).is_err());

    // 1000x500 地形生成: 長さ・決定論性・陸地割合・外周海チェック
    let t1 = generate_terrain(&params);
    let t2 = generate_terrain(&params);
    assert_eq!(t1.len(), 1000 * 500);
    assert_eq!(t1, t2);
    let regions = crate::board::compute_sea_region_ids(&t1, 1000, 500, |&v| v == 1);
    assert!(regions.iter().all(|&id| id <= 3));
    let land_cnt = t1.iter().filter(|&&v| v == 1).count();
    let components = count_components_8(params.width, &t1);
    let share = components[0] as f64 / land_cnt as f64;
    assert!((0.78..=0.82).contains(&share), "大陸割合: {share}");
    let land_pct = land_cnt as f64 * 100.0 / (1000.0 * 500.0);
    assert!(
        (land_pct - 40.0).abs() <= 2.5,
        "1000x500 陸地割合が目標 40% から乖離: {:.2}%",
        land_pct
    );
    // 外周1pxがすべて海であること
    for x in 0..1000 {
        assert_eq!(t1[x], 0);
        assert_eq!(t1[499 * 1000 + x], 0);
    }
    for y in 0..500 {
        assert_eq!(t1[y * 1000], 0);
        assert_eq!(t1[y * 1000 + 999], 0);
    }
}

#[test]
fn generate_terrain_handles_extreme_seeds_tiny_thin_rects_and_zero_island_limit() {
    for seed in [0u64, MAX_SAFE_SEED, u64::MAX] {
        let params = MapGenParams {
            width: 32,
            height: 24,
            land_ratio_pct: 40,
            continent_ratio_pct: 75,
            max_island_count: Some(4),
            max_lake_count: Some(2),
            max_lake_area_pct: 5,
            seed,
        };
        let t = generate_terrain(&params);
        assert_eq!(t.len(), 32 * 24);
        assert!(t.iter().any(|&v| v == 1));
    }

    for (w, h) in [(3, 3), (4, 4), (5, 5), (6, 6), (3, 100), (100, 3), (10, 500)] {
        let params = MapGenParams {
            width: w,
            height: h,
            land_ratio_pct: 40,
            continent_ratio_pct: 70,
            max_island_count: None,
            max_lake_count: Some(1),
            max_lake_area_pct: 5,
            seed: 42,
        };
        let t = generate_terrain(&params);
        assert_eq!(t.len(), w * h);
        assert!(t.iter().any(|&v| v == 1), "{w}x{h} で陸地が生成されるべき");
    }

    // 未検証の max_island_count: Some(0) でもパニックせず大陸のみ生成されること
    let zero_islands = MapGenParams {
        width: 64,
        height: 48,
        land_ratio_pct: 40,
        continent_ratio_pct: 60,
        max_island_count: Some(0),
        max_lake_count: Some(2),
        max_lake_area_pct: 5,
        seed: 7,
    };
    let t = generate_terrain(&zero_islands);
    assert_eq!(t.len(), 64 * 48);
    assert_eq!(count_components_8(64, &t).len(), 1);
}

fn assert_connected_water(w: usize, cells: Vec<usize>) {
    let mut remaining: std::collections::HashSet<_> = cells.into_iter().collect();
    let mut stack = vec![*remaining.iter().next().unwrap()];
    while let Some(i) = stack.pop() {
        if remaining.remove(&i) {
            stack.extend([i - w, i + w, i - 1, i + 1]);
        }
    }
    assert!(remaining.is_empty());
}

// 右端の外海島は縦一列。最後の1マス以外を移せる。
fn lake_fixture(seed: u64, side: usize, second: bool, channel: bool, donor: usize) -> Vec<usize> {
    let w = 48;
    let mut terrain = vec![0; w * 80];
    let mut owners = vec![0; terrain.len()];
    for y in 2..76 {
        for x in 2..41 {
            let lake = (5..5 + side).contains(&x)
                && ((5..5 + side).contains(&y) || second && (41..41 + side).contains(&y));
            if !lake || channel && x == 15 && y != 12 {
                terrain[y * w + x] = 1;
                owners[y * w + x] = 1;
            }
        }
    }
    for y in 3..3 + donor {
        terrain[y * w + 44] = 1;
        owners[y * w + 44] = 2;
    }
    let before = terrain.clone();
    let regions = crate::board::compute_sea_region_ids(&terrain, w, 80, |&v| v == 1);
    let mut sizes = [0; 4];
    for &id in &regions {
        sizes[id as usize] += 1;
    }
    let land = [0, sizes[0] - donor, donor];
    let area = [0, land[1] + sizes[2] + sizes[3], donor];
    islands::place_lake_islands(
        w,
        &mut terrain,
        &owners,
        &regions,
        &sizes,
        &[false, false, true, second],
        &land,
        &area,
        1,
        &mut StdRng::seed_from_u64(seed),
    );
    let added: Vec<_> = (0..terrain.len())
        .filter(|&i| terrain[i] > before[i])
        .collect();
    assert_eq!(terrain.iter().filter(|&&v| v == 1).count(), sizes[0]);
    assert!(added
        .iter()
        .all(|&i| regions[i] == regions[added[0]] && regions[i] > 1));
    if added.is_empty() {
        assert_eq!(terrain, before);
    }
    if channel {
        assert_eq!(terrain[12 * w + 15], 0);
        assert_connected_water(
            w,
            (0..terrain.len())
                .filter(|&i| regions[i] == 2 && terrain[i] == 0)
                .collect(),
        );
    }
    added
}

#[test]
fn lake_island_location_order_and_shape_vary() {
    use rand::Rng;
    let mut halves = [false; 2];
    let mut lakes = [false; 2];
    let mut shapes = std::collections::HashSet::new();
    let mut sizes = std::collections::HashSet::new();
    for seed in 0..512 {
        let mut rng = StdRng::seed_from_u64(seed);
        if !rng.gen_bool(0.25) {
            continue;
        }
        let cells = lake_fixture(seed, 20, false, false, 40);
        assert!((10..=16).contains(&cells.len()));
        halves[usize::from(cells[0] / 48 >= 15)] = true;
        sizes.insert(cells.len());
        shapes.insert(cells.iter().map(|i| i - cells[0]).collect::<Vec<_>>());
        if rng.gen_bool(0.25) {
            let both = lake_fixture(seed, 20, true, false, 40);
            lakes[usize::from(both[0] / 48 >= 41)] = true;
        }
        if halves == [true; 2] && lakes == [true; 2] && shapes.len() > 7 && sizes.len() > 1 {
            return;
        }
    }
    panic!(
        "配置の偏り: {halves:?}, {lakes:?}, {sizes:?}, {}型",
        shapes.len()
    );
}

#[test]
fn lake_island_size_channel_and_coast_rollback() {
    use rand::Rng;
    let seed = (0..100)
        .find(|&s| StdRng::seed_from_u64(s).gen_bool(0.25))
        .unwrap();
    for (side, range) in [(6, 4..=4), (9, 4..=5), (12, 6..=8), (32, 16..=24)] {
        assert!(range.contains(&lake_fixture(seed, side, false, false, 40).len()));
    }
    assert!(!lake_fixture(seed, 20, false, true, 40).is_empty());
    assert!(lake_fixture(seed, 20, false, false, 4).is_empty());
    assert_eq!(lake_fixture(seed, 20, false, false, 5).len(), 4);
}

#[test]
fn final_lakes_and_islands_respect_their_budgets() {
    let mut saw_island = false;
    let mut saw_empty = false;
    for &(w, h) in ALLOWED_MAP_DIMENSIONS {
        for (seed, pct, limit) in [(1, 1, None), (42, 20, Some(3))] {
            let params = MapGenParams {
                width: w,
                height: h,
                max_lake_area_pct: pct,
                max_lake_count: limit,
                max_island_count: Some(12),
                ..MapGenParams::default_with_seed(seed)
            };
            let t = generate_terrain(&params);
            assert_eq!(t, generate_terrain(&params));
            let water = crate::board::compute_sea_region_ids(&t, w, h, |&v| v == 1);
            let mut bodies = vec![0; t.len()];
            let mut area = vec![0];
            let mut inland = std::collections::HashMap::new();
            for start in 0..t.len() {
                if t[start] == 0 || bodies[start] != 0 {
                    continue;
                }
                let body = area.len();
                area.push(0);
                let mut stack = vec![start];
                bodies[start] = body;
                let mut adjacent = std::collections::BTreeSet::new();
                let mut perimeter = Vec::new();
                while let Some(i) = stack.pop() {
                    area[body] += 1;
                    for &(dx, dy) in DIRS8 {
                        let j = (i as isize + dx + dy * w as isize) as usize;
                        if t[j] == 1 && bodies[j] == 0 {
                            bodies[j] = body;
                            stack.push(j);
                        } else if water[j] != 0 {
                            perimeter.push(j);
                            if dx == 0 || dy == 0 {
                                adjacent.insert(water[j]);
                            }
                        }
                    }
                }
                if !adjacent.contains(&1) {
                    assert_eq!(adjacent.len(), 1);
                    assert!((4..=24).contains(&area[body]));
                    let id = water[start - w];
                    assert!(id > 1 && inland.insert(id, area[body]).is_none());
                    assert!(perimeter.iter().all(|&j| water[j] == id));
                    assert_connected_water(w, perimeter);
                }
            }
            assert!(area.len() - 2 <= 12);
            if w == 1000 {
                let baseline = generate_terrain(&MapGenParams {
                    max_lake_count: Some(0),
                    ..params
                });
                let components = count_components_8(w, &baseline);
                assert_eq!(area.iter().sum::<usize>(), components.iter().sum::<usize>());
                assert_eq!(
                    area.iter().sum::<usize>() - area.iter().max().unwrap(),
                    components[1..].iter().sum::<usize>()
                );
            }
            let mut lakes = std::collections::BTreeMap::new();
            for (i, &id) in water.iter().enumerate() {
                if id > 1 {
                    let (_, n) = lakes.entry(id).or_insert_with(|| (bodies[i - w], 0usize));
                    *n += 1;
                }
            }
            assert!(limit.is_none_or(|n| lakes.len() <= n as usize));
            for (&id, &(body, n)) in &lakes {
                let island = inland.get(&id).copied().unwrap_or(0);
                assert!(island <= (n + island) / 8);
                area[body] += n + island;
                saw_empty |= island == 0 && n >= 36;
            }
            for &(body, n) in lakes.values() {
                assert!(n >= MIN_LAKE_SIZE, "湖サイズ {n} が最小 {MIN_LAKE_SIZE} 未満");
                assert!(n <= area[body] * pct as usize / 100);
            }
            saw_island |= !inland.is_empty();
        }
    }
    assert!(saw_island && saw_empty);
}

#[test]
fn natural_lakes_use_their_own_outer_shore() {
    // 30×20 の外海島に30マスの湖（最小境界値）、20×15 の陸塊に29マスの湖（最小未満）。
    for pct in [1, 5, 20] {
        let mut t = vec![0; 34 * 41];
        let mut owners = vec![0; 34 * 41];
        for y in 2..22 {
            for x in 2..32 {
                if !((10..12).contains(&y) && (9..24).contains(&x)) {
                    t[y * 34 + x] = 1;
                    owners[y * 34 + x] = 2;
                }
            }
        }
        for y in 24..39 {
            for x in 2..22 {
                if !(y == 30 && (4..19).contains(&x)) && !(y == 31 && (4..18).contains(&x)) {
                    t[y * 34 + x] = 1;
                    owners[y * 34 + x] = 1;
                }
            }
        }
        limit_lakes(
            34,
            &mut t,
            &owners,
            usize::MAX,
            pct,
            None,
            &mut StdRng::seed_from_u64(1),
        );
        // 面積600の島に30マスの湖: 5%以上で残る。
        assert_eq!(t[10 * 34 + 10], u8::from(pct < 5));
        // 面積300の陸塊に29マスの湖: 最小30マス未満のため20%でも埋まる。
        assert_eq!(t[30 * 34 + 5], 1);
        assert_eq!(count_components_8(34, &t), [570, 271]);
    }
}

#[test]
fn prune_non_outer_sea_islands_removes_island_enclosed_in_another_island_lake() {
    // 11x11 盤面: 外周は海、x/y=2..=8 にリング状の島(owner=2)、中央(5,5)に湖中島(owner=3)
    let (w, h) = (11usize, 11usize);
    let mut terrain = vec![0u8; w * h];
    let mut owner = vec![0u16; w * h];
    for y in 2..=8 {
        for x in 2..=8 {
            if x == 2 || x == 8 || y == 2 || y == 8 {
                let idx = y * w + x;
                terrain[idx] = 1;
                owner[idx] = 2;
            }
        }
    }
    let lake_island = 5 * w + 5;
    terrain[lake_island] = 1;
    owner[lake_island] = 3;

    super::islands::prune_non_outer_sea_islands(w, h, &mut terrain, &mut owner);

    assert_eq!(terrain[lake_island], 0, "島内湖に孤立した島(owner=3)は海へ戻されるべき");
    assert_eq!(owner[lake_island], 0);
    assert_eq!(terrain[2 * w + 2], 1, "外海に接する島(owner=2)は維持されるべき");
    assert_eq!(owner[2 * w + 2], 2);
}

#[test]
fn standard_lake_distribution() {
    let mut counts = Vec::new();
    let mut large = Vec::new();
    for seed in 1..=21 {
        let params = MapGenParams {
            land_ratio_pct: 40,
            continent_ratio_pct: 80,
            max_island_count: None,
            max_lake_count: None,
            ..MapGenParams::default_with_seed(seed)
        };
        let t = generate_terrain(&params);
        let ids = crate::board::compute_sea_region_ids(&t, 250, 250, |&v| v == 1);
        let mut sizes = std::collections::BTreeMap::new();
        for id in ids.into_iter().filter(|&id| id > 1) {
            *sizes.entry(id).or_insert(0) += 1;
        }
        counts.push(sizes.len());
        // 湖中島の配置候補になり得る36マス以上の湖数（place_lake_islands の下限に一致）
        large.push(sizes.values().filter(|&&n| n >= 36).count());
    }
    counts.sort();
    large.sort();
    println!("counts={counts:?} large(>=36)={large:?}");
    assert!(counts[10] >= 6 && large[10] >= 3);
}

fn check_lake_compensation(w: usize, original: &[u8], limit: usize, expected: &[usize]) {
    let land = original.iter().filter(|&&v| v == 1).count();
    let generate = || {
        let mut t = original.to_vec();
        limit_lakes(
            w,
            &mut t,
            &[],
            limit,
            5,
            None,
            &mut StdRng::seed_from_u64(42),
        );
        t
    };
    let t = generate();
    assert_eq!(t, generate());
    assert_eq!(count_components_8(w, &t), [land]);
    let ids = crate::board::compute_sea_region_ids(&t, w, t.len() / w, |&v| v == 1);
    let mut sizes = vec![0; *ids.iter().max().unwrap() as usize + 1];
    for id in ids {
        sizes[id as usize] += 1;
    }
    let lakes = &sizes[2..];
    assert_eq!(lakes, expected);
    assert!(lakes.len() <= limit);
    let area = land + lakes.iter().sum::<usize>();
    assert!(lakes.iter().all(|&n| n <= area * 5 / 100));
}

#[test]
fn lake_compensation_reuses_slot_after_shore_shrinks() {
    let mut t = vec![0; 34 * 22];
    for y in 1..=20 {
        t[y * 34 + 1..=y * 34 + 32].fill(1);
    }
    // 32×20=640 の陸塊に湖32マスと湖30マス（land=578）。
    // limit=1 で32マスは area=610 の5%=30を超えて埋まり、繰り上がった30マスは area=608 の5%=30で残る。
    for y in 5..=6 {
        t[y * 34 + 5..=y * 34 + 20].fill(0);
    }
    for y in 13..=14 {
        t[y * 34 + 5..=y * 34 + 19].fill(0);
    }
    check_lake_compensation(34, &t, 1, &[30]);
}

#[test]
fn lake_compensation_retries_when_ring_blocks_coast() {
    let mut t = vec![0; 102 * 102];
    for y in 1..=100 {
        for x in 1..=100 {
            let ring = (2..=99).contains(&x)
                && (2..=99).contains(&y)
                && (x == 2 || x == 99 || y == 2 || y == 99)
                && (x, y) != (50, 2);
            let center = (40..63).contains(&x) && (40..63).contains(&y);
            t[y * 102 + x] = u8::from(!ring && !center);
        }
    }
    assert_eq!(count_components_8(102, &t), [10000 - 387 - 529]);
    check_lake_compensation(102, &t, usize::MAX, &[]);
    check_lake_compensation(102, &t, 0, &[]);
}

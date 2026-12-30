use super::*;
use super::candidates::{
    compute_adjacent_tier_and_count, overseas_scan_offset, pick_best_enclave_candidate,
    pick_best_overseas_enemy_candidate, FactionCandidates, AdjacentAttempts,
};
use super::sim_context::{
    get_or_build_own_port_seas, maybe_apply_auto_paint_attack_discount, AutoPaintUser, SimCaches, SimConfig, SimWorld,
    UserTurnState,
};

#[cfg(test)]
thread_local! {
    static COLOR_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct TargetedScanResult {
    adj_expand: FactionCandidates,
    enclave_expand: Vec<(usize, usize)>,
    overseas_enemy_expand: Vec<(usize, usize)>,
    target_reinforce: Vec<(usize, usize)>,
    target_recolor: Vec<(usize, usize, u8)>,
    seen_target: HashSet<(usize, usize)>,
    desired_color_map: HashMap<(usize, usize), u8>,
}

/// 範囲モード（`AutoPaintMode::Targeted`）の1ユーザー分シミュレーションを実行する
#[allow(clippy::too_many_arguments)]
pub(super) fn run_targeted_mode_for_user(
    cfg: &SimConfig,
    world: &mut SimWorld,
    caches: &mut SimCaches,
    user: &AutoPaintUser,
    user_reinforce_limit: u8,
    targeted_divisor: usize,
    total_targeted_scanned_cells: &mut usize,
    shared_candidates: Option<&mut FactionCandidates>,
    turn: &mut UserTurnState,
    rng: &mut impl Rng,
) {
    // 指定された矩形範囲・個別マスのみを対象に、拡張・重ね塗り・AP0色合わせを行う
    let zero_ap_recolor_only = user.recolor_only();
    let mut scan = scan_targeted_cells(
        cfg,
        world,
        user,
        user_reinforce_limit,
        zero_ap_recolor_only,
        targeted_divisor,
        total_targeted_scanned_cells,
    );

    if cfg.is_tick_budget_exceeded() { return; }
    if zero_ap_recolor_only {
        run_targeted_recolor(cfg, world, user, scan.target_recolor, turn);
        return;
    }
    run_targeted_expand(
        cfg,
        world,
        caches,
        user,
        user_reinforce_limit,
        &mut scan,
        shared_candidates,
        turn,
        rng,
    );

    if cfg.is_tick_budget_exceeded() { return; }
    run_targeted_reinforce(
        cfg,
        world,
        user,
        user_reinforce_limit,
        &mut scan.target_reinforce,
        &scan.desired_color_map,
        turn,
        rng,
    );

    run_targeted_recolor(cfg, world, user, scan.target_recolor, turn);
}

/// 指定範囲（個別マス・逆順矩形）を公平配分＆ラウンドロビンで走査し、候補カテゴリ別に分類する
#[allow(clippy::too_many_arguments)]
fn scan_targeted_cells(
    cfg: &SimConfig,
    world: &mut SimWorld,
    user: &AutoPaintUser,
    user_reinforce_limit: u8,
    zero_ap_recolor_only: bool,
    targeted_divisor: usize,
    total_targeted_scanned_cells: &mut usize,
) -> TargetedScanResult {
    let w = world.board.width;
    let h = world.board.height;
    let rem_total =
        MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS.saturating_sub(*total_targeted_scanned_cells);
    let fair_share = rem_total / targeted_divisor;
    let base_user_scan_limit = MAX_AUTO_PAINT_TOTAL_CELLS + MAX_AUTO_PAINT_CELLS;
    let user_scan_limit = base_user_scan_limit.min(fair_share);
    let mut adj_expand = FactionCandidates::default();
    let mut enclave_expand: Vec<(usize, usize)> = Vec::new();
    let mut overseas_enemy_expand: Vec<(usize, usize)> = Vec::new();
    let mut target_reinforce: Vec<(usize, usize)> = Vec::new();
    let mut target_recolor: Vec<(usize, usize, u8)> = Vec::new();
    // 色合わせでは地形トポロジーと領土索引の遅延構築を起こさない。
    let has_sea_in_map = !zero_ap_recolor_only && world.board.get_or_build_terrain_topology().has_sea;
    let has_own_territory = !zero_ap_recolor_only && world.board.has_any_territory_cell(user.fid);

    let mut seen_target: HashSet<(usize, usize)> = HashSet::new();
    let mut desired_color_map: HashMap<(usize, usize), u8> = HashMap::new();

    let board = &world.board;
    let is_core_connected = &world.is_core_connected;
    let core_proximity = &world.core_proximity_by_faction;

    let mut classify_cell = |x: usize, y: usize, desired_color: Option<u8>| -> bool {
        let c = board.cells[board.idx(x, y)];
        if !c.is_land() {
            return false;
        }
        if zero_ap_recolor_only {
            if c.faction_id == user.fid && user.can_recolor {
                if let Some(dc) = desired_color {
                    if c.color_id != dc {
                        target_recolor.push((x, y, dc));
                        return target_recolor.len() >= MAX_AUTO_RECOLOR_PER_TICK;
                    }
                }
            }
            return false;
        }
        if let Some(dc) = desired_color {
            if user.can_recolor {
                desired_color_map.insert((x, y), dc);
            }
        }
        if c.faction_id == user.fid {
            if c.layers < user_reinforce_limit {
                target_reinforce.push((x, y));
            }
            // 重ね塗りフェーズで一部が先に色変更されても上限200枠を使い切れるよう余裕を持たせて収集する
            if user.can_recolor && target_recolor.len() < MAX_AUTO_RECOLOR_PER_TICK * 2 {
                if let Some(dc) = desired_color {
                    if c.color_id != dc {
                        target_recolor.push((x, y, dc));
                    }
                }
            }
            return false;
        }
        if c.faction_id != 0 && !cfg.wars.contains(&war_pair(user.fid, c.faction_id)) {
            return false;
        }
        if let Some((tier, adj)) = compute_adjacent_tier_and_count(
            board,
            is_core_connected,
            x,
            y,
            user.fid,
            &cfg.cost_cfg,
            core_proximity,
        ) {
            adj_expand.upsert((x, y), c.faction_id, tier, adj);
        } else if c.faction_id == 0 {
            // 飛び地空き地は領土0勢力の最初の1マス目例外、または自勢力の中核連結港と同じ海域の沿岸のみ許可
            if !has_own_territory
                || (has_sea_in_map && crate::board::is_cell_coastal_4(&board.cells, w, h, x, y))
            {
                enclave_expand.push((x, y));
            }
        } else if has_sea_in_map && crate::board::is_cell_coastal_4(&board.cells, w, h, x, y) {
            // 同一海域の沿岸同士であれば海越え飛び地奪取の候補にする
            overseas_enemy_expand.push((x, y));
        }
        false
    };

    // 最前面優先（個別マス > 後の矩形 > 前の矩形）と色指定を保ちつつ、範囲打ち切り時はラウンド単位で開始位置を巡回する
    let scan_budget = user_scan_limit.min(
        MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS.saturating_sub(*total_targeted_scanned_cells),
    );
    let mut scanned_user_cells: usize = 0;
    let mut recolor_limit_reached = false;
    let cells_len = user.targets.cells.len();

    let mut cell_color_overrides: HashMap<(usize, usize), Option<u8>> = HashMap::new();
    let use_color = user.can_recolor && user.targets.has_any_custom_color();
    if use_color && !user.targets.cells.is_empty() {
        cell_color_overrides.reserve(cells_len);
        for c in &user.targets.cells {
            if cfg.is_tick_budget_exceeded() { break; }
            let x = c.x as usize;
            let y = c.y as usize;
            if x < w && y < h {
                cell_color_overrides.insert((x, y), c.color_id);
            }
        }
    }

    let mut norm_rects: Vec<(usize, usize, usize, usize, Option<u8>, usize)> =
        Vec::with_capacity(user.targets.rects.len());
    let mut total_rect_cells: usize = 0;
    for rect in user.targets.rects.iter().rev() {
        if cfg.is_tick_budget_exceeded() { break; }
        if w == 0 || h == 0 {
            break;
        }
        let (rx1, rx2) = if rect.x1 <= rect.x2 {
            (rect.x1 as usize, rect.x2 as usize)
        } else {
            (rect.x2 as usize, rect.x1 as usize)
        };
        let (ry1, ry2) = if rect.y1 <= rect.y2 {
            (rect.y1 as usize, rect.y2 as usize)
        } else {
            (rect.y2 as usize, rect.y1 as usize)
        };
        if rx1 >= w || ry1 >= h {
            continue;
        }
        let ex2 = rx2.min(w - 1);
        let ey2 = ry2.min(h - 1);
        let area = (ex2 - rx1 + 1).saturating_mul(ey2 - ry1 + 1);
        total_rect_cells = total_rect_cells.saturating_add(area);
        norm_rects.push((rx1, ry1, ex2, ey2, rect.color_id, area));
    }

    let cell_budget = if total_rect_cells == 0 {
        scan_budget
    } else {
        cells_len.min((scan_budget / 2).max(1))
    };
    if cells_len > 0 && cell_budget > 0 {
        let cell_offset = if cells_len <= cell_budget || cfg.scan_round == 0 {
            0
        } else {
            ((cfg.scan_round as u128).saturating_mul(cell_budget as u128) % (cells_len as u128))
                as usize
        };
        let cell_steps = cells_len.min(cell_budget);
        for step in 0..cell_steps {
            if cfg.is_tick_budget_exceeded() { break; }
            if scanned_user_cells >= user_scan_limit
                || *total_targeted_scanned_cells >= MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS
                || recolor_limit_reached
            {
                break;
            }
            let rev_idx = (cell_offset + step) % cells_len;
            let c = &user.targets.cells[cells_len - 1 - rev_idx];
            let x = c.x as usize;
            let y = c.y as usize;
            if x >= w || y >= h {
                continue;
            }
            scanned_user_cells += 1;
            *total_targeted_scanned_cells += 1;
            if seen_target.insert((x, y)) {
                let eff_color = if !use_color { None } else { cell_color_overrides
                    .get(&(x, y))
                    .copied()
                    .unwrap_or(c.color_id) };
                recolor_limit_reached = classify_cell(x, y, eff_color);
            }
        }
    }

    let rect_budget = user_scan_limit.saturating_sub(scanned_user_cells).min(
        MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS.saturating_sub(*total_targeted_scanned_cells),
    );
    if total_rect_cells > 0 && rect_budget > 0 && !recolor_limit_reached {
        let rect_offset = if total_rect_cells <= rect_budget || cfg.scan_round == 0 {
            0
        } else {
            ((cfg.scan_round as u128).saturating_mul(rect_budget as u128)
                % (total_rect_cells as u128)) as usize
        };
        // rect_offset == 0 かつ個別セルを完走済みなら seen_target 初挿入時点で最前面矩形かつ上書きなしが保証される
        let multi_layer_color_check = (rect_offset > 0 && norm_rects.len() > 1)
            || (cells_len > cell_budget && !cell_color_overrides.is_empty());
        for &(range_start, range_end) in &[(rect_offset, total_rect_cells), (0, rect_offset)] {
            if range_start >= range_end
                || scanned_user_cells >= user_scan_limit
                || *total_targeted_scanned_cells >= MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS
                || recolor_limit_reached
            {
                break;
            }
            let mut cur_base = 0usize;
            for &(rx1, ry1, ex2, _ey2, rect_color_id, area) in &norm_rects {
                if cfg.is_tick_budget_exceeded() { break; }
                if scanned_user_cells >= user_scan_limit
                    || *total_targeted_scanned_cells >= MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS
                    || recolor_limit_reached
                {
                    break;
                }
                let rect_end = cur_base + area;
                if rect_end <= range_start {
                    cur_base = rect_end;
                    continue;
                }
                if cur_base >= range_end {
                    break;
                }
                let local_start = range_start.saturating_sub(cur_base);
                let local_end = (range_end - cur_base).min(area);
                let w = ex2 - rx1 + 1;
                let mut x = rx1 + (local_start % w);
                let mut y = ry1 + (local_start / w);
                for _ in local_start..local_end {
                    if cfg.is_tick_budget_exceeded() { break; }
                    if scanned_user_cells >= user_scan_limit
                        || *total_targeted_scanned_cells >= MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS
                        || recolor_limit_reached
                    {
                        break;
                    }
                    scanned_user_cells += 1;
                    *total_targeted_scanned_cells += 1;
                    if seen_target.insert((x, y)) {
                        let eff_color = if !use_color {
                            None
                        } else if !multi_layer_color_check {
                            rect_color_id
                        } else if let Some(&c_ovr) = cell_color_overrides.get(&(x, y)) {
                            c_ovr
                        } else {
                            let mut found_c = rect_color_id;
                            for &(prx1, pry1, pex2, pey2, pcid, _) in &norm_rects {
                                if cfg.is_tick_budget_exceeded() { break; }
                                #[cfg(test)]
                                COLOR_CHECKS.set(COLOR_CHECKS.get()+1);
                                if x >= prx1 && x <= pex2 && y >= pry1 && y <= pey2 {
                                    found_c = pcid;
                                    break;
                                }
                            }
                            found_c
                        };
                        recolor_limit_reached = classify_cell(x, y, eff_color);
                    }
                    x += 1;
                    if x > ex2 {
                        x = rx1;
                        y += 1;
                    }
                }
                cur_base = rect_end;
            }
        }
    }

    let offset = overseas_scan_offset(overseas_enemy_expand.len(), cfg.scan_round);
    overseas_enemy_expand.rotate_left(offset);
    TargetedScanResult {
        adj_expand,
        enclave_expand,
        overseas_enemy_expand,
        target_reinforce,
        target_recolor,
        seen_target,
        desired_color_map,
    }
}

/// 指定範囲内の拡張（隣接 → 空き地飛び地 → 海越え敵沿岸の3段フォールバック）を実行する
#[allow(clippy::too_many_arguments)]
fn run_targeted_expand(
    cfg: &SimConfig,
    world: &mut SimWorld,
    caches: &mut SimCaches,
    user: &AutoPaintUser,
    user_reinforce_limit: u8,
    scan: &mut TargetedScanResult,
    mut shared_candidates: Option<&mut FactionCandidates>,
    turn: &mut UserTurnState,
    rng: &mut impl Rng,
) {
    let w = world.board.width;
    let h = world.board.height;
    let mut tried_adj_expand: HashSet<(usize, usize)> = HashSet::new();
    let mut tried_enclave_expand: HashSet<(usize, usize)> = HashSet::new();
    let mut tried_overseas_enemy_expand: HashSet<(usize, usize)> = HashSet::new();
    let mut deferred_adj_expand: Vec<(usize, usize)> = Vec::new();
    let mut deferred_enclave_expand: Vec<(usize, usize)> = Vec::new();
    let mut deferred_overseas_enemy_expand: Vec<(usize, usize)> = Vec::new();
    let mut adj_attempts = AdjacentAttempts::default();
    let mut enclave_attempts = 0usize;
    // 無補給の沿岸は費用保留と分離し、中核連結した港が面する海域だけ再開する。
    let mut waiting_by_sea: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
    let mut waiting = HashSet::new();
    let mut enclave_blocked = false;
    let mut overseas_enemy_attempts = 0usize;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TargetedExpandSource {
        Adj,
        Enclave,
        OverseasEnemy,
    }

    while {
        let step_min_adj_cost = turn.attack_discount_state.min_adj_cost(
            false,
            cfg.cost_cfg.claim_cost as i64,
            cfg.min_enemy_normal_raw,
            cfg.max_normal_discount_pct,
            cfg.min_enemy_core_raw,
        );
        turn.budget >= step_min_adj_cost && turn.remaining_ap >= step_min_adj_cost
    } {
        if cfg.is_tick_budget_exceeded() {
            break;
        }
        let claim_cost_i64 = cfg.cost_cfg.claim_cost as i64;
        let enemy_only = turn.budget < claim_cost_i64 || turn.remaining_ap < claim_cost_i64;
        // 隣接候補 → 空き地飛び地 → 海越え敵沿岸 の順にフォールバックする
        let mut full_enclave_scan = false;
        let mut picked_candidate: Option<(usize, usize, TargetedExpandSource)> = None;
        if adj_attempts.available() {
            let adj_popped = if enemy_only {
                scan.adj_expand
                    .pop_weighted_invade(None, adj_attempts.tier_order(), true, rng)
            } else {
                let prefer_tier0_neutral = world.prefer_tier0_neutral(cfg, user.fid_i64);
                scan.adj_expand
                    .pop_weighted_default(prefer_tier0_neutral, adj_attempts.tier_order(), true, rng)
            };
            if let Some(((x, y), _tier, _adj)) = adj_popped {
                picked_candidate = Some((x, y, TargetedExpandSource::Adj));
            }
        }
        if picked_candidate.is_none()
            && !enemy_only
            && !enclave_blocked
            && !scan.enclave_expand.is_empty()
            && enclave_attempts < 500
            && turn.budget >= cfg.min_enclave_cost
            && turn.remaining_ap >= cfg.min_enclave_cost
        {
            full_enclave_scan = scan.enclave_expand.len() <= super::candidates::ENCLAVE_FULL_SCAN_LIMIT;
            if let Some((x, y)) = pick_best_enclave_candidate(
                &world.board,
                user.fid,
                &cfg.cost_cfg,
                &mut scan.enclave_expand,
                &scan.adj_expand,
                &tried_adj_expand,
                &tried_enclave_expand,
                cfg.sim_started,
                rng,
            ) {
                picked_candidate = Some((x, y, TargetedExpandSource::Enclave));
            }
        }
        if picked_candidate.is_none()
            && !scan.overseas_enemy_expand.is_empty()
            && overseas_enemy_attempts < 500
        {
            let owned_list = world
                .owned_cells_by_faction
                .get(&user.fid)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let fid_rev = caches
                .faction_ownership_rev
                .get(&user.fid)
                .copied()
                .unwrap_or(0);
            let board_ref = &world.board;
            let faction_port_rev = &caches.faction_port_rev;
            let extinct_rev = caches.extinct_rev;
            let port_seas_cache = &mut caches.port_seas_cache;
            let overseas_port_cache = &mut caches.overseas_port_cache;
            if !overseas_port_cache.prepare_allies(board_ref, user.fid, &world.owned_cells_by_faction, &caches.faction_ownership_rev, cfg.sim_started) { break; }
            let desired_color_map = &scan.desired_color_map;
            let discount_state = turn.attack_discount_state;
            if let Some((x, y)) = pick_best_overseas_enemy_candidate(
                board_ref,
                overseas_port_cache,
                owned_list,
                user.fid,
                fid_rev,
                &cfg.wars,
                &mut scan.overseas_enemy_expand,
                &scan.adj_expand,
                &tried_adj_expand,
                &tried_overseas_enemy_expand,
                turn.budget.min(turn.remaining_ap),
                &cfg.cost_cfg,
                cfg.max_normal_discount_pct,
                discount_state,
                cfg.sim_started,
                |cx, cy| {
                    let pc = desired_color_map
                        .get(&(cx, cy))
                        .copied()
                        .unwrap_or(user.color_id);
                    let Ok(mut ev) = board_ref.evaluate_action_with_all(
                        cx,
                        cy,
                        user.fid,
                        ActionMode::Paint,
                        pc,
                        &cfg.cost_cfg,
                        &cfg.rules_cfg,
                    ) else {
                        return None;
                    };
                    if ev.target_faction == user.fid
                        || ev.target_faction == 0
                        || !cfg.wars.contains(&war_pair(user.fid, ev.target_faction))
                    {
                        return None;
                    }
                    if cfg.is_tick_budget_exceeded() { return None; }
                    if discount_state.minimum_capture_cost(&ev, cfg.max_normal_discount_pct)
                        > turn.budget.min(turn.remaining_ap)
                    {
                        return None;
                    }
                    let _ = maybe_apply_auto_paint_attack_discount(
                        board_ref,
                        cx,
                        cy,
                        user.fid,
                        &cfg.war_adj_by_faction,
                        faction_port_rev,
                        extinct_rev,
                        port_seas_cache,
                        &cfg.cost_cfg,
                        &cfg.rules_cfg,
                        discount_state,
                        &mut ev,
                    );
                    Some(ev.cost as i64)
                },
                rng,
            ) {
                picked_candidate = Some((x, y, TargetedExpandSource::OverseasEnemy));
            }
        }
        if cfg.is_tick_budget_exceeded() { break; }
        let Some((tx, ty, expand_source)) = picked_candidate else {
            break;
        };

        // 非隣接候補が先に隣接昇格していた場合や試行済み候補はスキップ
        match expand_source {
            TargetedExpandSource::Adj => {
                if tried_adj_expand.contains(&(tx, ty)) {
                    continue;
                }
                adj_attempts.begin();
            }
            TargetedExpandSource::Enclave => {
                if scan.adj_expand.contains(&(tx, ty))
                    || tried_adj_expand.contains(&(tx, ty))
                    || tried_enclave_expand.contains(&(tx, ty))
                {
                    continue;
                }
                enclave_attempts += 1;
            }
            TargetedExpandSource::OverseasEnemy => {
                if scan.adj_expand.contains(&(tx, ty))
                    || tried_adj_expand.contains(&(tx, ty))
                    || tried_overseas_enemy_expand.contains(&(tx, ty))
                {
                    continue;
                }
                overseas_enemy_attempts += 1;
            }
        }

        let paint_color = scan
            .desired_color_map
            .get(&(tx, ty))
            .copied()
            .unwrap_or(user.color_id);
        let own_port_seas = (expand_source == TargetedExpandSource::Enclave).then(|| {
            get_or_build_own_port_seas(
                &world.board,
                user.fid,
                &caches.faction_port_rev,
                caches.extinct_rev,
                &mut caches.port_seas_cache,
            )
        });
        let evaluation = world.board.evaluate_action_with_all_and_ports(
            tx,
            ty,
            user.fid,
            ActionMode::Paint,
            paint_color,
            &cfg.cost_cfg,
            &cfg.rules_cfg,
            own_port_seas.as_deref(),
        );
        let Ok(mut eval) = evaluation else {
            if expand_source == TargetedExpandSource::Enclave
                && matches!(evaluation, Err(crate::board::ActionError::NeutralRequiresAdjacencyOrSupply))
                && waiting.insert((tx, ty))
            {
                let topo = world.board.get_or_build_terrain_topology();
                crate::board::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, tx, ty, |sid| {
                    waiting_by_sea.entry(sid).or_default().push((tx, ty));
                });
            }
            continue;
        };
        if eval.target_faction == user.fid {
            continue;
        }
        if eval.target_faction != 0 && !cfg.wars.contains(&war_pair(user.fid, eval.target_faction))
        {
            continue;
        }
        if cfg.is_tick_budget_exceeded() { break; }
        let (pending_discount_state, was_encircled_non_core) =
            maybe_apply_auto_paint_attack_discount(
                &world.board,
                tx,
                ty,
                user.fid,
                &cfg.war_adj_by_faction,
                &caches.faction_port_rev,
                caches.extinct_rev,
                &mut caches.port_seas_cache,
                &cfg.cost_cfg,
                &cfg.rules_cfg,
                turn.attack_discount_state,
                &mut eval,
            );
        if cfg.is_tick_budget_exceeded() { break; }
        let cost_i64 = eval.cost as i64;
        if cost_i64 > turn.budget || cost_i64 > turn.remaining_ap {
            match expand_source {
                TargetedExpandSource::OverseasEnemy => {
                    if tried_overseas_enemy_expand.insert((tx, ty)) {
                        deferred_overseas_enemy_expand.push((tx, ty));
                    }
                }
                TargetedExpandSource::Enclave => {
                    // 全件の最短距離が払えなければ、中核追加か候補追加まで残りも払えない。
                    enclave_blocked = full_enclave_scan && eval.target_faction == 0;
                    if tried_enclave_expand.insert((tx, ty)) {
                        deferred_enclave_expand.push((tx, ty));
                    }
                }
                TargetedExpandSource::Adj => {
                    if tried_adj_expand.insert((tx, ty)) {
                        deferred_adj_expand.push((tx, ty));
                    }
                }
            }
            continue;
        }

        if let Some(cands) = shared_candidates.as_deref_mut() {
            cands.remove(&(tx, ty));
        }

        let Some(outcome) = world.commit_acquisition(
            cfg,
            caches,
            user,
            tx,
            ty,
            paint_color,
            eval,
            pending_discount_state,
            was_encircled_non_core,
            turn,
        ) else {
            continue;
        };
        match expand_source {
            TargetedExpandSource::Adj => {
                adj_attempts.succeed();
            }
            TargetedExpandSource::Enclave => {
                enclave_attempts = enclave_attempts.saturating_sub(1);
            }
            TargetedExpandSource::OverseasEnemy => {
                overseas_enemy_attempts = overseas_enemy_attempts.saturating_sub(1);
            }
        }

        if let Some((extinct_fid, cleared_coords)) = outcome.extinct_ev {
            scan.adj_expand.remove_enemy_faction(extinct_fid);
            if let Some(cands) = shared_candidates.as_deref_mut() {
                cands.remove_enemy_faction(extinct_fid);
            }
            let mut invalidated_adj = false;
            let mut invalidated_enclave = false;
            let mut invalidated_overseas = false;
            for &(ux, uy) in &cleared_coords {
                // 敵滅亡で所有者・費用が変わった候補のみ試行済み・保留判定を失効させて再評価する
                if tried_adj_expand.remove(&(ux, uy)) {
                    invalidated_adj = true;
                }
                if tried_enclave_expand.remove(&(ux, uy)) {
                    invalidated_enclave = true;
                }
                if tried_overseas_enemy_expand.remove(&(ux, uy)) {
                    invalidated_overseas = true;
                }
                let adjacent_tier = compute_adjacent_tier_and_count(
                    &world.board,
                    &world.is_core_connected,
                    ux,
                    uy,
                    user.fid,
                    &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                );
                if scan.seen_target.contains(&(ux, uy)) {
                    if let Some((actual_tier, actual_adj)) = adjacent_tier {
                        scan.adj_expand
                            .upsert((ux, uy), 0, actual_tier, actual_adj);
                    } else if !scan.adj_expand.contains(&(ux, uy)) {
                        enclave_blocked = false;
                        scan.enclave_expand.push((ux, uy));
                    }
                }
                if let Some(cands) = shared_candidates.as_deref_mut() {
                    if let Some((actual_tier, actual_adj)) = adjacent_tier {
                        cands.upsert((ux, uy), 0, actual_tier, actual_adj);
                    }
                }
            }
            if invalidated_adj {
                deferred_adj_expand.retain(|pos| tried_adj_expand.contains(pos));
            }
            if invalidated_enclave {
                deferred_enclave_expand.retain(|pos| tried_enclave_expand.contains(pos));
            }
            if invalidated_overseas {
                deferred_overseas_enemy_expand
                    .retain(|pos| tried_overseas_enemy_expand.contains(pos));
            }
            turn.extinct_cleared_events
                .push((extinct_fid, cleared_coords));
        }

        if outcome.next_cell.faction_id == user.fid && outcome.next_cell.layers < user_reinforce_limit {
            scan.target_reinforce.push((tx, ty));
        }

        // 獲得・即中核化・中核連結昇格マスの8近傍をチェックし、指定内の未獲得マスを最新の (Tier, 隣接数) で登録・全体共有候補も更新
        for (sx, sy) in outcome.propagate_sources {
            if !waiting.is_empty() && world.is_core_connected[world.board.idx(sx, sy)] {
                let topo = world.board.get_or_build_terrain_topology();
                crate::board::for_each_adjacent_sea_region(&topo.sea_region_id, w, h, sx, sy, |sid| {
                    if let Some(positions) = waiting_by_sea.remove(&sid) {
                        for pos in positions {
                            if waiting.remove(&pos) && world.board.cells[world.board.idx(pos.0, pos.1)].faction_id == 0 {
                                scan.enclave_expand.push(pos);
                                enclave_blocked = false;
                            }
                        }
                    }
                });
            }
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = sx as isize + dx;
                let ny = sy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let ux = nx as usize;
                    let uy = ny as usize;
                    let nc = world.board.cells[world.board.idx(ux, uy)];
                    if nc.is_land()
                        && nc.faction_id != user.fid
                        && (nc.faction_id == 0
                            || cfg.wars.contains(&war_pair(user.fid, nc.faction_id)))
                    {
                        if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                            &world.board,
                            &world.is_core_connected,
                            ux,
                            uy,
                            user.fid,
                            &cfg.cost_cfg,
                            &world.core_proximity_by_faction,
                        ) {
                            let can_add_target = scan.seen_target.contains(&(ux, uy))
                                && !tried_adj_expand.contains(&(ux, uy));
                            if can_add_target {
                                let prev = scan.adj_expand.upsert(
                                    (ux, uy),
                                    nc.faction_id,
                                    actual_tier,
                                    actual_adj,
                                );
                                // 予算・AP不足だった非隣接候補が初めて隣接化したときのみ再評価を許可する
                                if prev.is_none() {
                                    tried_enclave_expand.remove(&(ux, uy));
                                }
                            }
                            if let Some(cands) = shared_candidates.as_deref_mut() {
                                let is_support_only =
                                    super::candidates::is_support_only_enemy_candidate(
                                        &world.board,
                                        ux,
                                        uy,
                                        user.fid,
                                        nc.faction_id,
                                    );
                                cands.upsert_classified(
                                    (ux, uy),
                                    nc.faction_id,
                                    actual_tier,
                                    actual_adj,
                                    is_support_only,
                                );
                            }
                        }
                    }
                }
            }
        }
        if outcome.newly_cored {
            enclave_blocked = false;
            if !deferred_adj_expand.is_empty() {
                scan.adj_expand.restore_deferred(
                    &world.board,
                    &world.is_core_connected,
                    user.fid,
                    &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                    &cfg.wars,
                    std::mem::take(&mut deferred_adj_expand),
                );
                tried_adj_expand.clear();
            }
            if !deferred_enclave_expand.is_empty() {
                scan.enclave_expand.append(&mut deferred_enclave_expand);
                tried_enclave_expand.clear();
            }
            if !deferred_overseas_enemy_expand.is_empty() {
                scan.overseas_enemy_expand
                    .append(&mut deferred_overseas_enemy_expand);
                tried_overseas_enemy_expand.clear();
            }
        }
    }
}

fn reinforce_supply(board: &Board, x: usize, y: usize, fid: u16,
    ports: &mut HashMap<u16, HashSet<(u16, u32)>>,
    known: &mut HashMap<usize, bool>, visited: &mut HashSet<usize>,
    mut expired: impl FnMut() -> bool,
) -> Option<bool> {
    let i = board.idx(x, y);
    let c = board.cells[i];
    if fid == 0 || !c.is_land() || c.faction_id != fid { return Some(false); }
    if let Some(&v) = known.get(&i) { return Some(v); }
    if board.local_core_supply(x, y, fid) { return Some(true); }
    visited.clear();
    let supplied = board.search_supply(i, fid, None, None, ports, visited, |j| {
        if expired() { Err(()) } else if board.cells[j].faction_id == fid {
            Ok(known.get(&j).copied())
        } else { Ok(None) }
    }).ok()?;
    for j in visited.drain() {
        if expired() { return None; }
        if board.cells[j].faction_id == fid {
            known.insert(j, supplied);
        }
    }
    Some(supplied)
}

#[test]
fn targeted_reinforce_turn_keeps_ap_and_rechecks_new_supply() {
    use super::simulate::connectivity_scheduling_tests::{make_user, make_world_and_cfg};
    let mut terrain = vec![1;500000];
    terrain[1000..2000].fill(0);
    let mut board = Board::from_terrain(1000,500,&terrain);
    for y in 2..102 {
        for x in 0..100 {
            let c = &mut board.cells[y*1000+x];
            c.faction_id = 1;
            c.layers = 1;
            c.color_id = 1;
            board.mark_chunk_dirty(x,y);
        }
    }
    for (x,y,fid) in [(101,101,1),(100,2,2),(40,0,3)] {
        let c = &mut board.cells[y*1000+x];
        c.faction_id = fid;
        c.layers = 1;
        c.set_core(true);
        board.mark_chunk_dirty(x,y);
    }
    let (mut cfg,mut world,_) = make_world_and_cfg(board,[1].into(),[1,2,3].into(),[(1,2)].into(),HashMap::new());
    let mut user = make_user(1,1,AutoPaintMode::Targeted,AutoPaintStrategy::Default,None,100);
    user.can_recolor = true;
    let mut rng = rand::thread_rng();
    let mut turn = UserTurnState::new(100,100);
    let mut targets = (0..100).map(|x| (x,2)).collect();
    crate::board::SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
    cfg.sim_started = std::time::Instant::now();
    run_targeted_reinforce(&cfg,&mut world,&user,2,&mut targets,&HashMap::new(),&mut turn,&mut rng);
    assert_eq!(crate::board::SUPPLY_SEARCHES.with(|v| v.borrow().len()),1);
    assert!(targets.is_empty() && world.changed_cells.is_empty());
    assert_eq!((turn.remaining_ap,turn.budget,turn.reinforced),(100,100,0));
    world.board.support.insert((1,2),vec![1,3].into());
    for x in [0,1] {
        if x == 1 {
            world.board.support.clear();
            // 拡張によって内陸の自国中核と連結した直後の盤面。
            let bridge = &mut world.board.cells[101100];
            bridge.faction_id = 1;
            bridge.layers = 1;
            world.board.mark_chunk_dirty(100,101);
        }
        let expected = world.board.evaluate_action(x,2,1,ActionMode::Paint,1).unwrap();
        let before = turn.remaining_ap;
        cfg.sim_started = std::time::Instant::now();
        run_targeted_reinforce(&cfg,&mut world,&user,2,&mut vec![(x,2)],
            &HashMap::from([((x,2),7)]),&mut turn,&mut rng);
        let cell = world.board.cells[2000+x];
        assert_eq!((cell.layers,cell.color_id),(2,7));
        assert_eq!(turn.remaining_ap,before-i64::from(expected.cost));
        assert_eq!(turn.budget,turn.remaining_ap);
        assert_eq!(world.changed_cells.len(),x+1);
        assert_eq!((turn.reinforced,turn.recolored),(x+1,x+1));
    }
}

#[test]
fn targeted_lazy_ports_match_per_candidate_search() {
    let mut terrain = vec![1; 500_000];
    terrain[50_000..51_000].fill(0);
    let mut b = Board::from_terrain(1000, 500, &terrain);
    for i in (0..50_000).chain(51_000..51_200).chain([200_000]) {
        b.cells[i].faction_id = 1;
        b.cells[i].layers = 1;
        b.mark_chunk_dirty(i % 1000, i / 1000);
    }
    b.cells[0].set_core(true);
    for shared in [false, true] {
        let (mut ports, mut known, mut visited) = Default::default();
        assert_eq!(reinforce_supply(&b, 0, 200, 1, &mut ports, &mut known,
            &mut visited, || false), Some(false));
        assert!(ports.is_empty());
        let mut builds = 0;
        for x in 0..200 {
            if !shared { ports.clear(); }
            let before = ports.len();
            assert_eq!(reinforce_supply(&b, x, 51, 1, &mut ports, &mut known,
                &mut visited, || false), Some(true));
            builds += ports.len() - before;
        }
        assert_eq!(builds, if shared { 1 } else { 200 });
    }
}

#[test]
fn targeted_component_supply() {
    let mut b = Board::from_terrain(1000, 500, &vec![1; 500000]);
    for y in 0..100 {
        for x in 0..100 {
            b.cells[y*1000+x].faction_id = 1;
            b.mark_chunk_dirty(x,y);
        }
    }
    b.cells[101].faction_id = 1;
    b.cells[101].set_core(true);
    b.mark_chunk_dirty(101,0);
    let (mut known, mut visited) = (HashMap::new(), HashSet::new());
    let mut checks = 0;
    assert_eq!(reinforce_supply(&b,0,0,1,&mut HashMap::new(),&mut known,&mut visited,|| {checks+=1; checks>50}), None);
    assert!(known.is_empty());
    for baseline in [true,false] {
        crate::board::SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
        for x in 0..100 {
            let ok = if baseline {
                b.evaluate_action(x,0,1,ActionMode::Paint,1).is_ok()
            } else {
                reinforce_supply(&b,x,0,1,&mut HashMap::new(),&mut known,&mut visited,||false).unwrap()
            };
            assert!(!ok);
        }
        crate::board::SUPPLY_SEARCHES.with(|v| assert_eq!(v.borrow().len(), if baseline {100} else {1}));
    }
    assert_eq!(known.len(), 10000);
    b.cells[100].faction_id = 1;
    b.mark_chunk_dirty(100,0);
    known.clear();
    assert_eq!(reinforce_supply(&b,0,0,1,&mut HashMap::new(),&mut known,&mut visited,||false),Some(true));
}

#[test]
fn rotating_color_checks() {
    use super::simulate::connectivity_scheduling_tests::{make_user, make_world_and_cfg};
    let mut b = Board::from_terrain(1000,500,&vec![1;500000]);
    for c in &mut b.cells { c.faction_id=1; c.layers=1; }
    let (mut cfg, mut world, _) = make_world_and_cfg(b,[1].into(),[1].into(),HashSet::new(),HashMap::new());
    cfg.scan_round = 1;
    let mut user = make_user(1,1,AutoPaintMode::Targeted,AutoPaintStrategy::Default,None,10);
    let mut order = None;
    for (can,color) in [(true,None),(false,Some(4)),(true,Some(4))] {
        user.can_recolor=can;
        user.targets.rects = (0..32).map(|i| crate::board::AutoPaintRect {
            x1:0, x2:999, y1:i*10, y2:i*10+9, color_id:color,
        }).collect();
        COLOR_CHECKS.set(0);
        cfg.sim_started=std::time::Instant::now();
        let result=scan_targeted_cells(&cfg,&mut world,&user,2,false,1,&mut 0);
        assert!(result.target_reinforce.len()>=10000);
        assert_eq!(order.get_or_insert_with(||result.target_reinforce.clone()), &result.target_reinforce);
        if can && color.is_some() {
            assert!(COLOR_CHECKS.get()>=10000);
            assert_eq!(result.desired_color_map.len(),result.target_reinforce.len());
        } else {
            assert_eq!(COLOR_CHECKS.get(),0);
            assert!(result.desired_color_map.is_empty());
        }
    }
}

/// 指定範囲内の目標層数未満の自勢力マスへ重ね塗り＋同時色合わせを行う
#[allow(clippy::too_many_arguments)]
fn run_targeted_reinforce(
    cfg: &SimConfig,
    world: &mut SimWorld,
    user: &AutoPaintUser,
    user_reinforce_limit: u8,
    target_reinforce: &mut Vec<(usize, usize)>,
    desired_color_map: &HashMap<(usize, usize), u8>,
    turn: &mut UserTurnState,
    rng: &mut impl Rng,
) {
    let reinforce_cost_i64 = cfg.cost_cfg.reinforce_cost as i64;
    let mut failed_attempts = 0usize;
    // 拡張完了後に開始し、領有・中核・港・外交が変わらない重ね塗り中だけ共有する。
    let mut known = HashMap::new();
    let mut visited = HashSet::new();
    let mut ports = HashMap::new();
    while user_reinforce_limit > 1
        && turn.budget >= reinforce_cost_i64
        && turn.remaining_ap >= reinforce_cost_i64
        && failed_attempts < 2000
        && !target_reinforce.is_empty()
    {
        if cfg.is_tick_budget_exceeded() {
            break;
        }
        let pick = rng.gen_range(0..target_reinforce.len());
        let (tx, ty) = target_reinforce[pick];

        if world.board.cells[world.board.idx(tx, ty)].layers >= user_reinforce_limit {
            failed_attempts += 1;
            target_reinforce.swap_remove(pick);
            continue;
        }

        let Some(true) = reinforce_supply(&world.board, tx, ty, user.fid, &mut ports, &mut known,
            &mut visited, || cfg.is_tick_budget_exceeded()) else {
            failed_attempts += 1;
            target_reinforce.swap_remove(pick);
            continue;
        };
        let Ok(eval) = Board::evaluate_supplied_reinforce(
            world.board.cells[world.board.idx(tx, ty)], user.fid, None, &cfg.cost_cfg, &cfg.rules_cfg,
        ) else {
            failed_attempts += 1;
            target_reinforce.swap_remove(pick);
            continue;
        };
        if eval.kind != crate::board::ActionKind::Reinforce {
            failed_attempts += 1;
            target_reinforce.swap_remove(pick);
            continue;
        }
        if cfg.is_tick_budget_exceeded() { break; }
        let cost_i64 = eval.cost as i64;
        if cost_i64 <= 0 || cost_i64 > turn.budget || cost_i64 > turn.remaining_ap {
            break;
        }

        let (mut next_cell, _) = world.board.apply_evaluated_action_with_rules(
            tx,
            ty,
            user.fid,
            user.color_id,
            user.color_id,
            eval,
            false,
            &cfg.rules_cfg,
        );
        if let Some(dc) = desired_color_map.get(&(tx, ty)).copied() {
            if next_cell.color_id != dc && turn.recolored < MAX_AUTO_RECOLOR_PER_TICK {
                let idx = world.board.idx(tx, ty);
                world.board.cells[idx].color_id = dc;
                world.board.mark_chunk_dirty_data_only(tx, ty);
                next_cell.color_id = dc;
                turn.recolored += 1;
                turn.recolored_collector.push(tx, ty);
            }
        }
        if next_cell.layers >= user_reinforce_limit {
            target_reinforce.swap_remove(pick);
        }
        turn.remaining_ap -= cost_i64;
        turn.budget -= cost_i64;
        turn.painted += 1;
        turn.reinforced += 1;
        turn.painted_collector.push(tx, ty);
        world.changed_cells.push((tx as u16, ty as u16, next_cell));
    }
}

/// 既存の自勢力マスに明示的な指定色があり現在の色と異なる場合、AP消費0で最大200マスまで色合わせする
fn run_targeted_recolor(
    cfg: &SimConfig,
    world: &mut SimWorld,
    user: &AutoPaintUser,
    target_recolor: Vec<(usize, usize, u8)>,
    turn: &mut UserTurnState,
) {
    if !user.can_recolor || target_recolor.is_empty() {
        return;
    }
    for (tx, ty, dc) in target_recolor {
        if cfg.is_tick_budget_exceeded() || turn.recolored >= MAX_AUTO_RECOLOR_PER_TICK {
            break;
        }
        let idx = world.board.idx(tx, ty);
        let cur = world.board.cells[idx];
        if cur.is_land() && cur.faction_id == user.fid && cur.color_id != dc {
            world.board.cells[idx].color_id = dc;
            world.board.mark_chunk_dirty_data_only(tx, ty);
            world
                .changed_cells
                .push((tx as u16, ty as u16, world.board.cells[idx]));
            turn.recolored += 1;
            turn.recolored_collector.push(tx, ty);
        }
    }
}

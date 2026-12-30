use super::*;
use super::candidates::{
    compute_adjacent_tier_and_count, is_support_only_enemy_candidate, pick_best_overseas_candidate,
    AdjacentAttempts, FactionCandidates,
};
use super::defense::DefenseBorderTarget;
use super::sim_context::{
    get_or_build_own_port_seas, maybe_apply_auto_paint_attack_discount, AutoPaintUser, SimCaches, SimConfig, SimWorld,
    UserTurnState,
};

/// 国境接触時の拡張枠。平時は25%、戦時は50%で、端数は拡張側へ切り上げる。
fn expansion_budget(budget: i64, at_war: bool) -> i64 {
    let divisor = if at_war { 2 } else { 4 };
    budget / divisor + i64::from(budget % divisor != 0)
}

/// 全体モード（`AutoPaintMode::All`）の1ユーザー分シミュレーションを実行する
#[allow(clippy::too_many_arguments)]
pub(super) fn run_all_mode_for_user(
    cfg: &SimConfig,
    world: &mut SimWorld,
    caches: &mut SimCaches,
    user: &AutoPaintUser,
    user_reinforce_limit: u8,
    effective_strategy: AutoPaintStrategy,
    mut effective_target_fid: Option<u16>,
    candidates: &mut FactionCandidates,
    turn: &mut UserTurnState,
    rng: &mut impl Rng,
) {
    if effective_strategy == AutoPaintStrategy::Defend {
        let border_target = effective_target_fid.map_or(
            DefenseBorderTarget::AllOuter,
            DefenseBorderTarget::SingleFaction,
        );
        world.run_defense_reinforce_for_user(
            cfg,
            caches,
            user,
            user_reinforce_limit,
            border_target,
            turn,
            rng,
        );
        return;
    }

    if let Some((previous, blocked)) = caches.blocked_invasion.get_mut(&user.fid) {
        let ports = get_or_build_own_port_seas(&world.board, user.fid, &caches.faction_port_rev,
            caches.extinct_rev, &mut caches.port_seas_cache);
        let mut interrupted = false;
        if !Arc::ptr_eq(previous, &ports) && !ports.is_subset(previous) {
            // 遠隔港の開設は取得地点の近傍更新だけでは内陸の敵候補へ伝わらない。
            let mut retry = InvasionSupply::default();
            blocked.retain(|&(x,y)| {
                if interrupted || cfg.is_tick_budget_exceeded() { interrupted = true; return true; }
                let enemy = world.board.cells[world.board.idx(x,y)].faction_id;
                if enemy == 0 || enemy == user.fid || !cfg.wars.contains(&war_pair(user.fid, enemy)) {
                    return false;
                }
                match retry.adjacent(&world.board, x, y, user.fid, &ports, || cfg.is_tick_budget_exceeded()) {
                    Ok(true) => {}
                    Ok(false) => return true,
                    Err(()) => { interrupted = true; return true; }
                }
                if let Some((tier, adj)) = compute_adjacent_tier_and_count(
                    &world.board, &world.is_core_connected, x,y,user.fid, &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                ) {
                    candidates.upsert((x,y), enemy, tier, adj);
                }
                false
            });
        }
        if interrupted { return; }
        *previous = ports;
        if blocked.is_empty() {
            caches.blocked_invasion.remove(&user.fid);
        }
    }

    let w = world.board.width;
    let h = world.board.height;
    let mut is_invade = effective_strategy == AutoPaintStrategy::Invade;
    let balanced_default = !is_invade && user_reinforce_limit > 1;
    let mut seed_tried = false;
    // 基本枠で拡張後、他勢力と接していなければ防衛を残りの拡張後まで保留する。
    let mut defense_pending = balanced_default;
    // 初手の前に境界を共有キャッシュへ登録し、未接触から接触への遷移を監視する。
    let mut watching_contact = false;
    if balanced_default && turn.budget >= cfg.cost_cfg.reinforce_cost as i64 {
        let owned = world.owned_cells_by_faction.get(&user.fid).map(Vec::as_slice).unwrap_or_default();
        let Some(no_contact) = caches.borders.no_contact(
            &world.board, user.fid, owned, || cfg.is_tick_budget_exceeded(),
        ) else { return };
        watching_contact = no_contact;
    }
    let total_passes = if balanced_default { 3 } else { 1 };
    for pass in 0..total_passes {
        let (phase_budget_limit, allow_first_over_cap) = if balanced_default && pass == 0 {
            // 未接触時は従来の前半枠で開始し、初接触した時点で残りAPを再配分する。
            let cap = if watching_contact {
                turn.budget - turn.budget / 2
            } else {
                expansion_budget(turn.budget, cfg.has_live_war(user.fid, &world.extinct_set))
            };
            (cap, true)
        } else {
            (turn.budget, false)
        };
        let mut phase_budget_rem = phase_budget_limit;
        let mut expanded_in_phase = 0usize;
        let mut adj_attempts = AdjacentAttempts::default();
        // 予算不足でスキップした候補は後続フェーズ・同一勢力の後続メンバーのためループ終了後に戻す
        let mut deferred_candidates: Vec<(usize, usize)> = Vec::new();
        let mut deferred_set: HashSet<(usize, usize)> = HashSet::new();
        let include_support_only = !world.board.disable_alliance_support;

        // 後半の拡張で候補を探し切った場合だけ、防衛方針と同じ全外周を対象にする。
        let mut exhausted = false;
        let mut attempts = 0usize;
        loop {
            let check_fallback = pass == 1 && defense_pending && !include_support_only
                && turn.budget >= cfg.cost_cfg.reinforce_cost as i64
                && caches.borders.friendly_only(user.fid);
            // 保留中の合法候補が1件あれば防衛を見送れる。取得可能な種類の探索だけ続ける。
            let need_evidence = check_fallback && deferred_set.is_empty();
            let step_min_adj_cost = turn.attack_discount_state.min_adj_cost(
                is_invade,
                cfg.cost_cfg.claim_cost as i64,
                cfg.min_enemy_normal_raw,
                cfg.max_normal_discount_pct,
                cfg.min_enemy_core_raw,
            );
            let can_expand = turn.budget >= step_min_adj_cost
                && turn.remaining_ap >= step_min_adj_cost
                && (phase_budget_rem >= step_min_adj_cost
                    || (allow_first_over_cap && expanded_in_phase == 0));
            if (!can_expand && !need_evidence) || !adj_attempts.available() {
                break;
            }
            attempts += 1;
            if attempts % 64 == 0 && cfg.is_tick_budget_exceeded() {
                break;
            }
            let order = adj_attempts.tier_order();
            let has_territory = world.factions_with_territory.contains(&user.fid);
            let claim_cost_i64 = cfg.cost_cfg.claim_cost as i64;
            let max_cost_for_step = if allow_first_over_cap && expanded_in_phase == 0 {
                turn.budget
            } else {
                phase_budget_rem.min(turn.budget)
            };
            let cannot_claim = max_cost_for_step.min(turn.remaining_ap) < claim_cost_i64;
            if check_fallback && !need_evidence && cannot_claim
                && !cfg.has_live_war(user.fid, &world.extinct_set)
            {
                break;
            }
            let enemy_only = is_invade || (!need_evidence && cannot_claim);
            let mut from_overseas = false;
            let popped = if enemy_only {
                if candidates.has_enemy_for(effective_target_fid, include_support_only) {
                    candidates.pop_weighted_invade(
                        effective_target_fid,
                        order,
                        include_support_only,
                        rng,
                    )
                } else {
                    None
                }
            } else {
                if candidates.is_empty() && !has_territory && !seed_tried {
                    // 領土0勢力は1ユーザーあたり最大1回のみシード探索
                    seed_tried = true;
                    let mut found_seed: Option<(usize, usize)> = None;
                    for _ in 0..400 {
                        let rx = rng.gen_range(0..w);
                        let ry = rng.gen_range(0..h);
                        let c = world.board.cells[world.board.idx(rx, ry)];
                        if c.is_land()
                            && c.faction_id == 0
                            && (c.old_core_faction == 0
                                || c.old_core_faction == user.fid
                                || c.old_core_ttl() == 0)
                            && !candidates.contains(&(rx, ry))
                        {
                            found_seed = Some((rx, ry));
                            break;
                        }
                    }
                    if let Some(pos) = found_seed {
                        candidates.upsert(pos, 0, 2, 0);
                    }
                }
                let prefer_tier0_neutral = world.prefer_tier0_neutral(cfg, user.fid_i64);
                candidates.pop_weighted_default(
                    prefer_tier0_neutral,
                    order,
                    include_support_only,
                    rng,
                )
            };
            let ((tx, ty), popped_tier, popped_adj) = if let Some(item) = popped {
                item
            } else if !world.has_sea {
                // 隣接候補を取り切った場合だけ。試行上限や時間切れではここに到達しない。
                exhausted = need_evidence;
                break;
            } else if has_territory || world.board.support.contains_key(&(user.fid, 0)) {
                // 隣接候補がない場合、同一海域の対岸沿岸（空き地・交戦敵地）への海越え飛び地塗りを試みる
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
                let board_mut_rev = caches.board_mut_rev;
                let port_seas_cache = &mut caches.port_seas_cache;
                let own_port_seas = get_or_build_own_port_seas(
                    board_ref,
                    user.fid,
                    faction_port_rev,
                    extinct_rev,
                    port_seas_cache,
                );
                let sea_coastal_index = &mut caches.sea_coastal_index;
                let overseas_port_cache = &mut caches.overseas_port_cache;
                if !overseas_port_cache.prepare_allies(board_ref, user.fid, &world.owned_cells_by_faction, &caches.faction_ownership_rev, cfg.sim_started) { break; }
                let discount_state = turn.attack_discount_state;
                let cap = max_cost_for_step.min(turn.remaining_ap);
                let picked_overseas = pick_best_overseas_candidate(
                    board_ref,
                    sea_coastal_index,
                    overseas_port_cache,
                    own_port_seas.as_ref(),
                    owned_list,
                    user.fid,
                    fid_rev,
                    board_mut_rev,
                    cfg.scan_round,
                    &cfg.wars,
                    is_invade,
                    enemy_only,
                    effective_target_fid,
                    &deferred_set,
                    cap,
                    need_evidence,
                    &cfg.cost_cfg,
                    cfg.max_normal_discount_pct,
                    discount_state,
                    cfg.sim_started,
                    |cx, cy| {
                        #[cfg(test)]
                        { caches.overseas_evaluations += 1; }
                        let Ok(mut ev) = board_ref.evaluate_action_with_all_and_ports(
                            cx,
                            cy,
                            user.fid,
                            ActionMode::Paint,
                            user.color_id,
                            &cfg.cost_cfg,
                            &cfg.rules_cfg,
                            Some(own_port_seas.as_ref()),
                        ) else {
                            return None;
                        };
                        if ev.target_faction == user.fid {
                            return None;
                        }
                        if !need_evidence && discount_state.minimum_capture_cost(&ev, cfg.max_normal_discount_pct) > cap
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
                );
                if let Ok(Some(pos)) = picked_overseas {
                    from_overseas = true;
                    (pos, 3, 0)
                } else {
                    exhausted = need_evidence && picked_overseas.is_ok();
                    break;
                }
            } else {
                break;
            };

            let cur_owner_fid = world.board.cells[world.board.idx(tx, ty)].faction_id;
            adj_attempts.begin();
            if has_territory && !from_overseas {
                match compute_adjacent_tier_and_count(
                    &world.board,
                    &world.is_core_connected,
                    tx,
                    ty,
                    user.fid,
                    &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                ) {
                    Some((actual_tier, actual_adj))
                        if actual_tier > popped_tier
                            || (actual_tier == popped_tier && actual_adj < popped_adj) =>
                    {
                        if cur_owner_fid != user.fid
                            && (cur_owner_fid == 0
                                || cfg.wars.contains(&war_pair(user.fid, cur_owner_fid)))
                        {
                            let is_support_only = is_support_only_enemy_candidate(
                                &world.board,
                                tx,
                                ty,
                                user.fid,
                                cur_owner_fid,
                            );
                            candidates.upsert_classified(
                                (tx, ty),
                                cur_owner_fid,
                                actual_tier,
                                actual_adj,
                                is_support_only,
                            );
                        }
                        continue;
                    }
                    None => {
                        if !include_support_only
                            && cur_owner_fid != 0
                            && cur_owner_fid != user.fid
                            && cfg.wars.contains(&war_pair(user.fid, cur_owner_fid))
                            && world.board.support.contains_key(&(user.fid, cur_owner_fid))
                        {
                            // 支援OFF中に自国の直接隣接を失っても、現盤面で味方経由が合法なら支援専用候補へ再分類して後続の支援ONメンバーに残す
                            world.board.disable_alliance_support = false;
                            let support_adj = compute_adjacent_tier_and_count(
                                &world.board,
                                &world.is_core_connected,
                                tx,
                                ty,
                                user.fid,
                                &cfg.cost_cfg,
                                &world.core_proximity_by_faction,
                            );
                            world.board.disable_alliance_support = true;
                            if let Some((actual_tier, actual_adj)) = support_adj {
                                candidates.upsert_classified(
                                    (tx, ty),
                                    cur_owner_fid,
                                    actual_tier,
                                    actual_adj,
                                    true,
                                );
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }

            #[cfg(test)]
            if !from_overseas {
                caches.adjacent_evaluations += 1;
            }
            let evaluation = world.board.evaluate_action_with_all(
                tx,
                ty,
                user.fid,
                ActionMode::Paint,
                user.color_id,
                &cfg.cost_cfg,
                &cfg.rules_cfg,
            );
            let Ok(mut eval) = evaluation else {
                if is_invade && !from_overseas && cur_owner_fid != 0
                    && matches!(evaluation, Err(crate::board::ActionError::EnemyRequiresAdjacency))
                {
                    caches.blocked_invasion.entry(user.fid).or_insert_with(|| {
                        let ports = get_or_build_own_port_seas(&world.board, user.fid,
                            &caches.faction_port_rev, caches.extinct_rev, &mut caches.port_seas_cache);
                        (ports, Default::default())
                    }).1.insert((tx,ty));
                }
                // 無補給の自領が隣接していても支援ONなら合法な場合がある。
                // 支援専用へ移すと同じOFFユーザーの抽選には戻らない。
                if !include_support_only && !from_overseas && cur_owner_fid != 0
                    && world.board.support.contains_key(&(user.fid, cur_owner_fid))
                {
                    candidates.upsert_classified(
                        (tx, ty), cur_owner_fid, popped_tier, popped_adj, true,
                    );
                }
                continue;
            };
            // 既に別メンバーが塗った空き地・他勢力マスで重ね塗りになった場合はスキップ
            if eval.target_faction == user.fid {
                continue;
            }
            // 既存領土あり勢力が同一ティック内で他勢力に拠点を奪われた直後に意図せず飛び地を掘らない（海越え探索で明示選択した候補を除く）
            if has_territory && eval.is_enclave && !from_overseas {
                continue;
            }
            if eval.target_faction != 0
                && !cfg.wars.contains(&war_pair(user.fid, eval.target_faction))
            {
                continue;
            }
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
            // 侵攻方針中に相手滅亡等で空き地に変わっていた場合は空き地バケットへ戻して別敵地を探す
            if is_invade
                && (eval.target_faction == 0
                    || effective_target_fid.is_some_and(|tf| eval.target_faction != tf))
            {
                if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                    &world.board,
                    &world.is_core_connected,
                    tx,
                    ty,
                    user.fid,
                    &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                ) {
                    let is_support_only = is_support_only_enemy_candidate(
                        &world.board,
                        tx,
                        ty,
                        user.fid,
                        eval.target_faction,
                    );
                    candidates.upsert_classified(
                        (tx, ty),
                        eval.target_faction,
                        actual_tier,
                        actual_adj,
                        is_support_only,
                    );
                }
                continue;
            }
            let cost_i64 = eval.cost as i64;
            if cost_i64 > max_cost_for_step || cost_i64 > turn.remaining_ap {
                if deferred_set.insert((tx, ty)) {
                    deferred_candidates.push((tx, ty));
                }
                continue;
            }

            let Some(outcome) = world.commit_acquisition(
                cfg,
                caches,
                user,
                tx,
                ty,
                user.color_id,
                eval,
                pending_discount_state,
                was_encircled_non_core,
                turn,
            ) else {
                continue;
            };
            phase_budget_rem = phase_budget_rem.saturating_sub(cost_i64);
            expanded_in_phase += 1;
            adj_attempts.succeed();

            let borders_invalidated = outcome.extinct_ev.is_some();
            if let Some((extinct_fid, cleared_coords)) = outcome.extinct_ev {
                candidates.remove_enemy_faction(extinct_fid);
                let mut invalidated_deferred = false;
                for &(ux, uy) in &cleared_coords {
                    // 敵滅亡で空き地化・費用低下した候補のみ保留判定を失効させて再評価する
                    if deferred_set.remove(&(ux, uy)) {
                        invalidated_deferred = true;
                    }
                    if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                        &world.board,
                        &world.is_core_connected,
                        ux,
                        uy,
                        user.fid,
                        &cfg.cost_cfg,
                        &world.core_proximity_by_faction,
                    ) {
                        candidates.upsert((ux, uy), 0, actual_tier, actual_adj);
                    }
                }
                if invalidated_deferred {
                    deferred_candidates.retain(|pos| deferred_set.contains(pos));
                }
                turn.extinct_cleared_events
                    .push((extinct_fid, cleared_coords));
                if is_invade {
                    if effective_target_fid == Some(extinct_fid) {
                        effective_target_fid = None;
                    }
                    // 対象「自動」でも最後の交戦相手を失った時点で、今の拡張枠のまま空き地を許可する。
                    if !cfg.has_live_war(user.fid, &world.extinct_set) {
                        is_invade = false;
                    }
                }
            }

            // 新規獲得マス・即中核化マス・中核連結へ昇格したマスの8近傍を最新の (Tier, 隣接数) で候補に追加・更新する
            for (sx, sy) in outcome.propagate_sources {
                for (dx, dy) in AUTO_PAINT_DIRS_8 {
                    let nx = sx as isize + dx;
                    let ny = sy as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        let ux = nx as usize;
                        let uy = ny as usize;
                        if deferred_set.contains(&(ux, uy)) {
                            continue;
                        }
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
                                let is_support_only = is_support_only_enemy_candidate(
                                    &world.board,
                                    ux,
                                    uy,
                                    user.fid,
                                    nc.faction_id,
                                );
                                candidates.upsert_classified(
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
            if outcome.newly_cored && !deferred_candidates.is_empty() {
                candidates.restore_deferred(
                    &world.board,
                    &world.is_core_connected,
                    user.fid,
                    &cfg.cost_cfg,
                    &world.core_proximity_by_faction,
                    &cfg.wars,
                    std::mem::take(&mut deferred_candidates),
                );
                deferred_set.clear();
            }

            // 滅亡時は一括解放で境界が失効する。初接触・友好国限定の判定前に現盤面で補う。
            if borders_invalidated && defense_pending && turn.budget >= cfg.cost_cfg.reinforce_cost as i64 {
                let owned = world.owned_cells_by_faction.get(&user.fid).map(Vec::as_slice).unwrap_or_default();
                if caches.borders.no_contact(&world.board, user.fid, owned, || cfg.is_tick_budget_exceeded()).is_none() {
                    break;
                }
            }

            // 最後の国境が消えたら監視を再開する。接触が続く間は枠を増やさない。
            if defense_pending && turn.budget >= cfg.cost_cfg.reinforce_cost as i64 {
                let contact = caches.borders.has_contact(user.fid);
                if watching_contact && contact {
                    phase_budget_rem = expansion_budget(
                        turn.budget, cfg.has_live_war(user.fid, &world.extinct_set),
                    );
                }
                watching_contact = !contact;
            }
        }

        if !deferred_candidates.is_empty() {
            candidates.restore_deferred(
                &world.board,
                &world.is_core_connected,
                user.fid,
                &cfg.cost_cfg,
                &world.core_proximity_by_faction,
                &cfg.wars,
                deferred_candidates,
            );
        }

        if !defense_pending {
            break;
        }
        if turn.budget >= cfg.cost_cfg.reinforce_cost as i64 {
            if exhausted && !cfg.is_tick_budget_exceeded() {
                world.run_defense_reinforce_for_user(
                    cfg, caches, user, user_reinforce_limit, DefenseBorderTarget::AllOuter, turn, rng,
                );
                break;
            }
            if pass != 0 && expanded_in_phase == 0 {
                break;
            }
            let owned = world.owned_cells_by_faction.get(&user.fid).map(Vec::as_slice).unwrap_or_default();
            match caches.borders.no_contact(&world.board, user.fid, owned, || cfg.is_tick_budget_exceeded()) {
                None => return,
                Some(true) if pass == 0 => continue,
                Some(true) => break,
                Some(false) => defense_pending = false,
            }
            world.run_defense_reinforce_for_user(
                cfg,
                caches,
                user,
                user_reinforce_limit,
                DefenseBorderTarget::DefaultBorders,
                turn,
                rng,
            );
        } else if pass > 0 {
            break;
        }
    }
}

/// 盤面・勢力・港が固定された再判定中だけ共有する。
#[derive(Default)]
struct InvasionSupply {
    known: HashMap<usize, bool>,
    visited: HashSet<usize>,
    #[cfg(test)]
    visits: usize,
}

impl InvasionSupply {
    fn adjacent(&mut self, board: &Board, x: usize, y: usize, fid: u16,
        ports: &HashSet<(u16, u32)>, mut expired: impl FnMut() -> bool,
    ) -> Result<bool, ()> {
        for ny in y.saturating_sub(1)..=(y+1).min(board.height-1) {
            for nx in x.saturating_sub(1)..=(x+1).min(board.width-1) {
                let i = board.idx(nx, ny);
                let cell = board.cells[i];
                if !cell.is_land() || cell.faction_id != fid { continue; }
                if let Some(&known) = self.known.get(&i) {
                    if known { return Ok(true); }
                    continue;
                }
                self.visited.clear();
                let result = board.search_supply(i, fid, Some(ports), None, &mut Default::default(), &mut self.visited, |j| {
                    #[cfg(test)]
                    { self.visits += 1; }
                    if expired() { Err(()) } else if board.cells[j].faction_id == fid {
                        Ok(self.known.get(&j).copied())
                    } else { Ok(None) }
                })?;
                for j in self.visited.drain() {
                    if expired() { return Err(()); }
                    if board.cells[j].faction_id == fid {
                        self.known.insert(j, result);
                    }
                }
                if result { return Ok(true); }
            }
        }
        Ok(false)
    }
}

#[test]
fn retry_component_visits() {
    for terrain in [0, 1] {
        let mut grid = vec![terrain; 500000];
        for y in 0..100 { grid[y*1000..y*1000+101].fill(1); }
        grid[103] = 1;
        let mut b = Board::from_terrain(1000, 500, &grid);
        b.cells[103].faction_id = 1;
        b.cells[103].set_core(true);
        b.mark_chunk_dirty(103, 0);
        for y in 0..100 {
            for x in 0..100 { b.cells[y*1000+x].faction_id = 1; }
        }
        let ports = HashSet::from([(1, u32::MAX)]);
        let mut retry = InvasionSupply::default();
        let mut n = 0;
        assert_eq!(retry.adjacent(&b,100,0,1,&ports,|| { n+=1; n>50 }), Err(()));
        assert!(retry.known.is_empty());
        retry.visits = 0;
        let mut before = 0;
        for y in 0..100 {
            let mut single = InvasionSupply::default();
            assert_eq!(single.adjacent(&b,100,y,1,&ports,|| false), Ok(false));
            before += single.visits;
            assert_eq!(retry.adjacent(&b,100,y,1,&ports,|| false), Ok(false));
        }
        assert_eq!((before,retry.visits), (1000000,10000));
    }
}

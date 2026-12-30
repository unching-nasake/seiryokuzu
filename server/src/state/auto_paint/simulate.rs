use super::*;
use super::candidates::{compute_adjacent_tier_and_count, FactionCandidates};
use super::mode_all::run_all_mode_for_user;
use super::mode_targeted::run_targeted_mode_for_user;
use super::preprocess::{preprocess_for_consumers, AutoPaintPreprocessResult};
use super::sim_context::{AutoPaintUser, SimCaches, SimConfig, SimWorld, UserTurnState};
use crate::board::{
    compute_auto_paint_budget,
    MAX_AUTO_PAINT_RESERVE_AP,
};

impl AutoPaintUser {
    pub(super) fn recolor_only(&self) -> bool {
        self.mode == AutoPaintMode::Targeted && (self.initial_budget <= 0 || self.cur_ap <= 0)
    }
}

/// 同一ティック内の滅亡・戦争状況に応じてユーザーの実効方針と対象勢力を解決する（範囲モードでは方針を適用しない）
fn resolve_effective_strategy(
    cfg: &SimConfig,
    extinct_set: &HashSet<u16>,
    user: &AutoPaintUser,
) -> (AutoPaintStrategy, Option<u16>) {
    if user.mode == AutoPaintMode::Targeted {
        return (AutoPaintStrategy::Default, None);
    }
    match user.strategy {
        AutoPaintStrategy::Default => (AutoPaintStrategy::Default, None),
        AutoPaintStrategy::Invade => {
            if !cfg.has_live_war(user.fid, extinct_set) {
                (AutoPaintStrategy::Default, None)
            } else {
                let target = if user.strategy_faction_id != 0
                    && !extinct_set.contains(&user.strategy_faction_id)
                    && cfg
                        .wars
                        .contains(&war_pair(user.fid, user.strategy_faction_id))
                {
                    Some(user.strategy_faction_id)
                } else {
                    None
                };
                (AutoPaintStrategy::Invade, target)
            }
        }
        AutoPaintStrategy::Defend => {
            let target = if user.strategy_faction_id != 0
                && user.strategy_faction_id != user.fid
                && !extinct_set.contains(&user.strategy_faction_id)
            {
                Some(user.strategy_faction_id)
            } else {
                None
            };
            (AutoPaintStrategy::Defend, target)
        }
    }
}

/// Tick開始時に構築する同盟支援の連結追跡・逆引き索引
struct SupportTrackingIndex {
    extra_tracking_factions: HashSet<u16>,
    support_allies_by_faction: HashMap<u16, Vec<u16>>,
    supporters_by_ally: HashMap<u16, Vec<u16>>,
    #[cfg(test)]
    visited_entries: usize,
}

/// 実際に支援を利用する操作勢力だけを起点に、平時同盟一覧 `(actor, 0)` から1回だけ索引を構築する。
///
/// 敵別の参戦資格・支援可否は `board.support` の `(actor, enemy)` をそのまま保持して維持する。
fn build_support_tracking_index(
    support: &crate::db::support::Support,
    support_consumer_factions: &HashSet<u16>,
    active_all_factions: &HashSet<u16>,
) -> SupportTrackingIndex {
    let mut extra_tracking_factions = HashSet::new();
    let mut support_allies_by_faction: HashMap<u16, Vec<u16>> = HashMap::new();
    let mut supporters_by_ally: HashMap<u16, Vec<u16>> = HashMap::new();
    #[cfg(test)]
    let mut visited_entries = 0usize;

    for &actor in support_consumer_factions {
        let Some(ids) = support.get(&(actor, 0)) else {
            continue;
        };
        #[cfg(test)]
        {
            visited_entries += 1;
        }
        let mut seen_allies: HashSet<u16> = HashSet::with_capacity(ids.len());
        let mut allies: Vec<u16> = Vec::with_capacity(ids.len());
        let is_active_all = active_all_factions.contains(&actor);
        for &ally in ids.iter() {
            if ally == 0 || ally == actor || !seen_allies.insert(ally) {
                continue;
            }
            extra_tracking_factions.insert(ally);
            allies.push(ally);
            // actor は HashSet から1回ずつ、ally は seen_allies で重複除去済みのため線形探索不要
            if is_active_all {
                supporters_by_ally.entry(ally).or_default().push(actor);
            }
        }
        if !allies.is_empty() {
            support_allies_by_faction.insert(actor, allies);
        }
    }

    SupportTrackingIndex {
        extra_tracking_factions,
        support_allies_by_faction,
        supporters_by_ally,
        #[cfg(test)]
        visited_entries,
    }
}

/// 1ユーザーの手番前に、必要な中核連結性の再計算と全域共有候補の更新を分離して実行する
///
/// - 防衛のみ（`is_defend_only`）は連結・候補とも参照しないため未処理印を残す
/// - 自国と支援先が同時に要再計算なら、先に両方の連結性をそろえてから候補を1回だけ再構築する
/// - 範囲モードは候補を消費しないため、`dirty_shared_candidates` を残す
#[allow(clippy::too_many_arguments)]
fn prepare_user_connectivity_and_candidates(
    cfg: &SimConfig,
    world: &mut SimWorld,
    user: &AutoPaintUser,
    support_enabled: bool,
    is_defend_only: bool,
    support_allies_by_faction: &HashMap<u16, Vec<u16>>,
    supporters_by_ally: &HashMap<u16, Vec<u16>>,
    dirty_shared_candidates: &mut HashSet<u16>,
    candidates_by_faction: &mut HashMap<u16, FactionCandidates>,
) -> bool {
    if is_defend_only || user.recolor_only() {
        return false;
    }

    let mark_dirty_candidates = |fid: u16, dirty_shared: &mut HashSet<u16>| {
        if cfg.active_all_factions.contains(&fid) {
            dirty_shared.insert(fid);
        }
        if let Some(supporters) = supporters_by_ally.get(&fid) {
            for &supporter in supporters {
                if supporter != fid && cfg.active_all_factions.contains(&supporter) {
                    dirty_shared.insert(supporter);
                }
            }
        }
    };

    if world.dirty_connectivity_factions.contains(&user.fid) {
        if cfg.is_tick_budget_exceeded() {
            return true;
        }
        world.dirty_connectivity_factions.remove(&user.fid);
        world.recompute_faction_core_connectivity(cfg, user.fid, None);
        mark_dirty_candidates(user.fid, dirty_shared_candidates);
        if cfg.is_tick_budget_exceeded() {
            return true;
        }
    }

    if support_enabled {
        if let Some(allies) = support_allies_by_faction.get(&user.fid) {
            for &ally in allies {
                if world.extinct_set.contains(&ally)
                    || !world.dirty_connectivity_factions.contains(&ally)
                {
                    continue;
                }
                if cfg.is_tick_budget_exceeded() {
                    return true;
                }
                world.dirty_connectivity_factions.remove(&ally);
                world.recompute_faction_core_connectivity(cfg, ally, None);
                mark_dirty_candidates(ally, dirty_shared_candidates);
                if cfg.is_tick_budget_exceeded() {
                    return true;
                }
            }
        }
    }

    // 全域モード（非防衛）のみ、必要な連結性がそろった直後に共有候補を1回だけ再構築する
    if user.mode == AutoPaintMode::All && dirty_shared_candidates.contains(&user.fid) {
        if cfg.is_tick_budget_exceeded() {
            return true;
        }
        dirty_shared_candidates.remove(&user.fid);
        let rebuilt = super::preprocess::build_faction_candidates_for_faction(
            &world.board,
            !world.has_sea && world.core_counts.get(&user.fid).copied().unwrap_or(0) > 0,
            &world.is_core_connected,
            &world.owned_cells_by_faction,
            user.fid,
            &cfg.wars,
            &cfg.cost_cfg,
            &world.core_proximity_by_faction,
        );
        #[cfg(test)]
        world.candidate_rebuild_calls.push(user.fid);
        candidates_by_faction.insert(user.fid, rebuilt);
        if cfg.is_tick_budget_exceeded() {
            return true;
        }
    }

    false
}

/// Phase E: 1ユーザーの滅亡イベントと獲得マスを他の生存中・全体モード勢力の候補へ即時伝播する
fn propagate_turn_events_to_other_factions(
    cfg: &SimConfig,
    world: &SimWorld,
    user_fid: u16,
    extinct_cleared_events: Vec<(u16, Vec<(usize, usize)>)>,
    acquired_cells: Vec<(usize, usize)>,
    candidates_by_faction: &mut HashMap<u16, FactionCandidates>,
) {
    let w = world.board.width;
    let h = world.board.height;

    // 滅亡により空き地化した領域・敵候補を生存中の全体モード勢力候補へ即時反映する
    for (extinct_fid, cleared_coords) in extinct_cleared_events {
        candidates_by_faction.remove(&extinct_fid);
        for (&other_fid, other_cand) in candidates_by_faction.iter_mut() {
            if other_fid != user_fid {
                other_cand.remove_enemy_faction(extinct_fid);
            }
        }
        for (ux, uy) in cleared_coords {
            let mut updated_nfids: Vec<u16> = Vec::new();
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = ux as isize + dx;
                let ny = uy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let nidx = world.board.idx(nx as usize, ny as usize);
                    let nc = world.board.cells[nidx];
                    let nfid = nc.faction_id;
                    if nfid != 0
                        && nfid != user_fid
                        && !world.extinct_set.contains(&nfid)
                        && cfg.active_all_factions.contains(&nfid)
                        && !updated_nfids.contains(&nfid)
                    {
                        updated_nfids.push(nfid);
                        if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                            &world.board,
                            &world.is_core_connected,
                            ux,
                            uy,
                            nfid,
                            &cfg.cost_cfg,
                            &world.core_proximity_by_faction,
                        ) {
                            candidates_by_faction
                                .entry(nfid)
                                .or_default()
                                .upsert((ux, uy), 0, actual_tier, actual_adj);
                        }
                    }
                }
            }
        }
    }

    // 同盟共同参戦の逆引きマップを構築する（影響する対敵ペアの共同参戦国のみ対象にし、無関係勢力は走査しない）
    // 1) user_fid の前進で敵勢力 enemy に隣接した場合に、user_fid を拠点として enemy を攻撃できる同盟国
    let mut joint_allies_by_enemy: HashMap<u16, Vec<u16>> = HashMap::new();
    // 2) user_fid（敵）の前進で味方勢力 helper に隣接した場合に、helper を拠点として user_fid を攻撃できる同盟国
    let mut joint_allies_against_user_by_helper: HashMap<u16, Vec<u16>> = HashMap::new();
    for (&(actor, enemy), ids) in &world.board.support {
        if enemy == 0
            || actor == user_fid
            || world.extinct_set.contains(&actor)
            || !cfg.active_all_factions.contains(&actor)
            || !cfg.wars.contains(&war_pair(actor, enemy))
        {
            continue;
        }
        if ids.contains(&user_fid) {
            let list = joint_allies_by_enemy.entry(enemy).or_default();
            if !list.contains(&actor) {
                list.push(actor);
            }
        }
        if enemy == user_fid {
            for &helper in ids.iter() {
                if helper != actor && helper != user_fid {
                    let list = joint_allies_against_user_by_helper.entry(helper).or_default();
                    if !list.contains(&actor) {
                        list.push(actor);
                    }
                }
            }
        }
    }

    // 獲得・奪取したマスの8近傍に交戦中の全体モード勢力または共同参戦国がいる場合、後続勢力候補へ即座に追加・更新する
    for (tx, ty) in acquired_cells {
        let mut updated_nfids: Vec<u16> = Vec::new();
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = tx as isize + dx;
            let ny = ty as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let ux = nx as usize;
                let uy = ny as usize;
                let nidx = world.board.idx(ux, uy);
                let nc = world.board.cells[nidx];
                let nfid = nc.faction_id;
                if !nc.is_land() || nfid == 0 || nfid == user_fid || world.extinct_set.contains(&nfid)
                {
                    continue;
                }
                if cfg.active_all_factions.contains(&nfid)
                    && cfg.wars.contains(&war_pair(nfid, user_fid))
                    && !updated_nfids.contains(&nfid)
                {
                    updated_nfids.push(nfid);
                    if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                        &world.board,
                        &world.is_core_connected,
                        tx,
                        ty,
                        nfid,
                        &cfg.cost_cfg,
                        &world.core_proximity_by_faction,
                    ) {
                        let is_support_only = super::candidates::is_support_only_enemy_candidate(
                            &world.board,
                            tx,
                            ty,
                            nfid,
                            user_fid,
                        );
                        candidates_by_faction
                            .entry(nfid)
                            .or_default()
                            .upsert_classified(
                                (tx, ty),
                                user_fid,
                                actual_tier,
                                actual_adj,
                                is_support_only,
                            );
                    }
                }
                if let Some(allies) = joint_allies_by_enemy.get(&nfid) {
                    for &ally_fid in allies {
                        if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                            &world.board,
                            &world.is_core_connected,
                            ux,
                            uy,
                            ally_fid,
                            &cfg.cost_cfg,
                            &world.core_proximity_by_faction,
                        ) {
                            let is_support_only =
                                super::candidates::is_support_only_enemy_candidate(
                                    &world.board,
                                    ux,
                                    uy,
                                    ally_fid,
                                    nfid,
                                );
                            candidates_by_faction
                                .entry(ally_fid)
                                .or_default()
                                .upsert_classified(
                                    (ux, uy),
                                    nfid,
                                    actual_tier,
                                    actual_adj,
                                    is_support_only,
                                );
                        }
                    }
                }
                if let Some(allies) = joint_allies_against_user_by_helper.get(&nfid) {
                    for &ally_fid in allies {
                        if !updated_nfids.contains(&ally_fid) {
                            updated_nfids.push(ally_fid);
                            if let Some((actual_tier, actual_adj)) = compute_adjacent_tier_and_count(
                                &world.board,
                                &world.is_core_connected,
                                tx,
                                ty,
                                ally_fid,
                                &cfg.cost_cfg,
                                &world.core_proximity_by_faction,
                            ) {
                                let is_support_only =
                                    super::candidates::is_support_only_enemy_candidate(
                                        &world.board,
                                        tx,
                                        ty,
                                        ally_fid,
                                        user_fid,
                                    );
                                candidates_by_faction
                                    .entry(ally_fid)
                                    .or_default()
                                    .upsert_classified(
                                        (tx, ty),
                                        user_fid,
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
    }
}

impl AppState {
    /// 全ユーザーの AP 補充量を算出する（DB 書き込みは行わない。赤字勢力メンバーは端数切り捨てで半減）
    pub(in crate::state) async fn compute_ap_refill_gains(
        &self,
        refill_through: i64,
        refill_min: i64,
        refill_max: i64,
        faction_points: &HashMap<i64, i64>,
    ) -> Result<Vec<(i64, i64)>, String> {
        let user_rows: Vec<(i64, i64)> =
            sqlx::query_as("SELECT id, COALESCE(faction_id, 0) FROM users WHERE id <= ?")
                .bind(refill_through)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| format!("ユーザー取得失敗: {}", e))?;

        // ThreadRng は !Send のため .await 前に一括算出してドロップする
        let ap_gains: Vec<(i64, i64)> = {
            let mut rng = rand::thread_rng();
            user_rows
                .into_iter()
                .map(|(uid, fid)| {
                    let base_gain = if refill_min >= refill_max {
                        refill_min
                    } else {
                        rng.gen_range(refill_min..=refill_max)
                    };
                    let pts = if fid > 0 {
                        faction_points.get(&fid).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    (uid, crate::board::effective_ap_refill_gain(base_gain, pts))
                })
                .collect()
        };

        Ok(ap_gains)
    }

    /// クローン盤面上で自動塗りシミュレーションを実行する（DB・実盤面はまだ変更しない）
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn simulate_auto_paint(
        &self,
        season_id: i64,
        board_width: usize,
        board_height: usize,
        cells_clone: Vec<crate::board::Cell>,
        painters_clone: Vec<u32>,
        encirclement_snapshot: &HashMap<usize, crate::board::CellEncirclement>,
        ap_bonus_by_user: Option<(&HashMap<i64, i64>, i64)>,
        pre_extinct_factions: &HashSet<u16>,
    ) -> Result<AutoPaintSimulation, String> {
        let len = cells_clone.len();
        self.simulate_auto_paint_with_topology(
            season_id,
            board_width,
            board_height,
            cells_clone,
            painters_clone,
            vec![0u8; len],
            encirclement_snapshot,
            ap_bonus_by_user,
            pre_extinct_factions,
            None,
            None,
            None,
        )
        .await
    }

    /// 計算済み地形トポロジーを引き継いで自動塗りシミュレーションを実行する
    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn simulate_auto_paint_with_topology(
        &self,
        season_id: i64,
        board_width: usize,
        board_height: usize,
        cells_clone: Vec<crate::board::Cell>,
        painters_clone: Vec<u32>,
        development_clone: Vec<u8>,
        encirclement_snapshot: &HashMap<usize, crate::board::CellEncirclement>,
        ap_bonus_by_user: Option<(&HashMap<i64, i64>, i64)>,
        pre_extinct_factions: &HashSet<u16>,
        cached_topology: Option<Arc<crate::board::TerrainTopology>>,
        war_rows: Option<Vec<(i64, i64)>>,
        tick_support: Option<crate::db::support::Support>,
    ) -> Result<AutoPaintSimulation, String> {
        let rows = sqlx::query(
            r#"
            SELECT u.id AS user_id, u.username, u.ap, u.auto_paint_reserve_ap,
                   u.auto_paint_mode, u.auto_paint_target_layers, u.auto_paint_targets,
                   u.auto_paint_strategy, u.auto_paint_strategy_faction_id,
                   u.faction_id, f.color_id, f.initial_core_used,
                   f.leader_user_id, f.allow_member_recolor,
                   COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
            FROM users u
            JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
            LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
            WHERE u.auto_paint_enabled = 1 AND f.allow_auto_paint = 1 AND f.is_extinct = 0
            "#,
        )
        .bind(season_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("自動塗り対象ユーザー取得失敗: {}", e))?;

        if rows.is_empty() {
            return Ok(AutoPaintSimulation::empty_with_development(
                cells_clone,
                painters_clone,
                development_clone,
            ));
        }

        let cost_cfg = self.current_cost_config();
        let rules_cfg = self.current_game_rules();

        let mut active_all_factions = HashSet::new();
        let mut active_auto_paint_factions = HashSet::new();
        let mut proximity_consumers = HashSet::new();
        let mut support_consumer_factions = HashSet::new();
        let mut faction_core_used: HashMap<i64, u32> = HashMap::new();
        let mut users = Vec::with_capacity(rows.len());
        for row in rows {
            let uid: i64 = row.get("user_id");
            let base_ap: i64 = row.get("ap");
            let cur_ap = if let Some((bonus_map, max_ap)) = ap_bonus_by_user {
                (base_ap + bonus_map.get(&uid).copied().unwrap_or(0))
                    .min(max_ap)
                    .max(base_ap)
            } else {
                base_ap
            };

            let fid_i64: i64 = row.get("faction_id");
            let used = row.get::<i64, _>("initial_core_used").max(0) as u32;
            faction_core_used.entry(fid_i64).or_insert(used);

            let Ok(fid) = u16::try_from(fid_i64) else {
                continue;
            };
            if fid == 0 || pre_extinct_factions.contains(&fid) {
                continue;
            }
            let mode = AutoPaintMode::from_db(row.get::<String, _>("auto_paint_mode").as_str());
            let target_layers = row
                .get::<i64, _>("auto_paint_target_layers")
                .clamp(0, crate::board::MAX_LAYERS_LIMIT as i64)
                as u8;
            let targets = AutoPaintTargets::parse_from_db(
                row.get::<String, _>("auto_paint_targets").as_str(),
            );
            let strategy = AutoPaintStrategy::from_db(
                row.get::<String, _>("auto_paint_strategy").as_str(),
            );
            let strategy_faction_id =
                u16::try_from(row.get::<i64, _>("auto_paint_strategy_faction_id").max(0))
                    .unwrap_or(0);
            let leader_user_id: i64 = row.get("leader_user_id");
            let allow_member_recolor = row.get::<i64, _>("allow_member_recolor") != 0;
            let is_vice_leader = row.get::<i64, _>("is_vice_leader") != 0;
            let can_recolor = leader_user_id == uid || is_vice_leader || allow_member_recolor;
            let can_zero_ap_recolor =
                mode == AutoPaintMode::Targeted && can_recolor && targets.has_any_custom_color();
            let reserve_ap = row
                .get::<i64, _>("auto_paint_reserve_ap")
                .clamp(0, MAX_AUTO_PAINT_RESERVE_AP);
            let initial_budget = compute_auto_paint_budget(cur_ap, reserve_ap);

            if initial_budget <= 0 && !can_zero_ap_recolor {
                continue;
            }
            if mode == AutoPaintMode::Targeted && targets.is_empty() {
                continue;
            }
            let user = AutoPaintUser {
                uid,
                uname: row.get("username"),
                cur_ap,
                initial_budget,
                mode,
                target_layers,
                targets,
                strategy,
                strategy_faction_id,
                can_recolor,
                fid,
                fid_i64,
                color_id: row
                    .get::<i64, _>("color_id")
                    .clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8,
            };
            // 色合わせも順番・走査枠には含める。連結追跡は通常手番か支援先に限る。
            if !user.recolor_only() {
                active_auto_paint_factions.insert(fid);
                if mode == AutoPaintMode::All && strategy != AutoPaintStrategy::Defend {
                    active_all_factions.insert(fid);
                }
                if mode != AutoPaintMode::All || strategy != AutoPaintStrategy::Defend {
                    proximity_consumers.insert(fid);
                }
                if user.targets.alliance_support != Some(false)
                    && !(mode == AutoPaintMode::All && strategy == AutoPaintStrategy::Defend)
                {
                    support_consumer_factions.insert(fid);
                }
            }
            users.push(user);
        }

        let prev_deferred = self.auto_paint_deferred_user_ids.lock().clone();
        if users.is_empty() {
            return Ok(AutoPaintSimulation::empty_with_development(
                cells_clone,
                painters_clone,
                development_clone,
            ));
        }
        prioritize_deferred_users(&mut users, &prev_deferred, |u| u.uid);
        let scan_round = self.auto_paint_scan_round.fetch_add(1, Ordering::Relaxed) as usize;
        let deferred_id_set: HashSet<i64> = prev_deferred.iter().copied().collect();
        let deferred_prefix_len = users
            .iter()
            .take_while(|u| deferred_id_set.contains(&u.uid))
            .count();

        let war_rows = match war_rows {
            _ if active_auto_paint_factions.is_empty() => Vec::new(),
            Some(rows) => rows,
            None => crate::db::wars::load_pairs(&self.pool, season_id).await
                .map_err(|e| format!("自動塗り戦争状態取得失敗: {e}"))?,
        };
        let mut wars = HashSet::new();
        for (a, b) in war_rows {
            if let (Ok(a), Ok(b)) = (u16::try_from(a), u16::try_from(b)) {
                // Tick 時点で滅亡確定した勢力との戦争は除外し、消滅予定の残留マスへ自動塗りが AP を浪費しないようにする
                if a != 0
                    && b != 0
                    && !pre_extinct_factions.contains(&a)
                    && !pre_extinct_factions.contains(&b)
                {
                    wars.insert(war_pair(a, b));
                }
            }
        }

        // 包囲陥落で滅亡が生じた場合は支援グループを除外条件付きで再構築する。
        let support = match tick_support {
            _ if active_auto_paint_factions.is_empty() => Default::default(),
            Some(snapshot) if pre_extinct_factions.is_empty() => snapshot,
            _ => crate::db::support::load(&self.pool, season_id, pre_extinct_factions)
                .await.map_err(|e| format!("自動塗り同盟支援取得失敗: {e}"))?,
        };
        let mut ally_colors = HashMap::new();
        let mut support_beneficiaries: Vec<i64> = Vec::new();
        let mut seen_groups = HashSet::new();
        let mut seen_beneficiaries: HashSet<u16> = HashSet::new();
        for (&(fid, target), owners) in &support {
            if target == 0 || !support_consumer_factions.contains(&fid)
                || !seen_groups.insert(owners.as_ptr() as usize) {
                continue;
            }
            for &owner in owners.iter() {
                if owner != 0 && seen_beneficiaries.insert(owner) {
                    support_beneficiaries.push(i64::from(owner));
                }
            }
        }
        if !support_beneficiaries.is_empty() {
            // 支援マップ上の全受益国（同盟外を含む保護国・宗主国）の色と既使用中核数を準備する
            let mut qb = sqlx::QueryBuilder::new(
                "SELECT id, color_id, initial_core_used FROM factions WHERE season_id = ",
            );
            qb.push_bind(season_id);
            qb.push(" AND id IN (");
            let mut separated = qb.separated(", ");
            for fid in &support_beneficiaries {
                separated.push_bind(*fid);
            }
            separated.push_unseparated(")");
            let rows: Vec<(u16, u8, u32)> = qb
                .build_query_as()
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
            for (fid, color, used) in rows {
                ally_colors.insert(fid, color);
                faction_core_used.insert(i64::from(fid), used);
            }
        }
        let pre_extinct_set = pre_extinct_factions.clone();
        let encirclement_clone = encirclement_snapshot.clone();
        let sim = tokio::task::spawn_blocking(move || {
            let mut tmp_board = Board::for_simulation_with_development(
                board_width,
                board_height,
                cells_clone,
                painters_clone,
                development_clone,
                encirclement_clone,
            );
            // 連結を追跡する勢力と、実際に支援索引を利用する操作者を分離する。
            // 平時一覧 `(actor, 0)` のみ1回ずつ参照し、敵別の参戦資格・支援可否は `tmp_board.support` にそのまま残す。
            let SupportTrackingIndex {
                extra_tracking_factions,
                support_allies_by_faction,
                supporters_by_ally,
                ..
            } = build_support_tracking_index(
                &support,
                &support_consumer_factions,
                &active_all_factions,
            );
            proximity_consumers.extend(extra_tracking_factions.iter().copied());
            active_auto_paint_factions.extend(extra_tracking_factions);
            tmp_board.support = support;
            if let Some(topo) = cached_topology {
                tmp_board.set_terrain_topology(topo);
            }

            let sim_started = Instant::now();
            let mut total_targeted_scanned_cells: usize = 0;

            let min_enemy_normal_raw = (((cost_cfg.claim_cost as f64)
                * cost_cfg.enemy_normal_multiplier
                - 1e-9)
                .ceil()
                .max(1.0) as i64)
                .min(i64::from(u16::MAX)) as u16;
            let max_normal_discount_pct = cost_cfg.encirclement_attack_discount_pct;
            let min_enemy_core_raw = (((cost_cfg.claim_cost as f64)
                * cost_cfg.enemy_core_multiplier
                - 1e-9)
                .ceil()
                .max(1.0) as i64)
                .min(i64::from(u16::MAX)) as u16;
            let min_enclave_cost = (cost_cfg.claim_cost as i64).max(1);

            // 1パスで全勢力の既存領土有無・中核数・自動塗り対象勢力の中核連結元・全体モード隣接候補を一括構築（O(盤面サイズ)）
            let AutoPaintPreprocessResult {
                has_sea,
                mut candidates_by_faction,
                owned_cells_by_faction,
                factions_with_territory,
                territory_counts,
                core_counts,
                is_core_connected,
                core_proximity_by_faction,
            } = if active_auto_paint_factions.is_empty() {
                AutoPaintPreprocessResult::default()
            } else {
                preprocess_for_consumers(
                    &tmp_board,
                    &active_auto_paint_factions,
                    &active_all_factions,
                    &proximity_consumers,
                    &wars,
                    &cost_cfg,
                    true,
                )
            };

            let mut supply_wars = HashSet::with_capacity(wars.len());
            let mut war_adj_by_faction: HashMap<u16, HashSet<u16>> = HashMap::new();
            for &(fa, fb) in &wars {
                if let (Ok(a), Ok(b)) = (u16::try_from(fa), u16::try_from(fb)) {
                    if a != 0 && b != 0 && a != b {
                        supply_wars.insert(crate::board::war_pair_u16(a, b));
                        war_adj_by_faction.entry(a).or_default().insert(b);
                        war_adj_by_faction.entry(b).or_default().insert(a);
                    }
                }
            }

            let cfg = SimConfig {
                ally_colors,
                cost_cfg,
                rules_cfg,
                wars,
                war_adj_by_faction,
                active_all_factions,
                active_auto_paint_factions,
                sim_started,
                scan_round,
                min_enemy_normal_raw,
                max_normal_discount_pct,
                min_enemy_core_raw,
                min_enclave_cost,
            };
            let mut world = SimWorld {
                has_sea,
                beneficiaries: crate::board::port_beneficiaries(&tmp_board.support),
                board: tmp_board,
                is_core_connected,
                core_proximity_by_faction,
                dirty_connectivity_factions: HashSet::new(),
                faction_core_used,
                owned_cells_by_faction,
                factions_with_territory,
                territory_counts,
                core_counts,
                supply_wars,
                extinct_set: pre_extinct_set,
                extinct_factions: Vec::new(),
                changed_cells: Vec::new(),
                captured_enemy_cells: HashMap::new(),
                #[cfg(test)]
                connectivity_recompute_calls: Vec::new(),
                #[cfg(test)]
                candidate_rebuild_calls: Vec::new(),
            };
            let mut caches = SimCaches::default();
            let mut dirty_shared_candidates: HashSet<u16> = HashSet::new();

            let mut user_updates: Vec<AutoPaintUserUpdate> = Vec::new();
            let mut core_increments: HashMap<i64, i64> = HashMap::new();
            let mut stats_changed = false;
            let mut painted_factions: HashSet<i64> = HashSet::new();

            let mut rng = rand::thread_rng();
            // 前回時間打ち切り繰越ユーザーは先頭順を維持し、非繰越ユーザーのみ全体シャッフルしてから各グループ内の同一勢力を目標層数昇順に保つ
            if deferred_prefix_len < users.len() {
                users[deferred_prefix_len..].shuffle(&mut rng);
            }
            let mut indices_by_faction: HashMap<u16, Vec<usize>> = HashMap::new();
            for (idx, u) in users.iter().enumerate() {
                indices_by_faction.entry(u.fid).or_default().push(idx);
            }
            for idxs in indices_by_faction.values() {
                if idxs.len() <= 1 {
                    continue;
                }
                // 繰越グループ・非繰越グループごとに O(k log k) 安定ソートし、サイクル分解でインプレース配置する
                let split = idxs.partition_point(|&i| i < deferred_prefix_len);
                for grp in [&idxs[..split], &idxs[split..]] {
                    if grp.len() <= 1 {
                        continue;
                    }
                    let mut order: Vec<usize> = (0..grp.len()).collect();
                    order.sort_by_key(|&pos| {
                        let u = &users[grp[pos]];
                        (
                            u.mode == AutoPaintMode::All && u.strategy == AutoPaintStrategy::Defend,
                            effective_auto_paint_reinforce_limit(
                                u.target_layers,
                                cfg.rules_cfg.max_layers,
                            ),
                        )
                    });
                    let mut visited = vec![false; grp.len()];
                    for start in 0..grp.len() {
                        if visited[start] || order[start] == start {
                            visited[start] = true;
                            continue;
                        }
                        let mut cur = start;
                        visited[cur] = true;
                        loop {
                            let next = order[cur];
                            if next == start {
                                break;
                            }
                            users.swap(grp[cur], grp[next]);
                            cur = next;
                            visited[cur] = true;
                        }
                    }
                }
            }

            // 抽選の先頭と勢力内の優先順位を維持し、近い順番の同勢力だけをまとめる。
            // 繰越ユーザーの順番は変更しない。
            for group in users[deferred_prefix_len..].chunks_mut(4) {
                let mut first = [0u16; 4];
                for (i, user) in group.iter().enumerate() {
                    first[i] = user.fid;
                }
                group.sort_by_key(|u| first.iter().position(|&fid| fid == u.fid));
            }

            let mut remaining_targeted_users: usize = users
                .iter()
                .filter(|u| u.mode == AutoPaintMode::Targeted)
                .count();

            let mut deferred_next: Vec<i64> = Vec::new();
            let mut user_iter = users.into_iter();
            while let Some(user) = user_iter.next() {
                if cfg.is_tick_budget_exceeded() {
                    tracing::warn!(
                        "自動塗りティックが処理時間バジェット上限に到達したため残りのユーザーを次回へ見送りました (elapsed_ms={}, scanned_cells={})",
                        cfg.sim_started.elapsed().as_millis(),
                        total_targeted_scanned_cells
                    );
                    deferred_next.push(user.uid);
                    deferred_next.extend(user_iter.map(|u| u.uid));
                    break;
                }
                let targeted_divisor = if user.mode == AutoPaintMode::Targeted {
                    let d = remaining_targeted_users.max(1);
                    remaining_targeted_users = remaining_targeted_users.saturating_sub(1);
                    d
                } else {
                    1
                };
                // 同一ティック内の先行メンバーによって滅亡済みとなった勢力はスキップ
                if world.extinct_set.contains(&user.fid) {
                    continue;
                }

                let (effective_strategy, effective_target_fid) =
                    resolve_effective_strategy(&cfg, &world.extinct_set, &user);
                let is_defend_only = user.mode == AutoPaintMode::All
                    && effective_strategy == AutoPaintStrategy::Defend;

                // 失地・橋切断による中核連結の再計算を必要な利用者だけ先にそろえ、
                // 全域候補は消費直前に最新連結性から1回だけ更新する。
                let support_enabled = user.targets.alliance_support != Some(false);
                let budget_exceeded = prepare_user_connectivity_and_candidates(
                    &cfg,
                    &mut world,
                    &user,
                    support_enabled,
                    is_defend_only,
                    &support_allies_by_faction,
                    &supporters_by_ally,
                    &mut dirty_shared_candidates,
                    &mut candidates_by_faction,
                );
                if budget_exceeded {
                    deferred_next.push(user.uid);
                    deferred_next.extend(user_iter.map(|u| u.uid));
                    break;
                }

                let user_reinforce_limit = effective_auto_paint_reinforce_limit(
                    user.target_layers,
                    cfg.rules_cfg.max_layers,
                );

                let mut turn = UserTurnState::new(user.initial_budget, user.cur_ap);

                world.board.disable_alliance_support = user.targets.alliance_support == Some(false);
                match user.mode {
                    AutoPaintMode::All => {
                        // 同一勢力のメンバー間で候補リスト・優先度管理を共有する。
                        // 防衛専用勢力には拡張候補を作らないため、空エントリ挿入も避ける。
                        let mut empty_candidates;
                        let candidates = if effective_strategy == AutoPaintStrategy::Defend {
                            empty_candidates = FactionCandidates::default();
                            candidates_by_faction
                                .get_mut(&user.fid)
                                .unwrap_or(&mut empty_candidates)
                        } else {
                            candidates_by_faction.entry(user.fid).or_default()
                        };
                        run_all_mode_for_user(
                            &cfg,
                            &mut world,
                            &mut caches,
                            &user,
                            user_reinforce_limit,
                            effective_strategy,
                            effective_target_fid,
                            candidates,
                            &mut turn,
                            &mut rng,
                        );
                    }
                    AutoPaintMode::Targeted => {
                        let shared_candidates = if !user.recolor_only()
                            && cfg.active_all_factions.contains(&user.fid)
                        {
                            Some(candidates_by_faction.entry(user.fid).or_default())
                        } else {
                            None
                        };
                        run_targeted_mode_for_user(
                            &cfg,
                            &mut world,
                            &mut caches,
                            &user,
                            user_reinforce_limit,
                            targeted_divisor,
                            &mut total_targeted_scanned_cells,
                            shared_candidates,
                            &mut turn,
                            &mut rng,
                        );
                    }
                }

                world.board.disable_alliance_support = false;
                // 色合わせ・重ね塗りだけなら盤面ティックの勢力集計をそのまま使える。
                stats_changed |= !turn.acquired_cells.is_empty()
                    || !turn.extinct_cleared_events.is_empty();
                let mut cleared = turn.extinct_cleared_events;
                for (owner, cells) in turn.acquired_cells {
                    painted_factions.insert(i64::from(owner));
                    // 獲得による連結性は差分反映済みのため、全域BFSではなく候補更新のみ予約する。
                    if owner != user.fid && cfg.active_all_factions.contains(&owner) {
                        dirty_shared_candidates.insert(owner);
                    }
                    propagate_turn_events_to_other_factions(
                        &cfg, &world, owner, std::mem::take(&mut cleared), cells, &mut candidates_by_faction,
                    );
                }

                if turn.remaining_ap != user.cur_ap || turn.recolored > 0 {
                    let enemy_captured_cells = turn
                        .enemy_captured_collectors
                        .into_iter()
                        .map(|(pair, col)| (pair, col.cells))
                        .collect();
                    user_updates.push(AutoPaintUserUpdate {
                        uid: user.uid,
                        username: user.uname,
                        faction_id: user.fid_i64,
                        used_ap: user.cur_ap - turn.remaining_ap,
                        painted: turn.painted,
                        reinforced: turn.reinforced,
                        recolored: turn.recolored,
                        war_captures: turn.war_captures,
                        painted_cells: turn.painted_collector.cells,
                        recolored_cells: turn.recolored_collector.cells,
                        enemy_captured_cells,
                    });
                }
                for (fid, added) in turn.core_added {
                    if added > 0 { *core_increments.entry(fid).or_default() += added; }
                }
            }

            let painter_dirty_cids = world.board.take_painter_dirty_chunks();
            let development_dirty_cids = world.board.take_development_dirty_chunks();
            let captured_enemy_cells = world
                .captured_enemy_cells
                .into_iter()
                .map(|(k, v)| (k, (v.cells, v.total_count)))
                .collect();
            AutoPaintSimulation {
                stats_changed,
                updated_cells: world.board.cells,
                updated_painters: world.board.cell_painters,
                updated_development: world.board.cell_development,
                updated_encirclement: Some(world.board.cell_encirclement.into_map()),
                painter_dirty_cids,
                development_dirty_cids,
                changed_cells: world.changed_cells,
                user_updates,
                core_increments,
                painted_factions,
                captured_enemy_cells,
                extinct_factions: world.extinct_factions,
                deferred_user_ids: deferred_next,
            }
        })
        .await
        .map_err(|e| format!("自動塗り計算タスク失敗: {}", e))?;

        Ok(sim)
    }

    /// 自動塗りを有効にしているプレイヤーの温存額を超えるAPで隣接マスを自動塗抹する
    #[cfg(test)]
    pub(crate) async fn run_auto_paint_tick(
        &self,
        season_id: i64,
    ) -> Result<Vec<(u16, u16, crate::board::Cell)>, String> {
        let (board_width, board_height, cells_clone, painters_clone, encirclement_clone) = {
            let board = self.board.read();
            (
                board.width,
                board.height,
                board.cells.clone(),
                board.cell_painters.clone(),
                board.cell_encirclement.clone(),
            )
        };
        let empty_pre_extinct = HashSet::new();
        let sim = self
            .simulate_auto_paint(
                season_id,
                board_width,
                board_height,
                cells_clone,
                painters_clone,
                &encirclement_clone,
                None,
                &empty_pre_extinct,
            )
            .await?;

        let extinct_set: HashSet<i64> = sim
            .extinct_factions
            .iter()
            .map(|&(d, _, _)| d as i64)
            .collect();

        let mut any_extinction_loot = false;
        if !sim.user_updates.is_empty()
            || !sim.core_increments.is_empty()
            || !sim.painted_factions.is_empty()
            || !sim.extinct_factions.is_empty()
        {
            let mut tx = begin_immediate(&self.pool)
                .await
                .map_err(|e| format!("自動塗りDB更新開始失敗: {}", e))?;
            Self::persist_auto_paint_in_tx(&mut tx, season_id, &sim, &HashMap::new(), &extinct_set)
                .await?;
            for &fid in &sim.painted_factions {
                if extinct_set.contains(&fid) {
                    continue;
                }
                sqlx::query("UPDATE factions SET ever_had_territory = 1 WHERE id = ?")
                    .bind(fid)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("自動塗り領土履歴更新失敗: {}", e))?;
            }
            let extinct_tick = i64::from(self.current_tick_number());
            for &(def_fid, att_fid, _) in &sim.extinct_factions {
                let victim_row: Option<(String, i64)> = sqlx::query_as(
                    "SELECT name, points FROM factions WHERE id = ? AND season_id = ?",
                )
                .bind(def_fid as i64)
                .bind(season_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| format!("自動塗り滅亡勢力ポイント取得失敗: {}", e))?;
                let (victim_name, victim_points) =
                    victim_row.unwrap_or_else(|| (format!("勢力#{def_fid}"), 0));
                crate::db::dissolve_faction_in_tx_at_tick(&mut tx, season_id, def_fid as i64, extinct_tick)
                    .await
                    .map_err(|e| format!("自動塗り滅亡勢力解散失敗: {}", e))?;
                let loot = crate::board::extinction_point_loot(victim_points);
                if loot > 0 && att_fid > 0 && !extinct_set.contains(&(att_fid as i64)) {
                    let att_name: String = sqlx::query_scalar(
                        "SELECT name FROM factions WHERE id = ? AND season_id = ?",
                    )
                    .bind(att_fid as i64)
                    .bind(season_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| format!("自動塗り滅亡報酬勢力名取得失敗: {}", e))?
                    .unwrap_or_else(|| format!("勢力#{att_fid}"));
                    sqlx::query(
                        "UPDATE factions SET points = CASE WHEN points >= 9223372036854775807 - ? THEN 9223372036854775807 ELSE points + ? END WHERE id = ? AND season_id = ? AND is_extinct = 0",
                    )
                    .bind(loot)
                    .bind(loot)
                    .bind(att_fid as i64)
                    .bind(season_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("自動塗り滅亡報酬加算失敗: {}", e))?;
                    let point_unit = self.current_point_unit();
                    let summary = format!(
                        "滅亡報酬：「{}」が「{}」から {}{} 獲得",
                        att_name, victim_name, loot, point_unit
                    );
                    insert_player_log(
                        &mut *tx,
                        PlayerLogInput::new(season_id, 0, "システム", att_fid as i64, "faction", &summary)
                            .with_target(def_fid as i64),
                    )
                    .await
                    .map_err(|e| format!("自動塗り滅亡報酬ログ記録失敗: {}", e))?;
                    any_extinction_loot = true;
                }
            }
            tx.commit()
                .await
                .map_err(|e| format!("自動塗りDBコミット失敗: {}", e))?;
        }
        if any_extinction_loot {
            self.invalidate_factions_cache();
            self.broadcast_event_frame(encode_event_json(r#"{"type":"faction_points_updated"}"#));
        }
        *self.auto_paint_deferred_user_ids.lock() = sim.deferred_user_ids;

        // DB コミット成功後にメモリ上の盤面へ反映する（DB失敗時は盤面を変更しない）
        if !sim.changed_cells.is_empty() || !sim.painter_dirty_cids.is_empty() {
            let mut board = self.board.write();
            board.apply_cell_diffs_in_place(&sim.changed_cells);
            let mut dirty_cids = std::collections::BTreeSet::new();
            for &(x, y, _) in &sim.changed_cells {
                board.mark_chunk_dirty(x as usize, y as usize);
                dirty_cids.insert(board.chunk_id(x as usize, y as usize));
            }
            board.cell_painters = sim.updated_painters;
            if let Some(updated_enc) = sim.updated_encirclement {
                board.cell_encirclement = updated_enc.into();
            }
            board.record_painted_user_ids(
                sim.user_updates
                    .iter()
                    .filter(|u| u.painted > 0 || u.reinforced > 0 || u.recolored > 0)
                    .filter_map(|u| u32::try_from(u.uid).ok()),
            );
            board.mark_painter_chunk_dirty_ids(&sim.painter_dirty_cids);
            let cids: Vec<usize> = dirty_cids.into_iter().collect();
            board.mark_index_dirty_ids(&cids);
        }

        Ok(sim.changed_cells)
    }
}

#[cfg(test)]
pub(super) mod connectivity_scheduling_tests {
    use super::*;
    use crate::board::{Board, CostConfig, EvaluatedAction, ActionKind};
    use crate::state::auto_paint::preprocess::preprocess_auto_paint_board;
    use rand::SeedableRng;

    pub(in crate::state::auto_paint) fn make_user(
        uid: i64,
        fid: u16,
        mode: AutoPaintMode,
        strategy: AutoPaintStrategy,
        support: Option<bool>,
        cur_ap: i64,
    ) -> AutoPaintUser {
        let mut targets = AutoPaintTargets::default();
        targets.alliance_support = support;
        AutoPaintUser {
            uid,
            uname: format!("u{uid}"),
            cur_ap,
            initial_budget: cur_ap,
            mode,
            target_layers: 2,
            targets,
            strategy,
            strategy_faction_id: 0,
            can_recolor: false,
            fid,
            fid_i64: i64::from(fid),
            color_id: fid as u8,
        }
    }

    pub(in crate::state::auto_paint) fn make_world_and_cfg(
        board: Board,
        active_auto_paint_factions: HashSet<u16>,
        active_all_factions: HashSet<u16>,
        wars: HashSet<(i64, i64)>,
        ally_colors: HashMap<u16, u8>,
    ) -> (SimConfig, SimWorld, HashMap<u16, FactionCandidates>) {
        let cost_cfg = CostConfig::default();
        let rules_cfg = GameRulesConfig::default();
        let pre = preprocess_auto_paint_board(
            &board,
            &active_auto_paint_factions,
            &active_all_factions,
            &wars,
            &cost_cfg,
            false,
        );
        let cfg = SimConfig {
            ally_colors,
            cost_cfg,
            rules_cfg,
            wars,
            war_adj_by_faction: HashMap::new(),
            active_all_factions,
            active_auto_paint_factions,
            sim_started: Instant::now(),
            scan_round: 0,
            min_enemy_normal_raw: 1,
            max_normal_discount_pct: 0,
            min_enemy_core_raw: 1,
            min_enclave_cost: 1,
        };
        let world = SimWorld {
            has_sea: pre.has_sea,
            beneficiaries: crate::board::port_beneficiaries(&board.support),
            board,
            is_core_connected: pre.is_core_connected,
            core_proximity_by_faction: pre.core_proximity_by_faction,
            dirty_connectivity_factions: HashSet::new(),
            faction_core_used: HashMap::new(),
            owned_cells_by_faction: pre.owned_cells_by_faction,
            factions_with_territory: pre.factions_with_territory,
            territory_counts: pre.territory_counts,
            core_counts: pre.core_counts,
            supply_wars: cfg.wars.iter().map(|&(a, b)| crate::board::war_pair_u16(a as u16, b as u16)).collect(),
            extinct_set: HashSet::new(),
            extinct_factions: Vec::new(),
            changed_cells: Vec::new(),
            captured_enemy_cells: HashMap::new(),
            connectivity_recompute_calls: Vec::new(),
            candidate_rebuild_calls: Vec::new(),
        };
        (cfg, world, pre.candidates_by_faction)
    }

    #[test]
    fn default_defends_friendly_borders_only_after_expansion_runs_out() {
        // 同盟支援OFFで友好国だけと接する場合に限り、国境から離れた自領も防衛する。
        for (support, neighbor, empty, claim_cost, expected) in [
            (false, 2, None, 1, (0, 2, 2)),
            (true, 2, None, 1, (0, 0, 4)),
            (false, 0, None, 1, (0, 0, 4)),
            (false, 2, Some(509), 1, (1, 3, 0)),
            (false, 2, Some(509), 5, (0, 0, 4)),
        ] {
            let mut terrain = vec![0; 50 * 50];
            terrain[510..=511].fill(1);
            if neighbor != 0 { terrain[512] = 1; }
            if let Some(i) = empty { terrain[i] = 1; }
            let mut board = Board::from_terrain(50, 50, &terrain);
            for (idx, fid) in [(510, 1), (511, 1), (512, neighbor)] {
                if fid == 0 { continue; }
                board.cells[idx].faction_id = fid;
                board.cells[idx].layers = 1;
                board.cells[idx].set_core(true);
            }
            board.support.insert((1, 0), std::sync::Arc::from([1, 2]));
            board.disable_alliance_support = !support;
            let (mut cfg, mut world, mut candidates) = make_world_and_cfg(
                board, HashSet::from([1]), HashSet::from([1]), HashSet::new(), HashMap::new(),
            );
            cfg.cost_cfg.claim_cost = claim_cost;
            cfg.cost_cfg.reinforce_cost = 1;
            let user = make_user(1, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(support), 4);
            let mut turn = UserTurnState::new(4, 4);
            run_all_mode_for_user(
                &cfg, &mut world, &mut SimCaches::default(), &user, 2, AutoPaintStrategy::Default,
                None, candidates.get_mut(&1).unwrap(), &mut turn, &mut rand::rngs::StdRng::seed_from_u64(42),
            );
            assert_eq!(
                (turn.painted - turn.reinforced, turn.reinforced, turn.remaining_ap), expected,
                "support={support}, neighbor={neighbor}, empty={empty:?}, cost={claim_cost}",
            );
        }
    }

    #[test]
    fn auto_paint_default_skips_friendly_only_cells_even_without_support() {
        // 自領2マスは両方とも同盟国に接し、右端のみ別の勢力にも接する。
        let mut terrain = vec![0; 50 * 50];
        for i in [510, 511, 512, 560] { terrain[i] = 1; }
        let mut board = Board::from_terrain(50, 50, &terrain);
        for (idx, fid) in [(510, 1), (511, 1), (512, 3), (560, 2)] {
            board.cells[idx].faction_id = fid;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
        }
        board.support.insert((1, 0), std::sync::Arc::from([1, 2]));
        board.disable_alliance_support = true;
        let (mut cfg, mut world, mut candidates) = make_world_and_cfg(
            board, HashSet::from([1]), HashSet::from([1]), HashSet::new(), HashMap::new(),
        );
        cfg.cost_cfg.reinforce_cost = 1;
        let user = make_user(1, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(false), 10);
        let mut turn = UserTurnState::new(10, 10);
        run_all_mode_for_user(
            &cfg, &mut world, &mut SimCaches::default(), &user, 2, AutoPaintStrategy::Default,
            None, candidates.get_mut(&1).unwrap(), &mut turn, &mut rand::rngs::StdRng::seed_from_u64(42),
        );
        assert_eq!(world.board.cells[510].layers, 1);
        assert_eq!(world.board.cells[511].layers, 2);
        assert_eq!(turn.remaining_ap, 9);
    }

    #[test]
    fn auto_paint_default_splits_remaining_ap_at_first_contact() {
        for (enemy, claims, layers) in [(565, 6, 4), (568, 8, 2), (561, 3, 7)] {
            check_contact(enemy, claims, layers);
        }
    }

    // 一本道で4歩目・7歩目・開始時から斜めに接する。接触時の残りAPの25%を切り上げて拡張する。
    fn check_contact(enemy: usize, claims: usize, layers: i32) {
        let mut terrain = vec![0; 50 * 50];
        terrain[510..=524].fill(1);
        terrain[enemy] = 1;
        let mut board = Board::from_terrain(50, 50, &terrain);
        for (idx, fid) in [(510, 1), (enemy, 2)] {
            board.cells[idx].faction_id = fid;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
        }
        let (mut cfg, mut world, mut candidates) = make_world_and_cfg(
            board, HashSet::from([1]), HashSet::from([1]), HashSet::new(), HashMap::new(),
        );
        cfg.rules_cfg.max_layers = 10;
        cfg.cost_cfg.claim_cost = 1;
        cfg.cost_cfg.reinforce_cost = 1;
        cfg.cost_cfg.core_distance_rate = 0.0;
        let user = make_user(1, 1, AutoPaintMode::All, AutoPaintStrategy::Default, None, 10);
        let mut turn = UserTurnState::new(10, 10);
        run_all_mode_for_user(
            &cfg, &mut world, &mut SimCaches::default(), &user, 10, AutoPaintStrategy::Default,
            None, candidates.get_mut(&1).unwrap(), &mut turn, &mut rand::rngs::StdRng::seed_from_u64(42),
        );
        assert_eq!(turn.acquired_cells[&1].len(), claims);
        assert_eq!(turn.reinforced as i32, layers);
        assert_eq!(turn.remaining_ap, 0);
    }

    #[test]
    fn support_acquisitions_do_not_schedule_full_connectivity_recompute() {
        let terrain = vec![1u8; 50 * 50];
        let mut board = Board::from_terrain(50, 50, &terrain);
        // 勢力2の中核と隣接マス
        let core_idx = board.idx(4, 4);
        board.cells[core_idx].faction_id = 2;
        board.cells[core_idx].layers = 1;
        board.cells[core_idx].set_core(true);
        // 勢力1（支援者）の中核
        let s1_idx = board.idx(1, 1);
        board.cells[s1_idx].faction_id = 1;
        board.cells[s1_idx].layers = 1;
        board.cells[s1_idx].set_core(true);
        board.support.insert((1, 0), std::sync::Arc::from([2u16]));

        let active_auto: HashSet<u16> = [1, 2].into_iter().collect();
        let active_all: HashSet<u16> = [1, 2].into_iter().collect();
        let ally_colors: HashMap<u16, u8> = [(1, 1), (2, 2)].into_iter().collect();
        board.cells[2499].faction_id = 300;
        board.cell_encirclement.insert(2499, crate::board::CellEncirclement { owner_faction_id: 300, ticks: 1 });
        let wars = (10..110).map(|id| (id, 200)).collect();
        let (cfg, mut world, mut candidates_by_faction) =
            make_world_and_cfg(board, active_auto, active_all, wars, ally_colors);
        let original = world.supply_wars.clone();
        assert_eq!(original.len(), 100);
        let mut caches = SimCaches::default();
        let mut dirty_shared_candidates: HashSet<u16> = HashSet::new();
        let support_allies: HashMap<u16, Vec<u16>> = [(1, vec![2])].into_iter().collect();
        let supporters_by_ally: HashMap<u16, Vec<u16>> = [(2, vec![1])].into_iter().collect();

        // 100交戦と無関係な包囲履歴を維持し、支援取得30回で同じ交戦集合を使う。
        for tx in 5..35 {
            let uid = 100 + tx as i64;
            let ty = 4;
            let supporter = make_user(uid, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(true), 10);
            let mut turn = UserTurnState::new(10, 10);
            let eval = EvaluatedAction {
                kind: ActionKind::ClaimNeutral,
                cost: 1,
                target_faction: 0,
                is_enclave: false,
                custom_color: None,
                reinforce_target: None,
                support_owner: Some(2),
            };
            world
                .commit_acquisition(&cfg, &mut caches, &supporter, tx, ty, 2, eval, None, false, &mut turn)
                .expect("beneficiary color must exist");
            assert!(world.is_core_connected[world.board.idx(tx, ty)]);
            for (owner, _cells) in turn.acquired_cells {
                if owner != supporter.fid && cfg.active_all_factions.contains(&owner) {
                    dirty_shared_candidates.insert(owner);
                }
            }
        }

        assert_eq!(world.supply_wars, original);
        let group: std::sync::Arc<[u16]> = std::sync::Arc::from([10, 11, 12]);
        for enemy in 200..220 { world.board.support.insert((11, enemy), group.clone()); }
        let groups = world.board.support.values().map(|ids| ids.as_ptr()).collect::<HashSet<_>>().len();
        assert_eq!(world.remove_supply_participant(500), groups);
        assert!(std::sync::Arc::ptr_eq(&group, &world.board.support[&(11, 200)]));
        assert_eq!(world.remove_supply_participant(10), groups);
        for enemy in 200..220 {
            assert!(std::sync::Arc::ptr_eq(&world.board.support[&(11, 200)], &world.board.support[&(11, enemy)]));
        }
        assert_eq!(world.supply_wars.len(), 99);
        assert!(!world.supply_wars.contains(&(10, 200)));
        assert_eq!(&*world.board.support[&(11, 200)], &[11, 12]);
        assert!(world.dirty_connectivity_factions.is_empty());
        assert!(dirty_shared_candidates.contains(&2));

        // その後、味方(勢力2)の手番が来ても全域探索は0回で、共有候補だけ1回更新される
        let ally_user = make_user(201, 2, AutoPaintMode::All, AutoPaintStrategy::Default, Some(true), 10);
        let budget_exceeded = prepare_user_connectivity_and_candidates(
            &cfg,
            &mut world,
            &ally_user,
            true,
            false,
            &support_allies,
            &supporters_by_ally,
            &mut dirty_shared_candidates,
            &mut candidates_by_faction,
        );
        assert!(!budget_exceeded);
        assert!(world.connectivity_recompute_calls.is_empty());
        assert_eq!(world.candidate_rebuild_calls, vec![2]);
        assert!(!dirty_shared_candidates.contains(&2));
    }

    #[test]
    fn defend_only_leaves_dirty_flags_and_subsequent_support_on_recomputes_both_before_candidates() {
        let terrain = vec![1u8; 50 * 50];
        let mut board = Board::from_terrain(50, 50, &terrain);
        // 勢力1（防衛→全域支援ON）
        let p1 = board.idx(1, 1);
        board.cells[p1].faction_id = 1;
        board.cells[p1].layers = 1;
        board.cells[p1].set_core(true);
        // 勢力2（味方）：(4,4)が中核、(5,4)が橋、(6,4)が橋先の領土
        for (x, y, is_core) in [(4, 4, true), (5, 4, false), (6, 4, false)] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 2;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(is_core);
        }
        board.support.insert((1, 0), std::sync::Arc::from([2u16]));

        let active_auto: HashSet<u16> = [1, 2].into_iter().collect();
        let active_all: HashSet<u16> = [1, 2].into_iter().collect();
        let ally_colors: HashMap<u16, u8> = [(1, 1), (2, 2)].into_iter().collect();
        let (cfg, mut world, mut candidates_by_faction) =
            make_world_and_cfg(board, active_auto, active_all, HashSet::new(), ally_colors);
        let mut caches = SimCaches::default();
        let mut dirty_shared_candidates: HashSet<u16> = HashSet::new();
        let support_allies: HashMap<u16, Vec<u16>> = [(1, vec![2])].into_iter().collect();
        let supporters_by_ally: HashMap<u16, Vec<u16>> = [(2, vec![1])].into_iter().collect();

        // 勢力2の橋(5,4)を切断して勢力1と勢力2の両方を要再計算状態にする
        let bridge_idx = world.board.idx(5, 4);
        world.board.cells[bridge_idx].faction_id = 0;
        world.board.cells[bridge_idx].layers = 0;
        world.dirty_connectivity_factions.insert(1);
        world.dirty_connectivity_factions.insert(2);

        // ② 防衛のみのユーザーは味方も自国も全域探索せず、未処理印を残したまま自領強化できる
        let defender = make_user(10, 1, AutoPaintMode::All, AutoPaintStrategy::Defend, Some(true), 10);
        assert!(!prepare_user_connectivity_and_candidates(
            &cfg,
            &mut world,
            &defender,
            true,
            true,
            &support_allies,
            &supporters_by_ally,
            &mut dirty_shared_candidates,
            &mut candidates_by_faction,
        ));
        assert!(world.connectivity_recompute_calls.is_empty());
        assert!(world.candidate_rebuild_calls.is_empty());
        assert!(world.dirty_connectivity_factions.contains(&1));
        assert!(world.dirty_connectivity_factions.contains(&2));
        let mut def_turn = UserTurnState::new(10, 10);
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        run_all_mode_for_user(
            &cfg,
            &mut world,
            &mut caches,
            &defender,
            2,
            AutoPaintStrategy::Defend,
            None,
            candidates_by_faction.entry(1).or_default(),
            &mut def_turn,
            &mut rng,
        );
        assert!(def_turn.reinforced > 0);
        assert!(def_turn.remaining_ap < 10);

        // ③ 後続の全域・支援ONは、自国・味方の両方の連結再計算を先に終えてから候補を1回だけ再構築する
        let all_supporter = make_user(11, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(true), 10);
        assert!(!prepare_user_connectivity_and_candidates(
            &cfg,
            &mut world,
            &all_supporter,
            true,
            false,
            &support_allies,
            &supporters_by_ally,
            &mut dirty_shared_candidates,
            &mut candidates_by_faction,
        ));
        assert_eq!(world.connectivity_recompute_calls, vec![1, 2]);
        assert_eq!(world.candidate_rebuild_calls, vec![1]);
        assert!(!world.is_core_connected[world.board.idx(6, 4)]);
        assert!(world.is_core_connected[world.board.idx(4, 4)]);
        assert!(world.dirty_connectivity_factions.is_empty());
        assert!(!dirty_shared_candidates.contains(&1));
    }

    #[test]
    fn targeted_support_on_recomputes_connectivity_and_keeps_shared_candidates_dirty() {
        let terrain = vec![1u8; 50 * 50];
        let mut board = Board::from_terrain(50, 50, &terrain);
        let p1 = board.idx(1, 1);
        board.cells[p1].faction_id = 1;
        board.cells[p1].layers = 1;
        board.cells[p1].set_core(true);
        for (x, y, is_core) in [(4, 4, true), (5, 4, false), (6, 4, false)] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 2;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(is_core);
        }
        board.support.insert((1, 0), std::sync::Arc::from([2u16]));

        let active_auto: HashSet<u16> = [1, 2].into_iter().collect();
        let active_all: HashSet<u16> = [1, 2].into_iter().collect();
        let ally_colors: HashMap<u16, u8> = [(1, 1), (2, 2)].into_iter().collect();
        let (cfg, mut world, mut candidates_by_faction) =
            make_world_and_cfg(board, active_auto, active_all, HashSet::new(), ally_colors);
        let mut dirty_shared_candidates: HashSet<u16> = HashSet::new();
        let support_allies: HashMap<u16, Vec<u16>> = [(1, vec![2])].into_iter().collect();
        let supporters_by_ally: HashMap<u16, Vec<u16>> = [(2, vec![1])].into_iter().collect();

        let bridge_idx = world.board.idx(5, 4);
        world.board.cells[bridge_idx].faction_id = 0;
        world.board.cells[bridge_idx].layers = 0;
        world.dirty_connectivity_factions.insert(2);

        let targeted_user = make_user(20, 1, AutoPaintMode::Targeted, AutoPaintStrategy::Default, Some(true), 10);
        assert!(!prepare_user_connectivity_and_candidates(
            &cfg,
            &mut world,
            &targeted_user,
            true,
            false,
            &support_allies,
            &supporters_by_ally,
            &mut dirty_shared_candidates,
            &mut candidates_by_faction,
        ));
        assert_eq!(world.connectivity_recompute_calls, vec![2]);
        assert!(world.candidate_rebuild_calls.is_empty());
        assert!(!world.is_core_connected[world.board.idx(6, 4)]);
        assert!(dirty_shared_candidates.contains(&1));
        assert!(dirty_shared_candidates.contains(&2));
    }

    #[test]
    fn support_tracking_index_visits_only_peace_entry_of_active_consumers() {
        let mut support = crate::db::support::Support::new();
        // 同盟 {1, 2, 3} に複数の敵(10, 11, 12)と部分参戦の記録がある想定
        let all_members: std::sync::Arc<[u16]> = std::sync::Arc::from([1u16, 2, 3, 2]);
        for member in [1u16, 2, 3] {
            support.insert((member, 0), std::sync::Arc::clone(&all_members));
        }
        // 敵10には1と2が参戦、敵11には1と3が参戦、敵12には1と2と3が参戦
        support.insert((1, 10), std::sync::Arc::from([1u16, 2]));
        support.insert((2, 10), std::sync::Arc::from([1u16, 2]));
        support.insert((1, 11), std::sync::Arc::from([1u16, 3]));
        support.insert((3, 11), std::sync::Arc::from([1u16, 3]));
        support.insert((1, 12), std::sync::Arc::from([1u16, 2, 3]));
        support.insert((2, 12), std::sync::Arc::from([1u16, 2, 3]));
        support.insert((3, 12), std::sync::Arc::from([1u16, 2, 3]));

        // 勢力1: 全域OFF + 範囲ON の混在 -> 利用勢力に入る
        // 勢力2: 全域・支援未指定(None=ON) -> 利用勢力に入る
        // 勢力3: 全域OFFのみ -> 利用勢力に入らない
        let users = vec![
            make_user(1, 1, AutoPaintMode::All, AutoPaintStrategy::Default, Some(false), 10),
            make_user(2, 1, AutoPaintMode::Targeted, AutoPaintStrategy::Default, Some(true), 10),
            make_user(3, 2, AutoPaintMode::All, AutoPaintStrategy::Default, None, 10),
            make_user(4, 3, AutoPaintMode::All, AutoPaintStrategy::Default, Some(false), 10),
        ];
        let mut active_all = HashSet::new();
        let mut consumers = HashSet::new();
        for u in &users {
            if u.mode == AutoPaintMode::All && u.strategy != AutoPaintStrategy::Defend {
                active_all.insert(u.fid);
            }
            if u.targets.alliance_support != Some(false)
                && !(u.mode == AutoPaintMode::All && u.strategy == AutoPaintStrategy::Defend)
            {
                consumers.insert(u.fid);
            }
        }
        assert_eq!(consumers, [1, 2].into_iter().collect());

        let idx = build_support_tracking_index(&support, &consumers, &active_all);
        // 敵別エントリを展開せず、利用勢力(1, 2)の平時エントリのみ各1回訪問する
        assert_eq!(idx.visited_entries, 2);
        // 連結追跡対象に勢力3は追加されるが、逆引きの操作者(actor)には入らない
        assert_eq!(idx.extra_tracking_factions, [1, 2, 3].into_iter().collect());
        assert_eq!(idx.support_allies_by_faction.get(&1).map(|v| v.as_slice()), Some(&[2, 3][..]));
        assert_eq!(idx.support_allies_by_faction.get(&2).map(|v| v.as_slice()), Some(&[1, 3][..]));
        assert!(!idx.support_allies_by_faction.contains_key(&3));

        // 重複なしの逆引き（勢力1と2はactive_allなので両方登録、勢力3はOFFでもactive_allだがconsumers外）
        let mut s_for_3 = idx.supporters_by_ally.get(&3).cloned().unwrap_or_default();
        s_for_3.sort_unstable();
        assert_eq!(s_for_3, vec![1, 2]);
        assert_eq!(idx.supporters_by_ally.get(&1).map(|v| v.as_slice()), Some(&[2][..]));
        assert_eq!(idx.supporters_by_ally.get(&2).map(|v| v.as_slice()), Some(&[1][..]));

        // 敵別の部分参戦資格はそのまま保持されている
        assert_eq!(support.get(&(1, 10)).map(|v| v.as_ref()), Some(&[1, 2][..]));
        assert_eq!(support.get(&(1, 11)).map(|v| v.as_ref()), Some(&[1, 3][..]));
    }
}

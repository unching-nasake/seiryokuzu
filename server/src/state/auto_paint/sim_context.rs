use super::*;
use super::candidates::{
    bump_ownership_rev_around, OverseasPortCache, SeaCoastalLandIndex, FactionCandidates,
};
use super::defense::{
    run_defense_reinforce, update_defense_cache_on_own_acquisition, DefenseBorderTarget,
};
use super::preprocess::{build_faction_candidates_for_faction, CoreProximityMask};
use crate::board::{
    collect_faction_port_seas_for_faction,
    effective_encirclement_discount_pct, inspect_cell_encirclement_with_port_seas, ActionKind,
    EvaluatedAction,
};

/// 自動塗り1ユーザー・1ティック分の攻撃割引（包囲ボーナス）累積状態
#[derive(Default, Clone, Copy, Debug)]
pub(super) struct AutoPaintAttackDiscountState(crate::board::AttackDiscountAccumulator);

impl AutoPaintAttackDiscountState {
    pub(super) fn is_empty(self) -> bool {
        self.0.raw_cost_sum == 0
    }

    pub(super) fn preview_step(self, raw_cost: u16, enc_pct: u8) -> (u16, Self) {
        let (step, next) = self.0.preview_step(raw_cost, enc_pct);
        (step, Self(next))
    }

    pub(super) fn min_next_enemy_step_cost(self, min_raw: u16, max_discount_pct: u8) -> i64 {
        self.0.min_next_enemy_step_cost(min_raw, max_discount_pct)
    }

    /// 海越え距離を含む評価済み費用に、累積丸め込みの最大割引を適用する。
    pub(super) fn minimum_capture_cost(self, eval: &EvaluatedAction, max_pct: u8) -> i64 {
        let raw = i64::from(eval.cost);
        if eval.kind == ActionKind::CaptureEnemyNormal {
            self.min_next_enemy_step_cost(eval.cost, max_pct).min(raw)
        } else {
            raw
        }
    }

    /// 次の隣接拡張ステップで取り得る最小消費APを算出する
    pub(super) fn min_adj_cost(
        self,
        is_invade: bool,
        claim_cost: i64,
        min_enemy_normal_raw: u16,
        max_normal_discount_pct: u8,
        min_enemy_core_raw: u16,
    ) -> i64 {
        let min_normal =
            self.min_next_enemy_step_cost(min_enemy_normal_raw, max_normal_discount_pct);
        let min_core = i64::from(min_enemy_core_raw);
        let min_enemy = min_normal.min(min_core);
        if is_invade {
            min_enemy
        } else {
            claim_cost.min(min_enemy)
        }
    }
}

/// 自動塗り対象ユーザー1人分の設定スナップショット
pub(super) struct AutoPaintUser {
    pub(super) uid: i64,
    pub(super) uname: String,
    pub(super) cur_ap: i64,
    pub(super) initial_budget: i64,
    pub(super) mode: AutoPaintMode,
    pub(super) target_layers: u8,
    pub(super) targets: AutoPaintTargets,
    pub(super) strategy: AutoPaintStrategy,
    pub(super) strategy_faction_id: u16,
    pub(super) can_recolor: bool,
    pub(super) fid: u16,
    pub(super) fid_i64: i64,
    pub(super) color_id: u8,
}

/// ティック全体で不変なシミュレーション設定・外交・時間基準
pub(super) struct SimConfig {
    pub(super) ally_colors: HashMap<u16, u8>,
    pub(super) cost_cfg: CostConfig,
    pub(super) rules_cfg: GameRulesConfig,
    pub(super) wars: HashSet<(i64, i64)>,
    pub(super) war_adj_by_faction: HashMap<u16, HashSet<u16>>,
    pub(super) active_all_factions: HashSet<u16>,
    pub(super) active_auto_paint_factions: HashSet<u16>,
    pub(super) sim_started: Instant,
    pub(super) scan_round: usize,
    pub(super) min_enemy_normal_raw: u16,
    pub(super) max_normal_discount_pct: u8,
    pub(super) min_enemy_core_raw: u16,
    pub(super) min_enclave_cost: i64,
}

impl SimConfig {
    /// 指定勢力に生存中の交戦相手が存在するか判定する
    pub(super) fn has_live_war(&self, fid: u16, extinct_set: &HashSet<u16>) -> bool {
        self.war_adj_by_faction
            .get(&fid)
            .is_some_and(|enemies| enemies.iter().any(|e| !extinct_set.contains(e)))
    }

    /// ティックの処理時間バジェット上限に達したか判定する
    pub(super) fn is_tick_budget_exceeded(&self) -> bool {
        super::candidates::expired(self.sim_started)
    }
}

/// シミュレーション中のキャッシュ・リビジョン管理（海越え探索でフィールド分割借用するため独立）
#[derive(Default)]
pub(super) struct SimCaches {
    #[cfg(test)]
    pub(super) overseas_evaluations: usize,
    #[cfg(test)]
    pub(super) adjacent_evaluations: usize,
    pub(super) borders: super::borders::Borders,
    pub(super) faction_ownership_rev: HashMap<u16, u64>,
    // 全域侵攻の無補給候補だけを保持し、同じ港集合では再抽選しない。
    pub(super) blocked_invasion: HashMap<u16, (Arc<HashSet<(u16, u32)>>, std::collections::BTreeSet<(usize, usize)>)>,
    pub(super) faction_port_rev: HashMap<u16, u64>,
    pub(super) extinct_rev: u64,
    pub(super) board_mut_rev: u64,
    pub(super) defense_depth_cache:
        HashMap<(u16, DefenseBorderTarget), defense::DefenseDepthCacheEntry>,
    pub(super) port_seas_cache: HashMap<u16, (u64, u64, Arc<HashSet<(u16, u32)>>)>,
    pub(super) sea_coastal_index: SeaCoastalLandIndex,
    pub(super) overseas_port_cache: OverseasPortCache,
}

/// 1ユーザー分の実行中状態・統計コレクタ
pub(super) struct UserTurnState {
    pub(super) budget: i64,
    pub(super) remaining_ap: i64,
    pub(super) attack_discount_state: AutoPaintAttackDiscountState,
    pub(super) core_added: HashMap<i64, i64>,
    pub(super) war_captures: BTreeMap<(u16, u16), i64>,
    pub(super) painted: usize,
    pub(super) reinforced: usize,
    pub(super) recolored: usize,
    pub(super) painted_collector: BoundedCellCollector,
    pub(super) recolored_collector: BoundedCellCollector,
    pub(super) enemy_captured_collectors: BTreeMap<(u16, u16), BoundedCellCollector>,
    pub(super) acquired_cells: BTreeMap<u16, Vec<(usize, usize)>>,
    pub(super) extinct_cleared_events: Vec<(u16, Vec<(usize, usize)>)>,
}

impl UserTurnState {
    pub(super) fn new(budget: i64, cur_ap: i64) -> Self {
        Self {
            budget,
            remaining_ap: cur_ap,
            attack_discount_state: AutoPaintAttackDiscountState::default(),
            core_added: HashMap::new(),
            war_captures: BTreeMap::new(),
            painted: 0,
            reinforced: 0,
            recolored: 0,
            painted_collector: BoundedCellCollector::default(),
            recolored_collector: BoundedCellCollector::default(),
            enemy_captured_collectors: BTreeMap::new(),
            acquired_cells: BTreeMap::new(),
            extinct_cleared_events: Vec::new(),
        }
    }
}

/// 1セルの獲得適用結果
pub(super) struct AcquisitionOutcome {
    pub(super) next_cell: crate::board::Cell,
    pub(super) propagate_sources: Vec<(usize, usize)>,
    pub(super) newly_cored: bool,
    pub(super) extinct_ev: Option<(u16, Vec<(usize, usize)>)>,
}

/// クローン盤面・領土連結性・滅亡状態・出力差分を保持する可変ワールド状態
pub(super) struct SimWorld {
    pub(super) has_sea: bool,
    pub(super) board: Board,
    pub(super) is_core_connected: Vec<bool>,
    pub(super) core_proximity_by_faction: HashMap<u16, CoreProximityMask>,
    pub(super) dirty_connectivity_factions: HashSet<u16>,
    pub(super) faction_core_used: HashMap<i64, u32>,
    pub(super) owned_cells_by_faction: HashMap<u16, Vec<(usize, usize)>>,
    pub(super) factions_with_territory: HashSet<u16>,
    pub(super) territory_counts: HashMap<u16, usize>,
    pub(super) core_counts: HashMap<u16, usize>,
    pub(super) beneficiaries: crate::board::PortBeneficiaries,
    pub(super) supply_wars: HashSet<(u16, u16)>,
    pub(super) extinct_set: HashSet<u16>,
    pub(super) extinct_factions: Vec<(u16, u16, &'static str)>,
    pub(super) changed_cells: Vec<(u16, u16, crate::board::Cell)>,
    pub(super) captured_enemy_cells: HashMap<(u16, u16), BoundedCellCollector>,
    #[cfg(test)]
    pub(super) connectivity_recompute_calls: Vec<u16>,
    #[cfg(test)]
    pub(super) candidate_rebuild_calls: Vec<u16>,
}

impl SimWorld {
    // 取得ごとの全交戦ペア変換を避け、滅亡時だけ失効した交戦・共同参戦資格を取り除く。
    pub(super) fn remove_supply_participant(&mut self, fid: u16) -> usize {
        // 同一の参戦者配列を複数の敵・受益国で共有している。変更なしも記録する。
        let mut filtered = HashMap::<*const u16, Option<Arc<[u16]>>>::new();
        self.supply_wars.retain(|&(a, b)| a != fid && b != fid);
        self.board.support.retain(|&(owner, enemy), group| {
            if owner == fid || enemy == fid { return false; }
            let replacement = filtered.entry(group.as_ptr()).or_insert_with(|| {
                group.contains(&fid).then(|| group.iter().copied().filter(|&id| id != fid).collect())
            });
            if let Some(ids) = replacement {
                *group = ids.clone();
                return ids.len() > 1 || ids.first().is_some_and(|&id| id != owner);
            }
            true
        });
        self.beneficiaries = crate::board::port_beneficiaries(&self.board.support);
        filtered.len()
    }

    /// 初期中核クォータが残っている場合に Tier 0 空き地を優先するか判定する
    pub(super) fn prefer_tier0_neutral(&self, cfg: &SimConfig, fid_i64: i64) -> bool {
        cfg.rules_cfg
            .initial_core_quota
            .saturating_sub(self.faction_core_used.get(&fid_i64).copied().unwrap_or(0))
            > 0
    }

    /// 領土喪失後に自勢力の中核連結性と全体モード候補を再計算する
    pub(super) fn recompute_faction_core_connectivity(
        &mut self,
        cfg: &SimConfig,
        fid: u16,
        rebuild_candidates: Option<&mut FactionCandidates>,
    ) {
        #[cfg(test)]
        self.connectivity_recompute_calls.push(fid);
        let w = self.board.width;
        let h = self.board.height;
        let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
        let mut seen_owned: HashSet<usize> = HashSet::new();
        if let Some(list) = self.owned_cells_by_faction.get_mut(&fid) {
            list.retain(|&(x, y)| {
                if x >= w || y >= h {
                    return false;
                }
                let idx = self.board.idx(x, y);
                let c = self.board.cells[idx];
                if c.is_land() && c.faction_id == fid && seen_owned.insert(idx) {
                    if c.is_core() {
                        self.is_core_connected[idx] = true;
                        queue.push_back((x, y));
                    } else {
                        self.is_core_connected[idx] = false;
                    }
                    true
                } else {
                    false
                }
            });
        }
        while let Some((cx, cy)) = queue.pop_front() {
            for (dx, dy) in AUTO_PAINT_DIRS_8 {
                let nx = cx as isize + dx;
                let ny = cy as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let ux = nx as usize;
                    let uy = ny as usize;
                    let nidx = self.board.idx(ux, uy);
                    let nc = self.board.cells[nidx];
                    if nc.is_land() && nc.faction_id == fid && !self.is_core_connected[nidx] {
                        self.is_core_connected[nidx] = true;
                        queue.push_back((ux, uy));
                    }
                }
            }
        }
        if let Some(cand) = rebuild_candidates {
            *cand = build_faction_candidates_for_faction(
                &self.board,
                !self.has_sea && self.core_counts.get(&fid).copied().unwrap_or(0) > 0,
                &self.is_core_connected,
                &self.owned_cells_by_faction,
                fid,
                &cfg.wars,
                &cfg.cost_cfg,
                &self.core_proximity_by_faction,
            );
        }
    }

    /// 外周・交戦国境優先の防衛重ね塗りを実行する
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_defense_reinforce_for_user(
        &mut self,
        cfg: &SimConfig,
        caches: &mut SimCaches,
        user: &AutoPaintUser,
        user_reinforce_limit: u8,
        border_target: DefenseBorderTarget,
        turn: &mut UserTurnState,
        rng: &mut impl Rng,
    ) {
        let owned_list = self
            .owned_cells_by_faction
            .get(&user.fid)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let fid_rev = caches
            .faction_ownership_rev
            .get(&user.fid)
            .copied()
            .unwrap_or(0);
        let target_rev = match border_target {
            DefenseBorderTarget::SingleFaction(tf) => {
                caches.faction_ownership_rev.get(&tf).copied().unwrap_or(0)
            }
            _ => 0,
        };
        run_defense_reinforce(
            &mut self.board,
            user.fid,
            user.color_id,
            user_reinforce_limit,
            border_target,
            &cfg.wars,
            owned_list,
            (fid_rev, target_rev, caches.extinct_rev),
            &mut caches.defense_depth_cache,
            &cfg.cost_cfg,
            &cfg.rules_cfg,
            &mut turn.budget,
            &mut turn.remaining_ap,
            &mut turn.painted,
            &mut turn.reinforced,
            &mut turn.painted_collector,
            &mut self.changed_cells,
            || cfg.is_tick_budget_exceeded(),
            rng,
        );
    }

    /// 1セルの獲得を適用し、リビジョン・キャッシュ・所有リスト・ユーザー統計を一貫順序で更新する
    ///
    /// 更新順序不変条件: `extinct_rev` → `board_mut_rev` → `ownership_rev` → `port_rev` → `defense_cache`
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_acquisition(
        &mut self,
        cfg: &SimConfig,
        caches: &mut SimCaches,
        user: &AutoPaintUser,
        tx: usize,
        ty: usize,
        paint_color: u8,
        eval: EvaluatedAction,
        pending_discount_state: Option<AutoPaintAttackDiscountState>,
        was_encircled_non_core: bool,
        turn: &mut UserTurnState,
    ) -> Option<AcquisitionOutcome> {
        let owner = eval.support_owner.unwrap_or(user.fid);
        let paint_color = match eval.support_owner {
            Some(id) => match cfg.ally_colors.get(&id).copied() {
                Some(color) => color,
                None => return None,
            },
            None => paint_color,
        };
        record_auto_paint_enemy_capture(
            &eval,
            owner,
            tx,
            ty,
            &mut turn.war_captures,
            &mut turn.enemy_captured_collectors,
            &mut self.captured_enemy_cells,
        );

        let cost_i64 = eval.cost as i64;
        let prev_fid = self.board.cells[self.board.idx(tx, ty)].faction_id;
        let (next_cell, propagate_sources, newly_cored, extinct_ev) =
            self.apply_acquisition_inner(cfg, user, tx, ty, paint_color, eval, turn.core_added.entry(i64::from(owner)).or_default());

        if let Some((lost, cleared)) = &extinct_ev {
            caches.borders.invalidate_extinction(&self.board, *lost, (tx, ty), cleared);
            caches.extinct_rev += 1;
        } else {
            caches.borders.transfer(&self.board, tx, ty, prev_fid, owner);
        }
        caches.board_mut_rev += 1;
        let prev_fid_rev = caches
            .faction_ownership_rev
            .get(&owner)
            .copied()
            .unwrap_or(0);
        bump_ownership_rev_around(
            &self.board,
            tx,
            ty,
            prev_fid,
            owner,
            &mut caches.faction_ownership_rev,
        );
        *caches.faction_port_rev.entry(owner).or_insert(0) += 1;
        // 内陸経路の開通でも遠隔港が有効になり得る。防衛地形の再構築は不要。
        for (&(fid, _), entry) in &mut caches.defense_depth_cache {
            let Some(shell) = entry.blocked_shell else { continue };
            if owner == fid || self.board.support.get(&(fid, 0)).is_some_and(|ids| ids.contains(&owner)) {
                for cursor in &mut entry.first_incomplete_shell {
                    *cursor = (*cursor).min(shell);
                }
                entry.blocked_shell = None;
            }
        }
        if prev_fid != 0 && prev_fid != owner && !was_encircled_non_core {
            *caches.faction_port_rev.entry(prev_fid).or_insert(0) += 1;
        }
        let new_fid_rev = caches
            .faction_ownership_rev
            .get(&owner)
            .copied()
            .unwrap_or(0);
        update_defense_cache_on_own_acquisition(
            &self.board,
            owner,
            tx,
            ty,
            prev_fid_rev,
            new_fid_rev,
            caches.extinct_rev,
            &cfg.wars,
            &mut caches.defense_depth_cache,
        );
        self.owned_cells_by_faction
            .entry(owner)
            .or_default()
            .push((tx, ty));
        if let Some(next_state) = pending_discount_state {
            turn.attack_discount_state = next_state;
        }
        turn.remaining_ap -= cost_i64;
        turn.budget -= cost_i64;
        turn.painted += 1;
        turn.painted_collector.push(tx, ty);
        turn.acquired_cells.entry(owner).or_default().push((tx, ty));

        Some(AcquisitionOutcome {
            next_cell,
            propagate_sources,
            newly_cored,
            extinct_ev,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_acquisition_inner(
        &mut self,
        cfg: &SimConfig,
        user: &AutoPaintUser,
        tx: usize,
        ty: usize,
        paint_color: u8,
        eval: EvaluatedAction,
        core_added: &mut i64,
    ) -> (
        crate::board::Cell,
        Vec<(usize, usize)>,
        bool,
        Option<(u16, Vec<(usize, usize)>)>,
    ) {
        let owner = eval.support_owner.unwrap_or(user.fid);
        let prev_idx = self.board.idx(tx, ty);
        let prev_cell = self.board.cells[prev_idx];
        let prev_was_core_connected = self.is_core_connected[prev_idx];
        let core_used = self.faction_core_used.entry(i64::from(owner)).or_insert(0);
        let rem_quota = cfg.rules_cfg.initial_core_quota.saturating_sub(*core_used);
        let will_consume_initial_core = self
            .board
            .should_consume_initial_core_for_action(tx, ty, owner, eval, rem_quota);
        let (mut next_cell, consumed) = self
            .board
            .apply_evaluated_action_with_rules_without_supply_sync(
                tx,
                ty,
                owner,
                paint_color,
                paint_color,
                eval,
                will_consume_initial_core,
                &cfg.rules_cfg,
            );
        let changes_start = self.changed_cells.len();
        if Board::should_update_painter(eval.kind) {
            if eval.support_owner.is_some() {
                // 同盟国帰属時は旧領有者側の塗り手を消去し、セル詳細・個人ランキングと整合させる
                self.board.set_painter_in_place(tx, ty, 0);
            } else if let Ok(uid_u32) = u32::try_from(user.uid) {
                if uid_u32 != 0 {
                    self.board.set_painter_in_place(tx, ty, uid_u32);
                }
            }
        }
        let attacker_gained_core =
            next_cell.is_core() && !(prev_cell.faction_id == owner && prev_cell.is_core());
        let defender_lost_core =
            prev_cell.faction_id != 0 && prev_cell.faction_id != owner && prev_cell.is_core();
        let extinct_event = handle_core_change_and_extinction(
            &mut self.board,
            tx,
            ty,
            prev_cell,
            &mut next_cell,
            owner,
            &mut self.territory_counts,
            &mut self.core_counts,
            &mut self.extinct_set,
            &mut self.extinct_factions,
            &mut self.changed_cells,
            &mut self.factions_with_territory,
            &mut self.captured_enemy_cells,
            &mut self.is_core_connected,
        );
        if attacker_gained_core {
            let kept = self
                .core_proximity_by_faction
                .get_mut(&owner)
                .is_some_and(|m| m.mark_core(tx, ty, self.board.width, self.board.height));
            if !kept {
                self.core_proximity_by_faction.remove(&owner);
            }
        }
        if defender_lost_core || extinct_event.is_some() {
            self.core_proximity_by_faction.remove(&prev_cell.faction_id);
        }
        if prev_cell.faction_id != 0
            && prev_cell.faction_id != owner
            && !self.extinct_set.contains(&prev_cell.faction_id)
            && cfg.active_auto_paint_factions.contains(&prev_cell.faction_id)
        {
            let needs_full_recompute = prev_was_core_connected
                && (prev_cell.is_core()
                    || !is_local_simple_point_for_faction(
                        &self.board,
                        &self.is_core_connected,
                        tx,
                        ty,
                        prev_cell.faction_id,
                    ));
            if needs_full_recompute {
                self.dirty_connectivity_factions.insert(prev_cell.faction_id);
            }
        }
        if consumed {
            *core_used += 1;
            *core_added += 1;
        }
        let mut already_connected_promotions: Vec<(usize, usize)> = Vec::new();
        let rem_quota_after = cfg.rules_cfg.initial_core_quota.saturating_sub(*core_used);
        if attacker_gained_core && rem_quota_after > 0 {
            let promotions = self.board.collect_connected_initial_core_promotions(
                tx,
                ty,
                owner,
                rem_quota_after,
            );
            if !promotions.is_empty() {
                self.board
                    .apply_initial_core_promotions_in_place(&promotions, owner);
                let promo_count = promotions.len();
                *core_used += promo_count as u32;
                *core_added += promo_count as i64;
                *self.core_counts.entry(owner).or_insert(0) += promo_count;
                for &(px, py, pcell) in &promotions {
                    let ux = px as usize;
                    let uy = py as usize;
                    let pidx = self.board.idx(ux, uy);
                    // 既に中核連結済みだった昇格マスは後続BFSで再訪問されないため、フロンティア更新起点として別途保持する
                    if self.is_core_connected[pidx] {
                        already_connected_promotions.push((ux, uy));
                    }
                    self.changed_cells.push((px, py, pcell));
                    let kept = self
                        .core_proximity_by_faction
                        .get_mut(&owner)
                        .is_some_and(|m| m.mark_core(ux, uy, self.board.width, self.board.height));
                    if !kept {
                        self.core_proximity_by_faction.remove(&owner);
                    }
                }
            }
        }
        if extinct_event.is_some() {
            self.remove_supply_participant(prev_cell.faction_id);
        }
        self.factions_with_territory.insert(owner);
        self.changed_cells.push((tx as u16, ty as u16, next_cell));
        // 確定した交戦・共同参戦情報を用いて、手動塗りと同様に包囲・補給切れの経過を同期する
        let topology_changed = prev_cell.faction_id != next_cell.faction_id
            || prev_cell.is_land() != next_cell.is_land()
            || prev_cell.is_core() != next_cell.is_core();
        if (topology_changed || self.changed_cells.len() > changes_start + 1) && !self.board.cell_encirclement.is_empty() {
            let supply_cut_enabled = cfg.rules_cfg.supply_cut_abandon_ticks > 0;
            let support_opt = (!self.board.support.is_empty()).then_some(&self.board.support);
            let sync_plan = crate::board::plan_supply_indexed(
                &self.board,
                &self.changed_cells[changes_start..],
                &self.supply_wars,
                support_opt,
                supply_cut_enabled,
                extinct_event.is_some(),
                Some(&self.beneficiaries),
            );
            if supply_cut_enabled {
                self.board.apply_supply_tick_sync_in_place(&sync_plan);
            } else {
                // 手動塗り(ws/action/commit.rs)と揃え、補給切れ消滅OFF時は削除分のみ反映して
                // 同一Tick内で奪取→奪還されたセルへ旧成分の経過Tickを書き戻さない
                for ridx in sync_plan.removed {
                    if self.board.cell_encirclement.remove(&ridx).is_some() {
                        self.board.record_encirclement_cleared(ridx);
                    }
                }
            }
        }
        let newly_cored = next_cell.is_core();
        let mut propagate_sources = update_connectivity_after_acquisition(
            &self.board,
            &mut self.is_core_connected,
            tx,
            ty,
            owner,
        );
        propagate_sources.extend(already_connected_promotions);
        (next_cell, propagate_sources, newly_cored, extinct_event)
    }
}

/// 勢力ごとの発進港海域集合をキャッシュから取得または構築する
pub(super) fn get_or_build_own_port_seas(
    board: &Board,
    fid: u16,
    faction_port_rev: &HashMap<u16, u64>,
    extinct_rev: u64,
    port_seas_cache: &mut HashMap<u16, (u64, u64, Arc<HashSet<(u16, u32)>>)>,
) -> Arc<HashSet<(u16, u32)>> {
    let fid_rev = faction_port_rev.get(&fid).copied().unwrap_or(0);
    if let Some((cached_rev, cached_extinct, cached_seas)) = port_seas_cache.get(&fid) {
        if *cached_rev == fid_rev && *cached_extinct == extinct_rev {
            return Arc::clone(cached_seas);
        }
    }
    let topo = board.get_or_build_terrain_topology();
    let built = Arc::new(collect_faction_port_seas_for_faction(
        board,
        &topo.sea_region_id,
        fid,
    ));
    port_seas_cache.insert(fid, (fid_rev, extinct_rev, Arc::clone(&built)));
    built
}

/// 自動塗りシミュレーション時に戦争中の敵領土へ包囲攻撃ボーナスを累積合計ベースで適用する
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_apply_auto_paint_attack_discount(
    board: &Board,
    tx: usize,
    ty: usize,
    attacker_fid: u16,
    war_adj_by_faction: &HashMap<u16, HashSet<u16>>,
    faction_port_rev: &HashMap<u16, u64>,
    extinct_rev: u64,
    port_seas_cache: &mut HashMap<u16, (u64, u64, Arc<HashSet<(u16, u32)>>)>,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    discount_state: AutoPaintAttackDiscountState,
    eval: &mut EvaluatedAction,
) -> (Option<AutoPaintAttackDiscountState>, bool) {
    if eval.kind != ActionKind::CaptureEnemyNormal || eval.cost < 1 {
        return (None, false);
    }
    let target_fid = eval.target_faction;
    if target_fid == 0 {
        return (None, false);
    }
    let Some(enemy_fids) = war_adj_by_faction.get(&target_fid) else {
        return (None, false);
    };
    if !enemy_fids.contains(&attacker_fid) {
        return (None, false);
    }

    let pre_enc_ticks = if rules_cfg.encirclement_capture_ticks > 0 {
        let idx = board.idx(tx, ty);
        board
            .cell_encirclement
            .get(&idx)
            .filter(|e| e.owner_faction_id == target_fid)
            .map_or(0, |e| e.ticks)
    } else {
        0
    };
    let mut was_encircled_non_core = false;
    let enc_pct = if effective_encirclement_discount_pct(
        cost_cfg.encirclement_attack_discount_pct,
        pre_enc_ticks,
        rules_cfg.encirclement_capture_ticks,
    ) > 0
    {
        let support_opt = (!board.support.is_empty()).then_some(&board.support);
        let port_factions =
            crate::board::collect_sea_supply_factions(target_fid, enemy_fids, support_opt);
        let diag = inspect_cell_encirclement_with_port_seas(
            board,
            tx,
            ty,
            target_fid,
            enemy_fids,
            rules_cfg.encirclement_capture_ticks,
            |topo| {
                let mut get_or_build_one = |fid: u16| -> Arc<HashSet<(u16, u32)>> {
                    let fid_rev = faction_port_rev.get(&fid).copied().unwrap_or(0);
                    if let Some((cached_rev, cached_extinct, cached_seas)) =
                        port_seas_cache.get(&fid)
                    {
                        if *cached_rev == fid_rev && *cached_extinct == extinct_rev {
                            return Arc::clone(cached_seas);
                        }
                    }
                    let built = Arc::new(collect_faction_port_seas_for_faction(
                        board,
                        &topo.sea_region_id,
                        fid,
                    ));
                    port_seas_cache.insert(fid, (fid_rev, extinct_rev, Arc::clone(&built)));
                    built
                };
                if port_factions.len() == 1 {
                    return get_or_build_one(port_factions[0]);
                }
                let mut merged = HashSet::new();
                for &fid in &port_factions {
                    merged.extend(get_or_build_one(fid).iter().copied());
                }
                Arc::new(merged)
            },
            support_opt,
        );
        if diag.is_encircled {
            was_encircled_non_core = true;
            effective_encirclement_discount_pct(
                cost_cfg.encirclement_attack_discount_pct,
                diag.ticks,
                rules_cfg.encirclement_capture_ticks,
            )
        } else {
            0
        }
    } else {
        0
    };

    if enc_pct > 0 {
        let (step_cost, next_state) = discount_state.preview_step(eval.cost, enc_pct);
        eval.cost = step_cost;
        (Some(next_state), was_encircled_non_core)
    } else {
        (None, was_encircled_non_core)
    }
}

fn update_connectivity_after_acquisition(
    board: &Board,
    is_core_connected: &mut [bool],
    tx: usize,
    ty: usize,
    fid: u16,
) -> Vec<(usize, usize)> {
    let w = board.width;
    let h = board.height;
    let tidx = board.idx(tx, ty);
    let target_cell = board.cells[tidx];
    let target_is_core = target_cell.is_land()
        && target_cell.faction_id == fid
        && target_cell.is_core();
    let mut adj_connected = false;
    if !target_is_core {
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = tx as isize + dx;
            let ny = ty as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let nidx = board.idx(nx as usize, ny as usize);
                let nc = board.cells[nidx];
                if nc.is_land() && nc.faction_id == fid && is_core_connected[nidx] {
                    adj_connected = true;
                    break;
                }
            }
        }
    }
    let target_connected = target_is_core || adj_connected;
    is_core_connected[tidx] = target_connected;

    let mut propagate_sources = vec![(tx, ty)];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    if target_connected {
        queue.push_back((tx, ty));
    }

    while let Some((cx, cy)) = queue.pop_front() {
        for (dx, dy) in AUTO_PAINT_DIRS_8 {
            let nx = cx as isize + dx;
            let ny = cy as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                let ux = nx as usize;
                let uy = ny as usize;
                let nidx = board.idx(ux, uy);
                let nc = board.cells[nidx];
                if nc.is_land() && nc.faction_id == fid && !is_core_connected[nidx] {
                    is_core_connected[nidx] = true;
                    propagate_sources.push((ux, uy));
                    queue.push_back((ux, uy));
                }
            }
        }
    }

    propagate_sources
}

#[allow(clippy::too_many_arguments)]
fn handle_core_change_and_extinction(
    tmp_board: &mut Board,
    tx: usize,
    ty: usize,
    prev: crate::board::Cell,
    next_cell: &mut crate::board::Cell,
    attacker_fid: u16,
    territory_counts: &mut HashMap<u16, usize>,
    core_counts: &mut HashMap<u16, usize>,
    extinct_set: &mut HashSet<u16>,
    extinct_factions: &mut Vec<(u16, u16, &'static str)>,
    changed_cells: &mut Vec<(u16, u16, crate::board::Cell)>,
    factions_with_territory: &mut HashSet<u16>,
    captured_enemy_cells: &mut HashMap<(u16, u16), BoundedCellCollector>,
    is_core_connected: &mut [bool],
) -> Option<(u16, Vec<(usize, usize)>)> {
    if prev.faction_id != attacker_fid {
        *territory_counts.entry(attacker_fid).or_insert(0) += 1;
    }
    if next_cell.is_core() && !(prev.faction_id == attacker_fid && prev.is_core()) {
        *core_counts.entry(attacker_fid).or_insert(0) += 1;
    }
    if prev.faction_id != 0 && prev.faction_id != attacker_fid {
        let rem_terr = territory_counts
            .get_mut(&prev.faction_id)
            .map(|cnt| {
                *cnt = cnt.saturating_sub(1);
                *cnt
            })
            .unwrap_or(0);
        let rem_core = if prev.is_core() {
            core_counts
                .get_mut(&prev.faction_id)
                .map(|cnt| {
                    *cnt = cnt.saturating_sub(1);
                    *cnt
                })
                .unwrap_or(0)
        } else {
            core_counts.get(&prev.faction_id).copied().unwrap_or(0)
        };
        let extinct_reason = if prev.is_core() && rem_core == 0 {
            Some("no_core")
        } else if !prev.is_core() && rem_terr == 0 && rem_core == 0 {
            Some("no_territory")
        } else {
            None
        };
        if let Some(reason) = extinct_reason {
            if extinct_set.insert(prev.faction_id) {
                extinct_factions.push((prev.faction_id, attacker_fid, reason));
                // 解散済み勢力への旧中核参照のみを消去し、生存する第三勢力の旧中核履歴は維持する
                if next_cell.old_core_faction == prev.faction_id {
                    let idx = tmp_board.idx(tx, ty);
                    tmp_board.cells[idx].old_core_faction = 0;
                    tmp_board.cells[idx].set_old_core_ttl(0);
                    next_cell.old_core_faction = 0;
                    next_cell.set_old_core_ttl(0);
                }
                let cleared = tmp_board.clear_faction_cells_in_place(prev.faction_id);
                let mut cleared_open_coords: Vec<(usize, usize)> = Vec::new();
                for &(cx, cy, cell) in &cleared {
                    if cell.is_land() && cell.faction_id == 0 {
                        let ux = cx as usize;
                        let uy = cy as usize;
                        let cidx = tmp_board.idx(ux, uy);
                        is_core_connected[cidx] = false;
                        cleared_open_coords.push((ux, uy));
                    }
                }
                changed_cells.extend(cleared);
                territory_counts.remove(&prev.faction_id);
                core_counts.remove(&prev.faction_id);
                factions_with_territory.remove(&prev.faction_id);
                captured_enemy_cells.retain(|&(d, _), _| d != prev.faction_id);
                return Some((prev.faction_id, cleared_open_coords));
            }
        }
    }
    None
}

/// 中心セル (tx, ty) を失ったとき、3×3 局所窓内の中核連結セル群が 8 連結で単一成分（simple point）かを判定する
pub(in crate::state) fn is_local_simple_point_for_faction(
    board: &Board,
    is_core_connected: &[bool],
    tx: usize,
    ty: usize,
    fid: u16,
) -> bool {
    let w = board.width;
    let h = board.height;
    let mut neighbors: [(usize, usize); 8] = [(0, 0); 8];
    let mut len = 0usize;
    for (dx, dy) in AUTO_PAINT_DIRS_8 {
        let nx = tx as isize + dx;
        let ny = ty as isize + dy;
        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
            let ux = nx as usize;
            let uy = ny as usize;
            let nidx = board.idx(ux, uy);
            let nc = board.cells[nidx];
            if nc.is_land() && nc.faction_id == fid && is_core_connected[nidx] {
                neighbors[len] = (ux, uy);
                len += 1;
            }
        }
    }
    if len <= 1 {
        return true;
    }
    let mut visited = 1u8; // bitmask for neighbors[0..len]
    let mut queue = [0usize; 8];
    let mut head = 0usize;
    let mut tail = 1usize;
    let mut visited_count = 1usize;
    while head < tail {
        let cur = queue[head];
        head += 1;
        let (cx, cy) = neighbors[cur];
        for i in 0..len {
            if (visited & (1 << i)) != 0 {
                continue;
            }
            let (nx, ny) = neighbors[i];
            if cx.abs_diff(nx) <= 1 && cy.abs_diff(ny) <= 1 {
                visited |= 1 << i;
                queue[tail] = i;
                tail += 1;
                visited_count += 1;
            }
        }
    }
    visited_count == len
}

#[test]
fn diagnostic_auto_discount_checks_each_port_once() {
    use crate::board::DIAGNOSTIC_PORT_CHECKS;
    for n in [1, 1000] {
        for port in [false, true] {
            let mut board = crate::board::diagnostic_board(n, 4, port);
            board.support.insert((4, 1), (4..=14).collect());
            let mut eval = EvaluatedAction {
                kind: ActionKind::CaptureEnemyNormal, cost: 10, target_faction: 4,
                reinforce_target: None,
                is_enclave: false, custom_color: None, support_owner: None,
            };
            let mut rules = GameRulesConfig::default();
            rules.encirclement_capture_ticks = 5;
            DIAGNOSTIC_PORT_CHECKS.set(0);
            let (_, encircled) = maybe_apply_auto_paint_attack_discount(
                &board, 0, 1, 1, &HashMap::from([(4, HashSet::from([1]))]),
                &HashMap::new(), 0, &mut HashMap::new(), &CostConfig::default(), &rules,
                Default::default(), &mut eval,
            );
            assert_eq!(DIAGNOSTIC_PORT_CHECKS.get(), 10);
            assert_eq!(encircled, !port);
            assert_eq!(eval.cost, if port { 10 } else { 6 });
        }
    }
}

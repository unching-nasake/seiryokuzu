use super::super::*;
use super::broadcast::PreparedTickPayloads;
use super::commit::{TickEvents, TickWrite};

pub(super) struct TickPlan {
    pub(super) ap_cfg: ApConfig,
    pub(super) cost_cfg: crate::board::CostConfig,
    pub(super) rules: GameRulesConfig,
    pub(super) next_offset_to_save: Option<u32>,
    pub(super) next_tick_num: u32,
    pub(super) should_auto_freeze: bool,
    pub(super) was_boost: bool,
    pub(super) next_boost: bool,
    pub(super) should_refill_ap: bool,
    pub(super) advance_settlement: bool,
    pub(super) eff_max_ap: i64,
    pub(super) eff_refill_min: i64,
    pub(super) eff_refill_max: i64,
}


impl AppState {
    async fn plan_tick(
        &self,
        is_manual: bool,
        is_boundary: bool,
        target_now: chrono::DateTime<Utc>,
        slot_now: Option<chrono::DateTime<Utc>>,
    ) -> Result<TickPlan, String> {
        let effective_slot_now = slot_now.unwrap_or(target_now);
        if !is_manual && !is_boundary && self.phase_at(target_now) != SeasonPhase::Active {
            return Err("開催フェーズではないため定期ティックをスキップしました".into());
        }

        let ap_cfg = self.current_ap_config();
        let cost_cfg = self.current_cost_config();
        let rules = self.current_game_rules();
        let schedule = SeasonSchedule::from_rules(rules);
        let cycle_id = self.current_cycle_id();

        // オフセット更新・自動凍結・終盤ブースト遷移を事前確定し、最終凍結TickでのAP補充抑止とブースト即時適用を一貫させる
        let phase_override = self.current_phase_override();
        let phase_before_inc = self.phase_at(target_now);
        let cur_offset = *self.manual_tick_offset.read();
        let next_offset_to_save: Option<u32> = if (is_manual
            && phase_before_inc != SeasonPhase::Frozen)
            || (phase_before_inc == SeasonPhase::Active
                && (phase_override.is_some()
                    || compute_phase_jst_for_cycle(effective_slot_now, cycle_id, schedule)
                        != SeasonPhase::Active))
        {
            Some(cur_offset.saturating_add(1))
        } else {
            None
        };
        let effective_offset = next_offset_to_save.unwrap_or(cur_offset);
        let next_tick_num = self.actual_tick_number_with_for_cycle_at(
            effective_slot_now, rules, phase_override, effective_offset, cycle_id,
        );
        let should_auto_freeze =
            next_tick_num >= rules.max_ticks && phase_before_inc == SeasonPhase::Active;
        let is_final_freeze_tick = is_boundary || should_auto_freeze;
        let was_boost = self.endgame_boost_active.load(Ordering::Acquire);
        let next_boost = phase_before_inc == SeasonPhase::Active
            && !should_auto_freeze
            && self.endgame_boost_for_tick(
                ap_cfg, rules, phase_override, cycle_id, effective_offset, next_tick_num,
            );

        // 手動実行時は無条件補充、最終凍結ティック（自然終了境界・max_ticks自動凍結）や自動スケジュール開幕直後はAP補充・自動塗りをスキップ
        let is_auto_start_min = !is_manual
            && self.phase_override.read().is_none()
            && is_cycle_start_minute(effective_slot_now, cycle_id, schedule);
        let should_refill_ap = !is_final_freeze_tick && !is_auto_start_min;
        let boost_for_refill = next_boost;
        let (eff_max_ap, eff_refill_min, eff_refill_max) =
            ap_cfg.effective_bounds(boost_for_refill);
        Ok(TickPlan {
            ap_cfg,
            cost_cfg,
            rules,
            next_offset_to_save,
            next_tick_num,
            should_auto_freeze,
            was_boost,
            next_boost,
            should_refill_ap,
            // 開幕のTick 0は数えず、盤面処理を行う最終Tickは決算に含める。
            advance_settlement: !is_auto_start_min && next_tick_num > 0,
            eff_max_ap,
            eff_refill_min,
            eff_refill_max,
        })
    }

    /// AP補充・自動塗り・盤面ティック・勢力集計・設定永続化を単一トランザクションで原子的に実行する
    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn execute_tick_locked<'a>(
        &'a self,
        action_guard: tokio::sync::MutexGuard<'a, ()>,
        is_manual: bool,
        is_boundary: bool,
        minute_key: Option<i64>,
        hour_key: Option<(i64, u32)>,
        now: Option<chrono::DateTime<Utc>>,
        slot_now: Option<chrono::DateTime<Utc>>,
        manual_op_id: Option<String>,
    ) -> Result<TickSummary, String> {
        self.execute_tick_locked_with_session(
            action_guard,
            is_manual,
            is_boundary,
            minute_key,
            hour_key,
            now,
            slot_now,
            manual_op_id,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn execute_tick_locked_with_session<'a>(
        &'a self,
        action_guard: tokio::sync::MutexGuard<'a, ()>,
        is_manual: bool,
        is_boundary: bool,
        minute_key: Option<i64>,
        hour_key: Option<(i64, u32)>,
        now: Option<chrono::DateTime<Utc>>,
        slot_now: Option<chrono::DateTime<Utc>>,
        manual_op_id: Option<String>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
    ) -> Result<TickSummary, String> {
        // action_mutex 保持時間の内訳を計測する
        let lock_started = Instant::now();
        // users.id は AUTOINCREMENT。最初の短い読取で登録済みIDの上限のみを固定し、
        // 盤面計算・決算の間は登録TXを待たせない。
        let refill_through: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id),0) FROM users")
            .fetch_one(&self.pool).await.map_err(|e| format!("AP補充境界取得失敗: {e}"))?;
        #[cfg(test)]
        self.wait_refill_gate(0).await;
        let season_id = self.current_season_id();
        let expected_gen = self.map_generation.load(Ordering::Acquire);
        let target_now = now.unwrap_or_else(Utc::now);
        let plan = self
            .plan_tick(is_manual, is_boundary, target_now, slot_now)
            .await?;
        let TickPlan {
            cost_cfg,
            rules,
            should_refill_ap,
            eff_max_ap,
            eff_refill_min,
            eff_refill_max,
            next_offset_to_save,
            should_auto_freeze,
            next_boost,
            ..
        } = plan;
        let cur_settlement_elapsed = self.point_settlement_elapsed_ticks.load(Ordering::Acquire);
        let settlement_interval = rules.point_settlement_interval_ticks.max(1);
        let (will_settle, next_settlement_elapsed) = if plan.advance_settlement {
            let cand = cur_settlement_elapsed.saturating_add(1);
            if cand >= settlement_interval {
                (true, 0)
            } else {
                (false, cand)
            }
        } else {
            (false, cur_settlement_elapsed)
        };

        let clone_started = Instant::now();
        let board_lock = Arc::clone(&self.board);
        let (board_width, board_height, cells_clone, painters_clone, dev_clone, encirclement_clone, cached_topology) = tokio::task::spawn_blocking(move || {
            let board = board_lock.read();
            (
                board.width,
                board.height,
                board.cells.clone(),
                board.cell_painters.clone(),
                board.cell_development.clone(),
                board.cell_encirclement.clone(),
                board.cached_terrain_topology(),
            )
        })
        .await
        .map_err(|e| format!("ティック盤面の複製に失敗しました: {e}"))?;
        let clone_ms = clone_started.elapsed().as_millis();

        let faction_rows = sqlx::query(
            r#"
            SELECT f.id, f.name, f.leader_user_id, f.is_extinct, f.territory_count, f.core_count, f.ever_had_territory,
                   f.points,
                   EXISTS(SELECT 1 FROM faction_members fm WHERE fm.faction_id = f.id) AS has_member
            FROM factions f
            WHERE f.season_id = ?
            "#,
        )
        .bind(season_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("勢力取得失敗: {}", e))?;

        // 起動時整合性復旧等で既に解散待ち (is_extinct != 0) が確定した勢力は、次Tickの包囲計算・支援判定から除外する
        let already_extinct_factions: HashSet<u16> = faction_rows
            .iter()
            .filter_map(|row| {
                if row.get::<i64, _>("is_extinct") == 0 {
                    return None;
                }
                u16::try_from(row.get::<i64, _>("id")).ok().filter(|&id| id != 0)
            })
            .collect();

        // 包囲・補給切れ・決算（戦争相手の旧中核維持費2倍）用に現在の戦争ペアと勢力代表色を取得
        let encirclement_capture_ticks = rules.encirclement_capture_ticks;
        let supply_cut_abandon_ticks = rules.supply_cut_abandon_ticks;
        let war_rows = if encirclement_capture_ticks > 0 || supply_cut_abandon_ticks > 0 || will_settle {
            Some(crate::db::wars::load_pairs(&self.pool, season_id).await
                .map_err(|e| format!("ティック用戦争情報取得失敗: {e}"))?)
        } else { None };
        let (wars_for_tick, faction_colors_for_tick) = if let Some(war_rows) = &war_rows {
            let mut wars_set: HashSet<(u16, u16)> = HashSet::with_capacity(war_rows.len());
            for &(a, b) in war_rows {
                if let (Ok(ua), Ok(ub)) = (u16::try_from(a), u16::try_from(b)) {
                    if ua != 0
                        && ub != 0
                        && ua != ub
                        && !already_extinct_factions.contains(&ua)
                        && !already_extinct_factions.contains(&ub)
                    {
                        wars_set.insert(crate::board::war_pair_u16(ua, ub));
                    }
                }
            }
            let color_map = if wars_set.is_empty() {
                HashMap::new()
            } else {
                let color_rows: Vec<(i64, i64)> =
                    sqlx::query_as("SELECT id, color_id FROM factions WHERE season_id = ?")
                        .bind(season_id)
                        .fetch_all(&self.pool)
                        .await
                        .map_err(|e| format!("ティック用勢力色取得失敗: {}", e))?;
                let mut map = HashMap::with_capacity(color_rows.len());
                for (fid, cid) in color_rows {
                    if let (Ok(ufid), Ok(ucid)) = (u16::try_from(fid), u8::try_from(cid)) {
                        map.insert(ufid, ucid);
                    }
                }
                map
            };
            (wars_set, color_map)
        } else {
            (HashSet::new(), HashMap::new())
        };

        let support_for_tick = if !wars_for_tick.is_empty()
            && (encirclement_capture_ticks > 0 || supply_cut_abandon_ticks > 0)
        {
            Some(
                crate::db::support::load(&self.pool, season_id, &already_extinct_factions)
                    .await
                    .map_err(|e| format!("ティック用参戦同盟情報取得失敗: {}", e))?,
            )
        } else {
            None
        };

        let protectorates_for_economy: Vec<(u16, u16)> = if will_settle {
            let prot_rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = ?",
            )
            .bind(season_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("決算用保護国一覧取得失敗: {e}"))?;
            prot_rows
                .into_iter()
                .filter_map(|(s, p)| {
                    let su = u16::try_from(s).ok()?;
                    let pu = u16::try_from(p).ok()?;
                    if su == 0
                        || pu == 0
                        || su == pu
                        || already_extinct_factions.contains(&su)
                        || already_extinct_factions.contains(&pu)
                    {
                        None
                    } else {
                        Some((su, pu))
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let faction_statuses: HashMap<u16, FactionStatus> = faction_rows
            .iter()
            .filter_map(|row| {
                let fid_u16 = u16::try_from(row.get::<i64, _>("id")).ok().filter(|&id| id != 0)?;
                Some((fid_u16, FactionStatus::read(row)))
            })
            .collect();
        let mut projected_points: HashMap<i64, i64> = faction_rows
            .iter()
            .map(|row| (row.get::<i64, _>("id"), row.get::<i64, _>("points")))
            .collect();

        // 1. Step1(自然中核化・包囲陥落・補給切れ消滅) → Step2(決算) → Step3(旧中核履歴TTL減算) を同一盤面上で連続実行
        let assimilation_ticks = rules.assimilation_required_ticks;
        let assimilation_max_distance = rules.assimilation_max_distance;
        let overseas_assimilation_max_distance = rules.overseas_assimilation_max_distance;
        let board_tick_started = Instant::now();
        let (
            tick_cells,
            tick_painters,
            tick_development,
            mut tick_encirclement,
            mut report,
            updated_topology,
            wars_for_tick,
            support_for_tick,
            faction_colors_for_tick,
            pre_extinct_factions,
            economy_by_faction,
            protectorate_transfer_logs,
        ) =
            tokio::task::spawn_blocking(move || {
                let mut tmp_board = Board::for_simulation_with_development(
                    board_width,
                    board_height,
                    cells_clone,
                    painters_clone,
                    dev_clone,
                    encirclement_clone,
                );
                if let Some(topo) = cached_topology {
                    tmp_board.set_terrain_topology(topo);
                }
                let mut report = crate::tick::run_board_tick_step1(
                    &mut tmp_board,
                    assimilation_ticks,
                    assimilation_max_distance,
                    overseas_assimilation_max_distance,
                    encirclement_capture_ticks,
                    supply_cut_abandon_ticks,
                    &wars_for_tick,
                    &faction_colors_for_tick,
                    support_for_tick.as_ref(),
                );
                let mut pre_extinct_factions: HashSet<u16> = HashSet::new();
                let mut surviving_factions: HashSet<u16> = HashSet::new();
                for (&fid_u16, status) in &faction_statuses {
                    let (terr, core) = report.faction_stats.get(&fid_u16).copied().unwrap_or((0, 0));
                    if status.is_extinct(terr, core) {
                        pre_extinct_factions.insert(fid_u16);
                    } else {
                        surviving_factions.insert(fid_u16);
                    }
                }
                let mut economy_by_faction: HashMap<u16, crate::board::FactionEconomySnapshot> =
                    HashMap::new();
                let mut transfer_logs: Vec<(u16, u16, i64)> = Vec::new();
                if will_settle {
                    let topo_arc = tmp_board.get_or_build_terrain_topology();
                    let wars_for_econ: HashSet<(u16, u16)> = wars_for_tick
                        .iter()
                        .copied()
                        .filter(|&(a, b)| {
                            !pre_extinct_factions.contains(&a) && !pre_extinct_factions.contains(&b)
                        })
                        .collect();
                    let prots_for_econ: Vec<(u16, u16)> = protectorates_for_economy
                        .iter()
                        .copied()
                        .filter(|&(s, p)| {
                            !pre_extinct_factions.contains(&s) && !pre_extinct_factions.contains(&p)
                        })
                        .collect();
                    let econ = crate::board::compute_board_economy(
                        &tmp_board.cells,
                        &tmp_board.cell_development,
                        tmp_board.width,
                        tmp_board.height,
                        Some(topo_arc.as_ref()),
                        &wars_for_econ,
                        &prots_for_econ,
                        &cost_cfg,
                        &rules,
                        None,
                        Some(&surviving_factions),
                        false,
                    );
                    if rules.protectorate_point_tribute_pct > 0 {
                        for &(suz, prot) in &prots_for_econ {
                            let raw_net = econ
                                .by_faction
                                .get(&prot)
                                .map_or(0, |s| s.income.saturating_sub(s.upkeep));
                            let (tribute, _) = crate::board::compute_protectorate_tribute(
                                raw_net,
                                rules.protectorate_point_tribute_pct,
                            );
                            if tribute > 0 {
                                transfer_logs.push((suz, prot, tribute));
                            }
                        }
                    }
                    economy_by_faction = econ.by_faction;
                }
                let (expired_cells, expired_count) =
                    crate::tick::run_board_tick_expire_old_cores(&mut tmp_board);
                if expired_count > 0 || !expired_cells.is_empty() {
                    report.expired_old_cores = report.expired_old_cores.saturating_add(expired_count);
                    if report.changed_cells.is_empty() {
                        report.changed_cells = expired_cells;
                    } else {
                        let mut dedup: HashMap<(u16, u16), crate::board::Cell> =
                            HashMap::with_capacity(report.changed_cells.len() + expired_cells.len());
                        for (x, y, c) in std::mem::take(&mut report.changed_cells) {
                            dedup.insert((x, y), c);
                        }
                        for (x, y, c) in expired_cells {
                            dedup.insert((x, y), c);
                        }
                        report.changed_cells = dedup
                            .into_iter()
                            .map(|((x, y), c)| (x, y, c))
                            .collect();
                    }
                }
                let updated_topo = tmp_board.cached_terrain_topology();
                (
                    tmp_board.cells,
                    tmp_board.cell_painters,
                    tmp_board.cell_development,
                    tmp_board.cell_encirclement.into_map(),
                    report,
                    updated_topo,
                    wars_for_tick,
                    support_for_tick,
                    faction_colors_for_tick,
                    pre_extinct_factions,
                    economy_by_faction,
                    transfer_logs,
                )
            })
            .await
            .map_err(|e| format!("ティック盤面計算タスク失敗: {}", e))?;
        let board_tick_ms = board_tick_started.elapsed().as_millis();

        // 包囲陥落による滅亡時に最多奪取勢力（同数は最小ID）を攻撃側として記録するための集計
        let mut enc_extinct_attackers: HashMap<u16, (u16, usize)> = HashMap::new();
        for batch in &report.encirclement_capture_details {
            let count = batch.coords.len();
            if count == 0 || batch.capturing_faction_id == 0 {
                continue;
            }
            enc_extinct_attackers
                .entry(batch.victim_faction_id)
                .and_modify(|cur| {
                    if count > cur.1 || (count == cur.1 && batch.capturing_faction_id < cur.0) {
                        *cur = (batch.capturing_faction_id, count);
                    }
                })
                .or_insert((batch.capturing_faction_id, count));
        }

        let mut extinction_loot_logs: Vec<(u16, u16, i64)> = Vec::new();
        // Step 1 包囲滅亡報酬（生存攻撃勢力へ決算・AP補充前に反映）
        let mut pre_extinct_sorted: Vec<u16> = pre_extinct_factions.iter().copied().collect();
        pre_extinct_sorted.sort_unstable();
        for victim_u16 in pre_extinct_sorted {
            if already_extinct_factions.contains(&victim_u16) {
                continue;
            }
            let Some(&(att_u16, _)) = enc_extinct_attackers.get(&victim_u16) else {
                continue;
            };
            if att_u16 == 0 || pre_extinct_factions.contains(&att_u16) {
                continue;
            }
            let victim_pts = projected_points
                .get(&i64::from(victim_u16))
                .copied()
                .unwrap_or(0);
            let loot = crate::board::extinction_point_loot(victim_pts);
            if loot > 0 {
                let att_i64 = i64::from(att_u16);
                let bal = projected_points.entry(att_i64).or_insert(0);
                let before = *bal;
                *bal = before.saturating_add(loot);
                extinction_loot_logs.push((victim_u16, att_u16, *bal - before));
            }
        }
        // 残高差には滅亡報酬等も含まれるため、決算分だけを確定後の通知に渡す。
        let mut settlement_deltas = HashMap::new();
        // Step 2 決算反映（生存勢力の純増減を投影残高へ加算）
        if will_settle {
            for (&fid_u16, snap) in &economy_by_faction {
                if pre_extinct_factions.contains(&fid_u16) {
                    continue;
                }
                let delta = snap.net;
                let before = projected_points.get(&i64::from(fid_u16)).copied().unwrap_or(0);
                settlement_deltas.insert(fid_u16, before.saturating_add(delta).saturating_sub(before));
                if delta != 0 {
                    let fid_i64 = i64::from(fid_u16);
                    let bal = projected_points.entry(fid_i64).or_insert(0);
                    *bal = bal.saturating_add(delta);
                }
            }
        }

        // Step 4 決算後の残高で AP 補充量を決定（赤字勢力メンバーは端数切り捨てで半減）
        // DB 既滅亡・Step 1 滅亡勢力のメンバーは本 Tick で無所属化されるため赤字半減から除外する
        let mut ap_gains = if should_refill_ap {
            let ap_refill_points: HashMap<i64, i64> = if pre_extinct_factions.is_empty() {
                projected_points.clone()
            } else {
                projected_points
                    .iter()
                    .filter(|(&fid, _)| {
                        u16::try_from(fid)
                            .ok()
                            .is_none_or(|fu| !pre_extinct_factions.contains(&fu))
                    })
                    .map(|(&k, &v)| (k, v))
                    .collect()
            };
            self.compute_ap_refill_gains(refill_through, eff_refill_min, eff_refill_max, &ap_refill_points)
                .await?
        } else {
            Vec::new()
        };
        #[cfg(test)]
        self.wait_refill_gate(1).await;
        let mut ap_bonus_map: HashMap<i64, i64> = ap_gains.iter().copied().collect();

        // Step 4b 決算・通常AP補充後の残高とAPで自動APチャージを判定し、チャージ分を自動塗りへ即時渡す
        let planned_auto_charges = self
            .plan_auto_ap_charges(
                season_id,
                &plan,
                &mut projected_points,
                &pre_extinct_factions,
                &mut ap_gains,
                &mut ap_bonus_map,
            )
            .await?;
        let charged_cost_by_fid: HashMap<i64, i64> = planned_auto_charges
            .iter()
            .map(|c| (c.faction_id, c.cost))
            .collect();

        // Step 5 盤面ティック・決算・自動APチャージ後の状態に対して自動塗りシミュレーションを実行（最終凍結ティック・開幕直後はスキップ）
        let auto_paint_started = Instant::now();
        let auto_sim = if !should_refill_ap {
            AutoPaintSimulation::empty_with_development(
                tick_cells,
                tick_painters,
                tick_development,
            )
        } else {
            self.simulate_auto_paint_with_topology(
                season_id,
                board_width,
                board_height,
                tick_cells,
                tick_painters,
                tick_development,
                &tick_encirclement,
                if ap_gains.is_empty() {
                    None
                } else {
                    Some((&ap_bonus_map, eff_max_ap))
                },
                &pre_extinct_factions,
                updated_topology.clone(),
                war_rows,
                support_for_tick.clone(),
            )
            .await?
        };
        let auto_paint_ms = auto_paint_started.elapsed().as_millis();

        let mut final_cells = auto_sim.updated_cells;
        let mut final_development = auto_sim.updated_development;
        let mut stats_recalc_ms = 0u128;
        if auto_sim.stats_changed {
            let stats_started = Instant::now();
            let (cells_back, updated_stats) = tokio::task::spawn_blocking(move || {
                let stats = crate::tick::collect_faction_stats(&final_cells, board_width);
                (final_cells, stats)
            })
            .await
            .map_err(|e| format!("勢力統計再集計タスク失敗: {}", e))?;
            final_cells = cells_back;
            report.faction_stats = updated_stats;
            stats_recalc_ms = stats_started.elapsed().as_millis();
        }

        let mut auto_extinct_attackers: HashMap<i64, (u16, &'static str)> = HashMap::new();
        for &(def_fid, att_fid, reason) in &auto_sim.extinct_factions {
            auto_extinct_attackers.insert(def_fid as i64, (att_fid, reason));
            // Step 5 自動塗り滅亡報酬を投影残高へ加算
            if att_fid > 0 && !pre_extinct_factions.contains(&def_fid) {
                let victim_pts = projected_points
                    .get(&i64::from(def_fid))
                    .copied()
                    .unwrap_or(0);
                let loot = crate::board::extinction_point_loot(victim_pts);
                if loot > 0 {
                    let att_i64 = i64::from(att_fid);
                    let bal = projected_points.entry(att_i64).or_insert(0);
                    let before = *bal;
                    *bal = before.saturating_add(loot);
                    extinction_loot_logs.push((def_fid, att_fid, *bal - before));
                }
            }
        }

        let mut newly_extinct_factions = Vec::new();
        let mut newly_extinct_logs: Vec<(i64, String, u16, &'static str)> = Vec::new();
        let mut fallback_extinct_fids: Vec<u16> = Vec::new();
        let mut extinct_fid_set: HashSet<i64> = HashSet::new();
        let mut faction_names: HashMap<u16, String> = HashMap::with_capacity(faction_rows.len());
        let mut faction_updates: Vec<(i64, i64, i64, i64, i64)> =
            Vec::with_capacity(faction_rows.len());
        let mut point_updates = Vec::new();
        let mut has_non_charge_point_updates = false;
        for row in faction_rows {
            let fid: i64 = row.get("id");
            let fname: String = row.get("name");
            let orig_points: i64 = row.get("points");
            let balance = projected_points[&fid];
            if balance != orig_points {
                point_updates.push((fid, balance));
            }
            if let Ok(fid_u16) = u16::try_from(fid) {
                faction_names.insert(fid_u16, fname.clone());
            }
            let (terr, core) = u16::try_from(fid)
                .ok()
                .and_then(|id| report.faction_stats.get(&id).copied())
                .unwrap_or((0, 0));

            let auto_extinct = auto_extinct_attackers.get(&fid).copied();
            let is_auto_extinct = auto_extinct.is_some();
            // 滅亡または無人かつ無領土なら解散する
            let status = FactionStatus::read(&row);
            let is_fallback_extinct = !is_auto_extinct && status.is_extinct(terr, core);
            let FactionStatus { was_extinct, prev_terr, prev_core, ever_had_territory, unoccupied } = status;
            if is_auto_extinct || is_fallback_extinct {
                let (att_fid, reason) = if let Some((att, r)) = auto_extinct {
                    (att, r)
                } else if unoccupied && core == 0 && terr == 0
                    && ever_had_territory == 0
                    && prev_terr == 0
                    && prev_core == 0
                    && was_extinct == 0
                {
                    (0, "empty_faction")
                } else {
                    let enc_att = u16::try_from(fid)
                        .ok()
                        .and_then(|id| enc_extinct_attackers.get(&id).map(|&(att, _)| att))
                        .unwrap_or(0);
                    let reason = if prev_core == 0 && was_extinct == 0 && terr == 0 {
                        "no_territory"
                    } else {
                        "no_core"
                    };
                    (enc_att, reason)
                };
                newly_extinct_factions.push(fid);
                newly_extinct_logs.push((fid, fname, att_fid, reason));
                extinct_fid_set.insert(fid);
                if is_fallback_extinct {
                    if let Ok(fid_u16) = u16::try_from(fid) {
                        fallback_extinct_fids.push(fid_u16);
                    }
                }
            } else {
                let charge_cost = charged_cost_by_fid.get(&fid).copied().unwrap_or(0);
                if balance != orig_points && balance != orig_points.saturating_sub(charge_cost) {
                    has_non_charge_point_updates = true;
                }
                let ever_had = ever_had_territory != 0
                    || prev_terr > 0
                    || terr > 0
                    || auto_sim.painted_factions.contains(&fid);
                let ever_had_i64 = if ever_had { 1i64 } else { 0i64 };
                let terr_i64 = terr as i64;
                let core_i64 = core as i64;
                if terr_i64 != prev_terr
                    || core_i64 != prev_core
                    || was_extinct != 0
                    || ever_had_i64 != ever_had_territory
                {
                    faction_updates.push((fid, terr_i64, core_i64, 0i64, ever_had_i64));
                }
            }
        }

        let mut combined_painter_dirty_cids = auto_sim.painter_dirty_cids;
        combined_painter_dirty_cids.extend(report.painter_dirty_cids.iter().copied());
        let mut combined_dev_dirty_cids = auto_sim.development_dirty_cids;
        combined_dev_dirty_cids.extend(report.development_dirty_cids.iter().copied());
        let mut auto_updated_painters = auto_sim.updated_painters;
        let mut auto_updated_encirclement = auto_sim.updated_encirclement;
        let mut auto_changed_cells = auto_sim.changed_cells;
        let auto_sim_for_tx = AutoPaintSimulation {
            stats_changed: auto_sim.stats_changed,
            updated_cells: Vec::new(),
            updated_painters: Vec::new(),
            updated_development: Vec::new(),
            updated_encirclement: None,
            painter_dirty_cids: Vec::new(),
            development_dirty_cids: Vec::new(),
            changed_cells: Vec::new(),
            user_updates: auto_sim.user_updates,
            core_increments: auto_sim.core_increments,
            painted_factions: auto_sim.painted_factions,
            extinct_factions: auto_sim.extinct_factions,
            captured_enemy_cells: auto_sim.captured_enemy_cells,
            deferred_user_ids: auto_sim.deferred_user_ids,
        };

        let planned_conditional_ceasefires = self
            .simulate_due_conditional_ceasefires(
                season_id, &plan, &newly_extinct_logs, will_settle, is_manual,
                board_width,
                board_height,
                &rules,
                &faction_names,
                &extinct_fid_set,
                &projected_points,
                updated_topology.as_ref(),
                &mut fallback_extinct_fids,
                &mut final_cells,
                &mut auto_updated_painters,
                &mut final_development,
                &mut tick_encirclement,
                &mut auto_updated_encirclement,
                &mut auto_changed_cells,
                &mut combined_painter_dirty_cids,
                &mut combined_dev_dirty_cids,
                &mut report,
                &mut faction_updates,
            )
            .await?;


        let mut payloads = self
            .prepare_tick_payloads(
                board_width,
                board_height,
                final_cells,
                auto_updated_painters,
                final_development,
                combined_painter_dirty_cids,
                combined_dev_dirty_cids,
                auto_changed_cells,
                fallback_extinct_fids,
                &mut report.changed_cells,
            )
            .await?;

        // 自動塗り中の奪取・奪還による包囲経過リセットを反映したうえで、フォールバック滅亡・中核化分を整合させる
        if let Some(updated_enc) = auto_updated_encirclement {
            if updated_enc != tick_encirclement {
                tick_encirclement = updated_enc;
                report.encirclement_changed = true;
            }
        }
        if !tick_encirclement.is_empty() {
            let before_len = tick_encirclement.len();
            tick_encirclement.retain(|&idx, e| {
                payloads.final_cells
                    .get(idx)
                    .is_some_and(|c| c.is_land() && c.faction_id == e.owner_faction_id && !c.is_core())
            });
            if tick_encirclement.len() != before_len {
                report.encirclement_changed = true;
            }
        }

        // 差分の抽出とソートは SQLite 書き込み開始前に完了させる。
        let (mut tick_encirclement, mut encirclement_diff) = if report.encirclement_changed {
            let board = Arc::clone(&self.board);
            tokio::task::spawn_blocking(move || {
                let diff = crate::db::prepare_encirclement_diff(
                    &board.read().cell_encirclement, &tick_encirclement,
                );
                (tick_encirclement, diff)
            }).await.map_err(|e| format!("包囲差分計算失敗: {e}"))?
        } else {
            (tick_encirclement, Default::default())
        };

        // 操作ロック中は新規提案が入らない。保留分がある場合だけ変更セルを移して照合する。
        let changed_ownership = if !report.changed_cells.is_empty()
            && crate::api::has_pending_cessions(&self.pool, season_id, None)
                .await.map_err(|e| format!("ティック割譲提案確認失敗: {}", e))?
        {
            let board = Arc::clone(&self.board);
            let cells = std::mem::take(&mut report.changed_cells);
            let (cells, extinct, changes) = tokio::task::spawn_blocking(move || {
                let prev = board.read();
                let changes = cells.iter().filter_map(|&(x, y, next)| {
                    let old = prev.cells[prev.idx(x as usize, y as usize)].faction_id;
                    (old != 0 && old != next.faction_id && !extinct_fid_set.contains(&i64::from(old)))
                        .then_some((x, y, old, next.faction_id))
                }).collect::<Vec<_>>();
                (cells, extinct_fid_set, changes)
            }).await.map_err(|e| format!("割譲所有変更計算失敗: {e}"))?;
            report.changed_cells = cells;
            extinct_fid_set = extinct;
            changes
        } else {
            Vec::new()
        };

        // 決算と各報酬で個別に飽和した最終残高を保存する。差分の合算では上下限で順序が失われる。
        point_updates.retain(|(fid, _)| !extinct_fid_set.contains(fid));
        point_updates.sort_unstable_by_key(|&(fid, _)| fid);
        let has_point_updates = has_non_charge_point_updates;

        // 全 DB 更新（AP 補充・自動塗り・行動ログ・勢力集計・設定・変更チャンク・未確定タイムラプス）を単一 BEGIN IMMEDIATE トランザクションで原子的にコミット
        let cleared_enc_ids = self.board.read().encirclement_cleared_cell_ids();
        self.ensure_timelapse_capture_seq_synced_for_season(season_id)
            .await?;
        let tl_capture_seq = self.next_timelapse_capture_seq();
        // 滅亡で所属が変わる間は旧盤面の塗り数と確定後の所属を混在させない。
        let rankings_guard = (!newly_extinct_factions.is_empty())
            .then(|| self.begin_player_rankings_mutation());
        let db_commit_started = Instant::now();
        let TickEvents {
            charged_users,
            charged_factions,
            extinct_member_uids,
            encircled_victim_infos,
            ceasefires,
            expired_truce_infos,
            expired_protection_infos,
            clock_ticks,
            auto_cancelled_cessions,
            alerts,
        } = self
            .commit_tick(TickWrite {
                season_id,
                expected_gen,
                tl_capture_seq,
                is_manual,
                is_boundary,
                minute_key,
                hour_key,
                manual_op_id: manual_op_id.as_deref(),
                admin_session,
                newly_extinct_factions: &newly_extinct_factions,
                plan: &plan,
                ap_gains: &ap_gains,
                planned_auto_charges: &planned_auto_charges,
                will_settle,
                next_settlement_elapsed,
                protectorate_transfer_logs: &protectorate_transfer_logs,
                extinction_loot_logs: &extinction_loot_logs,
                report: &mut report,
                auto_sim_for_tx: &auto_sim_for_tx,
                faction_names: &faction_names,
                extinct_fid_set: &extinct_fid_set,
                newly_extinct_logs: &newly_extinct_logs,
                faction_updates,
                point_updates,
                payloads: &mut payloads,
                tick_encirclement: &mut tick_encirclement,
                board_width,
                board_height,
                encirclement_diff: &mut encirclement_diff,
                cleared_enc_ids: &cleared_enc_ids,
                changed_ownership: &changed_ownership,
                wars_for_tick: &wars_for_tick,
                support_for_tick: support_for_tick.as_ref(),
                planned_conditional_ceasefires: &planned_conditional_ceasefires,
            })
            .await?;
        #[cfg(test)]
        {
            let gate = self.tick_extinction_committed_hook.lock().take();
            if let Some((ready, resume)) = gate {
                ready.notify_one();
                resume.notified().await;
            }
        }

        let PreparedTickPayloads {
            final_cells,
            final_painters,
            final_development,
            index_chunk_ids,
            saved_chunk_ids,
            saved_painter_chunk_ids,
            saved_dev_chunk_ids,
            tl_snapshot_gz,
            ..
        } = payloads;
        let db_commit_ms = db_commit_started.elapsed().as_millis();
        if should_refill_ap {
            *self.auto_paint_deferred_user_ids.lock() = auto_sim_for_tx.deferred_user_ids;
        }

        // DB TX コミット成功後にメモリ盤面を更新し、同じ board.write() ロック内でチャンク数分のバージョンを進める
        let dev_changed = !saved_dev_chunk_ids.is_empty();
        let mut dev_diffs: Vec<(u16, u16, u8)> = Vec::new();
        let prepared_enc = crate::board::EncirclementRecords::prepare_tick(
            tick_encirclement, &encirclement_diff.owner_changes,
        );
        let retired_enc;
        let (start_ver, dev_ver) = {
            // index_chunk_ids は陸海・領有・中核の変化を含む。塗り手だけの差分も独立して判定。
            let mut board = self.board.write_tick(&index_chunk_ids, &saved_painter_chunk_ids);
            if dev_changed {
                let width = board.width;
                let height = board.height;
                let chunks_x = board.chunks_x;
                let threshold = crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD;
                'dev_chunks: for &cid in &saved_dev_chunk_ids {
                    let cx0 = (cid % chunks_x) * crate::board::CHUNK_SIZE;
                    let cy0 = (cid / chunks_x) * crate::board::CHUNK_SIZE;
                    let x_end = (cx0 + crate::board::CHUNK_SIZE).min(width);
                    let y_end = (cy0 + crate::board::CHUNK_SIZE).min(height);
                    for y in cy0..y_end {
                        let row = y * width;
                        for x in cx0..x_end {
                            let idx = row + x;
                            let new_d = final_development[idx];
                            if board.cell_development[idx] != new_d {
                                dev_diffs.push((x as u16, y as u16, new_d));
                                // 配信上限超過時は 12,001 件目で打ち切り、再同期指示へ切り替える
                                if dev_diffs.len() > threshold {
                                    break 'dev_chunks;
                                }
                            }
                        }
                    }
                }
            }
            board.cells = final_cells;
            board.cell_painters = final_painters;
            board.cell_development = final_development;
            board.record_painted_user_ids(
                auto_sim_for_tx
                    .user_updates
                    .iter()
                    .filter(|u| u.painted > 0 || u.reinforced > 0 || u.recolored > 0)
                    .filter_map(|u| u32::try_from(u.uid).ok()),
            );
            retired_enc = board.cell_encirclement.publish_tick(prepared_enc, &encirclement_diff.owner_changes);
            if report.encirclement_changed || !cleared_enc_ids.is_empty() {
                board.clear_encirclement_cleared_cells();
            }
            if let Some(topo) = updated_topology {
                board.set_terrain_topology(topo);
            }
            board.mark_index_dirty_ids(&index_chunk_ids);
            board.clear_chunk_dirty_ids(&saved_chunk_ids);
            board.clear_painter_chunk_dirty_ids(&saved_painter_chunk_ids);
            board.clear_development_chunk_dirty_ids(&saved_dev_chunk_ids);
            let dev_ver = if !dev_diffs.is_empty() {
                Some(self.bump_dev_version())
            } else {
                None
            };
            let start_ver = if !report.changed_cells.is_empty() {
                let chunk_count =
                    if report.changed_cells.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                        1
                    } else {
                        report.changed_cells.chunks(4000).len().max(1) as u64
                    };
                if !index_chunk_ids.is_empty() {
                    self.bump_encirclement_port_seas_version();
                }
                Some(self.bump_board_version_n(chunk_count).0)
            } else {
                if report.encirclement_changed || !cleared_enc_ids.is_empty() {
                    self.preview_bulk_epoch.fetch_add(1, Ordering::AcqRel);
                }
                None
            };
            // TX 確定済みの最終盤面を、再同期通知より先に最終版へ結び付ける。
            if self.map_generation.load(Ordering::Acquire) == expected_gen {
                let mut cache = self.snapshot_cache.write();
                *cache = Some(crate::state::CachedSnapshot {
                    version: self.snapshot_version.load(Ordering::Acquire),
                    map_generation: expected_gen,
                    cache_epoch: self.snapshot_cache_epoch.load(Ordering::Acquire),
                    board_width: board.width,
                    board_height: board.height,
                    gz_bytes: tl_snapshot_gz.into(),
                    cached_at: std::time::Instant::now(),
                });
            }
            (start_ver, dev_ver)
        };
        drop(retired_enc);
        if dev_ver.is_some() {
            self.clear_dev_snapshot_cache();
        }

        if let Some(next_offset) = next_offset_to_save {
            *self.manual_tick_offset.write() = next_offset;
        }
        if plan.advance_settlement {
            self.point_settlement_elapsed_ticks
                .store(next_settlement_elapsed, Ordering::Release);
        }
        if should_auto_freeze {
            self.auto_frozen_season_id
                .store(season_id, Ordering::Release);
        }
        self.endgame_boost_active
            .store(next_boost, Ordering::Release);
        // 決算カウント等のインメモリ状態反映後に勢力キャッシュ世代を進め、新旧混在を確実に検知させる
        self.invalidate_factions_cache();
        if !charged_users.is_empty() {
            self.send_event_to_users(&charged_users, encode_event_json(r#"{"type":"point_request_notice","history_only":true}"#));
        }
        drop(rankings_guard);

        settlement_deltas.retain(|fid, _| !extinct_fid_set.contains(&i64::from(*fid)));
        let effective_slot_now = slot_now.unwrap_or(target_now);
        let tick_num = self.tick_number_at(effective_slot_now);
        let phase = self.phase_at(target_now);
        let next_tick = self.next_refill_unix_at(target_now);

        self.broadcast_tick_commit_events(
            season_id,
            expected_gen,
            clock_ticks,
            tick_num,
            phase,
            next_tick,
            is_manual,
            should_auto_freeze,
            is_boundary,
            will_settle,
            &settlement_deltas,
            should_refill_ap,
            next_settlement_elapsed,
            next_boost,
            has_point_updates,
            &charged_factions,
            rules.point_settlement_interval_ticks,
            rules.tick_interval_minutes,
            start_ver,
            dev_ver,
            &dev_diffs,
            &report,
            newly_extinct_logs,
            &newly_extinct_factions,
            &faction_names,
            &faction_colors_for_tick,
            &extinct_member_uids,
            &extinct_fid_set,
            expired_truce_infos,
            expired_protection_infos,
            ceasefires,
            &encircled_victim_infos,
            &auto_cancelled_cessions,
            auto_sim_for_tx.user_updates,
            alerts,
        );

        let total_action_lock_ms = lock_started.elapsed().as_millis();
        tracing::info!(
            season_id,
            tick_num,
            board_width,
            board_height,
            changed_cells = report.changed_cells.len(),
            clone_ms,
            board_tick_ms,
            auto_paint_ms,
            stats_recalc_ms,
            db_commit_ms,
            total_action_lock_ms,
            "ターンティック実行完了"
        );
        drop(action_guard);

        // 公開済みの撮影は耐久キューから起動時に復旧できる。確定・公開区間は中断しない。
        let mut shutdown = self.subscribe_shutdown();
        if !self.is_shutting_down() {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|stop| *stop) => {}
                result = self.drain_pending_timelapse_captures() => {
                    if let Err(e) = result {
                        tracing::error!("ティック後の未確定タイムラプス確定に失敗しました: {}", e);
                    }
                }
            }
        }

        Ok(TickSummary {
            tick_number: tick_num,
            promoted_cores: report.promoted_cores,
            expired_old_cores: report.expired_old_cores,
            encircled_captures: report.encircled_captures,
            changed_cell_count: report.changed_cells.len(),
            newly_extinct_factions,
        })
    }

}

struct FactionStatus {
    was_extinct: i64,
    prev_terr: i64,
    prev_core: i64,
    ever_had_territory: i64,
    unoccupied: bool,
}

impl FactionStatus {
    fn read(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            was_extinct: row.get("is_extinct"),
            prev_terr: row.get("territory_count"),
            prev_core: row.get("core_count"),
            ever_had_territory: row.get("ever_had_territory"),
            unoccupied: row.get::<i64, _>("leader_user_id") <= 0 && row.get::<i64, _>("has_member") == 0,
        }
    }

    /// 自動塗りの前後で同じ滅亡・無人解散条件を使う。
    /// 起動時復旧等で既に解散待ち (`was_extinct != 0`) が確定した勢力は必ず解散を確定する。
    fn is_extinct(&self, terr: u32, core: u32) -> bool {
        self.was_extinct != 0
            || (core == 0
                && (self.prev_core > 0
                    || (terr == 0 && (self.unoccupied || self.ever_had_territory != 0 || self.prev_terr > 0))))
    }
}

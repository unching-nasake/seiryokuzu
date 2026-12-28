use super::super::*;

impl AppState {
    /// 発効予定の条件付き停戦を DB コミット前に盤面・外交作業状態上で一括評価・シミュレーションする。
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn simulate_due_conditional_ceasefires(
        &self,
        season_id: i64,
        plan: &super::pipeline::TickPlan,
        extinct_logs: &[(i64, String, u16, &'static str)],
        will_settle: bool, is_manual: bool,
        board_width: usize,
        board_height: usize,
        rules: &crate::board::GameRulesConfig,
        faction_names: &HashMap<u16, String>,
        extinct_fid_set: &HashSet<i64>,
        projected_points: &HashMap<i64, i64>,
        updated_topology: Option<&Arc<crate::board::TerrainTopology>>,
        fallback_extinct_fids: &mut Vec<u16>,
        final_cells: &mut Vec<crate::board::Cell>,
        auto_updated_painters: &mut Vec<u32>,
        final_development: &mut Vec<u8>,
        tick_encirclement: &mut HashMap<usize, crate::board::CellEncirclement>,
        auto_updated_encirclement: &mut Option<HashMap<usize, crate::board::CellEncirclement>>,
        auto_changed_cells: &mut Vec<(u16, u16, crate::board::Cell)>,
        combined_painter_dirty_cids: &mut Vec<usize>,
        combined_dev_dirty_cids: &mut Vec<usize>,
        report: &mut crate::tick::TickBoardReport,
        faction_updates: &mut Vec<(i64, i64, i64, i64, i64)>,
    ) -> Result<Vec<crate::db::ceasefire_terms::PlannedConditionalCeasefire>, String> {
        // 発効予定の条件付き停戦があれば DB コミット前に盤面・外交作業状態上で一括評価・シミュレーションする
        let next_clock_tick: i64 =
            sqlx::query_scalar("SELECT ticks + 1 FROM membership_clock WHERE id = 1")
                .fetch_one(&self.pool)
                .await
                .map_err(|e| format!("Tickカウンタ取得失敗: {e}"))?;
        // 通常の Tick では署名済み戦線の展開や並べ替えを避ける。
        let has_terms: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM ceasefire_schedules
             WHERE season_id=? AND effective_tick<=? AND terms_json!='[]')",
        ).bind(season_id).bind(next_clock_tick).fetch_one(&self.pool).await
            .map_err(|e| format!("条件付き停戦予定の確認失敗: {e}"))?;
        if !has_terms { return Ok(Vec::new()); }
        // 確定と同じ解散・待機再開を一時TXで実行し、現役の署名戦線と外交を一緒に読む。
        // 盤面走査より前にロールバックし、通知や履歴は確定TXだけで保存する。
        let mut projection = crate::db::begin_immediate(&self.pool).await.map_err(|e| e.to_string())?;
        Self::dissolve_extinct_factions_in_tx(&mut projection, season_id, extinct_logs,
            faction_names, i64::from(plan.next_tick_num)).await?;
        Self::advance_tick_cooldowns_and_logs_in_tx(&mut projection, season_id, faction_names,
            &plan.ap_cfg, plan.was_boost, plan.next_boost, report.promoted_cores,
            report.expired_old_cores, report.encircled_captures, report.supply_cut_abandons,
            will_settle, is_manual, plan.next_tick_num).await?;
        let due_conditional_rows = crate::db::ceasefires::due_schedules(&mut *projection, season_id, next_clock_tick)
            .await.map_err(|e| format!("条件付き停戦予定の取得失敗: {e}"))?;
        let has_conditional_terms = due_conditional_rows.iter().any(|row| row.3 != "[]");
        let planned_conditional_ceasefires: Vec<
            crate::db::ceasefire_terms::PlannedConditionalCeasefire,
        >;
        if !has_conditional_terms { projection.rollback().await.map_err(|e| e.to_string())?; return Ok(Vec::new()); }
        {
            // Step 1/2/5 反映後の投影残高をそのまま使用する（自動塗り変更分は次回決算）
            let mut projected_points = projected_points.clone();
            projected_points.retain(|fid, _| !extinct_fid_set.contains(fid));
            // 自動塗り後の包囲状態を先に取り込んでおき、割譲セルの包囲解除判定を正確に保つ
            if let Some(updated_enc) = auto_updated_encirclement.take() {
                if updated_enc != *tick_encirclement {
                    *tick_encirclement = updated_enc;
                    report.encirclement_changed = true;
                }
            }
            let alive_factions: HashSet<i64> = faction_names
                .keys()
                .map(|&id| i64::from(id))
                .filter(|id| !extinct_fid_set.contains(id))
                .collect();
            let color_rows: Vec<(i64, i64)> =
                sqlx::query_as("SELECT id, color_id FROM factions WHERE season_id = ?")
                    .bind(season_id)
                    .fetch_all(&mut *projection)
                    .await
                    .map_err(|e| format!("条件付き停戦用の勢力色取得失敗: {e}"))?;
            let faction_color_map: HashMap<u16, u8> = color_rows
                .into_iter()
                .filter_map(|(id, cid)| {
                    Some((
                        u16::try_from(id).ok()?,
                        cid.clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8,
                    ))
                })
                .collect();
            let alliance_rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT faction_id, alliance_id FROM live_alliance_members WHERE season_id = ? ORDER BY alliance_id, designated DESC, id",
            )
            .bind(season_id)
            .fetch_all(&mut *projection)
            .await
            .map_err(|e| format!("条件付き停戦用の同盟取得失敗: {e}"))?;
            let mut alliance_of = HashMap::with_capacity(alliance_rows.len());
            let mut leaders = HashMap::new();
            for (fid, aid) in alliance_rows {
                if !extinct_fid_set.contains(&fid) {
                    leaders.entry(aid).or_insert(fid);
                    alliance_of.insert(fid, aid);
                }
            }
            let prot_rows: Vec<(i64, i64, String)> = sqlx::query_as(
                "SELECT p.suzerain_faction_id, p.protectorate_faction_id, f.name
                 FROM protectorates p
                 JOIN factions f ON f.id = p.protectorate_faction_id AND f.season_id = p.season_id
                 WHERE p.season_id = ?",
            )
            .bind(season_id)
            .fetch_all(&mut *projection)
            .await
            .map_err(|e| format!("条件付き停戦用の保護国取得失敗: {e}"))?;
            let mut protectorates = HashSet::with_capacity(prot_rows.len());
            let mut protectorate_names = HashMap::with_capacity(prot_rows.len());
            for (suz, prot, pname) in prot_rows {
                if !extinct_fid_set.contains(&suz) && !extinct_fid_set.contains(&prot) {
                    protectorates.insert((suz, prot));
                    protectorate_names.insert((suz, prot), pname);
                }
            }
            let war_pairs_db: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
            )
            .bind(season_id)
            .fetch_all(&mut *projection)
            .await
            .map_err(|e| format!("条件付き停戦用の戦争取得失敗: {e}"))?;
            let active_wars: HashSet<(i64, i64)> = war_pairs_db
                .into_iter()
                .filter(|(a, b)| !extinct_fid_set.contains(a) && !extinct_fid_set.contains(b))
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect();
            let cd_rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT faction_id, remaining_ticks FROM protectorate_cooldowns
                 WHERE season_id = ? AND remaining_ticks > 0",
            )
            .bind(season_id)
            .fetch_all(&mut *projection)
            .await
            .map_err(|e| format!("条件付き停戦用のクールダウン取得失敗: {e}"))?;
            // 発効順に消える署名席を追跡する。無所属で署名した勢力の後日加盟とは区別する。
            let seats: Vec<(i64, i64, i64)> = sqlx::query_as(
                "SELECT DISTINCT r.war_id,r.fid,r.alliance_id FROM war_roster r
                 JOIN ceasefire_schedules s ON s.war_id=r.war_id
                 WHERE s.season_id=? AND s.effective_tick<=? AND r.alliance_id IS NOT NULL")
                .bind(season_id).bind(next_clock_tick).fetch_all(&mut *projection)
                .await.map_err(|e| e.to_string())?;
            let signed_seats: HashMap<_, _> = seats.into_iter().map(|(w,f,a)| ((w,f),a)).collect();
            projection.rollback().await.map_err(|e| e.to_string())?;
            let mut cooldowns = HashMap::with_capacity(cd_rows.len());
            for (fid, rem) in cd_rows {
                if !extinct_fid_set.contains(&fid) && rem > 0 {
                    cooldowns.insert(fid, rem);
                }
            }

            let mut sim_state = crate::db::ceasefire_terms::ProtectorateSimState {
                alive_factions,
                faction_stats: HashMap::new(),
                alliance_of,
                protectorates,
                protectorate_names,
                active_wars,
                cooldowns,
            };
            let max_subjects = rules.protectorate_max_subjects;
            let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;
            let rejoin_cd = rules.protectorate_rejoin_cooldown_ticks;
            let pre_clear_fids = std::mem::take(fallback_extinct_fids);
            let topo_for_sim = updated_topology.cloned();
            let enc_for_sim = std::mem::take(tick_encirclement);
            let cells_for_sim = std::mem::take(final_cells);
            let painters_for_sim = std::mem::take(auto_updated_painters);
            let dev_for_sim = std::mem::take(final_development);
            let (
                cells_out,
                painters_out,
                dev_out,
                enc_out,
                sim_plans,
                sim_changed_cells,
                sim_painter_dirty,
                sim_dev_dirty,
                sim_enc_changed,
                touched_fids,
                updated_stats,
            ) = tokio::task::spawn_blocking(move || {
                let mut tmp_board = Board::for_simulation_with_development(
                    board_width,
                    board_height,
                    cells_for_sim,
                    painters_for_sim,
                    dev_for_sim,
                    enc_for_sim,
                );
                if let Some(topo) = topo_for_sim {
                    tmp_board.set_terrain_topology(topo);
                }
                let mut changed_cells: Vec<(u16, u16, crate::board::Cell)> = Vec::new();
                let mut painter_dirty: Vec<usize> = Vec::new();
                let mut dev_dirty: Vec<usize> = Vec::new();
                let mut enc_changed = false;
                let mut touched: HashSet<u16> = HashSet::new();
                if !pre_clear_fids.is_empty() {
                    let fids_set: HashSet<u16> = pre_clear_fids.into_iter().collect();
                    let cleared = tmp_board.clear_factions_cells_in_place(&fids_set);
                    if !cleared.is_empty() {
                        let dirty_idx_cids: Vec<usize> = cleared
                            .iter()
                            .map(|&(x, y, _)| {
                                (y as usize / CHUNK_SIZE) * tmp_board.chunks_x
                                    + (x as usize / CHUNK_SIZE)
                            })
                            .collect();
                        tmp_board.mark_index_dirty_ids(&dirty_idx_cids);
                        changed_cells.extend(cleared);
                    }
                    painter_dirty.extend(tmp_board.take_painter_dirty_chunks());
                    dev_dirty.extend(tmp_board.take_development_dirty_chunks());
                }
                // 自動塗り・滅亡クリア反映後の最新盤面から順位用 stats を初期化する
                sim_state.faction_stats =
                    crate::tick::collect_faction_stats(&tmp_board.cells, tmp_board.width)
                        .into_iter()
                        .map(|(fid, (terr, core))| {
                            (i64::from(fid), (i64::from(terr), i64::from(core)))
                        })
                        .collect();
                let mut ended = HashSet::new();
                let mut plans_out = Vec::with_capacity(due_conditional_rows.len());
                'schedule: for (war_id, sender, recipient, raw_terms, signed_pairs, unchanged, ..) in due_conditional_rows {
                    if !unchanged && raw_terms != "[]" { continue; }
                    let pairs = if war_id == 0 {
                        vec![(sender.min(recipient), sender.max(recipient))]
                    } else {
                        signed_pairs.as_deref().and_then(|s| serde_json::from_str::<Vec<(i64, i64)>>(s).ok())
                            .unwrap_or_default()
                    };
                    let parsed = match crate::db::ceasefire_terms::parse_terms_json_strict(&raw_terms) {
                        Ok(terms) => terms,
                        Err(reason) => {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    war_id,
                                    sender,
                                    recipient,
                                    reason,
                                },
                            );
                            continue;
                        }
                    };
                    let seat_lost = |fid| signed_seats.get(&(war_id, fid))
                        .is_some_and(|aid| sim_state.alliance_of.get(&fid) != Some(aid));
                    if war_id > 0 && pairs.iter().any(|&(a,b)| ended.contains(&(a,b)) || seat_lost(a) || seat_lost(b)) {
                        if !parsed.is_empty() {
                            plans_out.push(crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                war_id, sender, recipient, reason: "先行停戦で署名戦線が変わりました".into(),
                            });
                            continue;
                        }
                    }
                    if parsed.is_empty() {
                        ended.extend(pairs.iter().copied());
                        for pair in &pairs { sim_state.active_wars.remove(pair); }
                        continue;
                    }
                    if war_id == 0 && !sim_state.active_wars.contains(&pairs[0]) {
                        continue;
                    }
                    if war_id > 0 && (!sim_state.alive_factions.contains(&sender)
                        || !sim_state.alive_factions.contains(&recipient)
                        || !pairs.iter().any(|(a,b)| sim_state.alive_factions.contains(a) && sim_state.alive_factions.contains(b))) {
                        plans_out.push(crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                            war_id, sender, recipient, reason: "署名した勢力または対象戦線が消滅しました".into(),
                        });
                        continue;
                    }
                    let mut disbands = Vec::new();
                    let mut cessions_spec = Vec::new();
                    let mut releases_spec = Vec::new();
                    let mut formed_spec = None;
                    let mut point_transfer_spec = Vec::new();
                    for t in parsed {
                        match t {
                            crate::db::ceasefire_terms::CeasefireTerm::Cession {
                                from_faction_id,
                                to_faction_id,
                                spans,
                                ..
                            } => cessions_spec.push((from_faction_id, to_faction_id, spans)),
                            crate::db::ceasefire_terms::CeasefireTerm::ReleaseProtectorate {
                                suzerain_faction_id,
                                protectorate_faction_id,
                                protectorate_name,
                            } => releases_spec.push((
                                suzerain_faction_id,
                                protectorate_faction_id,
                                protectorate_name,
                            )),
                            crate::db::ceasefire_terms::CeasefireTerm::Protectorate {
                                suzerain_faction_id,
                                protectorate_faction_id,
                            } => formed_spec = Some((suzerain_faction_id, protectorate_faction_id)),
                            crate::db::ceasefire_terms::CeasefireTerm::DisbandAlliance { faction_id, alliance_id, .. } =>
                                disbands.push((faction_id, alliance_id)),
                            crate::db::ceasefire_terms::CeasefireTerm::AllianceBan { .. } => {}
                            crate::db::ceasefire_terms::CeasefireTerm::PointTransfer {
                                from_faction_id,
                                to_faction_id,
                                amount,
                            } => {
                                point_transfer_spec.push((from_faction_id, to_faction_id, amount))
                            }
                        }
                    }

                    if disbands.iter().any(|(fid, aid)| leaders.get(aid) != Some(fid)) {
                        plans_out.push(crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                            war_id, sender, recipient, reason: crate::db::ceasefire_terms::DISBAND_INVALID.into(),
                        });
                        continue;
                    }
                    // 1. ポイント移譲条件を産出加算後の予測残高で検査（発効順）
                    let totals = crate::db::ceasefire_terms::payment_totals(&point_transfer_spec);
                    for &(pt_from, pt_to, _) in &point_transfer_spec {
                        let pt_amt = totals[&pt_from];
                        if !sim_state.alive_factions.contains(&pt_from)
                            || !sim_state.alive_factions.contains(&pt_to)
                        {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    war_id,
                                    sender,
                                    recipient,
                                    reason: "ポイント移譲の当事勢力がすでに存在しません".into(),
                                },
                            );
                            continue 'schedule;
                        }
                        let avail = projected_points.get(&pt_from).copied().unwrap_or(0);
                        if i128::from(avail) < pt_amt {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    war_id,
                                    sender,
                                    recipient,
                                    reason: format!(
                                        "勢力ポイントが不足しています（必要: {pt_amt} / 残高: {avail}）"
                                    ),
                                },
                            );
                            continue 'schedule;
                        }
                    }

                    // 2. 割譲条件（1〜2方向）を仮評価し、全方向通過時のみまとめて適用する
                    let mut cession_fail: Option<String> = None;
                    let mut pending_diffs: Vec<(
                        i64,
                        i64,
                        Option<crate::board::CessionDiffResult>,
                    )> = Vec::with_capacity(cessions_spec.len());
                    let mut ceded = HashMap::<i64,(u64,u64)>::new();
                    for (from_id, to_id, spans) in cessions_spec {
                        let (Ok(from_u16), Ok(to_u16)) =
                            (u16::try_from(from_id), u16::try_from(to_id))
                        else {
                            cession_fail = Some("割譲対象の勢力IDが不正です".into());
                            break;
                        };
                        let eval_res = crate::db::ceasefire_terms::evaluate_cession_term_on_board(
                            &tmp_board, from_u16, to_u16, &spans, false, true,
                        );
                        if let Some(reason) = eval_res.block_reason {
                            cession_fail = Some(reason);
                            break;
                        }
                        if eval_res.already_owned_by_target {
                            pending_diffs.push((from_id, to_id, None));
                            continue;
                        }
                        let total = ceded.entry(from_id).or_default();
                        total.0 += u64::from(eval_res.eval.active_cell_count);
                        total.1 += u64::from(eval_res.eval.active_core_count);
                        if total.0 >= u64::from(eval_res.eval.from_total_territory)
                            || total.1 >= u64::from(eval_res.eval.from_total_cores) {
                            cession_fail = Some("割譲の合計で領土または中核がなくなります".into());
                            break;
                        }
                        let Some(&to_color) = faction_color_map.get(&to_u16) else {
                            cession_fail = Some("受取勢力が存在しないため条件不成立です".into());
                            break;
                        };
                        let diff = tmp_board.collect_cession_diffs(
                            from_u16,
                            to_u16,
                            to_color,
                            "partial",
                            &eval_res.eval.active_spans,
                            false,
                        );
                        if diff.ceded_cell_count == 0
                            || diff.from_remaining_territory == 0
                            || diff.from_remaining_cores == 0
                        {
                            cession_fail = Some("割譲後の領土・中核残存条件を満たせません".into());
                            break;
                        }
                        pending_diffs.push((from_id, to_id, Some(diff)));
                    }
                    if let Some(reason) = cession_fail {
                        plans_out.push(
                            crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                war_id,
                                sender,
                                recipient,
                                reason,
                            },
                        );
                        continue;
                    }

                    // 2.5. 同一条約のすべての割譲を仮反映した統計・盤面で保護国解除・保護国化条件（順位・地理）を検証する
                    // （元の tmp_board / projected_points / sim_state にはまだ一切反映しない）
                    let mut post_cession_stats_backup: Option<HashMap<i64, (i64, i64)>> = None;
                    let has_cession_diffs = pending_diffs.iter().any(|(_, _, d)| d.is_some());
                    if has_cession_diffs && formed_spec.is_some() {
                        let mut adjusted = sim_state.faction_stats.clone();
                        for (from_id, to_id, diff_opt) in &pending_diffs {
                            if let Some(diff) = diff_opt {
                                if let Some(entry) = adjusted.get_mut(from_id) {
                                    entry.0 = (entry.0 - i64::from(diff.ceded_cell_count)).max(0);
                                    entry.1 = (entry.1 - i64::from(diff.ceded_core_count)).max(0);
                                }
                                let entry = adjusted.entry(*to_id).or_insert((0, 0));
                                entry.0 += i64::from(diff.ceded_cell_count);
                            }
                        }
                        post_cession_stats_backup =
                            Some(std::mem::replace(&mut sim_state.faction_stats, adjusted));
                    }
                    let check_prot_res = sim_state.check_protectorate_terms(
                        &releases_spec,
                        formed_spec,
                        &disbands,
                        &pairs,
                        max_subjects,
                        suzerain_rank_limit,
                    );
                    if let Some(orig_stats) = post_cession_stats_backup {
                        sim_state.faction_stats = orig_stats;
                    }
                    let applied_releases = match check_prot_res {
                        Ok(r) => r,
                        Err(reason) => {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    war_id,
                                    sender,
                                    recipient,
                                    reason,
                                },
                            );
                            continue;
                        }
                    };
                    if let Some((suz, prot)) = formed_spec {
                        if !sim_state.protectorates.contains(&(suz, prot)) {
                            let w = tmp_board.width;
                            let mut overrides: HashMap<usize, (u16, bool)> = HashMap::new();
                            for &(_, _, ref diff_opt) in &pending_diffs {
                                if let Some(diff) = diff_opt {
                                    for &(x, y, next_cell) in &diff.diffs {
                                        overrides.insert(
                                            (y as usize) * w + (x as usize),
                                            (next_cell.faction_id, next_cell.is_core()),
                                        );
                                    }
                                }
                            }
                            if let Err(reason) =
                                crate::db::ceasefire_terms::check_protectorate_connectivity_with_overrides(
                                    &tmp_board,
                                    suz,
                                    prot,
                                    &overrides,
                                )
                            {
                                plans_out.push(
                                    crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                        war_id,
                                        sender,
                                        recipient,
                                        reason,
                                    },
                                );
                                continue;
                            }
                        }
                    }

                    // 3. 全条件通過: 盤面セル・塗り記録・包囲状態・作業外交状態へ確定反映
                    let mut applied_cessions = Vec::new();
                    let mut treaty_dirty_idx_cids: Vec<usize> = Vec::new();
                    let w = tmp_board.width;
                    for (from_id, to_id, diff_opt) in pending_diffs {
                        let Some(diff) = diff_opt else {
                            continue;
                        };
                        for &(x, y, next_cell) in &diff.diffs {
                            let idx = (y as usize) * w + (x as usize);
                            tmp_board.cells[idx] = next_cell;
                            let cid = (y as usize / CHUNK_SIZE) * tmp_board.chunks_x
                                + (x as usize / CHUNK_SIZE);
                            treaty_dirty_idx_cids.push(cid);
                            if tmp_board.cell_painters[idx] != 0 {
                                tmp_board.cell_painters[idx] = 0;
                                painter_dirty.push(cid);
                            }
                            if tmp_board.cell_encirclement.remove(&idx).is_some() {
                                enc_changed = true;
                            }
                            changed_cells.push((x, y, next_cell));
                        }
                        if let Ok(fu) = u16::try_from(from_id) {
                            touched.insert(fu);
                        }
                        if let Ok(tu) = u16::try_from(to_id) {
                            touched.insert(tu);
                        }
                        applied_cessions.push(
                            crate::db::ceasefire_terms::AppliedCeasefireCession {
                                from_faction_id: from_id,
                                to_faction_id: to_id,
                                ceded_spans: diff.ceded_spans,
                                ceded_cell_count: diff.ceded_cell_count,
                                ceded_core_count: diff.ceded_core_count,
                            },
                        );
                    }
                    if !treaty_dirty_idx_cids.is_empty() {
                        treaty_dirty_idx_cids.sort_unstable();
                        treaty_dirty_idx_cids.dedup();
                        tmp_board.mark_index_dirty_ids(&treaty_dirty_idx_cids);
                        // 同一 Tick の後続条約が割譲後の最新順位を参照できるよう差分更新する
                        for ac in &applied_cessions {
                            if let Some(entry) = sim_state.faction_stats.get_mut(&ac.from_faction_id) {
                                entry.0 = (entry.0 - i64::from(ac.ceded_cell_count)).max(0);
                                entry.1 = (entry.1 - i64::from(ac.ceded_core_count)).max(0);
                            }
                            let entry = sim_state.faction_stats.entry(ac.to_faction_id).or_insert((0, 0));
                            entry.0 += i64::from(ac.ceded_cell_count);
                        }
                    }
                    // 周辺・遠隔の包囲経過は停戦発効後の確定TXで照合する。
                    for (_, aid) in disbands {
                        leaders.remove(&aid);
                        sim_state.alliance_of.retain(|_, id| *id != aid);
                    }
                    ended.extend(pairs.iter().copied());
                    sim_state.apply_committed_terms(
                        &pairs,
                        &applied_releases,
                        formed_spec,
                        rejoin_cd,
                    );
                    let applied_point_transfer = point_transfer_spec.into_iter().map(|(pt_from, pt_to, pt_amt)| {
                        let from_bal = projected_points.entry(pt_from).or_insert(0);
                        *from_bal = (*from_bal - pt_amt).max(0);
                        let to_bal = projected_points.entry(pt_to).or_insert(0);
                        *to_bal = to_bal.saturating_add(pt_amt);
                        crate::db::ceasefire_terms::AppliedCeasefirePointTransfer {
                            from_faction_id: pt_from,
                            to_faction_id: pt_to,
                            amount: pt_amt,
                        }
                    }).collect();
                    plans_out.push(
                        crate::db::ceasefire_terms::PlannedConditionalCeasefire::Execute {
                            war_id,
                            sender,
                            recipient,
                            cessions: applied_cessions,
                            releases: applied_releases,
                            formed_protectorate: formed_spec,
                            point_transfer: applied_point_transfer,
                        },
                    );
                }
                let updated_stats = if !touched.is_empty() {
                    Some(crate::tick::collect_faction_stats(
                        &tmp_board.cells,
                        tmp_board.width,
                    ))
                } else {
                    None
                };
                (
                    tmp_board.cells,
                    tmp_board.cell_painters,
                    tmp_board.cell_development,
                    tmp_board.cell_encirclement.into_map(),
                    plans_out,
                    changed_cells,
                    painter_dirty,
                    dev_dirty,
                    enc_changed,
                    touched,
                    updated_stats,
                )
            })
            .await
            .map_err(|e| format!("条件付き停戦シミュレーションタスク失敗: {e}"))?;

            *final_cells = cells_out;
            *auto_updated_painters = painters_out;
            *final_development = dev_out;
            *tick_encirclement = enc_out;
            planned_conditional_ceasefires = sim_plans;
            auto_changed_cells.extend(sim_changed_cells);
            combined_painter_dirty_cids.extend(sim_painter_dirty);
            combined_dev_dirty_cids.extend(sim_dev_dirty);
            if sim_enc_changed {
                report.encirclement_changed = true;
            }
            if let Some(stats) = updated_stats {
                report.faction_stats = stats;
                let mut upd_idx: HashMap<i64, usize> = faction_updates
                    .iter()
                    .enumerate()
                    .map(|(i, row)| (row.0, i))
                    .collect();
                for fid_u16 in touched_fids {
                    let fid_i64 = i64::from(fid_u16);
                    if extinct_fid_set.contains(&fid_i64) {
                        continue;
                    }
                    let (terr, core) = report.faction_stats.get(&fid_u16).copied().unwrap_or((0, 0));
                    let row = (fid_i64, i64::from(terr), i64::from(core), 0i64, 1i64);
                    if let Some(&pos) = upd_idx.get(&fid_i64) {
                        faction_updates[pos] = row;
                    } else {
                        upd_idx.insert(fid_i64, faction_updates.len());
                        faction_updates.push(row);
                    }
                }
            }
        }

        Ok(planned_conditional_ceasefires)
    }
}

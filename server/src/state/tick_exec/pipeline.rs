use super::super::*;

/// ティック永続化・タイムラプス保存向けに抽出した盤面・チャンク出力一式
struct PreparedTickPayloads {
    final_cells: Vec<crate::board::Cell>,
    final_painters: Vec<u32>,
    final_development: Vec<u8>,
    index_chunk_ids: Vec<usize>,
    saved_chunk_ids: Vec<usize>,
    saved_painter_chunk_ids: Vec<usize>,
    saved_dev_chunk_ids: Vec<usize>,
    chunk_payloads: Vec<(usize, Vec<u8>)>,
    painter_chunk_payloads: Vec<(usize, Vec<u8>)>,
    dev_chunk_payloads: Vec<(usize, Vec<u8>)>,
    tl_snapshot_gz: Vec<u8>,
}

struct TickPlan {
    ap_cfg: ApConfig,
    cost_cfg: crate::board::CostConfig,
    rules: GameRulesConfig,
    next_offset_to_save: Option<u32>,
    next_tick_num: u32,
    should_auto_freeze: bool,
    was_boost: bool,
    next_boost: bool,
    should_refill_ap: bool,
    eff_max_ap: i64,
    eff_refill_min: i64,
    eff_refill_max: i64,
}

struct TickWrite<'a> {
    season_id: i64,
    expected_gen: u64,
    tl_capture_seq: u64,
    is_manual: bool,
    is_boundary: bool,
    minute_key: Option<i64>,
    hour_key: Option<(i64, u32)>,
    manual_op_id: Option<&'a str>,
    admin_session: Option<&'a crate::api::admin::AdminSessionGuard>,
    newly_extinct_factions: &'a [i64],
    plan: &'a TickPlan,
    ap_gains: &'a [(i64, i64)],
    will_settle: bool,
    next_settlement_elapsed: u16,
    protectorate_transfer_logs: &'a [(u16, u16, i64)],
    extinction_loot_logs: &'a [(u16, u16, i64)],
    report: &'a crate::tick::TickBoardReport,
    auto_sim_for_tx: &'a AutoPaintSimulation,
    faction_names: &'a HashMap<u16, String>,
    extinct_fid_set: &'a HashSet<i64>,
    newly_extinct_logs: &'a [(i64, String, u16, &'static str)],
    faction_updates: Vec<(i64, i64, i64, i64, i64)>,
    point_updates: Vec<(i64, i64)>,
    payloads: &'a PreparedTickPayloads,
    board_width: usize,
    board_height: usize,
    encirclement_diff: &'a crate::db::EncirclementDiff,
    cleared_enc_ids: &'a [usize],
    changed_ownership: &'a [(u16, u16, u16, u16)],
    planned_conditional_ceasefires: &'a [crate::db::ceasefire_terms::PlannedConditionalCeasefire],
}

struct TickAlert {
    reservation: CoreAttackBatchNotifyReservation,
    group: (Vec<i64>, Vec<[u16; 2]>, usize),
    attacker_name: String,
}

// 通知履歴の保存失敗・キャンセル時はライブ配信と履歴の両方の予約を戻す。
struct AlertGuard<'a> {
    state: &'a AppState,
    alerts: Vec<TickAlert>,
}

impl Drop for AlertGuard<'_> {
    fn drop(&mut self) {
        for alert in &self.alerts {
            self.state.rollback_core_attack_batch_notify_all(alert.reservation);
        }
    }
}

struct TickEvents {
    extinct_member_uids: HashMap<i64, Vec<i64>>,
    encircled_victim_infos: Vec<super::tx::EncircledVictimInfo>,
    ceasefires: Vec<crate::db::ceasefires::Notice>,
    expired_truce_infos: Vec<(i64, i64, String, String, Vec<i64>, bool)>,
    expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
    clock_ticks: i64,
    auto_cancelled_cessions: Vec<crate::api::AutoCancelledCession>,
    alerts: Vec<TickAlert>,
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
            eff_max_ap,
            eff_refill_min,
            eff_refill_max,
        })
    }

    async fn commit_tick(&self, input: TickWrite<'_>) -> Result<TickEvents, String> {
        let TickWrite {
            season_id,
            expected_gen,
            tl_capture_seq,
            is_manual,
            is_boundary,
            minute_key,
            hour_key,
            manual_op_id,
            admin_session,
            newly_extinct_factions,
            plan,
            ap_gains,
            will_settle,
            next_settlement_elapsed,
            protectorate_transfer_logs,
            extinction_loot_logs,
            report,
            auto_sim_for_tx,
            faction_names,
            extinct_fid_set,
            newly_extinct_logs,
            faction_updates,
            point_updates,
            payloads,
            board_width,
            board_height,
            encirclement_diff,
            cleared_enc_ids,
            changed_ownership,
            planned_conditional_ceasefires,
        } = input;
        let TickPlan {
            ap_cfg,
            rules,
            next_offset_to_save,
            next_tick_num,
            should_auto_freeze,
            was_boost,
            next_boost,
            should_refill_ap,
            eff_max_ap,
            eff_refill_min,
            eff_refill_max,
            ..
        } = *plan;
        let PreparedTickPayloads {
            chunk_payloads,
            painter_chunk_payloads,
            dev_chunk_payloads,
            final_cells,
            tl_snapshot_gz,
            ..
        } = payloads;
        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("ティック更新TX開始失敗: {}", e))?;
        if let Some(session) = admin_session {
            crate::api::admin::verify_admin_write_session_in_tx_status(&mut tx, self, session)
                .await
                .map_err(super::admin_auth_err_to_string)?;
        }

        Self::apply_tick_ap_refills_in_tx(
            &mut tx,
            ap_gains,
            eff_max_ap,
            eff_refill_min,
            eff_refill_max,
        )
        .await?;

        // 手動再着色は盤面ティックより前の操作。排他中は保留列が変わらないため成功時だけ消去する。
        let recolor_logs: Vec<_> = self.pending_recolor_logs.lock().iter()
            .filter(|log| log.season_id == season_id && log.map_generation == expected_gen)
            .cloned()
            .collect();
        Self::save_recolor_logs_in_tx(&mut tx, &recolor_logs)
            .await.map_err(|e| format!("再着色ログ保存失敗: {e}"))?;

        // 盤面ティック（包囲陥落）→ 自動塗りの実処理順で行動ログと戦争奪取数を同一TX内に記録する
        let encircled_victim_infos = Self::record_encirclement_captures_in_tx(
            &mut tx,
            season_id,
            &report.encirclement_capture_details,
            faction_names,
            extinct_fid_set,
        )
        .await?;

        Self::record_supply_cut_abandons_in_tx(
            &mut tx,
            season_id,
            &report.supply_cut_abandon_details,
            faction_names,
        )
        .await?;

        let point_unit = self.current_point_unit();
        Self::record_protectorate_transfers_in_tx(
            &mut tx,
            season_id,
            protectorate_transfer_logs,
            faction_names,
            &point_unit,
        )
        .await?;

        Self::persist_auto_paint_in_tx(
            &mut tx,
            season_id,
            auto_sim_for_tx,
            faction_names,
            extinct_fid_set,
        )
        .await?;

        let extinct_member_uids = Self::dissolve_extinct_factions_in_tx(
            &mut tx,
            season_id,
            newly_extinct_logs,
            faction_names,
            i64::from(next_tick_num),
        )
        .await?;

        Self::record_extinction_loot_in_tx(
            &mut tx,
            season_id,
            extinction_loot_logs,
            faction_names,
            extinct_fid_set,
            &point_unit,
        )
        .await?;

        let log_tick_num = if should_auto_freeze {
            next_tick_num.min(rules.max_ticks)
        } else {
            next_tick_num
        };
        let (mut expired_truce_infos, expired_protection_infos, clock_ticks) =
            Self::advance_tick_cooldowns_and_logs_in_tx(
                &mut tx,
                season_id,
                faction_names,
                &ap_cfg,
                was_boost,
                next_boost,
                report.promoted_cores,
                report.expired_old_cores,
                report.encircled_captures,
                report.supply_cut_abandons,
                will_settle,
                is_manual,
                log_tick_num,
            )
            .await?;

        if should_auto_freeze {
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    0,
                    "system",
                    "最大T到達により凍結フェーズへ移行",
                ),
            )
            .await
            .map_err(|e| format!("行動ログ記録失敗: {}", e))?;
        } else if is_boundary {
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    0,
                    "system",
                    "開催期間終了により凍結フェーズへ移行",
                ),
            )
            .await
            .map_err(|e| format!("行動ログ記録失敗: {}", e))?;
        }

        // 5列×180件でSQLiteの旧バインド上限999以内に収める。
        for batch in faction_updates.chunks(180) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "WITH stats(fid,terr,cores,extinct,ever) AS (",
            );
            q.push_values(batch, |mut row, &(fid, terr, cores, extinct, ever)| {
                row.push_bind(fid).push_bind(terr).push_bind(cores).push_bind(extinct).push_bind(ever);
            });
            q.push(") UPDATE factions SET territory_count=stats.terr, core_count=stats.cores,
                    is_extinct=stats.extinct, ever_had_territory=stats.ever FROM stats WHERE factions.id=stats.fid");
            q.build().execute(&mut *tx).await
                .map_err(|e| format!("勢力集計更新失敗: {e}"))?;
        }
        for batch in point_updates.chunks(250) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "WITH p(fid,delta) AS (",
            );
            q.push_values(batch, |mut row, &(fid, delta)| {
                row.push_bind(fid).push_bind(delta);
            });
            q.push(
                ") UPDATE factions SET points = CASE \
                  WHEN p.delta > 0 THEN CASE WHEN points >= 9223372036854775807 - p.delta THEN 9223372036854775807 ELSE points + p.delta END \
                  WHEN p.delta = -9223372036854775808 THEN CASE WHEN points <= 0 THEN -9223372036854775808 ELSE points + p.delta END \
                  WHEN p.delta < 0 THEN CASE WHEN points <= -9223372036854775808 - p.delta THEN -9223372036854775808 ELSE points + p.delta END \
                  ELSE points END \
                 FROM p WHERE factions.id = p.fid",
            );
            q.build().execute(&mut *tx).await
                .map_err(|e| format!("勢力ポイント更新失敗: {e}"))?;
        }

        if should_refill_ap {
            save_setting_tx(
                &mut tx,
                "point_settlement_elapsed_ticks",
                &next_settlement_elapsed.to_string(),
            )
            .await?;
        }

        if let Some(next_offset) = next_offset_to_save {
            save_setting_tx(&mut tx, "manual_tick_offset", &next_offset.to_string()).await?;
        }
        if should_auto_freeze {
            save_setting_tx(&mut tx, "auto_frozen_season_id", &season_id.to_string()).await?;
        }
        if should_auto_freeze || is_boundary {
            save_setting_tx(
                &mut tx,
                "last_synced_phase",
                &format_synced_phase_setting(season_id, SeasonPhase::Frozen),
            )
            .await?;
        }
        if next_boost != was_boost {
            save_setting_tx(
                &mut tx,
                "endgame_boost_active",
                if next_boost { "1" } else { "0" },
            )
            .await?;
        }
        if let Some(mk) = minute_key {
            save_setting_tx(&mut tx, "last_tick_minute", &mk.to_string()).await?;
        }
        if let Some((bucket, hour)) = hour_key {
            save_setting_tx(&mut tx, "last_tick_hour", &format!("{}:{}", bucket, hour)).await?;
        }
        if let Some(op_id) = manual_op_id {
            let current_entity_gen = self
                .current_entity_generation_in_executor(&mut *tx)
                .await
                .map_err(|e| format!("手動ティック操作IDの盤面世代取得失敗: {}", e))?;
            let mut entries: Vec<super::ManualTickIdempotencyEntry> =
                sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = ?")
                    .bind(super::MANUAL_TICK_IDEMPOTENCY_SETTING_KEY)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| format!("手動ティック操作ID履歴の取得失敗: {}", e))?
                    .and_then(|raw| serde_json::from_str(&raw).ok())
                    .unwrap_or_default();
            entries.retain(|entry| {
                entry.season_id == season_id
                    && entry.entity_generation.as_deref() == Some(current_entity_gen.as_str())
                    && entry.op_id != op_id
            });
            entries.push(super::ManualTickIdempotencyEntry {
                season_id,
                entity_generation: Some(current_entity_gen),
                op_id: op_id.to_string(),
                summary: TickSummary {
                    tick_number: log_tick_num,
                    promoted_cores: report.promoted_cores,
                    expired_old_cores: report.expired_old_cores,
                    encircled_captures: report.encircled_captures,
                    changed_cell_count: report.changed_cells.len(),
                    newly_extinct_factions: newly_extinct_factions.to_vec(),
                },
            });
            if entries.len() > super::MANUAL_TICK_IDEMPOTENCY_MAX_ENTRIES {
                let excess = entries.len() - super::MANUAL_TICK_IDEMPOTENCY_MAX_ENTRIES;
                entries.drain(0..excess);
            }
            let serialized = serde_json::to_string(&entries)
                .map_err(|e| format!("手動ティック操作ID履歴のシリアライズ失敗: {}", e))?;
            save_setting_tx(&mut tx, super::MANUAL_TICK_IDEMPOTENCY_SETTING_KEY, &serialized)
                .await?;
        }
        if !chunk_payloads.is_empty() {
            save_chunks_in_tx(&mut tx, season_id, chunk_payloads)
                .await
                .map_err(|e| format!("ティック変更チャンク保存失敗: {}", e))?;
        }
        if !painter_chunk_payloads.is_empty() {
            crate::db::save_painter_chunks_in_tx(&mut tx, season_id, painter_chunk_payloads)
                .await
                .map_err(|e| format!("ティック変更塗りプレイヤーチャンク保存失敗: {}", e))?;
        }
        if !dev_chunk_payloads.is_empty() {
            crate::db::save_development_chunks_in_tx(&mut tx, season_id, dev_chunk_payloads)
                .await
                .map_err(|e| format!("ティック変更開発度チャンク保存失敗: {}", e))?;
        }
        if !cleared_enc_ids.is_empty() {
            crate::db::delete_encirclement_cells_in_tx(&mut tx, season_id, cleared_enc_ids)
                .await
                .map_err(|e| format!("ティック前解除済み包囲状態削除失敗: {}", e))?;
        }
        if report.encirclement_changed {
            crate::db::sync_encirclement_diff_in_tx(&mut tx, season_id, encirclement_diff)
            .await
            .map_err(|e| format!("ティック変更包囲状態保存失敗: {}", e))?;
        }

        // 包囲陥落・自動塗り等で割譲対象マスがすべて失われた進行中割譲提案・要求を同一TX内で自動解消する
        let auto_cancelled_cessions = if !changed_ownership.is_empty() {
            crate::api::invalidate_empty_cessions_in_tx(
                &mut tx,
                season_id,
                changed_ownership,
                |fid, mode, spans| {
                    if mode == "all" {
                        report.faction_stats.get(&fid).map_or(0, |&(t, _)| t) == 0
                    } else {
                        !crate::board::has_any_faction_cell_in_spans_slice(
                            final_cells,
                            board_width,
                            board_height,
                            fid,
                            spans,
                        )
                    }
                },
            )
            .await
            .map_err(|e| format!("ティック割譲提案自動解消失敗: {}", e))?
        } else {
            Vec::new()
        };

        let ceasefires = crate::db::ceasefires::advance_at_tick_with_plans(
            &mut tx,
            season_id,
            self.current_game_rules(),
            i64::from(log_tick_num),
            planned_conditional_ceasefires,
        )
        .await
        .map_err(|e| format!("停戦期限の処理失敗: {e}"))?;
        // 同一Tickで不可侵満了による自動参戦と停戦発効（一括停戦含む）が重なった場合、
        // 停戦発効による不可侵再付与は維持しつつ、確定時点で交戦中でない相手への参戦ログ・交戦開始通知は抑止する。
        for (fa, fb, _name_a, _name_b, _member_uids, resumed) in &mut expired_truce_infos {
            if !*resumed {
                continue;
            }
            let (pair_a, pair_b) = ((*fa).min(*fb), (*fa).max(*fb));
            let still_at_war: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id = ? AND faction_a = ? AND faction_b = ?)",
            )
            .bind(season_id)
            .bind(pair_a)
            .bind(pair_b)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("停戦満了後の交戦状態確認失敗: {}", e))?;
            if still_at_war {
                insert_player_log(
                    &mut *tx,
                    PlayerLogInput::new(
                        season_id,
                        0,
                        "システム",
                        *fa,
                        "war",
                        "停戦満了：防衛戦争に自動参戦",
                    )
                    .with_target(*fb),
                )
                .await
                .map_err(|e| format!("自動参戦記録失敗: {}", e))?;
            } else {
                *resumed = false;
            }
        }
        // 自動塗りの侵略通知先は更新確定時点の所属メンバーで固定する（コミット後の移籍・離脱の影響を防ぐ）
        let mut core_attack_defender_members: HashMap<u16, Vec<i64>> = HashMap::new();
        if !auto_sim_for_tx.captured_enemy_cells.is_empty() {
            let mut unique_defenders: Vec<u16> = auto_sim_for_tx
                .captured_enemy_cells
                .keys()
                .map(|&(d, _)| d)
                .collect();
            unique_defenders.sort_unstable();
            unique_defenders.dedup();
            for chunk in unique_defenders.chunks(500) {
                let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "SELECT faction_id, user_id FROM faction_members WHERE faction_id IN (",
                );
                let mut sep = qb.separated(", ");
                for &fid in chunk {
                    sep.push_bind(fid as i64);
                }
                sep.push_unseparated(")");
                let rows = qb
                    .build()
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| format!("自動塗り侵略通知メンバー取得失敗: {}", e))?;
                for row in rows {
                    if let Ok(fid) = u16::try_from(row.get::<i64, _>("faction_id")) {
                        core_attack_defender_members
                            .entry(fid)
                            .or_default()
                            .push(row.get::<i64, _>("user_id"));
                    }
                }
            }
        }
        // Tick確定と同じTXに撮影順付きの再処理可能なタイムラプス記録（撮影時の代表色・描画ルール含む）を残す
        let tl_faction_names: Vec<(i64, String)> = faction_names
            .iter()
            .map(|(&fid, name)| (fid as i64, name.clone()))
            .collect();
        let tl_faction_names_json = serde_json::to_string(&tl_faction_names)
            .map_err(|e| format!("タイムラプス勢力名シリアライズ失敗: {}", e))?;
        let tl_faction_colors: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, color_id FROM factions WHERE season_id = ? ORDER BY id ASC",
        )
        .bind(season_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| format!("タイムラプス勢力色取得失敗: {}", e))?;
        let tl_faction_colors_json = serde_json::to_string(&tl_faction_colors)
            .map_err(|e| format!("タイムラプス勢力色シリアライズ失敗: {}", e))?;
        let tl_alliances_json = super::timelapse::fetch_alliances_snapshot_json(&mut *tx, season_id).await?;
        let tl_created_at = now_rfc3339();
        for &(fid, ref name, att_fid, reason) in newly_extinct_logs {
            let (kind, faction_b, payload) = if reason == "empty_faction" {
                (
                    "faction_dissolved",
                    None,
                    serde_json::json!({
                        "faction_id": fid,
                        "name": name,
                        "reason": reason,
                    }),
                )
            } else {
                let mut payload = serde_json::json!({
                    "faction_id": fid,
                    "reason": reason,
                });
                let attacker_opt = (att_fid > 0).then_some(i64::from(att_fid));
                if let Some(attacker_id) = attacker_opt {
                    payload["attacker_id"] = serde_json::json!(attacker_id);
                }
                ("faction_extinct", attacker_opt, payload)
            };
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season_id,
                log_tick_num as i64,
                kind,
                Some(fid),
                faction_b,
                &payload,
                &tl_created_at,
            )
            .await
            .map_err(|e| format!("タイムラプス滅亡イベント記録失敗: {e}"))?;
        }
        let tl_diplomacy_state_json = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(
            &mut *tx,
            season_id,
            log_tick_num as i64,
        )
        .await?;
        let tl_last_event_id = crate::db::timelapse_diplomacy::latest_timelapse_event_id_in_tx(
            &mut *tx,
            season_id,
        )
        .await?;
        sqlx::query(
            r#"
            INSERT INTO timelapse_pending_captures
                (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, alliances_json, max_layers, assimilation_required_ticks, diplomacy_state_json, last_event_id, created_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(season_id)
        .bind(expected_gen as i64)
        .bind(tl_capture_seq as i64)
        .bind(log_tick_num as i64)
        .bind(board_width as i64)
        .bind(board_height as i64)
        .bind(tl_snapshot_gz)
        .bind(&tl_faction_names_json)
        .bind(&tl_faction_colors_json)
        .bind(&tl_alliances_json)
        .bind(rules.max_layers as i64)
        .bind(rules.assimilation_required_ticks as i64)
        .bind(&tl_diplomacy_state_json)
        .bind(tl_last_event_id)
        .bind(&tl_created_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("未確定タイムラプス記録失敗: {}", e))?;

        // 確定時の宛先・本文を盤面と同時に保存する。WS と Push はコミット後だけ配信する。
        let mut history = Vec::new();
        for (fid, name, _, reason) in newly_extinct_logs {
            if let Some(users) = extinct_member_uids.get(fid) {
                history.extend(Self::build_bulk_user_notifications(
                    users, "faction", "自勢力滅亡", &super::notify::extinct_message(name, reason), None, None, None,
                ));
            }
        }
        for notice in &ceasefires {
            history.extend(Self::build_bulk_user_notifications(
                &notice.users, "ceasefire", notice.title, &notice.body, None, None, None,
            ));
        }
        for (_, _, a, b, users, resumed) in &expired_truce_infos {
            let (kind, title, body) = super::notify::truce_message(a, b, *resumed);
            history.extend(Self::build_bulk_user_notifications(users, kind, title, &body, None, None, None));
        }
        for (_, name, users) in &expired_protection_infos {
            history.extend(Self::build_bulk_user_notifications(
                users, "faction", "保護期間終了", &format!("自勢力「{}」の設立後保護期間が終了しました", name),
                None, None, None,
            ));
        }
        for item in &auto_cancelled_cessions {
            item.append_notifications(&mut history);
        }
        for (_, _, name, count, coords, users) in &encircled_victim_infos {
            history.extend(Self::build_bulk_user_notifications_with_cells(
                users, "war", "包囲による領土陥落",
                &format!("勢力「{}」の包囲により孤立領土 {} マスが陥落しました", name, count),
                None, None, None, serialize_highlight_cells(coords).as_deref(),
            ));
        }
        let mut guard = AlertGuard { state: self, alerts: Vec::new() };
        for (&(defender, attacker), (cells, count)) in &auto_sim_for_tx.captured_enemy_cells {
            let Some(users) = core_attack_defender_members.get(&defender) else { continue };
            if cells.is_empty() || users.is_empty() {
                continue;
            }
            if let Some((reservation, save_history)) = self.reserve_core_attack_notify(defender, attacker, true) {
                let attacker_name = faction_names.get(&attacker).cloned()
                    .unwrap_or_else(|| format!("勢力#{}", attacker));
                let group = (users.clone(), cells.clone(), *count);
                if save_history {
                    history.extend(crate::ws::build_core_attack_notifications_for_groups(
                        &attacker_name, std::slice::from_ref(&group),
                    ));
                }
                guard.alerts.push(TickAlert { reservation, group, attacker_name });
            }
        }
        crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &history)
            .await.map_err(|e| format!("ティック通知履歴保存失敗: {}", e))?;
        tx.commit()
            .await
            .map_err(|e| format!("ティック更新コミット失敗: {}", e))?;
        if !recolor_logs.is_empty() {
            self.pending_recolor_logs.lock().retain(|log| {
                log.season_id != season_id || log.map_generation != expected_gen
            });
        }
        Ok(TickEvents {
            extinct_member_uids,
            encircled_victim_infos,
            ceasefires,
            expired_truce_infos,
            expired_protection_infos,
            clock_ticks,
            auto_cancelled_cessions,
            alerts: std::mem::take(&mut guard.alerts),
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
        let (will_settle, next_settlement_elapsed) = if should_refill_ap {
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
                    tmp_board.cell_encirclement,
                    report,
                    updated_topo,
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

        let mut point_deltas: HashMap<i64, i64> = HashMap::new();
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
                *bal = bal.saturating_add(loot);
                let d = point_deltas.entry(att_i64).or_insert(0);
                *d = d.saturating_add(loot);
                extinction_loot_logs.push((victim_u16, att_u16, loot));
            }
        }
        // Step 2 決算反映（生存勢力の純増減を投影残高と差分へ加算）
        if will_settle {
            for (&fid_u16, snap) in &economy_by_faction {
                if pre_extinct_factions.contains(&fid_u16) {
                    continue;
                }
                let delta = snap.net;
                if delta != 0 {
                    let fid_i64 = i64::from(fid_u16);
                    let bal = projected_points.entry(fid_i64).or_insert(0);
                    *bal = bal.saturating_add(delta);
                    let d = point_deltas.entry(fid_i64).or_insert(0);
                    *d = d.saturating_add(delta);
                }
            }
        }

        // Step 4 決算後の残高で AP 補充量を決定（赤字勢力メンバーは端数切り捨てで半減）
        let ap_gains = if should_refill_ap {
            self.compute_ap_refill_gains(eff_refill_min, eff_refill_max, &projected_points)
                .await?
        } else {
            Vec::new()
        };
        let ap_bonus_map: HashMap<i64, i64> = ap_gains.iter().copied().collect();

        // Step 5 盤面ティック・決算後の状態に対して自動塗りシミュレーションを実行（最終凍結ティック・開幕直後はスキップ）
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
                support_for_tick,
            )
            .await?
        };
        let auto_paint_ms = auto_paint_started.elapsed().as_millis();

        let mut final_cells = auto_sim.updated_cells;
        let mut final_development = auto_sim.updated_development;
        let mut stats_recalc_ms = 0u128;
        if auto_sim.stats_changed {
            let stats_started = Instant::now();
            let (cells_back, dev_back, updated_stats, updated_incomes) = tokio::task::spawn_blocking(move || {
                let (stats, incomes) = crate::tick::collect_faction_stats_and_income(
                    &final_cells,
                    &final_development,
                    board_width,
                );
                (final_cells, final_development, stats, incomes)
            })
            .await
            .map_err(|e| format!("勢力統計再集計タスク失敗: {}", e))?;
            final_cells = cells_back;
            final_development = dev_back;
            report.faction_stats = updated_stats;
            report.faction_incomes = updated_incomes;
            stats_recalc_ms = stats_started.elapsed().as_millis();
        }

        let mut auto_extinct_attackers: HashMap<i64, (u16, &'static str)> = HashMap::new();
        for &(def_fid, att_fid, reason) in &auto_sim.extinct_factions {
            auto_extinct_attackers.insert(def_fid as i64, (att_fid, reason));
            // Step 5 自動塗り滅亡報酬を投影残高と差分へ加算
            if att_fid > 0 && !pre_extinct_factions.contains(&def_fid) {
                let victim_pts = projected_points
                    .get(&i64::from(def_fid))
                    .copied()
                    .unwrap_or(0);
                let loot = crate::board::extinction_point_loot(victim_pts);
                if loot > 0 {
                    let att_i64 = i64::from(att_fid);
                    let bal = projected_points.entry(att_i64).or_insert(0);
                    *bal = bal.saturating_add(loot);
                    let d = point_deltas.entry(att_i64).or_insert(0);
                    *d = d.saturating_add(loot);
                    extinction_loot_logs.push((def_fid, att_fid, loot));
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
        for row in faction_rows {
            let fid: i64 = row.get("id");
            let fname: String = row.get("name");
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
                season_id,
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


        let payloads = self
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
        let (tick_encirclement, encirclement_diff) = if report.encirclement_changed {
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

        // 生存勢力の符号付きポイント差分リストを構築（滅亡報酬・10Tick決算・保護国移転を合算）
        let mut point_updates: Vec<(i64, i64)> = point_deltas
            .into_iter()
            .filter(|&(fid_i64, delta)| delta != 0 && !extinct_fid_set.contains(&fid_i64))
            .collect();
        point_updates.sort_unstable_by_key(|&(fid, _)| fid);
        let has_point_updates = !point_updates.is_empty();

        // 全 DB 更新（AP 補充・自動塗り・行動ログ・勢力集計・設定・変更チャンク・未確定タイムラプス）を単一 BEGIN IMMEDIATE トランザクションで原子的にコミット
        let cleared_enc_ids = self.board.read().encirclement_cleared_cell_ids();
        self.ensure_timelapse_capture_seq_synced_for_season(season_id)
            .await?;
        let tl_capture_seq = self.next_timelapse_capture_seq();
        let db_commit_started = Instant::now();
        let TickEvents {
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
                will_settle,
                next_settlement_elapsed,
                protectorate_transfer_logs: &protectorate_transfer_logs,
                extinction_loot_logs: &extinction_loot_logs,
                report: &report,
                auto_sim_for_tx: &auto_sim_for_tx,
                faction_names: &faction_names,
                extinct_fid_set: &extinct_fid_set,
                newly_extinct_logs: &newly_extinct_logs,
                faction_updates,
                point_updates,
                payloads: &payloads,
                board_width,
                board_height,
                encirclement_diff: &encirclement_diff,
                cleared_enc_ids: &cleared_enc_ids,
                changed_ownership: &changed_ownership,
                planned_conditional_ceasefires: &planned_conditional_ceasefires,
            })
            .await?;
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
        let (start_ver, dev_ver) = {
            let mut board = self.board.write();
            if dev_changed {
                for (idx, (&old_d, &new_d)) in board
                    .cell_development
                    .iter()
                    .zip(final_development.iter())
                    .enumerate()
                {
                    if old_d != new_d {
                        dev_diffs.push((
                            (idx % board.width) as u16,
                            (idx / board.width) as u16,
                            new_d,
                        ));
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
            board.cell_encirclement = tick_encirclement;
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
        self.invalidate_factions_cache();
        if dev_ver.is_some() {
            self.clear_dev_snapshot_cache();
        }

        if let Some(next_offset) = next_offset_to_save {
            *self.manual_tick_offset.write() = next_offset;
        }
        if should_refill_ap {
            self.point_settlement_elapsed_ticks
                .store(next_settlement_elapsed, Ordering::Release);
        }
        if should_auto_freeze {
            self.auto_frozen_season_id
                .store(season_id, Ordering::Release);
        }
        self.endgame_boost_active
            .store(next_boost, Ordering::Release);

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
            should_refill_ap,
            next_settlement_elapsed,
            next_boost,
            has_point_updates,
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

        if let Err(e) = self.drain_pending_timelapse_captures().await {
            tracing::error!("ティック後の未確定タイムラプス確定に失敗しました: {}", e);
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

    /// 発効予定の条件付き停戦を DB コミット前に盤面・外交作業状態上で一括評価・シミュレーションする。
    #[allow(clippy::too_many_arguments)]
    async fn simulate_due_conditional_ceasefires(
        &self,
        season_id: i64,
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
        // db::ceasefires の発効順 (effective_tick, war_id=0, sender, recipient) と揃えて取得する
        let due_conditional_rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT sender, recipient, terms_json
             FROM ceasefire_schedules
             WHERE season_id = ? AND war_id = 0 AND effective_tick <= ? AND terms_json != '[]'
             ORDER BY effective_tick ASC, sender ASC, recipient ASC",
        )
        .bind(season_id)
        .bind(next_clock_tick)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("条件付き停戦予定の取得失敗: {e}"))?;

        let mut planned_conditional_ceasefires: Vec<
            crate::db::ceasefire_terms::PlannedConditionalCeasefire,
        > = Vec::new();
        if !due_conditional_rows.is_empty() {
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
                    .fetch_all(&self.pool)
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
                "SELECT faction_id, alliance_id FROM alliance_members WHERE season_id = ?",
            )
            .bind(season_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("条件付き停戦用の同盟取得失敗: {e}"))?;
            let mut alliance_of = HashMap::with_capacity(alliance_rows.len());
            for (fid, aid) in alliance_rows {
                if !extinct_fid_set.contains(&fid) {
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
            .fetch_all(&self.pool)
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
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("条件付き停戦用の戦争取得失敗: {e}"))?;
            let mut active_wars: HashSet<(i64, i64)> = war_pairs_db
                .into_iter()
                .filter(|(a, b)| !extinct_fid_set.contains(a) && !extinct_fid_set.contains(b))
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect();
            // 同一Tickで不可侵満了により再開され得る防衛戦も作業状態へ加味する
            let resumed_wait_rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT ww.attacker, ww.defender
                 FROM war_wait ww
                 JOIN campaigns c ON c.id = ww.war_id
                 JOIN diplomacy_truces t ON t.season_id = c.season_id
                   AND t.faction_a = min(ww.attacker, ww.defender)
                   AND t.faction_b = max(ww.attacker, ww.defender)
                 WHERE c.season_id = ? AND t.remaining_ticks <= 1",
            )
            .bind(season_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("条件付き停戦用の再開予定戦争取得失敗: {e}"))?;
            for (a, b) in resumed_wait_rows {
                if !extinct_fid_set.contains(&a) && !extinct_fid_set.contains(&b) {
                    active_wars.insert((a.min(b), a.max(b)));
                }
            }
            let cd_rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT faction_id, remaining_ticks - 1 FROM protectorate_cooldowns
                 WHERE season_id = ? AND remaining_ticks > 1",
            )
            .bind(season_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("条件付き停戦用のクールダウン取得失敗: {e}"))?;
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
                updated_stats_and_incomes,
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
                let mut plans_out = Vec::with_capacity(due_conditional_rows.len());
                for (sender, recipient, raw_terms) in due_conditional_rows {
                    let parsed = match crate::db::ceasefire_terms::parse_terms_json_strict(&raw_terms) {
                        Ok(terms) => terms,
                        Err(reason) => {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    sender,
                                    recipient,
                                    reason,
                                },
                            );
                            continue;
                        }
                    };
                    if parsed.is_empty() {
                        continue;
                    }
                    let pair = (sender.min(recipient), sender.max(recipient));
                    if !sim_state.active_wars.contains(&pair) {
                        continue;
                    }
                    let mut cessions_spec = Vec::new();
                    let mut releases_spec = Vec::new();
                    let mut formed_spec = None;
                    let mut point_transfer_spec: Option<(i64, i64, i64)> = None;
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
                            crate::db::ceasefire_terms::CeasefireTerm::PointTransfer {
                                from_faction_id,
                                to_faction_id,
                                amount,
                            } => {
                                point_transfer_spec = Some((from_faction_id, to_faction_id, amount))
                            }
                        }
                    }

                    // 1. 保護国解除・保護国化条件を検査（地理条件は同一条約の全割譲を仮反映後に最終評価する）
                    let applied_releases = match sim_state.check_protectorate_terms(
                        &releases_spec,
                        formed_spec,
                        max_subjects,
                        suzerain_rank_limit,
                    ) {
                        Ok(r) => r,
                        Err(reason) => {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    sender,
                                    recipient,
                                    reason,
                                },
                            );
                            continue;
                        }
                    };

                    // 1.5. ポイント移譲条件を産出加算後の予測残高で検査（発効順）
                    if let Some((pt_from, pt_to, pt_amt)) = point_transfer_spec {
                        if !sim_state.alive_factions.contains(&pt_from)
                            || !sim_state.alive_factions.contains(&pt_to)
                        {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    sender,
                                    recipient,
                                    reason: "ポイント移譲の当事勢力がすでに存在しません".into(),
                                },
                            );
                            continue;
                        }
                        let avail = projected_points.get(&pt_from).copied().unwrap_or(0);
                        if avail < pt_amt {
                            plans_out.push(
                                crate::db::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                    sender,
                                    recipient,
                                    reason: format!(
                                        "勢力ポイントが不足しています（必要: {pt_amt} / 残高: {avail}）"
                                    ),
                                },
                            );
                            continue;
                        }
                    }

                    // 2. 割譲条件（1〜2方向）を仮評価し、全方向通過時のみまとめて適用する
                    let mut cession_fail: Option<String> = None;
                    let mut pending_diffs: Vec<(
                        i64,
                        i64,
                        Option<crate::board::CessionDiffResult>,
                    )> = Vec::with_capacity(cessions_spec.len());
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
                                sender,
                                recipient,
                                reason,
                            },
                        );
                        continue;
                    }

                    // 2.5. 同一条約のすべての割譲を仮反映した盤面で保護国化の地理条件を検証する
                    // （元の tmp_board / projected_points / sim_state にはまだ一切反映しない）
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
                    sim_state.apply_committed_terms(
                        sender,
                        recipient,
                        &applied_releases,
                        formed_spec,
                        rejoin_cd,
                    );
                    let applied_point_transfer = point_transfer_spec.map(|(pt_from, pt_to, pt_amt)| {
                        let from_bal = projected_points.entry(pt_from).or_insert(0);
                        *from_bal = (*from_bal - pt_amt).max(0);
                        let to_bal = projected_points.entry(pt_to).or_insert(0);
                        *to_bal = to_bal.saturating_add(pt_amt);
                        crate::db::ceasefire_terms::AppliedCeasefirePointTransfer {
                            from_faction_id: pt_from,
                            to_faction_id: pt_to,
                            amount: pt_amt,
                        }
                    });
                    plans_out.push(
                        crate::db::ceasefire_terms::PlannedConditionalCeasefire::Execute {
                            sender,
                            recipient,
                            cessions: applied_cessions,
                            releases: applied_releases,
                            formed_protectorate: formed_spec,
                            point_transfer: applied_point_transfer,
                        },
                    );
                }
                let updated_stats_and_incomes = if !touched.is_empty() {
                    Some(crate::tick::collect_faction_stats_and_income(
                        &tmp_board.cells,
                        &tmp_board.cell_development,
                        tmp_board.width,
                    ))
                } else {
                    None
                };
                (
                    tmp_board.cells,
                    tmp_board.cell_painters,
                    tmp_board.cell_development,
                    tmp_board.cell_encirclement,
                    plans_out,
                    changed_cells,
                    painter_dirty,
                    dev_dirty,
                    enc_changed,
                    touched,
                    updated_stats_and_incomes,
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
            if let Some((stats, incomes)) = updated_stats_and_incomes {
                report.faction_stats = stats;
                report.faction_incomes = incomes;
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

    /// ティック確定後の滅亡通知・盤面差分・フェーズ同期・外交/包囲/自動塗りイベントを順序通りに配信する。
    #[allow(clippy::too_many_arguments)]
    fn broadcast_tick_commit_events(
        &self,
        season_id: i64,
        expected_gen: u64,
        clock_ticks: i64,
        tick_num: u32,
        phase: crate::state::SeasonPhase,
        next_tick: i64,
        is_manual: bool,
        should_auto_freeze: bool,
        is_boundary: bool,
        will_settle: bool,
        should_refill_ap: bool,
        next_settlement_elapsed: u16,
        next_boost: bool,
        has_point_updates: bool,
        point_settlement_interval_ticks: u16,
        tick_interval_minutes: u32,
        start_ver: Option<u64>,
        dev_ver: Option<u64>,
        dev_diffs: &[(u16, u16, u8)],
        report: &crate::tick::TickBoardReport,
        newly_extinct_logs: Vec<(i64, String, u16, &'static str)>,
        newly_extinct_factions: &[i64],
        faction_names: &HashMap<u16, String>,
        faction_colors_for_tick: &HashMap<u16, u8>,
        extinct_member_uids: &HashMap<i64, Vec<i64>>,
        extinct_fid_set: &HashSet<i64>,
        expired_truce_infos: Vec<(i64, i64, String, String, Vec<i64>, bool)>,
        expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
        ceasefires: Vec<crate::db::ceasefires::Notice>,
        encircled_victim_infos: &[super::tx::EncircledVictimInfo],
        auto_cancelled_cessions: &[crate::api::AutoCancelledCession],
        auto_user_updates: Vec<AutoPaintUserUpdate>,
        alerts: Vec<TickAlert>,
    ) {
        // イベント順序逆転を防ぐため、滅亡通知・分割差分・tick_sync・各種イベントのブロードキャストを action_mutex 解放前（タイムラプス保存前）に実行する
        // 1. 新たに滅亡（解散）した勢力のクールダウン削除・faction_extinct ブロードキャスト（cell_diff / hourly_tick より先行）
        self.broadcast_extinct_factions(
            tick_num,
            newly_extinct_logs,
            faction_names,
            extinct_member_uids,
        );

        // 2. 盤面差分または再同期通知
        let mut sent_resync = false;
        if let Some(sv) = start_ver {
            if report.changed_cells.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                sent_resync = true;
                self.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
            } else {
                for (i, chunk) in report.changed_cells.chunks(4000).enumerate() {
                    let ver = sv + i as u64;
                    self.broadcast_diff_frame(encode_cell_diff_batch(ver, chunk));
                }
            }
        }
        if let Some(dv) = dev_ver {
            if dev_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                if !sent_resync {
                    self.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
                }
            } else {
                for chunk in dev_diffs.chunks(4000) {
                    self.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dv, chunk));
                }
            }
        }

        // 3. フェーズ・ティック同期通知
        // Tick補充・自動塗りで変動したAPの確定順を塗り・管理者変更と共有するため、通知前に版を進める
        let tick_ap_version = self.next_global_ap_version();
        if should_auto_freeze || is_boundary {
            self.broadcast_phase_sync(phase, tick_num, AP_UNCHANGED, next_tick, season_id);
        } else {
            self.broadcast_tick_sync(phase, tick_num, AP_UNCHANGED, next_tick, season_id);
        }

        // 4. ティック完了イベント・停戦期間満了・設立後保護期間満了通知
        self.broadcast_tick_and_diplomacy_events(
                season_id,
                expected_gen,
                clock_ticks,
                tick_num,
                is_manual,
                report.promoted_cores,
                report.expired_old_cores,
                report.encircled_captures,
                report.supply_cut_abandons,
                will_settle,
                point_settlement_interval_ticks,
                next_settlement_elapsed,
                newly_extinct_factions,
                expired_truce_infos,
                expired_protection_infos,
                !ceasefires.is_empty(),
                should_refill_ap,
                tick_interval_minutes,
                next_boost,
                tick_ap_version,
            );
        if will_settle || has_point_updates {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"faction_points_updated"}"#));
        }

        let any_protectorate_changed = ceasefires.iter().any(|n| n.protectorate_changed);
        for (index, notice) in ceasefires.into_iter().enumerate() {
            if let Some(pair) = notice.pair {
                self.ceasefire_accept_cooldown.insert(pair, Instant::now());
            }
            self.send_event_to_users(&notice.users, encode_event_json(&serde_json::json!({
                "type":"campaign_notice","kind":"ceasefire","push_target":true,"title":notice.title,"message":notice.body,
                "expired_offer_from":notice.expired_offer.map(|(from, _)| from),
                "expired_offer_to":notice.expired_offer.map(|(_, to)| to),
            }).to_string()));
            self.enqueue_push_to_users(&notice.users, notice.title, notice.body.clone(), "ceasefire",
                format!("cf-{tick_num}-{index}"));
        }
        if any_protectorate_changed {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"protectorate_changed"}"#));
        }

        // 4.5. 包囲陥落の被害勢力メンバーへリアルタイム WS 通知と Web Push を配信し、全クライアントへ演出イベントを配信する
        self.dispatch_encirclement_captured_events(tick_num, encircled_victim_infos);
        self.broadcast_encirclement_collapsed_events(
            tick_num,
            &report.encirclement_capture_details,
            faction_colors_for_tick,
        );

        // 4.6. ティック内の盤面変化で対象領土がすべて失われた割譲提案・要求の自動解消イベントと権限持ち通知を配信する
        crate::api::dispatch_auto_cancelled_cessions_live(self, auto_cancelled_cessions);

        // 5. 自動塗りで1回以上塗抹（拡張・重ね塗り・自動色合わせ）したプレイヤー本人へ実行結果を通知する（同一Tickで滅亡した勢力メンバーは除外）
        self.dispatch_auto_paint_executed_events(auto_user_updates, extinct_fid_set);

        for alert in alerts {
            self.dispatch_core_attacked_live_alert_with_reservation(
                std::slice::from_ref(&alert.group), alert.reservation, &alert.attacker_name,
            );
        }


    }

    /// フォールバック滅亡クリア・差分統合・DB永続化/タイムラプス用チャンクバイト列抽出を行う
    #[allow(clippy::too_many_arguments)]
    async fn prepare_tick_payloads(
        &self,
        board_width: usize,
        board_height: usize,
        mut final_cells: Vec<crate::board::Cell>,
        mut final_painters: Vec<u32>,
        mut final_development: Vec<u8>,
        auto_painter_dirty_cids: Vec<usize>,
        auto_dev_dirty_cids: Vec<usize>,
        auto_changed_cells: Vec<(u16, u16, crate::board::Cell)>,
        fallback_extinct_fids: Vec<u16>,
        report_changed_cells: &mut Vec<(u16, u16, crate::board::Cell)>,
    ) -> Result<PreparedTickPayloads, String> {
        let mut painter_dirty_set: std::collections::BTreeSet<usize> =
            auto_painter_dirty_cids.into_iter().collect();
        let mut dev_dirty_set: std::collections::BTreeSet<usize> =
            auto_dev_dirty_cids.into_iter().collect();
        let mut fallback_cleared: Vec<(u16, u16, crate::board::Cell)> = Vec::new();
        if !fallback_extinct_fids.is_empty() {
            let (cells_out, painters_out, dev_out, cleared, dirty_cids, dev_dirty_cids) =
                tokio::task::spawn_blocking(move || {
                    let mut tmp_board = Board::for_simulation_with_development(
                        board_width,
                        board_height,
                        final_cells,
                        final_painters,
                        final_development,
                        HashMap::new(),
                    );
                    let fids_set: HashSet<u16> = fallback_extinct_fids.into_iter().collect();
                    let cleared = tmp_board.clear_factions_cells_in_place(&fids_set);
                    let dirty_cids = tmp_board.take_painter_dirty_chunks();
                    let dev_dirty_cids = tmp_board.take_development_dirty_chunks();
                    (
                        tmp_board.cells,
                        tmp_board.cell_painters,
                        tmp_board.cell_development,
                        cleared,
                        dirty_cids,
                        dev_dirty_cids,
                    )
                })
                .await
                .map_err(|e| format!("フォールバック滅亡クリアタスク失敗: {}", e))?;
            final_cells = cells_out;
            final_painters = painters_out;
            final_development = dev_out;
            fallback_cleared = cleared;
            for cid in dirty_cids {
                painter_dirty_set.insert(cid);
            }
            for cid in dev_dirty_cids {
                dev_dirty_set.insert(cid);
            }
        }

        // 盤面ティック差分 → 自動塗り差分 → フォールバック滅亡クリアの順で統合し、同一 TX で保存するチャンクBLOBを事前に生成する
        let mut changed_cells = std::mem::take(report_changed_cells);
        let dirty_ids = {
            let board = self.board.read();
            painter_dirty_set.extend(board.painter_dirty_chunk_ids());
            dev_dirty_set.extend(board.development_dirty_chunk_ids());
            board.dirty_chunk_ids()
        };
        let cache_ver = self.snapshot_version.load(Ordering::Acquire);
        let cache_gen = self.map_generation.load(Ordering::Acquire);
        let cache_epoch = self.snapshot_cache_epoch.load(Ordering::Acquire);
        let reusable_gz = self
            .snapshot_cache
            .read()
            .as_ref()
            .filter(|c| {
                c.version == cache_ver
                    && c.map_generation == cache_gen
                    && c.cache_epoch == cache_epoch
                    && c.board_width == board_width
                    && c.board_height == board_height
            })
            .map(|c| c.gz_bytes.clone());
        let previous = Arc::clone(&self.board);
        let (final_cells, final_painters, final_development, chunk_payloads, painter_chunk_payloads, dev_chunk_payloads, mut tl_snapshot_gz,
            reused_cache_gz, changed_cells, index_chunk_ids, saved_chunk_ids, saved_painter_chunk_ids, saved_dev_chunk_ids) =
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                if !auto_changed_cells.is_empty() || !fallback_cleared.is_empty() {
                    let existing = std::mem::take(&mut changed_cells);
                    let mut dedup: HashMap<(u16, u16), crate::board::Cell> = HashMap::with_capacity(
                        existing.len() + auto_changed_cells.len() + fallback_cleared.len(),
                    );
                    for (x, y, cell) in existing {
                        dedup.insert((x, y), cell);
                    }
                    for (x, y, cell) in auto_changed_cells {
                        dedup.insert((x, y), cell);
                    }
                    for (x, y, cell) in fallback_cleared {
                        dedup.insert((x, y), cell);
                    }
                    changed_cells = dedup
                        .into_iter()
                        .map(|((x, y), cell)| (x, y, cell))
                        .collect();
                }
                let chunks_x = board_width / CHUNK_SIZE;
                let chunks_y = board_height / CHUNK_SIZE;
                let mut changed_cids_set = std::collections::BTreeSet::new();
                let mut index_cids = std::collections::BTreeSet::new();
                let original = previous.read();
                for &(x, y, next) in changed_cells.iter() {
                    let ux = x as usize;
                    let uy = y as usize;
                    if ux < board_width && uy < board_height {
                        let cid = (uy / CHUNK_SIZE) * chunks_x + (ux / CHUNK_SIZE);
                        changed_cids_set.insert(cid);
                        let old = original.cells[uy * board_width + ux];
                        if old.is_land() != next.is_land() || old.faction_id != next.faction_id
                            || old.is_core() != next.is_core()
                        {
                            index_cids.insert(cid);
                        }
                    }
                }
                drop(original);
                let index_chunk_ids: Vec<usize> = index_cids.into_iter().collect();
                changed_cids_set.extend(dirty_ids);
                let saved_chunk_ids: Vec<usize> = changed_cids_set.into_iter().collect();
                let saved_painter_chunk_ids: Vec<usize> = painter_dirty_set.into_iter().collect();
                let saved_dev_chunk_ids: Vec<usize> = dev_dirty_set.into_iter().collect();
                let chunk_payloads: Vec<(usize, Vec<u8>)> = saved_chunk_ids
                    .iter()
                    .map(|&cid| {
                        (
                            cid,
                            Board::extract_chunk_bytes_from_cells(
                                board_width,
                                chunks_x,
                                chunks_y,
                                &final_cells,
                                cid,
                            ),
                        )
                    })
                    .collect();
                let painter_chunk_payloads: Vec<(usize, Vec<u8>)> = saved_painter_chunk_ids
                    .iter()
                    .map(|&cid| {
                        (
                            cid,
                            Board::extract_painter_chunk_bytes_from_slice(
                                board_width,
                                chunks_x,
                                chunks_y,
                                &final_painters,
                                cid,
                            ),
                        )
                    })
                    .collect();
                let dev_chunk_payloads: Vec<(usize, Vec<u8>)> = saved_dev_chunk_ids
                    .iter()
                    .map(|&cid| {
                        (
                            cid,
                            Board::extract_development_chunk_bytes_from_slice(
                                board_width,
                                chunks_x,
                                chunks_y,
                                &final_development,
                                cid,
                            ),
                        )
                    })
                    .collect();
                let (tl_snapshot_gz, reused_cache_gz) = if changed_cells.is_empty() {
                    if let Some(gz) = reusable_gz {
                        (gz.to_vec(), true)
                    } else {
                        let tl_raw_bytes = Board::cells_to_bytes_le(&final_cells);
                        (crate::timelapse::compress_gzip_fast(&tl_raw_bytes)?, false)
                    }
                } else {
                    let tl_raw_bytes = Board::cells_to_bytes_le(&final_cells);
                    (crate::timelapse::compress_gzip_fast(&tl_raw_bytes)?, false)
                };
                Ok((
                    final_cells,
                    final_painters,
                    final_development,
                    chunk_payloads,
                    painter_chunk_payloads,
                    dev_chunk_payloads,
                    tl_snapshot_gz,
                    reused_cache_gz,
                    changed_cells, index_chunk_ids, saved_chunk_ids, saved_painter_chunk_ids, saved_dev_chunk_ids,
                ))
            })
            .await
            .map_err(|e| format!("チャンクバイト列抽出タスク失敗: {}", e))??;

        // 再利用判定後に版・世代・キャッシュ世代が変化していた場合のみ圧縮し直す
        if reused_cache_gz
            && (self.snapshot_version.load(Ordering::Acquire) != cache_ver
                || self.map_generation.load(Ordering::Acquire) != cache_gen
                || self.snapshot_cache_epoch.load(Ordering::Acquire) != cache_epoch)
        {
            let cells_for_gz = final_cells.clone();
            tl_snapshot_gz = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let raw = Board::cells_to_bytes_le(&cells_for_gz);
                crate::timelapse::compress_gzip_fast(&raw)
            })
            .await
            .map_err(|e| format!("タイムラプス再圧縮タスク失敗: {}", e))??;
        }

        *report_changed_cells = changed_cells;
        Ok(PreparedTickPayloads {
            final_cells,
            final_painters,
            final_development,
            index_chunk_ids,
            saved_chunk_ids,
            saved_painter_chunk_ids,
            saved_dev_chunk_ids,
            chunk_payloads,
            painter_chunk_payloads,
            dev_chunk_payloads,
            tl_snapshot_gz,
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

use super::super::*;
use super::broadcast::PreparedTickPayloads;
use super::pipeline::TickPlan;

// Tick 判定時と確定時の実際の外交を比較する。一括停戦の通知には個別ペアがない。
// 支援のキーは港利用者と、その敵（複数勢力による包囲判定）の両方に影響する。
fn ceasefire_owners(
    board: &Board,
    before: &HashSet<(u16, u16)>,
    after: &HashSet<(u16, u16)>,
    old_support: Option<&crate::db::support::Support>,
    support: &crate::db::support::Support,
    plans: &[crate::db::ceasefire_terms::PlannedConditionalCeasefire],
) -> Option<HashSet<u16>> {
    let mut owners = HashSet::new();
    for &(a, b) in before.symmetric_difference(after) {
        owners.extend([a, b]);
    }
    let empty = HashMap::new();
    let old = old_support.unwrap_or(&empty);
    for &(a, b) in old.keys().chain(support.keys()) {
        if old.get(&(a, b)) != support.get(&(a, b)) {
            owners.extend([a, b]);
        }
    }

    let mut ports = HashSet::new();
    for plan in plans {
        let crate::db::ceasefire_terms::PlannedConditionalCeasefire::Execute {
            cessions, releases, formed_protectorate, ..
        } = plan else { continue };
        for (a, b) in releases.iter().map(|r| (r.suzerain_faction_id, r.protectorate_faction_id))
            .chain(formed_protectorate.iter().copied())
        {
            owners.extend([u16::try_from(a).ok()?, u16::try_from(b).ok()?]);
        }
        for c in cessions {
            ports.insert(u16::try_from(c.from_faction_id).ok()?);
            ports.insert(u16::try_from(c.to_faction_id).ok()?);
            let mut count = 0usize;
            for &[y, x1, x2] in &c.ceded_spans {
                let (y, x1, x2) = (y as usize, x1 as usize, x2 as usize);
                if y >= board.height || x1 > x2 || x2 >= board.width {
                    return None;
                }
                count += x2 - x1 + 1;
                // 割譲の境界に接する第三国の包囲条件も変わる。
                for ny in y.saturating_sub(1)..=(y + 1).min(board.height - 1) {
                    for nx in x1.saturating_sub(1)..=(x2 + 1).min(board.width - 1) {
                        owners.insert(board.cells[board.idx(nx, ny)].faction_id);
                    }
                }
            }
            if count != c.ceded_cell_count as usize {
                return None;
            }
        }
    }
    if !ports.is_empty() {
        for (&(beneficiary, _), allies) in old.iter().chain(support) {
            if allies.iter().any(|id| ports.contains(id)) {
                owners.insert(beneficiary);
            }
        }
        owners.extend(ports);
    }
    Some(owners)
}

#[test]
fn ceasefire_skips_unrelated_progress_and_matches_full_sync() {
    use crate::board::{CellEncirclement, SYNC_VISITS, plan_supply_after_diplomacy};
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for i in (0..40_000).chain([499_999]) {
        let owner = if i == 499_999 { 1 } else { 3 };
        board.cells[i].faction_id = owner;
        board.cells[i].layers = 1;
        board.cell_encirclement.insert(i, CellEncirclement { owner_faction_id: owner, ticks: 3 });
    }
    for cell in &mut board.cells[40_000..41_000] {
        cell.faction_id = 4;
        cell.layers = 1;
    }
    board.cells[499_998].faction_id = 2;
    board.cells[498_998].faction_id = 2;
    board.cells[498_999].faction_id = 2;
    let before = HashSet::from([(1, 2), (3, 4)]);
    let after = HashSet::from([(3, 4)]);
    let support = HashMap::new();
    let affected = ceasefire_owners(&board, &before, &after, Some(&support), &support, &[]);
    SYNC_VISITS.set(0);
    let full = plan_supply_after_diplomacy(&board, None, &after, &support, false);
    assert_eq!(SYNC_VISITS.get(), 40_001);
    assert_eq!(full.removed, vec![499_999]);
    SYNC_VISITS.set(0);
    let scoped = plan_supply_after_diplomacy(&board, affected.as_ref(), &after, &support, false);
    assert_eq!(SYNC_VISITS.get(), 1);
    assert_eq!(scoped, full);

    // 共同参戦の終了で港利用者と包囲される側の両方に影響する。
    let old = HashMap::from([((3, 4), std::sync::Arc::<[u16]>::from([1, 3]))]);
    assert_eq!(
        ceasefire_owners(&board, &before, &after, Some(&old), &support, &[]),
        Some(HashSet::from([1, 2, 3, 4])),
    );
}

pub(super) struct PlannedAutoApCharge {
    pub(super) faction_id: i64,
    pub(super) faction_name: String,
    pub(super) cost: i64,
    pub(super) member_uids: Vec<i64>,
    pub(super) member_count: i64,
    pub(super) per_member_ap: i64,
    pub(super) actual_total_ap: i64,
}

pub(super) struct TickWrite<'a> {
    pub(super) season_id: i64,
    pub(super) expected_gen: u64,
    pub(super) tl_capture_seq: u64,
    pub(super) is_manual: bool,
    pub(super) is_boundary: bool,
    pub(super) minute_key: Option<i64>,
    pub(super) hour_key: Option<(i64, u32)>,
    pub(super) manual_op_id: Option<&'a str>,
    pub(super) admin_session: Option<&'a crate::api::admin::AdminSessionGuard>,
    pub(super) newly_extinct_factions: &'a [i64],
    pub(super) plan: &'a TickPlan,
    pub(super) ap_gains: &'a [(i64, i64)],
    pub(super) planned_auto_charges: &'a [PlannedAutoApCharge],
    pub(super) will_settle: bool,
    pub(super) next_settlement_elapsed: u16,
    pub(super) protectorate_transfer_logs: &'a [(u16, u16, i64)],
    pub(super) extinction_loot_logs: &'a [(u16, u16, i64)],
    pub(super) report: &'a mut crate::tick::TickBoardReport,
    pub(super) auto_sim_for_tx: &'a AutoPaintSimulation,
    pub(super) faction_names: &'a HashMap<u16, String>,
    pub(super) extinct_fid_set: &'a HashSet<i64>,
    pub(super) newly_extinct_logs: &'a [(i64, String, u16, &'static str)],
    pub(super) faction_updates: Vec<(i64, i64, i64, i64, i64)>,
    pub(super) point_updates: Vec<(i64, i64)>,
    pub(super) payloads: &'a mut PreparedTickPayloads,
    pub(super) tick_encirclement: &'a mut HashMap<usize, crate::board::CellEncirclement>,
    pub(super) board_width: usize,
    pub(super) board_height: usize,
    pub(super) encirclement_diff: &'a mut crate::db::EncirclementDiff,
    pub(super) cleared_enc_ids: &'a [usize],
    pub(super) changed_ownership: &'a [(u16, u16, u16, u16)],
    pub(super) wars_for_tick: &'a HashSet<(u16, u16)>,
    pub(super) support_for_tick: Option<&'a crate::db::support::Support>,
    pub(super) planned_conditional_ceasefires: &'a [crate::db::ceasefire_terms::PlannedConditionalCeasefire],
}


pub(super) struct TickAlert {
    pub(super) reservation: CoreAttackBatchNotifyReservation,
    pub(super) group: (Vec<i64>, Vec<[u16; 2]>, usize),
    pub(super) attacker_name: String,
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


pub(super) struct TickEvents {
    pub(super) charged_users: Vec<i64>,
    pub(super) charged_factions: Vec<i64>,
    pub(super) extinct_member_uids: HashMap<i64, Vec<i64>>,
    pub(super) encircled_victim_infos: Vec<super::tx::EncircledVictimInfo>,
    pub(super) ceasefires: Vec<crate::db::ceasefires::Notice>,
    pub(super) expired_truce_infos: Vec<super::tx::ExpiredTruce>,
    pub(super) expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
    pub(super) clock_ticks: i64,
    pub(super) auto_cancelled_cessions: Vec<crate::api::AutoCancelledCession>,
    pub(super) alerts: Vec<TickAlert>,
}


impl AppState {
    pub(super) async fn commit_tick(&self, input: TickWrite<'_>) -> Result<TickEvents, String> {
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
            planned_auto_charges,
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
            tick_encirclement,
            board_width,
            board_height,
            encirclement_diff,
            cleared_enc_ids,
            changed_ownership,
            wars_for_tick,
            support_for_tick,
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
            advance_settlement,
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
            final_painters,
            final_development,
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
                "WITH p(fid,balance) AS (",
            );
            q.push_values(batch, |mut row, &(fid, balance)| {
                row.push_bind(fid).push_bind(balance);
            });
            q.push(") UPDATE factions SET points = p.balance FROM p WHERE factions.id = p.fid");
            q.build().execute(&mut *tx).await
                .map_err(|e| format!("勢力ポイント更新失敗: {e}"))?;
        }

        if advance_settlement {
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
            let raw = sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = ?")
                .bind(super::MANUAL_TICK_IDEMPOTENCY_SETTING_KEY)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| format!("手動ティック操作ID履歴の取得失敗: {}", e))?;
            let mut entries = super::parse_manual_tick_history(raw.as_deref())?;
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

        let provisional = expired_truce_infos.iter().filter_map(|info| info.5)
            .map(|r| (r.war, r.attacker.min(r.defender), r.attacker.max(r.defender)))
            .collect();
        let mut joining: HashSet<_> = expired_truce_infos.iter().filter_map(|info| info.5)
            .filter(|r| r.joining).map(|r| (r.war, r.defender)).collect();
        let ceasefires = crate::db::ceasefires::advance_at_tick_with_plans(
            &mut tx,
            season_id,
            self.current_game_rules(),
            i64::from(log_tick_num),
            planned_conditional_ceasefires,
            &provisional,
        )
        .await
        .map_err(|e| format!("停戦期限の処理失敗: {e}"))?;
        // 同一Tickで不可侵満了による自動参戦と停戦発効（一括停戦含む）が重なった場合、
        // 停戦発効による不可侵再付与は維持しつつ、確定時点で交戦中でない相手への参戦ログ・交戦開始通知は抑止する。
        for (fa, fb, _name_a, _name_b, _member_uids, resumed) in &mut expired_truce_infos {
            let Some(mut outcome) = *resumed else { continue };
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
                // 最初のペアが消えたときは、同じ防衛国で確定した先頭ペアへ参戦記録を移す。
                outcome.joining = joining.remove(&(outcome.war, outcome.defender));
                *resumed = Some(outcome);
                outcome.record_event(&mut tx, season_id, i64::from(log_tick_num))
                    .await.map_err(|e| format!("自動参戦イベント記録失敗: {e}"))?;
                insert_player_log(
                    &mut *tx,
                    PlayerLogInput::new(
                        season_id,
                        0,
                        "システム",
                        outcome.defender,
                        "war",
                        if outcome.joining { "停戦満了：防衛戦争に自動参戦" } else { "停戦満了：追加交戦開始" },
                    )
                    .with_target(outcome.attacker),
                )
                .await
                .map_err(|e| format!("自動参戦記録失敗: {}", e))?;
            } else {
                *resumed = None;
            }
        }
        // record_event で後発加盟国の防衛参戦も確定してから、交戦関係と共同港を再判定する。
        let war_ended = ceasefires.iter().any(|notice| notice.war_ended);
        let resumed = expired_truce_infos.iter().filter_map(|info| info.5);
        if !tick_encirclement.is_empty() && (war_ended || resumed.clone().next().is_some()) {
            let wars: HashSet<(u16,u16)> = sqlx::query_as(
                "SELECT faction_a,faction_b FROM diplomacy_wars WHERE season_id=?")
                .bind(season_id).fetch_all(&mut *tx).await
                .map_err(|e| format!("条約後の交戦取得失敗: {e}"))?.into_iter().collect();
            let support = crate::db::support::load_in_tx(&mut tx, season_id, &HashSet::new())
                .await.map_err(|e| format!("条約後の支援取得失敗: {e}"))?;
            let mut board = Board::for_simulation_with_development(
                board_width, board_height, std::mem::take(final_cells),
                std::mem::take(final_painters), std::mem::take(final_development),
                std::mem::take(tick_encirclement),
            );
            board.set_terrain_topology(self.board.read().get_or_build_terrain_topology());
            let mut owners = ceasefire_owners(
                &board, wars_for_tick, &wars, support_for_tick, &support, planned_conditional_ceasefires,
            );
            // 不可侵満了で防衛参戦する共同参戦国も再判定する。
            if let Some(affected) = owners.as_mut() {
                for entry in resumed {
                    let (a, b) = (entry.attacker as u16, entry.defender as u16);
                    crate::db::support::include_join_owners(affected, &support, a, b);
                }
            }
            let sync = crate::board::plan_supply_after_diplomacy(
                &board, owners.as_ref(), &wars, &support, rules.supply_cut_abandon_ticks > 0,
            );
            if board.apply_supply_tick_sync_in_place(&sync) {
                report.encirclement_changed = true;
                encirclement_diff.owner_changes.extend(sync.removed.iter().copied());
                encirclement_diff.owner_changes.extend(sync.upserts.iter().map(|&(i, _)| i));
                crate::db::delete_encirclement_cells_in_tx(&mut tx, season_id, &sync.removed)
                    .await.map_err(|e| format!("条約後の包囲解除失敗: {e}"))?;
                crate::db::upsert_encirclement_cells_in_tx(&mut tx, season_id, &sync.upserts)
                    .await.map_err(|e| format!("条約後の包囲更新失敗: {e}"))?;
            }
            *final_cells = board.cells;
            *final_painters = board.cell_painters;
            *final_development = board.cell_development;
            *tick_encirclement = board.cell_encirclement.into_map();
        }
        // 満了は必ず記録し、同じ時計で再付与された不可侵も確定状態から通知する。
        let mut finalized = Vec::with_capacity(expired_truce_infos.len());
        for (a, b, na, nb, users, outcome) in expired_truce_infos {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id=? AND faction_a=? AND faction_b=?",
            )
            .bind(season_id).bind(a).bind(b).fetch_optional(&mut *tx)
            .await.map_err(|e| format!("再付与された不可侵の取得失敗: {e}"))?.unwrap_or(0);
            let payload = serde_json::json!({
                "a": a, "b": b, "remaining_ticks": remaining,
                "resumed_war": outcome.is_some(),
                "defender": outcome.map(|r| r.defender),
                "joining": outcome.is_some_and(|r| r.joining),
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx, season_id, i64::from(log_tick_num), "truce_expired",
                Some(a), Some(b), &payload, &now_rfc3339(),
            ).await.map_err(|e| format!("タイムラプス不可侵満了イベント記録失敗: {e}"))?;
            finalized.push((a, b, na, nb, users, outcome.is_some(), remaining));
        }
        let expired_truce_infos = finalized;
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
        .bind(tl_snapshot_gz.as_slice())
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
        // チャージ分のAP加算と費用減算は反映済み。ここでは待機設定・ログ・通知を確定する。
        let (charged_users, charged_factions) = persist_auto_ap_charges(
            &mut tx,
            season_id,
            plan,
            planned_auto_charges,
            extinct_fid_set,
            &point_unit,
            &mut history,
        )
        .await
        .map_err(|e| format!("自動APチャージ失敗: {e}"))?;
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
        for (_, _, a, b, users, resumed, remaining) in &expired_truce_infos {
            let (kind, title, body) = super::notify::truce_message(a, b, *resumed, *remaining);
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
            charged_users,
            charged_factions,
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

    pub(super) async fn plan_auto_ap_charges(
        &self,
        season_id: i64,
        plan: &TickPlan,
        projected_points: &mut HashMap<i64, i64>,
        pre_extinct_factions: &HashSet<u16>,
        ap_gains: &mut Vec<(i64, i64)>,
        ap_bonus_map: &mut HashMap<i64, i64>,
    ) -> Result<Vec<PlannedAutoApCharge>, String> {
        let mut planned = Vec::new();
        let cost = plan.rules.point_ap_distribution_cost;
        if !plan.should_refill_ap || cost <= 0 {
            return Ok(planned);
        }
        // 勢力ごとに1回だけ抽選。本Tickの待機減算後に0になる勢力（<= 1）も対象にする。
        let eligible: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT id, name, auto_ap_reserve FROM factions WHERE season_id=? AND is_extinct=0 AND auto_ap_charge=1
             AND ap_grant_cooldown_ticks<=1 ORDER BY id",
        )
        .bind(season_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("自動APチャージ対象勢力取得失敗: {e}"))?;

        let mut ap_gain_index: HashMap<i64, usize> = ap_gains
            .iter()
            .enumerate()
            .map(|(i, &(uid, _))| (uid, i))
            .collect();

        for (fid, name, reserve) in eligible {
            if u16::try_from(fid)
                .ok()
                .is_some_and(|fu| pre_extinct_factions.contains(&fu))
            {
                continue;
            }
            if projected_points.get(&fid).copied().unwrap_or(0) < reserve.saturating_add(cost) {
                continue;
            }
            let members: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT fm.user_id, u.ap FROM faction_members fm JOIN users u ON u.id=fm.user_id
                 WHERE fm.faction_id=? ORDER BY fm.user_id",
            )
            .bind(fid)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("自動APチャージ対象メンバー取得失敗: {e}"))?;
            let members_after_refill: Vec<(i64, i64)> = members
                .iter()
                .map(|&(uid, base_ap)| {
                    let bonus = ap_bonus_map.get(&uid).copied().unwrap_or(0);
                    let after_refill = (base_ap + bonus).min(plan.eff_max_ap).max(base_ap);
                    (uid, after_refill)
                })
                .collect();
            if members_after_refill
                .iter()
                .all(|&(_, ap)| ap >= plan.eff_max_ap)
            {
                continue;
            }
            let drawn = crate::board::sample_ap_distribution_total_with_rng(
                plan.ap_cfg.refill_min,
                plan.ap_cfg.refill_max,
                plan.rules.point_ap_distribution_ticks,
                &mut rand::rngs::OsRng,
            );
            let dist =
                crate::board::plan_ap_distribution(&members_after_refill, drawn, plan.eff_max_ap);
            if dist.actual_total_ap <= 0 {
                continue;
            }
            let bal = projected_points.entry(fid).or_insert(0);
            *bal = bal.saturating_sub(cost);

            let base_ap_by_uid: HashMap<i64, i64> = members.iter().copied().collect();
            for &(uid, new_ap) in &dist.updates {
                let base_ap = base_ap_by_uid.get(&uid).copied().unwrap_or(0);
                let combined_gain = new_ap.saturating_sub(base_ap);
                ap_bonus_map.insert(uid, combined_gain);
                if let Some(&idx) = ap_gain_index.get(&uid) {
                    ap_gains[idx].1 = combined_gain;
                } else {
                    ap_gain_index.insert(uid, ap_gains.len());
                    ap_gains.push((uid, combined_gain));
                }
            }

            planned.push(PlannedAutoApCharge {
                faction_id: fid,
                faction_name: name,
                cost,
                member_uids: members.into_iter().map(|(uid, _)| uid).collect(),
                member_count: dist.member_count,
                per_member_ap: dist.per_member_ap,
                actual_total_ap: dist.actual_total_ap,
            });
        }
        Ok(planned)
    }
}

async fn persist_auto_ap_charges(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    plan: &TickPlan,
    planned_auto_charges: &[PlannedAutoApCharge],
    extinct_fid_set: &HashSet<i64>,
    unit: &str,
    history: &mut Vec<crate::db::NewUserNotification>,
) -> Result<(Vec<i64>, Vec<i64>), sqlx::Error> {
    let mut recipients = Vec::new();
    let mut factions = Vec::new();
    for charge in planned_auto_charges {
        if !extinct_fid_set.contains(&charge.faction_id) {
            sqlx::query("UPDATE factions SET ap_grant_cooldown_ticks=? WHERE id=?")
                .bind(i64::from(plan.rules.point_ap_grant_cooldown_ticks))
                .bind(charge.faction_id)
                .execute(&mut **tx)
                .await?;
        }
        let message = format!(
            "勢力「{}」が {}{unit} を消費してAPチャージを自動発動しました（対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            charge.faction_name, charge.cost, charge.member_count, charge.per_member_ap, charge.actual_total_ap
        );
        insert_player_log(
            &mut **tx,
            PlayerLogInput::new(season_id, 0, "システム", charge.faction_id, "faction", &message),
        )
        .await?;
        factions.push(charge.faction_id);
        let start = recipients.len();
        recipients.extend(charge.member_uids.iter().copied());
        history.extend(AppState::build_bulk_user_notifications(
            &recipients[start..],
            "faction",
            "APチャージ",
            &message,
            None,
            None,
            None,
        ));
    }
    Ok((recipients, factions))
}

use super::DeferredTerritoryLog;
use crate::board::{Board, Cell, EvaluatedAction, GameRulesConfig};
use crate::db::NewUserNotification;
use crate::protocol::{
    encode_action_result, encode_cell_diff_batch, encode_event_json, encode_wire_ap,
    ClientActionMsg, STATUS_ERROR, STATUS_OK,
};
use crate::state::AppState;
use sqlx::{Sqlite, Transaction};
use std::sync::Arc;

/// BEGIN IMMEDIATE 前に事前算出した相手勢力滅亡時の盤面差分・チャンクペイロード
pub(super) struct PrecomputedExtinctionPayloads {
    pub(super) all_diffs: Vec<(u16, u16, Cell)>,
    pub(super) chunk_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) saved_cids: Vec<usize>,
    pub(super) painter_diffs: Vec<(u16, u16, u32)>,
    pub(super) painter_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) saved_painter_cids: Vec<usize>,
    pub(super) dev_diffs: Vec<(u16, u16, u8)>,
    pub(super) dev_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) saved_dev_cids: Vec<usize>,
}

/// 相手勢力滅亡時の全盤面差分と影響チャンクを DB トランザクション外で事前算出する
#[allow(clippy::too_many_arguments)]
pub(super) async fn precompute_extinction_payloads(
    state: &AppState,
    msg: ClientActionMsg,
    uid: i64,
    my_faction_id: u16,
    faction_color_id: u8,
    eval: EvaluatedAction,
    defender_fid: u16,
    will_consume_initial_core: bool,
    linked_core_promotions: Vec<(u16, u16, Cell)>,
    rules_cfg: GameRulesConfig,
) -> Result<PrecomputedExtinctionPayloads, tokio::task::JoinError> {
    let uid_u32 = u32::try_from(uid).unwrap_or(0);
    // 同盟支援で他勢力へ帰属させる場合は、セル詳細・個人ランキングと整合させるため旧塗り手を 0 クリアする
    let target_painter = if eval.support_owner.is_some() { 0 } else { uid_u32 };
    let should_update_painter =
        Board::should_update_painter(eval.kind) && (eval.support_owner.is_some() || uid_u32 != 0);
    let board_lock = Arc::clone(&state.board);
    tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        let (mut next_cell, _) = board.compute_evaluated_action_with_rules(
            msg.x as usize,
            msg.y as usize,
            my_faction_id,
            faction_color_id,
            msg.color_id,
            eval,
            will_consume_initial_core,
            &rules_cfg,
        );
        // 解散済み勢力への旧中核参照のみを消去し、生存する第三勢力の旧中核履歴は維持する
        if next_cell.old_core_faction == defender_fid {
            next_cell.old_core_faction = 0;
            next_cell.set_old_core_ttl(0);
        }
        let (mut all_diffs, mut painter_diffs) = board.collect_clear_faction_diffs(
            defender_fid,
            Some((msg.x as usize, msg.y as usize)),
        );
        all_diffs.push((msg.x, msg.y, next_cell));
        all_diffs.extend(linked_core_promotions);
        let chunk_payloads = board.extract_chunks_bytes_with_diffs(&all_diffs);
        let saved_cids: Vec<usize> = chunk_payloads.iter().map(|(cid, _)| *cid).collect();

        if should_update_painter && board.painter_at(msg.x as usize, msg.y as usize) != target_painter {
            painter_diffs.push((msg.x, msg.y, target_painter));
        }
        let painter_payloads = board.extract_painter_chunks_bytes_with_diffs(&painter_diffs);
        let saved_painter_cids: Vec<usize> =
            painter_payloads.iter().map(|(cid, _)| *cid).collect();

        let mut dev_diffs: Vec<(u16, u16, u8)> = Vec::new();
        for &(dx, dy, next_c) in &all_diffs {
            let cur_dev = board.development_at(dx as usize, dy as usize);
            if next_c.faction_id == 0 {
                if cur_dev != 0 {
                    dev_diffs.push((dx, dy, 0));
                }
            } else if (dx, dy) == (msg.x, msg.y) {
                if let Some(target_dev) =
                    Board::next_development_for_action(eval.kind, cur_dev, rules_cfg.max_development)
                {
                    if target_dev != cur_dev {
                        dev_diffs.push((dx, dy, target_dev));
                    }
                }
            }
        }
        let dev_payloads = board.extract_development_chunks_bytes_with_diffs(&dev_diffs);
        let saved_dev_cids: Vec<usize> = dev_payloads.iter().map(|(cid, _)| *cid).collect();
        PrecomputedExtinctionPayloads {
            all_diffs,
            chunk_payloads,
            saved_cids,
            painter_diffs,
            painter_payloads,
            saved_painter_cids,
            dev_diffs,
            dev_payloads,
            saved_dev_cids,
        }
    })
    .await
}

/// DB トランザクション実行後のチャンク保存・コミット・盤面反映・通知送信に必要なコンテキスト
pub(super) struct PaintCommitContext<'a> {
    pub(super) state: &'a AppState,
    pub(super) tx: Transaction<'a, Sqlite>,
    pub(super) msg: ClientActionMsg,
    pub(super) season_id: i64,
    pub(super) expected_map_gen: u64,
    pub(super) rules_cfg: &'a GameRulesConfig,
    pub(super) uid: i64,
    pub(super) username: String,
    pub(super) my_faction_id: u16,
    pub(super) faction_name: String,
    pub(super) faction_color_id: u8,
    pub(super) current_ap_wire: u32,
    pub(super) new_ap: i64,
    pub(super) eval: EvaluatedAction,
    pub(super) prev_cell: Cell,
    pub(super) defender_ports_unchanged: bool,
    pub(super) will_consume_initial_core: bool,
    pub(super) linked_core_promotions: Vec<(u16, u16, Cell)>,
    pub(super) initial_core_consume_count: u32,
    pub(super) terr_delta_self: i64,
    pub(super) core_delta_self: i64,
    pub(super) prev_faction_name: Option<String>,
    pub(super) defender_extinct_reason: Option<&'static str>,
    pub(super) extinction_payloads: Option<PrecomputedExtinctionPayloads>,
    pub(super) newly_declared_war: Option<u16>,
    pub(super) newly_declared_war_defender_name: Option<String>,
    pub(super) self_protection_broken: bool,
    pub(super) protection_broken_faction_ids: Vec<i64>,
    pub(super) extinct_member_uids: Vec<i64>,
    pub(super) war_push_recipients: crate::db::wars::DeclarationRecipients,
    pub(super) declared_war_campaign_active: bool,
    pub(super) core_attack_recipients: Vec<i64>,
    pub(super) pending_deferred: Option<DeferredTerritoryLog>,
    pub(super) extinction_loot: i64,
}

/// 相手勢力滅亡を伴うセル操作をコミットし、滅亡処理・全盤面差分・通知を送出する
pub(super) async fn commit_extinction_action(
    mut ctx: PaintCommitContext<'_>,
    deferred_log: Option<&mut Option<DeferredTerritoryLog>>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
    settle: impl FnOnce(),
) -> Vec<u8> {
    let mut pending_notifications: Vec<NewUserNotification> = Vec::new();
    let defender_fid = ctx.prev_cell.faction_id;
    let PrecomputedExtinctionPayloads {
        all_diffs,
        chunk_payloads,
        saved_cids,
        painter_diffs,
        painter_payloads,
        saved_painter_cids,
        dev_diffs,
        dev_payloads,
        saved_dev_cids,
    } = match ctx.extinction_payloads.take() {
        Some(p) => p,
        None => {
            tracing::error!("勢力滅亡事前計算ペイロードが不足しています");
            return encode_action_result(
                STATUS_ERROR,
                ctx.current_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    };

    let mut cleared_encirclement_indices: Vec<usize> = {
        let board = ctx.state.board.read();
        let mut cleared = Vec::new();
        for &(x, y, cell) in &all_diffs {
            let ux = x as usize;
            let uy = y as usize;
            if ux < board.width && uy < board.height {
                let idx = board.idx(ux, uy);
                let old = board.cells[idx];
                if (old.faction_id != cell.faction_id || !cell.is_land() || cell.is_core())
                    && (board.cell_encirclement.contains_key(&idx)
                        || board.is_encirclement_cleared_pending(idx))
                {
                    cleared.push(idx);
                }
            }
        }
        cleared.sort_unstable();
        cleared.dedup();
        cleared
    };
    let ext_supply_cut_enabled = ctx.rules_cfg.supply_cut_abandon_ticks > 0;
    let ext_enc_enabled = ctx.rules_cfg.encirclement_capture_ticks > 0;
    let mut ext_supply_sync_plan: Option<crate::board::SupplyTickSyncPlan> = None;
    let mut ext_supply_upserts: Vec<(usize, crate::board::CellEncirclement)> = Vec::new();
    if (ext_supply_cut_enabled || ext_enc_enabled)
        && !all_diffs.is_empty()
        && !ctx.state.board.read().cell_encirclement.is_empty()
    {
        let target_owners: Vec<u16> = {
            let board = ctx.state.board.read();
            let mut owners = Vec::new();
            for enc in board.cell_encirclement.values() {
                if enc.owner_faction_id != 0 && !owners.contains(&enc.owner_faction_id) {
                    owners.push(enc.owner_faction_id);
                }
            }
            owners
        };
        let enemies_by_owner = match crate::db::wars::load_active_enemies_by_owners(
            &mut *ctx.tx,
            ctx.season_id,
            &target_owners,
        )
        .await
        {
            Ok(m) => m,
            Err(e) => {
                tracing::error!("勢力滅亡時の解囲判定用戦争状態取得に失敗しました: {}", e);
                return encode_action_result(
                    STATUS_ERROR,
                    ctx.current_ap_wire,
                    0,
                    0,
                    "サーバー内部エラーが発生しました",
                );
            }
        };
        let mut wars_set = std::collections::HashSet::new();
        for (&owner_fid, enemies) in &enemies_by_owner {
            for &enemy_fid in enemies {
                wars_set.insert(crate::board::war_pair_u16(owner_fid, enemy_fid));
            }
        }
        let support_opt = if !wars_set.is_empty() {
            let excluded = std::collections::HashSet::new();
            match crate::db::support::load_in_tx(&mut *ctx.tx, ctx.season_id, &excluded).await {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::error!("勢力滅亡時の解囲判定用同盟支援取得に失敗しました: {}", e);
                    return encode_action_result(
                        STATUS_ERROR,
                        ctx.current_ap_wire,
                        0,
                        0,
                        "サーバー内部エラーが発生しました",
                    );
                }
            }
        } else {
            None
        };
        let sync_plan = {
            let board = ctx.state.board.read();
            crate::board::plan_supply_tick_sync_after_cell_changes(
                &board,
                &all_diffs,
                &wars_set,
                support_opt.as_ref(),
                ext_supply_cut_enabled,
            )
        };
        if !sync_plan.removed.is_empty() {
            cleared_encirclement_indices.extend(sync_plan.removed.iter().copied());
            cleared_encirclement_indices.sort_unstable();
            cleared_encirclement_indices.dedup();
        }
        if !sync_plan.upserts.is_empty() {
            ext_supply_upserts = sync_plan.upserts.clone();
            let upsert_ids: std::collections::HashSet<usize> =
                ext_supply_upserts.iter().map(|&(idx, _)| idx).collect();
            cleared_encirclement_indices.retain(|idx| !upsert_ids.contains(idx));
        }
        ext_supply_sync_plan = Some(sync_plan);
    }

    if let Err(e) = crate::db::save_chunks_in_tx(&mut ctx.tx, ctx.season_id, &chunk_payloads).await {
        tracing::error!("勢力滅亡チャンクDB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if let Err(e) =
        crate::db::save_painter_chunks_in_tx(&mut ctx.tx, ctx.season_id, &painter_payloads).await
    {
        tracing::error!("勢力滅亡塗りプレイヤーチャンクDB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if !dev_payloads.is_empty() {
        if let Err(e) =
            crate::db::save_development_chunks_in_tx(&mut ctx.tx, ctx.season_id, &dev_payloads)
                .await
        {
            tracing::error!("勢力滅亡開発度チャンクDB保存に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                ctx.current_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    }
    if let Err(e) = crate::db::delete_encirclement_cells_in_tx(
        &mut ctx.tx,
        ctx.season_id,
        &cleared_encirclement_indices,
    )
    .await
    {
        tracing::error!("勢力滅亡包囲解除DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if let Err(e) = crate::db::upsert_encirclement_cells_in_tx(
        &mut ctx.tx,
        ctx.season_id,
        &ext_supply_upserts,
    )
    .await
    {
        tracing::error!("勢力滅亡補給切れ経過Tick同期DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    let defender_name = ctx
        .prev_faction_name.clone()
        .unwrap_or_else(|| format!("勢力#{}", defender_fid));
    let extinct_reason_str = ctx.defender_extinct_reason.unwrap_or("no_core");
    let extinct_msg = if !ctx.extinct_member_uids.is_empty() {
        let reason_text = if extinct_reason_str == "no_territory" {
            "全領土を失い"
        } else {
            "中核マスを全て失い"
        };
        let extinct_msg = format!("自勢力「{}」が{}滅亡（解散）しました", defender_name, reason_text);
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &ctx.extinct_member_uids,
            "faction",
            "自勢力滅亡",
            &extinct_msg,
            None,
            None,
            None,
        ));
        Some(extinct_msg)
    } else {
        None
    };
    let war_notice = prepare_war_notice(&ctx, &mut pending_notifications);
    if !pending_notifications.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut ctx.tx, ctx.season_id, &pending_notifications,
        ).await {
            tracing::error!("開戦・滅亡通知保存失敗: {e}");
            return super::paint::internal_error(ctx.current_ap_wire);
        }
    }
    if let Err(e) = ctx.state.commit_painted_chunks(ctx.tx, ctx.season_id, ctx.expected_map_gen, &saved_cids).await {
        tracing::error!("DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }

    #[cfg(test)]
    if ctx.state.stop_after_extinction_commit.load(std::sync::atomic::Ordering::Relaxed) {
        return super::paint::internal_error(ctx.current_ap_wire);
    }
    settle();
    let dev_changed = !saved_dev_cids.is_empty();
    let (start_ver, dev_ver) = {
        let mut board = ctx.state.board.write();
        board.apply_cell_diffs_in_place(&all_diffs);
        if let Some(ref sync_plan) = ext_supply_sync_plan {
            board.apply_supply_tick_sync_in_place(sync_plan);
        }
        board.remove_encirclement_cleared_cells(&cleared_encirclement_indices);
        board.apply_painter_diffs_in_place(&painter_diffs, &saved_painter_cids);
        let dev_ver = if dev_changed {
            board.apply_development_diffs_in_place(&dev_diffs, &saved_dev_cids);
            Some(ctx.state.bump_dev_version())
        } else {
            None
        };
        board.mark_index_dirty_ids(&saved_cids);
        board.clear_chunk_dirty_ids(&saved_cids);
        let chunk_count = if all_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            1
        } else {
            all_diffs.chunks(4000).len().max(1) as u64
        };
        ctx.state.bump_encirclement_port_seas_version();
        (ctx.state.bump_board_version_n(chunk_count).0, dev_ver)
    };
    ctx.state.clear_snapshot_cache();
    if dev_changed {
        ctx.state.clear_dev_snapshot_cache();
    }
    ctx.state.invalidate_factions_cache();
    ctx.state.clear_faction_cooldowns(defender_fid as i64);

    if let Some(notice) = war_notice {
        notice.dispatch(ctx.state, &ctx.war_push_recipients);
    }
    let extinct_event = serde_json::json!({
        "type": "faction_extinct",
        "faction_id": defender_fid,
        "faction_name": defender_name,
        "reason": extinct_reason_str,
        "destroyed_by_faction_id": ctx.my_faction_id,
        "destroyed_by_faction_name": ctx.faction_name,
    });
    ctx.state
        .broadcast_event_frame(encode_event_json(&extinct_event.to_string()));
    if let Some(extinct_msg) = extinct_msg {
        ctx.state.enqueue_push_to_users(
            &ctx.extinct_member_uids,
            "自勢力滅亡",
            extinct_msg,
            "faction",
            format!("extinct-{}", defender_fid),
        );
    }

    let mut sent_resync = false;
    if all_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
        sent_resync = true;
        ctx.state
            .broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
    } else {
        for (i, chunk) in all_diffs.chunks(4000).enumerate() {
            let ver = start_ver + i as u64;
            ctx.state
                .broadcast_diff_frame(encode_cell_diff_batch(ver, chunk));
        }
    }
    if let Some(dv) = dev_ver {
        if dev_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            if !sent_resync {
                ctx.state
                    .broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
            }
        } else {
            for chunk in dev_diffs.chunks(4000) {
                ctx.state
                    .broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dv, chunk));
            }
        }
    }

    if ctx.extinction_loot > 0 {
        ctx.state
            .broadcast_event_frame(encode_event_json(r#"{"type":"faction_points_updated"}"#));
    }

    let confirmed_cell = all_diffs
        .iter()
        .enumerate()
        .find(|(_, &(x, y, _))| x == ctx.msg.x && y == ctx.msg.y)
        .map(|(i, &(_, _, cell))| {
            let chunk_offset = (i / 4000) as u64;
            (start_ver + chunk_offset, cell.faction_id, cell.layers)
        });
    finalize_after_commit(
        ctx.state,
        ctx.uid,
        ctx.season_id,
        ctx.expected_map_gen,
        ctx.new_ap,
        ctx.eval.cost,
        ctx.eval.support_owner.map(|owner| (owner, ctx.faction_color_id)),
        defender_fid,
        ctx.pending_deferred,
        deferred_log,
        Vec::new(),
        None,
        confirmed_cell,
        action_guard,
    )
    .await
}

/// 通常のセル操作をコミットし、盤面更新・差分ブロードキャスト・開戦/中核侵攻通知を送出する
pub(super) async fn commit_standard_action(
    mut ctx: PaintCommitContext<'_>,
    deferred_log: Option<&mut Option<DeferredTerritoryLog>>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
    settle: impl FnOnce(),
) -> Vec<u8> {
    let mut pending_notifications: Vec<NewUserNotification> = Vec::new();
    let uid_u32 = u32::try_from(ctx.uid).unwrap_or(0);
    // 同盟支援で他勢力へ帰属させる場合は、セル詳細・個人ランキングと整合させるため旧塗り手を 0 クリアする
    let target_painter = if ctx.eval.support_owner.is_some() { 0 } else { uid_u32 };
    let should_update_painter = Board::should_update_painter(ctx.eval.kind)
        && (ctx.eval.support_owner.is_some() || uid_u32 != 0);

    let (
        saved_cids,
        next_cell,
        chunk_payloads,
        painter_update,
        dev_update,
        mut cleared_encirclement_indices,
        relieved_diffs,
        adjacent_enc_owners,
        topology_changed_for_support,
    ) = {
        let board = ctx.state.board.read();
        let (x, y) = (ctx.msg.x as usize, ctx.msg.y as usize);
        let (next_cell, _) = board.compute_evaluated_action_with_rules(
            x,
            y,
            ctx.my_faction_id,
            ctx.faction_color_id,
            ctx.msg.color_id,
            ctx.eval,
            ctx.will_consume_initial_core,
            ctx.rules_cfg,
        );
        let (saved_cids, chunk_payloads) = if ctx.linked_core_promotions.is_empty() {
            let cid = board.chunk_id(x, y);
            // 未保存の色変更などを含む場合はチャンク全体を同期する。
            let payloads = if board.chunk_is_dirty(cid) {
                vec![(cid, board.extract_chunk_bytes_with_override(
                    cid, x, y, next_cell,
                ))]
            } else {
                Vec::new()
            };
            (vec![cid], payloads)
        } else {
            let mut all_diffs = Vec::with_capacity(1 + ctx.linked_core_promotions.len());
            all_diffs.push((ctx.msg.x, ctx.msg.y, next_cell));
            all_diffs.extend_from_slice(&ctx.linked_core_promotions);
            let payloads = board.extract_chunks_bytes_with_diffs(&all_diffs);
            let cids: Vec<usize> = payloads.iter().map(|(cid, _)| *cid).collect();
            (cids, payloads)
        };
        let painter_update = if should_update_painter {
            let painter_cid = board.chunk_id(x, y);
            if board.painter_chunk_is_dirty(painter_cid) {
                Some((
                    painter_cid,
                    Some(board.extract_painter_chunk_bytes_with_override(
                        painter_cid,
                        x,
                        y,
                        target_painter,
                    )),
                ))
            } else if board.painter_at(x, y) != target_painter {
                Some((painter_cid, None))
            } else {
                None
            }
        } else {
            None
        };
        let cur_dev = board.development_at(x, y);
        let next_dev = Board::next_development_for_action(
            ctx.eval.kind,
            cur_dev,
            ctx.rules_cfg.max_development,
        )
        .unwrap_or(cur_dev);
        let dev_update = if next_dev != cur_dev {
            let dev_cid = board.chunk_id(x, y);
            Some((
                dev_cid,
                next_dev,
                board.extract_development_chunk_bytes_with_override(dev_cid, x, y, next_dev),
            ))
        } else {
            None
        };
        let mut cleared_encirclement = Vec::new();
        let target_idx = board.idx(x, y);
        if (ctx.prev_cell.faction_id != next_cell.faction_id
            || !next_cell.is_land()
            || next_cell.is_core())
            && (board.cell_encirclement.contains_key(&target_idx)
                || board.is_encirclement_cleared_pending(target_idx))
        {
            cleared_encirclement.push(target_idx);
        }
        for &(px, py, _) in &ctx.linked_core_promotions {
            let pux = px as usize;
            let puy = py as usize;
            if pux < board.width && puy < board.height {
                let pidx = board.idx(pux, puy);
                if board.cell_encirclement.contains_key(&pidx)
                    || board.is_encirclement_cleared_pending(pidx)
                {
                    cleared_encirclement.push(pidx);
                }
            }
        }
        let topology_changed = ctx.prev_cell.faction_id != next_cell.faction_id
            || ctx.prev_cell.is_land() != next_cell.is_land()
            || ctx.prev_cell.is_core() != next_cell.is_core()
            || !ctx.linked_core_promotions.is_empty();
        let mut relieved_diffs = Vec::new();
        let adjacent_enc_owners = if topology_changed {
            relieved_diffs.reserve(1 + ctx.linked_core_promotions.len());
            relieved_diffs.push((ctx.msg.x, ctx.msg.y, next_cell));
            relieved_diffs.extend_from_slice(&ctx.linked_core_promotions);
            crate::board::collect_adjacent_encircled_owners(&board, &relieved_diffs)
        } else {
            Vec::new()
        };
        cleared_encirclement.sort_unstable();
        cleared_encirclement.dedup();
        (
            saved_cids,
            next_cell,
            chunk_payloads,
            painter_update,
            dev_update,
            cleared_encirclement,
            relieved_diffs,
            adjacent_enc_owners,
            topology_changed,
        )
    };

    let saved = if chunk_payloads.is_empty() {
        use crate::board::{CHUNK_BYTE_LEN, CHUNK_SIZE};
        let (x, y) = (ctx.msg.x as usize, ctx.msg.y as usize);
        let offset = ((y % CHUNK_SIZE) * CHUNK_SIZE + x % CHUNK_SIZE) * 8;
        // substr は1始まり。結合結果を BLOB に戻し、DBへ渡す盤面データを1セルに限る。
        let result = sqlx::query(
            "UPDATE chunks SET data = CAST(substr(data,1,?1) || ?2 || substr(data,?1+9) AS BLOB),
             updated_at = ?3 WHERE season_id = ?4 AND chunk_id = ?5 AND length(data) = ?6",
        )
        .bind(offset as i64)
        .bind(next_cell.to_le_bytes().to_vec())
        .bind(crate::db::now_rfc3339())
        .bind(ctx.season_id)
        .bind(saved_cids[0] as i64)
        .bind(CHUNK_BYTE_LEN as i64)
        .execute(&mut *ctx.tx)
        .await;
        match result {
            Ok(r) if r.rows_affected() == 0 => {
                let cid = saved_cids[0];
                let blob = ctx.state.board.read().extract_chunk_bytes_with_override(cid, x, y, next_cell);
                crate::db::save_chunks_in_tx(&mut ctx.tx, ctx.season_id, &[(cid, blob)]).await
            }
            other => other.map(|_| ()),
        }
    } else {
        crate::db::save_chunks_in_tx(&mut ctx.tx, ctx.season_id, &chunk_payloads).await
    };
    if let Err(e) = saved {
        tracing::error!("セル操作チャンクDB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }

    if let Some((painter_cid, ref maybe_blob)) = painter_update {
        let painter_saved = if let Some(blob) = maybe_blob {
            crate::db::save_painter_chunks_in_tx(&mut ctx.tx, ctx.season_id, &[(painter_cid, blob.clone())]).await
        } else {
            use crate::board::{CHUNK_SIZE, PAINTER_CHUNK_BYTE_LEN};
            let (x, y) = (ctx.msg.x as usize, ctx.msg.y as usize);
            let offset = ((y % CHUNK_SIZE) * CHUNK_SIZE + x % CHUNK_SIZE) * 4;
            let result = sqlx::query(
                "UPDATE cell_painter_chunks SET data = CAST(substr(data,1,?1) || ?2 || substr(data,?1+5) AS BLOB),
                 updated_at = ?3 WHERE season_id = ?4 AND chunk_id = ?5 AND length(data) = ?6",
            )
            .bind(offset as i64)
            .bind(target_painter.to_le_bytes().to_vec())
            .bind(crate::db::now_rfc3339())
            .bind(ctx.season_id)
            .bind(painter_cid as i64)
            .bind(PAINTER_CHUNK_BYTE_LEN as i64)
            .execute(&mut *ctx.tx)
            .await;
            match result {
                Ok(r) if r.rows_affected() == 0 => {
                    let blob = ctx.state.board.read().extract_painter_chunk_bytes_with_override(
                        painter_cid,
                        x,
                        y,
                        target_painter,
                    );
                    crate::db::save_painter_chunks_in_tx(&mut ctx.tx, ctx.season_id, &[(painter_cid, blob)]).await
                }
                other => other.map(|_| ()),
            }
        };
        if let Err(e) = painter_saved {
            tracing::error!("セル操作塗りプレイヤーDB保存に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                ctx.current_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    }

    if let Some((dev_cid, _, ref blob)) = dev_update {
        if let Err(e) = crate::db::save_development_chunks_in_tx(
            &mut ctx.tx,
            ctx.season_id,
            &[(dev_cid, blob.clone())],
        )
        .await
        {
            tracing::error!("セル操作開発度DB保存に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                ctx.current_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    }

    let mut supply_tick_upserts: Vec<(usize, crate::board::CellEncirclement)> = Vec::new();
    let mut supply_tick_sync_plan: Option<crate::board::SupplyTickSyncPlan> = None;
    let needs_supply_eval = !adjacent_enc_owners.is_empty()
        || (topology_changed_for_support && !ctx.state.board.read().cell_encirclement.is_empty());
    if needs_supply_eval {
        let mut target_owners = adjacent_enc_owners.clone();
        let mut changed = vec![ctx.prev_cell.faction_id];
        changed.extend(relieved_diffs.iter().map(|(_, _, cell)| cell.faction_id));
        changed.retain(|&fid| fid != 0);
        changed.sort_unstable();
        changed.dedup();
        // 通常の塗りでは地形不変。影響範囲が不明な場合は全所有者を照合する。
        let fallback = changed.is_empty() || ctx.prev_cell.is_land() != next_cell.is_land();
        if fallback {
            target_owners.extend(ctx.state.board.read().cell_encirclement.by_owner().keys().copied());
        } else {
            let possible = match crate::db::support::potential_port_users(
                &mut ctx.tx, ctx.season_id, &changed,
            ).await {
                Ok(ids) => ids,
                Err(e) => {
                    tracing::error!("補給対象勢力の取得に失敗しました: {e}");
                    return encode_action_result(STATUS_ERROR, ctx.current_ap_wire, 0, 0, "サーバー内部エラーが発生しました");
                }
            };
            let board = ctx.state.board.read();
            let owners = board.cell_encirclement.by_owner();
            target_owners.extend(possible.into_iter().filter(|id| owners.contains_key(id)));
        }
        target_owners.sort_unstable();
        target_owners.dedup();
        let enemies_by_owner = match crate::db::wars::load_active_enemies_by_owners(
            &mut *ctx.tx,
            ctx.season_id,
            &target_owners,
        )
        .await
        {
            Ok(m) => m,
            Err(e) => {
                tracing::error!("解囲判定用戦争状態の取得に失敗しました: {}", e);
                return encode_action_result(
                    STATUS_ERROR,
                    ctx.current_ap_wire,
                    0,
                    0,
                    "サーバー内部エラーが発生しました",
                );
            }
        };
        let mut wars_set = std::collections::HashSet::new();
        for (&owner_fid, enemies) in &enemies_by_owner {
            for &enemy_fid in enemies {
                wars_set.insert(crate::board::war_pair_u16(owner_fid, enemy_fid));
            }
        }
        let support_opt = if !wars_set.is_empty() {
            let excluded = std::collections::HashSet::new();
            match crate::db::support::load_scoped_in_tx(
                &mut ctx.tx, ctx.season_id, &excluded, Some(&target_owners),
            ).await {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::error!("解囲判定用同盟支援情報の取得に失敗しました: {}", e);
                    return encode_action_result(
                        STATUS_ERROR,
                        ctx.current_ap_wire,
                        0,
                        0,
                        "サーバー内部エラーが発生しました",
                    );
                }
            }
        } else {
            None
        };
        let supply_cut_enabled = ctx.rules_cfg.supply_cut_abandon_ticks > 0;
        let enc_enabled = ctx.rules_cfg.encirclement_capture_ticks > 0;
        if supply_cut_enabled || enc_enabled {
            let plan = {
                let board = ctx.state.board.read();
                crate::board::plan_supply_sync(
                    &board,
                    &relieved_diffs,
                    &wars_set,
                    support_opt.as_ref(),
                    supply_cut_enabled,
                    fallback,
                )
            };
            if !plan.removed.is_empty() {
                cleared_encirclement_indices.extend(plan.removed.iter().copied());
                cleared_encirclement_indices.sort_unstable();
                cleared_encirclement_indices.dedup();
            }
            // plan_supply_tick_sync_after_cell_changes は補給切れ消滅 OFF 時に「実際に包囲継続中の成分のみ」upserts を返す。
            // DB・メモリ・詳細表示・AP 割引を一致させるため、包囲有効時も upserts を DB とメモリの双方へ適用する。
            supply_tick_upserts = plan.upserts.clone();
            if !supply_tick_upserts.is_empty() {
                let upsert_ids: std::collections::HashSet<usize> =
                    supply_tick_upserts.iter().map(|&(idx, _)| idx).collect();
                cleared_encirclement_indices.retain(|idx| !upsert_ids.contains(idx));
            }
            supply_tick_sync_plan = Some(plan);
        }
    }

    if let Err(e) = crate::db::delete_encirclement_cells_in_tx(
        &mut ctx.tx,
        ctx.season_id,
        &cleared_encirclement_indices,
    )
    .await
    {
        tracing::error!("セル操作包囲解除DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if let Err(e) = crate::db::upsert_encirclement_cells_in_tx(
        &mut ctx.tx,
        ctx.season_id,
        &supply_tick_upserts,
    )
    .await
    {
        tracing::error!("セル操作補給切れ経過Tick同期DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }

    // 敵領土奪取により進行中の割譲提案・要求の対象マスがすべて失われた場合は同一TX内で自動解消する
    let auto_cancelled_cessions =
        if ctx.prev_cell.faction_id != 0
            && ctx.prev_cell.faction_id != next_cell.faction_id
            && !ctx.state.empty_cession_seasons.get(&ctx.prev_cell.faction_id)
                .is_some_and(|season| *season == ctx.season_id)
        {
            let changed_ownership = [(
                ctx.msg.x,
                ctx.msg.y,
                ctx.prev_cell.faction_id,
                next_cell.faction_id,
            )];
            let mut overrides = std::collections::HashMap::with_capacity(1);
            overrides.insert((ctx.msg.x, ctx.msg.y), next_cell.faction_id);
            match crate::api::invalidate_cessions_with_cache(
                &mut ctx.tx,
                ctx.season_id,
                &changed_ownership,
                Some(&ctx.state.empty_cession_seasons),
                |fid, mode, spans| {
                    if mode == "all" {
                        // 通常奪取経路では対象勢力が滅亡しない（残存領土あり）ため false
                        false
                    } else {
                        let board = ctx.state.board.read();
                        !board.has_any_faction_cell_in_spans_with_overrides(fid, spans, &overrides)
                    }
                },
            )
            .await
            {
                Ok(list) => list,
                Err(e) => {
                    tracing::error!("割譲提案の自動解消処理に失敗しました: {}", e);
                    return encode_action_result(
                        STATUS_ERROR,
                        ctx.current_ap_wire,
                        0,
                        0,
                        "サーバー内部エラーが発生しました",
                    );
                }
            }
        } else {
            Vec::new()
        };

    let mut auto_cancel_notifs = Vec::new();
    for item in &auto_cancelled_cessions {
        item.append_notifications(&mut auto_cancel_notifs);
    }
    if !auto_cancel_notifs.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut ctx.tx,
            ctx.season_id,
            &auto_cancel_notifs,
        )
        .await
        {
            tracing::error!("自動解消割譲の通知履歴保存に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                ctx.current_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    }

    let war_notice = prepare_war_notice(&ctx, &mut pending_notifications);
    if !pending_notifications.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut ctx.tx, ctx.season_id, &pending_notifications,
        ).await {
            tracing::error!("開戦・滅亡通知保存失敗: {e}");
            return super::paint::internal_error(ctx.current_ap_wire);
        }
    }
    if let Err(e) = ctx.state.commit_painted_chunks(ctx.tx, ctx.season_id, ctx.expected_map_gen, &saved_cids).await {
        tracing::error!("DB保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            ctx.current_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }

    settle();
    let total_diff_len = 1 + ctx.linked_core_promotions.len();
    let ((applied_cell, _), board_ver, dev_ver, encirclement_removed) = {
        let mut board = ctx.state.board.write();
        let idx = board.idx(ctx.msg.x as usize, ctx.msg.y as usize);
        let had_encirclement = board.cell_encirclement.contains_key(&idx);
        let res = board.apply_evaluated_action_with_rules_without_supply_sync(
            ctx.msg.x as usize,
            ctx.msg.y as usize,
            ctx.my_faction_id,
            ctx.faction_color_id,
            ctx.msg.color_id,
            ctx.eval,
            ctx.will_consume_initial_core,
            ctx.rules_cfg,
        );
        let promo_encirclement_removed = board
            .apply_initial_core_promotions_in_place(&ctx.linked_core_promotions, ctx.my_faction_id);
        let mut encirclement_removed =
            (had_encirclement && !board.cell_encirclement.contains_key(&idx))
                || promo_encirclement_removed;
        if let Some(ref plan) = supply_tick_sync_plan {
            // DB 側と揃えて同一計画（removed / upserts）をメモリへ適用し、継続包囲の経過・割引・永続化を一致させる
            if board.apply_supply_tick_sync_in_place(plan) {
                encirclement_removed = true;
            }
        }
        for &cidx in &cleared_encirclement_indices {
            if board.cell_encirclement.remove(&cidx).is_some() {
                encirclement_removed = true;
            }
        }
        // 同一トランザクションで永続化済みのため塗り手・包囲解除・チャンクのダーティ状態を同期クリアする
        if should_update_painter {
            board.set_painter_in_place(ctx.msg.x as usize, ctx.msg.y as usize, target_painter);
        }
        if let Some((painter_cid, _)) = painter_update {
            board.clear_painter_chunk_dirty_ids(&[painter_cid]);
        }
        let dev_ver = if let Some((dev_cid, value, _)) = dev_update {
            board.clear_development_chunk_dirty_ids(&[dev_cid]);
            Some(ctx.state.record_dev_cell(ctx.msg.x,ctx.msg.y,value))
        } else {
            None
        };
        board.remove_encirclement_cleared_cells(&cleared_encirclement_indices);
        board.clear_chunk_dirty_ids(&saved_cids);
        // 盤面更新と同一ロック内で発進港世代・盤面バージョンを原子的に進める
        if ctx.eval.kind != crate::board::ActionKind::Reinforce
            || res.0.is_core() != ctx.prev_cell.is_core()
        {
            let mut affected = [0u16; 2];
            let mut affected_len = 0usize;
            if res.0.faction_id != 0 {
                affected[affected_len] = res.0.faction_id;
                affected_len += 1;
            }
            // 包囲または海路補給が確認できた中核非連結マスを奪っても相手勢力の発進港海域は変化しない
            if ctx.prev_cell.faction_id != 0
                && ctx.prev_cell.faction_id != res.0.faction_id
                && !ctx.defender_ports_unchanged
            {
                affected[affected_len] = ctx.prev_cell.faction_id;
                affected_len += 1;
            }
            ctx.state
                .bump_encirclement_port_seas_for_factions(&affected[..affected_len]);
        }
        let chunk_count = if total_diff_len > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            1
        } else {
            total_diff_len.div_ceil(4000).max(1) as u64
        };
        // 単純な層・色の変更は敵境界も港資格も変えない。通常の配信版だけ進める。
        let simple = ctx.eval.kind == crate::board::ActionKind::Reinforce
            && total_diff_len == 1 && !encirclement_removed && supply_tick_sync_plan.is_none()
            && dev_update.is_none() && res.0.faction_id == ctx.prev_cell.faction_id
            && res.0.terrain == ctx.prev_cell.terrain && res.0.flags == ctx.prev_cell.flags
            && res.0.old_core_faction == ctx.prev_cell.old_core_faction;
        let start_ver = if simple {
            ctx.state.bump_recolor_version()
        } else {
            ctx.state.bump_paint_version(chunk_count, ctx.prev_cell.faction_id, res.0.faction_id)
        };
        (res, start_ver, dev_ver, encirclement_removed)
    };
    let active_only_encirclement_topology_changed =
        ctx.rules_cfg.encirclement_capture_ticks == 0
            && ctx.state.current_cost_config().encirclement_attack_discount_pct > 0
            && (ctx.prev_cell.faction_id != applied_cell.faction_id
                || ctx.prev_cell.is_land() != applied_cell.is_land()
                || ctx.prev_cell.is_core() != applied_cell.is_core()
                || !ctx.linked_core_promotions.is_empty());
    if encirclement_removed || active_only_encirclement_topology_changed {
        ctx.state.invalidate_encirclement_cache();
    }


    // スナップショットキャッシュは board_snapshot 側がバージョン一致で自動検証するため単セル塗抹時は破棄不要
    if ctx.terr_delta_self != 0
        || ctx.core_delta_self != 0
        || ctx.initial_core_consume_count > 0
        || ctx.self_protection_broken
        || (ctx.prev_cell.faction_id != 0 && ctx.prev_cell.faction_id != ctx.my_faction_id)
    {
        ctx.state.invalidate_factions_only_cache();
    }

    let _save = (!ctx.core_attack_recipients.is_empty()).then(|| ctx.state.begin_notification_save());
    if let Some(notice) = war_notice {
        ctx.state.invalidate_diplomacy_cache();
        ctx.state.invalidate_encirclement_cache();
        notice.dispatch(ctx.state, &ctx.war_push_recipients);
    }

    let (core_notifs, core_db_reservation) = ctx.state.dispatch_core_attacked_alert(
        &ctx.core_attack_recipients,
        ctx.prev_cell.faction_id,
        ctx.my_faction_id,
        &ctx.faction_name,
        &[[ctx.msg.x, ctx.msg.y]],
        1,
    );

    // 新バージョン付きの差分を全クライアントへバイナリブロードキャスト
    if ctx.linked_core_promotions.is_empty() {
        let diff = encode_cell_diff_batch(board_ver, &[(ctx.msg.x, ctx.msg.y, applied_cell)]);
        ctx.state.broadcast_diff_frame(diff);
    } else {
        let mut all_diffs = Vec::with_capacity(1 + ctx.linked_core_promotions.len());
        all_diffs.push((ctx.msg.x, ctx.msg.y, applied_cell));
        all_diffs.extend_from_slice(&ctx.linked_core_promotions);
        if all_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            ctx.state
                .broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
        } else {
            for (i, chunk) in all_diffs.chunks(4000).enumerate() {
                let ver = board_ver + i as u64;
                ctx.state
                    .broadcast_diff_frame(encode_cell_diff_batch(ver, chunk));
            }
        }
    }

    if let (Some(dv), Some((_, next_dev, _))) = (dev_ver, dev_update.as_ref()) {
        ctx.state.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(
            dv,
            &[(ctx.msg.x, ctx.msg.y, *next_dev)],
        ));
    }

    crate::api::dispatch_auto_cancelled_cessions_live(ctx.state, &auto_cancelled_cessions);

    finalize_after_commit(
        ctx.state,
        ctx.uid,
        ctx.season_id,
        ctx.expected_map_gen,
        ctx.new_ap,
        ctx.eval.cost,
        ctx.eval.support_owner.map(|owner| (owner, ctx.faction_color_id)),
        0,
        ctx.pending_deferred,
        deferred_log,
        core_notifs,
        core_db_reservation,
        Some((board_ver, applied_cell.faction_id, applied_cell.layers)),
        action_guard,
    )
    .await
}

struct WarNotice {
    event: Vec<u8>,
    messages: [(&'static str, String); 6],
    tag: String,
}

impl WarNotice {
    fn dispatch(self, state: &AppState, recipients: &crate::db::wars::DeclarationRecipients) {
        state.broadcast_event_frame(self.event);
        for (users, (title, body)) in recipients.users.iter().zip(self.messages) {
            if !users.is_empty() {
                state.enqueue_push_to_users(users, title, body, "war", self.tag.clone());
            }
        }
    }
}

/// 履歴とライブ配信を同じ開戦時名簿・文面から作り、配信だけを確定後に行う。
fn prepare_war_notice(
    ctx: &PaintCommitContext<'_>,
    pending_notifications: &mut Vec<NewUserNotification>,
) -> Option<WarNotice> {
    let target_fid = ctx.newly_declared_war?;
    let defender_name_opt = ctx.newly_declared_war_defender_name.as_deref();
    let my_faction_id = ctx.my_faction_id;
    let faction_name = &ctx.faction_name;
    let self_protection_broken = ctx.self_protection_broken;
    let protection_broken_faction_ids = &ctx.protection_broken_faction_ids;
    let username = &ctx.username;
    let uid = ctx.uid;
    let war_push_recipients = &ctx.war_push_recipients;
    let campaign_active = ctx.declared_war_campaign_active;
    let owned_fallback;
    let defender_name = match defender_name_opt {
        Some(name) => name,
        None => {
            owned_fallback = format!("勢力#{}", target_fid);
            &owned_fallback
        }
    };
    let mut war_event = serde_json::json!({
        "type": "war_declared",
        "attacker_allies": war_push_recipients.attacker_allies,
        "unavailable_allies": war_push_recipients.unavailable_allies,
        "defender_allies": war_push_recipients.defender_allies,
        "defender_suzerain_id": war_push_recipients.defender_suzerain,
        "defender_suzerain_name": war_push_recipients.defender_suzerain_name,
        "defender_suzerain_allies": war_push_recipients.defender_suzerain_allies,
        "attacker_faction_id": my_faction_id,
        "attacker_name": faction_name,
        "defender_faction_id": target_fid,
        "defender_name": defender_name,
        "attacker_protection_broken": self_protection_broken,
        "protection_broken_faction_ids": protection_broken_faction_ids,
        "by_user": username,
        "actor_user_id": uid,
    });
    if !campaign_active {
        war_event["campaign_ended"] = serde_json::json!(true);
    }
    let prot_broken_suffix = if self_protection_broken {
        "（保護期間解除）"
    } else {
        ""
    };
    let war_msg = match war_push_recipients.defender_suzerain_name.as_deref() {
        Some(suz_name) => format!(
            "「{}」が保護国「{}」（宗主国:「{}」）へ宣戦布告しました{}",
            faction_name, defender_name, suz_name, prot_broken_suffix
        ),
        None => format!(
            "「{}」が「{}」へ宣戦布告しました{}",
            faction_name, defender_name, prot_broken_suffix
        ),
    };
    let suz_name_label = war_push_recipients
        .defender_suzerain_name
        .as_deref()
        .unwrap_or("宗主国");
    let messages = [
        ("開戦！", war_msg),
        ("参戦要請", format!("{faction_name} が開戦しました。勢力主・副主が任意参戦できます。")),
        ("同盟国の防衛", format!("{defender_name} が侵略されました。停戦中の相手を除き自動参戦します。")),
        ("保護国の防衛", format!("保護国「{defender_name}」が「{faction_name}」から侵略されました。停戦中の場合を除き宗主国として自動参戦します。")),
        ("防衛参戦要請", format!("同盟国「{suz_name_label}」の保護国「{defender_name}」が「{faction_name}」から侵略されました。勢力主・副主が任意参戦できます。")),
        ("開戦のお知らせ", format!("「{faction_name}」と「{defender_name}」が開戦しました。現在は任意参戦できません。")),
    ];
    for (index, (users, (title, body))) in war_push_recipients.users.iter().zip(&messages).enumerate() {
        if users.is_empty() && index != 0 {
            continue;
        }
        let mut persist = users.clone();
        if index == 0 {
            persist.push(uid);
        }
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &persist, "war", title, &body, None, None, Some(uid),
        ));
    }
    Some(WarNotice {
        event: encode_event_json(&war_event.to_string()),
        messages,
        tag: format!("war-{my_faction_id}-{target_fid}"),
    })
}

/// action_mutex 解放後に遅延バッチログ受け渡し・通知DB永続化・クライアント応答生成を行う
#[allow(clippy::too_many_arguments)]
async fn finalize_after_commit(
    state: &AppState,
    user_id: i64,
    season_id: i64,
    expected_map_gen: u64,
    new_ap: i64,
    eval_cost: u16,
    support: Option<(u16, u8)>,
    extinct_defender_fid: u16,
    pending_deferred: Option<DeferredTerritoryLog>,
    deferred_log: Option<&mut Option<DeferredTerritoryLog>>,
    pending_notifications: Vec<NewUserNotification>,
    core_db_reservation: Option<crate::state::CoreAttackDbNotifyReservation>,
    confirmed_cell: Option<(u64, u16, u8)>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
) -> Vec<u8> {
    // AP 確定順を自タブ応答・他タブ通知で共有するため、action_mutex 保持中に版を採番する
    let ap_version = state.next_user_ap_version(user_id);
    drop(action_guard);
    if let Some(slot) = deferred_log {
        *slot = pending_deferred;
    }
    if !pending_notifications.is_empty() {
        if let Err(e) = state
            .persist_user_notifications_for_season_with_gen_result(
                season_id,
                Some(expected_map_gen),
                &pending_notifications,
            )
            .await
        {
            tracing::warn!("ユーザー通知の永続化に失敗しました: {}", e);
            if let Some(res) = core_db_reservation {
                state.rollback_core_attack_db_notify_cooldown(res);
            }
        }
    }

    // 同じ操作で相手勢力が滅亡した場合は target_faction に滅亡勢力 ID を載せ、
    // クライアントが成功応答から消滅済みの交戦関係を一時復活させないようにする
    if let Some((board_version, applied_owner, applied_layers)) = confirmed_cell {
        // 成功時の可変長メッセージ欄を使い、旧クライアントが読む末尾19バイトは維持。
        // 支援経由でも敵領の層を削っただけなら受益国の取得演出を出さない。
        let marker;
        let message = match support {
            Some((owner, color)) if owner == applied_owner => {
                marker = format!("support:{color}");
                marker.as_str()
            }
            _ => "support:none",
        };
        crate::protocol::encode_action_result_with_confirmation(
            STATUS_OK,
            encode_wire_ap(new_ap),
            extinct_defender_fid,
            eval_cost,
            message,
            ap_version,
            board_version,
            applied_owner,
            applied_layers,
        )
    } else {
        crate::protocol::encode_action_result_with_ap_version(
            STATUS_OK,
            encode_wire_ap(new_ap),
            extinct_defender_fid,
            eval_cost,
            "",
            ap_version,
        )
    }
}

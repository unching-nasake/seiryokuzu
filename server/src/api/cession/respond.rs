use super::super::*;
use super::auto_cancel::{
    has_pending_cessions,
};
use super::{
    format_cession_cells, initiator_and_responder, is_request_direction, parse_stored_spans,
};
use crate::db::{insert_player_log, serialize_highlight_spans, PlayerLogInput};

#[derive(Deserialize)]
pub struct CessionRespondPayload {
    pub accept: bool,
    #[serde(default)]
    pub expire_if_empty: bool,
    pub confirmation_token: Option<String>,
    /// 提案方向の併合で負債を背負う側が明示的に確認した負債下限額（0または負値）
    #[serde(default)]
    pub accepted_debt_floor: Option<i64>,
}

struct CessionRespondContext {
    headers: HeaderMap,
    season_id: i64,
    proposal_id: i64,
    uid: i64,
    username: String,
    op_fid: i64,
    from_fid: i64,
    to_fid: i64,
    initiator_fid: i64,
    responder_fid: i64,
    direction: String,
    is_request: bool,
    mode: String,
    target_spans_raw: String,
    from_faction_name: String,
    to_faction_name: String,
    agreed_debt_floor: Option<i64>,
    responder_member_uids: Vec<i64>,
    to_member_uids: Vec<i64>,
}

impl CessionRespondContext {
    async fn commit_resolution(&self, state: &AppState, saved: &[usize], mut tx: sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<(), Response> {
        crate::db::mark_action_notifications_read_in_tx(
            &mut tx, self.season_id, "cession_offer", self.proposal_id, Some(&self.responder_member_uids),
        ).await.map_err(|e| api_internal_err("割譲通知の既読化失敗", e))?;
        state.commit_painted_chunks(tx, self.season_id, state.map_generation.load(std::sync::atomic::Ordering::Acquire), saved).await.map_err(|e| api_internal_err("割譲応答のコミット失敗", e))
    }
}
/// 割譲提案・要求の却下および失効取消ブランチ
async fn handle_reject_cession(
    state: &Arc<AppState>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
    ctx: CessionRespondContext,
    expire_if_empty: bool,
) -> Response {
    let from_u16 = match validate_faction_id_u16(ctx.from_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let parsed_spans = if ctx.mode == "all" {
        Vec::new()
    } else {
        parse_stored_spans(&ctx.target_spans_raw)
    };
    let board_lock = Arc::clone(&state.board);
    let mode_owned = ctx.mode.clone();
    let has_territory = match tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        board.has_cession_territory(from_u16, &mode_owned, &parsed_spans)
    })
    .await
    {
        Ok(cnt) => cnt,
        Err(e) => return api_internal_err("割譲拒否評価タスク失敗", e),
    };
    let party_uids =
        match collect_two_factions_member_uids_ex(&state.pool, ctx.from_fid, ctx.to_fid).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
    if !has_territory {
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("割譲応答TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &ctx.headers, ctx.uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "領土割譲に応答") {
            return r;
        }
        match sqlx::query("DELETE FROM cession_proposals WHERE id = ?")
            .bind(ctx.proposal_id)
            .execute(&mut *tx)
            .await
        {
            Ok(r) if r.rows_affected() == 1 => {}
            Ok(_) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
            Err(e) => return api_internal_err("割譲提案削除失敗", e),
        }
        if let Err(resp) = ctx.commit_resolution(&state, &[], tx).await {
            return resp;
        }
        if !party_uids.is_empty() {
            let cancel_ev = serde_json::json!({
                "type": "cession_cancelled",
                "proposal_id": ctx.proposal_id,
                "from_faction_id": ctx.from_fid,
                "to_faction_id": ctx.to_fid,
                "from_faction_name": ctx.from_faction_name,
                "to_faction_name": ctx.to_faction_name,
                "direction": ctx.direction,
                "mode": ctx.mode,
                "expired": true,
                "actor_user_id": ctx.uid,
            });
            state.send_event_to_users(&party_uids, encode_event_json(&cancel_ev.to_string()));
        }
        drop(action_guard);
        return Json(serde_json::json!({
            "ok": true,
            "accepted": false,
            "expired": true,
        }))
        .into_response();
    }
    if expire_if_empty {
        return api_err(
            StatusCode::CONFLICT,
            "対象領土が存在するため失効取消を中止しました。最新の状態を再確認してください",
        );
    }

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("割譲応答TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &ctx.headers, ctx.uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "領土割譲に応答") {
        return r;
    }
    match sqlx::query("DELETE FROM cession_proposals WHERE id = ?")
        .bind(ctx.proposal_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
        Err(e) => return api_internal_err("割譲提案削除失敗", e),
    }

    let rej_summary = if ctx.is_request {
        if ctx.mode == "all" {
            format!("「{}」の併合要求を却下", ctx.to_faction_name)
        } else {
            format!("「{}」の割譲要求を却下", ctx.to_faction_name)
        }
    } else if ctx.mode == "all" {
        format!("「{}」の併合提案を却下", ctx.from_faction_name)
    } else {
        format!("「{}」の割譲提案を却下", ctx.from_faction_name)
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(
            ctx.season_id,
            ctx.uid,
            &ctx.username,
            ctx.op_fid,
            "diplomacy",
            &rej_summary,
        )
        .with_target(ctx.initiator_fid)
        .with_visibility(LOG_VISIBILITY_DIPLOMACY_PARTIES),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }
    let push_party_uids: Vec<i64> = party_uids
        .iter()
        .copied()
        .filter(|&id| id != ctx.uid)
        .collect();
    let rej_text = if ctx.is_request {
        (
            "割譲要求却下",
            format!(
                "「{}」が「{}」からの割譲要求を却下しました",
                ctx.from_faction_name, ctx.to_faction_name
            ),
        )
    } else {
        (
            "割譲却下",
            format!(
                "「{}」が「{}」からの割譲提案を却下しました",
                ctx.to_faction_name, ctx.from_faction_name
            ),
        )
    };
    let pending_notifs = if !push_party_uids.is_empty() {
        AppState::build_bulk_user_notifications(
            &push_party_uids,
            "cession",
            rej_text.0,
            &rej_text.1,
            None,
            None,
            None,
        )
    } else {
        Vec::new()
    };
    if !pending_notifs.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut tx,
            ctx.season_id,
            &pending_notifs,
        )
        .await
        {
            return api_internal_err("割譲却下通知履歴保存失敗", e);
        }
    }
    if let Err(resp) = ctx.commit_resolution(&state, &[], tx).await {
        return resp;
    }

    state.cession_reject_cooldown.insert(
        (ctx.initiator_fid, ctx.responder_fid, ctx.is_request),
        std::time::Instant::now(),
    );
    if !party_uids.is_empty() {
        let event = serde_json::json!({
            "type": "cession_rejected",
            "proposal_id": ctx.proposal_id,
            "from_faction_id": ctx.from_fid,
            "to_faction_id": ctx.to_fid,
            "from_faction_name": ctx.from_faction_name,
            "to_faction_name": ctx.to_faction_name,
            "direction": ctx.direction,
            "mode": ctx.mode,
            "actor_user_id": ctx.uid,
        });
        state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
        if !push_party_uids.is_empty() {
            state.enqueue_push_to_users(
                &push_party_uids,
                rej_text.0,
                rej_text.1,
                "cession",
                format!("ces-rej-{}", ctx.proposal_id),
            );
        }
        state.send_event_to_users(&party_uids, encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    }
    drop(action_guard);
    Json(serde_json::json!({ "ok": true, "accepted": false })).into_response()
}

/// 割譲提案・要求の承認および併合ブランチ
async fn handle_accept_cession(
    state: &Arc<AppState>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
    ctx: CessionRespondContext,
    confirmation_token: Option<String>,
    accepted_debt_floor: Option<i64>,
) -> Response {
    let from_u16 = match validate_faction_id_u16(ctx.from_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let to_u16 = match validate_faction_id_u16(ctx.to_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let (to_color_id_raw, to_is_extinct): (i64, i64) = match sqlx::query_as(
        "SELECT color_id, is_extinct FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(ctx.to_fid)
    .bind(ctx.season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "受取勢力が見つかりません"),
        Err(e) => return api_internal_err("受取勢力色取得失敗", e),
    };
    if to_is_extinct != 0 {
        return api_err(
            StatusCode::CONFLICT,
            if ctx.mode == "all" {
                "受取勢力が滅亡しているため併合できません"
            } else {
                "受取勢力が滅亡しているため割譲できません"
            },
        );
    }
    let from_is_extinct: Option<i64> = match sqlx::query_scalar(
        "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(ctx.from_fid)
    .bind(ctx.season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("割譲元勢力滅亡状態取得失敗", e),
    };
    if let Some(ext) = from_is_extinct {
        if ext != 0 {
            return api_err(
                StatusCode::CONFLICT,
                if ctx.mode == "all" {
                    "割譲元勢力が滅亡しているため併合できません"
                } else {
                    "割譲元勢力が滅亡しているため割譲できません"
                },
            );
        }
    }
    let to_color_id = to_color_id_raw.clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8;
    let is_annexation = ctx.mode == "all";
    let limit = state.current_game_rules().faction_max_members;
    let transferred_members = if is_annexation && (confirmation_token.is_some() || limit > 0) {
        match super::member_count(&state.pool, ctx.from_fid).await {
            Ok(count) => count,
            Err(e) => return api_internal_err("割譲元勢力メンバー数取得失敗", e),
        }
    } else {
        0
    };
    let initial_absorbed_debt = if is_annexation && (confirmation_token.is_some() || !ctx.is_request) {
        match sqlx::query_scalar::<_, i64>(
            "SELECT points FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(ctx.from_fid)
        .bind(ctx.season_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(pts) => pts.unwrap_or(0).min(0),
            Err(e) => return api_internal_err("割譲元勢力ポイント取得失敗", e),
        }
    } else {
        0
    };
    if is_annexation
        && !ctx.is_request
        && initial_absorbed_debt < 0
        && state.board.read().has_any_territory_cell(from_u16)
    {
        if confirmation_token.is_none() {
            return api_err(
                StatusCode::CONFLICT,
                "負債を伴う併合の承認には最新の確認トークンと負債確認額が必要です。画面を再読み込みして再確認してください",
            );
        }
        match accepted_debt_floor {
            Some(floor) if floor <= 0 && initial_absorbed_debt >= floor => {}
            Some(floor) if floor > 0 => {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    "負債の確認額は0または負の整数で指定してください",
                );
            }
            Some(floor) => {
                return api_err(
                    StatusCode::CONFLICT,
                    format!(
                        "確認後に相手の負債が悪化しました（確認下限: {} / 現在: {}）。画面を再読み込みして再確認してください",
                        floor, initial_absorbed_debt
                    ),
                );
            }
            None => {
                return api_err(
                    StatusCode::CONFLICT,
                    "負債を伴う併合の承認には最新の負債確認情報が必要です。画面を再読み込みして内容を確認のうえ再度承認してください",
                );
            }
        }
    }
    if is_annexation {
        if let Err(resp) = factions::check_faction_capacity(
            &state.pool, ctx.to_fid, transferred_members, limit,
        ).await {
            // 全領土を失った提案は人数超過でも下の失効処理で取り消す。
            if resp.status() != StatusCode::CONFLICT || state.board.read().has_any_territory_cell(from_u16) {
                return resp;
            }
        }
    }
    let parsed_spans = if is_annexation {
        Vec::new()
    } else {
        parse_stored_spans(&ctx.target_spans_raw)
    };

    let board_lock = Arc::clone(&state.board);
    let mode_for_eval = ctx.mode.clone();
    let spans_for_eval = parsed_spans.clone();
    let has_confirmation_token = confirmation_token.is_some();
    let (
        diff_res,
        not_adjacent_to_target,
        chunk_payloads,
        painter_diffs,
        painter_payloads,
        cleared_encirclement_indices,
    ) =
        match tokio::task::spawn_blocking(move || {
            let board = board_lock.read();
            let mut res = board.collect_cession_diffs(
                from_u16,
                to_u16,
                to_color_id,
                &mode_for_eval,
                &spans_for_eval,
                false,
            );
            if res.ceded_cell_count > 0 && confirmation_token.is_some_and(|token| {
                token != super::confirmation_token(
                    &res.ceded_spans,
                    res.ceded_core_count,
                    transferred_members,
                    initial_absorbed_debt,
                )
            }) {
                return None;
            }
            let would_lose_all_cores_on_partial = !is_annexation && res.from_remaining_cores == 0;
            let not_adjacent_to_target = res.ceded_cell_count > 0
                && !board.is_spans_adjacent_to_faction(&res.ceded_spans, to_u16);
            let can_apply = res.ceded_cell_count > 0
                && (is_annexation || res.from_remaining_territory > 0)
                && !would_lose_all_cores_on_partial
                && !not_adjacent_to_target;
            // 確認トークン照合と適用可否チェックを通過した併合時のみ、全盤面の旧中核履歴除去走査を実行する
            if can_apply && is_annexation {
                board.append_clear_old_cores_diffs_for_coords(
                    from_u16,
                    &mode_for_eval,
                    &res.ceded_coords,
                    &mut res.diffs,
                );
            }
            let payloads = if can_apply {
                board.extract_chunks_bytes_with_diffs(&res.diffs)
            } else {
                Vec::new()
            };
            let p_diffs: Vec<(u16, u16, u32)> = if can_apply {
                res.ceded_coords
                    .iter()
                    .filter_map(|&(x, y)| {
                        if board.painter_at(x as usize, y as usize) != 0 {
                            Some((x, y, 0))
                        } else {
                            None
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let p_payloads = if p_diffs.is_empty() {
                Vec::new()
            } else {
                board.extract_painter_chunks_bytes_with_diffs(&p_diffs)
            };
            let cleared_encirclement_indices = if can_apply {
                let mut cleared = Vec::new();
                for &(x, y, cell) in &res.diffs {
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
            } else {
                Vec::new()
            };
            Some((
                res,
                not_adjacent_to_target,
                payloads,
                p_diffs,
                p_payloads,
                cleared_encirclement_indices,
            ))
        })
        .await
        {
            Ok(Some(res)) => res,
            Ok(None) => return api_err(
                StatusCode::CONFLICT,
                "対象領土・中核数・移籍人数・引き継ぐ負債のいずれかが変わりました。最新の内容を確認して再度承認してください",
            ),
            Err(e) => return api_internal_err("割譲差分生成タスク失敗", e),
        };

    if diff_res.ceded_cell_count == 0 {
        let party_uids =
            match collect_two_factions_member_uids_ex(&state.pool, ctx.from_fid, ctx.to_fid).await {
                Ok(uids) => uids,
                Err(resp) => return resp,
            };
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("割譲応答TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &ctx.headers, ctx.uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "領土割譲に応答") {
            return r;
        }
        if let Err(e) = sqlx::query("DELETE FROM cession_proposals WHERE id = ?")
            .bind(ctx.proposal_id)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("失効割譲提案削除失敗", e);
        }
        if let Err(resp) = ctx.commit_resolution(&state, &[], tx).await {
            return resp;
        }
        if !party_uids.is_empty() {
            let cancel_ev = serde_json::json!({
                "type": "cession_cancelled",
                "proposal_id": ctx.proposal_id,
                "from_faction_id": ctx.from_fid,
                "to_faction_id": ctx.to_fid,
                "from_faction_name": ctx.from_faction_name,
                "to_faction_name": ctx.to_faction_name,
                "direction": ctx.direction,
                "mode": ctx.mode,
                "expired": true,
                "actor_user_id": ctx.uid,
            });
            state.send_event_to_users(&party_uids, encode_event_json(&cancel_ev.to_string()));
        }
        drop(action_guard);
        return api_err(
            StatusCode::CONFLICT,
            if ctx.is_request {
                "要求対象の領土がすでに失われているため実行できません（要求は取り消されました）"
            } else {
                "割譲対象の領土がすでに失われているため実行できません（提案は取り消されました）"
            },
        );
    }

    if !is_annexation && diff_res.from_remaining_territory == 0 {
        return api_err(
            StatusCode::CONFLICT,
            if ctx.is_request {
                "要求後に自勢力の他領土が減少したため、この部分割譲を実行すると全領土を失います。併合する場合は全領土割譲として再要求してもらってください"
            } else {
                "提案後に割譲元の領土が減少したため、この部分割譲を実行すると全領土を失います。併合する場合は全領土割譲として再提案してください"
            },
        );
    }
    if !is_annexation && diff_res.from_remaining_cores == 0 {
        return api_err(
            StatusCode::CONFLICT,
            if ctx.is_request {
                "要求後に自勢力の中核マスが減少したため、この部分割譲を実行すると中核マスをすべて失います。最低1マスの中核を残すか、全領土割譲（併合）として再要求してもらってください"
            } else {
                "提案後に割譲元の中核マスが減少したため、この部分割譲を実行すると中核マスをすべて失います。最低1マスの中核を残すか、全領土割譲（併合）として再提案してください"
            },
        );
    }
    if not_adjacent_to_target {
        return api_err(
            StatusCode::CONFLICT,
            if ctx.is_request {
                "要求後の戦況変化により対象領土が要求元勢力と隣接・海越え沿岸で接続されなくなったため、この要求は承認できません"
            } else {
                "提案後の戦況変化により割譲対象の領土が自勢力と隣接・海越え沿岸で接続されなくなったため、この提案は承認できません"
            },
        );
    }

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("割譲応答TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &ctx.headers, ctx.uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "領土割譲に応答") {
        return r;
    }
    let saved_cids: Vec<usize> = chunk_payloads.iter().map(|(c, _)| *c).collect();
    let saved_painter_cids: Vec<usize> = painter_payloads.iter().map(|(c, _)| *c).collect();
    if let Err(e) = crate::db::save_chunks_in_tx(&mut tx, ctx.season_id, &chunk_payloads).await {
        return api_internal_err("割譲チャンク保存失敗", e);
    }
    if let Err(e) =
        crate::db::save_painter_chunks_in_tx(&mut tx, ctx.season_id, &painter_payloads).await
    {
        return api_internal_err("割譲塗りプレイヤーチャンク保存失敗", e);
    }
    let cession_rules = state.current_game_rules();
    let cession_supply_cut_enabled = cession_rules.supply_cut_abandon_ticks > 0;
    let cession_enc_enabled = cession_rules.encirclement_capture_ticks > 0;
    let mut cleared_encirclement_indices = cleared_encirclement_indices;
    let mut cession_supply_sync_plan: Option<crate::board::SupplyTickSyncPlan> = None;
    let mut cession_supply_upserts: Vec<(usize, crate::board::CellEncirclement)> = Vec::new();
    if (cession_supply_cut_enabled || cession_enc_enabled)
        && !diff_res.diffs.is_empty()
        && !state.board.read().cell_encirclement.is_empty()
    {
        let target_owners: Vec<u16> = {
            let board = state.board.read();
            let mut owners = Vec::new();
            for enc in board.cell_encirclement.values() {
                if enc.owner_faction_id != 0 && !owners.contains(&enc.owner_faction_id) {
                    owners.push(enc.owner_faction_id);
                }
            }
            owners
        };
        let enemies_by_owner = match crate::db::wars::load_active_enemies_by_owners(
            &mut *tx,
            ctx.season_id,
            &target_owners,
        )
        .await
        {
            Ok(m) => m,
            Err(e) => return api_internal_err("割譲の解囲判定用戦争状態取得失敗", e),
        };
        let mut wars_set = std::collections::HashSet::new();
        for (&owner_fid, enemies) in &enemies_by_owner {
            for &enemy_fid in enemies {
                wars_set.insert(crate::board::war_pair_u16(owner_fid, enemy_fid));
            }
        }
        let support_opt = if !wars_set.is_empty() {
            let excluded = std::collections::HashSet::new();
            match crate::db::support::load_in_tx(&mut *tx, ctx.season_id, &excluded).await {
                Ok(s) => Some(s),
                Err(e) => return api_internal_err("割譲の解囲判定用同盟支援取得失敗", e),
            }
        } else {
            None
        };
        let sync_plan = {
            let board = state.board.read();
            crate::board::plan_supply_tick_sync_after_cell_changes(
                &board,
                &diff_res.diffs,
                &wars_set,
                support_opt.as_ref(),
                cession_supply_cut_enabled,
            )
        };
        if !sync_plan.removed.is_empty() {
            cleared_encirclement_indices.extend(sync_plan.removed.iter().copied());
            cleared_encirclement_indices.sort_unstable();
            cleared_encirclement_indices.dedup();
        }
        if !sync_plan.upserts.is_empty() {
            cession_supply_upserts = sync_plan.upserts.clone();
            let upsert_ids: std::collections::HashSet<usize> =
                cession_supply_upserts.iter().map(|&(idx, _)| idx).collect();
            cleared_encirclement_indices.retain(|idx| !upsert_ids.contains(idx));
        }
        cession_supply_sync_plan = Some(sync_plan);
    }
    if let Err(e) = crate::db::delete_encirclement_cells_in_tx(
        &mut tx,
        ctx.season_id,
        &cleared_encirclement_indices,
    )
    .await
    {
        return api_internal_err("割譲包囲解除保存失敗", e);
    }
    if let Err(e) =
        crate::db::upsert_encirclement_cells_in_tx(&mut tx, ctx.season_id, &cession_supply_upserts)
            .await
    {
        return api_internal_err("割譲補給切れ経過Tick同期保存失敗", e);
    }

    match sqlx::query("DELETE FROM cession_proposals WHERE id = ?")
        .bind(ctx.proposal_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
        Err(e) => return api_internal_err("割譲提案削除失敗", e),
    }

    let mut transferred_member_uids: Vec<i64> = Vec::new();
    let mut cleared_applicant_uids: Vec<i64> = Vec::new();
    let mut transferred_points: i64 = 0;
    let mut from_member_uids: Vec<i64> = Vec::new();

    let mut changed_groups = (false, false);
    if is_annexation {
        // 勢力削除のトリガーが加盟・招待・戦争を更新する前に対象を記録する。
        changed_groups = match sqlx::query_as::<_, (bool, bool)>(
            "SELECT EXISTS(SELECT 1 FROM alliance_members WHERE season_id=?1 AND faction_id=?2)
                 OR EXISTS(SELECT 1 FROM alliance_invites WHERE season_id=?1 AND faction_id=?2),
                    EXISTS(SELECT 1 FROM war_members m JOIN campaigns c ON c.id=m.war_id
                           WHERE c.season_id=?1 AND m.fid=?2)",
        ).bind(ctx.season_id).bind(ctx.from_fid).fetch_one(&mut *tx).await {
            Ok(groups) => groups,
            Err(e) => return api_internal_err("併合対象の所属確認失敗", e),
        };
        let annex_res =
            match crate::db::annex_faction_in_tx_at_tick(&mut tx, ctx.season_id, ctx.from_fid, ctx.to_fid, i64::from(state.current_tick_number())).await {
                Ok(r) => r,
                Err(sqlx::Error::RowNotFound) => {
                    drop(tx);
                    return api_err(
                        StatusCode::CONFLICT,
                        "受取勢力が滅亡しているか存在しないため併合できません",
                    );
                }
                Err(e) => return api_internal_err("併合処理失敗", e),
            };
        if has_confirmation_token && annex_res.transferred_points.min(0) != initial_absorbed_debt {
            drop(tx);
            return api_err(
                StatusCode::CONFLICT,
                "対象領土・中核数・移籍人数・引き継ぐ負債のいずれかが変わりました。最新の内容を確認して再度承認してください",
            );
        }
        if !ctx.is_request && annex_res.transferred_points < 0 {
            if !has_confirmation_token {
                drop(tx);
                return api_err(
                    StatusCode::CONFLICT,
                    "負債を伴う併合の承認には最新の確認トークンと負債確認額が必要です。画面を再読み込みして再確認してください",
                );
            }
            match accepted_debt_floor {
                Some(floor) if floor <= 0 && annex_res.transferred_points >= floor => {}
                Some(floor) if floor > 0 => {
                    drop(tx);
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "負債の確認額は0または負の整数で指定してください",
                    );
                }
                Some(floor) => {
                    drop(tx);
                    return api_err(
                        StatusCode::CONFLICT,
                        format!(
                            "確認後に相手の負債が悪化しました（確認下限: {} / 現在: {}）。画面を再読み込みして再確認してください",
                            floor, annex_res.transferred_points
                        ),
                    );
                }
                None => {
                    drop(tx);
                    return api_err(
                        StatusCode::CONFLICT,
                        "負債を伴う併合の承認には最新の負債確認情報が必要です。画面を再読み込みして内容を確認のうえ再度承認してください",
                    );
                }
            }
        }
        if ctx.is_request {
            let actual_debt = annex_res.transferred_points.min(0);
            match ctx.agreed_debt_floor {
                None if actual_debt < 0 => {
                    drop(tx);
                    return api_err(
                        StatusCode::CONFLICT,
                        "受取側が負債額に同意していない旧要求のため負債を引き継げません。取り下げ・却下のうえ再要求してください",
                    );
                }
                Some(floor) if actual_debt < floor => {
                    drop(tx);
                    return api_err(
                        StatusCode::CONFLICT,
                        format!(
                            "相手の負債が要求時に同意した上限額を超えて悪化したため承認できません（同意下限: {} / 現在: {}）。受取側で再確認・再要求してください",
                            floor, annex_res.transferred_points
                        ),
                    );
                }
                _ => {}
            }
        }
        transferred_member_uids = annex_res.transferred_member_uids;
        cleared_applicant_uids = annex_res.cleared_applicant_uids;
        transferred_points = annex_res.transferred_points;

        if let Err(e) = sqlx::query(
            "UPDATE factions SET territory_count = ?, core_count = ?, ever_had_territory = 1 WHERE id = ? AND season_id = ?",
        )
        .bind(diff_res.to_new_territory as i64)
        .bind(diff_res.to_new_cores as i64)
        .bind(ctx.to_fid)
        .bind(ctx.season_id)
        .execute(&mut *tx)
        .await
        {
            return api_internal_err("受取勢力統計更新失敗", e);
        }
    } else {
        from_member_uids = match collect_faction_member_uids_ex(&mut *tx, ctx.from_fid).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
        if let Err(e) = sqlx::query(
            "UPDATE factions SET territory_count = ?, core_count = ? WHERE id = ? AND season_id = ?",
        )
        .bind(diff_res.from_remaining_territory as i64)
        .bind(diff_res.from_remaining_cores as i64)
        .bind(ctx.from_fid)
        .bind(ctx.season_id)
        .execute(&mut *tx)
        .await
        {
            return api_internal_err("割譲元勢力統計更新失敗", e);
        }
        if let Err(e) = sqlx::query(
            "UPDATE factions SET territory_count = ?, core_count = ?, ever_had_territory = 1 WHERE id = ? AND season_id = ?",
        )
        .bind(diff_res.to_new_territory as i64)
        .bind(diff_res.to_new_cores as i64)
        .bind(ctx.to_fid)
        .bind(ctx.season_id)
        .execute(&mut *tx)
        .await
        {
            return api_internal_err("受取勢力統計更新失敗", e);
        }
    }

    let count_desc = format_cession_cells(diff_res.ceded_cell_count);
    let cession_payload = serde_json::json!({
        "from_faction_id": ctx.from_fid,
        "to_faction_id": ctx.to_fid,
        "cell_count": diff_res.ceded_cell_count,
        "core_count": diff_res.ceded_core_count,
        "is_annexation": is_annexation,
    });
    if let Err(e) = crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
        &mut *tx,
        ctx.season_id,
        i64::from(state.current_tick_number()),
        "cession",
        Some(ctx.from_fid),
        Some(ctx.to_fid),
        &cession_payload,
        &crate::db::now_rfc3339(),
    )
    .await
    {
        return api_internal_err("タイムラプス割譲イベント記録失敗", e);
    }
    let point_unit = state.current_point_unit();
    let debt_note = if is_annexation && transferred_points < 0 {
        format!("・負債 {}{point_unit} を継承", transferred_points)
    } else {
        String::new()
    };
    let acc_summary = if ctx.is_request {
        if is_annexation {
            format!(
                "「{}」の併合要求を承認（{} / 移籍{}人{debt_note}）",
                ctx.to_faction_name,
                count_desc.trim(),
                transferred_member_uids.len()
            )
        } else {
            format!(
                "「{}」の割譲要求を承認（{}）",
                ctx.to_faction_name,
                count_desc.trim()
            )
        }
    } else if is_annexation {
        format!(
            "「{}」を併合承認（{} / 移籍{}人{debt_note}）",
            ctx.from_faction_name,
            count_desc.trim(),
            transferred_member_uids.len()
        )
    } else {
        format!(
            "「{}」からの割譲承認（{}）",
            ctx.from_faction_name,
            count_desc.trim()
        )
    };
    let hl_json = serialize_highlight_spans(&diff_res.ceded_spans);
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(
            ctx.season_id,
            ctx.uid,
            &ctx.username,
            ctx.op_fid,
            "diplomacy",
            &acc_summary,
        )
        .with_target(ctx.initiator_fid)
        .with_cells(hl_json.as_deref()),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    // 部分割譲承認により同一マスを含んでいた他勢力向け割譲提案・要求の対象領土がすべて失われた場合は自動解消する
    let has_other_cessions = if !is_annexation && !diff_res.ceded_coords.is_empty() {
        match has_pending_cessions(&mut *tx, ctx.season_id, Some(ctx.from_fid)).await {
            Ok(v) => v,
            Err(e) => return api_internal_err("重複割譲提案の確認失敗", e),
        }
    } else {
        false
    };
    let auto_cancelled_cessions = if has_other_cessions {
        match crate::api::invalidate_transferred_cessions(
            &mut tx, ctx.season_id, &state, from_u16, &diff_res.ceded_coords,
            diff_res.from_remaining_territory == 0,
        )
        .await
        {
            Ok(list) => list,
            Err(e) => return api_internal_err("重複割譲提案の自動解消失敗", e),
        }
    } else {
        Vec::new()
    };

    let mut all_party_uids: Vec<i64> = ctx
        .to_member_uids
        .iter()
        .copied()
        .chain(if is_annexation {
            transferred_member_uids.iter().copied()
        } else {
            from_member_uids.iter().copied()
        })
        .collect();
    all_party_uids.sort_unstable();
    all_party_uids.dedup();
    let push_party_uids: Vec<i64> = all_party_uids
        .iter()
        .copied()
        .filter(|&id| id != ctx.uid)
        .collect();

    let (notif_title, acc_msg) = if is_annexation {
        (
            "併合成立",
            format!(
                "「{}」が「{}」の領土（{}）を割譲により併合し、メンバー {} 人が移籍しました{}",
                ctx.to_faction_name,
                ctx.from_faction_name,
                count_desc,
                transferred_member_uids.len(),
                if transferred_points < 0 {
                    format!("（負債 {}{point_unit} を継承）", transferred_points)
                } else {
                    String::new()
                }
            ),
        )
    } else {
        (
            "領土割譲成立",
            format!(
                "「{}」から「{}」へ領土 {}が割譲されました",
                ctx.from_faction_name, ctx.to_faction_name, count_desc
            ),
        )
    };

    let mut pending_notifs = AppState::build_bulk_user_notifications(
        &all_party_uids,
        "cession",
        notif_title,
        &acc_msg,
        None,
        None,
        Some(ctx.uid),
    );
    for item in &auto_cancelled_cessions {
        item.append_notifications(&mut pending_notifs);
    }
    if !pending_notifs.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut tx,
            ctx.season_id,
            &pending_notifs,
        )
        .await
        {
            return api_internal_err("割譲成立通知履歴保存失敗", e);
        }
    }

    // 併合による所属変更と盤面上の塗り記録の消去を同じ世代として公開する。
    let rankings_guard = is_annexation.then(|| state.begin_player_rankings_mutation());
    if let Err(resp) = ctx.commit_resolution(&state, &saved_cids, tx).await {
        return resp;
    }
    #[cfg(test)]
    if is_annexation {
        let hook = state.annexation_committed_hook.lock().take();
        if let Some((committed, resume)) = hook {
            committed.notify_one();
            resume.notified().await;
        }
    }

    // コミット成功後にインメモリ盤面とキャッシュを更新し全クライアントへブロードキャストする
    let start_ver = apply_cleared_faction_board_with_painters_in_memory(
        state,
        &diff_res.diffs,
        &saved_cids,
        &painter_diffs,
        &saved_painter_cids,
    );
    if cession_supply_sync_plan.is_some() || !cleared_encirclement_indices.is_empty() {
        let mut board = state.board.write();
        if let Some(ref sync_plan) = cession_supply_sync_plan {
            board.apply_supply_tick_sync_in_place(sync_plan);
        }
        if !cleared_encirclement_indices.is_empty() {
            board.remove_encirclement_cleared_cells(&cleared_encirclement_indices);
        }
    }
    if let Some(guard) = rankings_guard {
        drop(guard); // キャッシュを無効化してから更新中フラグを解除
    } else {
        state.invalidate_factions_cache();
    }
    if is_annexation {
        state.clear_faction_cooldowns(ctx.from_fid);
    } else {
        state
            .cession_accept_cooldown
            .insert((ctx.from_fid, ctx.to_fid), std::time::Instant::now());
        state
            .cession_reject_cooldown
            .remove(&(ctx.initiator_fid, ctx.responder_fid, ctx.is_request));
        state
            .cession_cancel_cooldown
            .remove(&(ctx.initiator_fid, ctx.responder_fid, ctx.is_request));
    }

    if !cleared_applicant_uids.is_empty() {
        state.send_event_to_users(
            &cleared_applicant_uids,
            encode_event_json(METADATA_RESYNC_EVENT_JSON),
        );
    }

    broadcast_cleared_faction_board(state, &diff_res.diffs, start_ver);

    let _save = state.begin_notification_save();
    let accept_event = serde_json::json!({
        "type": "cession_accepted",
        "proposal_id": ctx.proposal_id,
        "from_faction_id": ctx.from_fid,
        "to_faction_id": ctx.to_fid,
        "from_faction_name": ctx.from_faction_name,
        "to_faction_name": ctx.to_faction_name,
        "direction": ctx.direction,
        "mode": ctx.mode,
        "is_annexation": is_annexation,
        "ceded_cells": diff_res.ceded_cell_count,
        "ceded_cores": diff_res.ceded_core_count,
        "transferred_members": transferred_member_uids.len(),
        "transferred_member_uids": transferred_member_uids,
        "actor_user_id": ctx.uid,
    });
    state.broadcast_event_frame(encode_event_json(&accept_event.to_string()));
    // 負債継承など非公開情報を含む成立通知は当事者のみへ DB 履歴と同一本文で個別送信する
    if !push_party_uids.is_empty() {
        let party_notice = serde_json::json!({
            "type": "cession_accepted_notice",
            "proposal_id": ctx.proposal_id,
            "title": notif_title,
            "message": acc_msg,
        });
        state.send_event_to_users(
            &push_party_uids,
            encode_event_json(&party_notice.to_string()),
        );
    }
    if changed_groups.0 {
        state.invalidate_encirclement_cache();
        state.broadcast_event_frame(encode_event_json(r#"{"type":"alliance_changed"}"#));
    }
    if changed_groups.1 {
        state.broadcast_event_frame(encode_event_json(r#"{"type":"campaign_changed"}"#));
    }
    state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));

    if !push_party_uids.is_empty() {
        state.enqueue_push_to_users(
            &push_party_uids,
            notif_title,
            acc_msg,
            "cession",
            format!("ces-acc-{}", ctx.proposal_id),
        );
    }
    super::dispatch_auto_cancelled_cessions_live(state, &auto_cancelled_cessions);
    drop(action_guard);

    Json(serde_json::json!({
        "ok": true,
        "accepted": true,
        "is_annexation": is_annexation,
        "ceded_cells": diff_res.ceded_cell_count,
        "ceded_cores": diff_res.ceded_core_count,
        "transferred_members": transferred_member_uids.len(),
        "transferred_points": transferred_points,
    }))
    .into_response()
}

pub async fn respond_cession(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
    Json(payload): Json<CessionRespondPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    crate::api::run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        if let Err(r) = ensure_active_phase(state.current_phase(), "領土割譲に応答") {
            return r;
        }

        let season_id = state.current_season_id();

        let UserFactionRole {
            username,
            faction_id: op_fid,
            leader_user_id: leader_opt,
            is_leader,
            is_vice_leader,
        } = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
            Ok(role) => role,
            Err(resp) => return resp,
        };
        if !super::matches_cession_owner(&headers, op_fid) {
            return api_err(StatusCode::CONFLICT, "セッションまたは所属勢力が変わりました。再確認してください");
        }
        if op_fid <= 0 || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
            return api_err(
                StatusCode::FORBIDDEN,
                "割譲提案・要求への応答には勢力主または副主権限が必要です",
            );
        }

        let prop = match sqlx::query(
            r#"
            SELECT from_faction_id, to_faction_id, direction, mode, target_spans, agreed_debt_floor
            FROM cession_proposals
            WHERE id = ? AND season_id = ?
            "#,
        )
        .bind(proposal_id)
        .bind(season_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(Some(r)) => r,
            Ok(None) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
            Err(e) => return api_internal_err("割譲提案取得失敗", e),
        };

        let from_fid: i64 = prop.get("from_faction_id");
        let to_fid: i64 = prop.get("to_faction_id");
        let direction: String = prop.get("direction");
        let is_request = is_request_direction(&direction);
        let (initiator_fid, responder_fid) = initiator_and_responder(&direction, from_fid, to_fid);
        let mode: String = prop.get("mode");
        let target_spans_raw: String = prop.get("target_spans");
        let agreed_debt_floor: Option<i64> = prop.get("agreed_debt_floor");
        if responder_fid != op_fid {
            return api_err(
                StatusCode::FORBIDDEN,
                if is_request {
                    "自勢力宛ての割譲要求ではありません"
                } else {
                    "自勢力宛ての割譲提案ではありません"
                },
            );
        }
        if is_request && mode == "all" && payload.accept && !is_leader {
            return api_err(
                StatusCode::FORBIDDEN,
                "全領土の割譲（併合）要求を承認できるのは勢力主のみです",
            );
        }
        // 409 競合応答の連打による action_mutex 占有・盤面走査 DoS を防ぐため、評価レート制限を適用する
        if !state
            .cession_eval_limiter
            .check_and_consume(&op_fid.to_string())
        {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                "短時間に割譲応答を連続送信しすぎています。しばらく待ってから再試行してください",
            );
        }

        let (from_faction_name, to_faction_name) =
            match collect_faction_names_pair_ex(&state.pool, season_id, from_fid, to_fid).await {
                Ok(names) => names,
                Err(resp) => return resp,
            };
        let responder_member_uids =
            match collect_faction_member_uids_ex(&state.pool, responder_fid).await {
                Ok(uids) => uids,
                Err(resp) => return resp,
            };
        let to_member_uids = if responder_fid == to_fid {
            responder_member_uids.clone()
        } else {
            match collect_faction_member_uids_ex(&state.pool, to_fid).await {
                Ok(uids) => uids,
                Err(resp) => return resp,
            }
        };

        let ctx = CessionRespondContext {
            season_id,
            proposal_id,
            uid,
            headers,
            username,
            op_fid,
            from_fid,
            to_fid,
            initiator_fid,
            responder_fid,
            direction,
            is_request,
            mode,
            target_spans_raw,
            from_faction_name,
            to_faction_name,
            agreed_debt_floor,
            responder_member_uids,
            to_member_uids,
        };

        if !payload.accept {
            handle_reject_cession(&state, action_guard, ctx, payload.expire_if_empty).await
        } else {
            handle_accept_cession(
                &state,
                action_guard,
                ctx,
                payload.confirmation_token,
                payload.accepted_debt_floor,
            )
            .await
        }
    })
    .await
}

use super::super::*;
use super::{initiator_and_responder, is_request_direction, parse_stored_spans};
use crate::db::{insert_player_log, PlayerLogInput};

pub async fn get_cession_proposal(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let version = FactionReadVersion::capture(&state);
    let season_id = version.season_id;
    let (uid, mut tx) = match faction_read_session(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let caller_fid: i64 = match sqlx::query_scalar::<_, i64>(
        r#"
        SELECT COALESCE(f.id, 0)
        FROM users u
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        WHERE u.id = ?
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(fid)) => fid,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("ユーザー勢力確認失敗", e),
    };
    let prop = match sqlx::query(
        r#"
        SELECT id, from_faction_id, to_faction_id, direction, mode, target_spans, cell_count, core_count, created_at, agreed_debt_floor
        FROM cession_proposals
        WHERE id = ? AND season_id = ?
        "#,
    )
    .bind(proposal_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
        Err(e) => return api_internal_err("割譲提案取得失敗", e),
    };

    let from_fid: i64 = prop.get("from_faction_id");
    let to_fid: i64 = prop.get("to_faction_id");
    if caller_fid <= 0 || (caller_fid != from_fid && caller_fid != to_fid) {
        return api_err(
            StatusCode::FORBIDDEN,
            "この割譲提案・要求を閲覧する権限がありません",
        );
    }
    let direction: String = prop.get("direction");
    let mode: String = prop.get("mode");
    let target_spans_raw: String = prop.get("target_spans");
    let proposed_cell_count: i64 = prop.get("cell_count");
    let proposed_core_count: i64 = prop.get("core_count");
    let created_at: String = prop.get("created_at");
    let agreed_debt_floor: Option<i64> = prop.get("agreed_debt_floor");

    let from_u16 = match validate_faction_id_u16(from_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let to_u16 = match validate_faction_id_u16(to_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };

    let member_count = match super::member_count(&mut *tx, from_fid).await {
        Ok(cnt) => cnt,
        Err(e) => return api_internal_err("割譲元勢力メンバー数取得失敗", e),
    };

    let to_member_count = if mode == "all" {
        match super::member_count(&mut *tx, to_fid).await {
            Ok(cnt) => Some(cnt),
            Err(e) => return api_internal_err("受取勢力メンバー数取得失敗", e),
        }
    } else {
        None
    };

    let from_points: Option<i64> = if mode == "all" {
        match sqlx::query_scalar::<_, i64>(
            "SELECT points FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(from_fid)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(pts) => Some(pts.unwrap_or(0)),
            Err(e) => return api_internal_err("割譲元勢力ポイント取得失敗", e),
        }
    } else {
        None
    };

    if let Err(e) = tx.commit().await {
        return api_internal_err("読み取り終了失敗", e);
    }

    let parsed_spans = if mode == "all" {
        Vec::new()
    } else {
        parse_stored_spans(&target_spans_raw)
    };
    let Ok(diag_permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "盤面評価処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let board_lock = Arc::clone(&state.board);
    let mode_for_eval = mode.clone();
    let absorbed_debt = if mode_for_eval == "all" {
        from_points.unwrap_or(0).min(0)
    } else {
        0
    };
    let (eval, not_adjacent_to_target, confirmation_token) = match tokio::task::spawn_blocking(move || {
        let _diag_permit = diag_permit;
        let board = board_lock.read();
        let eval = board.evaluate_cession_proposal(from_u16, &mode_for_eval, &parsed_spans);
        let not_adj = eval.active_cell_count > 0
            && !board.is_spans_adjacent_to_faction(&eval.active_spans, to_u16);
        let token = super::confirmation_token(
            &eval.active_spans,
            eval.active_core_count,
            if mode_for_eval == "all" { member_count } else { 0 },
            absorbed_debt,
        );
        (eval, not_adj, token)
    })
    .await
    {
        Ok(res) => res,
        Err(e) => return api_internal_err("割譲詳細評価タスク失敗", e),
    };

    let would_lose_all_on_partial = mode == "partial"
        && eval.active_cell_count > 0
        && eval.active_cell_count >= eval.from_total_territory;
    let would_lose_all_cores_on_partial = mode == "partial"
        && eval.active_core_count >= eval.from_total_cores;

    if !version.unchanged(&state) {
        return api_err(StatusCode::CONFLICT, "盤面が更新されました。再取得してください");
    }
    Json(serde_json::json!({
        "id": proposal_id,
        "confirmation_token": confirmation_token,
        "from_faction_id": from_fid,
        "to_faction_id": to_fid,
        "direction": direction,
        "mode": mode,
        "proposed_cell_count": proposed_cell_count,
        "proposed_core_count": proposed_core_count,
        "active_spans": eval.active_spans,
        "lost_spans": eval.lost_spans,
        "active_cell_count": eval.active_cell_count,
        "active_core_count": eval.active_core_count,
        "lost_cell_count": eval.lost_cell_count,
        "from_total_territory": eval.from_total_territory,
        "from_total_cores": eval.from_total_cores,
        "member_count": member_count,
        "to_member_count": to_member_count,
        "from_points": from_points,
        "agreed_debt_floor": agreed_debt_floor,
        "faction_max_members": state.current_game_rules().faction_max_members,
        "would_lose_all_on_partial": would_lose_all_on_partial,
        "would_lose_all_cores_on_partial": would_lose_all_cores_on_partial,
        "not_adjacent_to_target": not_adjacent_to_target,
        "bbox": eval.bbox,
        "created_at": created_at,
    }))
    .into_response()
}

pub async fn cancel_cession(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    crate::api::run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        if let Err(r) = ensure_active_phase(state.current_phase(), "割譲提案・要求の取り下げ")
        {
            return r;
        }

        let season_id = state.current_season_id();

        let UserFactionRole {
            username,
            faction_id: op_fid,
            leader_user_id: _leader_opt,
            is_leader,
            is_vice_leader,
        } = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
            Ok(role) => role,
            Err(resp) => return resp,
        };
        if !super::matches_cession_owner(&headers, op_fid) {
            return api_err(StatusCode::CONFLICT, "セッションまたは所属勢力が変わりました。再確認してください");
        }

        let prop = match sqlx::query(
            "SELECT from_faction_id, to_faction_id, direction, mode, target_spans FROM cession_proposals WHERE id = ? AND season_id = ?",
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

        if op_fid <= 0 || op_fid != initiator_fid {
            return api_err(
                StatusCode::FORBIDDEN,
                if is_request {
                    "自勢力が送信した割譲要求ではありません"
                } else {
                    "自勢力が送信した割譲提案ではありません"
                },
            );
        }
        if mode == "all" && !is_request {
            if !is_leader {
                return api_err(
                    StatusCode::FORBIDDEN,
                    "全領土割譲（併合）提案の取り下げは勢力主のみ実行できます",
                );
            }
        } else if !is_leader && !is_vice_leader {
            return api_err(
                StatusCode::FORBIDDEN,
                if is_request {
                    "割譲要求の取り下げには勢力主または副主権限が必要です"
                } else {
                    "割譲提案の取り下げには勢力主または副主権限が必要です"
                },
            );
        }

        let (from_faction_name, to_faction_name) =
            match collect_faction_names_pair_ex(&state.pool, season_id, from_fid, to_fid).await {
                Ok(names) => names,
                Err(resp) => return resp,
            };
        let party_uids = match collect_two_factions_member_uids_ex(&state.pool, from_fid, to_fid).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
        let responder_member_uids = match collect_faction_member_uids_ex(&state.pool, responder_fid).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
        let from_u16 = match validate_faction_id_u16(from_fid) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let parsed_spans = if mode == "all" {
            Vec::new()
        } else {
            parse_stored_spans(&target_spans_raw)
        };
        let board_lock = Arc::clone(&state.board);
        let mode_for_eval = mode.clone();
        let should_set_cancel_cooldown = match tokio::task::spawn_blocking(move || {
            let board = board_lock.read();
            board.has_cession_territory(from_u16, &mode_for_eval, &parsed_spans)
        })
        .await
        {
            Ok(res) => res,
            Err(e) => return api_internal_err("割譲取り下げ評価タスク失敗", e),
        };

        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("割譲取り下げTX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "割譲提案・要求の取り下げ") {
            return r;
        }

        match sqlx::query("DELETE FROM cession_proposals WHERE id = ?")
            .bind(proposal_id)
            .execute(&mut *tx)
            .await
        {
            Ok(r) if r.rows_affected() == 1 => {}
            Ok(_) => return api_err(StatusCode::NOT_FOUND, "割譲提案・要求が見つかりません"),
            Err(e) => return api_internal_err("割譲提案削除失敗", e),
        }

        let summary = if is_request {
            if mode == "all" {
                format!("勢力「{}」への全領土割譲（併合）要求を取り下げた", from_faction_name)
            } else {
                format!("勢力「{}」への領土割譲要求を取り下げた", from_faction_name)
            }
        } else if mode == "all" {
            format!("勢力「{}」への全領土割譲（併合）提案を取り下げた", to_faction_name)
        } else {
            format!("勢力「{}」への領土割譲提案を取り下げた", to_faction_name)
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &username, initiator_fid, "diplomacy", &summary)
                .with_target(responder_fid)
                .with_visibility(LOG_VISIBILITY_DIPLOMACY_PARTIES),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }

        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx, season_id, "cession_offer", proposal_id, Some(&responder_member_uids),
        ).await {
            return api_internal_err("要対応通知の既読化失敗", e);
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("割譲取り下げTXコミット失敗", e);
        }

        if should_set_cancel_cooldown {
            state
                .cession_cancel_cooldown
                .insert((initiator_fid, responder_fid, is_request), std::time::Instant::now());
        }

        if !party_uids.is_empty() {
            let ev = serde_json::json!({
                "type": "cession_cancelled",
                "proposal_id": proposal_id,
                "from_faction_id": from_fid,
                "to_faction_id": to_fid,
                "from_faction_name": from_faction_name,
                "to_faction_name": to_faction_name,
                "direction": direction,
                "mode": mode,
                "actor_user_id": uid,
            });
            state.send_event_to_users(&party_uids, encode_event_json(&ev.to_string()));
        }
        if !party_uids.is_empty() {
            state.send_event_to_users(&party_uids, encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        }
        drop(action_guard);

        Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

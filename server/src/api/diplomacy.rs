use super::*;

// ============================================================
// 外交（戦争・停戦提案・停戦承認）API
// ============================================================

/// diplomacy_wars の1行から (侵略側ID, 防衛側ID) を解決する。
/// 未設定または faction_a / faction_b と不整合な場合は (None, None) を返す。
pub(crate) fn resolve_war_sides(
    faction_a: i64,
    faction_b: i64,
    attacker_faction_id: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    match attacker_faction_id {
        Some(att) if att == faction_a && faction_a != faction_b => {
            (Some(faction_a), Some(faction_b))
        }
        Some(att) if att == faction_b && faction_a != faction_b => {
            (Some(faction_b), Some(faction_a))
        }
        _ => (None, None),
    }
}

pub async fn get_diplomacy(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    const DIPLOMACY_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);
    let mut season_id = state.current_season_id();

    // 認証トークンがある場合は season_lifecycle_lock.read 配下で単一の読み取りTXを開始してセッションを照会し、
    // 認証済みなら確定シーズン・公開外交・本人向け招待・割譲提案をすべて同一スナップショットから取得する（本人情報は共有キャッシュに入れない）。
    // TX開始失敗(500)とセッション照会失敗(503)を区別する。
    let auth_tx_and_uid = if super::extract_token(&headers).is_some() {
        let lifecycle_guard = state.season_lifecycle_lock.read().await;
        let locked_season_id = state.current_season_id();
        let mut tx = match state.pool.begin().await {
            Ok(tx) => tx,
            Err(e) => return api_internal_err("外交一覧読み取りTX開始失敗", e),
        };
        let resolved_uid =
            match super::auth_api::resolve_optional_session_in_tx(&mut tx, &headers).await {
                Ok(uid) => uid,
                Err(r) => return r,
            };
        resolved_uid.map(|uid| (lifecycle_guard, locked_season_id, uid, tx))
    } else {
        None
    };

    let (
        public_data,
        resolved_uid,
        caller_fid,
        mut remaining_ticks,
        invites,
        requests,
        generation,
        cession_rows,
        mut prot_remaining_ticks,
        protectorate_proposals,
    ) =
        if let Some((_lifecycle_guard, locked_season_id, uid, mut tx)) = auth_tx_and_uid {
            season_id = locked_season_id;
            let map_generation = state.map_generation.load(Ordering::Acquire);
            let data = match load_diplomacy_public_in_tx(&mut tx, season_id, map_generation).await {
                Ok(d) => Arc::new(d),
                Err((msg, e)) => return api_internal_err(msg, e),
            };
            let (caller_fid, remaining_ticks, invites) =
                match super::alliances::caller_alliance_data(&mut *tx, season_id, uid).await {
                    Ok(d) => d,
                    Err(e) => return api_internal_err("ユーザー勢力と同盟情報の取得失敗", e),
                };
            let (prot_remaining_ticks, protectorate_proposals) =
                match super::protectorates::caller_protectorate_data(&mut tx, season_id, caller_fid).await {
                    Ok(d) => d,
                    Err(e) => return api_internal_err("保護国提案情報の取得失敗", e),
                };
            let generation = match state.current_entity_generation_in_executor(&mut *tx).await {
                Ok(g) => g,
                Err(e) => return api_internal_err("盤面世代の取得失敗", e),
            };
            let requests = match super::alliances::visible_requests(&mut tx, season_id, caller_fid).await {
                Ok(r) => r,
                Err(e) => return api_internal_err("同盟加盟申請の取得失敗", e),
            };
            let cession_rows = if caller_fid > 0 {
                match sqlx::query(
                    "SELECT id, from_faction_id, to_faction_id, direction, mode, cell_count, core_count, bbox_json, created_at FROM cession_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?) ORDER BY id DESC",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("割譲提案一覧取得失敗", e),
                }
            } else {
                Vec::new()
            };
            if let Err(e) = tx.commit().await {
                return api_internal_err("外交情報読み取り終了失敗", e);
            }
            (
                data,
                Some(uid),
                caller_fid,
                remaining_ticks,
                invites,
                requests,
                Some(generation),
                cession_rows,
                prot_remaining_ticks,
                protectorate_proposals,
            )
        } else {
            let data = if let Ok(cached) = state.read_diplomacy_cache(season_id, DIPLOMACY_CACHE_TTL) {
                cached
            } else {
                let _refresh_guard = state.diplomacy_refresh_lock.lock().await;
                season_id = state.current_season_id();
                let epoch_before = match state.read_diplomacy_cache(season_id, DIPLOMACY_CACHE_TTL) {
                    Ok(cached) => Err(cached),
                    Err(epoch) => Ok(epoch),
                };
                match epoch_before {
                    Err(cached) => cached,
                    Ok(epoch_before) => {
                        let map_generation = state.map_generation.load(Ordering::Acquire);
                        let mut read_tx = match state.pool.begin().await {
                            Ok(tx) => tx,
                            Err(e) => return api_internal_err("外交一覧読み取りTX開始失敗", e),
                        };
                        let data = match load_diplomacy_public_in_tx(&mut read_tx, season_id, map_generation).await {
                            Ok(d) => Arc::new(d),
                            Err((msg, e)) => return api_internal_err(msg, e),
                        };
                        drop(read_tx);
                        let _ = state.store_diplomacy_cache_if_fresh(
                            season_id,
                            epoch_before,
                            Arc::clone(&data),
                        );
                        data
                    }
                }
            };
            (data, None, 0, 0, Vec::new(), Vec::new(), None, Vec::new(), 0, Vec::new())
        };
    let rules = state.current_game_rules();
    if rules.alliance_rejoin_cooldown_ticks == 0 {
        remaining_ticks = 0;
    }
    if rules.protectorate_rejoin_cooldown_ticks == 0 {
        prot_remaining_ticks = 0;
    }
    let cession_proposals: Vec<_> = cession_rows
        .into_iter()
        .map(|r| {
            let bbox: Option<[u16; 4]> = r
                .try_get::<String, _>("bbox_json")
                .ok()
                .and_then(|raw| serde_json::from_str::<Option<[u16; 4]>>(&raw).ok())
                .flatten();
            serde_json::json!({
                "id": r.get::<i64, _>("id"),
                "from_faction_id": r.get::<i64, _>("from_faction_id"),
                "to_faction_id": r.get::<i64, _>("to_faction_id"),
                "direction": r.get::<String, _>("direction"),
                "mode": r.get::<String, _>("mode"),
                "cell_count": r.get::<i64, _>("cell_count"),
                "core_count": r.get::<i64, _>("core_count"),
                "bbox": bbox,
                "created_at": r.get::<String, _>("created_at"),
            })
        })
        .collect();

    Json(serde_json::json!({
        "viewer_user_id": resolved_uid,
        "viewer_faction_id": caller_fid,
        "season_id": public_data.season_id,
        "map_generation": public_data.map_generation,
        "clock_ticks": public_data.clock_ticks,
        "campaigns": &public_data.campaigns,
        "alliances": &public_data.alliances,
        "alliance_invites": invites,
        "alliance_requests": requests,
        "alliance_generation": generation,
        "alliance_max_members": rules.alliance_max_members,
        "alliance_rejoin_cooldown_ticks": rules.alliance_rejoin_cooldown_ticks,
        "alliance_rejoin_remaining_ticks": remaining_ticks,
        "protectorates": &public_data.protectorates,
        "protectorate_proposals": protectorate_proposals,
        "protectorate_ap_tribute_pct": rules.protectorate_ap_tribute_pct,
        "protectorate_max_subjects": rules.protectorate_max_subjects,
        "protectorate_suzerain_rank_limit": rules.protectorate_suzerain_rank_limit,
        "protectorate_rejoin_cooldown_ticks": rules.protectorate_rejoin_cooldown_ticks,
        "protectorate_rejoin_remaining_ticks": prot_remaining_ticks,
        "wars": &public_data.wars,
        "ceasefire_proposals": &public_data.ceasefire_proposals,
        "truces": &public_data.truces,
        "cession_proposals": cession_proposals,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct CeasefireProposePayload {
    pub target_faction_id: i64,
}

pub(super) async fn proposal_window(
    db: &mut sqlx::SqliteConnection, state: &AppState, season: i64, war: i64, sender: i64, recipient: i64,
) -> Result<(i64,i64), Response> {
    use crate::db::ceasefires::{deadlines, ProposalWindow};
    match deadlines(db, season, war, sender, recipient, state.current_game_rules()).await {
        Ok(ProposalWindow::Scheduled) => Err(api_err(StatusCode::CONFLICT, "すでに停戦発効待ちです")),
        Ok(ProposalWindow::Cooldown(ticks)) => Err(api_err(StatusCode::TOO_MANY_REQUESTS,
            format!("停戦提案の自動失効後、あと {ticks} Tick は再提案できません"))),
        Ok(ProposalWindow::Open { expiry, effective }) => Ok((expiry,effective)),
        Err(e) => Err(api_internal_err("停戦期限取得失敗", e)),
    }
}

pub async fn propose_ceasefire(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CeasefireProposePayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let target_fid = match validate_faction_id_u16(payload.target_faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };

    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("停戦提案TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    // トランザクション内で操作者の現シーズン所属・停戦権限を確認
    let UserFactionRole {
        username,
        faction_id: op_fid,
        leader_user_id: leader_opt,
        is_leader,
        is_vice_leader,
    } = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
        Ok(role) => role,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_confirmed_actor(&headers, uid, op_fid) {
        return r;
    }
    if op_fid <= 0 || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
        return api_err(StatusCode::FORBIDDEN, "停戦権限がありません");
    }

    let my_fid = match validate_faction_id_u16(op_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let (fa, fb) = war_pair(my_fid, target_fid);
    let at_war = match sqlx::query(
        "SELECT 1 FROM diplomacy_wars WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
    )
    .bind(season_id)
    .bind(fa)
    .bind(fb)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(opt) => opt.is_some(),
        Err(e) => return api_internal_err("戦争状態確認失敗", e),
    };
    match sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM war_joint j JOIN campaigns c ON c.id=j.war_id WHERE faction_a=? AND faction_b=? AND c.season_id=?)")
        .bind(fa).bind(fb).bind(season_id).fetch_one(&mut *tx).await {
        Ok(true)=>return api_err(StatusCode::CONFLICT,"同盟の一括停戦を利用してください"),
        Err(e)=>return api_internal_err("停戦範囲確認失敗",e),
        Ok(false)=>{}
    }
    if !at_war {
        return api_err(StatusCode::BAD_REQUEST, "指定勢力とは戦争状態ではありません");
    }
    if let Some(remain) = remaining_cooldown_secs(
        &state.ceasefire_reject_cooldown,
        &(op_fid, payload.target_faction_id),
        crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
    ) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "停戦提案が却下された直後のため、あと{}は再提案できません",
                format_cooldown_remaining(remain)
            ),
        );
    }
    if let Some(remain) = remaining_cooldown_secs(
        &state.ceasefire_cancel_cooldown,
        &(op_fid, payload.target_faction_id),
        crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
    ) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "停戦提案を取り下げた直後のため、あと{}は再提案できません",
                format_cooldown_remaining(remain)
            ),
        );
    }
    let cf_pair = normalized_faction_pair(op_fid, payload.target_faction_id);
    if let Some(remain) = remaining_cooldown_secs(
        &state.ceasefire_accept_cooldown,
        &cf_pair,
        crate::state::CEASEFIRE_ACCEPT_COOLDOWN_SECS,
    ) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "この勢力と停戦成立した直後のため、あと{}は停戦提案できません",
                format_cooldown_remaining(remain)
            ),
        );
    }

    let now = crate::db::now_rfc3339();
    let (expiry, effective) = match proposal_window(&mut tx, &state, season_id, 0, op_fid, payload.target_faction_id).await {
        Ok(times) => times,
        Err(r) => return r,
    };
    let insert_res = match sqlx::query(
        r#"
        INSERT OR IGNORE INTO ceasefire_proposals
        (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(op_fid)
    .bind(payload.target_faction_id)
    .bind(uid)
    .bind(&now)
    .bind(expiry)
    .bind(effective)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("停戦提案登録失敗", e),
    };
    if insert_res.rows_affected() == 0 {
        return api_err(StatusCode::CONFLICT, "既にこの勢力へ停戦を提案済みです");
    }

    let (from_faction_name, to_faction_name) =
        match collect_faction_names_pair_ex(&mut *tx, season_id, op_fid, payload.target_faction_id)
            .await
        {
            Ok(names) => names,
            Err(resp) => return resp,
        };
    let party_uids =
        match collect_two_factions_member_uids_ex(&mut *tx, op_fid, payload.target_faction_id).await
        {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
    let target_members = match factions::faction_member_roles(&mut tx, payload.target_faction_id).await {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("相手勢力メンバー取得失敗", e),
    };
    let target_member_uids: Vec<i64> = target_members.iter().map(|&(id, _)| id).collect();

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, op_fid, "diplomacy", &format!("勢力「{}」へ停戦を提案した", to_faction_name)).with_target(payload.target_faction_id),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    // 停戦提案通知を同一TX内で永続化し、WS配信後の即応答による幽霊未読通知レースを防ぐ
    if !target_member_uids.is_empty() {
        let prop_msg = format!("「{}」から停戦提案が届きました", from_faction_name);
        let prop_notifs: Vec<crate::db::NewUserNotification> = target_members
            .iter()
            .map(|&(member_uid, can_cf)| crate::db::NewUserNotification {
                user_id: member_uid,
                kind: "ceasefire".to_string(),
                title: "停戦提案".to_string(),
                message: prop_msg.clone(),
                action_kind: if can_cf {
                    Some("ceasefire_offer".to_string())
                } else {
                    None
                },
                action_target_id: if can_cf { Some(op_fid) } else { None },
                highlight_cells: None,
                is_read: false,
            })
            .collect();
        if let Err(e) =
            crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &prop_notifs).await
        {
            return api_internal_err("停戦提案通知保存失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("停戦提案TXコミット失敗", e);
    }
    state.invalidate_diplomacy_cache();

    if !party_uids.is_empty() {
        let event = serde_json::json!({
            "type": "ceasefire_proposed",
            "from_faction_id": op_fid,
            "to_faction_id": payload.target_faction_id,
            "from_faction_name": from_faction_name,
            "to_faction_name": to_faction_name,
            "actor_user_id": uid,
        });
        state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
    }
    if !target_member_uids.is_empty() {
        state.enqueue_push_to_users(
            &target_member_uids,
            "停戦提案",
            format!("「{}」から停戦提案が届いています", from_faction_name),
            "ceasefire",
            format!("cf-prop-{}-{}", op_fid, payload.target_faction_id),
        );
    }
    state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    drop(action_guard);

    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct CeasefireRespondPayload {
    pub accept: bool,
}

pub async fn respond_ceasefire(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
    Json(payload): Json<CeasefireRespondPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("停戦応答TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    // トランザクション内で操作者の現シーズン所属・停戦権限を再検証（TOCTOU 防止）
    let UserFactionRole {
        username,
        faction_id: op_fid,
        leader_user_id: leader_opt,
        is_leader,
        is_vice_leader,
    } = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
        Ok(role) => role,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_faction_update_actor(&headers, uid, op_fid) {
        return r;
    }
    if op_fid <= 0 || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
        return api_err(StatusCode::FORBIDDEN, "停戦権限がありません");
    }

    let prop = match sqlx::query(
        "SELECT from_faction_id, to_faction_id, effective_tick, effective_tick-ticks AS effective_in FROM ceasefire_proposals CROSS JOIN membership_clock WHERE ceasefire_proposals.id = ? AND season_id = ? AND expires_tick>ticks",
    )
    .bind(proposal_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "停戦提案が見つかりません"),
        Err(e) => return api_internal_err("停戦提案取得失敗", e),
    };

    let from_fid: i64 = prop.get("from_faction_id");
    let to_fid: i64 = prop.get("to_faction_id");
    if to_fid != op_fid {
        return api_err(StatusCode::FORBIDDEN, "自勢力宛ての停戦提案ではありません");
    }

    match sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
        .bind(proposal_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return api_err(StatusCode::NOT_FOUND, "停戦提案が見つかりません"),
        Err(e) => return api_internal_err("停戦提案削除失敗", e),
    }

    let accepted_pair = if payload.accept {
        let from_u16 = match validate_faction_id_u16(from_fid) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let to_u16 = match validate_faction_id_u16(to_fid) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let (fa, fb) = war_pair(from_u16, to_u16);
        let effective_tick: i64 = prop.get("effective_tick");
        match sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick)
            SELECT season_id,0,?,?,? FROM diplomacy_wars WHERE season_id=? AND faction_a=? AND faction_b=?")
            .bind(from_fid).bind(to_fid).bind(effective_tick).bind(season_id).bind(fa).bind(fb)
            .execute(&mut *tx).await {
            Ok(r) if r.rows_affected()==1 => {}
            Ok(_) => return api_err(StatusCode::CONFLICT,"戦争はすでに終了しています"),
            Err(e) => return api_internal_err("停戦予約失敗",e),
        }

        let reverse_deleted = match sqlx::query(
            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
        )
        .bind(season_id)
        .bind(to_fid)
        .bind(from_fid)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r.rows_affected(),
            Err(e) => return api_internal_err("逆方向停戦提案削除失敗", e),
        };

        Some((fa, fb, prop.get::<i64,_>("effective_in"), reverse_deleted > 0))
    } else {
        None
    };

    let (from_faction_name, to_faction_name) =
        match collect_faction_names_pair_ex(&mut *tx, season_id, from_fid, to_fid).await {
            Ok(names) => names,
            Err(resp) => return resp,
        };
    let party_uids = match collect_two_factions_member_uids_ex(&mut *tx, from_fid, to_fid).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };
    let to_member_uids = match collect_faction_member_uids_ex(&mut *tx, to_fid).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };
    let reverse_from_member_uids = if accepted_pair.is_some_and(|(_, _, _, has_rev)| has_rev) {
        match collect_faction_member_uids_ex(&mut *tx, from_fid).await {
            Ok(uids) => Some(uids),
            Err(resp) => return resp,
        }
    } else {
        None
    };

    let cf_log_summary = if let Some((_, _, remaining, _)) = accepted_pair {
        format!("勢力「{from_faction_name}」との停戦を承認した（発効まであと {remaining} Tick）")
    } else {
        format!("勢力「{}」からの停戦提案を却下した", from_faction_name)
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, op_fid, "diplomacy", &cf_log_summary).with_target(from_fid),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
        &mut tx, season_id, "ceasefire_offer", from_fid, Some(&to_member_uids),
    ).await {
        return api_internal_err("要対応通知の既読化失敗", e);
    }
    if let Some(from_uids) = &reverse_from_member_uids {
        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx, season_id, "ceasefire_offer", to_fid, Some(from_uids),
        ).await {
            return api_internal_err("相互停戦通知の既読化失敗", e);
        }
    }
    let push_party_uids: Vec<i64> = party_uids.iter().copied().filter(|&id| id != uid).collect();
    let acc_msg = accepted_pair.map(|(_, _, remaining, _)| {
        format!("「{from_faction_name}」と「{to_faction_name}」の停戦が決まりました。発効まであと {remaining} Tick は交戦が続きます。")
    });
    let rej_msg = if accepted_pair.is_none() && !party_uids.is_empty() {
        Some(format!(
            "「{}」が「{}」からの停戦提案を却下しました",
            to_faction_name, from_faction_name
        ))
    } else {
        None
    };
    let pending_notifs = if let Some(msg) = acc_msg.as_deref() {
        AppState::build_bulk_user_notifications(
            &party_uids,
            "ceasefire",
            "停戦予定",
            msg,
            None,
            None,
            Some(uid),
        )
    } else if let Some(msg) = rej_msg.as_deref() {
        AppState::build_bulk_user_notifications(
            &push_party_uids,
            "ceasefire",
            "停戦却下",
            msg,
            None,
            None,
            None,
        )
    } else {
        Vec::new()
    };
    if !pending_notifs.is_empty() {
        if let Err(e) =
            crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &pending_notifs).await
        {
            return api_internal_err("停戦通知履歴保存失敗", e);
        }
    }
    if let Err(e) = tx.commit().await {
        return api_internal_err("停戦応答TXコミット失敗", e);
    }
    state.invalidate_diplomacy_cache();

    let mut response = serde_json::json!({ "ok": true, "accepted": payload.accept });
    if let Some((fa, fb, remaining, _)) = accepted_pair {
        state.ceasefire_reject_cooldown.remove(&(from_fid, to_fid));
        state.ceasefire_reject_cooldown.remove(&(to_fid, from_fid));
        state.ceasefire_cancel_cooldown.remove(&(from_fid, to_fid));
        state.ceasefire_cancel_cooldown.remove(&(to_fid, from_fid));
        let event = serde_json::json!({
            "type": "ceasefire_scheduled",
            "faction_a": fa,
            "faction_b": fb,
            "from_faction_id": from_fid,
            "to_faction_id": to_fid,
            "from_faction_name": from_faction_name,
            "to_faction_name": to_faction_name,
            "effective_in": remaining,
            "actor_user_id": uid,
        });
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
        let msg = acc_msg.expect("accepted_pair is Some");
        // WS が届かない場合も承認者の手元の通知と保存済み履歴を照合できるようにする。
        response["notification_message"] = serde_json::json!(msg);
        state.enqueue_push_to_users(
            &push_party_uids,
            "停戦予定",
            msg,
            "ceasefire",
            format!("cf-acc-{}-{}", fa, fb),
        );
    } else {
        state
            .ceasefire_reject_cooldown
            .insert((from_fid, to_fid), std::time::Instant::now());
        if let Some(msg) = rej_msg {
            let event = serde_json::json!({
                "type": "ceasefire_rejected",
                "from_faction_id": from_fid,
                "to_faction_id": to_fid,
                "from_faction_name": from_faction_name,
                "to_faction_name": to_faction_name,
                "actor_user_id": uid,
            });
            state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
            state.enqueue_push_to_users(
                &push_party_uids,
                "停戦却下",
                msg,
                "ceasefire",
                format!("cf-rej-{}-{}", from_fid, to_fid),
            );
        }
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    }
    drop(action_guard);

    Json(response).into_response()
    })
    .await
}

pub async fn cancel_ceasefire(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("停戦提案取り下げTX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    // トランザクション内で操作者の現シーズン所属・停戦権限を再検証（TOCTOU 防止）
    let UserFactionRole {
        username,
        faction_id: op_fid,
        leader_user_id: leader_opt,
        is_leader,
        is_vice_leader,
    } = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
        Ok(role) => role,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_faction_update_actor(&headers, uid, op_fid) {
        return r;
    }
    if op_fid <= 0 || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
        return api_err(StatusCode::FORBIDDEN, "停戦権限がありません");
    }

    let prop = match sqlx::query(
        "SELECT from_faction_id, to_faction_id FROM ceasefire_proposals CROSS JOIN membership_clock WHERE ceasefire_proposals.id = ? AND season_id = ? AND expires_tick>ticks",
    )
    .bind(proposal_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "停戦提案が見つかりません"),
        Err(e) => return api_internal_err("停戦提案取得失敗", e),
    };

    let from_fid: i64 = prop.get("from_faction_id");
    let to_fid: i64 = prop.get("to_faction_id");
    if from_fid != op_fid {
        return api_err(StatusCode::FORBIDDEN, "自勢力が送信した停戦提案ではありません");
    }

    match sqlx::query("DELETE FROM ceasefire_proposals WHERE id = ?")
        .bind(proposal_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return api_err(StatusCode::NOT_FOUND, "停戦提案が見つかりません"),
        Err(e) => return api_internal_err("停戦提案削除失敗", e),
    }

    let (from_faction_name, to_faction_name) =
        match collect_faction_names_pair_ex(&mut *tx, season_id, from_fid, to_fid).await {
            Ok(names) => names,
            Err(resp) => return resp,
        };
    let party_uids = match collect_two_factions_member_uids_ex(&mut *tx, from_fid, to_fid).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };
    let to_member_uids = match collect_faction_member_uids_ex(&mut *tx, to_fid).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(
            season_id,
            uid,
            &username,
            op_fid,
            "diplomacy",
            &format!("勢力「{}」への停戦提案を取り下げた", to_faction_name),
        )
        .with_target(to_fid),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
        &mut tx, season_id, "ceasefire_offer", from_fid, Some(&to_member_uids),
    ).await {
        return api_internal_err("要対応通知の既読化失敗", e);
    }
    if let Err(e) = tx.commit().await {
        return api_internal_err("停戦提案取り下げTXコミット失敗", e);
    }
    state.invalidate_diplomacy_cache();
    state
        .ceasefire_cancel_cooldown
        .insert((from_fid, to_fid), std::time::Instant::now());

    if !party_uids.is_empty() {
        let event = serde_json::json!({
            "type": "ceasefire_cancelled",
            "proposal_id": proposal_id,
            "from_faction_id": from_fid,
            "to_faction_id": to_fid,
            "from_faction_name": from_faction_name,
            "to_faction_name": to_faction_name,
            "actor_user_id": uid,
        });
        state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
    }
    state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    drop(action_guard);

    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

async fn load_diplomacy_public_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    map_generation: u64,
) -> Result<crate::state::CachedDiplomacyPublic, (&'static str, sqlx::Error)> {
    let clock_ticks: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id = 1")
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| ("Tickカウンタ取得失敗", e))?;
    let war_rows = sqlx::query(
        "SELECT war_id, faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, started_at,
         (SELECT effective_tick-ticks FROM ceasefire_schedules s CROSS JOIN membership_clock
           WHERE s.season_id=w.season_id AND s.war_id=0 AND sender IN (w.faction_a,w.faction_b) AND recipient IN (w.faction_a,w.faction_b)) AS effective_in
         FROM diplomacy_wars w WHERE season_id = ? ORDER BY started_at DESC, faction_a ASC, faction_b ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("戦争状態一覧取得失敗", e))?;

    let wars: Vec<_> = war_rows
        .into_iter()
        .map(|r| {
            let fa = r.get::<i64, _>("faction_a");
            let fb = r.get::<i64, _>("faction_b");
            let raw_attacker: Option<i64> = r.try_get("attacker_faction_id").ok().flatten();
            let (attacker_faction_id, defender_faction_id) =
                resolve_war_sides(fa, fb, raw_attacker);
            let faction_a_captures =
                r.try_get::<i64, _>("faction_a_captures").unwrap_or(0).max(0);
            let faction_b_captures =
                r.try_get::<i64, _>("faction_b_captures").unwrap_or(0).max(0);
            serde_json::json!({
                "faction_a": fa,
                "faction_b": fb,
                "effective_in": r.get::<Option<i64>, _>("effective_in"),
                "war_id": r.get::<Option<i64>, _>("war_id"),
                "attacker_faction_id": attacker_faction_id,
                "defender_faction_id": defender_faction_id,
                "faction_a_captures": faction_a_captures,
                "faction_b_captures": faction_b_captures,
                "started_at": r.get::<String, _>("started_at"),
            })
        })
        .collect();

    let prop_rows = sqlx::query(
        "SELECT ceasefire_proposals.id, from_faction_id, to_faction_id, created_at, expires_tick-ticks AS expires_in, effective_tick-ticks AS effective_in FROM ceasefire_proposals CROSS JOIN membership_clock WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("停戦提案一覧取得失敗", e))?;

    let proposals: Vec<_> = prop_rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "id": r.get::<i64, _>("id"),
                "from_faction_id": r.get::<i64, _>("from_faction_id"),
                "to_faction_id": r.get::<i64, _>("to_faction_id"),
                "expires_in": r.get::<i64, _>("expires_in"),
                "effective_in": r.get::<i64, _>("effective_in"),
                "created_at": r.get::<String, _>("created_at"),
            })
        })
        .collect();

    let truce_rows = sqlx::query(
        "SELECT faction_a, faction_b, remaining_ticks, started_at FROM diplomacy_truces WHERE season_id = ? AND remaining_ticks > 0 ORDER BY faction_a ASC, faction_b ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("停戦期間一覧取得失敗", e))?;

    let truces: Vec<_> = truce_rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "faction_a": r.get::<i64, _>("faction_a"),
                "faction_b": r.get::<i64, _>("faction_b"),
                "remaining_ticks": r.get::<i64, _>("remaining_ticks"),
                "started_at": r.get::<String, _>("started_at"),
            })
        })
        .collect();

    let alliances = super::alliances::list(&mut **tx, season_id)
        .await
        .map_err(|e| ("同盟一覧取得失敗", e))?;
    let protectorates = super::protectorates::list_protectorates(&mut **tx, season_id)
        .await
        .map_err(|e| ("保護国一覧取得失敗", e))?;
    let campaigns = crate::db::wars::list(&mut **tx, season_id)
        .await
        .map_err(|e| ("参戦記録の取得失敗", e))?;

    Ok(crate::state::CachedDiplomacyPublic {
        campaigns,
        alliances,
        protectorates,
        season_id,
        map_generation,
        clock_ticks,
        cached_at: std::time::Instant::now(),
        wars,
        ceasefire_proposals: proposals,
        truces,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn load_diplomacy_public_in_tx_sees_single_consistent_snapshot() {
        let dir = std::env::temp_dir().join(format!(
            "seiryokuzu_diplomacy_snap_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("main.db");
        let pool = crate::db::init_db(&db_path).await.unwrap();
        let now = crate::db::now_rfc3339();
        for sql in [
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
             VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026')",
            "INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'AllyA', 1)",
            "INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 1, 1)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        {
            let mut db = pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, 1, 1, 2, &now).await.unwrap();
        }

        // 読み取りトランザクションを開始してスナップショットを固定する
        let mut read_tx = pool.begin().await.unwrap();
        let _: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&mut *read_tx)
            .await
            .unwrap();

        // 別接続で戦争終了・停戦期間開始・同盟解散を一括コミットする
        let mut write_tx = crate::db::begin_immediate(&pool).await.unwrap();
        sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1")
            .execute(&mut *write_tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 10, ?)")
            .bind(&now)
            .execute(&mut *write_tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM alliance_members WHERE season_id = 1")
            .execute(&mut *write_tx)
            .await
            .unwrap();
        write_tx.commit().await.unwrap();

        // 同一読み取りTXでは「戦争あり・停戦なし・同盟あり・戦役あり」の一貫した過去スナップショットが返る
        let snap_before = load_diplomacy_public_in_tx(&mut read_tx, 1, 0).await.unwrap();
        assert_eq!(snap_before.wars.len(), 1);
        assert_eq!(snap_before.truces.len(), 0);
        assert_eq!(snap_before.alliances.len(), 1);
        assert_eq!(snap_before.campaigns.len(), 1);
        drop(read_tx);

        // 新規読み取りTXでは「戦争なし・停戦あり・同盟なし・戦役なし」の最新スナップショットが返る
        let mut read_tx2 = pool.begin().await.unwrap();
        let snap_after = load_diplomacy_public_in_tx(&mut read_tx2, 1, 0).await.unwrap();
        assert_eq!(snap_after.wars.len(), 0);
        assert_eq!(snap_after.truces.len(), 1);
        assert_eq!(snap_after.alliances.len(), 0);
        assert_eq!(snap_after.campaigns.len(), 0);
        drop(read_tx2);

        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

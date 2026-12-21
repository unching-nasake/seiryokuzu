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
        caller_ceasefire_terms,
        caller_ceasefire_schedules,
        point_proposals,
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
            let (caller_ceasefire_terms, caller_ceasefire_schedules) = if caller_fid > 0 {
                let term_rows: Vec<(i64, String)> = match sqlx::query_as(
                    "SELECT id, terms_json FROM ceasefire_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("停戦提案条件一覧取得失敗", e),
                };
                let mut terms_map = std::collections::HashMap::with_capacity(term_rows.len());
                for (pid, raw) in term_rows {
                    match crate::db::ceasefire_terms::parse_terms_json_strict(&raw) {
                        Ok(parsed) if !parsed.is_empty() => {
                            let version = crate::db::ceasefire_terms::terms_version_token(&raw);
                            terms_map.insert(
                                pid,
                                (crate::db::ceasefire_terms::summarize_terms(&parsed), version),
                            );
                        }
                        Ok(_) => {}
                        Err(_) => {
                            let version = crate::db::ceasefire_terms::terms_version_token(&raw);
                            terms_map.insert(pid, (Vec::new(), version));
                        }
                    }
                }
                let sched_rows: Vec<(i64, i64, i64, String)> = match sqlx::query_as(
                    "SELECT sender, recipient, effective_tick - ticks AS effective_in, terms_json
                     FROM ceasefire_schedules CROSS JOIN membership_clock
                     WHERE season_id = ? AND war_id = 0 AND (sender = ? OR recipient = ?)",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("停戦予定条件一覧取得失敗", e),
                };
                let schedules: Vec<serde_json::Value> = sched_rows
                    .into_iter()
                    .map(|(sender, recipient, effective_in, raw)| {
                        let terms = match crate::db::ceasefire_terms::parse_terms_json_strict(&raw) {
                            Ok(parsed) => crate::db::ceasefire_terms::summarize_terms(&parsed),
                            Err(_) => Vec::new(),
                        };
                        serde_json::json!({
                            "sender": sender,
                            "recipient": recipient,
                            "effective_in": effective_in,
                            "terms": terms,
                        })
                    })
                    .collect();
                (terms_map, schedules)
            } else {
                (std::collections::HashMap::new(), Vec::new())
            };
            let point_proposals = if caller_fid > 0 {
                let pt_rows: Vec<(i64, i64, i64, i64, String, String, String)> = match sqlx::query_as(
                    "SELECT p.id, p.from_faction_id, p.to_faction_id, p.amount, p.created_at, f1.name, f2.name
                     FROM point_transfer_proposals p
                     JOIN factions f1 ON f1.id = p.from_faction_id AND f1.season_id = p.season_id
                     JOIN factions f2 ON f2.id = p.to_faction_id AND f2.season_id = p.season_id
                     WHERE p.season_id = ? AND (p.from_faction_id = ? OR p.to_faction_id = ?)
                     ORDER BY p.id DESC",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("ポイント要求一覧取得失敗", e),
                };
                pt_rows
                    .into_iter()
                    .map(|(id, from_id, to_id, amount, created_at, from_name, to_name)| {
                        serde_json::json!({
                            "id": id,
                            "from_faction_id": from_id,
                            "to_faction_id": to_id,
                            "from_faction_name": from_name,
                            "to_faction_name": to_name,
                            "amount": amount,
                            "created_at": created_at,
                        })
                    })
                    .collect()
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
                caller_ceasefire_terms,
                caller_ceasefire_schedules,
                point_proposals,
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
            (
                data,
                None,
                0,
                0,
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
                0,
                Vec::new(),
                std::collections::HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
        };
    let rules = state.current_game_rules();
    if rules.alliance_rejoin_cooldown_ticks == 0 {
        remaining_ticks = 0;
    }
    if rules.protectorate_rejoin_cooldown_ticks == 0 {
        prot_remaining_ticks = 0;
    }
    let ceasefire_proposals: Vec<_> = public_data
        .ceasefire_proposals
        .iter()
        .map(|entry| {
            let mut val = entry.clone();
            if let Some(id) = entry.get("id").and_then(|v| v.as_i64()) {
                if let Some((terms, version)) = caller_ceasefire_terms.get(&id) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("terms".to_string(), serde_json::json!(terms));
                        obj.insert("terms_version".to_string(), serde_json::json!(version));
                    }
                }
            }
            val
        })
        .collect();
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
        "protectorate_point_tribute_pct": rules.protectorate_point_tribute_pct,
        "protectorate_max_subjects": rules.protectorate_max_subjects,
        "protectorate_suzerain_rank_limit": rules.protectorate_suzerain_rank_limit,
        "protectorate_rejoin_cooldown_ticks": rules.protectorate_rejoin_cooldown_ticks,
        "protectorate_rejoin_remaining_ticks": prot_remaining_ticks,
        "wars": &public_data.wars,
        "ceasefire_proposals": ceasefire_proposals,
        "ceasefire_schedules": caller_ceasefire_schedules,
        "truces": &public_data.truces,
        "cession_proposals": cession_proposals,
        "point_proposals": point_proposals,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct CeasefireProposePayload {
    pub target_faction_id: i64,
    #[serde(default)]
    pub terms: Vec<crate::db::ceasefire_terms::CeasefireTermInput>,
    #[serde(default)]
    pub counter_proposal_id: Option<i64>,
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
    let raw_terms = payload.terms;
    let counter_proposal_id = payload.counter_proposal_id;

    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "外交操作") {
        return r;
    }

    let season_id = state.current_season_id();
    let is_counter = counter_proposal_id.is_some();

    // 事前読み取りチェックで権限・戦争状態・クールダウン・盤面条件を先に検証し、書き込みロック占有を防ぐ
    let pre_role = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
        Ok(role) => role,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_confirmed_actor(&headers, uid, pre_role.faction_id) {
        return r;
    }
    if pre_role.faction_id <= 0
        || pre_role.leader_user_id.is_none()
        || (!pre_role.is_leader && !pre_role.is_vice_leader)
    {
        return api_err(StatusCode::FORBIDDEN, "停戦権限がありません");
    }
    let op_fid = pre_role.faction_id;
    if let Err(r) = validate_faction_id_u16(op_fid) {
        return r;
    }
    if is_counter
        && !state
            .alliance_mutation_limiter
            .check_and_consume(&format!("cf_counter:{op_fid}"))
    {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "短時間に逆提案を連続送信しすぎています。しばらく待ってから再試行してください",
        );
    }

    let (board_width, board_height) = {
        let b = state.board.read();
        (b.width, b.height)
    };
    let validated_inputs = if raw_terms.is_empty() {
        None
    } else {
        match crate::db::ceasefire_terms::validate_terms_structure(
            op_fid,
            payload.target_faction_id,
            &raw_terms,
            board_width,
            board_height,
        ) {
            Ok(v) => Some(v),
            Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
        }
    };

    // 割譲条件が含まれる場合は書き込みトランザクション前に盤面評価を完了させる
    let evaluated_cessions: Vec<crate::db::ceasefire_terms::CeasefireTerm> =
        if let Some(ref inputs) = validated_inputs {
            if !inputs.cessions.is_empty() {
                let Ok(permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "盤面評価処理が混雑しています。少し待ってから再試行してください",
                    );
                };
                let cessions_owned = inputs.cessions.clone();
                let eval_state = Arc::clone(&state);
                match tokio::task::spawn_blocking(
                    move || -> Result<Vec<_>, (StatusCode, serde_json::Value)> {
                        let _permit = permit;
                        let board = eval_state.board.read();
                        let mut out = Vec::with_capacity(cessions_owned.len());
                        let mut total_active_spans: usize = 0;
                        for (from_id, to_id, spans) in cessions_owned {
                            let from_u16 = u16::try_from(from_id).map_err(|_| {
                                (
                                    StatusCode::BAD_REQUEST,
                                    serde_json::json!({ "error": "割譲元勢力IDが不正です" }),
                                )
                            })?;
                            let to_u16 = u16::try_from(to_id).map_err(|_| {
                                (
                                    StatusCode::BAD_REQUEST,
                                    serde_json::json!({ "error": "受取勢力IDが不正です" }),
                                )
                            })?;
                            let res = crate::db::ceasefire_terms::evaluate_cession_term_on_board(
                                &board, from_u16, to_u16, &spans, false, false,
                            );
                            if let Some(reason) = res.block_reason {
                                return Err((
                                    StatusCode::BAD_REQUEST,
                                    serde_json::json!({ "error": reason }),
                                ));
                            }
                            // 送信直前の領土変化で指定範囲が縮んだ場合は黙って短縮保存せず差分を返して再確認を促す
                            if res.eval.lost_cell_count > 0 {
                                let requested_cell_count = res
                                    .eval
                                    .active_cell_count
                                    .saturating_add(res.eval.lost_cell_count);
                                return Err((
                                    StatusCode::CONFLICT,
                                    serde_json::json!({
                                        "error": format!(
                                            "送信直前の領土変化により割譲対象が変わりました（指定 {} マス → 有効 {} マス）。最新の範囲を確認して再送信してください",
                                            requested_cell_count,
                                            res.eval.active_cell_count
                                        ),
                                        "code": "cession_terms_changed",
                                        "diff": {
                                            "from_faction_id": from_id,
                                            "to_faction_id": to_id,
                                            "requested_cell_count": requested_cell_count,
                                            "active_cell_count": res.eval.active_cell_count,
                                            "lost_cell_count": res.eval.lost_cell_count,
                                            "active_core_count": res.eval.active_core_count,
                                            "active_spans": res.eval.active_spans,
                                            "bbox": res.eval.bbox,
                                        }
                                    }),
                                ));
                            }
                            // 正規化・所有者分割後の両方向合計スパン上限を維持する
                            total_active_spans =
                                total_active_spans.saturating_add(res.eval.active_spans.len());
                            if total_active_spans > crate::board::MAX_CESSION_SPANS {
                                return Err((
                                    StatusCode::BAD_REQUEST,
                                    serde_json::json!({
                                        "error": format!(
                                            "停戦条件の割譲スパン数合計が上限（{}件）を超えています",
                                            crate::board::MAX_CESSION_SPANS
                                        )
                                    }),
                                ));
                            }
                            out.push(crate::db::ceasefire_terms::CeasefireTerm::Cession {
                                from_faction_id: from_id,
                                to_faction_id: to_id,
                                spans: res.eval.active_spans,
                                cell_count: res.eval.active_cell_count,
                                core_count: res.eval.active_core_count,
                                bbox: res.eval.bbox,
                            });
                        }
                        Ok(out)
                    },
                )
                .await
                {
                    Ok(Ok(terms)) => terms,
                    Ok(Err((status, body))) => return (status, Json(body)).into_response(),
                    Err(e) => return api_internal_err("停戦割譲条件評価タスク失敗", e),
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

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

    // トランザクション内で操作者の現シーズン所属・停戦権限を再確認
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
    if !is_counter {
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
    let current_tick: i64 = match sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1")
        .fetch_one(&mut *tx)
        .await
    {
        Ok(t) => t,
        Err(e) => return api_internal_err("Tickカウンタ取得失敗", e),
    };
    let ticks_until_effective = (effective - current_tick).max(0);

    // 保護国解除・保護国化条件をトランザクション内で最新 DB に対して検証し、保護国名を確定する
    let mut final_terms = evaluated_cessions;
    if let Some(ref inputs) = validated_inputs {
        let mut released_pairs = std::collections::HashSet::new();
        if !inputs.releases.is_empty() {
            match crate::db::ceasefire_terms::validate_release_terms_in_db(
                &mut tx,
                season_id,
                &inputs.releases,
            )
            .await
            {
                Ok(validated_releases) => {
                    for (suz, prot, name) in validated_releases {
                        released_pairs.insert((suz, prot));
                        final_terms.push(
                            crate::db::ceasefire_terms::CeasefireTerm::ReleaseProtectorate {
                                suzerain_faction_id: suz,
                                protectorate_faction_id: prot,
                                protectorate_name: Some(name),
                            },
                        );
                    }
                }
                Err(Ok(msg)) => return api_err(StatusCode::CONFLICT, msg),
                Err(Err(e)) => return api_internal_err("保護国解除条件確認失敗", e),
            }
        }
        if let Some((suz, prot)) = inputs.protectorate {
            let rules = state.current_game_rules();
            let max_subjects = rules.protectorate_max_subjects;
            let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;
            match crate::db::ceasefire_terms::validate_protectorate_term_in_db(
                &mut tx,
                season_id,
                suz,
                prot,
                &released_pairs,
                max_subjects,
                suzerain_rank_limit,
                ticks_until_effective,
            )
            .await
            {
                Ok(()) => {
                    let conn_res = {
                        let board = state.board.read();
                        let overrides =
                            crate::db::ceasefire_terms::build_cession_overrides_from_terms(
                                &board,
                                &final_terms,
                            );
                        crate::db::ceasefire_terms::check_protectorate_connectivity_with_overrides(
                            &board, suz, prot, &overrides,
                        )
                    };
                    if let Err(msg) = conn_res {
                        return api_err(StatusCode::CONFLICT, msg);
                    }
                    final_terms.push(crate::db::ceasefire_terms::CeasefireTerm::Protectorate {
                        suzerain_faction_id: suz,
                        protectorate_faction_id: prot,
                    });
                }
                Err(Ok(msg)) => return api_err(StatusCode::CONFLICT, msg),
                Err(Err(e)) => return api_internal_err("保護国化条件確認失敗", e),
            }
        }
        if let Some((from_id, to_id, amount)) = inputs.point_transfer {
            final_terms.push(crate::db::ceasefire_terms::CeasefireTerm::PointTransfer {
                from_faction_id: from_id,
                to_faction_id: to_id,
                amount,
            });
        }
    }

    let terms_json = match crate::db::ceasefire_terms::serialize_terms(&final_terms) {
        Ok(s) => s,
        Err(e) => return api_internal_err("停戦条件シリアライズ失敗", e),
    };
    let has_terms = !final_terms.is_empty();

    let replaced_proposal_id = if let Some(counter_id) = counter_proposal_id {
        let deleted = match sqlx::query(
            "DELETE FROM ceasefire_proposals
             WHERE id = ? AND season_id = ? AND from_faction_id = ? AND to_faction_id = ?
               AND expires_tick > ?",
        )
        .bind(counter_id)
        .bind(season_id)
        .bind(payload.target_faction_id)
        .bind(op_fid)
        .bind(current_tick)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r.rows_affected(),
            Err(e) => return api_internal_err("逆提案対象の停戦提案削除失敗", e),
        };
        if deleted == 0 {
            return api_err(
                StatusCode::CONFLICT,
                "元の停戦提案はすでに取り消されたか失効しています",
            );
        }
        // 自勢力の既存送信案があれば置き換え、両方の旧案に紐づく要対応通知を新案作成前に既読化する
        let reverse_deleted = match sqlx::query(
            "DELETE FROM ceasefire_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ?",
        )
        .bind(season_id)
        .bind(op_fid)
        .bind(payload.target_faction_id)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r.rows_affected(),
            Err(e) => return api_internal_err("既存停戦提案の置換削除失敗", e),
        };
        let op_member_uids = match collect_faction_member_uids_ex(&mut *tx, op_fid).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx,
            season_id,
            "ceasefire_offer",
            payload.target_faction_id,
            Some(&op_member_uids),
        )
        .await
        {
            return api_internal_err("逆提案元の要対応通知既読化失敗", e);
        }
        if reverse_deleted > 0 {
            let target_uids =
                match collect_faction_member_uids_ex(&mut *tx, payload.target_faction_id).await {
                    Ok(uids) => uids,
                    Err(resp) => return resp,
                };
            if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
                &mut tx,
                season_id,
                "ceasefire_offer",
                op_fid,
                Some(&target_uids),
            )
            .await
            {
                return api_internal_err("置換前の送信済み停戦提案通知既読化失敗", e);
            }
        }
        Some(counter_id)
    } else {
        None
    };

    let insert_res = match sqlx::query(
        r#"
        INSERT OR IGNORE INTO ceasefire_proposals
        (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick, terms_json)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(op_fid)
    .bind(payload.target_faction_id)
    .bind(uid)
    .bind(&now)
    .bind(expiry)
    .bind(effective)
    .bind(&terms_json)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("停戦提案登録失敗", e),
    };
    if insert_res.rows_affected() == 0 {
        return api_err(StatusCode::CONFLICT, "既にこの勢力へ停戦を提案済みです");
    }
    let proposal_id = insert_res.last_insert_rowid();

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

    let mut name_map = std::collections::HashMap::new();
    name_map.insert(op_fid, from_faction_name.clone());
    name_map.insert(payload.target_faction_id, to_faction_name.clone());
    let terms_summary = if has_terms {
        crate::db::ceasefire_terms::format_terms_brief_with_unit(
            &final_terms,
            &name_map,
            &state.current_point_unit(),
        )
    } else {
        String::new()
    };

    // 公開ログには交渉条件の詳細や座標を漏らさず種別のみ記録する
    let public_log_text = if is_counter {
        if has_terms {
            format!("勢力「{}」へ条件を変更して停戦を逆提案した", to_faction_name)
        } else {
            format!("勢力「{}」へ無条件停戦を逆提案した", to_faction_name)
        }
    } else if has_terms {
        format!("勢力「{}」へ条件付き停戦を提案した", to_faction_name)
    } else {
        format!("勢力「{}」へ停戦を提案した", to_faction_name)
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, op_fid, "diplomacy", &public_log_text)
            .with_target(payload.target_faction_id),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    // 停戦提案通知を同一TX内で永続化し、WS配信後の即応答による幽霊未読通知レースを防ぐ
    if !target_member_uids.is_empty() {
        let notif_title = if is_counter {
            "停戦の逆提案"
        } else if has_terms {
            "条件付き停戦提案"
        } else {
            "停戦提案"
        };
        let prop_msg = if is_counter {
            if has_terms {
                format!("「{from_faction_name}」から停戦の逆提案が届きました（{terms_summary}）")
            } else {
                format!("「{from_faction_name}」から無条件停戦の逆提案が届きました")
            }
        } else if has_terms {
            format!("「{from_faction_name}」から条件付き停戦提案が届きました（{terms_summary}）")
        } else {
            format!("「{from_faction_name}」から停戦提案が届きました")
        };
        let prop_notifs: Vec<crate::db::NewUserNotification> = target_members
            .iter()
            .map(|&(member_uid, can_cf)| crate::db::NewUserNotification {
                user_id: member_uid,
                kind: "ceasefire".to_string(),
                title: notif_title.to_string(),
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
    if is_counter {
        state
            .ceasefire_reject_cooldown
            .remove(&(op_fid, payload.target_faction_id));
        state
            .ceasefire_reject_cooldown
            .remove(&(payload.target_faction_id, op_fid));
        state
            .ceasefire_cancel_cooldown
            .remove(&(op_fid, payload.target_faction_id));
        state
            .ceasefire_cancel_cooldown
            .remove(&(payload.target_faction_id, op_fid));
    }

    if !party_uids.is_empty() {
        let mut event = serde_json::json!({
            "type": "ceasefire_proposed",
            "id": proposal_id,
            "from_faction_id": op_fid,
            "to_faction_id": payload.target_faction_id,
            "from_faction_name": from_faction_name,
            "to_faction_name": to_faction_name,
            "has_terms": has_terms,
            "is_counter": is_counter,
            "actor_user_id": uid,
        });
        if has_terms {
            event["terms_summary"] = serde_json::json!(terms_summary);
        }
        if let Some(rep_id) = replaced_proposal_id {
            event["replaced_proposal_id"] = serde_json::json!(rep_id);
        }
        state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
    }
    if !target_member_uids.is_empty() {
        let push_title = if is_counter {
            "停戦の逆提案"
        } else if has_terms {
            "条件付き停戦提案"
        } else {
            "停戦提案"
        };
        let push_body = if is_counter {
            if has_terms {
                format!("「{from_faction_name}」から停戦の逆提案が届いています（{terms_summary}）")
            } else {
                format!("「{from_faction_name}」から無条件停戦の逆提案が届いています")
            }
        } else if has_terms {
            format!("「{from_faction_name}」から条件付き停戦提案が届いています（{terms_summary}）")
        } else {
            format!("「{from_faction_name}」から停戦提案が届いています")
        };
        state.enqueue_push_to_users(
            &target_member_uids,
            push_title,
            push_body,
            "ceasefire",
            format!("cf-prop-{}-{}", op_fid, payload.target_faction_id),
        );
    }
    state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    drop(action_guard);

    Json(serde_json::json!({ "ok": true, "id": proposal_id })).into_response()
    })
    .await
}

/// 賠償条件（`point_transfer`）の金額・方向を表示できるクライアントの最小表示対応版
pub const CEASEFIRE_TERMS_DISPLAY_VERSION_POINT_TRANSFER: u32 = 2;

/// 承認時に賠償条件を含む場合は、クライアントが賠償表示対応版であることを確認する。
/// `terms_version` は内容変更の照合のみのため、旧タブの未表示承認を防ぐために別軸で検証する。
fn ensure_ceasefire_terms_display_supported(
    parsed: &[crate::db::ceasefire_terms::CeasefireTerm],
    display_version: Option<u32>,
) -> Result<(), Response> {
    let has_point_transfer = parsed.iter().any(|t| {
        matches!(
            t,
            crate::db::ceasefire_terms::CeasefireTerm::PointTransfer { .. }
        )
    });
    if has_point_transfer
        && display_version.unwrap_or(0) < CEASEFIRE_TERMS_DISPLAY_VERSION_POINT_TRANSFER
    {
        return Err(api_err_with_code(
            StatusCode::CONFLICT,
            "client_upgrade_required",
            "賠償条件を表示できる最新版の画面に更新してから承認してください。ページを再読み込みしてください",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct CeasefireRespondPayload {
    pub accept: bool,
    #[serde(default)]
    pub expected_proposal_id: Option<i64>,
    #[serde(default)]
    pub expected_terms_version: Option<String>,
    #[serde(default)]
    pub terms_display_version: Option<u32>,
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
    // 承認時の条件検証は書き込みロック取得前に盤面評価を実行し、不成立なら提案を削除せず 409 を返す
    let pre_terms = if payload.accept {
        let pre_prop: Option<(i64, i64, String)> = match sqlx::query_as(
            "SELECT from_faction_id, to_faction_id, terms_json
             FROM ceasefire_proposals CROSS JOIN membership_clock
             WHERE ceasefire_proposals.id = ? AND season_id = ? AND expires_tick > ticks",
        )
        .bind(proposal_id)
        .bind(season_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("停戦提案事前確認失敗", e),
        };
        if let Some((_, _, ref terms_raw)) = pre_prop {
            let parsed = match crate::db::ceasefire_terms::parse_terms_json_strict(terms_raw) {
                Ok(t) => t,
                Err(reason) => return api_err(StatusCode::CONFLICT, reason),
            };
            if !parsed.is_empty() {
                if let Err(r) = ensure_ceasefire_terms_display_supported(
                    &parsed,
                    payload.terms_display_version,
                ) {
                    return r;
                }
                let expected_version = crate::db::ceasefire_terms::terms_version_token(terms_raw);
                if payload.expected_proposal_id != Some(proposal_id)
                    || payload.expected_terms_version.as_deref() != Some(expected_version.as_str())
                {
                    return api_err(
                        StatusCode::CONFLICT,
                        "停戦提案の確認情報が不足しているか、条件が更新されています。画面を更新して最新の条件を再確認してください",
                    );
                }
            }
            let has_cession = parsed
                .iter()
                .any(|t| matches!(t, crate::db::ceasefire_terms::CeasefireTerm::Cession { .. }));
            if has_cession {
                let Ok(permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "盤面評価処理が混雑しています。少し待ってから再試行してください",
                    );
                };
                let terms_for_eval = parsed.clone();
                let eval_state = Arc::clone(&state);
                match tokio::task::spawn_blocking(move || -> Result<(), String> {
                    let _permit = permit;
                    let board = eval_state.board.read();
                    for term in &terms_for_eval {
                        if let crate::db::ceasefire_terms::CeasefireTerm::Cession {
                            from_faction_id,
                            to_faction_id,
                            spans,
                            ..
                        } = term
                        {
                            let from_u16 = u16::try_from(*from_faction_id)
                                .map_err(|_| "割譲元勢力IDが不正です".to_string())?;
                            let to_u16 = u16::try_from(*to_faction_id)
                                .map_err(|_| "受取勢力IDが不正です".to_string())?;
                            let res = crate::db::ceasefire_terms::evaluate_cession_term_on_board(
                                &board, from_u16, to_u16, spans, false, false,
                            );
                            if let Some(reason) = res.block_reason {
                                return Err(reason);
                            }
                        }
                    }
                    Ok(())
                })
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(msg)) => return api_err(StatusCode::CONFLICT, msg),
                    Err(e) => return api_internal_err("停戦承認の割譲評価タスク失敗", e),
                }
            }
            Some(parsed)
        } else {
            None
        }
    } else {
        None
    };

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
        "SELECT from_faction_id, to_faction_id, effective_tick, effective_tick-ticks AS effective_in, terms_json FROM ceasefire_proposals CROSS JOIN membership_clock WHERE ceasefire_proposals.id = ? AND season_id = ? AND expires_tick>ticks",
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
    let terms_json: String = prop.get("terms_json");
    let parsed_terms = match crate::db::ceasefire_terms::parse_terms_json_strict(&terms_json) {
        Ok(t) => t,
        Err(reason) => {
            if payload.accept {
                return api_err(StatusCode::CONFLICT, reason);
            }
            // 却下時は未対応条件でも拒否して安全に提案を削除する
            Vec::new()
        }
    };
    let has_terms = !parsed_terms.is_empty();

    if payload.accept && has_terms {
        if let Err(r) = ensure_ceasefire_terms_display_supported(
            &parsed_terms,
            payload.terms_display_version,
        ) {
            return r;
        }
        let expected_version = crate::db::ceasefire_terms::terms_version_token(&terms_json);
        if payload.expected_proposal_id != Some(proposal_id)
            || payload.expected_terms_version.as_deref() != Some(expected_version.as_str())
        {
            return api_err(
                StatusCode::CONFLICT,
                "停戦提案の確認情報が不足しているか、条件が更新されています。画面を更新して最新の条件を再確認してください",
            );
        }
        // 事前評価から TX 開始の間に内容が変わっていれば安全のため再取得を促す
        if let Some(ref pre) = pre_terms {
            if pre != &parsed_terms {
                return api_err(
                    StatusCode::CONFLICT,
                    "停戦提案の内容が更新されました。最新の内容を確認してください",
                );
            }
        }
        let effective_in: i64 = prop.get("effective_in");
        let rules = state.current_game_rules();
        let max_subjects = rules.protectorate_max_subjects;
        let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;
        match crate::db::ceasefire_terms::validate_protectorate_terms_for_schedule(
            &mut tx,
            season_id,
            &parsed_terms,
            max_subjects,
            suzerain_rank_limit,
            effective_in.max(0),
        )
        .await
        {
            Ok(()) => {}
            Err(Ok(msg)) => return api_err(StatusCode::CONFLICT, msg),
            Err(Err(e)) => return api_internal_err("停戦条件のDB検証失敗", e),
        }
        for term in &parsed_terms {
            if let crate::db::ceasefire_terms::CeasefireTerm::Protectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } = term
            {
                let conn_res = {
                    let board = state.board.read();
                    let overrides =
                        crate::db::ceasefire_terms::build_cession_overrides_from_terms(
                            &board,
                            &parsed_terms,
                        );
                    crate::db::ceasefire_terms::check_protectorate_connectivity_with_overrides(
                        &board,
                        *suzerain_faction_id,
                        *protectorate_faction_id,
                        &overrides,
                    )
                };
                if let Err(msg) = conn_res {
                    return api_err(StatusCode::CONFLICT, msg);
                }
            }
        }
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
        match sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json)
            SELECT season_id,0,?,?,?,? FROM diplomacy_wars WHERE season_id=? AND faction_a=? AND faction_b=?")
            .bind(from_fid).bind(to_fid).bind(effective_tick).bind(&terms_json).bind(season_id).bind(fa).bind(fb)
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
        if has_terms {
            format!("「{from_faction_name}」と「{to_faction_name}」の条件付き停戦が決まりました。発効まであと {remaining} Tick は交戦が続き、発効時に条件を満たせない場合は不成立となります。")
        } else {
            format!("「{from_faction_name}」と「{to_faction_name}」の停戦が決まりました。発効まであと {remaining} Tick は交戦が続きます。")
        }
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
            "has_terms": has_terms,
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

/// 停戦提案または発効待ち停戦の詳細評価レスポンスを構築する共通ヘルパ
async fn build_ceasefire_detail_response(
    state: Arc<AppState>,
    season_id: i64,
    id: Option<i64>,
    from_fid: i64,
    to_fid: i64,
    expires_in: Option<i64>,
    effective_in: i64,
    created_at: Option<String>,
    terms_raw: String,
    is_scheduled: bool,
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
) -> Response {
    let (parsed_terms, parse_error) =
        match crate::db::ceasefire_terms::parse_terms_json_strict(&terms_raw) {
            Ok(t) => (t, None),
            Err(reason) => (Vec::new(), Some(reason)),
        };
    let rules = state.current_game_rules();
    let max_subjects = rules.protectorate_max_subjects;
    let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;

    // 保護国解除・保護国化のライブ可否を同一スナップショット TX 内で評価
    let mut released_pairs = std::collections::HashSet::new();
    let mut prot_details: Vec<(usize, crate::db::ceasefire_terms::CeasefireTermDetail)> = Vec::new();
    let mut cession_inputs: Vec<(usize, i64, i64, Vec<[u16; 3]>, u32, u32)> = Vec::new();

    for (idx, term) in parsed_terms.iter().enumerate() {
        match term {
            crate::db::ceasefire_terms::CeasefireTerm::Cession {
                from_faction_id,
                to_faction_id,
                spans,
                cell_count,
                core_count,
                ..
            } => {
                cession_inputs.push((
                    idx,
                    *from_faction_id,
                    *to_faction_id,
                    spans.clone(),
                    *cell_count,
                    *core_count,
                ));
            }
            crate::db::ceasefire_terms::CeasefireTerm::ReleaseProtectorate {
                suzerain_faction_id,
                protectorate_faction_id,
                protectorate_name,
            } => {
                let single = [(*suzerain_faction_id, *protectorate_faction_id)];
                let (fulfillable, block_reason, resolved_name) =
                    match crate::db::ceasefire_terms::validate_release_terms_in_db(
                        &mut tx,
                        season_id,
                        &single,
                    )
                    .await
                    {
                        Ok(rows) => {
                            released_pairs.insert((*suzerain_faction_id, *protectorate_faction_id));
                            (
                                true,
                                None,
                                rows.into_iter()
                                    .next()
                                    .map(|(_, _, n)| n)
                                    .or_else(|| protectorate_name.clone()),
                            )
                        }
                        Err(Ok(msg)) => {
                            // 発効待ち中に既に解除済みなら no-op 扱い（表示上は注記付き履行可）
                            if is_scheduled {
                                (true, Some("既に対象の保護関係は解除済みです".into()), protectorate_name.clone())
                            } else {
                                (false, Some(msg), protectorate_name.clone())
                            }
                        }
                        Err(Err(e)) => return api_internal_err("保護国解除条件の詳細検証失敗", e),
                    };
                prot_details.push((
                    idx,
                    crate::db::ceasefire_terms::CeasefireTermDetail::ReleaseProtectorate {
                        suzerain_faction_id: *suzerain_faction_id,
                        protectorate_faction_id: *protectorate_faction_id,
                        protectorate_name: resolved_name,
                        fulfillable,
                        block_reason,
                    },
                ));
            }
            crate::db::ceasefire_terms::CeasefireTerm::Protectorate { .. } => {}
            crate::db::ceasefire_terms::CeasefireTerm::PointTransfer {
                from_faction_id,
                to_faction_id,
                amount,
            } => {
                let current_points: i64 = match sqlx::query_scalar(
                    "SELECT points FROM factions WHERE season_id = ? AND id = ?",
                )
                .bind(season_id)
                .bind(from_faction_id)
                .fetch_optional(&mut *tx)
                .await
                {
                    Ok(Some(p)) => p,
                    Ok(None) => 0,
                    Err(e) => return api_internal_err("停戦ポイント残高確認失敗", e),
                };
                let fulfillable = current_points >= *amount;
                let block_reason = (!fulfillable).then(|| {
                    let unit = state.current_point_unit();
                    format!(
                        "現在の保有ポイントが不足しています（保有: {current_points}{unit} / 必要: {amount}{unit}）。発効時の産出後残高で最終判定されます"
                    )
                });
                prot_details.push((
                    idx,
                    crate::db::ceasefire_terms::CeasefireTermDetail::PointTransfer {
                        from_faction_id: *from_faction_id,
                        to_faction_id: *to_faction_id,
                        amount: *amount,
                        current_points,
                        fulfillable,
                        block_reason,
                    },
                ));
            }
        }
    }
    for (idx, term) in parsed_terms.iter().enumerate() {
        if let crate::db::ceasefire_terms::CeasefireTerm::Protectorate {
            suzerain_faction_id,
            protectorate_faction_id,
        } = term
        {
            let already_formed: bool = match sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id = ?1 AND suzerain_faction_id = ?2 AND protectorate_faction_id = ?3)",
            )
            .bind(season_id)
            .bind(suzerain_faction_id)
            .bind(protectorate_faction_id)
            .fetch_one(&mut *tx)
            .await
            {
                Ok(v) => v,
                Err(e) => return api_internal_err("既存保護国関係確認失敗", e),
            };
            let (fulfillable, block_reason) = if is_scheduled && already_formed {
                (true, Some("既に保護国関係が成立済みです".into()))
            } else {
                match crate::db::ceasefire_terms::validate_protectorate_term_in_db(
                    &mut tx,
                    season_id,
                    *suzerain_faction_id,
                    *protectorate_faction_id,
                    &released_pairs,
                    max_subjects,
                    suzerain_rank_limit,
                    effective_in.max(0),
                )
                .await
                {
                    Ok(()) => {
                        let conn_res = {
                            let board = state.board.read();
                            let overrides =
                                crate::db::ceasefire_terms::build_cession_overrides_from_terms(
                                    &board,
                                    &parsed_terms,
                                );
                            crate::db::ceasefire_terms::check_protectorate_connectivity_with_overrides(
                                &board,
                                *suzerain_faction_id,
                                *protectorate_faction_id,
                                &overrides,
                            )
                        };
                        match conn_res {
                            Ok(()) => (true, None),
                            Err(msg) => (false, Some(msg)),
                        }
                    }
                    Err(Ok(msg)) => (false, Some(msg)),
                    Err(Err(e)) => return api_internal_err("保護国化条件の詳細検証失敗", e),
                }
            };
            prot_details.push((
                idx,
                crate::db::ceasefire_terms::CeasefireTermDetail::Protectorate {
                    suzerain_faction_id: *suzerain_faction_id,
                    protectorate_faction_id: *protectorate_faction_id,
                    fulfillable,
                    block_reason,
                },
            ));
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("停戦詳細読み取り終了失敗", e);
    }

    let mut cession_details: Vec<(usize, crate::db::ceasefire_terms::CeasefireTermDetail)> =
        Vec::with_capacity(cession_inputs.len());
    if !cession_inputs.is_empty() {
        let Ok(diag_permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "盤面評価処理が混雑しています。少し待ってから再試行してください",
            );
        };
        let board_lock = Arc::clone(&state.board);
        cession_details = match tokio::task::spawn_blocking(move || {
            let _diag_permit = diag_permit;
            let board = board_lock.read();
            cession_inputs
                .into_iter()
                .map(|(idx, from_id, to_id, spans, prop_cells, prop_cores)| {
                    let from_u16 = u16::try_from(from_id).unwrap_or(0);
                    let to_u16 = u16::try_from(to_id).unwrap_or(0);
                    let res = crate::db::ceasefire_terms::evaluate_cession_term_on_board(
                        &board,
                        from_u16,
                        to_u16,
                        &spans,
                        true,
                        is_scheduled,
                    );
                    let fulfillable = res.block_reason.is_none();
                    let block_reason = if res.already_owned_by_target && is_scheduled {
                        Some("対象領土は既に受取勢力に制圧済みです".into())
                    } else {
                        res.block_reason
                    };
                    (
                        idx,
                        crate::db::ceasefire_terms::CeasefireTermDetail::Cession {
                            from_faction_id: from_id,
                            to_faction_id: to_id,
                            proposed_cell_count: prop_cells,
                            proposed_core_count: prop_cores,
                            spans,
                            active_spans: res.eval.active_spans,
                            lost_spans: res.eval.lost_spans,
                            active_cell_count: res.eval.active_cell_count,
                            active_core_count: res.eval.active_core_count,
                            lost_cell_count: res.eval.lost_cell_count,
                            from_total_territory: res.eval.from_total_territory,
                            from_total_cores: res.eval.from_total_cores,
                            would_lose_all_on_partial: res.would_lose_all_on_partial,
                            would_lose_all_cores_on_partial: res.would_lose_all_cores_on_partial,
                            not_adjacent_to_target: res.not_adjacent_to_target,
                            bbox: res.eval.bbox,
                            fulfillable,
                            block_reason,
                        },
                    )
                })
                .collect()
        })
        .await
        {
            Ok(v) => v,
            Err(e) => return api_internal_err("停戦詳細盤面評価タスク失敗", e),
        };
    }

    let mut indexed = prot_details;
    indexed.extend(cession_details);
    indexed.sort_by_key(|(idx, _)| *idx);
    let details: Vec<_> = indexed.into_iter().map(|(_, d)| d).collect();

    let mut accept_block_reasons = Vec::new();
    if let Some(reason) = parse_error {
        accept_block_reasons.push(reason);
    }
    for d in &details {
        match d {
            crate::db::ceasefire_terms::CeasefireTermDetail::Cession {
                fulfillable: false,
                block_reason: Some(r),
                ..
            }
            | crate::db::ceasefire_terms::CeasefireTermDetail::Protectorate {
                fulfillable: false,
                block_reason: Some(r),
                ..
            }
            | crate::db::ceasefire_terms::CeasefireTermDetail::ReleaseProtectorate {
                fulfillable: false,
                block_reason: Some(r),
                ..
            } => {
                accept_block_reasons.push(r.clone());
            }
            _ => {}
        }
    }
    let can_accept = accept_block_reasons.is_empty();

    let terms_version = crate::db::ceasefire_terms::terms_version_token(&terms_raw);
    let mut response_body = serde_json::json!({
        "id": id,
        "from_faction_id": from_fid,
        "to_faction_id": to_fid,
        "expires_in": expires_in,
        "effective_in": effective_in,
        "created_at": created_at,
        "is_scheduled": is_scheduled,
        "terms": details,
        "can_accept": can_accept,
        "accept_block_reasons": accept_block_reasons,
    });
    if !terms_version.is_empty() {
        if let Some(obj) = response_body.as_object_mut() {
            obj.insert("terms_version".to_string(), serde_json::json!(terms_version));
        }
    }

    Json(response_body).into_response()
}

/// 停戦提案の詳細・ライブ条件評価を当事勢力メンバーへ返す
pub async fn get_ceasefire_proposal(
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
    let season_id = state.current_season_id();
    let (uid, mut tx) = match faction_read_session(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let caller_fid: i64 = match sqlx::query_scalar(
        "SELECT COALESCE(f.id, 0) FROM users u LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ? WHERE u.id = ?",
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
    let prop: Option<(i64, i64, i64, i64, String, String)> = match sqlx::query_as(
        "SELECT from_faction_id, to_faction_id, expires_tick - ticks AS expires_in, effective_tick - ticks AS effective_in, created_at, terms_json
         FROM ceasefire_proposals CROSS JOIN membership_clock
         WHERE ceasefire_proposals.id = ? AND season_id = ? AND expires_tick > ticks",
    )
    .bind(proposal_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("停戦提案詳細取得失敗", e),
    };
    let Some((from_fid, to_fid, expires_in, effective_in, created_at, terms_raw)) = prop else {
        return api_err(StatusCode::NOT_FOUND, "停戦提案が見つかりません");
    };
    if caller_fid <= 0 || (caller_fid != from_fid && caller_fid != to_fid) {
        return api_err(StatusCode::FORBIDDEN, "この停戦提案を閲覧する権限がありません");
    }
    build_ceasefire_detail_response(
        Arc::clone(&state),
        season_id,
        Some(proposal_id),
        from_fid,
        to_fid,
        Some(expires_in),
        effective_in,
        Some(created_at),
        terms_raw,
        false,
        tx,
    )
    .await
}

/// 発効待ち停戦の詳細・ライブ条件評価を当事勢力メンバーへ返す
pub async fn get_scheduled_ceasefire(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(target_faction_id): Path<i64>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    if let Err(r) = validate_faction_id_u16(target_faction_id) {
        return r;
    }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let (uid, mut tx) = match faction_read_session(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let caller_fid: i64 = match sqlx::query_scalar(
        "SELECT COALESCE(f.id, 0) FROM users u LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ? WHERE u.id = ?",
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
    if caller_fid <= 0 || caller_fid == target_faction_id {
        return api_err(StatusCode::FORBIDDEN, "発効待ち停戦を閲覧する権限がありません");
    }
    let sched: Option<(i64, i64, i64, String)> = match sqlx::query_as(
        "SELECT sender, recipient, effective_tick - ticks AS effective_in, terms_json
         FROM ceasefire_schedules CROSS JOIN membership_clock
         WHERE season_id = ?1 AND war_id = 0
           AND ((sender = ?2 AND recipient = ?3) OR (sender = ?3 AND recipient = ?2))
         LIMIT 1",
    )
    .bind(season_id)
    .bind(caller_fid)
    .bind(target_faction_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("停戦予定詳細取得失敗", e),
    };
    let Some((sender, recipient, effective_in, terms_raw)) = sched else {
        return api_err(StatusCode::NOT_FOUND, "発効待ち停戦が見つかりません");
    };
    build_ceasefire_detail_response(
        Arc::clone(&state),
        season_id,
        None,
        sender,
        recipient,
        None,
        effective_in,
        None,
        terms_raw,
        true,
        tx,
    )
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

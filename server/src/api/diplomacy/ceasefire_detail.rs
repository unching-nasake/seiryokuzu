//! 停戦提案・発効待ち停戦の詳細評価レスポンス構築と取得 API。

use super::*;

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
                let stat_deltas = {
                    let board = state.board.read();
                    crate::db::ceasefire_terms::cession_stat_deltas_on_board(
                        &board,
                        &parsed_terms,
                        is_scheduled,
                    )
                };
                match crate::db::ceasefire_terms::validate_protectorate_term_in_db_with_deltas(
                    &mut tx,
                    season_id,
                    *suzerain_faction_id,
                    *protectorate_faction_id,
                    &released_pairs,
                    max_subjects,
                    suzerain_rank_limit,
                    effective_in.max(0),
                    (!stat_deltas.is_empty()).then_some(&stat_deltas),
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

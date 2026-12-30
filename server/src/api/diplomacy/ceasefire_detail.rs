//! 停戦提案・発効待ち停戦の詳細評価レスポンス構築と取得 API。

use super::*;

// DB確定から盤面公開までの隙間では読取を開始しない。読取中の操作は世代で検出し、
// 認証・当事者確認からやり直す。盤面評価中に操作ロックを保持しない。
async fn consistent_detail<F: std::future::Future<Output = Response> + Send>(
    state: &Arc<AppState>,
    read: impl Fn() -> F + Send,
) -> Response {
    for _ in 0..3 {
        if let Some(generation) = state.action_mutex.idle_generation() {
            let version = term_version(state);
            let response = read().await;
            if state.action_mutex.idle_generation() == Some(generation) && term_version(state) == version {
                return response;
            }
        }
        tokio::task::yield_now().await;
    }
    api_err(StatusCode::SERVICE_UNAVAILABLE, "停戦条件を更新中です。再取得してください")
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
    changed: bool,
    scope: crate::db::ceasefire_terms::JointScope<'_>,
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

    #[cfg(test)]
    {
        let gate = state.ceasefire_detail_gate.lock().take();
        if let Some((arrived, resume)) = gate {
            arrived.notify_one();
            resume.notified().await;
        }
    }
    let mut evaluated = match evaluate_terms(&state, &parsed_terms, true, is_scheduled).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    // 保護国解除・保護国化のライブ可否を同一スナップショット TX 内で評価
    let mut released_pairs = std::collections::HashSet::new();
    let mut obligations = std::collections::HashMap::new();
    for term in &parsed_terms {
        if let crate::db::ceasefire_terms::CeasefireTerm::PointTransfer { from_faction_id, amount, .. } = term {
            *obligations.entry(*from_faction_id).or_insert(0i128) += i128::from(*amount);
        }
    }
    let mut prot_details: Vec<(usize, crate::db::ceasefire_terms::CeasefireTermDetail)> = Vec::new();
    let mut cession_inputs: Vec<(usize, i64, i64, Vec<[u16; 3]>, u32, u32)> = Vec::new();

    let mut accept_block_reasons = Vec::new();
    // 署名後に追加された戦線を含め、承認時と同じ判定を詳細の読取TX内で行う。
    if !is_scheduled {
        match crate::db::ceasefires::overlaps_other_schedule(
            &mut tx, season_id, scope.war, from_fid, to_fid,
        ).await {
            Ok(true) => accept_block_reasons.push(if scope.war == 0 {
                "この戦線は一括停戦の発効待ちです".into()
            } else {
                "対象戦線に個別停戦の発効待ちがあります".into()
            }),
            Ok(false) => {}
            Err(e) => return api_internal_err("停戦予約の競合確認失敗", e),
        }
    }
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
            crate::db::ceasefire_terms::CeasefireTerm::DisbandAlliance { faction_id, alliance_id, alliance_name } => {
                use crate::db::ceasefire_terms as ct;
                match ct::led_alliance(&mut tx, season_id, *faction_id, *alliance_id).await {
                    Ok(Some(_)) => {}
                    Ok(None) => accept_block_reasons.push(ct::DISBAND_INVALID.into()),
                    Err(e) => return api_internal_err("盟主確認失敗", e),
                }
                prot_details.push((idx, ct::CeasefireTermDetail::DisbandAlliance {
                    faction_id: *faction_id, alliance_id: *alliance_id, alliance_name: alliance_name.clone(),
                }));
            }
            crate::db::ceasefire_terms::CeasefireTerm::AllianceBan { faction_id, ticks } => {
                prot_details.push((idx, crate::db::ceasefire_terms::CeasefireTermDetail::AllianceBan {
                    faction_id: *faction_id, ticks: *ticks,
                }));
            }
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
                let required = obligations[from_faction_id];
                let fulfillable = i128::from(current_points) >= required;
                let block_reason = (!fulfillable).then(|| {
                    let unit = state.current_point_unit();
                    format!(
                        "現在の保有ポイントが不足しています（保有: {current_points}{unit} / 必要: {required}{unit}）。発効時の産出後残高で最終判定されます"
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
                let stat_deltas = &evaluated.deltas;
                match crate::db::ceasefire_terms::validate_protectorate_term_in_db_with_deltas(
                    &mut tx,
                    season_id,
                    *suzerain_faction_id,
                    *protectorate_faction_id,
                    &released_pairs,
                    max_subjects,
                    suzerain_rank_limit,
                    effective_in.max(0),
                    (!stat_deltas.is_empty()).then_some(stat_deltas), &parsed_terms, scope,
                )
                .await
                {
                    Ok(()) => {
                        let conn_res = evaluated.connectivity.remove(&idx).expect("保護国条件の評価済み結果");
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

    let cession_details = cession_inputs.into_iter()
        .map(|(idx, from_id, to_id, spans, prop_cells, prop_cores)| {
            let res = evaluated.cessions.remove(&idx).expect("割譲条件の評価済み結果");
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
        });

    let mut indexed = prot_details;
    indexed.extend(cession_details);
    indexed.sort_by_key(|(idx, _)| *idx);
    let details: Vec<_> = indexed.into_iter().map(|(_, d)| d).collect();

    if changed {
        accept_block_reasons.push("代表変更または陣営分裂のため、このままでは一括停戦は成立しません".into());
    }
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
    consistent_detail(&state, || {
        read_ceasefire_proposal(state.clone(), &headers, proposal_id)
    }).await
}

async fn read_ceasefire_proposal(state: Arc<AppState>, headers: &HeaderMap, proposal_id: i64) -> Response {
    let season_id = state.current_season_id();
    let (uid, mut tx) = match faction_read_session(&state, headers).await {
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
        false, Default::default(), tx,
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
    consistent_detail(&state, || {
        read_scheduled_ceasefire(state.clone(), &headers, target_faction_id)
    }).await
}

async fn read_scheduled_ceasefire(state: Arc<AppState>, headers: &HeaderMap, target_faction_id: i64) -> Response {
    let season_id = state.current_season_id();
    let (uid, mut tx) = match faction_read_session(&state, headers).await {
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
        false, Default::default(), tx,
    )
    .await
}

/// 一括停戦の座標・金額は署名する両勢力だけが取得できる。予定は戦役と相手で特定する。
pub async fn get_joint_ceasefire(
    ConnectInfo(addr): ConnectInfo<SocketAddr>, State(state): State<Arc<AppState>>,
    headers: HeaderMap, Path((war, kind, id)): Path<(i64, String, i64)>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) { return r; }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let scheduled = match kind.as_str() {
        "scheduled" => true,
        "offer" => false,
        _ => return api_err(StatusCode::BAD_REQUEST, "停戦種別が不正です"),
    };
    consistent_detail(&state, || async {
        let season = state.current_season_id();
        let (uid, mut tx) = match faction_read_session(&state, &headers).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        let query = if scheduled {
            crate::db::ceasefires::schedule_query!("SELECT sender,recipient,NULL,effective_tick-ticks,terms_json,signed_pairs,changed
             FROM classified CROSS JOIN membership_clock JOIN users u ON u.id=?1
             WHERE season_id=?2 AND war_id=?3 AND sender=rep1 AND recipient=rep2
             AND ((sender=u.faction_id AND recipient=?4) OR (recipient=u.faction_id AND sender=?4))")
        } else {
            "SELECT sender,recipient,expires_tick-ticks,effective_tick-ticks,terms_json,NULL,0
             FROM war_offers o JOIN campaigns c ON c.id=o.war_id CROSS JOIN membership_clock
             JOIN users u ON u.id=?1 WHERE c.season_id=?2 AND o.war_id=?3 AND o.id=?4
             AND expires_tick>ticks AND u.faction_id IN (sender,recipient)"
        };
        let row: Option<(i64, i64, Option<i64>, i64, String, Option<String>, bool)> = match sqlx::query_as(query)
            .bind(uid).bind(season).bind(war).bind(id).fetch_optional(&mut *tx).await {
                Ok(v) => v,
                Err(e) => return api_internal_err("一括停戦詳細取得失敗", e),
            };
        let Some((from, to, expiry, effective, raw, signed, changed)) = row else {
            return api_err(StatusCode::NOT_FOUND, "一括停戦が見つかりません");
        };
        build_ceasefire_detail_response(state.clone(), season, (!scheduled).then_some(id),
            from, to, expiry, effective, None, raw, scheduled, changed,
            crate::db::ceasefire_terms::JointScope { war, signed: signed.as_deref() }, tx).await
    }).await
}

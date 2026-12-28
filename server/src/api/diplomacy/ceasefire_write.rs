//! 停戦提案・承認・却下・取り下げ API。

use super::*;

#[derive(Deserialize)]
pub struct CeasefireProposePayload {
    pub target_faction_id: i64,
    #[serde(default)]
    pub terms: Vec<crate::db::ceasefire_terms::CeasefireTermInput>,
    #[serde(default)]
    pub counter_proposal_id: Option<i64>,
    pub terms_display_version: Option<u32>,
    // 当事者は確認済みの所属と宛先で固定。旧戦役行は war_id が NULL のことがある。
    #[serde(default)]
    pub expected_war: Option<(Option<i64>, String)>,
}

pub(in crate::api) async fn proposal_window(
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

async fn check_living_parties(
    db: &mut sqlx::SqliteConnection, season: i64, a: i64, b: i64,
) -> Result<(), Response> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factions WHERE season_id=? AND id IN (?,?) AND is_extinct=0",
    ).bind(season).bind(a).bind(b).fetch_one(db).await
        .map_err(|e| api_internal_err("停戦当事国の確認失敗", e))?;
    if count != 2 {
        return Err(api_err(StatusCode::CONFLICT, "停戦当事国がすでに滅亡しています"));
    }
    Ok(())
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

    let prepared = match prepare_terms(&state, op_fid, payload.target_faction_id, &raw_terms).await {
        Ok(v) => v,
        Err(r) => return r,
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
    if let Err(r) = check_living_parties(&mut tx, season_id, fa, fb).await {
        return r;
    }
    let current_war = match sqlx::query_as::<_, (Option<i64>, String)>(
        "SELECT war_id, started_at FROM diplomacy_wars WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
    )
    .bind(season_id)
    .bind(fa)
    .bind(fb)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("戦争状態確認失敗", e),
    };
    match sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM war_joint j JOIN campaigns c ON c.id=j.war_id WHERE faction_a=? AND faction_b=? AND c.season_id=?)")
        .bind(fa).bind(fb).bind(season_id).fetch_one(&mut *tx).await {
        Ok(true)=>return api_err(StatusCode::CONFLICT,"同盟の一括停戦を利用してください"),
        Err(e)=>return api_internal_err("停戦範囲確認失敗",e),
        Ok(false)=>{}
    }
    if current_war.is_none() || (!is_counter || payload.expected_war.is_some()) && current_war != payload.expected_war {
        return api_err(StatusCode::CONFLICT, "交戦情報が変わりました。画面を更新して停戦条件を再確認してください");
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

    let final_terms = match finish_terms(&state, &mut tx, season_id, ticks_until_effective, prepared, 0).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let terms_json = match crate::db::ceasefire_terms::serialize_terms(&final_terms) {
        Ok(s) => s,
        Err(e) => return api_internal_err("停戦条件シリアライズ失敗", e),
    };
    let has_terms = !final_terms.is_empty();

    let replaced_proposal_id = if let Some(counter_id) = counter_proposal_id {
        // 逆方向の送信済み案も同時に置換するため、両方を同じ書込TXで確認する。
        let originals: Vec<String> = match sqlx::query_scalar(
            "SELECT terms_json FROM ceasefire_proposals WHERE season_id=?1 AND expires_tick>?2 AND
             ((id=?3 AND from_faction_id=?4 AND to_faction_id=?5) OR
              (from_faction_id=?5 AND to_faction_id=?4))")
            .bind(season_id).bind(current_tick).bind(counter_id).bind(payload.target_faction_id).bind(op_fid)
            .fetch_all(&mut *tx).await {
                Ok(rows) => rows,
                Err(e) => return api_internal_err("逆提案条件の取得失敗", e),
            };
        for raw in originals {
            let terms = match crate::db::ceasefire_terms::parse_terms_json_strict(&raw) {
                Ok(terms) => terms,
                Err(msg) => return api_err(StatusCode::CONFLICT, msg),
            };
            if let Err(r) = ensure_ceasefire_terms_display_supported(&terms, payload.terms_display_version) {
                return r;
            }
        }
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
            format!("「{}」へ停戦逆提案（条件変更）", to_faction_name)
        } else {
            format!("「{}」へ停戦逆提案（無条件）", to_faction_name)
        }
    } else if has_terms {
        format!("「{}」へ条件付き停戦提案", to_faction_name)
    } else {
        format!("「{}」へ停戦提案", to_faction_name)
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
            crate::db::insert_proposal_notifications_in_tx(&mut tx, season_id, &prop_notifs, Some(proposal_id)).await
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
    use crate::db::ceasefire_terms::CeasefireTerm;
    if display_version.unwrap_or(0) < 3 && parsed.iter().any(|t| matches!(t,
        CeasefireTerm::DisbandAlliance { .. } | CeasefireTerm::AllianceBan { .. })) {
        return Err(api_err_with_code(StatusCode::CONFLICT, "client_upgrade_required",
            "同盟条件を表示できる最新版に更新してから承認してください"));
    }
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
    // 条件種別や確認情報エラーを第三者・旧セッションへ漏らさないよう、権限・宛先を先に照合する
    let pre_terms = if payload.accept {
        let pre_role = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
            Ok(role) => role,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, pre_role.faction_id) {
            return r;
        }
        if pre_role.faction_id <= 0
            || pre_role.leader_user_id.is_none()
            || (!pre_role.is_leader && !pre_role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "停戦権限がありません");
        }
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
        if let Some((from_fid, to_fid, ref terms_raw)) = pre_prop {
            if to_fid != pre_role.faction_id {
                return api_err(StatusCode::FORBIDDEN, "自勢力宛ての停戦提案ではありません");
            }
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
            let evaluated = match evaluate_terms(&state, &parsed, false, false).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            if let Some(reason) = evaluated.cessions.values().find_map(|v| v.block_reason.clone()) {
                return api_err(StatusCode::CONFLICT, reason);
            }
            Some((from_fid, to_fid, terms_raw.clone(), evaluated))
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
    if payload.accept {
        if let Err(r) = check_living_parties(&mut tx, season_id, from_fid, to_fid).await {
            return r;
        }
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

    if payload.accept && !has_terms && pre_terms.as_ref().is_some_and(|(_, _, raw, _)| raw != &terms_json) {
        return api_err(StatusCode::CONFLICT, "停戦提案の内容が更新されました");
    }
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
        // action_guard を保持したまま、書込TX内でも提案と盤面の一致を要求する。
        let Some((from, to, raw, evaluated)) = pre_terms else {
            return api_err(StatusCode::CONFLICT, "停戦提案を再確認してください");
        };
        if (from, to) != (from_fid, to_fid) || raw != terms_json ||
            state.current_season_id() != season_id || evaluated.version != term_version(&state) {
            return api_err(StatusCode::CONFLICT, "停戦提案または盤面が更新されました。最新の内容を確認してください");
        }
        let effective_in: i64 = prop.get("effective_in");
        let rules = state.current_game_rules();
        let max_subjects = rules.protectorate_max_subjects;
        let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;
        let board_deltas = evaluated.deltas;
        match crate::db::ceasefire_terms::validate_protectorate_terms_for_schedule_with_deltas(
            &mut tx,
            season_id,
            &parsed_terms,
            max_subjects,
            suzerain_rank_limit,
            effective_in.max(0),
            Some(&board_deltas), Default::default(),
        )
        .await
        {
            Ok(()) => {}
            Err(Ok(msg)) => return api_err(StatusCode::CONFLICT, msg),
            Err(Err(e)) => return api_internal_err("停戦条件のDB検証失敗", e),
        }
        for result in evaluated.connectivity.into_values() {
            if let Err(msg) = result { return api_err(StatusCode::CONFLICT, msg); }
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
        format!("「{from_faction_name}」との停戦承認（発効まで{remaining}T）")
    } else {
        format!("「{}」の停戦提案を却下", from_faction_name)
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
            &format!("「{}」への停戦提案を取下", to_faction_name),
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

type PreparedTerms = (
    Option<crate::db::ceasefire_terms::ValidatedTermInputs>,
    Vec<crate::db::ceasefire_terms::CeasefireTerm>,
);

// 個別・一括とも同じ当事者制約と盤面評価を使う。
pub(in crate::api) async fn prepare_terms(
    state: &AppState, op_fid: i64, target_fid: i64,
    raw_terms: &[crate::db::ceasefire_terms::CeasefireTermInput],
) -> Result<PreparedTerms, Response> {
    let (board_width, board_height) = {
        let b = state.board.read();
        (b.width, b.height)
    };
    let validated_inputs = if raw_terms.is_empty() {
        None
    } else {
        match crate::db::ceasefire_terms::validate_terms_structure(
            op_fid,
            target_fid,
            raw_terms,
            board_width,
            board_height,
        ) {
            Ok(v) => Some(v),
            Err(msg) => return Err(api_err(StatusCode::BAD_REQUEST, msg)),
        }
    };

    // 割譲条件が含まれる場合は書き込みトランザクション前に盤面評価を完了させる
    let evaluated_cessions: Vec<crate::db::ceasefire_terms::CeasefireTerm> =
        if let Some(ref inputs) = validated_inputs {
            if !inputs.cessions.is_empty() {
                let Ok(permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
                    return Err(api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "盤面評価処理が混雑しています。少し待ってから再試行してください",
                    ));
                };
                let cessions_owned = inputs.cessions.clone();
                let eval_state = state.board.clone();
                match tokio::task::spawn_blocking(
                    move || -> Result<Vec<_>, (StatusCode, serde_json::Value)> {
                        let _permit = permit;
                        let board = eval_state.read();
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
                    Ok(Err((status, body))) => return Err((status, Json(body)).into_response()),
                    Err(e) => return Err(api_internal_err("停戦割譲条件評価タスク失敗", e)),
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

    Ok((validated_inputs, evaluated_cessions))
}

pub(in crate::api) async fn finish_terms(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64, ticks_until_effective: i64,
    (validated_inputs, evaluated_cessions): PreparedTerms, war: i64,
) -> Result<Vec<crate::db::ceasefire_terms::CeasefireTerm>, Response> {
    // 保護国解除・保護国化条件をトランザクション内で最新 DB に対して検証し、保護国名を確定する
    let mut final_terms = evaluated_cessions;
    if let Some(ref inputs) = validated_inputs {
        use crate::db::ceasefire_terms::{self as ct, CeasefireTerm};
        for &(faction_id, alliance_id) in &inputs.disbands {
            let alliance_name = ct::led_alliance(tx, season_id, faction_id, alliance_id).await
                .map_err(|e| api_internal_err("盟主確認失敗", e))?
                .ok_or_else(|| api_err(StatusCode::CONFLICT, ct::DISBAND_INVALID))?;
            final_terms.push(CeasefireTerm::DisbandAlliance { faction_id, alliance_id, alliance_name });
        }
        for &(faction_id, ticks) in &inputs.bans {
            if ticks != state.current_game_rules().ceasefire_alliance_ban_ticks {
                return Err(api_err(StatusCode::CONFLICT, "同盟加入禁止期間が変更されました。条件を再確認してください"));
            }
            final_terms.push(CeasefireTerm::AllianceBan { faction_id, ticks });
        }
        let mut released_pairs = std::collections::HashSet::new();
        if !inputs.releases.is_empty() {
            match crate::db::ceasefire_terms::validate_release_terms_in_db(
                tx,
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
                Err(Ok(msg)) => return Err(api_err(StatusCode::CONFLICT, msg)),
                Err(Err(e)) => return Err(api_internal_err("保護国解除条件確認失敗", e)),
            }
        }
        if let Some((suz, prot)) = inputs.protectorate {
            let rules = state.current_game_rules();
            let max_subjects = rules.protectorate_max_subjects;
            let suzerain_rank_limit = rules.protectorate_suzerain_rank_limit;
            let stat_deltas =
                crate::db::ceasefire_terms::cession_stat_deltas_from_terms(&final_terms);
            match crate::db::ceasefire_terms::validate_protectorate_term_in_db_with_deltas(
                tx,
                season_id,
                suz,
                prot,
                &released_pairs,
                max_subjects,
                suzerain_rank_limit,
                ticks_until_effective,
                (!stat_deltas.is_empty()).then_some(&stat_deltas),
                &final_terms,
                crate::db::ceasefire_terms::JointScope { war, signed: None },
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
                        return Err(api_err(StatusCode::CONFLICT, msg));
                    }
                    final_terms.push(crate::db::ceasefire_terms::CeasefireTerm::Protectorate {
                        suzerain_faction_id: suz,
                        protectorate_faction_id: prot,
                    });
                }
                Err(Ok(msg)) => return Err(api_err(StatusCode::CONFLICT, msg)),
                Err(Err(e)) => return Err(api_internal_err("保護国化条件確認失敗", e)),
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

    Ok(final_terms)
}

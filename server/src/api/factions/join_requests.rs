use super::*;

/// 申請者の別タブにも変更を伝える。要対応通知とプッシュの配信先は管理者だけに保つ。
fn send_join_request_change(
    state: &AppState,
    uid: i64,
    mut recipients: Vec<i64>,
    event: serde_json::Value,
) {
    recipients.push(uid);
    state.send_event_to_users(&recipients, encode_event_json(&event.to_string()));
    state.send_event_to_user(uid, encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
}

/// 参加許可制勢力へ参加申請を送信する
pub async fn request_join_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "申請") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("参加申請TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "申請") {
        return r;
    }

    let user_row = match sqlx::query("SELECT username, faction_id FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("ユーザー情報取得失敗", e),
    };
    let username: String = user_row.get("username");
    let user_faction_id: i64 = user_row.get("faction_id");
    if user_faction_id > 0 {
        let in_active_faction = match sqlx::query(
            "SELECT 1 FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(user_faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt.is_some(),
            Err(e) => return api_internal_err("所属勢力確認失敗", e),
        };
        if in_active_faction {
            if user_faction_id == faction_id {
                return api_err(StatusCode::BAD_REQUEST, "既にこの勢力に所属しています");
            }
            return api_err(
                StatusCode::BAD_REQUEST,
                "既に別の勢力に所属しています。先に脱退してから申請してください",
            );
        }
    }

    if let Err(r) = verify_faction_update_actor(&headers, uid, 0) {
        return r;
    }
    let frow = match sqlx::query(
        "SELECT name, join_policy, is_extinct FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力情報取得失敗", e),
    };
    let join_policy: i64 = frow.get("join_policy");
    let faction_name: String = frow.get("name");
    let is_extinct: i64 = frow.get("is_extinct");
    if is_extinct != 0 {
        return api_err(StatusCode::CONFLICT, "滅亡した勢力には参加申請できません");
    }
    if join_policy == JOIN_POLICY_CLOSED {
        return api_err(
            StatusCode::FORBIDDEN,
            "この勢力は参加禁止に設定されているため参加申請できません",
        );
    }
    if join_policy != JOIN_POLICY_APPROVAL {
        return api_err(StatusCode::BAD_REQUEST, "この勢力は自由参加のため直接参加できます");
    }

    if let Err(resp) = check_faction_capacity(
        &mut *tx, faction_id, 1, state.current_game_rules().faction_max_members,
    ).await {
        return resp;
    }

    let existing_reqs = match sqlx::query(
        r#"
        SELECT jr.faction_id, f.name
        FROM faction_join_requests jr
        JOIN factions f ON f.id = jr.faction_id
        WHERE jr.user_id = ? AND f.season_id = ? AND jr.invalidated_reason IS NULL
        ORDER BY jr.id ASC
        "#,
    )
    .bind(uid)
    .bind(season_id)
    .fetch_all(&mut *tx)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("参加申請件数確認失敗", e),
    };
    if existing_reqs
        .iter()
        .any(|r| r.get::<i64, _>("faction_id") == faction_id)
    {
        return api_err(StatusCode::CONFLICT, "既に参加申請を送信済みです");
    }
    if existing_reqs.len() as i64 >= crate::state::MAX_PENDING_JOIN_REQUESTS_PER_USER {
        let existing_name: String = existing_reqs[0].get("name");
        return api_err(
            StatusCode::BAD_REQUEST,
            format!(
                "同時に送信できる参加申請は{}件までです（現在「{}」へ申請中です）",
                crate::state::MAX_PENDING_JOIN_REQUESTS_PER_USER,
                existing_name
            ),
        );
    }

    let now_unix = chrono::Utc::now().timestamp();
    let join_cooldown_remain_secs =
        match get_join_request_cooldown_remaining_secs_tx(&mut tx, season_id, faction_id, uid, now_unix)
            .await
        {
            Ok(rem) => rem,
            Err(r) => return r,
        };
    if join_cooldown_remain_secs > 0 {
        let remain_mins = (join_cooldown_remain_secs + 59) / 60;
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "この勢力へ参加申請を送った直後のため、あと{}分は再申請できません",
                remain_mins
            ),
        );
    }

    // 同一勢力への過去の失効申請行があれば削除した上で新規登録する（UNIQUE(faction_id, user_id)維持のため）
    if let Err(e) = sqlx::query(
        "DELETE FROM faction_join_requests WHERE faction_id = ? AND user_id = ? AND invalidated_reason IS NOT NULL",
    )
    .bind(faction_id)
    .bind(uid)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("失効済み参加申請削除失敗", e);
    }

    let now = crate::db::now_rfc3339();
    let insert_res = match sqlx::query(
        "INSERT OR IGNORE INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(faction_id)
    .bind(uid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("参加申請登録失敗", e),
    };
    if insert_res.rows_affected() == 0 {
        return api_err(StatusCode::CONFLICT, "既に参加申請を送信済みです");
    }

    if let Err(resp) = set_join_request_cooldown_tx(
        &mut tx,
        season_id,
        faction_id,
        uid,
        now_unix + crate::board::JOIN_REQUEST_COOLDOWN_SECS,
    )
    .await
    {
        return resp;
    }

    // 対象勢力のメンバー管理権限保持者のみに通知を配信する
    let manager_uids = match collect_faction_manager_uids_tx(&mut tx, faction_id, season_id).await
    {
        Ok(uids) => uids,
        Err(r) => return r,
    };

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, faction_id, "faction", &format!("「{}」参加申請", faction_name)).with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    let join_req_notifs = AppState::build_bulk_user_notifications(
        &manager_uids,
        "join_request",
        "参加申請",
        &format!("{} から参加申請が届きました", username),
        Some("join_request"),
        Some(uid),
        None,
    );
    if !join_req_notifs.is_empty() {
        if let Err(e) =
            crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &join_req_notifs).await
        {
            return api_internal_err("参加申請通知記録失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("参加申請TXコミット失敗", e);
    }

    let event = serde_json::json!({
        "type": "faction_join_request_created",
        "faction_id": faction_id,
        "faction_name": faction_name,
        "user_id": uid,
        "username": username,
    });
    state.enqueue_push_to_users(
        &manager_uids,
        "参加申請",
        format!("{} から勢力「{}」への参加申請が届いています", username, faction_name),
        "join_request",
        format!("join-req-{}-{}", faction_id, uid),
    );
    send_join_request_change(&state, uid, manager_uids, event);
    drop(action_guard);

    Json(serde_json::json!({ "ok": true })).into_response()
    }).await
}

/// 送信済みの参加申請を取り下げる（同一勢力への再申請インターバルは維持）
pub async fn cancel_join_request(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "申請取り下げ") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("参加申請取り下げTX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "申請取り下げ") {
        return r;
    }

    let req_row = match sqlx::query(
        r#"
        SELECT jr.id, f.name AS faction_name, u.username, u.faction_id AS actor_fid
        FROM faction_join_requests jr
        JOIN factions f ON f.id = jr.faction_id
        JOIN users u ON u.id = jr.user_id
        WHERE jr.faction_id = ?
          AND jr.user_id = ?
          AND f.season_id = ?
          AND jr.invalidated_reason IS NULL
        "#,
    )
    .bind(faction_id)
    .bind(uid)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "取り下げ可能な参加申請が見つかりません"),
        Err(e) => return api_internal_err("参加申請確認失敗", e),
    };
    let req_id: i64 = req_row.get("id");
    if let Err(r) = verify_confirmed_actor(&headers, uid, req_row.get("actor_fid")) {
        return r;
    }
    // 旧クライアントは確認情報を一切送らない。
    if headers.contains_key("x-expected-request-id") || headers.contains_key("x-logout-id") {
        let expected = headers.get("x-expected-request-id")
            .and_then(|v| v.to_str().ok()?.parse::<i64>().ok());
        if expected != Some(req_id) || !headers.contains_key("x-expected-user-id") {
            return api_err(StatusCode::CONFLICT, "参加申請が変わりました。再確認してください");
        }
    }
    let faction_name: String = req_row.get("faction_name");
    let username: String = req_row.get("username");

    if let Err(e) = sqlx::query(
        "UPDATE faction_join_requests SET invalidated_reason = 'cancelled', invalidated_faction_name = NULL WHERE id = ?",
    )
    .bind(req_id)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("参加申請取り下げ更新失敗", e);
    }

    let manager_uids = match collect_faction_manager_uids_tx(&mut tx, faction_id, season_id).await
    {
        Ok(uids) => uids,
        Err(r) => return r,
    };

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, faction_id, "faction", &format!("「{}」参加申請取下", faction_name)).with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if !manager_uids.is_empty() {
        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx,
            season_id,
            "join_request",
            uid,
            Some(&manager_uids),
        )
        .await
        {
            return api_internal_err("参加申請通知の既読化失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("参加申請取り下げTXコミット失敗", e);
    }

    let event = serde_json::json!({
        "type": "faction_join_request_invalidated",
        "reason": "cancelled",
        "faction_id": faction_id,
        "faction_name": faction_name,
        "user_id": uid,
        "username": username,
    });
    send_join_request_change(&state, uid, manager_uids, event);
    drop(action_guard);

    Json(serde_json::json!({ "ok": true })).into_response()
    }).await
}

/// 参加申請の承認・拒否で共通利用する検証済みリクエスト情報
struct ValidatedJoinRequest {
    approver_name: String,
    target_uid: i64,
    target_username: String,
    faction_name: String,
    target_leader_id: i64,
}

/// 承認・拒否トランザクション開始後、操作者権限確認・申請取得・無効化済み/他勢力参加済み時の掃除を共通実行する
async fn load_and_validate_join_request_for_manager<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    action_guard: tokio::sync::MutexGuard<'a, ()>,
    uid: i64,
    faction_id: i64,
    req_id: i64,
    season_id: i64,
    action_label: &str,
) -> Result<
    (
        ValidatedJoinRequest,
        sqlx::Transaction<'a, sqlx::Sqlite>,
        tokio::sync::MutexGuard<'a, ()>,
    ),
    Response,
> {
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return Err(api_internal_err(&format!("参加{}TX開始失敗", action_label), e)),
    };
    verify_write_session(&mut tx, headers, uid).await?;
    ensure_active_phase(state.current_phase(), action_label)?;

    // トランザクション内で操作者の現シーズン所属・権限を再検証（TOCTOU 防止）
    let UserFactionRole {
        faction_id: op_fid,
        leader_user_id: leader_opt,
        is_leader,
        is_vice_leader,
        username: approver_name,
    } = match fetch_user_role_in_faction_ex(&mut *tx, faction_id, season_id, uid).await {
        Ok(role) => role,
        Err(resp) => return Err(resp),
    };
    verify_faction_update_actor(headers, uid, op_fid)?;
    if op_fid != faction_id || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            format!("参加申請を{}する権限がありません", action_label),
        ));
    }

    let req_row = match sqlx::query(
        r#"
        SELECT
            jr.user_id,
            jr.invalidated_reason,
            jr.invalidated_faction_name,
            u.username,
            f.name,
            f.leader_user_id,
            COALESCE((
                SELECT cf.name FROM factions cf
                WHERE cf.id = u.faction_id AND cf.season_id = ?
            ), '') AS current_faction_name,
            EXISTS(
                SELECT 1 FROM factions cf
                WHERE cf.id = u.faction_id AND cf.season_id = ?
            ) AS already_in_faction
        FROM faction_join_requests jr
        JOIN users u ON u.id = jr.user_id
        JOIN factions f ON f.id = jr.faction_id
        WHERE jr.id = ? AND jr.faction_id = ? AND f.season_id = ? AND f.is_extinct = 0
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(req_id)
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return Err(api_err(StatusCode::NOT_FOUND, "参加申請が見つかりません")),
        Err(e) => return Err(api_internal_err("参加申請取得失敗", e)),
    };
    let target_uid: i64 = req_row.get("user_id");
    let invalidated_reason: Option<String> = req_row.try_get("invalidated_reason").ok().flatten();
    let invalidated_faction_name: Option<String> =
        req_row.try_get("invalidated_faction_name").ok().flatten();
    let target_username: String = req_row.get("username");
    let faction_name: String = req_row.get("name");
    let target_leader_id: i64 = req_row.get("leader_user_id");
    let current_faction_name: String = req_row.get("current_faction_name");
    let already_in_faction: i64 = req_row.get("already_in_faction");

    if let Some(reason) = invalidated_reason.as_deref() {
        let msg = match reason {
            "joined_other" => {
                let fname = invalidated_faction_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("他の勢力");
                format!(
                    "{} は既に別の勢力「{}」に参加したため、参加申請を{}できません",
                    target_username, fname, action_label
                )
            }
            "cancelled" => format!(
                "{} は参加申請を取り下げたため、{}できません",
                target_username, action_label
            ),
            _ => format!(
                "{} の参加申請は既に無効になっているため、{}できません",
                target_username, action_label
            ),
        };
        return Err((StatusCode::CONFLICT, Json(serde_json::json!({
            "error": msg, "code": "join_request_invalidated"
        }))).into_response());
    }

    // 申請者が既に別勢力に所属している場合は、古い申請を削除して強制引き抜きを防ぐ
    if already_in_faction != 0 {
        let manager_uids =
            match collect_faction_manager_uids_tx(&mut tx, faction_id, season_id).await {
                Ok(uids) => uids,
                Err(r) => return Err(r),
            };
        if let Err(e) = sqlx::query("DELETE FROM faction_join_requests WHERE id = ?")
            .bind(req_id)
            .execute(&mut *tx)
            .await
        {
            return Err(api_internal_err("重複参加申請削除失敗", e));
        }
        crate::db::mark_action_notifications_read_in_tx(&mut tx, season_id, "join_request", target_uid, None)
            .await.map_err(|e| api_internal_err("参加申請通知の既読化失敗", e))?;
        if let Err(e) = tx.commit().await {
            return Err(api_internal_err("重複参加申請削除TXコミット失敗", e));
        }
        if !manager_uids.is_empty() {
            state.send_event_to_users(
                &manager_uids,
                encode_event_json(METADATA_RESYNC_EVENT_JSON),
            );
        }
        drop(action_guard);
        let msg = if current_faction_name.is_empty() {
            "対象ユーザーは既に別の勢力に所属しています".to_string()
        } else {
            format!(
                "{} は既に別の勢力「{}」に所属しています",
                target_username, current_faction_name
            )
        };
        return Err((StatusCode::CONFLICT, Json(serde_json::json!({
            "error": msg, "code": "join_request_invalidated"
        }))).into_response());
    }

    Ok((
        ValidatedJoinRequest {
            approver_name,
            target_uid,
            target_username,
            faction_name,
            target_leader_id,
        },
        tx,
        action_guard,
    ))
}

/// 参加申請を承認して申請者を自勢力へ加入させる
pub async fn accept_join_request(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((faction_id, req_id)): Path<(i64, i64)>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "承認") {
        return r;
    }

    let season_id = state.current_season_id();
    let now = crate::db::now_rfc3339();
    let (req_info, mut tx, action_guard) = match load_and_validate_join_request_for_manager(
        &state,
        &headers,
        action_guard,
        uid,
        faction_id,
        req_id,
        season_id,
        "承認",
    )
    .await
    {
        Ok(res) => res,
        Err(resp) => return resp,
    };
    let ValidatedJoinRequest {
        approver_name,
        target_uid,
        target_username,
        faction_name,
        target_leader_id,
    } = req_info;

    let (invalidated_notices, promoted_to_leader) = match move_user_to_faction_tx(
        state.current_game_rules().faction_max_members,
        &mut tx,
        target_uid,
        &target_username,
        faction_id,
        &faction_name,
        target_leader_id,
        season_id,
        &now,
    )
    .await
    {
        Ok(res) => res,
        Err(resp) => return resp,
    };

    let mut recipient_uids =
        match collect_faction_manager_uids_tx(&mut tx, faction_id, season_id).await {
            Ok(uids) => uids,
            Err(r) => return r,
        };
    recipient_uids.push(target_uid);

    let other_member_uids: Vec<i64> =
        match collect_faction_member_uids_except_ex(&mut *tx, faction_id, uid).await {
            Ok(uids) => uids.into_iter().filter(|&id| id != target_uid).collect(),
            Err(r) => return r,
        };

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, target_uid, &target_username, faction_id, "faction", &format!("「{}」参加（承認:{}）", faction_name, approver_name)).with_actor(uid),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }
    if promoted_to_leader {
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, target_uid, &target_username, faction_id, "faction", &format!("「{}」新リーダー就任", faction_name)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("参加承認TXコミット失敗", e);
    }
    state.invalidate_factions_cache();

    let _save = state.begin_notification_save();
    dispatch_invalidated_join_requests_ws(
        &state,
        target_uid,
        &target_username,
        &faction_name,
        &invalidated_notices,
    );

    let mut pending_notifications: Vec<crate::db::NewUserNotification> = Vec::new();
    let event = serde_json::json!({
        "type": "faction_join_request_resolved",
        "accepted": true,
        "faction_id": faction_id,
        "faction_name": faction_name,
        "user_id": target_uid,
        "username": target_username,
    });
    state.send_event_to_users(&recipient_uids, encode_event_json(&event.to_string()));
    let acc_msg = format!("{} への参加申請が承認されました", faction_name);
    state.enqueue_push_to_users(
        &[target_uid],
        "参加承認",
        acc_msg.clone(),
        "join_request",
        format!("join-acc-{}-{}", faction_id, target_uid),
    );
    pending_notifications.extend(AppState::build_bulk_user_notifications(
        &[target_uid],
        "join_request",
        "参加承認",
        &acc_msg,
        None,
        None,
        None,
    ));
    // 承認者・加入本人以外の既存メンバーへ新メンバー参加を通知する
    if !other_member_uids.is_empty() {
        let join_event = serde_json::json!({
            "type": "faction_member_joined",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "user_id": target_uid,
            "username": target_username,
        });
        state.send_event_to_users(&other_member_uids, encode_event_json(&join_event.to_string()));
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &other_member_uids,
            "faction",
            "メンバー参加",
            &format!("{} が勢力「{}」に参加しました", target_username, faction_name),
            None,
            None,
            None,
        ));
    }
    if promoted_to_leader {
        let mut transfer_uids = recipient_uids;
        for id in other_member_uids {
            if !transfer_uids.contains(&id) {
                transfer_uids.push(id);
            }
        }
        if !transfer_uids.contains(&uid) {
            transfer_uids.push(uid);
        }
        let transfer_event = serde_json::json!({
            "type": "faction_leader_transferred",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "new_leader_user_id": target_uid,
            "new_leader_username": target_username,
        });
        state.send_event_to_users(&transfer_uids, encode_event_json(&transfer_event.to_string()));
        let leader_msg = format!("あなたが勢力「{}」の新しい勢力主になりました", faction_name);
        state.enqueue_push_to_users(
            &[target_uid],
            "勢力主就任",
            leader_msg.clone(),
            "faction",
            format!("leader-{}", faction_id),
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &[target_uid],
            "faction",
            "勢力主就任",
            &leader_msg,
            None,
            None,
            None,
        ));
        let other_transfer_uids: Vec<i64> = transfer_uids
            .into_iter()
            .filter(|&id| id != target_uid)
            .collect();
        if !other_transfer_uids.is_empty() {
            pending_notifications.extend(AppState::build_bulk_user_notifications(
                &other_transfer_uids,
                "faction",
                "勢力主交代",
                &format!(
                    "{} が勢力「{}」の新しい勢力主になりました",
                    target_username, faction_name
                ),
                None,
                None,
                None,
            ));
        }
    }
    // 非所属クライアントにも勢力メンバー数の変化を同期するため公開イベントをブロードキャストする
    let public_event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
    });
    state.broadcast_event_frame(encode_event_json(&public_event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    if !invalidated_notices.is_empty() {
        dispatch_invalidated_join_requests_db(
            &state,
            season_id,
            Some(expected_map_gen),
            &target_username,
            &faction_name,
            &invalidated_notices,
        )
        .await;
    }
    if !pending_notifications.is_empty() {
        state
            .persist_user_notifications_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &pending_notifications,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true })).into_response()
    }).await
}

/// 参加申請を拒否する
pub async fn reject_join_request(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((faction_id, req_id)): Path<(i64, i64)>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "拒否") {
        return r;
    }

    let season_id = state.current_season_id();
    let (req_info, mut tx, action_guard) = match load_and_validate_join_request_for_manager(
        &state,
        &headers,
        action_guard,
        uid,
        faction_id,
        req_id,
        season_id,
        "拒否",
    )
    .await
    {
        Ok(res) => res,
        Err(resp) => return resp,
    };
    let ValidatedJoinRequest {
        target_uid,
        target_username,
        faction_name,
        ..
    } = req_info;

    if let Err(e) = sqlx::query("DELETE FROM faction_join_requests WHERE id = ? AND faction_id = ?")
        .bind(req_id)
        .bind(faction_id)
        .execute(&mut *tx)
        .await
    {
        return api_internal_err("参加申請削除失敗", e);
    }

    let manager_uids =
        match collect_faction_manager_uids_tx(&mut tx, faction_id, season_id).await {
            Ok(uids) => uids,
            Err(r) => return r,
        };
    let mut recipient_uids = manager_uids.clone();
    recipient_uids.push(target_uid);

    let actor_name = match sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) => format!("ユーザー#{}", uid),
        Err(e) => return api_internal_err("拒否操作者名取得失敗", e),
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &format!("{} の参加申請を却下", target_username)).with_visibility(LOG_VISIBILITY_FACTION_MANAGER_ONLY),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if !manager_uids.is_empty() {
        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx,
            season_id,
            "join_request",
            target_uid,
            Some(&manager_uids),
        )
        .await
        {
            return api_internal_err("参加申請通知の既読化失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("参加拒否TXコミット失敗", e);
    }

    let _save = state.begin_notification_save();
    let event = serde_json::json!({
        "type": "faction_join_request_resolved",
        "accepted": false,
        "faction_id": faction_id,
        "faction_name": faction_name,
        "user_id": target_uid,
        "username": target_username,
    });
    state.send_event_to_users(&recipient_uids, encode_event_json(&event.to_string()));
    let rej_msg = format!("{} への参加申請が拒否されました", faction_name);
    state.enqueue_push_to_users(
        &[target_uid],
        "参加拒否",
        rej_msg.clone(),
        "join_request",
        format!("join-rej-{}-{}", faction_id, target_uid),
    );
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    state
        .persist_user_notifications_bulk_for_season_with_gen(
            season_id,
            Some(expected_map_gen),
            &[target_uid],
            "join_request",
            "参加拒否",
            &rej_msg,
            None,
            None,
            None,
        )
        .await;

    Json(serde_json::json!({ "ok": true })).into_response()
    }).await
}

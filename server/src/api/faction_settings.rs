use super::factions::{JOIN_POLICY_APPROVAL, JOIN_POLICY_CLOSED, JOIN_POLICY_OPEN};
use super::*;

/// リクエストヘッダーから送信元クライアント識別子（1〜64文字の ASCII 英数字・`-`・`_`）を安全に取り出す
fn extract_source_client_id(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("x-seiryokuzu-client-id")?.to_str().ok()?.trim();
    if raw.is_empty()
        || raw.len() > 64
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(raw.to_string())
}

#[derive(Deserialize)]
pub struct UpdatePermissionsPayload {
    pub is_vice_leader: bool,
}

pub async fn update_member_permissions(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((faction_id, target_uid)): Path<(i64, i64)>,
    Json(payload): Json<UpdatePermissionsPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "役職を変更") {
        return r;
    }

    if target_uid == uid {
        return api_err(
            StatusCode::BAD_REQUEST,
            "自分自身の役職を変更することはできません",
        );
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("役職更新TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "役職を変更") {
        return r;
    }

    // トランザクション内で操作者の現シーズン所属・勢力主権限と勢力方針を再検証（TOCTOU 防止）
    let auth_row = match sqlx::query(
        r#"
        SELECT
            u.faction_id AS user_faction_id,
            f.name AS faction_name,
            f.leader_user_id,
            f.allow_member_declare_war,
            f.allow_member_recolor
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("権限確認失敗", e),
    };
    let op_fid: i64 = auth_row.get("user_faction_id");
    if let Err(r) = verify_faction_update_actor(&headers, uid, op_fid) {
        return r;
    }
    let Some(faction_name) = auth_row.try_get::<String, _>("faction_name").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let Some(leader_id) = auth_row.try_get::<i64, _>("leader_user_id").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let op_is_leader = leader_id == uid;
    if op_fid != faction_id || !op_is_leader {
        return api_err(
            StatusCode::FORBIDDEN,
            "副主の任命・解任は勢力主のみ実行できます",
        );
    }

    if target_uid == leader_id {
        return api_err(StatusCode::FORBIDDEN, "勢力主の役職は変更できません");
    }

    let allow_member_declare_war = auth_row
        .try_get::<i64, _>("allow_member_declare_war")
        .unwrap_or(0)
        != 0;
    let allow_member_recolor = auth_row
        .try_get::<i64, _>("allow_member_recolor")
        .unwrap_or(0)
        != 0;

    if let Err(r) = crate::api::auth_api::verify_joined_generation(&mut tx, &headers, faction_id, target_uid).await {
        return r;
    }
    let target_row = match sqlx::query(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(target_uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "対象メンバーが見つかりません"),
        Err(e) => return api_internal_err("対象メンバー役職確認失敗", e),
    };
    let old_vice = target_row.get::<i64, _>("is_vice_leader") != 0;
    let eff_vice = payload.is_vice_leader;
    let role_changed = eff_vice != old_vice;
    if role_changed {
        if let Some(remain) = remaining_cooldown_secs(
            &state.faction_perm_cooldown,
            &(faction_id, target_uid),
            crate::state::FACTION_PERM_COOLDOWN_SECS,
        ) {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "このメンバーの役職を変更した直後のため、あと{}お待ちください",
                    format_cooldown_remaining(remain)
                ),
            );
        }
    }

    let is_vice_val = if eff_vice { 1 } else { 0 };
    let upd_res = sqlx::query(
        "UPDATE faction_members SET is_vice_leader = ? WHERE faction_id = ? AND user_id = ?",
    )
    .bind(is_vice_val)
    .bind(faction_id)
    .bind(target_uid)
    .execute(&mut *tx)
    .await;

    match upd_res {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => return api_err(StatusCode::FORBIDDEN, "対象メンバーの役職を変更できません"),
        Err(e) => return api_internal_err("メンバー役職更新失敗", e),
    }

    let member_uids = if role_changed {
        let actor_name = match sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = ?")
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(name)) => name,
            Ok(None) => format!("ユーザー#{}", uid),
            Err(e) => return api_internal_err("役職操作者名取得失敗", e),
        };
        let target_name = match sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = ?")
            .bind(target_uid)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(name)) => name,
            Ok(None) => format!("ユーザー#{}", target_uid),
            Err(e) => return api_internal_err("役職対象者名取得失敗", e),
        };
        let log_summary = if eff_vice {
            format!("{} 副主任命", target_name)
        } else {
            format!("{} 副主解任", target_name)
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &log_summary),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
        if !eff_vice {
            if let Err(e) =
                crate::db::mark_user_action_notifications_read_in_tx(&mut tx, season_id, target_uid)
                    .await
            {
                return api_internal_err("権限剥奪に伴う通知既読化失敗", e);
            }
        }
        match collect_faction_member_uids_ex(&mut *tx, faction_id).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        }
    } else {
        Vec::new()
    };

    if let Err(e) = tx.commit().await {
        return api_internal_err("役職更新TXコミット失敗", e);
    }

    let _save = role_changed.then(|| state.begin_notification_save());
    let pending_role_msg = if role_changed {
        state
            .faction_perm_cooldown
            .insert((faction_id, target_uid), std::time::Instant::now());
        let eff_war = eff_vice || allow_member_declare_war;
        let eff_cf = eff_vice;
        let eff_manage = eff_vice;
        let eff_recolor = eff_vice || allow_member_recolor;
        let perm_event = serde_json::json!({
            "type": "faction_permissions_updated",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "user_id": target_uid,
            "is_vice_leader": eff_vice,
            "can_declare_war": eff_war,
            "can_ceasefire": eff_cf,
            "can_manage_members": eff_manage,
            "can_recolor": eff_recolor,
        });
        state.send_event_to_user(target_uid, encode_event_json(&perm_event.to_string()));
        let role_msg = if eff_vice {
            format!("勢力「{}」の副主に任命されました", faction_name)
        } else {
            format!("勢力「{}」の副主を解任されました", faction_name)
        };
        state.enqueue_push_to_users(
            &[target_uid],
            "役職変更",
            role_msg.clone(),
            "faction",
            format!("perm-{}-{}", faction_id, target_uid),
        );
        if !member_uids.is_empty() {
            let event = serde_json::json!({
                "type": "faction_updated",
                "faction_id": faction_id,
                "faction_only": true,
            });
            state.send_event_to_users(&member_uids, encode_event_json(&event.to_string()));
        }
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        Some(role_msg)
    } else {
        None
    };
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    if let Some(role_msg) = pending_role_msg {
        state
            .persist_user_notifications_bulk_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &[target_uid],
                "faction",
                "役職変更",
                &role_msg,
                None,
                None,
                None,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true })).into_response()
    }).await
}

#[derive(Deserialize, Default)]
pub struct FactionSettingsPayload {
    #[serde(default)]
    pub allow_auto_paint: Option<bool>,
    #[serde(default)]
    pub allow_member_declare_war: Option<bool>,
    #[serde(default)]
    pub allow_member_recolor: Option<bool>,
    #[serde(default)]
    pub join_policy: Option<i64>,
    pub expected_join_policy: Option<i64>,
    #[serde(default)]
    pub color_id: Option<i64>,
}

async fn clear_join_requests(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    faction_id: i64,
    season_id: i64,
) -> Result<Vec<i64>, Response> {
    let uids: Vec<i64> = match sqlx::query_scalar(
        "SELECT user_id FROM faction_join_requests WHERE faction_id = ? AND invalidated_reason IS NULL",
    )
    .bind(faction_id)
    .fetch_all(&mut **tx)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return Err(api_internal_err("削除対象参加申請取得失敗", e)),
    };
    // 未処理申請の有無に関わらず、論理失効済みの旧申請行も含めて掃除する
    if let Err(e) = sqlx::query("DELETE FROM faction_join_requests WHERE faction_id = ?")
        .bind(faction_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("参加申請クリーンアップ失敗", e));
    }
    for chunk in uids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "DELETE FROM faction_join_request_cooldowns WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND faction_id = ");
        qb.push_bind(faction_id);
        qb.push(" AND user_id IN (");
        let mut sep = qb.separated(", ");
        for &app_uid in chunk {
            sep.push_bind(app_uid);
        }
        sep.push_unseparated(")");
        if let Err(e) = qb.build().execute(&mut **tx).await {
            return Err(api_internal_err("参加申請インターバル削除失敗", e));
        }
    }
    if !uids.is_empty() {
        let managers = crate::api::factions::collect_faction_manager_uids_tx(tx, faction_id, season_id).await?;
        if !managers.is_empty() {
            crate::db::mark_action_notifications_read_for_targets_in_tx(
                tx, season_id, "join_request", &uids, &managers,
            ).await.map_err(|e| api_internal_err("参加方針変更時の申請通知既読化失敗", e))?;
        }
    }
    Ok(uids)
}

fn apply_faction_color(
    state: &AppState,
    color_diffs: &[(u16, u16, crate::board::Cell)],
    color_saved_cids: &[usize],
) {
    if color_diffs.is_empty() {
        return;
    }
    let start_ver = {
        let mut board = state.board.write();
        for &(x, y, cell) in color_diffs {
            let idx = board.idx(x as usize, y as usize);
            board.cells[idx] = cell;
        }
        board.clear_chunk_dirty_ids(color_saved_cids);
        let chunk_count = if color_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            1
        } else {
            color_diffs.chunks(4000).len().max(1) as u64
        };
        state.bump_board_version_n(chunk_count).0
    };
    super::admin::broadcast_board_changes(state, color_diffs, start_ver);
}
pub async fn update_faction_settings(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<FactionSettingsPayload>,
) -> Response {
    const FACTION_COLOR_COOLDOWN_SECS: u64 = 60;

    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Some(cid) = payload.color_id {
        if !(0..crate::palette::PALETTE_SIZE as i64).contains(&cid) {
            return api_err(StatusCode::BAD_REQUEST, "勢力カラーIDは 0..255 で指定してください");
        }
    }
    if let Some(p) = payload.join_policy {
        if !matches!(p, JOIN_POLICY_OPEN | JOIN_POLICY_APPROVAL | JOIN_POLICY_CLOSED) {
            return api_err(
                StatusCode::BAD_REQUEST,
                "参加方針は 0（自由参加）・1（参加許可制）・2（参加禁止）で指定してください",
            );
        }
    }

    super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力設定を変更") {
        return r;
    }

    let season_id = state.current_season_id();

    // action_mutex 保持下で操作者の現シーズン所属・権限・現在カラー・参加方式を事前検証（読み取りフェーズ）
    let auth_row = match sqlx::query(
        r#"
        SELECT
            u.username AS actor_name,
            u.faction_id AS user_faction_id,
            f.name AS faction_name,
            f.leader_user_id,
            f.color_id,
            f.join_policy,
            f.allow_auto_paint,
            f.allow_member_declare_war,
            f.allow_member_recolor,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("権限確認失敗", e),
    };
    let op_fid: i64 = auth_row.get("user_faction_id");
    if let Err(r) = verify_faction_update_actor(&headers, uid, op_fid) {
        return r;
    }
    let Some(faction_name) = auth_row.try_get::<String, _>("faction_name").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let Some(leader_id) = auth_row.try_get::<i64, _>("leader_user_id").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let old_cid: i64 = auth_row.get("color_id");
    let old_join_policy: i64 = auth_row.get("join_policy");
    let old_allow_auto_paint = auth_row.get::<i64, _>("allow_auto_paint") != 0;
    let old_allow_member_declare_war =
        auth_row.get::<i64, _>("allow_member_declare_war") != 0;
    let old_allow_member_recolor = auth_row.get::<i64, _>("allow_member_recolor") != 0;
    let op_is_leader = leader_id == uid;
    let op_is_vice: i64 = auth_row.get("is_vice_leader");
    if op_fid != faction_id || (!op_is_leader && op_is_vice == 0) {
        return api_err(
            StatusCode::FORBIDDEN,
            "勢力設定の変更には勢力主または副主権限が必要です",
        );
    }

    let color_changed = payload.color_id.is_some_and(|cid| cid != old_cid);
    if color_changed && !op_is_leader {
        return api_err(
            StatusCode::FORBIDDEN,
            "勢力カラーを変更できるのは勢力主のみです",
        );
    }
    let join_policy = payload.join_policy;
    let join_policy_changed = join_policy.is_some_and(|p| p != old_join_policy);

    if let Some(cid) = payload.color_id {
        if color_changed {
            // 勢力単位のカラー変更クールダウン（60秒）を検証
            if let Some(last_at) = state.faction_color_cooldown.get(&faction_id) {
                let elapsed = last_at.elapsed();
                if elapsed < std::time::Duration::from_secs(FACTION_COLOR_COOLDOWN_SECS) {
                    let remain = FACTION_COLOR_COOLDOWN_SECS.saturating_sub(elapsed.as_secs());
                    return api_err(
                        StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "勢力カラーの変更は60秒に1回までです（残り約{}秒）",
                            remain.max(1)
                        ),
                    );
                }
            }
        }

        let dup = match sqlx::query(
            "SELECT 1 FROM factions WHERE season_id = ? AND color_id = ? AND id != ?",
        )
        .bind(season_id)
        .bind(cid)
        .bind(faction_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(opt) => opt.is_some(),
            Err(e) => return api_internal_err("勢力カラー重複確認失敗", e),
        };
        if dup {
            return api_err(
                StatusCode::CONFLICT,
                "そのカラーは既に他の勢力で使用されています",
            );
        }
    }

    let next_allow_auto_paint = payload.allow_auto_paint.unwrap_or(old_allow_auto_paint);
    let allow_auto_paint_changed = next_allow_auto_paint != old_allow_auto_paint;
    let next_allow_member_declare_war = payload
        .allow_member_declare_war
        .unwrap_or(old_allow_member_declare_war);
    let allow_member_declare_war_changed =
        next_allow_member_declare_war != old_allow_member_declare_war;
    let next_allow_member_recolor = payload
        .allow_member_recolor
        .unwrap_or(old_allow_member_recolor);
    let allow_member_recolor_changed = next_allow_member_recolor != old_allow_member_recolor;
    if join_policy_changed
        || allow_auto_paint_changed
        || allow_member_declare_war_changed
        || allow_member_recolor_changed
    {
        if let Some(remain) = remaining_cooldown_secs(
            &state.faction_settings_cooldown,
            &faction_id,
            crate::state::FACTION_SETTINGS_COOLDOWN_SECS,
        ) {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "勢力設定を変更した直後のため、あと{}お待ちください",
                    format_cooldown_remaining(remain)
                ),
            );
        }
    }

    // 設定に実質的な変更がある場合のみ、操作者名・メンバー通知先一覧・色変更チャンクを TX 開始前に準備
    let public_settings_changed = color_changed || join_policy_changed;
    let private_settings_changed = allow_auto_paint_changed
        || allow_member_declare_war_changed
        || allow_member_recolor_changed;
    let any_changed = private_settings_changed || public_settings_changed;
    let (actor_name, settings_notify_uids, private_member_uids) = if any_changed {
        let actor_name: String = auth_row.get("actor_name");
        let mut members = match collect_faction_member_uids_ex(&state.pool, faction_id).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        };
        let priv_uids = if !public_settings_changed && private_settings_changed {
            members.clone()
        } else {
            Vec::new()
        };
        members.retain(|&id| id != uid);
        (actor_name, members, priv_uids)
    } else {
        (String::new(), Vec::new(), Vec::new())
    };
    let super::PreparedBoardDiff { cells: color_diffs, payloads: color_payloads, chunk_ids: color_saved_cids } =
        match (payload.color_id.filter(|_| color_changed), u16::try_from(faction_id)) {
            (Some(cid), Ok(fid)) => {
                let old = old_cid.clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8;
                let new = cid.clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8;
                match super::prepare_board_diff(&state, move |board| board.faction_color_diffs(fid, old, new)).await {
                    Ok(diff) => diff,
                    Err(response) => return response,
                }
            }
            _ => Default::default(),
        };

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力設定更新TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力設定を変更") {
        return r;
    }
    let tx_old_join_policy: Option<i64> = match sqlx::query_scalar(
        "SELECT join_policy FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(p) => p,
        Err(e) => return api_internal_err("勢力参加方針取得失敗", e),
    };
    if join_policy.is_some() && (payload.expected_join_policy.is_some()
        || headers.contains_key("x-expected-user-id"))
        && (payload.expected_join_policy.is_none() || payload.expected_join_policy != tx_old_join_policy)
    {
        return api_err_with_code(StatusCode::CONFLICT, "actor_changed", "参加方式が変わりました。再確認してください");
    }
    // 省略された項目は DB の現在値を維持する
    if let Err(e) = sqlx::query(
        "UPDATE factions SET allow_auto_paint = COALESCE(?, allow_auto_paint), allow_member_declare_war = COALESCE(?, allow_member_declare_war), allow_member_recolor = COALESCE(?, allow_member_recolor), join_policy = COALESCE(?, join_policy), color_id = COALESCE(?, color_id) WHERE id = ? AND season_id = ?",
    )
    .bind(payload.allow_auto_paint.map(|v| if v { 1i64 } else { 0 }))
    .bind(payload.allow_member_declare_war.map(|v| if v { 1i64 } else { 0 }))
    .bind(payload.allow_member_recolor.map(|v| if v { 1i64 } else { 0 }))
    .bind(join_policy)
    .bind(payload.color_id)
    .bind(faction_id)
    .bind(season_id)
    .execute(&mut *tx)
    .await
    {
        if e.to_string().contains("UNIQUE") {
            return api_err(
                StatusCode::CONFLICT,
                "そのカラーは既に他の勢力で使用されています",
            );
        }
        return api_internal_err("勢力設定更新失敗", e);
    }

    if color_changed {
        if let Some(cid) = payload.color_id {
            if let Err(e) = crate::db::upsert_faction_history_tx(
                &mut tx,
                season_id,
                faction_id,
                &faction_name,
                cid,
            )
            .await
            {
                return api_internal_err("勢力履歴色更新失敗", e);
            }
        }
    }

    // 申請整理は参加許可制からの明示的な方針変更時に限定する
    let cleared_applicant_uids: Vec<i64> = if tx_old_join_policy == Some(JOIN_POLICY_APPROVAL)
        && matches!(join_policy, Some(JOIN_POLICY_OPEN | JOIN_POLICY_CLOSED))
    {
        match clear_join_requests(&mut tx, faction_id, season_id).await {
            Ok(uids) => uids,
            Err(resp) => return resp,
        }
    } else {
        Vec::new()
    };

    // 設定に実質的な変更がある場合のみ、行動ログを記録する
    if any_changed {
        if public_settings_changed {
            let mut public_changes = Vec::new();
            if color_changed {
                public_changes.push("代表色変更");
            }
            if join_policy_changed {
                match join_policy {
                    Some(JOIN_POLICY_APPROVAL) => {
                        public_changes.push("参加方針「参加許可制」")
                    }
                    Some(JOIN_POLICY_CLOSED) => {
                        public_changes.push("参加方針「参加禁止」")
                    }
                    _ => public_changes.push("参加方針「自由参加」"),
                }
            }
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &public_changes.join("・")),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
        }
        if allow_auto_paint_changed {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &format!(
                    "自動塗り許可 {}",
                    if next_allow_auto_paint { "ON" } else { "OFF" }
                )).with_visibility(LOG_VISIBILITY_FACTION),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
        }
        if allow_member_declare_war_changed {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &format!(
                    "メンバー開戦許可 {}",
                    if next_allow_member_declare_war { "ON" } else { "OFF" }
                )).with_visibility(LOG_VISIBILITY_FACTION),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
        }
        if allow_member_recolor_changed {
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &actor_name, faction_id, "faction", &format!(
                    "メンバー色変更許可 {}",
                    if next_allow_member_recolor { "ON" } else { "OFF" }
                )).with_visibility(LOG_VISIBILITY_FACTION),
            )
            .await
            {
                return api_internal_err("行動ログ記録失敗", e);
            }
        }
    }

    // 色変更時は同一トランザクション内で事前抽出した影響チャンクを保存し、DBと盤面の不整合を防ぐ
    if !color_payloads.is_empty() {
        if let Err(e) =
            crate::db::save_chunks_in_tx(&mut tx, season_id, &color_payloads).await
        {
            return api_internal_err("勢力カラー変更チャンク保存失敗", e);
        }
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("勢力設定更新TXコミット失敗", e);
    }
    if join_policy_changed
        || allow_auto_paint_changed
        || allow_member_declare_war_changed
        || allow_member_recolor_changed
    {
        state
            .faction_settings_cooldown
            .insert(faction_id, std::time::Instant::now());
    }
    if public_settings_changed {
        state.invalidate_factions_cache();
    }

    if !settings_notify_uids.is_empty() {
        let settings_ev = serde_json::json!({
            "type": "faction_settings_updated",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "allow_auto_paint_changed": allow_auto_paint_changed,
            "allow_auto_paint": next_allow_auto_paint,
            "allow_member_declare_war_changed": allow_member_declare_war_changed,
            "allow_member_declare_war": next_allow_member_declare_war,
            "allow_member_recolor_changed": allow_member_recolor_changed,
            "allow_member_recolor": next_allow_member_recolor,
            "join_policy_changed": join_policy_changed,
            "join_policy": join_policy.unwrap_or(old_join_policy),
            "color_changed": color_changed,
            "color_id": payload.color_id.unwrap_or(old_cid),
            "actor_user_id": uid,
        });
        state.send_event_to_users(
            &settings_notify_uids,
            encode_event_json(&settings_ev.to_string()),
        );
    }

    let _save = (!cleared_applicant_uids.is_empty()).then(|| state.begin_notification_save());
    if !cleared_applicant_uids.is_empty() {
        // 既存クライアント・テストのため metadata_resync_required を先頭に送信し、続けて取り消し通知イベントを送信する
        state.send_event_to_users(
            &cleared_applicant_uids,
            encode_event_json(METADATA_RESYNC_EVENT_JSON),
        );
        let next_policy = join_policy.unwrap_or(old_join_policy);
        let inv_ev = serde_json::json!({
            "type": "faction_join_request_invalidated",
            "reason": "policy_changed",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "join_policy": next_policy,
        });
        state.send_event_to_users(&cleared_applicant_uids, encode_event_json(&inv_ev.to_string()));
    }

    if let Some(cid) = payload.color_id.filter(|_| color_changed) {
        state
            .faction_color_cooldown
            .insert(faction_id, std::time::Instant::now());
        apply_faction_color(&state, &color_diffs, &color_saved_cids);

        let mut ev = serde_json::json!({
            "type": "faction_updated",
            "faction_id": faction_id,
            "color_id": cid,
        });
        if join_policy_changed {
            ev["join_policy"] = serde_json::json!(join_policy.unwrap_or(old_join_policy));
        }
        state.broadcast_event_frame(encode_event_json(&ev.to_string()));
    }

    if !color_changed && join_policy_changed {
        let ev = serde_json::json!({
            "type": "faction_updated",
            "faction_id": faction_id,
            "join_policy": join_policy.unwrap_or(old_join_policy),
        });
        state.broadcast_event_frame(encode_event_json(&ev.to_string()));
    } else if !color_changed && private_settings_changed && !private_member_uids.is_empty() {
        let ev = serde_json::json!({
            "type": "faction_updated",
            "faction_id": faction_id,
            "faction_only": true,
        });
        state.send_event_to_users(&private_member_uids, encode_event_json(&ev.to_string()));
    }
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    if !cleared_applicant_uids.is_empty() {
        let cancel_msg = if join_policy == Some(JOIN_POLICY_CLOSED) {
            format!(
                "勢力「{}」が参加禁止に変更されたため、参加申請が取り消されました",
                faction_name
            )
        } else {
            format!(
                "勢力「{}」が自由参加に変更されたため、参加申請は取り消されました（直接参加できます）",
                faction_name
            )
        };
        state
            .persist_user_notifications_bulk_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &cleared_applicant_uids,
                "join_request",
                "参加申請取り消し",
                &cancel_msg,
                None,
                None,
                None,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct RenameFactionPayload {
    pub name: String,
    #[serde(default)]
    pub expected_name: Option<String>,
}

/// 勢力主が自勢力の勢力名を変更する
pub async fn rename_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<RenameFactionPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let max_len = state.current_faction_name_max_len();
    let name = match validate_display_name(&payload.name, 1, max_len, "勢力名") {
        Ok(n) => n,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };

    run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力名を変更") {
        return r;
    }

    let season_id = state.current_season_id();
    let row = match sqlx::query(
        r#"
        SELECT
            u.username,
            u.faction_id AS user_faction_id,
            f.name AS faction_name,
            f.color_id,
            f.leader_user_id
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("勢力名変更権限確認失敗", e),
    };

    let actor_name: String = row.get("username");
    let op_fid: i64 = row.get("user_faction_id");
    if let Err(r) = verify_faction_update_actor(&headers, uid, op_fid) {
        return r;
    }
    let Some(old_name) = row.try_get::<String, _>("faction_name").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let Some(cur_color_id) = row.try_get::<i64, _>("color_id").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let Some(leader_id) = row.try_get::<i64, _>("leader_user_id").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };

    if op_fid != faction_id || leader_id != uid {
        return api_err(StatusCode::FORBIDDEN, "勢力名を変更できるのは勢力主のみです");
    }

    let Some(expected_name) = payload.expected_name.as_deref() else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_target_mismatch",
            "編集開始時の勢力名が不足しているため名前変更を中止しました。最新名を確認して再試行してください",
        );
    };
    if old_name != expected_name {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!(
                    "勢力名が編集開始時（「{}」）から「{}」に変更されているため名前変更を中止しました。最新名を確認して再試行してください",
                    expected_name, old_name
                ),
                "code": "entity_target_mismatch",
                "current_name": old_name,
            })),
        )
            .into_response();
    }

    if old_name == name {
        return Json(serde_json::json!({ "ok": true, "name": name, "changed": false }))
            .into_response();
    }

    if let Some(remain) = remaining_cooldown_secs(
        &state.faction_rename_cooldown,
        &faction_id,
        crate::state::FACTION_RENAME_COOLDOWN_SECS,
    ) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "勢力名を変更した直後のため、あと{}お待ちください",
                format_cooldown_remaining(remain)
            ),
        );
    }

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力名変更TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力名を変更") {
        return r;
    }

    let upd = match sqlx::query(
        "UPDATE factions SET name = ? WHERE id = ? AND season_id = ? AND name = ?",
    )
    .bind(&name)
    .bind(faction_id)
    .bind(season_id)
    .bind(expected_name)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                return api_err(StatusCode::CONFLICT, "同じ勢力名が既に存在します");
            }
            return api_internal_err("勢力名変更失敗", e);
        }
    };
    if upd.rows_affected() == 0 {
        let current_name = sqlx::query_scalar::<_, String>(
            "SELECT name FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await;
        return match current_name {
            Ok(Some(cur)) => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!(
                        "勢力名が編集開始時（「{}」）から「{}」に変更されているため名前変更を中止しました。最新名を確認して再試行してください",
                        expected_name, cur
                    ),
                    "code": "entity_target_mismatch",
                    "current_name": cur,
                })),
            )
                .into_response(),
            Ok(None) => api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
            Err(e) => api_internal_err("勢力名変更競合確認失敗", e),
        };
    }

    if let Err(e) = crate::db::upsert_faction_history_tx(
        &mut tx,
        season_id,
        faction_id,
        &name,
        cur_color_id,
    )
    .await
    {
        return api_internal_err("勢力履歴名更新失敗", e);
    }

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(
            season_id,
            uid,
            &actor_name,
            faction_id,
            "faction",
            &format!("勢力名変更「{}」→「{}」", old_name, name),
        ),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("勢力名変更TXコミット失敗", e);
    }

    state
        .faction_rename_cooldown
        .insert(faction_id, std::time::Instant::now());
    state.invalidate_factions_cache();
    let event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
        "name": name,
        "old_name": old_name,
        "renamed_by_leader": true,
        "actor_user_id": uid,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));

    Json(serde_json::json!({ "ok": true, "name": name, "changed": true })).into_response()
    })
    .await
}

/// HTTP 入力専用の個別マス指定。既存オブジェクト形式と短い配列形式（[x, y] / [x, y, color_id]）の両方を受理する。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoPaintCellInput(pub crate::board::AutoPaintCell);

impl<'de> Deserialize<'de> for AutoPaintCellInput {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct CellObj {
            x: u16,
            y: u16,
            #[serde(default)]
            color_id: Option<u8>,
        }

        struct CellInputVisitor;
        impl<'de> serde::de::Visitor<'de> for CellInputVisitor {
            type Value = AutoPaintCellInput;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("自動塗りのマス指定オブジェクトまたは [x, y] / [x, y, color_id] 配列")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                let obj = CellObj::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(AutoPaintCellInput(crate::board::AutoPaintCell {
                    x: obj.x,
                    y: obj.y,
                    color_id: obj.color_id,
                }))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let x = seq
                    .next_element::<u16>()?
                    .ok_or_else(|| serde::de::Error::invalid_length(0, &self))?;
                let y = seq
                    .next_element::<u16>()?
                    .ok_or_else(|| serde::de::Error::invalid_length(1, &self))?;
                let color_id = seq.next_element::<Option<u8>>()?.flatten();
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::invalid_length(4, &self));
                }
                Ok(AutoPaintCellInput(crate::board::AutoPaintCell {
                    x,
                    y,
                    color_id,
                }))
            }
        }

        deserializer.deserialize_any(CellInputVisitor)
    }
}

/// HTTP 入力専用の自動塗りターゲット。DB・WS・HTTP出力には既存の AutoPaintTargets を維持する。
#[derive(Deserialize, Default)]
pub struct AutoPaintTargetsInput {
    pub alliance_support: Option<bool>,
    #[serde(default)]
    pub rects: Vec<crate::board::AutoPaintRect>,
    #[serde(default)]
    pub cells: Vec<AutoPaintCellInput>,
}

impl AutoPaintTargetsInput {
    pub fn into_targets(self) -> crate::board::AutoPaintTargets {
        crate::board::AutoPaintTargets {
            alliance_support: self.alliance_support,
            rects: self.rects,
            cells: self.cells.into_iter().map(|c| c.0).collect(),
        }
    }
}

impl From<crate::board::AutoPaintTargets> for AutoPaintTargetsInput {
    fn from(t: crate::board::AutoPaintTargets) -> Self {
        Self {
            alliance_support: t.alliance_support,
            rects: t.rects,
            cells: t.cells.into_iter().map(AutoPaintCellInput).collect(),
        }
    }
}

#[derive(Deserialize, Default)]
pub struct AutoPaintConfigPayload {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub pct: Option<i64>,
    #[serde(default)]
    pub ap_mode: Option<crate::board::AutoPaintApMode>,
    #[serde(default)]
    pub reserve_ap: Option<i64>,
    #[serde(default)]
    pub mode: Option<crate::board::AutoPaintMode>,
    #[serde(default)]
    pub target_layers: Option<u8>,
    #[serde(default)]
    pub targets: Option<AutoPaintTargetsInput>,
    #[serde(default)]
    pub strategy: Option<crate::board::AutoPaintStrategy>,
    #[serde(default)]
    pub strategy_faction_id: Option<i64>,
    #[serde(default)]
    pub expected_faction_id: Option<i64>,
    #[serde(default)]
    pub base_version: Option<u64>,
    // 未編集項目だけ新しい版へ追従した下書き。従来の単一版も受け付ける。
    #[serde(default)]
    pub field_versions: std::collections::HashMap<String, u64>,
}

pub async fn update_auto_paint(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut payload): Json<AutoPaintConfigPayload>,
) -> Response {
    // 旧割合画面が添える非表示の温存額は、検証・競合判定・保存の対象外。
    if payload.ap_mode == Some(crate::board::AutoPaintApMode::Ratio) {
        payload.reserve_ap = None;
    }
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Some(pct) = payload.pct {
        if !crate::board::is_valid_auto_paint_pct(pct) {
            return api_err(
                StatusCode::BAD_REQUEST,
                "消費割合は 25 / 50 / 75 / 100 のいずれかで指定してください",
            );
        }
    }
    if let Some(reserve_ap) = payload.reserve_ap {
        if !(0..=crate::board::MAX_AUTO_PAINT_RESERVE_AP).contains(&reserve_ap) {
            return api_err(
                StatusCode::BAD_REQUEST,
                format!(
                    "温存APは 0〜{} の範囲で指定してください",
                    crate::board::MAX_AUTO_PAINT_RESERVE_AP
                ),
            );
        }
    }
    if let Some(tl) = payload.target_layers {
        if tl > crate::board::MAX_LAYERS_LIMIT {
            return api_err(
                StatusCode::BAD_REQUEST,
                format!(
                    "重ね塗り目標層数は 0〜{} で指定してください",
                    crate::board::MAX_LAYERS_LIMIT
                ),
            );
        }
    }
    let generation = state.map_generation.load(Ordering::Acquire);
    let supplied_targets = if let Some(targets_input) = payload.targets {
        let mut targets = targets_input.into_targets();
        let (width, height) = {
            let board = state.board.read();
            (board.width, board.height)
        };
        if let Err(msg) = targets.normalize_and_validate(width, height) {
            return api_err(StatusCode::BAD_REQUEST, msg);
        }
        let json = match serde_json::to_string(&targets) {
            Ok(s) => s,
            Err(e) => return api_internal_err("自動塗りターゲットJSON化失敗", e),
        };
        Some((targets, json))
    } else {
        None
    };
    let has_supplied_targets = supplied_targets.is_some();
    super::run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    if supplied_targets.is_some() && generation != state.map_generation.load(Ordering::Acquire) {
        return api_err(StatusCode::CONFLICT, "盤面が更新されました。再度お試しください");
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "自動塗り設定を変更") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("自動塗り設定TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "自動塗り設定を変更") {
        return r;
    }

    let row = match sqlx::query(
        r#"
        SELECT u.faction_id, u.auto_paint_versions, u.auto_paint_enabled, u.auto_paint_pct,
               u.auto_paint_reserve_ap,
               u.auto_paint_mode, u.auto_paint_target_layers, u.auto_paint_targets,
               u.auto_paint_strategy, u.auto_paint_strategy_faction_id,
               f.id AS active_faction_id, f.allow_auto_paint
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
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("自動塗り許可確認失敗", e),
    };

    let current_faction_id: i64 = row.get("faction_id");
    if let Err(r) = verify_faction_update_actor(&headers, uid, current_faction_id) {
        return r;
    }
    // 保存元の期待所属と現所属をトランザクション内で照合し、併合・分離独立後の旧設定再有効化を防ぐ
    if payload.expected_faction_id != Some(current_faction_id) {
        return api_err(
            StatusCode::CONFLICT,
            "所属勢力が変更されたため、最新状態を再同期してから自動塗り設定を保存してください",
        );
    }

    let mut tracker = match row.try_get::<sqlx::types::Json<crate::state::AutoPaintVersionTracker>, _>("auto_paint_versions") {
        Ok(value) => value.0,
        Err(e) => return api_internal_err("自動塗り設定版の読込失敗", e),
    };
    if let Some(base_ver) = payload.base_version {
        if base_ver > tracker.version || payload.field_versions.values().any(|&v| v > tracker.version) {
            return api_err(StatusCode::CONFLICT, "自動塗り設定の版が不正です。再同期してください");
        }
        let base = |key: &str| payload.field_versions.get(key).copied().unwrap_or(base_ver);
        let strategy_conflict = |version| tracker.mode > version
            || tracker.strategy > version || tracker.strategy_faction_id > version;
        let conflicted = (payload.enabled.is_some() && tracker.enabled > base("enabled"))
            || (payload.pct.is_some() && tracker.pct > base("pct"))
            || (payload.ap_mode.is_some() && tracker.ap_mode > base("ap_mode"))
            || (payload.reserve_ap.is_some() && tracker.reserve_ap > base("reserve_ap"))
            || (payload.mode.is_some() && tracker.mode > base("mode"))
            || (payload.target_layers.is_some() && tracker.target_layers > base("target_layers"))
            || (has_supplied_targets && tracker.targets > base("targets"))
            || (payload.strategy.is_some() && strategy_conflict(base("strategy")))
            || (payload.strategy_faction_id.is_some() && strategy_conflict(base("strategy_faction_id")));
        if conflicted {
            return api_err(
                StatusCode::CONFLICT,
                "他の端末で同じ自動塗り設定が変更されました。最新設定を確認して再度保存してください",
            );
        }
    } else if tracker.membership_reset {
        // 旧クライアント等で版未指定の場合、所属リセットを経た状態からの古い設定復活を防ぐ
        return api_err(
            StatusCode::CONFLICT,
            "自動塗り設定の版情報がありません。最新状態を再同期してから再度保存してください",
        );
    }
    let db_enabled = row.get::<i64, _>("auto_paint_enabled") != 0;
    let final_enabled = payload.enabled.unwrap_or(db_enabled);
    let db_pct = row.get::<i64, _>("auto_paint_pct");
    let final_pct = payload.pct.unwrap_or_else(|| {
        if crate::board::is_valid_auto_paint_pct(db_pct) {
            db_pct
        } else {
            100
        }
    });

    let active_faction_id: Option<i64> = row
        .try_get::<Option<i64>, _>("active_faction_id")
        .ok()
        .flatten()
        .filter(|&fid| fid > 0);
    if final_enabled {
        if active_faction_id.is_none() {
            return api_err(
                StatusCode::BAD_REQUEST,
                "勢力に所属していないため自動塗りを有効にできません",
            );
        }
        let allowed = row.get::<Option<i64>, _>("allow_auto_paint").unwrap_or(0) != 0;
        if !allowed {
            return api_err(
                StatusCode::FORBIDDEN,
                "所属勢力で自動塗り機能が許可されていません",
            );
        }
    }

    // 旧クライアントの割合指定は受理しても消費方式は戻さない。
    let final_ap_mode = crate::board::AutoPaintApMode::Reserve;
    let final_reserve_ap = payload.reserve_ap.unwrap_or_else(|| {
        row.get::<i64, _>("auto_paint_reserve_ap")
            .clamp(0, crate::board::MAX_AUTO_PAINT_RESERVE_AP)
    });
    let final_mode = payload.mode.unwrap_or_else(|| {
        crate::board::AutoPaintMode::from_db(row.get::<String, _>("auto_paint_mode").as_str())
    });
    let final_target_layers = payload.target_layers.unwrap_or_else(|| {
        row.get::<i64, _>("auto_paint_target_layers")
            .clamp(0, crate::board::MAX_LAYERS_LIMIT as i64) as u8
    });
    let (final_targets, targets_json) = supplied_targets.unwrap_or_else(|| {
        let json = row.get::<String, _>("auto_paint_targets");
        (crate::board::AutoPaintTargets::parse_from_db(&json), json)
    });

    let is_all_mode = final_mode == crate::board::AutoPaintMode::All;
    let db_strategy = crate::board::AutoPaintStrategy::from_db(
        row.get::<String, _>("auto_paint_strategy").as_str(),
    );
    let db_strategy_fid = row.get::<i64, _>("auto_paint_strategy_faction_id").max(0);
    let (raw_strategy, raw_strategy_fid, explicit_strategy, explicit_strategy_fid) = if is_all_mode {
        (
            payload.strategy.unwrap_or(db_strategy),
            payload.strategy_faction_id.unwrap_or(db_strategy_fid),
            payload.strategy,
            payload.strategy_faction_id,
        )
    } else {
        // 範囲モードでは通常モード用の方針設定を変更せず保持する
        (db_strategy, db_strategy_fid, None, None)
    };

    let is_off_only = payload.enabled == Some(false)
        && payload.pct.is_none()
        && payload.ap_mode.is_none()
        && payload.reserve_ap.is_none()
        && payload.mode.is_none()
        && payload.target_layers.is_none()
        && !has_supplied_targets
        && payload.strategy.is_none()
        && payload.strategy_faction_id.is_none();

    let (final_strategy, final_strategy_fid) = if is_off_only {
        (db_strategy, db_strategy_fid)
    } else {
    match raw_strategy {
        crate::board::AutoPaintStrategy::Default => (crate::board::AutoPaintStrategy::Default, 0i64),
        crate::board::AutoPaintStrategy::Invade => {
            if let Some(my_fid) = active_faction_id {
                let war_opponents: Vec<i64> = match sqlx::query_scalar(
                    "SELECT CASE WHEN faction_a = ? THEN faction_b ELSE faction_a END FROM diplomacy_wars WHERE season_id = ? AND (faction_a = ? OR faction_b = ?)",
                )
                .bind(my_fid)
                .bind(season_id)
                .bind(my_fid)
                .bind(my_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(list) => list,
                    Err(e) => return api_internal_err("自動塗り戦争相手取得失敗", e),
                };
                if war_opponents.is_empty() {
                    if explicit_strategy == Some(crate::board::AutoPaintStrategy::Invade) {
                        return api_err(
                            StatusCode::BAD_REQUEST,
                            "戦争中の相手がいないため、侵攻方針は選択できません",
                        );
                    }
                    (crate::board::AutoPaintStrategy::Default, 0i64)
                } else if war_opponents.len() == 1 {
                    if raw_strategy_fid != 0 && raw_strategy_fid != war_opponents[0] {
                        if explicit_strategy_fid.is_some() {
                            return api_err(
                                StatusCode::BAD_REQUEST,
                                "指定した勢力とは現在戦争していません",
                            );
                        }
                        (crate::board::AutoPaintStrategy::Invade, 0i64)
                    } else {
                        // 戦争相手が1勢力のみのときは対象勢力指定を 0（自動）に正規化する
                        (crate::board::AutoPaintStrategy::Invade, 0i64)
                    }
                } else if raw_strategy_fid == 0 {
                    (crate::board::AutoPaintStrategy::Invade, 0i64)
                } else if war_opponents.contains(&raw_strategy_fid) {
                    (crate::board::AutoPaintStrategy::Invade, raw_strategy_fid)
                } else if explicit_strategy_fid.is_some() {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "指定した勢力とは現在戦争していません",
                    );
                } else {
                    (crate::board::AutoPaintStrategy::Invade, 0i64)
                }
            } else {
                if explicit_strategy == Some(crate::board::AutoPaintStrategy::Invade) {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "勢力に所属していないため侵攻方針は選択できません",
                    );
                }
                (crate::board::AutoPaintStrategy::Default, 0i64)
            }
        }
        crate::board::AutoPaintStrategy::Defend => {
            if active_faction_id.is_none() {
                if explicit_strategy == Some(crate::board::AutoPaintStrategy::Defend) {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "勢力に所属していないため防衛方針は選択できません",
                    );
                }
                (crate::board::AutoPaintStrategy::Default, 0i64)
            } else if raw_strategy_fid == 0 {
                (crate::board::AutoPaintStrategy::Defend, 0i64)
            } else if raw_strategy_fid < 0 {
                return api_err(StatusCode::BAD_REQUEST, "指定した勢力IDが不正です");
            } else if active_faction_id == Some(raw_strategy_fid) {
                if explicit_strategy.is_some() || explicit_strategy_fid.is_some() {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "自勢力は国境の優先先に指定できません",
                    );
                }
                (crate::board::AutoPaintStrategy::Defend, 0i64)
            } else {
                let exists: Option<i64> = match sqlx::query_scalar(
                    "SELECT 1 FROM factions WHERE id = ? AND season_id = ?",
                )
                .bind(raw_strategy_fid)
                .bind(season_id)
                .fetch_optional(&mut *tx)
                .await
                {
                    Ok(v) => v,
                    Err(e) => return api_internal_err("防衛優先勢力確認失敗", e),
                };
                if exists.is_some() {
                    (crate::board::AutoPaintStrategy::Defend, raw_strategy_fid)
                } else if explicit_strategy_fid.is_some() {
                    return api_err(StatusCode::BAD_REQUEST, "指定した勢力が見つかりません");
                } else {
                    (crate::board::AutoPaintStrategy::Defend, 0i64)
                }
            }
        }
    }
    };

    if final_enabled
        && final_mode == crate::board::AutoPaintMode::Targeted
        && final_targets.is_empty()
    {
        return api_err(
            StatusCode::BAD_REQUEST,
            "範囲モードで自動塗りを有効にするには、対象の範囲またはマスを1つ以上指定してください",
        );
    }

    let new_version = {
        tracker.version = tracker.version.saturating_add(1);
        let v = tracker.version;
        if payload.enabled.is_some() {
            tracker.enabled = v;
        }
        if payload.pct.is_some() {
            tracker.pct = v;
        }
        if payload.ap_mode.is_some() {
            tracker.ap_mode = v;
        }
        if payload.reserve_ap.is_some() {
            tracker.reserve_ap = v;
        }
        if payload.mode.is_some() {
            tracker.mode = v;
        }
        if payload.target_layers.is_some() {
            tracker.target_layers = v;
        }
        if has_supplied_targets {
            tracker.targets = v;
        }
        if payload.strategy.is_some() {
            tracker.strategy = v;
        }
        if payload.strategy_faction_id.is_some() {
            tracker.strategy_faction_id = v;
        }
        v
    };

    if let Err(e) = sqlx::query(
        "UPDATE users SET auto_paint_enabled = ?, auto_paint_pct = ?, auto_paint_ap_mode = ?, auto_paint_reserve_ap = ?, auto_paint_mode = ?, auto_paint_target_layers = ?, auto_paint_targets = ?, auto_paint_strategy = ?, auto_paint_strategy_faction_id = ?, auto_paint_versions = ? WHERE id = ?",
    )
    .bind(if final_enabled { 1 } else { 0 })
    .bind(final_pct)
    .bind(final_ap_mode.as_str())
    .bind(final_reserve_ap)
    .bind(final_mode.as_str())
    .bind(final_target_layers as i64)
    .bind(&targets_json)
    .bind(final_strategy.as_str())
    .bind(final_strategy_fid)
    .bind(sqlx::types::Json(&tracker))
    .bind(uid)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("自動塗り設定更新失敗", e);
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("自動塗り設定TXコミット失敗", e);
    }

    // 同一アカウントの他端末（他WS接続）へリロードなしで即時反映させるため WS イベントを配信する
    let mut sync_ev = serde_json::json!({
        "type": "auto_paint_updated",
        "auto_paint_enabled": final_enabled,
        "auto_paint_pct": final_pct,
        "auto_paint_ap_mode": final_ap_mode.as_str(),
        "auto_paint_reserve_ap": final_reserve_ap,
        "auto_paint_mode": final_mode.as_str(),
        "auto_paint_target_layers": final_target_layers,
        "auto_paint_targets": &final_targets,
        "auto_paint_strategy": final_strategy.as_str(),
        "auto_paint_strategy_faction_id": final_strategy_fid,
        "auto_paint_version": new_version,
    });
    if let Some(client_id) = extract_source_client_id(&headers) {
        sync_ev["source_client_id"] = serde_json::Value::String(client_id);
    }
    state.send_event_to_user(uid, encode_event_json(&sync_ev.to_string()));

    Json(serde_json::json!({
        "ok": true,
        "auto_paint_enabled": final_enabled,
        "auto_paint_pct": final_pct,
        "auto_paint_ap_mode": final_ap_mode.as_str(),
        "auto_paint_reserve_ap": final_reserve_ap,
        "auto_paint_mode": final_mode.as_str(),
        "auto_paint_target_layers": final_target_layers,
        "auto_paint_targets": final_targets,
        "auto_paint_strategy": final_strategy.as_str(),
        "auto_paint_strategy_faction_id": final_strategy_fid,
        "auto_paint_version": new_version,
    }))
    .into_response()
    }).await
}

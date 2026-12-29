use super::*;

// ============================================================
// 勢力ポイント API（全メンバー AP 配布・送金・要求）
// ============================================================

const DIPLOMACY_UPDATED_EVENT_JSON: &str = r#"{"type":"diplomacy_updated"}"#;
const POINT_REQUEST_NOTICE_EVENT_JSON: &str = r#"{"type":"point_request_notice"}"#;
const MAX_IDEMPOTENCY_KEY_LEN: usize = 128;

fn extract_idempotency_key(headers: &HeaderMap) -> Result<Option<String>, Response> {
    let Some(raw) = headers.get("x-idempotency-key") else {
        return Ok(None);
    };
    let s = raw
        .to_str()
        .map_err(|_| api_err(StatusCode::BAD_REQUEST, "操作IDヘッダが不正です"))?
        .trim();
    if s.is_empty() {
        return Ok(None);
    }
    if s.len() > MAX_IDEMPOTENCY_KEY_LEN || s.chars().any(|c| c.is_control()) {
        return Err(api_err(StatusCode::BAD_REQUEST, "操作IDの形式が不正です"));
    }
    Ok(Some(s.to_string()))
}

fn is_point_op_check_only(headers: &HeaderMap) -> bool {
    headers
        .get("x-point-op-check-only")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))
}

pub(crate) fn canonical_request_hash(raw: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in raw.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub(super) struct PointTransferBalanceMessages {
    pub(super) debit_err_label: &'static str,
    pub(super) credit_err_label: &'static str,
    pub(super) credit_conflict_msg: &'static str,
}

pub(super) async fn transfer_faction_points_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    payer_faction_id: i64,
    payee_faction_id: i64,
    amount: i64,
    messages: PointTransferBalanceMessages,
) -> Result<(), Response> {
    let deb = sqlx::query(
        "UPDATE factions SET points = points - ? WHERE id = ? AND season_id = ? AND is_extinct = 0 AND points >= ?",
    )
    .bind(amount)
    .bind(payer_faction_id)
    .bind(season_id)
    .bind(amount)
    .execute(&mut **tx)
    .await
    .map_err(|e| api_internal_err(messages.debit_err_label, e))?;
    if deb.rows_affected() != 1 {
        return Err(api_err(StatusCode::CONFLICT, "勢力ポイントが不足しています"));
    }

    let cred = sqlx::query(
        "UPDATE factions SET points = CASE WHEN points >= 9223372036854775807 - ? THEN 9223372036854775807 ELSE points + ? END WHERE id = ? AND season_id = ? AND is_extinct = 0",
    )
    .bind(amount)
    .bind(amount)
    .bind(payee_faction_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| api_internal_err(messages.credit_err_label, e))?;
    if cred.rows_affected() != 1 {
        return Err(api_err(StatusCode::CONFLICT, messages.credit_conflict_msg));
    }

    Ok(())
}

async fn lookup_point_op(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    op_kind: &str,
    op_id: &str,
    actor_uid: i64,
    request_hash: &str,
    check_only: bool,
) -> Result<Option<Response>, Response> {
    let row: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT actor_user_id, request_hash, response_json
         FROM point_mutation_ops
         WHERE season_id = ? AND faction_id = ? AND op_kind = ? AND op_id = ?",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(op_kind)
    .bind(op_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| api_internal_err("ポイント操作履歴の照会失敗", e))?;
    let Some((saved_actor, saved_hash, saved_response)) = row else {
        return Ok(None);
    };
    if saved_actor != actor_uid || saved_hash != request_hash {
        return Err(api_err(
            StatusCode::CONFLICT,
            "同一の操作IDで異なる内容が送信されました",
        ));
    }
    let val: serde_json::Value = serde_json::from_str(&saved_response)
        .unwrap_or_else(|_| serde_json::json!({ "ok": true }));
    if val.get("cancelled").and_then(|v| v.as_bool()) == Some(true) {
        if check_only {
            return Ok(Some((StatusCode::NOT_FOUND, Json(val)).into_response()));
        }
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "cancelled": true,
                "code": "point_op_cancelled",
                "error": "この操作IDは結果照会により無効化されています。最新条件を確認して改めて実行してください。",
            })),
        )
            .into_response());
    }
    Ok(Some(Json(val).into_response()))
}

// 照会と取消を同じ書き込みTXで確定し、遅着した元要求を遮断する。
async fn cancel_missing_transfer(
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    uid: i64,
    kind: &str,
    op_id: &str,
    hash: &str,
) -> Response {
    let body = serde_json::json!({
        "ok": false, "found": false, "cancelled": true, "code": "point_op_not_found",
        "error": "前回の操作は未処理でした。遅着した旧操作は無効化済みです。",
    });
    if let Err(e) = save_point_op(&mut tx, season_id, faction_id, uid, kind, op_id, hash, &body).await {
        return api_internal_err("ポイント操作取消結果の保存失敗", e);
    }
    if let Err(e) = tx.commit().await {
        return api_internal_err("ポイント操作取消TXコミット失敗", e);
    }
    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

async fn save_point_op(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    actor_uid: i64,
    op_kind: &str,
    op_id: &str,
    request_hash: &str,
    response_body: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    let now = crate::db::now_rfc3339();
    let response_json = serde_json::to_string(response_body).unwrap_or_else(|_| "{}".to_string());
    sqlx::query(
        "INSERT INTO point_mutation_ops
            (season_id, faction_id, actor_user_id, op_kind, op_id, request_hash, response_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(actor_uid)
    .bind(op_kind)
    .bind(op_id)
    .bind(request_hash)
    .bind(response_json)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct RefillFactionAllApPayload {
    #[serde(default)]
    pub expected_cost: Option<i64>,
}

#[derive(Deserialize)]
pub struct DistributeFactionApPayload {
    #[serde(default)]
    pub expected_cost: Option<i64>,
    #[serde(default)]
    pub expected_refill_min: Option<i64>,
    #[serde(default)]
    pub expected_refill_max: Option<i64>,
    #[serde(default)]
    pub expected_distribution_ticks: Option<u16>,
    #[serde(default)]
    pub expected_member_count: Option<i64>,
    #[serde(default)]
    pub expected_cooldown_ticks: Option<i64>,
}

#[derive(Deserialize)]
pub struct PointTransferPayload {
    pub target_faction_id: i64,
    pub amount: i64,
}

#[derive(Deserialize)]
pub struct PointProposalRespondPayload {
    pub accept: bool,
}

/// 旧仕様の任意量 AP 配布エンドポイント（誤課金防止のため 410 Gone を返す）
pub async fn grant_faction_ap() -> Response {
    (
        StatusCode::GONE,
        Json(serde_json::json!({
            "error": "このAP配布方式は廃止されました。画面を再読み込みしてAPチャージをご利用ください。",
            "code": "legacy_grant_ap_removed",
        })),
    )
        .into_response()
}

/// 旧仕様「全員AP満杯」エンドポイント。
/// 新規操作は 410 Gone で更新を案内し副作用を起こさないが、保存済み操作IDの結果照会は維持する。
pub async fn refill_faction_all_ap(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<RefillFactionAllApPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = validate_faction_id_u16(faction_id) {
        return r;
    }
    let op_id_opt = match extract_idempotency_key(&headers) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let check_only = is_point_op_check_only(&headers);

    let Some(ref op_id) = op_id_opt else {
        if check_only {
            return api_err(StatusCode::BAD_REQUEST, "結果照合には操作IDが必要です");
        }
        return (
            StatusCode::GONE,
            Json(serde_json::json!({
                "error": "このAP配布方式は廃止されました。画面を再読み込みしてAPチャージをご利用ください。",
                "code": "legacy_refill_all_ap_removed",
            })),
        )
            .into_response();
    };

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("旧AP配布結果照会TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
        return r;
    }
    if role.faction_id != faction_id
        || role.leader_user_id.is_none()
        || (!role.is_leader && !role.is_vice_leader)
    {
        return api_err(StatusCode::FORBIDDEN, "操作結果照会の権限がありません");
    }
    let req_hash = canonical_request_hash(&format!(
        "refill_all_ap:{faction_id}:{}",
        payload.expected_cost.map_or("none".to_string(), |v| v.to_string())
    ));
    match lookup_point_op(&mut tx, season_id, faction_id, "refill_all_ap", op_id, uid, &req_hash, check_only)
        .await
    {
        Ok(Some(replayed)) => replayed,
        Ok(None) => {
            if check_only {
                (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({
                        "ok": false,
                        "found": false,
                        "code": "point_op_not_found",
                        "error": "前回の操作履歴が見つかりませんでした。",
                    })),
                )
                    .into_response()
            } else {
                (
                    StatusCode::GONE,
                    Json(serde_json::json!({
                        "error": "このAP配布方式は廃止されました。画面を再読み込みしてAPチャージをご利用ください。",
                        "code": "legacy_refill_all_ap_removed",
                    })),
                )
                    .into_response()
            }
        }
        Err(r) => r,
    }
}

/// 勢力ポイントを消費して、通常補充の指定Tick数分のAPを一様抽選し全メンバーへ均等配布する
pub async fn distribute_faction_ap(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<DistributeFactionApPayload>,
) -> Response {
    distribute_faction_ap_with_sampler(addr, state, headers, faction_id, payload, |min_r, max_r, ticks| {
        crate::board::sample_ap_distribution_total_with_rng(min_r, max_r, ticks, &mut rand::rngs::OsRng)
    })
    .await
}

pub(crate) async fn distribute_faction_ap_with_sampler<F>(
    addr: SocketAddr,
    state: Arc<AppState>,
    headers: HeaderMap,
    faction_id: i64,
    payload: DistributeFactionApPayload,
    sample_total_ap: F,
) -> Response
where
    F: FnOnce(i64, i64, u16) -> i64 + Send + 'static,
{
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = validate_faction_id_u16(faction_id) {
        return r;
    }
    let op_id = match extract_idempotency_key(&headers) {
        Ok(Some(k)) => k,
        Ok(None) => {
            return api_err(StatusCode::BAD_REQUEST, "APチャージには操作ID（x-idempotency-key）が必要です");
        }
        Err(r) => return r,
    };
    let check_only = is_point_op_check_only(&headers);

    run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        // 既存操作の結果照会（check_only）は凍結後も許可し、新規購入のみ開催中に限定する
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "APチャージ") {
                return r;
            }
        }

        let season_id = state.current_season_id();
        let rules = state.current_game_rules();
        let ap_cfg = state.current_ap_config();
        let point_unit = state.current_point_unit();
        let cost = rules.point_ap_distribution_cost;
        let dist_ticks = rules.point_ap_distribution_ticks;
        // 終盤倍率や赤字半減は購入量に適用しないため、ap_cfg の通常補充範囲をそのまま使う
        let refill_min = ap_cfg.refill_min;
        let refill_max = ap_cfg.refill_max;
        let (min_total_ap, max_total_ap) =
            crate::board::ap_distribution_range(refill_min, refill_max, dist_ticks);

        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("AP均等配布TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "APチャージ") {
                return r;
            }
        }

        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id != faction_id
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "APチャージ操作の権限がありません");
        }

        let opt_str = |v: Option<i64>| v.map_or("none".to_string(), |n| n.to_string());
        let mut input = format!(
            "distribute_ap:{faction_id}:{}:{}:{}:{}:{}",
            opt_str(payload.expected_cost),
            opt_str(payload.expected_refill_min),
            opt_str(payload.expected_refill_max),
            payload
                .expected_distribution_ticks
                .map_or("none".to_string(), |n| n.to_string()),
            opt_str(payload.expected_member_count),
        );
        // 旧クライアントの保存済み操作は従来のハッシュで照会する。
        if let Some(ticks) = payload.expected_cooldown_ticks {
            input.push_str(&format!(":{ticks}"));
        }
        let req_hash = canonical_request_hash(&input);

        // 認証・権限・スコープ確認後に、現在価格・範囲・人数などの再検査より先に保存済み結果を照会する
        match lookup_point_op(
            &mut tx,
            season_id,
            faction_id,
            "distribute_ap",
            &op_id,
            uid,
            &req_hash,
            check_only,
        )
        .await
        {
            Ok(Some(replayed)) => return replayed,
            Ok(None) => {
                if check_only {
                    // 未処理の照会が先着した場合、遅着した元の購入リクエストが後続で二重実行されないよう
                    // 排他/TX内で取消結果（トゥームストーン）を永続化してから 404 を返す
                    let cancel_body = serde_json::json!({
                        "ok": false,
                        "found": false,
                        "cancelled": true,
                        "code": "point_op_not_found",
                        "error": "前回の操作履歴が見つかりませんでした。遅着した旧操作は無効化済みのため、最新条件を確認して再実行してください。",
                    });
                    if let Err(e) = save_point_op(
                        &mut tx,
                        season_id,
                        faction_id,
                        uid,
                        "distribute_ap",
                        &op_id,
                        &req_hash,
                        &cancel_body,
                    )
                    .await
                    {
                        return api_internal_err("AP均等配布取消結果の保存失敗", e);
                    }
                    if let Err(e) = tx.commit().await {
                        return api_internal_err("AP均等配布取消TXコミット失敗", e);
                    }
                    return (StatusCode::NOT_FOUND, Json(cancel_body)).into_response();
                }
            }
            Err(r) => return r,
        }

        if cost <= 0 {
            return api_err(StatusCode::BAD_REQUEST, "APチャージの費用設定が不正です");
        }
        if dist_ticks == 0 {
            return api_err(StatusCode::BAD_REQUEST, "APチャージのTick数設定が不正です");
        }
        let Some(expected_cost) = payload.expected_cost else {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの費用が不足しています");
        };
        if expected_cost < 0 {
            return api_err(StatusCode::BAD_REQUEST, "確認コストが不正です");
        }
        let Some(expected_refill_min) = payload.expected_refill_min else {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの通常AP補充下限が不足しています");
        };
        let Some(expected_refill_max) = payload.expected_refill_max else {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの通常AP補充上限が不足しています");
        };
        if expected_refill_min < 0 || expected_refill_max < expected_refill_min {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの通常AP補充範囲が不正です");
        }
        let Some(expected_dist_ticks) = payload.expected_distribution_ticks else {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの配布Tick数が不足しています");
        };
        if expected_dist_ticks == 0 {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの配布Tick数が不正です");
        }
        let Some(expected_count) = payload.expected_member_count else {
            return api_err(StatusCode::BAD_REQUEST, "確認済みの対象人数が不足しています");
        };
        if expected_count < 0 {
            return api_err(StatusCode::BAD_REQUEST, "確認人数が不正です");
        }

        if payload.expected_cooldown_ticks.is_some_and(|ticks|
            ticks != i64::from(rules.point_ap_grant_cooldown_ticks)
        ) {
            return api_err(StatusCode::CONFLICT, "APチャージの待機時間が変更されました。再確認してください");
        }
        if expected_cost != cost {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!(
                        "APチャージの費用が変更されました（確認額: {expected_cost}{point_unit} / 最新費用: {cost}{point_unit}）"
                    ),
                    "code": "point_distribution_cost_changed",
                    "cost": cost,
                })),
            )
                .into_response();
        }
        if expected_refill_min != refill_min
            || expected_refill_max != refill_max
            || expected_dist_ticks != dist_ticks
        {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!(
                        "APチャージの範囲条件が変更されました（最新: {min_total_ap}〜{max_total_ap} AP / {dist_ticks} Tick）"
                    ),
                    "code": "point_distribution_range_changed",
                    "refill_min": refill_min,
                    "refill_max": refill_max,
                    "distribution_ticks": dist_ticks,
                    "min_total_ap": min_total_ap,
                    "max_total_ap": max_total_ap,
                })),
            )
                .into_response();
        }

        let faction_row: Option<(String, i64, i64, i64)> = match sqlx::query_as(
            "SELECT name, points, ap_grant_cooldown_ticks, is_extinct FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("勢力ポイント情報取得失敗", e),
        };
        let Some((faction_name, current_points, cooldown_ticks, is_extinct)) = faction_row else {
            return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
        };
        if is_extinct != 0 {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力ではAPチャージを実行できません");
        }
        if cooldown_ticks > 0 {
            return api_err(
                StatusCode::CONFLICT,
                format!("APチャージはクールダウン中です（残り {cooldown_ticks} Tick）"),
            );
        }

        let members: Vec<(i64, i64)> = match sqlx::query_as(
            r#"
            SELECT fm.user_id, u.ap
            FROM faction_members fm
            JOIN users u ON u.id = fm.user_id
            WHERE fm.faction_id = ?
            ORDER BY fm.user_id ASC
            "#,
        )
        .bind(faction_id)
        .fetch_all(&mut *tx)
        .await
        {
            Ok(rows) => rows,
            Err(e) => return api_internal_err("勢力メンバー一覧取得失敗", e),
        };
        let current_member_count = members.len() as i64;
        if expected_count != current_member_count {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!(
                        "勢力メンバー人数が変更されました（確認時: {expected_count}人 / 最新: {current_member_count}人）"
                    ),
                    "code": "point_distribution_members_changed",
                    "member_count": current_member_count,
                })),
            )
                .into_response();
        }
        if current_points < cost {
            return api_err(
                StatusCode::CONFLICT,
                format!(
                    "勢力ポイントが不足しています（必要: {cost}{point_unit} / 保有: {current_points}{point_unit}）"
                ),
            );
        }

        let eff_max_ap = state.effective_ap_bounds_at(Utc::now()).0;
        let drawn_total_ap = if members.is_empty() {
            0
        } else {
            sample_total_ap(refill_min, refill_max, dist_ticks)
        };
        let plan = crate::board::plan_ap_distribution(&members, drawn_total_ap, eff_max_ap);

        // 実配布総量が0の場合（加入者なし・等分後0・全員上限以上）は消費・待機・ログ・通知・AP配信を行わず、
        // 再送時に引き直さないよう結果のみ保存して返す。
        if plan.actual_total_ap <= 0 {
            let reason = if members.is_empty() {
                "no_members"
            } else if plan.per_member_ap <= 0 {
                "per_member_zero"
            } else {
                "all_members_full"
            };
            let response_body = serde_json::json!({
                "ok": true,
                "distributed": false,
                "reason": reason,
                "spent_points": 0,
                "remaining_points": current_points,
                "drawn_total_ap": plan.drawn_total_ap,
                "member_count": plan.member_count,
                "per_member_ap": plan.per_member_ap,
                "actual_total_ap": 0,
                "effective_max_ap": eff_max_ap,
                "cooldown_ticks": 0,
                "min_total_ap": min_total_ap,
                "max_total_ap": max_total_ap,
                "distribution_ticks": dist_ticks,
            });
            if let Err(e) = save_point_op(
                &mut tx,
                season_id,
                faction_id,
                uid,
                "distribute_ap",
                &op_id,
                &req_hash,
                &response_body,
            )
            .await
            {
                return api_internal_err("AP均等配布（実配布0）操作IDの保存失敗", e);
            }
            if let Err(e) = tx.commit().await {
                return api_internal_err("AP均等配布（実配布0）TXコミット失敗", e);
            }
            drop(action_guard);
            return Json(response_body).into_response();
        }

        let next_cooldown = i64::from(rules.point_ap_grant_cooldown_ticks);
        let upd_faction = match sqlx::query(
            r#"
            UPDATE factions
            SET points = points - ?, ap_grant_cooldown_ticks = ?
            WHERE id = ? AND season_id = ? AND is_extinct = 0
              AND points >= ? AND ap_grant_cooldown_ticks = 0
            "#,
        )
        .bind(cost)
        .bind(next_cooldown)
        .bind(faction_id)
        .bind(season_id)
        .bind(cost)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("勢力ポイント減算失敗", e),
        };
        if upd_faction.rows_affected() != 1 {
            return api_err(StatusCode::CONFLICT, "勢力ポイントまたはクールダウン状態が変化しました");
        }

        for &(member_uid, next_ap) in &plan.updates {
            if let Err(e) = sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
                .bind(next_ap)
                .bind(member_uid)
                .execute(&mut *tx)
                .await
            {
                return api_internal_err("メンバーAP均等配布更新失敗", e);
            }
        }

        let member_uids: Vec<i64> = members.iter().map(|&(m_uid, _)| m_uid).collect();
        let log_msg = format!(
            "APチャージ (-{cost}{point_unit} / 抽選{} / {}人 / 各{}・実計{} AP)",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &role.username, faction_id, "faction", &log_msg),
        )
        .await
        {
            return api_internal_err("AP均等配布ログ記録失敗", e);
        }

        let notif_msg = format!(
            "勢力「{faction_name}」が {cost}{point_unit} を消費してAPチャージを実施しました（抽選総AP: {} / 対象: {}人 / 1人あたり: {}AP / 実配布: {}AP）",
            plan.drawn_total_ap, plan.member_count, plan.per_member_ap, plan.actual_total_ap
        );
        let notifs = AppState::build_bulk_user_notifications(
            &member_uids,
            "faction",
            "APチャージ",
            &notif_msg,
            None,
            None,
            Some(uid),
        );
        if let Err(e) =
            crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &notifs).await
        {
            return api_internal_err("AP均等配布通知保存失敗", e);
        }

        let response_body = serde_json::json!({
            "ok": true,
            "distributed": true,
            "spent_points": cost,
            "remaining_points": current_points - cost,
            "drawn_total_ap": plan.drawn_total_ap,
            "member_count": plan.member_count,
            "per_member_ap": plan.per_member_ap,
            "actual_total_ap": plan.actual_total_ap,
            "effective_max_ap": eff_max_ap,
            "cooldown_ticks": next_cooldown,
            "min_total_ap": min_total_ap,
            "max_total_ap": max_total_ap,
            "distribution_ticks": dist_ticks,
        });
        if let Err(e) = save_point_op(
            &mut tx,
            season_id,
            faction_id,
            uid,
            "distribute_ap",
            &op_id,
            &req_hash,
            &response_body,
        )
        .await
        {
            return api_internal_err("AP均等配布操作IDの保存失敗", e);
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("AP均等配布TXコミット失敗", e);
        }

        let ap_ver = state.next_global_ap_version();
        state.invalidate_factions_only_cache();
        for (member_uid, next_ap) in plan.updates {
            let ev = serde_json::json!({
                "type": "ap_synced",
                "ap": next_ap,
                "ap_version": ap_ver,
            });
            state.send_event_to_user(member_uid, encode_event_json(&ev.to_string()));
        }
        // 実付与ゼロのメンバーにも履歴がある。AP同期の対象とは分ける。
        state.send_event_to_users(&member_uids, encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON));
        let pts_ev = serde_json::json!({
            "type": "faction_points_updated",
            "faction_id": faction_id,
            "affected_faction_ids": [faction_id],
        });
        state.broadcast_event_frame(encode_event_json(&pts_ev.to_string()));
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        drop(action_guard);

        Json(response_body).into_response()
    })
    .await
}

/// 自勢力から他勢力へ勢力ポイントを送金する（勢力主・副主限定）
pub async fn send_faction_points(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<PointTransferPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = validate_faction_id_u16(payload.target_faction_id) {
        return r;
    }
    if payload.amount <= 0 {
        return api_err(StatusCode::BAD_REQUEST, "送金ポイントは1以上で指定してください");
    }
    let op_id_opt = match extract_idempotency_key(&headers) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let check_only = is_point_op_check_only(&headers);
    if check_only && op_id_opt.is_none() {
        return api_err(
            StatusCode::BAD_REQUEST,
            "送金結果の照会には操作ID（x-idempotency-key）が必要です",
        );
    }

    run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        // 既存操作の結果照会（check_only）は凍結後も許可し、新規送金のみ開催中に限定する
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント送金") {
                return r;
            }
        }

        let season_id = state.current_season_id();
        let point_unit = state.current_point_unit();
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ポイント送金TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント送金") {
                return r;
            }
        }

        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id <= 0
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "ポイント送金権限がありません");
        }
        let op_fid = role.faction_id;
        if op_fid == payload.target_faction_id {
            return api_err(StatusCode::BAD_REQUEST, "自勢力には送金できません");
        }
        let req_hash = canonical_request_hash(&format!(
            "send:{op_fid}:{}:{}",
            payload.target_faction_id, payload.amount
        ));
        if let Some(ref op_id) = op_id_opt {
            match lookup_point_op(&mut tx, season_id, op_fid, "send", op_id, uid, &req_hash, check_only).await {
                Ok(Some(replayed)) => return replayed,
                Ok(None) => {
                    if check_only {
                        return cancel_missing_transfer(tx, season_id, op_fid, uid, "send", op_id, &req_hash).await;
                    }
                }
                Err(r) => return r,
            }
        }

        let sender_row: Option<(String, i64, i64)> = match sqlx::query_as(
            "SELECT name, points, is_extinct FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(op_fid)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("送金元勢力取得失敗", e),
        };
        let Some((from_name, current_points, from_extinct)) = sender_row else {
            return api_err(StatusCode::NOT_FOUND, "自勢力が見つかりません");
        };
        if from_extinct != 0 {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力からは送金できません");
        }

        let target_row: Option<(String, i64)> = match sqlx::query_as(
            "SELECT name, is_extinct FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(payload.target_faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("送金先勢力取得失敗", e),
        };
        let Some((to_name, to_extinct)) = target_row else {
            return api_err(StatusCode::NOT_FOUND, "送金先の勢力が見つかりません");
        };
        if to_extinct != 0 {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力へは送金できません");
        }

        if current_points < payload.amount {
            return api_err(
                StatusCode::CONFLICT,
                format!(
                    "勢力ポイントが不足しています（必要: {}{point_unit} / 保有: {current_points}{point_unit}）",
                    payload.amount
                ),
            );
        }

        if let Err(resp) = transfer_faction_points_in_tx(
            &mut tx,
            season_id,
            op_fid,
            payload.target_faction_id,
            payload.amount,
            PointTransferBalanceMessages {
                debit_err_label: "送金元ポイント減算失敗",
                credit_err_label: "送金先ポイント加算失敗",
                credit_conflict_msg: "送金先の勢力状態が変化しました",
            },
        )
        .await
        {
            return resp;
        }

        let log_msg = format!(
            "「{to_name}」へ {}{point_unit} 送金",
            payload.amount
        );
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &role.username, op_fid, "diplomacy", &log_msg)
                .with_target(payload.target_faction_id),
        )
        .await
        {
            return api_internal_err("ポイント送金ログ記録失敗", e);
        }

        let party_uids =
            match collect_two_factions_member_uids_ex(&mut *tx, op_fid, payload.target_faction_id)
                .await
            {
                Ok(u) => u,
                Err(resp) => return resp,
            };
        let notif_msg = format!(
            "「{from_name}」から「{to_name}」へ勢力ポイント {}{point_unit} が送金されました",
            payload.amount
        );
        let notifs = AppState::build_bulk_user_notifications(
            &party_uids,
            "diplomacy",
            "ポイント送金",
            &notif_msg,
            None,
            None,
            Some(uid),
        );
        if let Err(e) =
            crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &notifs).await
        {
            return api_internal_err("ポイント送金通知保存失敗", e);
        }

        let response_body = serde_json::json!({
            "ok": true,
            "amount": payload.amount,
            "remaining_points": current_points - payload.amount,
        });
        if let Some(ref op_id) = op_id_opt {
            if let Err(e) = save_point_op(
                &mut tx,
                season_id,
                op_fid,
                uid,
                "send",
                op_id,
                &req_hash,
                &response_body,
            )
            .await
            {
                return api_internal_err("ポイント送金操作IDの保存失敗", e);
            }
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("ポイント送金TXコミット失敗", e);
        }
        state.send_event_to_users(&party_uids, encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON));
        state.invalidate_factions_only_cache();
        state.invalidate_diplomacy_cache();
        state.broadcast_event_frame(encode_event_json(
            &serde_json::json!({
                "type": "faction_points_updated",
                "faction_id": op_fid,
                "affected_faction_ids": [op_fid, payload.target_faction_id],
            })
            .to_string(),
        ));
        state.broadcast_event_frame(encode_event_json(DIPLOMACY_UPDATED_EVENT_JSON));
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        drop(action_guard);

        Json(response_body).into_response()
    })
    .await
}

/// 他勢力へ勢力ポイントの支払いを要求する提案を作成する（勢力主・副主限定）
pub async fn request_faction_points(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<PointTransferPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = validate_faction_id_u16(payload.target_faction_id) {
        return r;
    }
    if payload.amount <= 0 {
        return api_err(StatusCode::BAD_REQUEST, "要求ポイントは1以上で指定してください");
    }
    let op_id_opt = match extract_idempotency_key(&headers) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let check_only = is_point_op_check_only(&headers);
    if check_only && op_id_opt.is_none() {
        return api_err(
            StatusCode::BAD_REQUEST,
            "支払要求結果の照会には操作ID（x-idempotency-key）が必要です",
        );
    }

    run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求") {
                return r;
            }
        }

        let season_id = state.current_season_id();
        let point_unit = state.current_point_unit();
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ポイント要求TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if !check_only {
            if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求") {
                return r;
            }
        }

        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id <= 0
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "ポイント要求権限がありません");
        }
        let op_fid = role.faction_id;
        if op_fid == payload.target_faction_id {
            return api_err(StatusCode::BAD_REQUEST, "自勢力には要求できません");
        }
        let req_hash = canonical_request_hash(&format!(
            "request:{op_fid}:{}:{}",
            payload.target_faction_id, payload.amount
        ));
        if let Some(ref op_id) = op_id_opt {
            match lookup_point_op(
                &mut tx,
                season_id,
                op_fid,
                "request",
                op_id,
                uid,
                &req_hash,
                check_only,
            )
            .await
            {
                Ok(Some(replayed)) => return replayed,
                Ok(None) => {
                    if check_only {
                        return cancel_missing_transfer(tx, season_id, op_fid, uid, "request", op_id, &req_hash).await;
                    }
                }
                Err(r) => return r,
            }
        }
        let op_extinct: Option<i64> = match sqlx::query_scalar(
            "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(op_fid)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("自勢力滅亡状態確認失敗", e),
        };
        if op_extinct.unwrap_or(1) != 0 {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力からは要求できません");
        }

        let target_row: Option<(String, i64)> = match sqlx::query_as(
            "SELECT name, is_extinct FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(payload.target_faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("要求先勢力取得失敗", e),
        };
        let Some((target_name, target_extinct)) = target_row else {
            return api_err(StatusCode::NOT_FOUND, "要求先の勢力が見つかりません");
        };
        if target_extinct != 0 {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力には要求できません");
        }
        let (from_name, _) =
            match collect_faction_names_pair_ex(&mut *tx, season_id, op_fid, payload.target_faction_id)
                .await
            {
                Ok(n) => n,
                Err(resp) => return resp,
            };

        let now = crate::db::now_rfc3339();
        let insert_res = match sqlx::query(
            r#"
            INSERT OR IGNORE INTO point_transfer_proposals
                (season_id, from_faction_id, to_faction_id, amount, proposed_by, created_at)
            VALUES (?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(season_id)
        .bind(payload.target_faction_id)
        .bind(op_fid)
        .bind(payload.amount)
        .bind(uid)
        .bind(&now)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("ポイント要求登録失敗", e),
        };
        if insert_res.rows_affected() == 0 {
            return api_err(
                StatusCode::CONFLICT,
                "既にこの勢力へポイント要求を送信済みです",
            );
        }
        let proposal_id = insert_res.last_insert_rowid();

        let log_msg = format!(
            "「{target_name}」へ {}{point_unit} 支払要求",
            payload.amount
        );
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &role.username, op_fid, "diplomacy", &log_msg)
                .with_target(payload.target_faction_id),
        )
        .await
        {
            return api_internal_err("ポイント要求ログ記録失敗", e);
        }

        let target_members =
            match factions::faction_member_roles(&mut tx, payload.target_faction_id).await {
                Ok(rows) => rows,
                Err(e) => return api_internal_err("要求先勢力メンバー取得失敗", e),
            };
        let target_officer_uids: Vec<i64> = target_members
            .iter()
            .filter_map(|&(mid, is_officer)| is_officer.then_some(mid))
            .collect();
        if !target_officer_uids.is_empty() {
            let notif_msg = format!(
                "「{from_name}」から勢力ポイント {}{point_unit} の支払い要求が届きました",
                payload.amount
            );
            let notifs: Vec<crate::db::NewUserNotification> = target_officer_uids
                .iter()
                .map(|&mid| crate::db::NewUserNotification {
                    user_id: mid,
                    kind: "diplomacy".to_string(),
                    title: "ポイント要求".to_string(),
                    message: notif_msg.clone(),
                    action_kind: Some("point_request".to_string()),
                    action_target_id: Some(op_fid),
                    highlight_cells: None,
                    is_read: false,
                })
                .collect();
            if let Err(e) =
                crate::db::insert_proposal_notifications_in_tx(&mut tx, season_id, &notifs, Some(proposal_id)).await
            {
                return api_internal_err("ポイント要求通知保存失敗", e);
            }
        }

        let response_body = serde_json::json!({
            "ok": true,
            "id": proposal_id,
        });
        if let Some(ref op_id) = op_id_opt {
            if let Err(e) = save_point_op(
                &mut tx,
                season_id,
                op_fid,
                uid,
                "request",
                op_id,
                &req_hash,
                &response_body,
            )
            .await
            {
                return api_internal_err("ポイント要求操作IDの保存失敗", e);
            }
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("ポイント要求TXコミット失敗", e);
        }
        state.invalidate_diplomacy_cache();
        if !target_officer_uids.is_empty() {
            state.send_event_to_users(
                &target_officer_uids,
                encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON),
            );
        }
        if let Ok(party_uids) =
            collect_two_factions_member_uids_ex(&state.pool, op_fid, payload.target_faction_id).await
        {
            if !party_uids.is_empty() {
                state.send_event_to_users(
                    &party_uids,
                    encode_event_json(DIPLOMACY_UPDATED_EVENT_JSON),
                );
            }
        }
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        drop(action_guard);

        Json(serde_json::json!({ "ok": true, "id": proposal_id })).into_response()
    })
    .await
}

/// 勢力ポイント要求へ応答する（支払元勢力の勢力主・副主限定。残高不足時は提案を保持したまま 409）
pub async fn respond_point_proposal(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(proposal_id): Path<i64>,
    Json(payload): Json<PointProposalRespondPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };

    run_uncancellable_mutation(async move {
        let action_guard = state.action_mutex.lock().await;
        if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求応答") {
            return r;
        }

        let season_id = state.current_season_id();
        let point_unit = state.current_point_unit();
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ポイント要求応答TX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求応答") {
            return r;
        }

        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id <= 0
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "ポイント要求への応答権限がありません");
        }
        let op_fid = role.faction_id;

        let prop_row: Option<(i64, i64, i64)> = match sqlx::query_as(
            "SELECT from_faction_id, to_faction_id, amount FROM point_transfer_proposals WHERE id = ? AND season_id = ?",
        )
        .bind(proposal_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("ポイント要求取得失敗", e),
        };
        let Some((from_fid, to_fid, amount)) = prop_row else {
            return api_err(StatusCode::NOT_FOUND, "ポイント要求が見つかりません");
        };
        if from_fid != op_fid {
            return api_err(StatusCode::FORBIDDEN, "自勢力宛てのポイント要求ではありません");
        }

        let (from_name, to_name) =
            match collect_faction_names_pair_ex(&mut *tx, season_id, from_fid, to_fid).await {
                Ok(n) => n,
                Err(resp) => return resp,
            };
        let from_member_uids = match collect_faction_member_uids_ex(&mut *tx, from_fid).await {
            Ok(u) => u,
            Err(resp) => return resp,
        };
        let party_uids = match collect_two_factions_member_uids_ex(&mut *tx, from_fid, to_fid).await {
            Ok(u) => u,
            Err(resp) => return resp,
        };

        if payload.accept {
            let from_state: Option<(i64, i64)> = match sqlx::query_as(
                "SELECT points, is_extinct FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(from_fid)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
            {
                Ok(opt) => opt,
                Err(e) => return api_internal_err("支払元勢力取得失敗", e),
            };
            let Some((current_points, from_extinct)) = from_state else {
                return api_err(StatusCode::NOT_FOUND, "支払元勢力が見つかりません");
            };
            if from_extinct != 0 {
                return api_err(StatusCode::CONFLICT, "滅亡した勢力からは支払えません");
            }
            let to_extinct: Option<i64> = match sqlx::query_scalar(
                "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(to_fid)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
            {
                Ok(opt) => opt,
                Err(e) => return api_internal_err("受取勢力状態確認失敗", e),
            };
            if to_extinct != Some(0) {
                return api_err(StatusCode::CONFLICT, "要求元の勢力はすでに存在しません");
            }
            // 残高不足時は提案を削除せず 409 を返す
            if current_points < amount {
                return api_err(
                    StatusCode::CONFLICT,
                    format!(
                        "勢力ポイントが不足しています（必要: {amount}{point_unit} / 保有: {current_points}{point_unit}）"
                    ),
                );
            }

            if let Err(resp) = transfer_faction_points_in_tx(
                &mut tx,
                season_id,
                from_fid,
                to_fid,
                amount,
                PointTransferBalanceMessages {
                    debit_err_label: "ポイント要求支払減算失敗",
                    credit_err_label: "ポイント要求支払加算失敗",
                    credit_conflict_msg: "要求元の勢力状態が変化しました",
                },
            )
            .await
            {
                return resp;
            }

            let del = match sqlx::query(
                "DELETE FROM point_transfer_proposals WHERE id = ? AND season_id = ?",
            )
            .bind(proposal_id)
            .bind(season_id)
            .execute(&mut *tx)
            .await
            {
                Ok(r) => r,
                Err(e) => return api_internal_err("ポイント要求削除失敗", e),
            };
            if del.rows_affected() != 1 {
                return api_err(StatusCode::NOT_FOUND, "ポイント要求が見つかりません");
            }

            if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
                &mut tx,
                season_id,
                "point_request",
                to_fid,
                Some(&from_member_uids),
            )
            .await
            {
                return api_internal_err("ポイント要求通知既読化失敗", e);
            }

            let log_msg = format!(
                "「{to_name}」の要求に応じ {amount}{point_unit} 支払"
            );
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &role.username, from_fid, "diplomacy", &log_msg)
                    .with_target(to_fid),
            )
            .await
            {
                return api_internal_err("ポイント要求承認ログ記録失敗", e);
            }

            let notif_msg = format!(
                "「{from_name}」が「{to_name}」のポイント要求（{amount}{point_unit}）を承認し、支払いが完了しました"
            );
            let notifs = AppState::build_bulk_user_notifications(
                &party_uids,
                "diplomacy",
                "ポイント要求承認",
                &notif_msg,
                None,
                None,
                Some(uid),
            );
            if let Err(e) =
                crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &notifs).await
            {
                return api_internal_err("ポイント要求承認通知保存失敗", e);
            }

            if let Err(e) = tx.commit().await {
                return api_internal_err("ポイント要求承認TXコミット失敗", e);
            }
            state.invalidate_factions_only_cache();
            state.invalidate_diplomacy_cache();
            state.broadcast_event_frame(encode_event_json(
                &serde_json::json!({
                    "type": "faction_points_updated",
                    "faction_id": from_fid,
                    "affected_faction_ids": [from_fid, to_fid],
                })
                .to_string(),
            ));
            // 本文は履歴にのみ保存し、双方に履歴と外交の再取得を一度だけ促す。
            if !party_uids.is_empty() {
                state.send_event_to_users(
                    &party_uids,
                    encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON),
                );
            }
            state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
            drop(action_guard);

            Json(serde_json::json!({
                "ok": true,
                "accepted": true,
                "amount": amount,
            }))
            .into_response()
        } else {
            let del = match sqlx::query(
                "DELETE FROM point_transfer_proposals WHERE id = ? AND season_id = ?",
            )
            .bind(proposal_id)
            .bind(season_id)
            .execute(&mut *tx)
            .await
            {
                Ok(r) => r,
                Err(e) => return api_internal_err("ポイント要求却下削除失敗", e),
            };
            if del.rows_affected() != 1 {
                return api_err(StatusCode::NOT_FOUND, "ポイント要求が見つかりません");
            }

            if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
                &mut tx,
                season_id,
                "point_request",
                to_fid,
                Some(&from_member_uids),
            )
            .await
            {
                return api_internal_err("ポイント要求通知既読化失敗", e);
            }

            let log_msg = format!(
                "「{to_name}」の支払要求（{amount}{point_unit}）を却下"
            );
            if let Err(e) = insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, uid, &role.username, from_fid, "diplomacy", &log_msg)
                    .with_target(to_fid),
            )
            .await
            {
                return api_internal_err("ポイント要求却下ログ記録失敗", e);
            }

            let notif_msg = format!(
                "「{from_name}」が「{to_name}」からのポイント要求（{amount}{point_unit}）を却下しました"
            );
            let notifs = AppState::build_bulk_user_notifications(
                &party_uids,
                "diplomacy",
                "ポイント要求却下",
                &notif_msg,
                None,
                None,
                Some(uid),
            );
            if let Err(e) =
                crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &notifs).await
            {
                return api_internal_err("ポイント要求却下通知保存失敗", e);
            }

            if let Err(e) = tx.commit().await {
                return api_internal_err("ポイント要求却下TXコミット失敗", e);
            }
            state.invalidate_diplomacy_cache();
            // 本文は履歴にのみ保存し、双方に履歴と外交の再取得を一度だけ促す。
            if !party_uids.is_empty() {
                state.send_event_to_users(
                    &party_uids,
                    encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON),
                );
            }
            state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
            drop(action_guard);

            Json(serde_json::json!({
                "ok": true,
                "accepted": false,
            }))
            .into_response()
        }
    })
    .await
}

/// 送信済みの勢力ポイント要求を取り下げる（要求元勢力の勢力主・副主限定）
pub async fn cancel_point_proposal(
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
        if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求取り下げ") {
            return r;
        }

        let season_id = state.current_season_id();
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ポイント要求取り下げTX開始失敗", e),
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "ポイント要求取り下げ") {
            return r;
        }

        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id <= 0
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "ポイント要求の取り下げ権限がありません");
        }
        let op_fid = role.faction_id;

        let prop_row: Option<(i64, i64, i64)> = match sqlx::query_as(
            "SELECT from_faction_id, to_faction_id, amount FROM point_transfer_proposals WHERE id = ? AND season_id = ?",
        )
        .bind(proposal_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("ポイント要求取得失敗", e),
        };
        let Some((from_fid, to_fid, _amount)) = prop_row else {
            return api_err(StatusCode::NOT_FOUND, "ポイント要求が見つかりません");
        };
        if to_fid != op_fid {
            return api_err(StatusCode::FORBIDDEN, "自勢力が送信したポイント要求ではありません");
        }

        let del = match sqlx::query(
            "DELETE FROM point_transfer_proposals WHERE id = ? AND season_id = ?",
        )
        .bind(proposal_id)
        .bind(season_id)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("ポイント要求削除失敗", e),
        };
        if del.rows_affected() != 1 {
            return api_err(StatusCode::NOT_FOUND, "ポイント要求が見つかりません");
        }

        let (_, from_name) =
            match collect_faction_names_pair_ex(&mut *tx, season_id, op_fid, from_fid).await {
                Ok(n) => n,
                Err(resp) => return resp,
            };
        let from_member_uids = match collect_faction_member_uids_ex(&mut *tx, from_fid).await {
            Ok(u) => u,
            Err(resp) => return resp,
        };
        if let Err(e) = crate::db::mark_action_notifications_read_in_tx(
            &mut tx,
            season_id,
            "point_request",
            op_fid,
            Some(&from_member_uids),
        )
        .await
        {
            return api_internal_err("ポイント要求通知既読化失敗", e);
        }

        let log_msg = format!("「{from_name}」への支払要求を取下");
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &role.username, op_fid, "diplomacy", &log_msg)
                .with_target(from_fid),
        )
        .await
        {
            return api_internal_err("ポイント要求取り下げログ記録失敗", e);
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("ポイント要求取り下げTXコミット失敗", e);
        }
        state.invalidate_diplomacy_cache();
        if !from_member_uids.is_empty() {
            state.send_event_to_users(
                &from_member_uids,
                encode_event_json(POINT_REQUEST_NOTICE_EVENT_JSON),
            );
        }
        if let Ok(party_uids) =
            collect_two_factions_member_uids_ex(&state.pool, op_fid, from_fid).await
        {
            if !party_uids.is_empty() {
                state.send_event_to_users(
                    &party_uids,
                    encode_event_json(DIPLOMACY_UPDATED_EVENT_JSON),
                );
            }
        }
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        drop(action_guard);

        Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct AutoApChargePayload {
    pub enabled: bool,
    pub reserve: i64,
    pub generation: String,
    pub expected_version: Option<String>,
    pub expected_enabled: bool,
    pub expected_reserve: i64,
}

pub async fn set_auto_ap_charge(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<AutoApChargePayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = validate_faction_id_u16(faction_id) {
        return r;
    }
    if !(0..=9_007_199_254_740_991).contains(&payload.reserve) {
        return api_err(StatusCode::BAD_REQUEST, "温存ポイントが範囲外です");
    }
    run_uncancellable_mutation(async move {
        let _guard = state.action_mutex.lock().await;
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("自動APチャージ設定TX開始失敗", e),
        };
        if let Err(r) = verify_write_session(&mut tx, &headers, uid).await {
            return r;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "自動APチャージ設定") {
            return r;
        }
        let season_id = state.current_season_id();
        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(r) => return r,
        };
        if let Err(r) = verify_faction_update_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id != faction_id || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "APチャージ操作の権限がありません");
        }
        if payload.generation != state.persistent_board_generation.load(Ordering::Acquire).to_string() {
            return api_err(StatusCode::CONFLICT, "盤面が変更されました。再読み込みしてください");
        }
        match sqlx::query(
            "UPDATE factions SET auto_ap_charge=?, auto_ap_reserve=?,
                 auto_ap_version=auto_ap_version + (auto_ap_charge<>? OR auto_ap_reserve<>?)
             WHERE id=? AND season_id=? AND is_extinct=0 AND auto_ap_charge=? AND auto_ap_reserve=? AND auto_ap_version=?",
        )
        .bind(payload.enabled).bind(payload.reserve)
        .bind(payload.enabled).bind(payload.reserve)
        .bind(faction_id).bind(season_id)
        .bind(payload.expected_enabled).bind(payload.expected_reserve)
        .bind(payload.expected_version.as_deref().and_then(|v| v.parse::<i64>().ok()))
        .execute(&mut *tx).await {
            Ok(r) if r.rows_affected() == 1 => {}
            Ok(_) => return api_err(StatusCode::CONFLICT, "勢力の状態や自動APチャージ設定が変わりました。再確認してください"),
            Err(e) => return api_internal_err("自動APチャージ設定失敗", e),
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("自動APチャージ設定保存失敗", e);
        }
        let event = serde_json::json!({
            "type": "faction_points_updated", "faction_id": faction_id,
            "affected_faction_ids": [faction_id],
        });
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
        Json(serde_json::json!({"ok": true})).into_response()
    }).await
}

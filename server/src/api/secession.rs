use super::*;
use crate::db::{insert_player_log, PlayerLogInput};
use factions::{
    dispatch_invalidated_join_requests_ws,
    get_faction_create_cooldown_ticks_ex,
    invalidate_pending_join_requests_on_join_tx, set_faction_create_cooldown_tx,
};

// ============================================================
// 分離独立（自記録マスからの新勢力樹立・自動開戦）API
// ============================================================

#[derive(Deserialize)]
pub struct SecedePayload {
    pub name: String,
    pub color_id: i64,
    pub expected_ap_cost: Option<u32>,
    #[serde(default)]
    pub confirmation_token: Option<String>,
}

/// 分離独立の持ち出し率レンジを盤面計算と同じ規則（1..=100、昇順）に正規化する。
pub(crate) fn normalized_secession_pct(min_pct: u8, max_pct: u8) -> (u8, u8) {
    let p1 = min_pct.clamp(1, 100);
    let p2 = max_pct.clamp(1, 100);
    (p1.min(p2), p1.max(p2))
}

/// プレビュー確認をセッション・シーズン・本人・所属勢力・持ち出し率上下限・表示持ち出しマス範囲にひもづける検証トークンを生成する。
#[allow(clippy::too_many_arguments)]
pub(crate) fn secession_confirmation_token(
    session_token: &str,
    season_id: i64,
    uid: i64,
    faction_id: i64,
    min_pct: u8,
    max_pct: u8,
    estimated_min_secede_cells: u32,
    estimated_max_secede_cells: u32,
) -> String {
    let (lo_pct, hi_pct) = normalized_secession_pct(min_pct, max_pct);
    hash_session_token(&format!(
        "secede:v3:{session_token}:{season_id}:{uid}:{faction_id}:{lo_pct}:{hi_pct}:{estimated_min_secede_cells}:{estimated_max_secede_cells}"
    ))
}

#[allow(clippy::too_many_arguments)]
fn matches_secession_confirmation(
    provided: Option<&str>,
    session_token: &str,
    season_id: i64,
    uid: i64,
    faction_id: i64,
    min_pct: u8,
    max_pct: u8,
    estimated_min_secede_cells: u32,
    estimated_max_secede_cells: u32,
) -> bool {
    provided.is_some_and(|p| {
        p.as_bytes()
            == secession_confirmation_token(
                session_token,
                season_id,
                uid,
                faction_id,
                min_pct,
                max_pct,
                estimated_min_secede_cells,
                estimated_max_secede_cells,
            )
            .as_bytes()
    })
}

// 新勢力には既存の同盟・不可侵・停戦がない。元勢力とその同盟、宗主国が
// 即時参戦し、宗主国の同盟員だけが任意参戦になる。重複時は即時を優先。
type DefenseRoster = Vec<(i64, String, bool)>;

async fn defense_roster(
    db: &mut sqlx::SqliteConnection, season: i64, origin: i64,
) -> Result<DefenseRoster, sqlx::Error> {
    sqlx::query_as(
        "WITH suzerain AS (
            SELECT f.id FROM protectorates p JOIN factions f
              ON f.season_id=p.season_id AND f.id=p.suzerain_faction_id AND f.is_extinct=0
            WHERE p.season_id=?1 AND p.protectorate_faction_id=?2
         ), immediate AS (
            SELECT ?2 AS id UNION SELECT id FROM suzerain UNION
            SELECT faction_id FROM alliance_members WHERE season_id=?1 AND alliance_id=(
                SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2)
         )
         SELECT id, name, id IN immediate FROM factions
         WHERE season_id=?1 AND is_extinct=0 AND (id IN immediate OR id IN (
            SELECT faction_id FROM alliance_members WHERE season_id=?1 AND alliance_id=(
                SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id IN suzerain)
         )) ORDER BY id"
    ).bind(season).bind(origin).fetch_all(db).await
}

// 初期世代では旧形式を維持し、再生成後は再採番された同一IDへの流用を防ぐ。
fn board_session(session: &str, persistent: i64) -> String {
    if persistent == 0 {
        return session.to_owned();
    }
    hash_session_token(&format!("secede:board:{persistent}:{session}"))
}

fn confirmation_session(session: &str, roster: &DefenseRoster) -> String {
    if roster.len() == 1 {
        return session.to_owned();
    }
    hash_session_token(&format!("secede:defense:{session}:{roster:?}"))
}

fn unmet_requirement(
    rules: &crate::board::GameRulesConfig,
    largest_cluster: u32,
    membership_ticks: Option<i64>,
    ap: i64,
) -> Option<String> {
    if largest_cluster < rules.secession_min_cluster {
        return Some(format!("自分の塗り記録が8方向で{}マス以上つながっている必要があります", rules.secession_min_cluster));
    }
    if let Some(elapsed) = membership_ticks {
        let remaining = i64::from(rules.secession_min_ticks) - elapsed;
        if remaining > 0 {
            return Some(format!("加入からの所属期間が不足しています（あと{remaining} Tick）"));
        }
    }
    if ap < i64::from(rules.secession_ap_cost) {
        return Some(format!("分離独立には{} APが必要です", rules.secession_ap_cost));
    }
    None
}

/// 分離独立の事前見積もりと実行可否を返す
pub async fn preview_secession(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let Some(session_token) = extract_token(&headers) else {
        return api_err(StatusCode::UNAUTHORIZED, "ログインが必要です");
    };
    let orig_fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let Ok(uid_u32) = u32::try_from(uid) else {
        return api_err(StatusCode::BAD_REQUEST, "ユーザーIDが範囲外です");
    };

    let _lifecycle = state.season_lifecycle_lock.read().await;
    let version = FactionReadVersion::capture(&state);
    let season_id = version.season_id;
    let persistent = state.persistent_board_generation.load(Ordering::Acquire);
    // レート制限時のキャッシュと照合し、見積もりの全条件を同一時点で読む。
    let mut tx = match faction_read_session(&state, &headers).await {
        Ok((verified, tx)) if verified == uid => tx,
        Ok(_) => return api_err(StatusCode::UNAUTHORIZED, "再ログインしてください"),
        Err(r) => return r,
    };
    let row = match sqlx::query(
        r#"
        SELECT u.faction_id AS user_faction_id, f.id AS faction_exists_id, f.leader_user_id,
               f.is_extinct AS faction_is_extinct,
               u.ap, CASE WHEN fm.user_id IS NULL THEN 0 ELSE clock.ticks - fm.joined_tick END AS membership_ticks
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.user_id = u.id AND fm.faction_id = u.faction_id
        JOIN membership_clock clock ON clock.id = 1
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
        Err(e) => return api_internal_err("分離独立プレビュー確認失敗", e),
    };

    let user_fid: i64 = row.get("user_faction_id");
    let faction_exists_id: Option<i64> = row.try_get("faction_exists_id").ok();
    let leader_opt: Option<i64> = row.try_get("leader_user_id").ok();
    let faction_is_extinct: i64 = row.try_get::<Option<i64>, _>("faction_is_extinct").ok().flatten().unwrap_or(0);
    if faction_exists_id.is_none() {
        return api_err(StatusCode::NOT_FOUND, "指定された勢力が見つかりません");
    }
    if user_fid != faction_id {
        return api_err(StatusCode::FORBIDDEN, "この勢力に所属していません");
    }
    if faction_is_extinct != 0 {
        return api_err(StatusCode::CONFLICT, "滅亡確定済みの勢力からは分離独立できません");
    }

    let cooldown_remaining_ticks =
        match get_faction_create_cooldown_ticks_ex(&mut *tx, season_id, uid).await {
            Ok(rem) => rem,
            Err(r) => return r,
        };

    let roster = match defense_roster(&mut tx, season_id, faction_id).await {
        Ok(r) => r,
        Err(e) => return api_internal_err("独立時の交戦先取得失敗", e),
    };
    if let Err(e) = tx.commit().await {
        return api_internal_err("分離独立見積もりの読み取り終了失敗", e);
    }
    drop(_lifecycle);

    let rules_cfg = state.current_game_rules();
    let Ok(diag_permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "盤面評価処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let is_leader = leader_opt == Some(uid);
    let board_lock = Arc::clone(&state.board);
    let preview = match tokio::task::spawn_blocking(move || {
        let _diag_permit = diag_permit;
        board_lock.read().preview_secession(
            orig_fid_u16,
            uid_u32,
            rules_cfg.secession_territory_min_pct,
            rules_cfg.secession_territory_max_pct,
        )
    })
    .await
    {
        Ok(p) => p,
        Err(e) => return api_internal_err("分離独立プレビュー計算タスク失敗", e),
    };
    let membership_ticks: Option<i64> = row.get("membership_ticks");
    let ap: i64 = row.get("ap");
    let phase = state.current_phase();
    let (can_secede, block_reason): (bool, Option<String>) = match phase {
        SeasonPhase::Preparation => (
            false,
            Some("準備フェーズ中は分離独立できません".to_string()),
        ),
        SeasonPhase::Frozen => (
            false,
            Some("凍結フェーズ中は分離独立できません".to_string()),
        ),
        SeasonPhase::Active => {
            if is_leader {
                (
                    false,
                    Some("勢力主は分離独立できません（移譲後に実行してください）".to_string()),
                )
            } else if preview.secedable_cells == 0 {
                (
                    false,
                    Some("この勢力内に自分が塗ったマスがありません".to_string()),
                )
            } else if !preview.can_secede {
                let reason = if preview.protected_third_party_core_count > 0
                    && preview.fixed_core_count == 0
                    && preview.random_core_candidate_count == 0
                {
                    "第三勢力の旧中核履歴が残っているマスしかなく、中核化できないため分離独立できません"
                } else {
                    "元勢力に最低1領土・1中核を残しつつ新勢力の中核を確保できないため分離独立できません"
                };
                (false, Some(reason.to_string()))
            } else if cooldown_remaining_ticks > 0 {
                (
                    false,
                    Some(format!(
                        "勢力設立・分離独立のインターバル中のため、あと{} Tick お待ちください",
                        cooldown_remaining_ticks
                    )),
                )
            } else if let Some(reason) = unmet_requirement(&rules_cfg, preview.largest_cluster, membership_ticks, ap) {
                (false, Some(reason))
            } else {
                (true, None)
            }
        }
    };

    // ルールだけの更新では盤面の世代は進まない。見積もりに使った条件を照合する。
    let current = state.game_rules.read();
    if current.secession_territory_min_pct != rules_cfg.secession_territory_min_pct
        || current.secession_territory_max_pct != rules_cfg.secession_territory_max_pct
        || current.secession_min_cluster != rules_cfg.secession_min_cluster
        || current.secession_min_ticks != rules_cfg.secession_min_ticks
        || current.secession_ap_cost != rules_cfg.secession_ap_cost
    {
        return api_err(StatusCode::CONFLICT, "分離独立のルールが更新されました。再取得してください");
    }
    if !version.unchanged(&state) {
        return api_err(StatusCode::CONFLICT, "盤面が更新されました。再取得してください");
    }
    let confirmation_token = secession_confirmation_token(
        &confirmation_session(&board_session(&session_token, persistent), &roster),
        season_id,
        uid,
        faction_id,
        preview.secession_min_pct,
        preview.secession_max_pct,
        preview.estimated_min_secede_cells,
        preview.estimated_max_secede_cells,
    );
    Json(serde_json::json!({
        "confirmation_token": confirmation_token,
        "defenders": roster.iter().map(|(id, name, immediate)| serde_json::json!({
            "id": id, "name": name, "immediate": immediate
        })).collect::<Vec<_>>(),
        "board_generation": format!("{season_id}:{}", version.map),
        "board_id": format!("{season_id}:{persistent}"),
        "largest_cluster": preview.largest_cluster,
        "membership_ticks": membership_ticks,
        "ap": ap,
        "secession_min_cluster": rules_cfg.secession_min_cluster,
        "secession_min_ticks": rules_cfg.secession_min_ticks,
        "secession_ap_cost": rules_cfg.secession_ap_cost,
        "is_leader": is_leader,
        "secedable_cells": preview.secedable_cells,
        "secession_min_pct": preview.secession_min_pct,
        "secession_max_pct": preview.secession_max_pct,
        "estimated_min_secede_cells": preview.estimated_min_secede_cells,
        "estimated_max_secede_cells": preview.estimated_max_secede_cells,
        "fixed_core_count": preview.fixed_core_count,
        "random_core_candidate_count": preview.random_core_candidate_count,
        "protected_third_party_core_count": preview.protected_third_party_core_count,
        "max_cluster_random_candidates": preview.max_cluster_random_candidates,
        "origin_remaining_territory": preview.origin_remaining_territory,
        "origin_remaining_cores": preview.origin_remaining_cores,
        "origin_had_cores": preview.origin_had_cores,
        "origin_would_extinct": preview.origin_would_extinct,
        "cooldown_remaining_ticks": cooldown_remaining_ticks,
        "can_secede": can_secede,
        "block_reason": block_reason,
    }))
    .into_response()
}

/// 自分の記録マスをもって現勢力から分離独立し、元勢力と自動開戦する
pub async fn secede_from_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<SecedePayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let Some(session_token) = extract_token(&headers) else {
        return api_err(StatusCode::UNAUTHORIZED, "ログインが必要です");
    };
    let orig_fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let Ok(uid_u32) = u32::try_from(uid) else {
        return api_err(StatusCode::BAD_REQUEST, "ユーザーIDが範囲外です");
    };

    let max_len = state.current_faction_name_max_len();
    let name = match validate_display_name(&payload.name, 1, max_len, "勢力名") {
        Ok(n) => n,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    if !(0..crate::palette::PALETTE_SIZE as i64).contains(&payload.color_id) {
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力カラーIDは 0..255 で指定してください",
        );
    }
    let color_id_u8 = payload.color_id as u8;

    super::run_uncancellable_mutation(async move {
    let expected_board = headers.get("x-secession-board-id");
    // 塗り履歴のない一般メンバーは盤面計画や全操作の直列化を避ける。
    if !state.board.read().has_painted_user(uid_u32) {
        let persistent = state.persistent_board_generation.load(Ordering::Acquire);
        if expected_board.is_some_and(|v| v.as_bytes() != format!("{}:{persistent}", state.current_season_id()).as_bytes()) {
            return api_err(StatusCode::CONFLICT, "盤面が更新されました。分離独立の条件を再確認してください");
        }
        let season = state.current_season_id();
        let fast_rules = state.current_game_rules();
        if let Ok(role) = fetch_user_faction_role_ex(&state.pool, season, uid).await {
            if role.faction_id == faction_id && !role.is_leader
                && state.current_phase() == SeasonPhase::Active
                && payload.expected_ap_cost == Some(fast_rules.secession_ap_cost)
                && matches_secession_confirmation(
                    payload.confirmation_token.as_deref(),
                    &board_session(&session_token, persistent),
                    season,
                    uid,
                    faction_id,
                    fast_rules.secession_territory_min_pct,
                    fast_rules.secession_territory_max_pct,
                    0,
                    0,
                )
                && !state.board.read().has_painted_user(uid_u32)
            {
                return api_err(StatusCode::BAD_REQUEST, "この勢力内に自分が塗ったマスがないため分離独立できません");
            }
        }
    }
    let action_guard = state.action_mutex.lock().await;
    let persistent = state.persistent_board_generation.load(Ordering::Acquire);
    let board_id = format!("{}:{persistent}", state.current_season_id());
    if expected_board.is_some_and(|v| v.as_bytes() != board_id.as_bytes()) {
        return api_err(StatusCode::CONFLICT, "盤面が更新されました。分離独立の条件を再確認してください");
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "分離独立") {
        return r;
    }

    let rules_cfg = state.current_game_rules();
    if payload.expected_ap_cost != Some(rules_cfg.secession_ap_cost) {
        return api_err(StatusCode::CONFLICT, "分離独立の消費APを再確認してから実行してください");
    }
    let season_id = state.current_season_id();
    let (planned_min_pct, planned_max_pct) = normalized_secession_pct(
        rules_cfg.secession_territory_min_pct,
        rules_cfg.secession_territory_max_pct,
    );
    if payload
        .confirmation_token
        .as_deref()
        .is_none_or(|t| t.is_empty())
    {
        return api_err(
            StatusCode::CONFLICT,
            "確認時の条件・アカウント・セッション・所属が一致しないため、分離独立の条件を再確認してから実行してください",
        );
    }
    let now = crate::db::now_rfc3339();

    let auth_row = match sqlx::query(
        r#"
        SELECT u.username, u.faction_id AS user_faction_id,
               f.id AS faction_exists_id, f.name AS orig_faction_name, f.leader_user_id,
               f.is_extinct AS faction_is_extinct,
               u.ap, CASE WHEN fm.user_id IS NULL THEN 0 ELSE clock.ticks - fm.joined_tick END AS membership_ticks
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.user_id = u.id AND fm.faction_id = u.faction_id
        JOIN membership_clock clock ON clock.id = 1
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
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("分離独立所属確認失敗", e),
    };

    let username: String = auth_row.get("username");
    let user_fid: i64 = auth_row.get("user_faction_id");
    let faction_exists_id: Option<i64> = auth_row.try_get("faction_exists_id").ok();
    let orig_faction_name: String = auth_row
        .try_get::<Option<String>, _>("orig_faction_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| format!("勢力#{}", faction_id));
    let leader_opt: Option<i64> = auth_row.try_get("leader_user_id").ok();
    let faction_is_extinct: i64 = auth_row.try_get::<Option<i64>, _>("faction_is_extinct").ok().flatten().unwrap_or(0);

    if faction_exists_id.is_none() {
        return api_err(StatusCode::NOT_FOUND, "指定された勢力が見つかりません");
    }
    if user_fid != faction_id {
        return api_err(StatusCode::FORBIDDEN, "この勢力に所属していません");
    }
    if faction_is_extinct != 0 {
        return api_err(StatusCode::CONFLICT, "滅亡確定済みの勢力からは分離独立できません");
    }
    if leader_opt == Some(uid) {
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力主は分離独立できません（移譲後に実行してください）",
        );
    }
    let create_cooldown_remain =
        match get_faction_create_cooldown_ticks_ex(&state.pool, season_id, uid).await {
            Ok(rem) => rem,
            Err(r) => return r,
        };
    if create_cooldown_remain > 0 {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "勢力設立・分離独立のインターバル中のため、あと{} Tick お待ちください",
                create_cooldown_remain
            ),
        );
    }

    if !state.secede_attempt_limiter.check_and_consume(&uid.to_string()) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "短時間に分離独立の試行が多すぎます。しばらく待ってから再試行してください",
        );
    }
    let conflict_exists: bool = match sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM factions WHERE season_id = ? AND (name = ? OR color_id = ?) LIMIT 1",
    )
    .bind(season_id)
    .bind(&name)
    .bind(payload.color_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt.is_some(),
        Err(e) => return api_internal_err("分離独立勢力名重複確認失敗", e),
    };
    if conflict_exists {
        return api_err(
            StatusCode::CONFLICT,
            "勢力名または勢力カラーが他の勢力と重複しています",
        );
    }

    // DB 書き込みロック (BEGIN IMMEDIATE) を保持したまま計算しないよう、先にブロッキングプールで盤面計画と塗りプレイヤーチャンク抽出を済ませる
    let placeholder_fid = if orig_fid_u16 == u16::MAX {
        u16::MAX - 1
    } else {
        u16::MAX
    };
    let board_lock = Arc::clone(&state.board);
    let membership_ticks = auth_row.get("membership_ticks");
    let ap = auth_row.get("ap");
    let confirm_token_for_plan = payload.confirmation_token.clone();
    let roster = {
        let mut conn = match state.pool.acquire().await {
            Ok(c) => c,
            Err(e) => return api_internal_err("独立時の交戦先接続失敗", e),
        };
        match defense_roster(&mut conn, season_id, faction_id).await {
            Ok(r) => r,
            Err(e) => return api_internal_err("独立時の交戦先取得失敗", e),
        }
    };
    let confirmed_session = confirmation_session(&board_session(&session_token, persistent), &roster);
    let session_token_for_plan = confirmed_session.clone();
    let plan_task = tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        let analysis = board.analyze_secession(orig_fid_u16, uid_u32);
        let preview = crate::board::Board::build_secession_preview(
            &analysis,
            rules_cfg.secession_territory_min_pct,
            rules_cfg.secession_territory_max_pct,
        );
        if preview.secedable_cells == 0 {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "この勢力内に自分が塗ったマスがないため分離独立できません",
            ));
        }
        if !preview.can_secede {
            let reason = if preview.protected_third_party_core_count > 0
                && preview.fixed_core_count == 0
                && preview.random_core_candidate_count == 0
            {
                "第三勢力の旧中核履歴が残っているマスしかなく、中核化できないため分離独立できません"
            } else {
                "元勢力に最低1領土・1中核を残しつつ新勢力の中核を確保できないため分離独立できません"
            };
            return Err(api_err(StatusCode::CONFLICT, reason));
        }
        if !matches_secession_confirmation(
            confirm_token_for_plan.as_deref(),
            &session_token_for_plan,
            season_id,
            uid,
            faction_id,
            planned_min_pct,
            planned_max_pct,
            preview.estimated_min_secede_cells,
            preview.estimated_max_secede_cells,
        ) {
            return Err(api_err(
                StatusCode::CONFLICT,
                "独立で持ち出せるマス数の範囲または確認条件が変わったため、分離独立の条件を再確認してから実行してください",
            ));
        }
        if let Some(reason) = unmet_requirement(&rules_cfg, preview.largest_cluster, membership_ticks, ap) {
            return Err(api_err(StatusCode::CONFLICT, reason));
        }
        let estimated_min_cells = preview.estimated_min_secede_cells;
        let estimated_max_cells = preview.estimated_max_secede_cells;
        let mut rng = rand::thread_rng();
        board
            .plan_secession_from_analysis(
                &analysis,
                orig_fid_u16,
                placeholder_fid,
                color_id_u8,
                rules_cfg.secession_territory_min_pct,
                rules_cfg.secession_territory_max_pct,
                &mut rng,
            )
            .map(|plan| {
                let p_payloads = if plan.cleared_painter_diffs.is_empty() {
                    Vec::new()
                } else {
                    board.extract_painter_chunks_bytes_with_diffs(&plan.cleared_painter_diffs)
                };
                let p_cids: Vec<usize> = p_payloads.iter().map(|(c, _)| *c).collect();
                let payloads = board.extract_chunks_bytes_with_diffs(&plan.diffs);
                let cids: Vec<_> = payloads.iter().map(|(cid, _)| *cid).collect();
                // 仮IDの全体検索を避け、独立対象セルの書き込み位置だけを記録する。
                let mut positions = vec![0; board.total_chunks];
                for (i, &cid) in cids.iter().enumerate() {
                    positions[cid] = i;
                }
                let patches: Vec<_> = plan.diffs.iter().map(|&(x, y, _)| {
                    use crate::board::CHUNK_SIZE;
                    let (x, y) = (x as usize, y as usize);
                    let local = (y % CHUNK_SIZE) * CHUNK_SIZE + x % CHUNK_SIZE;
                    (positions[board.chunk_id(x, y)], local * 8 + 4)
                }).collect();
                (plan, p_payloads, p_cids, payloads, cids, patches, estimated_min_cells, estimated_max_cells)
            })
            .map_err(|msg| api_err(StatusCode::CONFLICT, msg))
    })
    .await;
    let plan_res = match plan_task {
        Ok(res) => res,
        Err(e) => return api_internal_err("分離独立計画タスク失敗", e),
    };
    let (
        mut plan,
        painter_payloads,
        saved_painter_cids,
        mut chunk_payloads,
        saved_cids,
        patches,
        estimated_min_cells,
        estimated_max_cells,
    ) = match plan_res {
        Ok(res) => res,
        Err(resp) => return resp,
    };

    // ルール上の最大設定値以上を記録し、後から initial_core_quota を引き上げても初期中核枠が復活しないようにする
    let initial_core_used = rules_cfg
        .initial_core_quota
        .max(crate::board::MAX_INITIAL_CORE_QUOTA) as i64;
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("分離独立TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "分離独立") {
        return r;
    }
    // プレビュー確認時の持ち出し率・消費AP・ユーザー・セッション・所属との一致を書き込みTX内で再照合する
    let current_season_id = state.current_season_id();
    let stored_generation = match sqlx::query_scalar::<_, String>(
        "SELECT value FROM game_settings WHERE key = 'entity_generation'",
    ).fetch_optional(&mut *tx).await {
        Ok(Some(value)) => value.trim().parse::<i64>().ok(),
        Ok(None) => Some(0),
        Err(e) => return api_internal_err("盤面世代の確認失敗", e),
    };
    if stored_generation != Some(persistent) {
        return api_err(StatusCode::CONFLICT, "盤面が更新されました。分離独立の条件を再確認してください");
    }
    let current_rules = state.current_game_rules();
    if current_rules.secession_ap_cost != rules_cfg.secession_ap_cost
        || payload.expected_ap_cost != Some(current_rules.secession_ap_cost)
    {
        return api_err(StatusCode::CONFLICT, "分離独立の消費APを再確認してから実行してください");
    }
    let (current_min_pct, current_max_pct) = normalized_secession_pct(
        current_rules.secession_territory_min_pct,
        current_rules.secession_territory_max_pct,
    );
    if current_season_id != season_id
        || current_min_pct != planned_min_pct
        || current_max_pct != planned_max_pct
        || !matches_secession_confirmation(
            payload.confirmation_token.as_deref(),
            &confirmed_session,
            current_season_id,
            uid,
            faction_id,
            current_min_pct,
            current_max_pct,
            estimated_min_cells,
            estimated_max_cells,
        )
    {
        return api_err(
            StatusCode::CONFLICT,
            "確認時の条件・アカウント・セッション・所属が一致しないため、分離独立の条件を再確認してから実行してください",
        );
    }
    let tx_member_row = match sqlx::query(
        r#"
        SELECT u.faction_id AS user_faction_id, f.id AS faction_exists_id, f.leader_user_id, f.is_extinct AS faction_is_extinct
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(current_season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("分離独立TX内所属確認失敗", e),
    };
    let tx_user_fid: i64 = tx_member_row.get("user_faction_id");
    let tx_faction_exists: Option<i64> = tx_member_row.try_get("faction_exists_id").ok();
    let tx_leader: Option<i64> = tx_member_row.try_get("leader_user_id").ok();
    let tx_is_extinct: i64 = tx_member_row.try_get::<Option<i64>, _>("faction_is_extinct").ok().flatten().unwrap_or(0);
    if tx_faction_exists.is_none() || tx_user_fid != faction_id || tx_leader == Some(uid) {
        return api_err(
            StatusCode::CONFLICT,
            "確認時のアカウント・セッション・所属が一致しないため、分離独立の条件を再確認してから実行してください",
        );
    }
    if tx_is_extinct != 0 {
        return api_err(StatusCode::CONFLICT, "滅亡確定済みの勢力からは分離独立できません");
    }
    let ins_res = sqlx::query(
        r#"
        INSERT INTO factions (
            season_id, name, color_id, leader_user_id,
            initial_core_used, territory_count, core_count, ever_had_territory, allow_member_recolor, protection_remaining_ticks, created_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, 0, ?)
        "#,
    )
    .bind(season_id)
    .bind(&name)
    .bind(payload.color_id)
    .bind(uid)
    .bind(initial_core_used)
    .bind(plan.seceded_cell_count as i64)
    .bind(plan.new_core_count as i64)
    .bind(&now)
    .execute(&mut *tx)
    .await;

    let new_fid = match ins_res {
        Ok(r) => r.last_insert_rowid(),
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                return api_err(
                    StatusCode::CONFLICT,
                    "勢力名または勢力カラーが他の勢力と重複しています",
                );
            }
            return api_internal_err("分離独立勢力作成失敗", e);
        }
    };
    let Ok(new_fid_u16) = u16::try_from(new_fid) else {
        let _ = tx.rollback().await;
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力IDの上限に達したため分離独立できません",
        );
    };
    if new_fid_u16 == 0 || new_fid_u16 > crate::board::MAX_FACTION_ID {
        let _ = tx.rollback().await;
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力IDの上限に達したため分離独立できません",
        );
    }

    plan.remap_new_faction_id(new_fid_u16);
    let fid_bytes = new_fid_u16.to_le_bytes();
    for (i, offset) in patches {
        chunk_payloads[i].1[offset..offset + 2].copy_from_slice(&fid_bytes);
    }

    if let Err(e) =
        crate::db::upsert_faction_history_tx(&mut tx, season_id, new_fid, &name, payload.color_id)
            .await
    {
        return api_internal_err("分離独立勢力履歴登録失敗", e);
    }

    // 元勢力からの脱退と新勢力への参加・リーダー登録
    if let Err(e) =
        sqlx::query("DELETE FROM faction_members WHERE faction_id = ? AND user_id = ?")
            .bind(faction_id)
            .bind(uid)
            .execute(&mut *tx)
            .await
    {
        return api_internal_err("元勢力メンバー削除失敗", e);
    }

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO faction_members
        (faction_id, user_id, is_vice_leader, joined_at)
        VALUES (?, ?, 0, ?)
        "#,
    )
    .bind(new_fid)
    .bind(uid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("新勢力メンバー登録失敗", e);
    }

    let cost = i64::from(rules_cfg.secession_ap_cost);
    let remaining_ap = match sqlx::query_scalar::<_, i64>(concat!(
        "UPDATE users SET faction_id = ?, ap = ap - ?, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_sql!(),
        " WHERE id = ? AND faction_id = ? AND ap >= ? RETURNING ap"
    ))
    .bind(new_fid)
    .bind(cost)
    .bind(uid)
    .bind(faction_id)
    .bind(cost)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(balance)) => balance,
        Ok(None) => return api_err(StatusCode::CONFLICT, "分離独立に必要なAPが不足しています"),
        Err(e) => return api_internal_err("ユーザー勢力更新失敗", e),
    };

    if let Err(e) =
        crate::db::mark_user_action_notifications_read_in_tx(&mut tx, season_id, uid).await
    {
        return api_internal_err("分離独立に伴う通知既読化失敗", e);
    }

    let invalidated_notices = match invalidate_pending_join_requests_on_join_tx(
        &mut tx,
        uid,
        &username,
        new_fid,
        &name,
        season_id,
    )
    .await
    {
        Ok(n) => n,
        Err(r) => return r,
    };

    if let Err(resp) = set_faction_create_cooldown_tx(
        &mut tx,
        season_id,
        uid,
        rules_cfg.faction_create_cooldown_ticks,
    )
    .await
    {
        return resp;
    }

    if let Err(e) = sqlx::query(
        "UPDATE factions SET territory_count = ?, core_count = ? WHERE id = ? AND season_id = ?",
    )
    .bind(plan.origin_remaining_territory as i64)
    .bind(plan.origin_remaining_cores as i64)
    .bind(faction_id)
    .bind(season_id)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("元勢力統計更新失敗", e);
    }

    let ev_tick = i64::from(state.current_tick_number());
    let secede_tl_payload = serde_json::json!({
        "faction_id": new_fid,
        "origin_faction_id": faction_id,
        "name": name,
        "origin_name": orig_faction_name,
        "seceded_cells": plan.seceded_cell_count,
    });
    if let Err(e) = crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
        &mut *tx,
        season_id,
        ev_tick,
        "faction_seceded",
        Some(new_fid),
        Some(faction_id),
        &secede_tl_payload,
        &now,
    )
    .await
    {
        return api_internal_err("タイムラプス独立イベント記録失敗", e);
    }

    let (war, broken) = match crate::db::wars::declare_with_protection_changes(&mut tx,season_id,new_fid,faction_id,&now,ev_tick).await {
        Ok(w)=>w,Err(e)=>return api_internal_err("分離独立自動開戦登録失敗",e),
    };
    // 宣戦処理が実際に登録した防衛側の名簿をコミット前に照合する。
    let actual: DefenseRoster = match sqlx::query_as(
        "SELECT fid, name, joined FROM war_members WHERE war_id=? AND attacking=0 ORDER BY fid"
    ).bind(war).fetch_all(&mut *tx).await {
        Ok(r) => r,
        Err(e) => return api_internal_err("独立時の交戦先照合失敗", e),
    };
    if actual != roster {
        return api_err(StatusCode::CONFLICT, "独立時の交戦先が変わりました。再確認してください");
    }
    let recipients = match crate::db::wars::declaration_recipients(
        &mut tx, war, uid, new_fid, faction_id,
    ).await {
        Ok(r) => r,
        Err(e) => return api_internal_err("分離独立通知先取得失敗", e),
    };
    // 独立側の所属者は実行者のみで、通知の当事国には母国のメンバーだけが残る。
    let [orig_member_uids, _, defense_ally_uids, defense_suzerain_uids, defense_suzerain_ally_uids, _] =
        recipients.users;

    let mut pending_notifications = Vec::new();
    let mut pushes = Vec::new();
    if !orig_member_uids.is_empty() {
        let war_msg = format!(
            "{} が「{}」として分離独立し、「{}」と開戦しました",
            username, name, orig_faction_name
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &orig_member_uids, "war", "分離独立・開戦！", &war_msg, None, None, None,
        ));
        pushes.push((orig_member_uids, "分離独立・開戦！", war_msg, format!("secede-war-{}-{}", new_fid, faction_id)));
    }
    if !defense_ally_uids.is_empty() {
        let ally_msg = format!(
            "{} が侵略されました。停戦中の相手を除き自動参戦します。",
            orig_faction_name
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &defense_ally_uids, "war", "同盟国の防衛", &ally_msg, None, None, None,
        ));
        pushes.push((defense_ally_uids, "同盟国の防衛", ally_msg, format!("secede-ally-def-{}-{}", new_fid, faction_id)));
    }
    if !defense_suzerain_uids.is_empty() {
        let suz_msg = format!(
            "保護国「{}」から「{}」が分離独立し開戦しました。停戦中の場合を除き宗主国として自動参戦します。",
            orig_faction_name, name
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &defense_suzerain_uids, "war", "保護国の防衛", &suz_msg, None, None, None,
        ));
        pushes.push((defense_suzerain_uids, "保護国の防衛", suz_msg, format!("secede-suz-def-{}-{}", new_fid, faction_id)));
    }
    if !defense_suzerain_ally_uids.is_empty() {
        let suz_name_label = recipients
            .defender_suzerain_name
            .as_deref()
            .unwrap_or("宗主国");
        let ally_req_msg = format!(
            "同盟国「{}」の保護国「{}」が分離独立で開戦しました。勢力主・副主が任意参戦できます。",
            suz_name_label, orig_faction_name
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &defense_suzerain_ally_uids, "war", "防衛参戦要請", &ally_req_msg, None, None, None,
        ));
        pushes.push((defense_suzerain_ally_uids, "防衛参戦要請", ally_req_msg, format!("secede-suz-ally-{}-{}", new_fid, faction_id)));
    }
    if let Err(e) = crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &pending_notifications).await {
        return api_internal_err("通知履歴保存失敗", e);
    }

    let faction_summary = format!("「{}」から「{}」が独立", orig_faction_name, name);
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, new_fid, "faction", &faction_summary)
            .with_target(faction_id),
    )
    .await
    {
        return api_internal_err("分離独立の勢力ログ記録失敗", e);
    }

    let log_summary = format!(
        "「{}」から分離独立し「{}」設立・開戦（{}マス）",
        orig_faction_name, name, plan.seceded_cell_count
    );
    let hl_cells: Vec<[u16; 2]> = plan
        .seceded_coords
        .iter()
        .take(crate::db::MAX_LOG_HIGHLIGHT_CELLS)
        .map(|&(x, y)| [x, y])
        .collect();
    let hl_json = crate::db::serialize_highlight_cells(&hl_cells);
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, new_fid, "diplomacy", &log_summary).with_target(faction_id).with_visibility(crate::db::LOG_VISIBILITY_PUBLIC).with_cells(hl_json.as_deref()),
    )
    .await
    {
        return api_internal_err("分離独立行動ログ記録失敗", e);
    }

    if let Err(e) = crate::db::save_chunks_in_tx(&mut tx, season_id, &chunk_payloads).await {
        return api_internal_err("分離独立チャンク保存失敗", e);
    }
    if let Err(e) =
        crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &painter_payloads).await
    {
        return api_internal_err("分離独立塗りプレイヤーチャンク保存失敗", e);
    }

    // 分離独立で元勢力から新勢力へ領土が移ったことにより、進行中割譲提案・要求の対象領土がすべて失われた場合は自動解消する
    let has_pending_cessions = if !plan.seceded_coords.is_empty() {
        match crate::api::has_pending_cessions(&mut *tx, season_id, Some(faction_id)).await {
            Ok(v) => v,
            Err(e) => return api_internal_err("分離独立に伴う割譲提案確認失敗", e),
        }
    } else {
        false
    };
    let auto_cancelled_cessions = if has_pending_cessions {
        match crate::api::invalidate_transferred_cessions(
            &mut tx, season_id, &state, orig_fid_u16, &plan.seceded_coords, false,
        )
        .await
        {
            Ok(list) => list,
            Err(e) => return api_internal_err("分離独立に伴う割譲提案自動解消失敗", e),
        }
    } else {
        Vec::new()
    };

    let mut auto_cancel_notifs = Vec::new();
    for item in &auto_cancelled_cessions {
        item.append_notifications(&mut auto_cancel_notifs);
    }
    if !auto_cancel_notifs.is_empty() {
        if let Err(e) = crate::db::insert_user_notifications_in_tx(
            &mut tx,
            season_id,
            &auto_cancel_notifs,
        )
        .await
        {
            return api_internal_err("分離独立に伴う自動解消割譲の通知履歴保存失敗", e);
        }
    }

    // 分離独立で所有権・中核が変わるセルおよび周辺成分の包囲・補給切れ経過を同一TX内で同期する
    let sec_rules = state.current_game_rules();
    let sec_supply_cut_enabled = sec_rules.supply_cut_abandon_ticks > 0;
    let sec_enc_enabled = sec_rules.encirclement_capture_ticks > 0;
    let mut cleared_encirclement_indices: Vec<usize> = {
        let board = state.board.read();
        let mut cleared = Vec::new();
        for &(x, y, cell) in &plan.diffs {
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
    };
    let mut sec_supply_sync_plan: Option<crate::board::SupplyTickSyncPlan> = None;
    let mut sec_supply_upserts: Vec<(usize, crate::board::CellEncirclement)> = Vec::new();
    if (sec_supply_cut_enabled || sec_enc_enabled)
        && !plan.diffs.is_empty()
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
            season_id,
            &target_owners,
        )
        .await
        {
            Ok(m) => m,
            Err(e) => return api_internal_err("分離独立の解囲判定用戦争状態取得失敗", e),
        };
        let mut wars_set = std::collections::HashSet::new();
        for (&owner_fid, enemies) in &enemies_by_owner {
            for &enemy_fid in enemies {
                wars_set.insert(crate::board::war_pair_u16(owner_fid, enemy_fid));
            }
        }
        let support_opt = if !wars_set.is_empty() {
            let excluded = std::collections::HashSet::new();
            match crate::db::support::load_in_tx(&mut *tx, season_id, &excluded).await {
                Ok(s) => Some(s),
                Err(e) => return api_internal_err("分離独立の解囲判定用同盟支援取得失敗", e),
            }
        } else {
            None
        };
        let sync_plan = {
            let board = state.board.read();
            crate::board::plan_supply_tick_sync_after_cell_changes(
                &board,
                &plan.diffs,
                &wars_set,
                support_opt.as_ref(),
                sec_supply_cut_enabled,
            )
        };
        if !sync_plan.removed.is_empty() {
            cleared_encirclement_indices.extend(sync_plan.removed.iter().copied());
            cleared_encirclement_indices.sort_unstable();
            cleared_encirclement_indices.dedup();
        }
        if !sync_plan.upserts.is_empty() {
            sec_supply_upserts = sync_plan.upserts.clone();
            let upsert_ids: std::collections::HashSet<usize> =
                sec_supply_upserts.iter().map(|&(idx, _)| idx).collect();
            cleared_encirclement_indices.retain(|idx| !upsert_ids.contains(idx));
        }
        sec_supply_sync_plan = Some(sync_plan);
    }
    if let Err(e) = crate::db::delete_encirclement_cells_in_tx(
        &mut tx,
        season_id,
        &cleared_encirclement_indices,
    )
    .await
    {
        return api_internal_err("分離独立包囲解除保存失敗", e);
    }
    if let Err(e) =
        crate::db::upsert_encirclement_cells_in_tx(&mut tx, season_id, &sec_supply_upserts).await
    {
        return api_internal_err("分離独立補給切れ経過Tick同期保存失敗", e);
    }

    // DB確定前からメモリ盤面反映完了までをランキング更新中として扱い、途中状態の混在を防ぐ
    let _rankings_mutation_guard = state.begin_player_rankings_mutation();
    let generation = state.map_generation.load(Ordering::Acquire);
    if let Err(e) = state.commit_painted_chunks(tx, season_id, generation, &saved_cids).await {
        return api_internal_err("分離独立TXコミット失敗", e);
    }

    // コミット成功後にインメモリ盤面へ反映し、バージョン進行・キャッシュ無効化・差分/イベント配信を実行
    let start_ver = apply_cleared_faction_board_with_painters_in_memory(
        &state,
        &plan.diffs,
        &saved_cids,
        &plan.cleared_painter_diffs,
        &saved_painter_cids,
    );
    if sec_supply_sync_plan.is_some() || !cleared_encirclement_indices.is_empty() {
        let mut board = state.board.write();
        if let Some(ref sync_plan) = sec_supply_sync_plan {
            board.apply_supply_tick_sync_in_place(sync_plan);
        }
        if !cleared_encirclement_indices.is_empty() {
            board.remove_encirclement_cleared_cells(&cleared_encirclement_indices);
        }
    }
    drop(_rankings_mutation_guard);

    // 塗り・Tick と同じ確定順で、独立を実行したタブを含む本人の全接続へ通知する。
    let ap_version = state.next_user_ap_version(uid);
    let ap_event = serde_json::json!({
        "type": "ap_synced", "ap": remaining_ap, "ap_version": ap_version,
    });
    state.send_event_to_user(uid, encode_event_json(&ap_event.to_string()));

    dispatch_invalidated_join_requests_ws(&state, uid, &username, &name, &invalidated_notices);

    let secede_event = serde_json::json!({
        "type": "faction_seceded",
        "board_id": board_id,
        "board_generation": format!("{season_id}:{generation}"),
        "faction_id": new_fid,
        "name": name,
        "color_id": payload.color_id,
        "leader_user_id": uid,
        "leader_name": username,
        "origin_faction_id": faction_id,
        "origin_faction_name": orig_faction_name,
        "seceded_cells": plan.seceded_cell_count,
        "core_count": plan.new_core_count,
        "fixed_core_count": plan.fixed_core_count,
        "random_core_count": plan.random_core_count,
        "origin_extinct": false,
        "war_declared": true,
    });
    state.broadcast_event_frame(encode_event_json(&secede_event.to_string()));

    let war_event = serde_json::json!({
        "type": "war_declared",
        "attacker_allies": recipients.attacker_allies,
        "defender_allies": recipients.defender_allies,
        "defender_suzerain_id": recipients.defender_suzerain,
        "defender_suzerain_name": recipients.defender_suzerain_name,
        "defender_suzerain_allies": recipients.defender_suzerain_allies,
        "attacker_faction_id": new_fid,
        "attacker_name": name,
        "defender_faction_id": faction_id,
        "defender_name": orig_faction_name,
        "attacker_protection_broken": broken.contains(&new_fid),
        "protection_broken_faction_ids": broken,
        "by_user": username,
        "actor_user_id": uid,
        "from_secession": true,
    });
    state.broadcast_event_frame(encode_event_json(&war_event.to_string()));
    for (users, title, message, tag) in pushes {
        state.enqueue_push_to_users(&users, title, message, "war", tag);
    }

    broadcast_cleared_faction_board(&state, &plan.diffs, start_ver);
    crate::api::dispatch_auto_cancelled_cessions_live(&state, &auto_cancelled_cessions);
    drop(action_guard);

    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "id": new_fid,
            "board_id": board_id,
            "board_generation": format!("{season_id}:{generation}"),
            "name": name,
            "color_id": payload.color_id,
            "origin_faction_id": faction_id,
            "seceded_cells": plan.seceded_cell_count,
            "core_count": plan.new_core_count,
            "fixed_core_count": plan.fixed_core_count,
            "random_core_count": plan.random_core_count,
            "origin_extinct": false,
            "war_declared": true,
        })),
    )
        .into_response()
    })
    .await
}

#[cfg(test)]
#[test]
fn secession_requirement_boundaries() {
    let rules = crate::board::GameRulesConfig::default();
    assert!(unmet_requirement(&rules, 99, Some(50), 500).is_some());
    assert!(unmet_requirement(&rules, 100, Some(49), 500).is_some());
    assert!(unmet_requirement(&rules, 100, Some(50), 499).is_some());
    assert!(unmet_requirement(&rules, 100, Some(50), 500).is_none());
    assert!(unmet_requirement(&rules, 100, None, 500).is_none());
}

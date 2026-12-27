use super::*;

// ============================================================
// 認証 API
// ============================================================

#[derive(Deserialize)]
pub struct AuthPayload {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub invite_code: Option<String>,
    #[serde(default)]
    pub turnstile_token: Option<String>,
}

// Cookie の生値や DB の検索キーをクライアントに渡さない。
pub(crate) fn logout_id(token: &str) -> String {
    hash_session_token(&format!("logout:{token}"))
}

pub(super) fn matches_logout_id(headers: &HeaderMap, token: &str) -> bool {
    headers.get("x-logout-id").is_some_and(|id| id.as_bytes() == logout_id(token).as_bytes())
}

impl UserProfile {
    pub(super) fn with_session(mut self, token: &str) -> Self {
        self.logout_id = Some(logout_id(token));
        self
    }
}

#[derive(Serialize)]
pub struct UserProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    logout_id: Option<String>,
    pub id: i64,
    pub username: String,
    pub ap: i64,
    pub max_ap: i64,
    pub faction_id: i64,
    pub faction_allow_auto_paint: bool,
    pub faction_allow_member_declare_war: bool,
    pub faction_allow_member_recolor: bool,
    pub auto_paint_enabled: bool,
    pub auto_paint_pct: i64,
    pub auto_paint_ap_mode: String,
    pub auto_paint_reserve_ap: i64,
    pub auto_paint_mode: String,
    pub auto_paint_target_layers: u8,
    pub auto_paint_targets: crate::board::AutoPaintTargets,
    pub auto_paint_strategy: String,
    pub auto_paint_strategy_faction_id: i64,
    pub auto_paint_version: u64,
    pub permissions: MemberPermissions,
    pub incoming_join_requests: Vec<JoinRequestInfo>,
    pub outgoing_join_request_ids: std::collections::BTreeMap<i64, i64>,
    pub outgoing_join_request_faction_ids: Vec<i64>,
    pub faction_create_cooldown_ticks: i64,
    pub join_request_cooldowns: std::collections::BTreeMap<i64, i64>,
    pub season_id: i64,
    pub map_generation: u64,
    pub board_id: String,
    pub clock_ticks: i64,
    pub batch_discount_debt_x100: u64,
    pub batch_discount_debt_ttl_ms: u64,
    pub batch_discount_debt_season_id: i64,
    pub batch_discount_debt_map_generation: u64,
    pub batch_discount_debt_version: u64,
    pub batch_discount_active_batches: Vec<(u64, u32)>,
}

#[derive(Serialize, Default, Clone)]
pub struct MemberPermissions {
    pub is_leader: bool,
    pub is_vice_leader: bool,
    pub can_declare_war: bool,
    pub can_ceasefire: bool,
    pub can_manage_members: bool,
    pub can_recolor: bool,
}

#[derive(Serialize)]
pub struct JoinRequestInfo {
    pub id: i64,
    pub faction_id: i64,
    pub user_id: i64,
    pub username: String,
    pub created_at: String,
}

#[allow(clippy::result_large_err)]
#[cfg(test)]
pub(super) async fn load_user_profile(state: &AppState, uid: i64) -> Result<UserProfile, Response> {
    let mut tx = state.pool.begin().await.map_err(profile_db_error)?;
    load_user_profile_in_tx(state, &mut tx, uid).await
}

fn profile_db_error(err: sqlx::Error) -> Response {
    tracing::warn!("本人情報の取得失敗: {}", err);
    api_err(StatusCode::SERVICE_UNAVAILABLE, "本人情報を取得できません。しばらくしてから再試行してください")
}

// キャッシュと DB の失効時差を避け、後続の本人情報と同じスナップショットで検証する。
async fn session_user_in_tx(
    conn: &mut sqlx::SqliteConnection,
    token: &str,
) -> Result<i64, Response> {
    let row = sqlx::query_as::<_, (i64, String, Option<i64>)>(
        "SELECT user_id, created_at, expires_at_unix FROM sessions WHERE token = ?",
    )
    .bind(hash_session_token(token))
    .fetch_optional(conn)
    .await
    .map_err(profile_db_error)?;
    row.and_then(|(uid, created, stored)| {
        crate::auth::effective_user_session_expiry(&created, stored?)
            .filter(|&expires| expires > Utc::now().timestamp())
            .map(|_| uid)
    })
    .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "未ログインです"))
}

/// 操作ロック待ちに失効したセッションや、マップ再生成後の利用者ID再利用を拒否する。
pub(super) async fn verify_write_session(
    conn: &mut sqlx::SqliteConnection,
    headers: &HeaderMap,
    expected_uid: i64,
) -> Result<(), Response> {
    let unauthorized = || api_err(StatusCode::UNAUTHORIZED, "再ログインしてください");
    let token = extract_token(headers).ok_or_else(unauthorized)?;
    if session_user_in_tx(conn, &token).await? != expected_uid {
        return Err(unauthorized());
    }
    Ok(())
}

/// 画面で確認したセッション（x-logout-id）と期待所属勢力（x-expected-faction-id、0 は無所属）を照合する。
/// 旧クライアント互換のため両ヘッダーとも未送信の場合のみ通過させ、片方のみ・不正値・不一致は 409 で拒否する。
pub(super) fn verify_expected_session_and_faction(
    headers: &HeaderMap,
    actual_faction_id: i64,
) -> Result<(), Response> {
    let has_logout = headers.contains_key("x-logout-id");
    let has_faction = headers.contains_key("x-expected-faction-id");
    if !has_logout && !has_faction {
        return Ok(());
    }
    let expected_fid = headers
        .get("x-expected-faction-id")
        .and_then(|v| v.to_str().ok()?.parse::<i64>().ok())
        .filter(|&fid| fid >= 0);
    let session_ok = extract_token(headers)
        .is_some_and(|token| matches_logout_id(headers, &token));
    if !session_ok || expected_fid != Some(actual_faction_id) {
        return Err(api_err_with_code(
            StatusCode::CONFLICT,
            "actor_changed",
            "セッションまたは所属勢力が変わりました。本人情報と所属を再取得してから再確認してください",
        ));
    }
    Ok(())
}

pub(super) fn verify_confirmed_actor(
    headers: &HeaderMap,
    uid: i64,
    fid: i64,
) -> Result<(), Response> {
    if headers.contains_key("x-expected-user-id") {
        let expected = headers.get("x-expected-user-id")
            .and_then(|v| v.to_str().ok()?.parse::<i64>().ok());
        if expected != Some(uid) || !headers.contains_key("x-logout-id") {
            return Err(api_err_with_code(StatusCode::CONFLICT, "actor_changed", "本人情報を再取得してから再確認してください"));
        }
    }
    verify_expected_session_and_faction(headers, fid)
}

/// 従来からセッション確認だけを送る勢力操作では、その値が一致する場合も許可する。
pub(super) fn verify_faction_update_actor(
    headers: &HeaderMap,
    uid: i64,
    fid: i64,
) -> Result<(), Response> {
    if !headers.contains_key("x-expected-user-id")
        && !headers.contains_key("x-expected-faction-id")
        && headers.contains_key("x-logout-id")
        && extract_token(headers).is_some_and(|token| matches_logout_id(headers, &token))
    {
        return Ok(());
    }
    verify_confirmed_actor(headers, uid, fid)
}

/// 既存の読み取りトランザクション内で任意セッションを解決する（失効済みは匿名扱い、DB障害は 503 を維持）
pub(super) async fn resolve_optional_session_in_tx(
    conn: &mut sqlx::SqliteConnection,
    headers: &HeaderMap,
) -> Result<Option<i64>, Response> {
    if let Some(token) = extract_token(headers) {
        match session_user_in_tx(conn, &token).await {
            Ok(uid) => Ok(Some(uid)),
            Err(r) if r.status() == StatusCode::UNAUTHORIZED => Ok(None),
            Err(r) => Err(r),
        }
    } else {
        Ok(None)
    }
}

/// 公開APIでは失効済みセッションを匿名扱いし、DB障害は区別する。
pub(super) async fn optional_read_session<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
) -> Result<(Option<i64>, sqlx::Transaction<'a, sqlx::Sqlite>), Response> {
    let mut tx = state.pool.begin().await.map_err(profile_db_error)?;
    let uid = resolve_optional_session_in_tx(&mut tx, headers).await?;
    Ok((uid, tx))
}

/// 私的な勢力情報はキャッシュを介さず、認証と同じ読み取りスナップショットから取得する。
pub(super) async fn faction_read_session<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
) -> Result<(i64, sqlx::Transaction<'a, sqlx::Sqlite>), Response> {
    let token = extract_token(headers)
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ログインが必要です"))?;
    let mut tx = state.pool.begin().await.map_err(profile_db_error)?;
    let uid = session_user_in_tx(&mut tx, &token).await?;
    Ok((uid, tx))
}

pub(super) async fn load_user_profile_in_tx(
    state: &AppState,
    conn: &mut sqlx::SqliteConnection,
    uid: i64,
) -> Result<UserProfile, Response> {
    let season_id = state.current_season_id();
    let row = sqlx::query(
        r#"
        SELECT
            u.id,
            u.username,
            u.ap,
            u.faction_id,
            u.auto_paint_enabled,
            u.auto_paint_pct,
            u.auto_paint_ap_mode,
            u.auto_paint_reserve_ap,
            u.auto_paint_mode,
            u.auto_paint_target_layers,
            u.auto_paint_targets,
            u.auto_paint_strategy,
            u.auto_paint_strategy_faction_id, u.auto_paint_versions,
            f.id AS joined_faction_id,
            f.leader_user_id,
            COALESCE(f.allow_auto_paint, 0) AS allow_auto_paint,
            COALESCE(f.allow_member_declare_war, 0) AS allow_member_declare_war,
            COALESCE(f.allow_member_recolor, 0) AS allow_member_recolor,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await
    .map_err(profile_db_error)?
    .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"))?;

    let mut faction_id: i64 = row.get("faction_id");
    let mut faction_allow_auto_paint = false;
    let mut faction_allow_member_declare_war = false;
    let mut faction_allow_member_recolor = false;
    let mut permissions = MemberPermissions::default();

    if faction_id > 0 {
        let joined_fid: Option<i64> = row.try_get("joined_faction_id").ok().flatten();
        if joined_fid.is_some() {
            let leader_id: i64 = row.get("leader_user_id");
            faction_allow_auto_paint = row.get::<i64, _>("allow_auto_paint") != 0;
            faction_allow_member_declare_war = row.get::<i64, _>("allow_member_declare_war") != 0;
            faction_allow_member_recolor = row.get::<i64, _>("allow_member_recolor") != 0;
            let is_leader = leader_id == uid;
            let is_vice = !is_leader && row.get::<i64, _>("is_vice_leader") != 0;
            let is_leader_or_vice = is_leader || is_vice;
            permissions = MemberPermissions {
                is_leader,
                is_vice_leader: is_vice,
                can_declare_war: is_leader_or_vice || faction_allow_member_declare_war,
                can_ceasefire: is_leader_or_vice,
                can_manage_members: is_leader_or_vice,
                can_recolor: is_leader_or_vice || faction_allow_member_recolor,
            };
        } else {
            faction_id = 0;
        }
    }

    let incoming_join_requests = if faction_id > 0 && permissions.can_manage_members {
        let req_rows = sqlx::query(
            r#"
            SELECT jr.id, jr.faction_id, jr.user_id, u.username, jr.created_at
            FROM faction_join_requests jr
            JOIN users u ON u.id = jr.user_id
            JOIN factions f ON f.id = jr.faction_id
            WHERE jr.faction_id = ? AND f.season_id = ? AND jr.invalidated_reason IS NULL
            ORDER BY jr.id DESC
            "#,
        )
        .bind(faction_id)
        .bind(season_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(profile_db_error)?;

        req_rows
            .into_iter()
            .map(|r| JoinRequestInfo {
                id: r.get("id"),
                faction_id: r.get("faction_id"),
                user_id: r.get("user_id"),
                username: r.get("username"),
                created_at: r.get("created_at"),
            })
            .collect()
    } else {
        Vec::new()
    };

    let outgoing_join_request_ids: std::collections::BTreeMap<i64, i64> = sqlx::query(
        r#"
        SELECT jr.faction_id, jr.id
        FROM faction_join_requests jr
        JOIN factions f ON f.id = jr.faction_id
        WHERE jr.user_id = ? AND f.season_id = ? AND jr.invalidated_reason IS NULL
        "#,
    )
    .bind(uid)
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(profile_db_error)?
    .into_iter()
    .map(|r| (r.get("faction_id"), r.get("id")))
    .collect();
    let outgoing_join_request_faction_ids = outgoing_join_request_ids.keys().copied().collect();

    let faction_create_cooldown_ticks: i64 = sqlx::query_scalar::<_, i64>(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = ? AND user_id = ?",
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await
    .map_err(profile_db_error)?
    .unwrap_or(0)
    .max(0);

    let clock_ticks: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id = 1")
        .fetch_optional(&mut *conn)
        .await
        .map_err(profile_db_error)?
        .unwrap_or(0);

    let now_unix = Utc::now().timestamp();
    let join_cooldown_rows = sqlx::query(
        r#"
        SELECT c.faction_id, c.expires_at_unix
        FROM faction_join_request_cooldowns c
        JOIN factions f ON f.id = c.faction_id AND f.season_id = c.season_id
        WHERE c.season_id = ? AND c.user_id = ? AND c.expires_at_unix > ?
        ORDER BY c.faction_id ASC
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .bind(now_unix)
    .fetch_all(&mut *conn)
    .await
    .map_err(profile_db_error)?;
    let mut join_request_cooldowns = std::collections::BTreeMap::new();
    for r in join_cooldown_rows {
        join_request_cooldowns.insert(r.get::<i64, _>("faction_id"), r.get::<i64, _>("expires_at_unix"));
    }

    let raw_strategy = crate::board::AutoPaintStrategy::from_db(
        row.get::<String, _>("auto_paint_strategy").as_str(),
    );
    let raw_strategy_fid = row.get::<i64, _>("auto_paint_strategy_faction_id").max(0);
    let (auto_paint_strategy, auto_paint_strategy_faction_id) = if faction_id <= 0 {
        (crate::board::AutoPaintStrategy::Default, 0)
    } else if raw_strategy == crate::board::AutoPaintStrategy::Default {
        (crate::board::AutoPaintStrategy::Default, 0)
    } else {
        (raw_strategy, raw_strategy_fid)
    };

    // 終了処理（残高書込 → 未終了登録解除）と逆順で読み、未終了一覧に無ければ確定済み残高が見えることを保証する
    let batch_discount_active_batches = state.active_discount_batches_for_user(uid);
    let map_gen = state.map_generation.load(Ordering::Acquire);
    let (batch_discount_debt_x100, batch_discount_debt_ttl_ms, batch_discount_debt_version) =
        if faction_id > 0 {
            crate::ws::peek_batch_discount_rounding_debt_snapshot(
                state,
                uid,
                season_id,
                map_gen,
                faction_id as u16,
            )
        } else {
            (0, 0, state.batch_discount_debt_seq.load(Ordering::Acquire))
        };

    Ok(UserProfile {
        logout_id: None,
        id: row.get("id"),
        username: row.get("username"),
        ap: row.get("ap"),
        max_ap: state.effective_max_ap(),
        faction_id,
        faction_allow_auto_paint,
        faction_allow_member_declare_war,
        faction_allow_member_recolor,
        auto_paint_enabled: row.get::<i64, _>("auto_paint_enabled") != 0,
        auto_paint_pct: crate::board::normalize_auto_paint_pct(row.get::<i64, _>("auto_paint_pct")),
        auto_paint_ap_mode: crate::board::AutoPaintApMode::from_db(
            row.get::<String, _>("auto_paint_ap_mode").as_str(),
        )
        .as_str()
        .to_string(),
        auto_paint_reserve_ap: row
            .get::<i64, _>("auto_paint_reserve_ap")
            .clamp(0, crate::board::MAX_AUTO_PAINT_RESERVE_AP),
        auto_paint_mode: crate::board::AutoPaintMode::from_db(
            row.get::<String, _>("auto_paint_mode").as_str(),
        )
        .as_str()
        .to_string(),
        auto_paint_target_layers: row
            .get::<i64, _>("auto_paint_target_layers")
            .clamp(0, crate::board::MAX_LAYERS_LIMIT as i64) as u8,
        auto_paint_targets: crate::board::AutoPaintTargets::parse_from_db(
            row.get::<String, _>("auto_paint_targets").as_str(),
        ),
        auto_paint_strategy: auto_paint_strategy.as_str().to_string(),
        auto_paint_strategy_faction_id,
        auto_paint_version: row.try_get::<sqlx::types::Json<crate::state::AutoPaintVersionTracker>, _>("auto_paint_versions")
            .map_err(profile_db_error)?.0.version,
        permissions,
        incoming_join_requests,
        outgoing_join_request_ids,
        outgoing_join_request_faction_ids,
        faction_create_cooldown_ticks,
        join_request_cooldowns,
        season_id,
        map_generation: map_gen,
        board_id: format!("{season_id}:{}", state.persistent_board_generation.load(Ordering::Acquire)),
        clock_ticks,
        batch_discount_debt_x100,
        batch_discount_debt_ttl_ms,
        batch_discount_debt_season_id: season_id,
        batch_discount_debt_map_generation: map_gen,
        batch_discount_debt_version,
        batch_discount_active_batches,
    })
}

fn registration_host(headers: &HeaderMap, uri: &axum::http::Uri) -> Option<String> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let raw = match hosts.next() {
        Some(value) => value.to_str().ok()?,
        None => uri.authority()?.as_str(),
    };
    if hosts.next().is_some() || raw.contains('@') { return None; }
    let authority = raw.parse::<axum::http::uri::Authority>().ok()?;
    let host = authority.host().trim_end_matches('.');
    if host.is_empty() || uri.host().is_some_and(|h| !h.trim_end_matches('.').eq_ignore_ascii_case(host)) {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn turnstile_host(headers: &HeaderMap, uri: &axum::http::Uri, allowed: &[String]) -> Option<String> {
    let api_host = registration_host(headers, uri)?;
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if let Some(value) = origins.next() {
        if origins.next().is_some() {
            return None;
        }
        let origin = crate::config::validate_and_normalize_origin(value.to_str().ok()?)?;
        if allowed.contains(&origin) {
            let uri = origin.parse::<axum::http::Uri>().ok()?;
            let host = uri.host()?.trim_end_matches('.');
            return (!host.is_empty()).then(|| host.to_ascii_lowercase());
        }
    }
    Some(api_host)
}

#[test]
fn turnstile_uses_only_configured_frontend_origin() {
    let mut headers = HeaderMap::new();
    let uri = "https://api.example.org/register".parse().unwrap();
    headers.insert(header::ORIGIN, "https://game.example.org:443".parse().unwrap());
    let allowed = vec!["https://game.example.org".to_owned()];
    assert_eq!(turnstile_host(&headers, &uri, &allowed).as_deref(), Some("game.example.org"));
    assert_eq!(turnstile_host(&headers, &uri, &[]).as_deref(), Some("api.example.org"));
    headers.append(header::ORIGIN, "https://api.example.org".parse().unwrap());
    assert!(turnstile_host(&headers, &uri, &allowed).is_none());
}

#[test]
fn registration_requires_unambiguous_host() {
    let mut headers = HeaderMap::new();
    let uri = "https://example.org/register".parse().unwrap();
    assert_eq!(registration_host(&headers, &uri).as_deref(), Some("example.org"));
    assert!(registration_host(&headers, &axum::http::Uri::default()).is_none());
    headers.insert(header::HOST, "other.example".parse().unwrap());
    assert!(registration_host(&headers, &uri).is_none());
    headers.insert(header::HOST, "EXAMPLE.org.:443".parse().unwrap());
    assert_eq!(registration_host(&headers, &uri).as_deref(), Some("example.org"));
    headers.insert(header::HOST, "EXAMPLE.org:443".parse().unwrap());
    assert_eq!(registration_host(&headers, &uri).as_deref(), Some("example.org"));
}

pub async fn register(
    uri: axum::http::Uri,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AuthPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    // 単純な入力形式ミスで登録回数制限（短期・長期の登録枠）を消費しないよう先に形式検証を行う
    let username = match validate_display_name(
        &payload.username,
        crate::auth::USERNAME_MIN_LEN,
        crate::auth::USERNAME_MAX_LEN,
        "ユーザー名",
    ) {
        Ok(name) => name,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    if let Err(msg) = validate_new_password(&payload.password) {
        return api_err(StatusCode::BAD_REQUEST, msg);
    }
    if !state.register_limiter.has_token(&ip) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "新規登録の制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    if state.config.register_daily_limit_per_ip > 0 && !state.register_daily_limiter.has_token(&ip) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "新規登録の枠を使い切りました。時間とともに補充されるため、しばらく待ってから再試行してください",
        );
    }
    if state.config.max_users_per_season > 0 {
        match sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&state.pool)
            .await
        {
            Ok(cnt) if state.config.is_season_user_limit_reached(cnt) => {
                return api_err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "今シーズンの登録上限人数に達しました",
                );
            }
            Ok(_) => {}
            Err(e) => return api_internal_err("ユーザー数確認失敗", e),
        }
    }
    // 途中失敗（503 混雑・DB エラー等）でレート制限枠を浪費しないよう RAII 返却ガードで管理する
    // Turnstile 外部検証の待機中に同一 IP から並行バースト突破されるのを防ぐため先に登録制限枠を消費する
    if !state.register_limiter.check_and_consume(&ip) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "新規登録の制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    let mut register_guard = RateLimitRefundGuard {
        refund: || state.register_limiter.refund(&ip),
        armed: true,
    };
    if state.config.turnstile_enabled() {
        let secret = state
            .config
            .turnstile_secret_key
            .as_deref()
            .unwrap_or_default();
        let token = payload.turnstile_token.as_deref().unwrap_or("");
        let exact_ip_for_cf = crate::auth::extract_client_ip_exact(addr, &headers, &state.config);
        let expected_turnstile_host = if state.config.dev_mode {
            None
        } else {
            let Some(host) = turnstile_host(&headers, &uri, &state.config.allowed_origins) else {
                return api_err(StatusCode::BAD_REQUEST, "登録先ホスト名を確認できません");
            };
            Some(host)
        };
        match crate::turnstile::verify_turnstile_token_with_hostname(
            &state.turnstile_http_client,
            &state.turnstile_verify_url,
            secret,
            token,
            exact_ip_for_cf.as_deref(),
            expected_turnstile_host.as_deref(),
        )
        .await
        {
            Ok(()) => {}
            Err(crate::turnstile::TurnstileVerifyError::MissingOrInvalidToken) => {
                register_guard.armed = false;
                return api_err(
                    StatusCode::BAD_REQUEST,
                    "人間確認（Turnstile）を完了してから登録してください",
                );
            }
            Err(crate::turnstile::TurnstileVerifyError::Rejected(codes)) => {
                register_guard.armed = false;
                tracing::warn!(
                    ip = %ip,
                    error_count = codes.len(),
                    hostname_mismatch = codes.iter().any(|code| code == "hostname-mismatch"),
                    "Cloudflare Turnstile 検証に失敗しました"
                );
                return api_err(
                    StatusCode::FORBIDDEN,
                    "人間確認（Turnstile）の検証に失敗しました。もう一度お試しください",
                );
            }
            Err(crate::turnstile::TurnstileVerifyError::Unavailable(reason)) => {
                // 上流サービス障害（503）では register_guard により登録制限枠を自動返却する
                tracing::warn!(ip = %ip, reason = %reason, "Cloudflare Turnstile 検証サービスへの接続に失敗しました");
                return api_err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "認証確認サービスへの接続に失敗しました。しばらく待ってから再試行してください",
                );
            }
        }
    }
    if let Some(expected_code) = state.config.invite_code.as_deref() {
        let provided = payload.invite_code.as_deref().unwrap_or("");
        if !constant_time_eq(provided.as_bytes(), expected_code.as_bytes()) {
            register_guard.armed = false;
            return api_err(StatusCode::FORBIDDEN, "招待コードが正しくありません");
        }
    }
    // Turnstile 通過後にユーザー名重複を確認し、未認証列挙を防ぎつつ Argon2 枠・日次登録枠の浪費を回避する
    match sqlx::query_scalar::<_, i64>("SELECT 1 FROM users WHERE username = ? LIMIT 1")
        .bind(&username)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(_)) => {
            register_guard.armed = false;
            return api_err(
                StatusCode::CONFLICT,
                "そのユーザー名は既に使用されています",
            );
        }
        Ok(None) => {}
        Err(e) => return api_internal_err("ユーザー名重複確認失敗", e),
    }
    // Argon2 待機中の並行突破を防ぐため日次登録枠を先に仮消費し、成功コミット以外では Drop 時に返却する
    let reserve_daily = state.config.register_daily_limit_per_ip > 0;
    if reserve_daily && !state.register_daily_limiter.check_and_consume(&ip) {
        register_guard.armed = false;
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "新規登録の枠を使い切りました。時間とともに補充されるため、しばらく待ってから再試行してください",
        );
    }
    let mut daily_guard = RateLimitRefundGuard {
        refund: || state.register_daily_limiter.refund(&ip),
        armed: reserve_daily,
    };

    let Some(permit) = state.acquire_argon2_permit().await else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "認証処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let pw = payload.password.clone();
    let hash = match crate::api::spawn_argon2(permit, move || hash_password(&pw)).await {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => return api_internal_err("パスワードハッシュ化失敗", e),
        Err(e) => return api_internal_err("パスワードハッシュタスク失敗", e),
    };
    let now = crate::db::now_rfc3339();
    let username_owned = username.to_string();
    let recorded_ip = crate::auth::extract_recorded_client_ip(addr, &headers, &state.config);
    let user_agent = crate::auth::extract_user_agent(&headers);
    let refund_register_init = register_guard.armed;
    let refund_daily_init = daily_guard.armed;
    // run_uncancellable_mutation へ所有権を移すため外側の借用ガードは無効化して即座に解放する
    register_guard.armed = false;
    daily_guard.armed = false;
    drop(daily_guard);
    drop(register_guard);

    run_uncancellable_mutation(async move {
        let mut register_guard = RateLimitRefundGuard {
            refund: || state.register_limiter.refund(&ip),
            armed: refund_register_init,
        };
        let mut daily_guard = RateLimitRefundGuard {
            refund: || state.register_daily_limiter.refund(&ip),
            armed: refund_daily_init,
        };

        // マップ再生成・シーズン切替との競合を防ぐため、season_lifecycle_lock.read 内で AP 設定参照・DB 登録・キャッシュ登録を行う
        let _lifecycle_guard = state.season_lifecycle_lock.read().await;
        let epoch = state.current_session_cache_epoch();
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ユーザー登録TX開始失敗", e),
        };
        if state.config.max_users_per_season > 0 {
            match sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
                .fetch_one(&mut *tx)
                .await
            {
                Ok(cnt) if state.config.is_season_user_limit_reached(cnt) => {
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "今シーズンの登録上限人数に達しました",
                    );
                }
                Ok(_) => {}
                Err(e) => return api_internal_err("ユーザー数確認失敗", e),
            }
        }
        let initial_ap = state.current_ap_config().initial_ap_clamped();
        let insert = sqlx::query(
            "INSERT INTO users (username, password_hash, ap, faction_id, registered_ip, last_ip, last_user_agent, created_at) VALUES (?, ?, ?, 0, ?, ?, ?, ?)",
        )
        .bind(&username_owned)
        .bind(&hash)
        .bind(initial_ap)
        .bind(&recorded_ip)
        .bind(&recorded_ip)
        .bind(&user_agent)
        .bind(&now)
        .execute(&mut *tx)
        .await;

        let uid = match insert {
            Ok(res) => res.last_insert_rowid(),
            Err(e) => {
                if e.to_string().contains("UNIQUE") {
                    register_guard.armed = false;
                    return api_err(
                        StatusCode::CONFLICT,
                        "そのユーザー名は既に使用されています",
                    );
                }
                return api_internal_err("ユーザー登録失敗", e);
            }
        };

        let user = match load_user_profile_in_tx(&state, &mut tx, uid).await {
            Ok(user) => user,
            Err(response) => return response,
        };
        let (token, cookie) = match rotate_session(&state, tx, SessionOwner::Registration(uid, epoch), extract_token(&headers)).await {
            Ok(session) => session,
            Err(response) => return response,
        };
        register_guard.armed = false;
        daily_guard.armed = false;
        state.invalidate_online_users_cache();
        drop(_lifecycle_guard);

        // Cookie 本体を渡さず、本文切断時に /me と照合できる登録結果を返す。
        let receipt = format!("{}:{}:{}:{}", user.season_id, user.map_generation, uid, logout_id(&token));
        let mut resp = (
            StatusCode::CREATED,
            Json(serde_json::json!({ "ok": true, "user": user.with_session(&token) })),
        )
            .into_response();
        if let Ok(value) = HeaderValue::from_str(&receipt) {
            resp.headers_mut().insert("x-registration-result", value);
        }
        if let Ok(hv) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, hv);
        }
        resp
    })
    .await
}

pub async fn login(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AuthPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if !state.login_limiter.check_and_consume(&ip) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "ログイン試行の制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    // IP枠は照合開始まで仮消費し、照合前の中断・DB障害・429では Drop で返却する。
    let ip_guard = RateLimitRefundGuard {
        refund: || state.login_limiter.refund(&ip),
        armed: true,
    };
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let username = payload.username.trim();
    if username.len() > 256 {
        ip_guard.consume();
        return api_err(
            StatusCode::UNAUTHORIZED,
            "ユーザー名またはパスワードが正しくありません",
        );
    }
    let username_key = username.to_lowercase();
    let account_limit_key = format!("{}|{}", ip, username_key);
    // Argon2 待機を跨ぐ並行バースト突破を防ぐため先に仮消費し、認証失敗時のみ消費を確定（成功・500・503・照合前中断時は Drop で返却）する
    if !state
        .login_account_limiter
        .check_and_consume(&account_limit_key)
    {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "ログイン試行の制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    let username_limiter_reserved = state.login_username_limiter.check_and_consume(&username_key);
    let refund_state = Arc::clone(&state);
    let failure_guard = RateLimitRefundGuard {
        refund: move || {
            refund_state.login_account_limiter.refund(&account_limit_key);
            if username_limiter_reserved {
                refund_state.login_username_limiter.refund(&username_key);
            }
        },
        armed: true,
    };
    if !username_limiter_reserved {
        // 公開ユーザー名への外部IP連打による正規ユーザー締め出しを防ぐため、登録IP/最終ログインIPからの試行は
        // ユーザー名単位制限をバイパスし、IP+ユーザー名単位(login_account_limiter)とIP単位制限のみで保護する
        let recorded_ip_opt = crate::auth::extract_recorded_client_ip(addr, &headers, &state.config);
        let is_known_user_ip = if let Some(ref req_ip) = recorded_ip_opt {
            match sqlx::query("SELECT registered_ip, last_ip FROM users WHERE username = ?")
                .bind(username)
                .fetch_optional(&state.pool)
                .await
            {
                Ok(row_opt) => row_opt.is_some_and(|r| {
                    let reg: Option<String> = r.get("registered_ip");
                    let last: Option<String> = r.get("last_ip");
                    reg.as_deref() == Some(req_ip.as_str())
                        || last.as_deref() == Some(req_ip.as_str())
                }),
                Err(e) => {
                    tracing::warn!("ログインIP確認のDB照会に失敗しました: {}", e);
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "一時的なエラーが発生しました。しばらく待ってから再試行してください",
                    );
                }
            }
        } else {
            false
        };
        if !is_known_user_ip {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                "ログイン試行の制限を超過しました。しばらく待ってから再試行してください",
            );
        }
    }
    if payload.password.len() > MAX_PASSWORD_BYTES {
        ip_guard.consume();
        failure_guard.consume();
        return api_err(
            StatusCode::UNAUTHORIZED,
            "ユーザー名またはパスワードが正しくありません",
        );
    }
    let account = match sqlx::query_as::<_, (i64, String)>(
        "SELECT id, password_hash FROM users WHERE username = ?",
    )
    .bind(username)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(row) => row,
        Err(e) => return api_internal_err("ログインユーザー検索失敗", e),
    };
    let Some(permit) = state.acquire_argon2_permit().await else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "認証処理が混雑しています。少し待ってから再試行してください",
        );
    };
    ip_guard.consume();
    let pw = payload.password;
    // HTTP 側が中断しても、照合が完了するまで予約を保持し、その結果で消費を確定する。
    let verified = crate::api::spawn_argon2(permit, move || {
        let valid = if let Some((_, hash)) = &account {
            verify_password(&pw, hash)
        } else {
            // ユーザー不在時もダミーの Argon2 検証を実行し、タイミング差による列挙を軽減する
            const DUMMY_ARGON2_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
            let _ = verify_password(&pw, DUMMY_ARGON2_HASH);
            false
        };
        if valid {
            account
        } else {
            failure_guard.consume();
            None
        }
    }).await;
    let (uid, hash) = match verified {
        Ok(Some(account)) => account,
        Ok(None) => {
            return api_err(
                StatusCode::UNAUTHORIZED,
                "ユーザー名またはパスワードが正しくありません",
            );
        }
        Err(e) => return api_internal_err("ログイン照合処理失敗", e),
    };

    let recorded_ip = crate::auth::extract_recorded_client_ip(addr, &headers, &state.config);
    let user_agent = crate::auth::extract_user_agent(&headers);
    let username_owned = username.to_string();
    run_uncancellable_mutation(async move {
        // 定期保存 (flush_pending_client_meta) と同じロック順 (client_meta_flush_lock -> season_lifecycle_lock.read -> begin_immediate)
        // で排他し、ログイン後の最終接続情報が定期保存の旧値で上書きされる競合を防ぐ。
        let _meta_flush_guard = state.client_meta_flush_lock.write().await;
        // パスワード検証中にシーズン切替・マップ再生成（sqlite_sequence リセット）で同一IDが別ユーザーへ
        // 再割り当てされる競合を防ぐため、season_lifecycle_lock.read 配下の単一TXでユーザー一致を再確認し、登録と上限整理を原子化する
        let _lifecycle_guard = state.season_lifecycle_lock.read().await;
        let cur_season_id = state.current_season_id();
        let cur_map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
        // TX 開始前に現行世代に一致する保留中クライアント情報の更新番号と保留UAだけを控え、
        // 旧世代の同一IDエントリ混入を防ぎつつ並行して到着した新しい記録は更新番号で保持する
        let snap_pending = state.pending_client_meta.get(&uid).and_then(|v| {
            (v.season_id == cur_season_id && v.map_generation == cur_map_gen).then(|| {
                (
                    v.season_id,
                    v.map_generation,
                    v.ip_seq,
                    v.ua_seq,
                    v.user_agent.clone(),
                )
            })
        });
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("ログインTX開始失敗", e),
        };
        let verified_row = match sqlx::query(
            "SELECT username, password_hash, last_user_agent FROM users WHERE id = ?",
        )
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                return api_err(
                    StatusCode::UNAUTHORIZED,
                    "ユーザー名またはパスワードが正しくありません",
                );
            }
            Err(e) => return api_internal_err("ログインユーザー再検証失敗", e),
        };
        let current_username: String = verified_row.get("username");
        let current_hash: String = verified_row.get("password_hash");
        let existing_db_ua: Option<String> = verified_row.get("last_user_agent");
        if current_username != username_owned
            || !constant_time_eq(current_hash.as_bytes(), hash.as_bytes())
        {
            return api_err(
                StatusCode::UNAUTHORIZED,
                "ユーザー名またはパスワードが正しくありません",
            );
        }

        let pending_ua = snap_pending.as_ref().and_then(|(_, _, _, _, ua)| ua.clone());
        let merged_ua = crate::auth::merge_user_agent_preserving_ch(existing_db_ua, pending_ua);
        let final_ua = crate::auth::merge_user_agent_preserving_ch(merged_ua, user_agent.clone());

        if let Err(e) = sqlx::query(
            "UPDATE users SET last_ip = COALESCE(?, last_ip), last_user_agent = COALESCE(?, last_user_agent) WHERE id = ?",
        )
        .bind(&recorded_ip)
        .bind(&final_ua)
        .bind(uid)
        .execute(&mut *tx)
        .await
        {
            return api_internal_err("ログイン接続情報更新失敗", e);
        }
        let user = match load_user_profile_in_tx(&state, &mut tx, uid).await {
            Ok(user) => user,
            Err(response) => return response,
        };
        let (token, cookie) = match rotate_session(&state, tx, SessionOwner::User(uid), extract_token(&headers)).await {
            Ok(session) => session,
            Err(response) => return response,
        };
        if let Some((snap_sid, snap_mgen, snap_ip_seq, snap_ua_seq, _)) = snap_pending {
            if let dashmap::mapref::entry::Entry::Occupied(mut entry) =
                state.pending_client_meta.entry(uid)
            {
                let cur = entry.get_mut();
                if cur.season_id == snap_sid && cur.map_generation == snap_mgen {
                    if recorded_ip.is_some() && cur.ip_seq == snap_ip_seq {
                        cur.ip = None;
                    }
                    if final_ua.is_some() && cur.ua_seq == snap_ua_seq {
                        cur.user_agent = None;
                    }
                    if cur.ip.is_none() && cur.user_agent.is_none() {
                        entry.remove();
                    }
                }
            }
        }

        state.invalidate_online_users_cache();

        drop(_lifecycle_guard);
        drop(_meta_flush_guard);
        let receipt = format!("{}:{}:{}:{}", user.season_id, user.map_generation, uid, logout_id(&token));
        let mut resp =
            Json(serde_json::json!({ "ok": true, "user": user.with_session(&token) })).into_response();
        if let Ok(value) = HeaderValue::from_str(&receipt) {
            resp.headers_mut().insert("x-login-result", value);
        }
        if let Ok(hv) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, hv);
        }
        resp
    })
    .await
}

#[derive(Deserialize)]
pub struct LogoutPayload {
    pub push_endpoints: Vec<String>,
}

async fn delete_logout_session(
    pool: &sqlx::SqlitePool,
    token_hash: &str,
    endpoints: Vec<String>,
) -> Result<bool, sqlx::Error> {
    let mut tx = crate::db::begin_immediate(pool).await?;
    // 再登録済みの購読は新セッションが所有する。移行前の購読だけは配信先と旧セッションの両方で絞る。
    sqlx::query("DELETE FROM push_subscriptions WHERE session_token = ?")
        .bind(token_hash).execute(&mut *tx).await?;
    if !endpoints.is_empty() {
        sqlx::query("DELETE FROM push_subscriptions WHERE session_token IS NULL
                     AND user_id = (SELECT user_id FROM sessions WHERE token = ?)
                     AND endpoint IN (SELECT value FROM json_each(?))")
            .bind(token_hash).bind(serde_json::json!(endpoints).to_string()).execute(&mut *tx).await?;
    }
    let deleted = sqlx::query("DELETE FROM sessions WHERE token = ?")
        .bind(token_hash).execute(&mut *tx).await?.rows_affected() > 0;
    tx.commit().await?;
    Ok(deleted)
}

pub async fn logout(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<LogoutPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    if !headers.contains_key("x-logout-id") {
        return api_err(StatusCode::BAD_REQUEST, "ログアウト対象が指定されていません");
    }
    let token = extract_token(&headers);
    let Some(tok) = token.filter(|tok| matches_logout_id(&headers, tok)) else {
        return Json(serde_json::json!({ "ok": false, "session_changed": true })).into_response();
    };
    let mut endpoints = Vec::new();
    for endpoint in payload.push_endpoints {
        if let Ok(normalized) = crate::push::normalize_push_endpoint(&endpoint) {
            if normalized.as_str() != endpoint {
                endpoints.push(normalized.to_string());
            }
        }
        endpoints.push(endpoint);
    }
    // クライアント切断で DB 削除後のキャッシュ無効化が欠落しないようキャンセル耐性タスクで実行する
    let state_logout = Arc::clone(&state);
    if let Err(resp) = run_uncancellable_result(async move {
        let tok_hash = hash_session_token(&tok);
        match delete_logout_session(&state_logout.pool, &tok_hash, endpoints).await {
            Ok(true) => {
                state_logout.invalidate_user_session(&tok_hash);
            }
            Ok(false) => {
                state_logout.invalidate_user_session_if_present(&tok_hash);
            }
            Err(e) => {
                state_logout.invalidate_user_session(&tok_hash);
                return Err(api_internal_err("セッション削除に失敗しました", e));
            }
        }
        Ok(())
    })
    .await
    {
        return resp;
    }
    // 遅延応答で別タブの新しい Cookie を消さない。
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub struct PushSubscribePayload {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

#[derive(Deserialize)]
pub struct PushUnsubscribePayload {
    pub endpoint: String,
}

/// Web Push 用の VAPID 公開鍵を返す
pub async fn get_push_vapid_public_key(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let key = state.vapid_public_key_b64();
    Json(serde_json::json!({
        "enabled": key.is_some(),
        "public_key": key,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct PushStatusPayload {
    #[serde(flatten)]
    pub subscription: PushSubscribePayload,
    pub application_server_key: String,
}

/// 既存購読の照合専用。購読先や鍵を URL に残さないよう POST で受け取る。
pub async fn push_subscription_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<PushStatusPayload>,
) -> Response {
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, NotificationAccess::Read).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let sub = payload.subscription;
    let active = if state.vapid_public_key_b64().as_deref() == Some(payload.application_server_key.as_str())
        && crate::push::validate_push_keys(&sub.p256dh, &sub.auth).is_ok()
    {
        let endpoint = match crate::push::validate_push_endpoint_with_allowlist(
            &sub.endpoint,
            &state.config.push_allowed_hosts,
        ) {
            Ok(endpoint) => endpoint,
            Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
        };
        let token = hash_session_token(&extract_token(&headers).expect("verified session"));
        // 旧形式の所有セッション不明な行や同一ユーザーの別ログインも除外する。
        match sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM push_subscriptions
             WHERE endpoint = ? AND user_id = ? AND session_token = ? AND p256dh = ? AND auth = ?)",
        )
        .bind(endpoint)
        .bind(uid)
        .bind(token)
        .bind(sub.p256dh.trim())
        .bind(sub.auth.trim())
        .fetch_one(&mut *tx)
        .await
        {
            Ok(found) => found,
            Err(e) => return profile_db_error(e),
        }
    } else {
        false
    };
    Json(serde_json::json!({ "active": active })).into_response()
}

/// ログイン中ユーザーの Web Push 購読を登録・更新する（共有端末時は最新ユーザーへ移譲、1ユーザー最大5件）
pub async fn subscribe_push(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<PushSubscribePayload>,
) -> Response {
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, NotificationAccess::Write).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let token = hash_session_token(&extract_token(&headers).expect("verified session"));
    let endpoint = match crate::push::validate_push_endpoint_with_allowlist(
        &payload.endpoint,
        &state.config.push_allowed_hosts,
    ) {
        Ok(ep) => ep,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    if let Err(msg) = crate::push::validate_push_keys(&payload.p256dh, &payload.auth) {
        return api_err(StatusCode::BAD_REQUEST, msg);
    }
    let p256dh = payload.p256dh.trim().to_string();
    let auth = payload.auth.trim().to_string();
    let now = crate::db::now_rfc3339();
    let saved = sqlx::query(
        r#"
        INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at, session_token)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(endpoint) DO UPDATE SET
            -- 同じ鍵・同じ時刻での再登録も区別するため、購読の世代として新しい採番値を使う
            id = excluded.id,
            session_token = excluded.session_token,
            user_id = excluded.user_id,
            p256dh = excluded.p256dh,
            auth = excluded.auth,
            updated_at = excluded.updated_at
        -- 新しいログインへの移譲のみ許可し、遅着した旧セッションによる取り戻しを防ぐ。
        WHERE push_subscriptions.session_token IS NULL
           OR (SELECT rowid FROM sessions WHERE token = push_subscriptions.session_token)
              <= (SELECT rowid FROM sessions WHERE token = excluded.session_token)
        "#,
    )
    .bind(uid)
    .bind(&endpoint)
    .bind(&p256dh)
    .bind(&auth)
    .bind(&now)
    .bind(&now)
    .bind(token)
    .execute(&mut *tx)
    .await;
    match saved {
        Err(e) => return api_internal_err("Push 購読保存失敗", e),
        Ok(result) if result.rows_affected() == 0 => return push_owner_changed(),
        Ok(_) => {}
    }

    if let Err(e) = sqlx::query(
        r#"
        DELETE FROM push_subscriptions
        WHERE user_id = ?
          AND id NOT IN (
              SELECT id FROM push_subscriptions
              WHERE user_id = ?
              ORDER BY updated_at DESC, id DESC
              LIMIT ?
          )
        "#,
    )
    .bind(uid)
    .bind(uid)
    .bind(crate::push::MAX_PUSH_SUBSCRIPTIONS_PER_USER)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("Push 購読上限整理失敗", e);
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("Push 購読TXコミット失敗", e);
    }

    Json(serde_json::json!({ "ok": true })).into_response()
}

fn push_owner_changed() -> Response {
    (StatusCode::CONFLICT, Json(serde_json::json!({
        "code": "push_owner_changed", "error": "別のセッションが所有する通知先は変更できません"
    }))).into_response()
}

/// ログイン中ユーザーの指定 Web Push 購読を解除する
pub async fn unsubscribe_push(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<PushUnsubscribePayload>,
) -> Response {
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, NotificationAccess::Write).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let token = hash_session_token(&extract_token(&headers).expect("verified session"));
    let endpoint = payload.endpoint.trim();
    if endpoint.is_empty() || endpoint.len() > crate::push::MAX_PUSH_ENDPOINT_LEN {
        return api_err(StatusCode::BAD_REQUEST, "Push エンドポイント URL が不正です");
    }
    let normalized_ep = crate::push::normalize_push_endpoint(endpoint).ok();
    let query_ep = normalized_ep.as_ref().map(|url| url.as_str()).unwrap_or(endpoint);
    let foreign = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM push_subscriptions WHERE endpoint IN (?, ?)
         AND (user_id <> ? OR (session_token IS NOT NULL AND session_token <> ?)))",
    ).bind(endpoint).bind(query_ep).bind(uid).bind(&token).fetch_one(&mut *tx).await;
    match foreign {
        Err(e) => return profile_db_error(e),
        Ok(true) => return push_owner_changed(),
        Ok(false) => {}
    }
    if let Err(e) = sqlx::query("DELETE FROM push_subscriptions WHERE user_id = ?
        AND endpoint IN (?, ?) AND (session_token = ? OR session_token IS NULL)")
        .bind(uid).bind(endpoint).bind(query_ep).bind(token).execute(&mut *tx).await
    {
        return api_internal_err("Push 購読解除失敗", e);
    }
    if let Err(e) = tx.commit().await {
        return api_internal_err("Push 購読解除コミット失敗", e);
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub struct ListNotificationsQuery {
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
pub struct MarkNotificationsReadPayload {
    pub all: bool,
    #[serde(default)]
    pub ids: Option<Vec<i64>>,
}

enum NotificationAccess {
    Read,
    Write,
    UpdateAll,
}

async fn notification_session<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    addr: SocketAddr,
    access: NotificationAccess,
) -> Result<(i64, sqlx::Transaction<'a, sqlx::Sqlite>, tokio::sync::RwLockReadGuard<'a, ()>), Response> {
    let write = !matches!(access, NotificationAccess::Read);
    let ip = extract_client_ip_with_config(addr, headers, &state.config);
    if !write {
        check_read_rate_limit(state, &ip)?;
    } else if !state.ip_limiter.check_and_consume(&ip) {
        return Err(api_err(StatusCode::TOO_MANY_REQUESTS, "IPのリクエスト制限を超過しました"));
    }
    let token = extract_token(headers)
        .ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "認証エラー"))?;
    if !matches_logout_id(headers, &token) {
        return Err((StatusCode::CONFLICT, Json(serde_json::json!({
            "code": "session_changed", "error": "セッションが変わりました。再同期してください"
        }))).into_response());
    }
    // 保存側も切替ロックと DB を使うため、待機はどちらの取得よりも先に行う。
    let current_scope = || (state.current_season_id(), state.map_generation.load(Ordering::Acquire));
    let original = if matches!(access, NotificationAccess::UpdateAll) {
        let scope = current_scope();
        state.wait_for_announced_notifications().await;
        Some(scope)
    } else {
        None
    };
    let lifecycle = state.season_lifecycle_lock.read().await;
    if original.is_some_and(|scope| scope != current_scope()) {
        return Err(api_err(StatusCode::CONFLICT, "盤面が切り替わりました。再同期してください"));
    }
    let mut tx = if write {
        crate::db::begin_immediate(&state.pool).await
    } else {
        state.pool.begin().await
    }.map_err(profile_db_error)?;
    let uid = session_user_in_tx(&mut tx, &token).await?;
    if write && !state.account_limiter.check_and_consume(&uid.to_string()) {
        return Err(api_err(StatusCode::TOO_MANY_REQUESTS, "アカウントのリクエスト制限を超過しました"));
    }
    Ok((uid, tx, lifecycle))
}

/// ログイン中ユーザーの現シーズン永続化済み通知一覧を返す
pub async fn list_notifications(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ListNotificationsQuery>,
) -> Response {
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, NotificationAccess::Read).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let season_id = state.current_season_id();
    let limit = query
        .limit
        .unwrap_or(crate::db::MAX_NOTIF_PER_CATEGORY)
        .clamp(1, crate::db::MAX_NOTIF_PER_CATEGORY);
    match crate::db::list_user_notifications_in_tx(&mut tx, season_id, uid, limit).await {
        Ok((items, unread_count)) => Json(serde_json::json!({
            "season_id": season_id,
            "unread_count": unread_count,
            "items": items,
        }))
        .into_response(),
        Err(e) => api_internal_err("ユーザー通知取得失敗", e),
    }
}

/// ログイン中ユーザーの通知を全件または ID 指定で既読化し、同一ユーザーの他接続へ即時同期する
pub async fn mark_notifications_read(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<MarkNotificationsReadPayload>,
) -> Response {
    let access = if payload.all { NotificationAccess::UpdateAll } else { NotificationAccess::Write };
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, access).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let valid_ids: Vec<i64> = if payload.all {
        Vec::new()
    } else {
        let Some(raw_ids) = payload.ids else {
            return api_err(StatusCode::BAD_REQUEST, "既読対象の通知IDを指定してください");
        };
        const MAX_MARK_READ_IDS: usize = crate::db::MAX_NOTIF_TOTAL;
        if raw_ids.is_empty()
            || raw_ids.len() > MAX_MARK_READ_IDS
            || raw_ids.iter().any(|&id| id <= 0)
        {
            return api_err(
                StatusCode::BAD_REQUEST,
                format!(
                    "通知IDは1件以上{}件以下の正の整数で指定してください",
                    MAX_MARK_READ_IDS
                ),
            );
        }
        let mut seen = std::collections::HashSet::with_capacity(raw_ids.len());
        let mut deduped = Vec::with_capacity(raw_ids.len());
        for id in raw_ids {
            if seen.insert(id) {
                deduped.push(id);
            }
        }
        deduped
    };

    let season_id = state.current_season_id();
    let (updated, up_to_id) = if payload.all {
        let max_id = match crate::db::max_user_notification_id(&mut tx, season_id, uid).await {
            Ok(id) => id,
            Err(e) => return api_internal_err("ユーザー通知上限ID取得失敗", e),
        };
        let n = match crate::db::mark_user_notifications_read_up_to(&mut tx, season_id, uid, max_id)
            .await
        {
            Ok(n) => n,
            Err(e) => return api_internal_err("ユーザー通知既読化失敗", e),
        };
        (n, Some(max_id))
    } else {
        let n = match crate::db::mark_user_notifications_read(
            &mut tx,
            season_id,
            uid,
            false,
            &valid_ids,
        )
        .await
        {
            Ok(n) => n,
            Err(e) => return api_internal_err("ユーザー通知既読化失敗", e),
        };
        (n, None)
    };
    if let Err(e) = tx.commit().await {
        return api_internal_err("通知更新の確定失敗", e);
    }

    if updated > 0 {
        let sync_ev = if let Some(max_id) = up_to_id {
            serde_json::json!({
                "type": "notifications_read",
                "all": true,
                "up_to_id": max_id,
                "ids": valid_ids,
            })
        } else {
            serde_json::json!({
                "type": "notifications_read",
                "all": false,
                "ids": valid_ids,
            })
        };
        state.send_event_to_user(uid, encode_event_json(&sync_ev.to_string()));
    }

    if let Some(max_id) = up_to_id {
        Json(serde_json::json!({ "ok": true, "updated": updated, "up_to_id": max_id })).into_response()
    } else {
        Json(serde_json::json!({ "ok": true, "updated": updated })).into_response()
    }
}

/// ログイン中ユーザーの現シーズン通知履歴をすべて削除し、他接続へ即時同期する
pub async fn clear_notifications(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let (uid, mut tx, _lifecycle) = match notification_session(&state, &headers, addr, NotificationAccess::UpdateAll).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let season_id = state.current_season_id();
    let up_to_id = match crate::db::max_user_notification_id(&mut tx, season_id, uid).await {
        Ok(id) => id,
        Err(e) => return api_internal_err("ユーザー通知上限ID取得失敗", e),
    };
    let deleted = match crate::db::clear_user_notifications_up_to(&mut tx, season_id, uid, up_to_id).await {
        Ok(n) => n,
        Err(e) => return api_internal_err("ユーザー通知履歴削除失敗", e),
    };
    if let Err(e) = tx.commit().await {
        return api_internal_err("通知更新の確定失敗", e);
    }

    let sync_ev = serde_json::json!({
        "type": "notifications_cleared",
        "up_to_id": up_to_id,
    });
    state.send_event_to_user(uid, encode_event_json(&sync_ev.to_string()));
    Json(serde_json::json!({ "ok": true, "deleted": deleted, "up_to_id": up_to_id })).into_response()
}

pub async fn get_me(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let Some(token) = extract_token(&headers) else {
        return api_err(StatusCode::UNAUTHORIZED, "未ログインです");
    };
    // 遅れて届いた応答で別タブのログインを上書きしないよう、Cookie も DB の期限も更新しない。
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return profile_db_error(e),
    };
    let uid = match session_user_in_tx(&mut tx, &token).await {
        Ok(uid) => uid,
        Err(response) => return response,
    };
    match load_user_profile_in_tx(&state, &mut tx, uid).await {
        Ok(profile) => Json(profile.with_session(&token)).into_response(),
        Err(r) => r,
    }
}

// 本人確認付きの操作では、確認後の再加入を同じ所属として扱わない。
pub(super) async fn verify_joined_generation(
    conn: &mut sqlx::SqliteConnection, headers: &HeaderMap, fid: i64, uid: i64,
) -> Result<(), Response> {
    let raw = headers.get("x-expected-joined-gen");
    if raw.is_none() && !headers.contains_key("x-expected-user-id") {
        return Ok(()); // 従来のセッション確認のみのクライアント
    }
    let expected = raw.and_then(|h| h.to_str().ok()?.parse::<i64>().ok()).filter(|g| *g > 0);
    let current = sqlx::query_scalar::<_, i64>(
        "SELECT joined_gen FROM faction_members WHERE faction_id = ? AND user_id = ?",
    ).bind(fid).bind(uid).fetch_optional(conn).await
        .map_err(|e| api_internal_err("加入世代の確認失敗", e))?;
    if expected.is_none() || current != expected {
        return Err(api_err_with_code(StatusCode::CONFLICT, "actor_changed", "所属が変わりました。再確認してください"));
    }
    Ok(())
}

use super::*;

#[derive(Deserialize)]
pub struct AdminLoginPayload {
    pub id: String,
    pub password: String,
}

pub(in crate::api) fn is_trusted_admin_login_ip(state: &AppState, ip: &str) -> bool {
    if !state.config.trust_proxy && (ip == "127.0.0.1" || ip == "::/64") {
        return true;
    }
    state
        .admin_trusted_ips
        .get(ip)
        .is_some_and(|ts| ts.elapsed() < std::time::Duration::from_secs(86_400))
}

pub(in crate::api) fn record_trusted_admin_ip(state: &AppState, ip: String) {
    let now = std::time::Instant::now();
    if state.admin_trusted_ips.len() >= 1024 {
        state
            .admin_trusted_ips
            .retain(|_, ts| now.saturating_duration_since(*ts) < std::time::Duration::from_secs(86_400));
        // 24時間以内の正規管理者 IP で満杯になった場合でもメモリ上限を維持する
        if state.admin_trusted_ips.len() >= 1024 {
            if let Some(oldest_key) = state
                .admin_trusted_ips
                .iter()
                .min_by_key(|entry| *entry.value())
                .map(|entry| entry.key().clone())
            {
                state.admin_trusted_ips.remove(&oldest_key);
            }
        }
    }
    state.admin_trusted_ips.insert(ip, now);
}

pub async fn admin_login(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminLoginPayload>,
) -> Response {
    let (ip, proxy_fallback) =
        crate::auth::extract_client_ip_with_fallback_flag(addr, &headers, &state.config);
    let limit_key = if proxy_fallback {
        "proxy_fallback"
    } else {
        ip.as_str()
    };
    let Some(admin_hash) = state.admin_password_hash.clone() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "管理者認証が設定されていません",
        );
    };
    if state.admin_lockout.is_locked(limit_key) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "ログイン試行回数の上限に達しました。しばらく待ってから再試行してください",
        );
    }
    if !state.admin_login_limiter.check_and_consume(limit_key) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "管理者ログインの制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    let mut ip_guard = RateLimitRefundGuard {
        refund: || state.admin_login_limiter.refund(limit_key),
        armed: true,
    };
    let trusted_ip = !proxy_fallback && is_trusted_admin_login_ip(&state, &ip);
    // Argon2 待機中に並行バーストが has_token を通過する TOCTOU を防ぐため、非信頼IPは先にグローバル枠を仮消費し、
    // 失敗時のみ消費を確定（成功・混雑503・一般レート制限時は Drop で自動返却）する
    if !trusted_ip && !state.admin_global_login_limiter.check_and_consume("admin_global") {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "管理者ログインの制限を超過しました。しばらく待ってから再試行してください",
        );
    }
    let mut global_guard = RateLimitRefundGuard {
        refund: || state.admin_global_login_limiter.refund("admin_global"),
        armed: !trusted_ip,
    };
    if let Err(r) = check_rate_limit(&state, limit_key) {
        return r;
    }
    if payload.password.len() > MAX_PASSWORD_BYTES {
        state.admin_lockout.record_failure(limit_key);
        ip_guard.armed = false;
        global_guard.armed = false;
        return api_err(
            StatusCode::UNAUTHORIZED,
            "管理者IDまたはパスワードが正しくありません",
        );
    }

    let id_ok = constant_time_eq(payload.id.as_bytes(), state.config.admin_id.as_bytes());
    let Some(permit) = state.acquire_admin_argon2_permit().await else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "認証処理が混雑しています。少し待ってから再試行してください",
        );
    };
    ip_guard.armed = false;
    drop(ip_guard);
    let pw = payload.password.clone();
    let pw_ok = crate::api::spawn_argon2(permit, move || verify_password(&pw, &admin_hash))
        .await
        .unwrap_or(false);
    if !id_ok || !pw_ok {
        state.admin_lockout.record_failure(limit_key);
        global_guard.armed = false;
        return api_err(
            StatusCode::UNAUTHORIZED,
            "管理者IDまたはパスワードが正しくありません",
        );
    }
    drop(global_guard);
    state.admin_lockout.record_success(limit_key);
    if !proxy_fallback {
        record_trusted_admin_ip(&state, ip);
    }

    let old_admin_cookie_tok = extract_admin_token(&headers);
    run_uncancellable_mutation(async move {
        let tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("管理者ログインTX開始失敗", e),
        };
        let (_, cookie) = match rotate_session(&state, tx, SessionOwner::Admin, old_admin_cookie_tok).await {
            Ok(session) => session,
            Err(response) => return response,
        };

        let mut resp = Json(serde_json::json!({
            "ok": true,
            "admin_id": state.config.admin_id,
        }))
        .into_response();
        if let Ok(hv) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, hv);
        }
        resp
    })
    .await
}

fn admin_logout_id(token: &str) -> String {
    admin_session_id(token)
}

pub async fn admin_logout(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let Some(id) = headers.get("x-logout-id") else {
        return api_err(StatusCode::BAD_REQUEST, "ログアウト対象が指定されていません");
    };
    if let Some(tok) = extract_admin_token(&headers) {
        if id.as_bytes() != admin_logout_id(&tok).as_bytes() {
            return api_err(StatusCode::CONFLICT, "管理者セッションが変わりました。再確認してください");
        }
        // クライアント切断で DB 削除後のキャッシュ無効化が欠落しないようキャンセル耐性タスクで実行する
        let state_logout = Arc::clone(&state);
        if let Err(resp) = run_uncancellable_result(async move {
            let tok_hash = hash_session_token(&tok);
            // 先に DB から削除し、未登録の偽トークンによる不要なキャッシュ世代進行を防ぐ
            match sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
                .bind(&tok_hash)
                .execute(&state_logout.pool)
                .await
            {
                Ok(res) if res.rows_affected() > 0 => {
                    state_logout.invalidate_admin_session(&tok_hash);
                }
                Ok(_) => {
                    state_logout.invalidate_admin_session_if_present(&tok_hash);
                }
                Err(e) => {
                    state_logout.invalidate_admin_session(&tok_hash);
                    return Err(api_internal_err("管理者セッション削除に失敗しました", e));
                }
            }
            Ok(())
        })
        .await
        {
            return resp;
        }
    }
    // 遅延応答で別タブの新しい Cookie を消さない。
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn admin_access_stats(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    if let Err(response) = resolve_admin(&state, &headers).await {
        return response;
    }
    let (start_unix, peaks) = state.account_access_stats();
    Json(serde_json::json!({ "start_unix": start_unix, "peaks": peaks })).into_response()
}

pub async fn admin_me(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let admin_id = match resolve_admin(&state, &headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let now = Utc::now();
    let _lifecycle_guard = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let entity_generation = match state.current_entity_generation().await {
        Ok(gen) => gen,
        Err(e) => return api_internal_err("エンティティ世代取得失敗", e),
    };
    let map_params = state.current_map_params();
    let user_count: i64 = match sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
    {
        Ok(cnt) => cnt,
        Err(e) => return api_internal_err("ユーザー件数取得失敗", e),
    };
    Json(serde_json::json!({
        "authenticated": true,
        "logout_id": extract_admin_token(&headers).map(|tok| admin_logout_id(&tok)),
        "admin_id": admin_id,
        "dev_mode": state.config.dev_mode,
        "season_id": season_id,
        "entity_generation": entity_generation,
        "season_number": state.current_cycle_id(),
        "season_start_unix": state.refill_anchor_utc(state.current_schedule()).timestamp(),
        "phase": state.phase_at(now),
        "phase_override": state.current_phase_override(),
        "prep_auto_start_at": state.current_prep_auto_start_at(),
        "tick_number": state.tick_number_at(now),
        "map_regenerated_unix": state.map_regenerated_at.read().map(|t| t.timestamp()),
        "manual_tick_offset": *state.manual_tick_offset.read(),
        "server_now_unix": now.timestamp(),
        "online_count": state.online_count.load(Ordering::Relaxed),
        "online_user_count": state.online_user_count(),
        "user_count": user_count,
        "board_width": map_params.width,
        "board_height": map_params.height,
        "map_params": map_params,
        "size_limits": all_size_limits(),
        "ap_config": state.current_ap_config(),
        "effective_max_ap": state.effective_ap_bounds_at(now).0,
        "endgame_boost_active": state.is_endgame_ap_boost_active_at(now),
        "cost_config": state.current_cost_config(),
        "game_rules": state.current_game_rules(),
        "game_title": state.current_game_title(),
        "faction_name_max_len": state.current_faction_name_max_len(),
    }))
    .into_response()
}

/// 管理者 SSE ストリームの同時接続数上限
const MAX_ADMIN_SSE_STREAMS: usize = 16;

struct AdminSseStreamGuard {
    state: Arc<AppState>,
}

impl Drop for AdminSseStreamGuard {
    fn drop(&mut self) {
        self.state
            .admin_stream_count
            .fetch_sub(1, Ordering::AcqRel);
    }
}

fn encode_admin_online_sse_data(ids: &[i64]) -> String {
    serde_json::json!({
        "online_user_count": ids.len(),
        "online_user_ids": ids,
    })
    .to_string()
}

/// 管理者コンソール向けオンライン人数・オンラインユーザー ID のリアルタイム SSE 配信
pub async fn admin_online_stream(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::convert::Infallible;
    use std::time::Duration;

    if state.is_shutting_down() {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "サーバー停止処理中のため接続できません",
        );
    }
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let Some(admin_token) = extract_admin_token(&headers) else {
        return api_err(StatusCode::UNAUTHORIZED, "管理者ログインが必要です");
    };
    if let Err(response) = resolve_admin(&state, &headers).await {
        return response;
    }

    if state
        .admin_stream_count
        .try_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            if c < MAX_ADMIN_SSE_STREAMS {
                Some(c + 1)
            } else {
                None
            }
        })
        .is_err()
    {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "管理画面のリアルタイム接続数が上限に達しています",
        );
    }

    let guard = AdminSseStreamGuard {
        state: Arc::clone(&state),
    };
    let watch_rx = state.online_users_watch.subscribe();
    let shutdown_rx = state.subscribe_shutdown();
    let mut initial_ids: Vec<i64> = state.ws_user_counts.iter().map(|e| *e.key()).collect();
    initial_ids.sort_unstable();

    let mut auth_check_interval = tokio::time::interval(Duration::from_secs(15));
    auth_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // 初回 tick は即時発火するため消費しておく
    auth_check_interval.tick().await;

    struct StreamState {
        _guard: AdminSseStreamGuard,
        state: Arc<AppState>,
        admin_token: String,
        watch_rx: tokio::sync::watch::Receiver<Arc<Vec<i64>>>,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
        auth_rx: tokio::sync::watch::Receiver<u64>,
        auth_check_interval: tokio::time::Interval,
        initial_ids: Option<Vec<i64>>,
        done: bool,
    }

    let init = StreamState {
        _guard: guard,
        state: Arc::clone(&state),
        admin_token,
        watch_rx,
        shutdown_rx,
        auth_rx: state.admin_session_cache_epoch.subscribe(),
        auth_check_interval,
        initial_ids: Some(initial_ids),
        done: false,
    };

    let stream = futures_util::stream::unfold(init, |mut st| async move {
        if st.done || *st.shutdown_rx.borrow() {
            return None;
        }
        let mut pending = st.initial_ids.take().map(Arc::new);
        loop {
            if pending.is_none() {
                tokio::select! {
                    _ = st.shutdown_rx.changed() => return None,
                    _ = st.auth_rx.changed() => {}
                    _ = st.auth_check_interval.tick() => {}
                    res = st.watch_rx.changed() => {
                        res.ok()?;
                        pending = Some(st.watch_rx.borrow_and_update().clone());
                    }
                }
            }
            // 初回も含めて送信直前に確認し、DB 照会中の失効は再照会する。
            st.auth_rx.borrow_and_update();
            let active = st.state.resolve_active_admin_session(&st.admin_token).await;
            if st.auth_rx.has_changed().ok()? {
                continue;
            }
            // DB 障害時は失効通知を送らず切断し、EventSource の再接続で再認証する。
            if active.ok()?.is_none() {
                st.done = true;
                let ev = Event::default().event("auth_expired").data("{}");
                return Some((Ok::<Event, Infallible>(ev), st));
            }
            if let Some(ids) = pending.take() {
                let ev = Event::default()
                    .event("online_users")
                    .data(encode_admin_online_sse_data(&ids));
                return Some((Ok(ev), st));
            }
        }
    });

    let mut resp = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response();
    resp.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    resp
}

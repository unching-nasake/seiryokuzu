use crate::auth;
use crate::state::AppState;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
struct OpsClientIpKey(String);

fn ops_too_many_requests_response() -> Response {
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({ "error": "リクエストが多すぎます。しばらくしてから再試行してください" })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// プロセス・バックグラウンドタスクの生存確認エンドポイント (GET /healthz)
pub async fn healthz_handler(State(state): State<Arc<AppState>>) -> Response {
    let alive = state.are_bg_tasks_alive();
    let status = if alive {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let mut resp = (
        status,
        Json(serde_json::json!({
            "ok": alive,
            "status": if alive { "ok" } else { "degraded" },
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// トラフィック受入可否（非シャットダウン・タスク生存・本番HTML読込・DB疎通）を確認するレディネスエンドポイント (GET /readyz)
pub async fn readyz_handler(State(state): State<Arc<AppState>>) -> Response {
    let not_shutting_down = !state.is_shutting_down();
    let bg_alive = state.are_bg_tasks_alive();
    let html_ok = state.static_index_ready.load(Ordering::Acquire);
    let db_ok = if not_shutting_down && bg_alive && html_ok {
        tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query_scalar::<_, i64>("SELECT 1").fetch_one(&state.pool),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|v| v == 1)
    } else {
        false
    };
    let ready = not_shutting_down && bg_alive && html_ok && db_ok;
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let mut resp = (
        status,
        Json(serde_json::json!({
            "ok": ready,
            "shutting_down": !not_shutting_down,
            "bg_tasks_alive": bg_alive,
            "html_ok": html_ok,
            "db_ok": db_ok,
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// 運用監視系エンドポイント (`/readyz`, `/metrics`) への IP 単位レート制限とクライアント IP 抽出を行う
pub async fn ops_rate_limit_middleware(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let peer_addr = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0)
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 0)));
    let ip_key = auth::extract_client_ip_with_config(peer_addr, req.headers(), &state.config);
    if matches!(req.uri().path(), "/readyz" | "/metrics")
        && !state.ops_limiter.check_and_consume(&ip_key)
    {
        return ops_too_many_requests_response();
    }
    req.extensions_mut().insert(OpsClientIpKey(ip_key));
    next.run(req).await
}

/// Prometheus テキスト形式のメトリクスを返すエンドポイント (GET /metrics、Bearer トークンまたは管理者セッション必須)
pub async fn metrics_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
) -> Response {
    let mut charged = false;
    let bearer_header_present = headers.contains_key(header::AUTHORIZATION);
    let ip_key = extensions
        .get::<OpsClientIpKey>()
        .map(|k| k.0.as_str())
        .unwrap_or("127.0.0.1");

    // 失敗で認証リミッタが枯渇中の IP は、トークン照合自体を遮断して総当たりを防ぐ
    let bearer_authorized = if bearer_header_present {
        if !state.metrics_admin_auth_limiter.check_and_consume(ip_key) {
            return ops_too_many_requests_response();
        } else {
            charged = true;
            state
                .config
                .metrics_token
                .as_deref()
                .zip(
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("Bearer "))
                        .map(str::trim),
                )
                .is_some_and(|(expected, provided)| {
                    !expected.is_empty()
                        && auth::constant_time_eq(provided.as_bytes(), expected.as_bytes())
                })
        }
    } else {
        false
    };

    let admin_authorized = if bearer_authorized {
        true
    } else if let Some(tok) = auth::admin_session_token(&headers) {
        let token_hash = auth::hash_session_token(&tok);
        let cached = state.has_active_cached_admin_session(&token_hash);
        if !charged && !cached {
            if !state.metrics_admin_auth_limiter.check_and_consume(ip_key) {
                return ops_too_many_requests_response();
            }
            charged = true;
        }
        match state.resolve_active_admin_session(&tok).await {
            Ok(Some(_)) => true,
            Ok(None) => {
                // キャッシュ確認後に失効が確定した場合も、同じ試行を一度だけ失敗に数える。
                if cached {
                    state.invalidate_admin_session_if_present(&token_hash);
                }
                if !charged && !state.metrics_admin_auth_limiter.check_and_consume(ip_key) {
                    return ops_too_many_requests_response();
                }
                false
            }
            Err(_) => return (StatusCode::SERVICE_UNAVAILABLE, [(header::CACHE_CONTROL, "no-store")]).into_response(),
        }
    } else {
        false
    };
    if charged && admin_authorized {
        state.metrics_admin_auth_limiter.refund(ip_key);
    }

    if !admin_authorized {
        let mut resp = (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "認証が必要です" })),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return resp;
    }

    let ws_total = state.online_count.load(Ordering::Relaxed);
    let ws_anon = state.anon_online_count.load(Ordering::Relaxed);
    let (board_width, board_height, snapshot_version, season_id) = {
        let b = state.board.read();
        (b.width, b.height, state.snapshot_version.load(Ordering::Relaxed), state.current_season_id())
    };
    let bg_alive = usize::from(state.are_bg_tasks_alive());
    let session_cache_entries = state.session_cache.len();
    let admin_session_cache_entries = state.admin_session_cache.len();
    let ws_broadcast_lag_total = state.ws_broadcast_lag_count.load(Ordering::Relaxed);
    let ws_broadcast_event_lag_total = state.ws_broadcast_event_lag_count.load(Ordering::Relaxed);
    let ws_direct_drop_total = state.ws_direct_drop_count.load(Ordering::Relaxed);
    let ws_direct_overflow_total = state.ws_direct_overflow_count.load(Ordering::Relaxed);
    let web_push_sent_total = state.web_push_sent_count.load(Ordering::Relaxed);
    let web_push_failed_total = state.web_push_failed_count.load(Ordering::Relaxed);
    let web_push_dropped_total = state.web_push_dropped_count.load(Ordering::Relaxed);

    let body = format!(
        concat!(
            "# HELP seiryokuzu_online_ws_total Current total WebSocket connections.\n",
            "# TYPE seiryokuzu_online_ws_total gauge\n",
            "seiryokuzu_online_ws_total {}\n",
            "# HELP seiryokuzu_online_ws_anon Current unauthenticated WebSocket connections.\n",
            "# TYPE seiryokuzu_online_ws_anon gauge\n",
            "seiryokuzu_online_ws_anon {}\n",
            "# HELP seiryokuzu_board_width Current board width.\n",
            "# TYPE seiryokuzu_board_width gauge\n",
            "seiryokuzu_board_width {}\n",
            "# HELP seiryokuzu_board_height Current board height.\n",
            "# TYPE seiryokuzu_board_height gauge\n",
            "seiryokuzu_board_height {}\n",
            "# HELP seiryokuzu_snapshot_version Monotonic board snapshot version.\n",
            "# TYPE seiryokuzu_snapshot_version counter\n",
            "seiryokuzu_snapshot_version {}\n",
            "# HELP seiryokuzu_season_id Current active season id.\n",
            "# TYPE seiryokuzu_season_id gauge\n",
            "seiryokuzu_season_id {}\n",
            "# HELP seiryokuzu_bg_tasks_alive Whether all background tasks are alive (1 or 0).\n",
            "# TYPE seiryokuzu_bg_tasks_alive gauge\n",
            "seiryokuzu_bg_tasks_alive {}\n",
            "# HELP seiryokuzu_session_cache_entries Cached user session entries.\n",
            "# TYPE seiryokuzu_session_cache_entries gauge\n",
            "seiryokuzu_session_cache_entries {}\n",
            "# HELP seiryokuzu_admin_session_cache_entries Cached admin session entries.\n",
            "# TYPE seiryokuzu_admin_session_cache_entries gauge\n",
            "seiryokuzu_admin_session_cache_entries {}\n",
            "# HELP seiryokuzu_ws_broadcast_lag_total Total WebSocket broadcast lag events.\n",
            "# TYPE seiryokuzu_ws_broadcast_lag_total counter\n",
            "seiryokuzu_ws_broadcast_lag_total {}\n",
            "# HELP seiryokuzu_ws_broadcast_event_lag_total Total WebSocket important-event broadcast lag events.\n",
            "# TYPE seiryokuzu_ws_broadcast_event_lag_total counter\n",
            "seiryokuzu_ws_broadcast_event_lag_total {}\n",
            "# HELP seiryokuzu_ws_direct_drop_total Total dropped direct WebSocket frames due to full queue.\n",
            "# TYPE seiryokuzu_ws_direct_drop_total counter\n",
            "seiryokuzu_ws_direct_drop_total {}\n",
            "# HELP seiryokuzu_ws_direct_overflow_total Total direct WebSocket channel overflow resync events.\n",
            "# TYPE seiryokuzu_ws_direct_overflow_total counter\n",
            "seiryokuzu_ws_direct_overflow_total {}\n",
            "# HELP seiryokuzu_web_push_sent_total Total Web Push notifications sent.\n",
            "# TYPE seiryokuzu_web_push_sent_total counter\n",
            "seiryokuzu_web_push_sent_total {}\n",
            "# HELP seiryokuzu_web_push_failed_total Total Web Push notification delivery failures.\n",
            "# TYPE seiryokuzu_web_push_failed_total counter\n",
            "seiryokuzu_web_push_failed_total {}\n",
            "# HELP seiryokuzu_web_push_dropped_total Total Web Push jobs dropped due to full queue.\n",
            "# TYPE seiryokuzu_web_push_dropped_total counter\n",
            "seiryokuzu_web_push_dropped_total {}\n"
        ),
        ws_total,
        ws_anon,
        board_width,
        board_height,
        snapshot_version,
        season_id,
        bg_alive,
        session_cache_entries,
        admin_session_cache_entries,
        ws_broadcast_lag_total,
        ws_broadcast_event_lag_total,
        ws_direct_drop_total,
        ws_direct_overflow_total,
        web_push_sent_total,
        web_push_failed_total,
        web_push_dropped_total
    );

    let mut resp = (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

use super::ops::{
    healthz_handler, metrics_handler, ops_rate_limit_middleware, readyz_handler,
};
use crate::api;
use crate::auth;
use crate::state::AppState;
use crate::ws;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{header, header::HeaderName, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post};
use axum::{Json, Router};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::{warn, Level};

/// アプリケーションの HTTP / WebSocket / 静的ファイルルーターを構築する
pub fn build_app_router(state: Arc<AppState>) -> Router {
    let mut api_router = Router::new()
        .route("/api/auth/register", post(api::register))
        .route("/api/auth/login", post(api::login))
        .route("/api/auth/logout", post(api::logout))
        .route("/api/auth/me", get(api::get_me))
        .route("/api/season/status", get(api::season_status))
        .route("/api/online-users", get(api::list_online_users))
        .route("/api/board/snapshot", get(api::board_snapshot))
        .route("/api/board/development", get(api::board_development_snapshot))
        .route("/api/board/encirclement", get(api::get_board_encirclement))
        .route("/api/board/cell", get(api::get_board_cell))
        .route("/api/rankings/alliances", get(api::get_alliance_rankings))
        .route("/api/rankings/players", get(api::get_player_rankings))
        .route("/api/logs", get(api::get_player_logs))
        .route("/api/timelapse/seasons", get(api::list_timelapse_seasons))
        .route("/api/timelapse/frames", get(api::list_timelapse_frames))
        .route("/api/timelapse/frames/{id}", get(api::get_timelapse_frame))
        .route("/api/timelapse/bundle", get(api::export_timelapse_bundle))
        .route("/api/factions", get(api::list_factions).post(api::create_faction))
        .route("/api/factions/display", get(api::list_faction_display))
        .route("/api/factions/{id}", get(api::get_faction_detail))
        .route("/api/factions/{id}/join", post(api::join_faction))
        .route(
            "/api/factions/{id}/join-request",
            post(api::request_join_faction).delete(api::cancel_join_request),
        )
        .route(
            "/api/factions/{id}/join-requests/{req_id}/accept",
            post(api::accept_join_request),
        )
        .route(
            "/api/factions/{id}/join-requests/{req_id}/reject",
            post(api::reject_join_request),
        )
        .route("/api/factions/{id}/leave", post(api::leave_faction))
        .route(
            "/api/factions/{id}/transfer-leader",
            post(api::transfer_faction_leader),
        )
        .route("/api/factions/{id}/dissolve", post(api::dissolve_faction))
        .route("/api/factions/{id}/secede/preview", get(api::preview_secession))
        .route("/api/factions/{id}/secede", post(api::secede_from_faction))
        .route("/api/factions/{id}/kick", post(api::kick_member))
        .route(
            "/api/factions/{id}/members/{user_id}/permissions",
            patch(api::update_member_permissions),
        )
        .route("/api/factions/{id}/settings", post(api::update_faction_settings))
        .route("/api/factions/{id}/rename", post(api::rename_faction))
        .route("/api/factions/{id}/grant-ap", post(api::grant_faction_ap))
        .route("/api/factions/{id}/refill-all-ap", post(api::refill_faction_all_ap))
        .route("/api/factions/{id}/auto-ap-charge", post(api::set_auto_ap_charge))
        .route("/api/factions/{id}/distribute-ap", post(api::distribute_faction_ap))
        .route("/api/factions/{id}/abandon/preview", post(api::preview_abandon_territory))
        .route("/api/factions/{id}/abandon", post(api::confirm_abandon_territory))
        .route("/api/auth/auto_paint", post(api::update_auto_paint))
        .route("/api/push/vapid-public-key", get(api::get_push_vapid_public_key))
        .route("/api/push/status", post(api::push_subscription_status))
        .route("/api/push/subscribe", post(api::subscribe_push))
        .route("/api/push/unsubscribe", post(api::unsubscribe_push))
        .route("/api/notifications", get(api::list_notifications))
        .route("/api/notifications/read", post(api::mark_notifications_read))
        .route("/api/notifications/clear", post(api::clear_notifications))
        .route("/api/diplomacy/wars/{id}", post(api::change_campaign))
        .route("/api/diplomacy/alliances", post(api::change_alliance))
        .route("/api/diplomacy/protectorates", post(api::change_protectorate))
        .route(
            "/api/diplomacy/protectorates/connectivity",
            post(api::check_protectorate_connectivity),
        )
        .route("/api/diplomacy", get(api::get_diplomacy))
        .route("/api/diplomacy/ceasefire/propose", post(api::propose_ceasefire))
        .route(
            "/api/diplomacy/ceasefire/propose-conditional",
            post(api::propose_ceasefire),
        )
        .route(
            "/api/diplomacy/ceasefire/scheduled/{target_faction_id}",
            get(api::get_scheduled_ceasefire),
        )
        .route(
            "/api/diplomacy/ceasefire/joint/{war}/{kind}/{id}",
            get(api::get_joint_ceasefire),
        )
        .route(
            "/api/diplomacy/ceasefire/{id}",
            get(api::get_ceasefire_proposal),
        )
        .route(
            "/api/diplomacy/ceasefire/{id}/respond",
            post(api::respond_ceasefire),
        )
        .route(
            "/api/diplomacy/ceasefire/{id}/cancel",
            post(api::cancel_ceasefire),
        )
        .route("/api/diplomacy/cession/propose", post(api::propose_cession))
        .route("/api/diplomacy/cession/request", post(api::request_cession))
        .route("/api/diplomacy/cession/{id}", get(api::get_cession_proposal))
        .route(
            "/api/diplomacy/cession/{id}/respond",
            post(api::respond_cession),
        )
        .route(
            "/api/diplomacy/cession/{id}/cancel",
            post(api::cancel_cession),
        )
        .route(
            "/api/diplomacy/points/send",
            post(api::send_faction_points),
        )
        .route(
            "/api/diplomacy/points/request",
            post(api::request_faction_points),
        )
        .route(
            "/api/diplomacy/points/proposals/{id}/respond",
            post(api::respond_point_proposal),
        )
        .route(
            "/api/diplomacy/points/proposals/{id}/cancel",
            post(api::cancel_point_proposal),
        )
        .route("/api/admin/login", post(api::admin_login))
        .route("/api/admin/logout", post(api::admin_logout))
        .route("/api/admin/me", get(api::admin_me))
        .route("/api/admin/access-stats", get(api::admin_access_stats))
        .route("/api/admin/online/stream", get(api::admin_online_stream))
        .route("/api/admin/map/regenerate", post(api::admin_regenerate_map))
        .route("/api/admin/phase", post(api::admin_set_phase))
        .route("/api/admin/tick", post(api::admin_trigger_tick))
        .route("/api/admin/timelapse/capture", post(api::admin_capture_timelapse))
        .route("/api/admin/db/backups", get(api::admin_list_db_backups))
        .route("/api/admin/db/backup", post(api::admin_create_db_backup))
        .route("/api/admin/db/backup/rotate", post(api::admin_rotate_db_backups))
        .route("/api/admin/ap_config", post(api::admin_update_ap_config))
        .route("/api/admin/cost_config", post(api::admin_update_cost_config_http_route))
        .route("/api/admin/rules_config", post(api::admin_update_rules_config_http_route))
        .route("/api/admin/all_config", post(api::admin_update_all_config_http_route))
        .route("/api/admin/game_title", post(api::admin_update_game_title))
        .route("/api/admin/point_unit", post(api::admin_update_point_unit))
        .route("/api/admin/factions/{id}/rename", post(api::admin_rename_faction))
        .route("/api/admin/factions/{id}", delete(api::admin_delete_faction))
        .route("/api/admin/users/{id}", delete(api::admin_delete_user))
        .route("/api/admin/users/merge", post(api::admin_merge_user))
        .route("/api/admin/debug/accounts", get(api::admin_debug_list_accounts))
        .route("/api/admin/dns/reverse", get(api::admin_reverse_dns))
        .route("/api/admin/debug/grant_ap", post(api::admin_debug_grant_ap))
        .route("/api/admin/logs", get(api::admin_get_logs))
        .route("/ws", get(ws::ws_handler));

    // 開発用デバッグ勢力生成・代理ログイン・Bot制御は dev_mode 有効時のみ登録する
    if state.config.dev_mode {
        api_router = api_router
            .route("/api/admin/debug/sync", get(api::admin_debug_sync))
            .route("/api/admin/debug/seed_factions", post(api::admin_debug_seed_factions))
            .route("/api/admin/debug/impersonate", post(api::admin_debug_impersonate))
            .route("/api/admin/debug/bot/config", post(api::admin_debug_bot_config))
            .route("/api/admin/debug/bot/step", post(api::admin_debug_bot_step))
            .layer(from_fn_with_state(
                Arc::clone(&state),
                reject_bot_impersonation_if_user_online_middleware,
            ));
    }

    // 未定義の /api/* パスが静的ファイルフォールバック(index.html)に流れないよう 404 JSON を返す
    api_router = api_router
        .route("/api", any(api_not_found_handler))
        .route("/api/", any(api_not_found_handler))
        .route("/api/{*path}", any(api_not_found_handler));

    let mut api_router = api_router
        .layer(from_fn_with_state(
            Arc::clone(&state),
            reject_mutating_requests_during_shutdown_middleware,
        ))
        .layer(from_fn(api_default_cache_control_middleware))
        .layer(from_fn_with_state(
            Arc::clone(&state),
            csrf_same_origin_middleware,
        ))
        .layer(from_fn(http_request_timeout_middleware))
        .layer(DefaultBodyLimit::max(64 * 1024));

    // ALLOWED_ORIGINS は設定読み込み/AppState生成時に正規化済み
    if !state.config.allowed_origins.is_empty() {
        let origins: Vec<HeaderValue> = state
            .config
            .allowed_origins
            .iter()
            .filter_map(|norm| match HeaderValue::from_str(norm) {
                Ok(hv) => Some(hv),
                Err(_) => {
                    warn!("CORS 許可オリジンのヘッダ変換に失敗したため除外しました: {:?}", norm);
                    None
                }
            })
            .collect();
        if !origins.is_empty() {
            let cors = CorsLayer::new()
                .allow_origin(origins)
                .allow_credentials(true)
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([
                    HeaderName::from_static("x-dev-replay"),
                    header::CONTENT_TYPE,
                    header::AUTHORIZATION,
                    HeaderName::from_static("x-admin-token"),
                    HeaderName::from_static("x-admin-session-id"),
                    HeaderName::from_static("x-logout-id"),
                    HeaderName::from_static("x-admin-session-id"),
                    HeaderName::from_static("x-expected-entity-generation"),
                    HeaderName::from_static("x-expected-faction-id"),
                    HeaderName::from_static("x-alliance-generation"),
                    HeaderName::from_static("x-secession-board-id"),
                    HeaderName::from_static("x-expected-user-id"),
                    HeaderName::from_static("x-expected-request-id"),
                    HeaderName::from_static("x-confirmed-names"),
                    HeaderName::from_static("x-confirmed-timelapse-ids"),
                    HeaderName::from_static("x-explicit-max-ticks"),
                    HeaderName::from_static("x-reset-max-ticks-auto"),
                    HeaderName::from_static("x-preserve-timelapse-retention"),
                    HeaderName::from_static("x-expected-timelapse-retention"),
                    HeaderName::from_static("x-idempotency-key"),
                    HeaderName::from_static("x-seiryokuzu-client-id"),
                ])
                .expose_headers([
                    HeaderName::from_static("x-login-result"),
                    HeaderName::from_static("x-dev-patches"),
                    HeaderName::from_static("x-board-width"),
                    HeaderName::from_static("x-board-height"),
                    HeaderName::from_static("x-snapshot-version"),
                    HeaderName::from_static("x-board-generation"),
                    HeaderName::from_static("x-board-persistent-generation"),
                ]);
            api_router = api_router.layer(cors);
        }
    }

    let api_router = api_router.with_state(Arc::clone(&state));
    let ops_router = Router::new()
        .route("/healthz", get(healthz_handler))
        .route("/readyz", get(readyz_handler))
        .route("/metrics", get(metrics_handler))
        .layer(from_fn_with_state(
            Arc::clone(&state),
            ops_rate_limit_middleware,
        ))
        .layer(from_fn(http_request_timeout_middleware))
        .with_state(Arc::clone(&state));

    // クライアント静的ファイル配信（API 専用起動時は assets・SPA・静的フォールバックを一切登録しない）
    let mut base_router = ops_router.merge(api_router);
    if state.config.static_dir.as_os_str().is_empty() {
        state
            .static_index_ready
            .store(true, std::sync::atomic::Ordering::Release);
    } else {
        // /assets/* は存在しない旧ハッシュ要求時に index.html へフォールバックせず 404 を返す
        // /, /index.html, SPA フォールバック、/manifest.webmanifest は現在のゲームタイトルを動的反映する
        let static_root = Arc::new(
            std::fs::canonicalize(&state.config.static_dir)
                .map(crate::config::normalize_verbatim_prefix)
                .unwrap_or_else(|_| crate::config::resolve_normalized_path(&state.config.static_dir)),
        );
        let dynamic_assets = Arc::new(DynamicStaticAssets::load(
            &static_root,
            state.config.dev_mode,
        ));
        let html_ready = !state.config.requires_static_index_html() || dynamic_assets.index_template.is_some();
        state
            .static_index_ready
            .store(html_ready, std::sync::atomic::Ordering::Release);
        let dynamic_state = (Arc::clone(&state), dynamic_assets);
        let assets_service = ServeDir::new(static_root.join("assets"));
        let spa_fallback = get(serve_dynamic_index_html).with_state(dynamic_state.clone());
        let static_service = ServeDir::new(static_root.as_path()).fallback(spa_fallback);
        let static_router = Router::new()
            .route("/", get(serve_dynamic_index_html))
            .route("/index.html", get(serve_dynamic_index_html))
            .route("/manifest.webmanifest", get(serve_dynamic_manifest))
            .with_state(dynamic_state)
            .nest_service("/assets", assets_service)
            .fallback_service(static_service)
            .layer(from_fn_with_state(
                static_root,
                static_containment_middleware,
            ))
            .layer(from_fn(static_cache_control_middleware))
            .layer(from_fn(http_request_timeout_middleware));
        base_router = base_router.fallback_service(static_router);
    }

    // SharedArrayBuffer 有効化のための COOP/COEP ヘッダおよびセキュリティヘッダを付与
    let strict_https = state.config.cookie_secure && !state.config.dev_mode;
    let turnstile_enabled = state.config.turnstile_enabled();
    let csp_value = build_csp_header(strict_https, turnstile_enabled);
    let coep_value = if turnstile_enabled {
        "credentialless"
    } else {
        "require-corp"
    };
    let mut app = base_router
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::DEBUG))
                .on_response(DefaultOnResponse::new().level(Level::DEBUG)),
        )
        .layer(
            CompressionLayer::new().compress_when(
                DefaultPredicate::new()
                    .and(NotForContentType::new("application/vnd.seiryokuzu.timelapse-bundle"))
                    .and(NotForContentType::new("text/event-stream")),
            ),
        )
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("cross-origin-embedder-policy"),
            HeaderValue::from_static(coep_value),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("content-security-policy"),
            HeaderValue::from_static(csp_value),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("accept-ch"),
            HeaderValue::from_static(
                "Sec-CH-UA-Platform, Sec-CH-UA-Platform-Version, Sec-CH-UA-Model",
            ),
        ));
    if strict_https {
        app = app.layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("strict-transport-security"),
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        ));
    }
    app
}

/// 実行モードおよび Turnstile 有効状態に応じた CSP ヘッダ値を返す
pub(super) fn build_csp_header(strict_https: bool, turnstile_enabled: bool) -> &'static str {
    match (strict_https, turnstile_enabled) {
        (true, false) => "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' wss:; worker-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        (false, false) => "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss:; worker-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        (true, true) => "default-src 'self'; script-src 'self' https://challenges.cloudflare.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' wss: https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; worker-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
        (false, true) => "default-src 'self'; script-src 'self' https://challenges.cloudflare.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss: https://challenges.cloudflare.com; frame-src https://challenges.cloudflare.com; worker-src 'self' blob:; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
    }
}

/// API レスポンスに既定の Cache-Control: no-store を付与する（ハンドラ側で明示指定済みの場合は維持）
async fn api_default_cache_control_middleware(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    if !resp.headers().contains_key(header::CACHE_CONTROL) {
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

/// 未定義の `/api/*` パスに対する 404 JSON レスポンス
async fn api_not_found_handler() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "error": "指定された API エンドポイントが見つかりません"
        })),
    )
        .into_response()
}

/// 静的アセット配信に適切な Cache-Control ヘッダを付与するミドルウェア
async fn static_cache_control_middleware(req: Request, next: Next) -> Response {
    let is_hashed_asset = req.uri().path().starts_with("/assets/");
    let mut resp = next.run(req).await;
    if resp.status() == StatusCode::OK && !resp.headers().contains_key(header::CACHE_CONTROL) {
        // HTML フォールバック等へ誤って長期キャッシュが付与されるのを防ぐ二重ガード
        let is_html = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.trim_start().starts_with("text/html"));
        let val = if is_hashed_asset && !is_html {
            HeaderValue::from_static("public, max-age=31536000, immutable")
        } else {
            HeaderValue::from_static("no-cache")
        };
        resp.headers_mut().insert(header::CACHE_CONTROL, val);
    }
    resp
}

/// WebSocket 以外の HTTP リクエストに対して指定タイムアウトを適用する内部ミドルウェア
pub(super) async fn http_request_timeout_with_duration(
    req: Request,
    next: Next,
    timeout: Duration,
) -> Response {
    if req.uri().path() == "/ws" || req.uri().path() == "/api/admin/online/stream" {
        return next.run(req).await;
    }
    match tokio::time::timeout(timeout, next.run(req)).await {
        Ok(res) => res,
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(serde_json::json!({
                "error": "リクエストがタイムアウトしました"
            })),
        )
            .into_response(),
    }
}

/// WebSocket 以外の HTTP リクエストに対して上限タイムアウト（通常 60 秒、DB バックアップ 180 秒）を適用するミドルウェア
async fn http_request_timeout_middleware(req: Request, next: Next) -> Response {
    let timeout = if req.uri().path() == "/api/admin/db/backup" {
        Duration::from_secs(180)
    } else {
        Duration::from_secs(60)
    };
    http_request_timeout_with_duration(req, next, timeout).await
}

/// `dev_mode` 限定: Bot 代理ログインセッションによる状態変更時に、対象ユーザーが既に WS オンライン中なら 409 で拒否する。
/// 通常の本人セッション・管理者の手動代理ログイン・通常 Tick の自動塗りには影響しない。
async fn reject_bot_impersonation_if_user_online_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.config.dev_mode
        && matches!(
            *req.method(),
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
        && !state.debug_bot_session_tokens.is_empty()
    {
        let tok_opt = req
            .headers()
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|cookie_hdr| {
                cookie_hdr.split(';').find_map(|part| {
                    let (k, val) = part.trim().split_once('=')?;
                    (k == "seiryokuzu_session").then(|| val.trim().to_string())
                })
            })
            .or_else(|| {
                req.headers()
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|h| h.strip_prefix("Bearer ").map(|s| s.trim().to_string()))
            });
        if let Some(tok) = tok_opt {
            let tok_hash = crate::auth::hash_session_token(&tok);
            if let Some(uid_entry) = state.debug_bot_session_tokens.get(&tok_hash) {
                let uid = *uid_entry.value();
                if state.current_online_user_ids().contains(&uid) {
                    return (
                        StatusCode::CONFLICT,
                        axum::Json(serde_json::json!({
                            "error": "人間がオンライン操作中のため Bot 操作を中止しました",
                            "code": "human_user_online",
                        })),
                    )
                        .into_response();
                }
            }
        }
    }
    next.run(req).await
}

/// シャットダウン処理中の新規状態変更系 HTTP リクエストを 503 で拒否するミドルウェア
pub(super) async fn reject_mutating_requests_during_shutdown_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.is_shutting_down()
        && matches!(
            *req.method(),
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "サーバーが停止処理中のためリクエストを受け付けられません"
            })),
        )
            .into_response();
    }
    next.run(req).await
}

/// 状態変更系 HTTP メソッドに対して Same-Origin / 許可オリジンを検証する CSRF 対策ミドルウェア
pub(super) async fn csrf_same_origin_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let trust_proxy_for_req = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| state.config.is_trusted_proxy(ci.0.ip()))
        .unwrap_or(state.config.trust_proxy);
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && !auth::is_same_origin_request(
        req.headers(),
        &state.config.allowed_origins,
        state.config.dev_mode,
        trust_proxy_for_req,
        state.config.cookie_secure && !state.config.dev_mode,
    ) {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "不正なオリジンからのリクエストです"
            })),
        )
            .into_response();
    }
    next.run(req).await
}

/// HTML テキスト・属性値向けに特殊文字をエスケープする
fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 指定した meta タグの content 属性値を置換する（存在する場合のみ）
fn replace_meta_content(html: &str, attr_marker: &str, escaped_value: &str) -> String {
    let Some(marker_pos) = html.find(attr_marker) else {
        return html.to_string();
    };
    let rest = &html[marker_pos..];
    let Some(tag_end) = rest.find('>') else {
        return html.to_string();
    };
    let tag = &rest[..tag_end];
    let Some(content_pos) = tag.find("content=\"") else {
        return html.to_string();
    };
    let val_start = marker_pos + content_pos + "content=\"".len();
    let Some(val_len) = html[val_start..marker_pos + tag_end].find('"') else {
        return html.to_string();
    };
    let mut out = String::with_capacity(html.len() + escaped_value.len());
    out.push_str(&html[..val_start]);
    out.push_str(escaped_value);
    out.push_str(&html[val_start + val_len..]);
    out
}

/// index.html 内の <title> および対象 <meta> タグを現在のゲームタイトルで置換する
pub(super) fn inject_game_title_into_html(html: &str, game_title: &str) -> String {
    let escaped = escape_html(game_title);
    let mut out = if let (Some(start), Some(end)) = (html.find("<title>"), html.find("</title>")) {
        let title_start = start + "<title>".len();
        if title_start <= end {
            let mut replaced = String::with_capacity(html.len() + escaped.len());
            replaced.push_str(&html[..title_start]);
            replaced.push_str(&escaped);
            replaced.push_str(&html[end..]);
            replaced
        } else {
            html.to_string()
        }
    } else {
        html.to_string()
    };
    out = replace_meta_content(&out, r#"name="apple-mobile-web-app-title""#, &escaped);
    out = replace_meta_content(&out, r#"property="og:title""#, &escaped);
    out
}

#[derive(Clone)]
struct RenderedDynamicAsset {
    title: String,
    body: String,
    etag: HeaderValue,
}

struct DynamicStaticAssets {
    static_root: std::path::PathBuf,
    index_template: Option<String>,
    manifest_template: Option<String>,
    index_rendered: parking_lot::RwLock<Option<RenderedDynamicAsset>>,
    manifest_rendered: parking_lot::RwLock<Option<RenderedDynamicAsset>>,
}

/// 確定済み公開ルートの実体配下にある通常ファイルに限定して UTF-8 テキストを読み込む
fn read_contained_static_text(static_root: &std::path::Path, rel_name: &str) -> Option<String> {
    crate::config::read_contained_static_text(static_root, rel_name).ok()
}

impl DynamicStaticAssets {
    fn load(static_root: &std::path::Path, dev_mode: bool) -> Self {
        let (index_template, manifest_template) = if dev_mode || static_root.as_os_str().is_empty() {
            (None, None)
        } else {
            (
                read_contained_static_text(static_root, "index.html"),
                read_contained_static_text(static_root, "manifest.webmanifest"),
            )
        };
        Self {
            static_root: static_root.to_path_buf(),
            index_template,
            manifest_template,
            index_rendered: parking_lot::RwLock::new(None),
            manifest_rendered: parking_lot::RwLock::new(None),
        }
    }
}

fn compute_strong_etag(body: &str) -> HeaderValue {
    let digest = Sha256::digest(body.as_bytes());
    let tag = format!("\"{}\"", hex::encode(&digest[..12]));
    HeaderValue::from_str(&tag).unwrap_or_else(|_| HeaderValue::from_static("\"0\""))
}

fn if_none_match_matches(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let Ok(expected) = etag.to_str() else {
        return false;
    };
    let Some(raw) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    raw.split(',').any(|part| {
        let candidate = part.trim();
        candidate == "*" || candidate == expected || candidate.strip_prefix("W/") == Some(expected)
    })
}

fn render_manifest_with_title(raw_manifest: &str, title: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw_manifest) {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "name".to_string(),
                    serde_json::Value::String(title.to_string()),
                );
                obj.insert(
                    "short_name".to_string(),
                    serde_json::Value::String(title.to_string()),
                );
            }
            serde_json::to_string(&val).unwrap_or_else(|_| raw_manifest.to_string())
        }
        Err(_) => raw_manifest.to_string(),
    }
}

fn build_dynamic_asset_response(
    req_headers: &HeaderMap,
    content_type: &'static str,
    body: String,
    etag: HeaderValue,
) -> Response {
    if if_none_match_matches(req_headers, &etag) {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::ETAG, etag),
        ],
        body,
    )
        .into_response()
}

/// 現在のゲームタイトルを埋め込んだ index.html を返すハンドラ
async fn serve_dynamic_index_html(
    State((state, assets)): State<(Arc<AppState>, Arc<DynamicStaticAssets>)>,
    req_headers: HeaderMap,
) -> Response {
    let title = state.current_game_title();
    if state.config.dev_mode {
        let root = assets.static_root.clone();
        let Ok(Some(raw_html)) =
            tokio::task::spawn_blocking(move || read_contained_static_text(&root, "index.html"))
                .await
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let body = inject_game_title_into_html(&raw_html, &title);
        let etag = compute_strong_etag(&body);
        return build_dynamic_asset_response(&req_headers, "text/html; charset=utf-8", body, etag);
    }
    if let Some(cached) = assets.index_rendered.read().as_ref() {
        if cached.title == title {
            return build_dynamic_asset_response(
                &req_headers,
                "text/html; charset=utf-8",
                cached.body.clone(),
                cached.etag.clone(),
            );
        }
    }
    let Some(raw_html) = assets.index_template.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = inject_game_title_into_html(raw_html, &title);
    let etag = compute_strong_etag(&body);
    *assets.index_rendered.write() = Some(RenderedDynamicAsset {
        title,
        body: body.clone(),
        etag: etag.clone(),
    });
    build_dynamic_asset_response(&req_headers, "text/html; charset=utf-8", body, etag)
}

/// 現在のゲームタイトルを埋め込んだ manifest.webmanifest を返すハンドラ
async fn serve_dynamic_manifest(
    State((state, assets)): State<(Arc<AppState>, Arc<DynamicStaticAssets>)>,
    req_headers: HeaderMap,
) -> Response {
    let title = state.current_game_title();
    if state.config.dev_mode {
        let root = assets.static_root.clone();
        let Ok(Some(raw_manifest)) = tokio::task::spawn_blocking(move || {
            read_contained_static_text(&root, "manifest.webmanifest")
        })
        .await
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let body = render_manifest_with_title(&raw_manifest, &title);
        let etag = compute_strong_etag(&body);
        return build_dynamic_asset_response(
            &req_headers,
            "application/manifest+json; charset=utf-8",
            body,
            etag,
        );
    }
    if let Some(cached) = assets.manifest_rendered.read().as_ref() {
        if cached.title == title {
            return build_dynamic_asset_response(
                &req_headers,
                "application/manifest+json; charset=utf-8",
                cached.body.clone(),
                cached.etag.clone(),
            );
        }
    }
    let Some(raw_manifest) = assets.manifest_template.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = render_manifest_with_title(raw_manifest, &title);
    let etag = compute_strong_etag(&body);
    *assets.manifest_rendered.write() = Some(RenderedDynamicAsset {
        title,
        body: body.clone(),
        etag: etag.clone(),
    });
    build_dynamic_asset_response(
        &req_headers,
        "application/manifest+json; charset=utf-8",
        body,
        etag,
    )
}

fn percent_decode_uri_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 静的配信リクエストが公開ツリーの実体配下から外部（シンボリックリンク・ジャンクション等）へ脱出しないか検証する。
/// 通常のファイル不存在 (`NotFound`) は正当な SPA フォールバックのため許可し、
/// 実体確認不能（壊れたリンク・権限エラー等）や公開ルート外への実体到達は拒否する。
fn is_static_request_contained(static_root: &std::path::Path, raw_uri_path: &str) -> bool {
    let Ok(canon_root) = std::fs::canonicalize(static_root)
        .map(crate::config::normalize_verbatim_prefix)
    else {
        return false;
    };
    if matches!(raw_uri_path, "/" | "/index.html" | "/manifest.webmanifest") {
        // 動的 index/manifest はハンドラ側でも read_contained_static_text で同一境界を検証する
        return true;
    }
    let Some(decoded) = percent_decode_uri_path(raw_uri_path) else {
        return false;
    };
    if decoded.contains('\0') || decoded.contains('\\') {
        return false;
    }
    let mut cur = canon_root.clone();
    let mut resolved_leaf_dir: Option<std::path::PathBuf> = None;
    for seg in decoded.trim_start_matches('/').split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return false;
        }
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(_) => {
                let Ok(canon) = std::fs::canonicalize(&cur)
                    .map(crate::config::normalize_verbatim_prefix)
                else {
                    // 壊れたリンク等で実体確認不能なパスは遮断する
                    return false;
                };
                if !crate::config::path_starts_with_os(&canon, &canon_root) {
                    return false;
                }
                resolved_leaf_dir = if canon.is_dir() { Some(canon) } else { None };
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 通常のファイル不存在: 正当な SPA ルートまたは assets 404 に委ねる
                resolved_leaf_dir = None;
                break;
            }
            Err(_) => {
                // 権限不足等の実体確認不能エラーは安全側で遮断する
                return false;
            }
        }
    }

    // ディレクトリ要求時に ServeDir が自動配信する index.html についても同一境界を検証する
    if let Some(dir) = resolved_leaf_dir {
        let dir_index = dir.join("index.html");
        match std::fs::symlink_metadata(&dir_index) {
            Ok(_) => {
                let Ok(canon_idx) = std::fs::canonicalize(&dir_index)
                    .map(crate::config::normalize_verbatim_prefix)
                else {
                    return false;
                };
                if !crate::config::path_starts_with_os(&canon_idx, &canon_root) {
                    return false;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

/// 静的配信が許可された公開ツリー実体配下に限定されるよう、リンク経由の外部到達を 404 で遮断するミドルウェア
async fn static_containment_middleware(
    State(static_root): State<Arc<std::path::PathBuf>>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    let uri_path = req.uri().path().to_string();
    let root = Arc::clone(&static_root);
    let allowed = tokio::task::spawn_blocking(move || is_static_request_contained(&root, &uri_path))
        .await
        .unwrap_or(false);
    if !allowed {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(req).await
}

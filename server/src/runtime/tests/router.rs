use super::super::router::*;
use super::{call_router, test_config_with_origins};
use crate::board::Board;
use crate::db;
use crate::map_gen::MapGenParams;
use crate::state::AppState;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use axum::middleware::from_fn;
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn unknown_api_route_returns_404_json_with_cors_headers() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec!["https://example.com".into()]),
        pool,
        board,
        params,
        1,
    ));
    let mut app = build_app_router(state);

    for uri in ["/api", "/api/", "/api/nonexistent"] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::ORIGIN, "https://example.com")
            .body(Body::empty())
            .unwrap();
        let resp = call_router(&mut app, req).await;

        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "uri={}", uri);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "uri={}",
            uri
        );
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("https://example.com"),
            "uri={}",
            uri
        );
    }
}
#[tokio::test]
async fn http_request_timeout_returns_504_and_skips_ws() {
    let mut app = Router::new()
        .route(
            "/api/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                StatusCode::OK
            }),
        )
        .route(
            "/ws",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                StatusCode::OK
            }),
        )
        .layer(from_fn(|req, next| {
            http_request_timeout_with_duration(req, next, Duration::from_millis(30))
        }));

    let slow_req = Request::builder()
        .method(Method::GET)
        .uri("/api/slow")
        .body(Body::empty())
        .unwrap();
    let slow_resp = call_router(&mut app, slow_req).await;
    assert_eq!(slow_resp.status(), StatusCode::GATEWAY_TIMEOUT);

    let ws_req = Request::builder()
        .method(Method::GET)
        .uri("/ws")
        .body(Body::empty())
        .unwrap();
    let ws_resp = call_router(&mut app, ws_req).await;
    assert_eq!(ws_resp.status(), StatusCode::OK);
}
#[tokio::test]
async fn cors_layer_normalizes_origins_and_excludes_invalid_ones() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![
            "https://Example.com:443/".into(),
            "http://:80".into(),
            "http://example.com:99999".into(),
        ]),
        pool,
        board,
        params,
        1,
    ));
    let mut app = build_app_router(state);

    for (path, requested_header, origin, allowed) in [
        ("/api/auth/logout", "x-logout-id", "https://example.com", true),
        ("/api/auth/logout", "x-logout-id", "https://other.example", false),
        ("/api/admin/tick", "x-admin-session-id, x-expected-entity-generation", "https://example.com", true),
        ("/api/admin/tick", "x-admin-session-id, x-expected-entity-generation", "https://other.example", false),
    ] {
        let request = Request::builder()
            .method(Method::OPTIONS)
            .uri(path)
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, requested_header)
            .body(Body::empty())
            .unwrap();
        let response = call_router(&mut app, request).await;
        let headers = response.headers();
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()),
            allowed.then_some(origin)
        );
        if allowed {
            assert!(response.status().is_success());
            assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_CREDENTIALS], "true");
            assert!(headers[header::ACCESS_CONTROL_ALLOW_METHODS].to_str().unwrap()
                .split(',').any(|method| method.trim() == "POST"));
            let allow_headers = headers[header::ACCESS_CONTROL_ALLOW_HEADERS].to_str().unwrap();
            for name in requested_header.split(',').map(str::trim) {
                assert!(allow_headers
                    .split(',').any(|allowed_name| allowed_name.trim().eq_ignore_ascii_case(name)));
            }
        }
    }

    // 大文字・デフォルトポート・末尾スラッシュ付きで渡されたオリジンも正規化されて許可される
    let ok_req = Request::builder()
        .method(Method::GET)
        .uri("/api/nonexistent")
        .header(header::ORIGIN, "https://example.com")
        .body(Body::empty())
        .unwrap();
    let ok_resp = call_router(&mut app, ok_req).await;
    assert_eq!(
        ok_resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://example.com")
    );
    let exposed = ok_resp
        .headers()
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let exposed_list: Vec<&str> = exposed.split(',').map(|s| s.trim()).collect();
    assert!(!exposed_list.contains(&"x-board-size"));
    assert!(
        exposed_list.contains(&"x-board-width") && exposed_list.contains(&"x-board-height"),
        "CORS expose_headers に x-board-width / x-board-height が含まれていません: {}",
        exposed
    );

    // 不正オリジンは除外されているため Access-Control-Allow-Origin が付与されない
    let bad_req = Request::builder()
        .method(Method::GET)
        .uri("/api/nonexistent")
        .header(header::ORIGIN, "http://:80")
        .body(Body::empty())
        .unwrap();
    let bad_resp = call_router(&mut app, bad_req).await;
    assert!(bad_resp
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());
}
#[tokio::test]
async fn compression_layer_and_static_cache_headers_work_without_double_gzip() {
    use axum::body::to_bytes;
    use axum::extract::ConnectInfo;

    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_static_test_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let assets_dir = temp_dir.join("assets");
    std::fs::create_dir_all(&assets_dir).unwrap();
    std::fs::write(temp_dir.join("index.html"), "<html><body>ok</body></html>").unwrap();
    std::fs::write(
        assets_dir.join("bundle.js"),
        "console.log('hello seiryokuzu asset cache test');".repeat(20),
    )
    .unwrap();

    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = temp_dir.clone();
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let mut app = build_app_router(state);

    // 1. JSON API は Accept-Encoding: gzip に対して gzip 圧縮される
    let mut api_req = Request::builder()
        .method(Method::GET)
        .uri("/api/season/status")
        .header(header::ACCEPT_ENCODING, "gzip")
        .body(Body::empty())
        .unwrap();
    api_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
    let api_resp = call_router(&mut app, api_req).await;
    assert_eq!(api_resp.status(), StatusCode::OK);
    assert_eq!(
        api_resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );

    // 2. 既に gzip 済みの /api/board/snapshot は二重圧縮されずそのまま有効な gzip を返す
    let mut snap_req = Request::builder()
        .method(Method::GET)
        .uri("/api/board/snapshot")
        .header(header::ACCEPT_ENCODING, "gzip")
        .body(Body::empty())
        .unwrap();
    snap_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))));
    let snap_resp = call_router(&mut app, snap_req).await;
    assert_eq!(snap_resp.status(), StatusCode::OK);
    assert_eq!(
        snap_resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let snap_gz = to_bytes(snap_resp.into_body(), usize::MAX).await.unwrap();
    let mut decoder = flate2::read::GzDecoder::new(&snap_gz[..]);
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut decoded).unwrap();
    assert_eq!(decoded.len(), 100 * 100 * 8);

    // 3. /assets/* 静的配信には長期 immutable キャッシュが付与される
    let asset_req = Request::builder()
        .method(Method::GET)
        .uri("/assets/bundle.js")
        .header(header::ACCEPT_ENCODING, "gzip")
        .body(Body::empty())
        .unwrap();
    let asset_resp = call_router(&mut app, asset_req).await;
    assert_eq!(asset_resp.status(), StatusCode::OK);
    assert_eq!(
        asset_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(
        asset_resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );

    // 4. 存在しない /assets/* は index.html へフォールバックせず 404 となり immutable も付かない
    let missing_asset_req = Request::builder()
        .method(Method::GET)
        .uri("/assets/missing.js")
        .body(Body::empty())
        .unwrap();
    let missing_asset_resp = call_router(&mut app, missing_asset_req).await;
    assert_eq!(missing_asset_resp.status(), StatusCode::NOT_FOUND);
    assert_ne!(
        missing_asset_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );

    // 5. SPA ルートは index.html へフォールバックし no-cache が付与される
    let spa_req = Request::builder()
        .method(Method::GET)
        .uri("/unknown-page")
        .body(Body::empty())
        .unwrap();
    let spa_resp = call_router(&mut app, spa_req).await;
    assert_eq!(spa_resp.status(), StatusCode::OK);
    assert_eq!(
        spa_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn dynamic_html_and_manifest_reflect_game_title_with_escaping() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_title_test_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    std::fs::write(
        temp_dir.join("index.html"),
        r#"<!doctype html><html><head><meta name="apple-mobile-web-app-title" content="勢力図" /><meta property="og:title" content="勢力図" /><title>勢力図</title></head><body>ok</body></html>"#,
    )
    .unwrap();
    std::fs::write(
        temp_dir.join("manifest.webmanifest"),
        r#"{"name":"勢力図","short_name":"勢力図","display":"standalone"}"#,
    )
    .unwrap();

    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = temp_dir.clone();
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    *state.game_title.write() = r#"戦記 & <勢力図> "2026""#.to_string();
    let mut app = build_app_router(state);

    // ルート HTML のメタ情報とタイトルがエスケープ済みで置換される
    let html_req = Request::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .unwrap();
    let html_resp = call_router(&mut app, html_req).await;
    assert_eq!(html_resp.status(), StatusCode::OK);
    let html_body = String::from_utf8(
        axum::body::to_bytes(html_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let expected_escaped = r#"戦記 &amp; &lt;勢力図&gt; &quot;2026&quot;"#;
    assert!(html_body.contains(&format!("<title>{}</title>", expected_escaped)));
    assert!(html_body.contains(&format!(
        r#"name="apple-mobile-web-app-title" content="{}""#,
        expected_escaped
    )));
    assert!(html_body.contains(&format!(
        r#"property="og:title" content="{}""#,
        expected_escaped
    )));

    // manifest.webmanifest の name / short_name も更新される
    let manifest_req = Request::builder()
        .method(Method::GET)
        .uri("/manifest.webmanifest")
        .body(Body::empty())
        .unwrap();
    let manifest_resp = call_router(&mut app, manifest_req).await;
    assert_eq!(manifest_resp.status(), StatusCode::OK);
    let manifest_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(manifest_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest_json["name"], r#"戦記 & <勢力図> "2026""#);
    assert_eq!(manifest_json["short_name"], r#"戦記 & <勢力図> "2026""#);

    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn json_body_limit_allows_64_kib_and_rejects_one_more_byte() {
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]), db::init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]), MapGenParams::default_with_seed(1), 1,
    ));
    let mut app = build_app_router(state);
    // 空オブジェクトは必須項目が不足するため、上限内なら JSON の型検査まで進む。
    for (size, expected) in [
        (65536, StatusCode::UNPROCESSABLE_ENTITY),
        (65537, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/login")
            .extension(axum::extract::ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))))
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(" ".repeat(size - 2) + "{}"))
            .unwrap();
        assert_eq!(call_router(&mut app, req).await.status(), expected, "{size} bytes");
    }
}
#[tokio::test]
async fn dev_mode_false_hides_admin_debug_seed_and_impersonate_routes() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.dev_mode = false;
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let mut app = build_app_router(state);

    for path in [
        "/api/admin/debug/seed_factions",
        "/api/admin/debug/impersonate",
        "/api/admin/debug/bot/config",
        "/api/admin/debug/bot/step",
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = call_router(&mut app, req).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "dev_mode=false では {} が 404 を返す必要があります",
            path
        );
    }
}
#[tokio::test]
async fn healthz_readyz_metrics_and_api_default_no_store_work() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = PathBuf::new();
    cfg.metrics_token = Some("prom-secret-token".into());
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let mut app = build_app_router(Arc::clone(&state));

    // 1) /api/season/status に既定 Cache-Control: no-store が付与されること
    let api_req = Request::builder()
        .method(Method::GET)
        .uri("/api/season/status")
        .extension(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            12345,
        ))))
        .body(Body::empty())
        .unwrap();
    let api_resp = call_router(&mut app, api_req).await;
    assert_eq!(api_resp.status(), StatusCode::OK);
    assert_eq!(
        api_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // 2) /healthz・/readyz は正常時 200
    for path in ["/healthz", "/readyz"] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let resp = call_router(&mut app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // 3) /metrics は未認証で 401、Bearer トークン一致で 200 (Prometheus 形式)
    let unauth_metrics = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unauth_metrics.status(), StatusCode::UNAUTHORIZED);

    let auth_metrics = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .header(header::AUTHORIZATION, "Bearer prom-secret-token")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(auth_metrics.status(), StatusCode::OK);
    let body = axum::body::to_bytes(auth_metrics.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("seiryokuzu_online_ws_total"));
    assert!(text.contains("seiryokuzu_bg_tasks_alive 1"));
    assert!(text.contains("seiryokuzu_ws_broadcast_lag_total 0"));
    assert!(text.contains("seiryokuzu_ws_broadcast_event_lag_total 0"));
    assert!(text.contains("seiryokuzu_ws_direct_drop_total 0"));
    assert!(text.contains("seiryokuzu_ws_direct_overflow_total 0"));
    assert!(text.contains("seiryokuzu_web_push_sent_total 0"));
    assert!(text.contains("seiryokuzu_web_push_failed_total 0"));
    assert!(text.contains("seiryokuzu_web_push_dropped_total 0"));

    // 4) タスク異常時は /healthz と /readyz が 503、シャットダウン時も /readyz が 503
    state.mark_bg_task_failed();
    let degraded_health = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/healthz")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(degraded_health.status(), StatusCode::SERVICE_UNAVAILABLE);

    state.trigger_shutdown();
    let unready = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/readyz")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unready.status(), StatusCode::SERVICE_UNAVAILABLE);
}
#[tokio::test]
async fn metrics_charges_expired_and_revoked_cached_admin_sessions_only_once() {
    let pool = db::init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = PathBuf::new();
    let mut st = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    st.metrics_admin_auth_limiter = crate::auth::RateLimiter::with_burst(1.0, 0.0);
    let state = Arc::new(st);
    let mut app = build_app_router(Arc::clone(&state));
    let valid = crate::auth::generate_session_token();
    let now = Utc::now().timestamp();
    state.cache_admin_session(valid.clone(), state.config.admin_id.clone(), now + 3600).await;

    for (host, expiry) in [(31, now), (32, now + 3600)] {
        let token = crate::auth::generate_session_token();
        let key = crate::auth::hash_session_token(&token);
        state.cache_admin_session(token.clone(), state.config.admin_id.clone(), expiry).await;
        if expiry > now {
            // DB での失効からキャッシュの無効化までの間に監視リクエストが届く場合。
            sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
                .bind(&key).execute(&state.pool).await.unwrap();
        }
        let addr = SocketAddr::from(([192, 0, 2, host], 40000));
        let request = |value: &str| Request::builder()
            .uri("/metrics")
            .extension(axum::extract::ConnectInfo(addr))
            .header("x-admin-token", value)
            .body(Body::empty()).unwrap();
        assert_eq!(call_router(&mut app, request(&token)).await.status(), StatusCode::UNAUTHORIZED);
        assert!(!state.metrics_admin_auth_limiter.has_token(&addr.ip().to_string()));
        assert!(!state.admin_session_cache.contains_key(&key));
        assert_eq!(call_router(&mut app, request(&token)).await.status(), StatusCode::TOO_MANY_REQUESTS);
        // 有効なキャッシュを持つ管理者の監視は引き続き DB 照合を経て成功する。
        assert_eq!(call_router(&mut app, request(&valid)).await.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn readyz_and_metrics_enforce_ip_rate_limits() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = PathBuf::new();
    cfg.metrics_token = Some("prom-secret-token".into());
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let mut app = build_app_router(Arc::clone(&state));

    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("cold-admin"))
        .bind(db::now_rfc3339())
        .bind(chrono::Utc::now().timestamp() + 3600)
        .execute(&state.pool).await.unwrap();
    for i in 0..12 {
        state.admin_session_cache.clear();
        let mut req = Request::builder().uri("/metrics")
            .extension(axum::extract::ConnectInfo(SocketAddr::from(([198, 51, 100, 20], 40000))))
            .header("cookie", "seiryokuzu_admin_session=cold-admin");
        if i % 2 == 0 {
            req = req.header(header::AUTHORIZATION, "Basic proxy");
        }
        assert_eq!(call_router(&mut app, req.body(Body::empty()).unwrap()).await.status(), StatusCode::OK);
    }

    state.cache_admin_session("valid-admin".into(), "admin".into(), i64::MAX).await;
    for i in 0..11 {
        let mut req = Request::builder().uri("/metrics").extension(
            axum::extract::ConnectInfo(SocketAddr::from(([198, 51, 100, 19], 40000))),
        );
        req = if i % 2 == 0 {
            req.header("x-admin-token", "valid-admin")
        } else {
            req.header("cookie", "seiryokuzu_admin_session=valid-admin")
        };
        let resp = call_router(&mut app, req.body(Body::empty()).unwrap()).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // 1) /metrics へ偽 X-Admin-Token を連続送信すると DB キャッシュミス認証リミッタで 429 になる
    for i in 0..10 {
        let resp = call_router(
            &mut app,
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .header("x-admin-token", format!("fake-token-{}", i))
                .extension(axum::extract::ConnectInfo(SocketAddr::from((
                    [198, 51, 100, 10],
                    40000,
                ))))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let blocked_metrics = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .header("x-admin-token", "fake-token-over")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 10],
                40000,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(blocked_metrics.status(), StatusCode::TOO_MANY_REQUESTS);

    // Bearer トークン認証自体は ops_limiter に余裕がある別 IP で正常通過する
    let bearer_ok = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .header(header::AUTHORIZATION, "Bearer prom-secret-token")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 11],
                40001,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(bearer_ok.status(), StatusCode::OK);

    // 2) 不正 Authorization: Bearer を連続送信すると IP 認証失敗リミッタで 429 になる
    for i in 0..10 {
        let resp = call_router(
            &mut app,
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .header(header::AUTHORIZATION, format!("Bearer wrong-secret-{}", i))
                .extension(axum::extract::ConnectInfo(SocketAddr::from((
                    [198, 51, 100, 13],
                    40003,
                ))))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let blocked_bearer = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .header(header::AUTHORIZATION, "Bearer wrong-secret-over")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 13],
                40003,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(blocked_bearer.status(), StatusCode::TOO_MANY_REQUESTS);

    // 枯渇済み IP から正しい Bearer トークンを送っても 429 で遮断されること（総当たりバイパス防止）
    let blocked_valid_bearer = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/metrics")
            .header(header::AUTHORIZATION, "Bearer prom-secret-token")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 13],
                40003,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(blocked_valid_bearer.status(), StatusCode::TOO_MANY_REQUESTS);

    // 3) /readyz をバースト上限(30回)超えて連打すると 429 になり、/healthz は影響を受けない
    for _ in 0..30 {
        let resp = call_router(
            &mut app,
            Request::builder()
                .method(Method::GET)
                .uri("/readyz")
                .extension(axum::extract::ConnectInfo(SocketAddr::from((
                    [198, 51, 100, 12],
                    40002,
                ))))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let blocked_readyz = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/readyz")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 12],
                40002,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(blocked_readyz.status(), StatusCode::TOO_MANY_REQUESTS);

    let health_still_ok = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/healthz")
            .extension(axum::extract::ConnectInfo(SocketAddr::from((
                [198, 51, 100, 12],
                40002,
            ))))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(health_still_ok.status(), StatusCode::OK);
}
#[tokio::test]
async fn csrf_same_origin_middleware_blocks_cross_origin_mutations_and_allows_safe_or_same_host() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let mut app = build_app_router(state);

    // 1. 外部 Origin からの POST は 403 で拒否される
    let evil_post = Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::HOST, "example.com")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(call_router(&mut app, evil_post).await.status(), StatusCode::FORBIDDEN);

    // 2. 外部 Origin でも GET は CSRF ミドルウェアを通過する
    let get_req = Request::builder()
        .method(Method::GET)
        .uri("/api/state")
        .header(header::HOST, "example.com")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_ne!(call_router(&mut app, get_req).await.status(), StatusCode::FORBIDDEN);

    // 3. 同一ホスト Origin の POST は CSRF ミドルウェアを通過する
    let same_post = Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::HOST, "example.com")
        .header(header::ORIGIN, "http://example.com")
        .body(Body::empty())
        .unwrap();
    assert_ne!(call_router(&mut app, same_post).await.status(), StatusCode::FORBIDDEN);

    // 4. PUT / DELETE / PATCH も外部 Origin では 403 になる
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        let req = Request::builder()
            .method(method)
            .uri("/api/login")
            .header(header::HOST, "example.com")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(call_router(&mut app, req).await.status(), StatusCode::FORBIDDEN);
    }

    // 5. cookie_secure && !dev_mode (HTTPS必須環境) で信頼済みプロキシ経由の HTTP Origin は拒否される
    let pool_tls = db::init_memory_db().await.unwrap();
    let mut tls_cfg = test_config_with_origins(vec![]);
    tls_cfg.cookie_secure = true;
    tls_cfg.dev_mode = false;
    tls_cfg.trust_proxy = true;
    let tls_state = Arc::new(AppState::new(
        tls_cfg,
        pool_tls,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut tls_app = build_app_router(tls_state);

    let mut http_origin_req = Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::HOST, "example.com")
        .header("x-forwarded-proto", "https")
        .header(header::ORIGIN, "http://example.com")
        .body(Body::empty())
        .unwrap();
    http_origin_req
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(
            "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
        ));
    assert_eq!(
        call_router(&mut tls_app, http_origin_req).await.status(),
        StatusCode::FORBIDDEN
    );

    let mut https_origin_req = Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::HOST, "example.com")
        .header("x-forwarded-proto", "https")
        .header(header::ORIGIN, "https://example.com")
        .body(Body::empty())
        .unwrap();
    https_origin_req
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(
            "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
        ));
    assert_ne!(
        call_router(&mut tls_app, https_origin_req).await.status(),
        StatusCode::FORBIDDEN
    );
}
#[tokio::test]
async fn router_switches_csp_and_coep_headers_when_turnstile_is_enabled() {
    let pool1 = db::init_memory_db().await.unwrap();
    let cfg_off = test_config_with_origins(vec![]);
    let state_off = Arc::new(AppState::new(
        cfg_off,
        pool1,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut app_off = build_app_router(state_off);
    let resp_off = call_router(
        &mut app_off,
        Request::builder()
            .method(Method::GET)
            .uri("/healthz")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        resp_off
            .headers()
            .get("cross-origin-embedder-policy")
            .and_then(|v| v.to_str().ok()),
        Some("require-corp")
    );
    let csp_off = resp_off
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(!csp_off.contains("challenges.cloudflare.com"));
    assert_eq!(
        resp_off
            .headers()
            .get("accept-ch")
            .and_then(|v| v.to_str().ok()),
        Some("Sec-CH-UA-Platform, Sec-CH-UA-Platform-Version, Sec-CH-UA-Model")
    );

    let pool2 = db::init_memory_db().await.unwrap();
    let mut cfg_on = test_config_with_origins(vec![]);
    cfg_on.turnstile_site_key = Some("1x00000000000000000000AA".into());
    cfg_on.turnstile_secret_key = Some("1x0000000000000000000000000000000AA".into());
    let state_on = Arc::new(AppState::new(
        cfg_on,
        pool2,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut app_on = build_app_router(state_on);
    let resp_on = call_router(
        &mut app_on,
        Request::builder()
            .method(Method::GET)
            .uri("/healthz")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        resp_on
            .headers()
            .get("cross-origin-embedder-policy")
            .and_then(|v| v.to_str().ok()),
        Some("credentialless")
    );
    let csp_on = resp_on
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp_on.contains("script-src 'self' https://challenges.cloudflare.com"));
    assert!(csp_on.contains("frame-src https://challenges.cloudflare.com"));
    assert!(csp_on.contains("https://challenges.cloudflare.com"));
}
#[tokio::test]
async fn dynamic_index_and_manifest_are_cached_in_memory_with_etag_304() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_router_cache_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    std::fs::write(
        tmp_dir.join("index.html"),
        "<!doctype html><html><head><title>勢力図</title></head><body>ok</body></html>",
    )
    .unwrap();
    std::fs::write(
        tmp_dir.join("manifest.webmanifest"),
        r#"{"name":"勢力図","short_name":"勢力図"}"#,
    )
    .unwrap();

    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = test_config_with_origins(vec![]);
    cfg.static_dir = tmp_dir.clone();
    cfg.dev_mode = false;
    let state = Arc::new(AppState::new(
        cfg,
        pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut app = build_app_router(Arc::clone(&state));

    // 起動後にディスク上のファイルを削除しても本番モードではメモリキャッシュから配信できる
    std::fs::remove_file(tmp_dir.join("index.html")).unwrap();
    std::fs::remove_file(tmp_dir.join("manifest.webmanifest")).unwrap();

    let resp1 = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let etag1 = resp1
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // If-None-Match 一致で 304 Not Modified を返す
    let resp_304 = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/")
            .header(header::IF_NONE_MATCH, etag1.as_str())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp_304.status(), StatusCode::NOT_MODIFIED);

    // タイトル変更後は新しい ETag と本文で 200 OK を返す
    *state.game_title.write() = "新マップ".to_string();
    let resp2 = call_router(
        &mut app,
        Request::builder()
            .method(Method::GET)
            .uri("/manifest.webmanifest")
            .header(header::IF_NONE_MATCH, etag1.as_str())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();
    let text2 = String::from_utf8(body2.to_vec()).unwrap();
    assert!(text2.contains("新マップ"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
#[tokio::test]
async fn production_static_html_readiness_reflects_missing_unreadable_api_only_and_dev_mode() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_html_readyz_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let missing_dir = temp_dir.join("missing");
    let unreadable_dir = temp_dir.join("unreadable");
    let valid_dir = temp_dir.join("valid");
    std::fs::create_dir_all(&missing_dir).unwrap();
    std::fs::create_dir_all(unreadable_dir.join("index.html")).unwrap(); // ディレクトリにして読み取り不可を再現
    std::fs::create_dir_all(&valid_dir).unwrap();
    std::fs::write(valid_dir.join("index.html"), "<html><title>Test</title></html>").unwrap();

    let make_readyz = |static_dir: PathBuf, dev_mode: bool| async move {
        let pool = db::init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        let mut cfg = test_config_with_origins(vec![]);
        cfg.static_dir = static_dir;
        cfg.dev_mode = dev_mode;
        let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
        let mut app = build_app_router(Arc::clone(&state));
        let resp = call_router(
            &mut app,
            Request::builder()
                .method(Method::GET)
                .uri("/readyz")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        state.pool.close().await;
        (status, body)
    };

    // 1. 本番同時配信で index.html 未配備 -> 起動検証 Err かつ /readyz は 503 (html_ok=false)
    let mut prod_cfg = test_config_with_origins(vec![]);
    prod_cfg.db_path = temp_dir.join("dummy.db");
    prod_cfg.static_dir = missing_dir.clone();
    assert!(prod_cfg.validate_production_readiness().is_err());
    let (st_missing, body_missing) = make_readyz(missing_dir.clone(), false).await;
    assert_eq!(st_missing, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body_missing["html_ok"], false);

    // 2. 本番同時配信で index.html 読取不可（ディレクトリまたは不正UTF-8）-> 起動検証 Err かつ /readyz は 503
    prod_cfg.static_dir = unreadable_dir.clone();
    assert!(prod_cfg.validate_production_readiness().is_err());
    let (st_unreadable, body_unreadable) = make_readyz(unreadable_dir, false).await;
    assert_eq!(st_unreadable, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body_unreadable["html_ok"], false);

    // 3. 本番同時配信で index.html 読込成功 -> 起動検証 Ok かつ /readyz は 200 (html_ok=true)
    prod_cfg.static_dir = valid_dir.clone();
    assert!(prod_cfg.validate_production_readiness().is_ok());
    let (st_valid, body_valid) = make_readyz(valid_dir, false).await;
    assert_eq!(st_valid, StatusCode::OK);
    assert_eq!(body_valid["html_ok"], true);

    // 4. 意図した API 専用起動（static_dir 空）-> 起動検証 Ok かつ /readyz は 200、静的・assets・CWDファイルは未登録で 404
    prod_cfg.static_dir = PathBuf::new();
    assert!(prod_cfg.validate_production_readiness().is_ok());
    {
        let pool = db::init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        let mut cfg = test_config_with_origins(vec![]);
        cfg.static_dir = PathBuf::new();
        let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
        let mut app = build_app_router(Arc::clone(&state));

        for ok_path in ["/healthz", "/readyz", "/api/season/status"] {
            let resp = call_router(
                &mut app,
                Request::builder()
                    .method(Method::GET)
                    .uri(ok_path)
                    .extension(axum::extract::ConnectInfo(SocketAddr::from((
                        [127, 0, 0, 1],
                        12345,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK, "API専用でも {ok_path} は 200 であること");
        }
        for not_found_path in ["/", "/index.html", "/manifest.webmanifest", "/Cargo.toml", "/assets/app.js"] {
            let resp = call_router(
                &mut app,
                Request::builder()
                    .method(Method::GET)
                    .uri(not_found_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "API専用起動では静的ルート {not_found_path} が未登録で 404 であること"
            );
        }
        state.pool.close().await;
    }

    // 5. 開発モード（dev_mode=true）では index.html 未配備でも起動検証 Ok かつ /readyz は 200
    prod_cfg.dev_mode = true;
    prod_cfg.static_dir = missing_dir.clone();
    assert!(prod_cfg.validate_production_readiness().is_ok());
    let (st_dev, body_dev) = make_readyz(missing_dir, true).await;
    assert_eq!(st_dev, StatusCode::OK);
    assert_eq!(body_dev["html_ok"], true);

    let _ = std::fs::remove_dir_all(&temp_dir);
}

use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

#[tokio::test]
async fn explicit_rotation_removes_only_old_push_and_rolls_back_on_failure() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    let uid = insert_test_user(&state.pool, "rotate_old", "old").await;
    let next = insert_test_user(&state.pool, "rotate_next", "next").await;
    for token in ["device", "expired"] {
        sqlx::query("INSERT INTO sessions (token,user_id,created_at,expires_at_unix)
                     SELECT ?,user_id,created_at,expires_at_unix FROM sessions WHERE token = ?")
            .bind(hash_session_token(token)).bind(hash_session_token("old"))
            .execute(&state.pool).await.unwrap();
    }
    for token in ["old", "next", "device", "expired"] {
        sqlx::query("INSERT INTO push_subscriptions (user_id,endpoint,p256dh,auth,created_at,updated_at,session_token)
                     SELECT user_id,?,'key','auth','now','now',token FROM sessions WHERE token = ?")
            .bind(token).bind(hash_session_token(token)).execute(&state.pool).await.unwrap();
    }
    sqlx::query("DELETE FROM sessions WHERE token = ?").bind(hash_session_token("expired"))
        .execute(&state.pool).await.unwrap();
    let rotate = || async {
        let tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        rotate_session(&state, tx, SessionOwner::User(next), Some("old".into())).await
    };
    sqlx::query("CREATE TRIGGER fail_rotation BEFORE INSERT ON sessions
                 BEGIN SELECT RAISE(ABORT, 'failed'); END").execute(&state.pool).await.unwrap();
    assert!(rotate().await.is_err());
    assert_eq!(state.resolve_active_user_session("old").await, Some(uid));
    let endpoints = || sqlx::query_scalar::<_, String>("SELECT endpoint FROM push_subscriptions ORDER BY endpoint")
        .fetch_all(&state.pool);
    assert_eq!(endpoints().await.unwrap(), ["device", "expired", "next", "old"]);
    sqlx::query("DROP TRIGGER fail_rotation").execute(&state.pool).await.unwrap();
    rotate().await.unwrap();
    assert_eq!(state.resolve_active_user_session("old").await, None);
    assert_eq!(endpoints().await.unwrap(), ["device", "expired", "next"]);
}

#[tokio::test]
async fn removed_push_host_still_allows_owner_to_unregister_normalized_endpoints() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let owner = insert_test_user(&state.pool, "push_owner", "old").await;
    insert_test_user(&state.pool, "push_other", "other").await;
    // 追加許可中に登録された旧形式の購読。現在は許可リストから除外済み。
    for name in ["off", "logout", "another-device"] {
        sqlx::query("INSERT INTO push_subscriptions
                (user_id, endpoint, p256dh, auth, created_at, updated_at)
                VALUES (?, ?, 'dummy', 'dummy', 'now', 'now')")
            .bind(owner).bind(format!("https://custom.example/{name}"))
            .execute(&state.pool).await.unwrap();
    }
    let raw = "https://custom.example./off";
    assert!(crate::push::validate_push_endpoint_with_allowlist(raw, &[]).is_err());
    let off = |session| unsubscribe_push(
        ConnectInfo(addr), State(state.clone()), logout_headers(session),
        Json(PushUnsubscribePayload { endpoint: raw.to_string() }),
    );
    assert_eq!(off("other").await.status(), StatusCode::CONFLICT);
    assert_eq!(off("old").await.status(), StatusCode::OK);
    let response = logout(
        ConnectInfo(addr), State(state.clone()), logout_headers("old"),
        Json(LogoutPayload { push_endpoints: vec!["https://custom.example./logout".into()] }),
    ).await;
    assert_eq!(response.status(), StatusCode::OK);
    let remaining = sqlx::query_scalar::<_, String>("SELECT endpoint FROM push_subscriptions")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(remaining, ["https://custom.example/another-device"]);
}

#[tokio::test]
async fn expired_push_cannot_be_removed_by_another_account_during_key_change() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let old = insert_test_user(&state.pool, "expired_owner", "expired").await;
    insert_test_user(&state.pool, "next_owner", "next").await;
    let endpoint = "https://fcm.googleapis.com/fcm/send/expired";
    sqlx::query("INSERT INTO push_subscriptions (user_id,endpoint,p256dh,auth,created_at,updated_at,session_token)
                 VALUES (?, ?, 'key', 'auth', 'now', 'now', ?)")
        .bind(old).bind(endpoint).bind(hash_session_token("expired")).execute(&state.pool).await.unwrap();
    sqlx::query("DELETE FROM sessions WHERE token = ?").bind(hash_session_token("expired"))
        .execute(&state.pool).await.unwrap();
    let response = unsubscribe_push(ConnectInfo(addr), State(state.clone()), logout_headers("next"),
        Json(PushUnsubscribePayload { endpoint: endpoint.into() })).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"], "push_owner_changed");
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT user_id FROM push_subscriptions WHERE session_token IS NULL")
        .fetch_one(&state.pool).await.unwrap(), old);
}

#[tokio::test]
async fn logout_removes_owned_and_legacy_push_atomically_and_preserves_reregistration() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use p256::elliptic_curve::sec1::ToEncodedPoint;

    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let uid = insert_test_user(&state.pool, "push_logout", "old").await;
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at)
                 SELECT ?, user_id, expires_at_unix, created_at FROM sessions WHERE token = ?")
        .bind(hash_session_token("new")).bind(hash_session_token("old"))
        .execute(&state.pool).await.unwrap();
    let key = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
    let endpoint = |name: &str| format!("https://fcm.googleapis.com/fcm/send/{name}");
    for (token, name) in [("old", "owned"), ("old", "shared"), ("new", "shared")] {
        let response = subscribe_push(ConnectInfo(addr), State(state.clone()), logout_headers(token),
            Json(PushSubscribePayload {
                endpoint: endpoint(name),
                p256dh: URL_SAFE_NO_PAD.encode(key.public_key().to_encoded_point(false).as_bytes()),
                auth: URL_SAFE_NO_PAD.encode([7u8; 16]),
            })).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    // ログアウトの再試行とは別の IP 枠で遅着を検証する。
    let stale_addr: SocketAddr = "127.0.0.2:12345".parse().unwrap();
    for (headers, code) in [(auth_headers("old"), "session_changed"), (logout_headers("old"), "push_owner_changed"), ({
        let mut h = logout_headers("old");
        h.insert(header::COOKIE, HeaderValue::from_static("seiryokuzu_session=new"));
        h
    }, "session_changed")] {
        let late = subscribe_push(ConnectInfo(stale_addr), State(state.clone()), headers.clone(),
            Json(PushSubscribePayload {
                endpoint: endpoint("shared"),
                p256dh: URL_SAFE_NO_PAD.encode(key.public_key().to_encoded_point(false).as_bytes()),
                auth: URL_SAFE_NO_PAD.encode([7u8; 16]),
            })).await;
        assert_eq!(late.status(), StatusCode::CONFLICT);
        let off = unsubscribe_push(ConnectInfo(stale_addr), State(state.clone()), headers,
            Json(PushUnsubscribePayload { endpoint: endpoint("shared") })).await;
        assert_eq!(off.status(), StatusCode::CONFLICT);
        for response in [late, off] {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"], code);
        }
    }
    for name in ["legacy", "other"] {
        sqlx::query("INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at)
                     VALUES (?, ?, 'key', 'auth', 'now', 'now')")
            .bind(uid).bind(endpoint(name)).execute(&state.pool).await.unwrap();
    }
    let mut headers = auth_headers("old");
    headers.insert("x-logout-id", HeaderValue::from_str(&hash_session_token("logout:old")).unwrap());
    let attempt = || logout(ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(LogoutPayload { push_endpoints: vec![endpoint("legacy"), endpoint("shared")] }));
    sqlx::query("CREATE TRIGGER fail_push BEFORE DELETE ON push_subscriptions
                 BEGIN SELECT RAISE(ABORT, 'failed'); END").execute(&state.pool).await.unwrap();
    assert_eq!(attempt().await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(state.resolve_active_user_session("old").await, Some(uid));
    sqlx::query("DROP TRIGGER fail_push").execute(&state.pool).await.unwrap();
    assert_eq!(attempt().await.status(), StatusCode::OK);
    assert_eq!(state.resolve_active_user_session("old").await, None);
    assert_eq!(state.resolve_active_user_session("new").await, Some(uid));
    let remaining: Vec<String> = sqlx::query_scalar("SELECT endpoint FROM push_subscriptions ORDER BY endpoint")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(remaining, [endpoint("other"), endpoint("shared")]);
}

#[tokio::test]
async fn get_me_does_not_reissue_cookie_or_extend_session() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    insert_test_user(&state.pool, "profile", "old").await;
    let expiry = || sqlx::query_scalar::<_, i64>("SELECT expires_at_unix FROM sessions WHERE token = ?")
        .bind(hash_session_token("old"))
        .fetch_one(&state.pool);
    let before = expiry().await.unwrap();
    let mut cookie = auth_headers("other");
    cookie.insert(header::COOKIE, HeaderValue::from_static("seiryokuzu_session=old"));
    for headers in [cookie, auth_headers("old")] {
        let resp = get_me(ConnectInfo(addr), State(state.clone()), headers).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!resp.headers().contains_key(header::SET_COOKIE));
        assert_eq!(expiry().await.unwrap(), before);
    }
}

#[tokio::test]
async fn delayed_me_cannot_replace_another_tabs_login_cookie() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let credentials = || Json(AuthPayload {
        username: "tab_login".into(),
        password: "password123".into(),
        invite_code: None,
        turnstile_token: None,
    });
    let cookie_headers = |response: &Response| {
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(cookie.split(';').next().unwrap()).unwrap());
        headers
    };
    let first = register(
        axum::http::Uri::default(), ConnectInfo(addr), State(state.clone()), HeaderMap::new(), credentials(),
    ).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let old = cookie_headers(&first);
    // タブAの応答を保留したまま、共有CookieでタブBが再ログインする。
    let delayed = get_me(ConnectInfo(addr), State(state.clone()), old.clone()).await;
    assert_eq!(delayed.status(), StatusCode::OK);
    let second = login(
        ConnectInfo(addr), State(state.clone()), old.clone(), credentials(),
    ).await;
    assert_eq!(second.status(), StatusCode::OK);
    let current = cookie_headers(&second);
    let token = extract_token(&current).unwrap();
    let (issued, expiry): (String, i64) = sqlx::query_as(
        "SELECT created_at, expires_at_unix FROM sessions WHERE token = ?",
    ).bind(hash_session_token(&token)).fetch_one(&state.pool).await.unwrap();
    let start = chrono::DateTime::parse_from_rfc3339(&issued).unwrap();
    assert_eq!(expiry, start.timestamp() + 7 * 86400);
    let cookie = second.headers()[header::SET_COOKIE].to_str().unwrap();
    let date = chrono::DateTime::from_timestamp(expiry, 0).unwrap();
    assert!(cookie.contains(&format!("; Expires={}", date.format("%a, %d %b %Y %H:%M:%S GMT"))));
    assert!(!cookie.contains("Max-Age"));
    assert!(!delayed.headers().contains_key(header::SET_COOKIE));
    let stale = get_me(ConnectInfo(addr), State(state.clone()), old).await;
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
    assert!(!stale.headers().contains_key(header::SET_COOKIE));
    assert_eq!(get_me(ConnectInfo(addr), State(state), current).await.status(), StatusCode::OK);
}

fn empty_logout() -> Json<LogoutPayload> {
    Json(LogoutPayload { push_endpoints: vec![] })
}

#[tokio::test]
async fn logout_retry_only_deletes_the_original_session() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let uid = insert_test_user(&state.pool, "retry", "old").await;
    let me = get_me(ConnectInfo(addr), State(state.clone()), auth_headers("old")).await;
    let body = axum::body::to_bytes(me.into_body(), usize::MAX).await.unwrap();
    let profile: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = profile["logout_id"].as_str().unwrap();
    assert_ne!(id, hash_session_token("old"));
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at)
                 SELECT ?, user_id, expires_at_unix, created_at FROM sessions WHERE token = ?")
        .bind(hash_session_token("new"))
        .bind(hash_session_token("old"))
        .execute(&state.pool).await.unwrap();
    let endpoint = "https://fcm.googleapis.com/fcm/send/retry";
    sqlx::query("INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at)
                 VALUES (?, ?, 'key', 'auth', 'now', 'now')")
        .bind(uid).bind(endpoint).execute(&state.pool).await.unwrap();
    let epoch = state.current_session_cache_epoch();
    let missing = logout(ConnectInfo(addr), State(state.clone()), auth_headers("new"), empty_logout()).await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert!(!missing.headers().contains_key(header::SET_COOKIE));
    assert_eq!(state.resolve_active_user_session("new").await, Some(uid));
    for token in ["new", "old"] {
        let mut headers = HeaderMap::new();
        headers.insert("x-logout-id", HeaderValue::from_str(id).unwrap());
        headers.insert(header::COOKIE, HeaderValue::from_str(&format!("seiryokuzu_session={token}")).unwrap());
        let push = unsubscribe_push(
            ConnectInfo(addr), State(state.clone()), headers.clone(),
            Json(PushUnsubscribePayload { endpoint: endpoint.into() }),
        ).await;
        assert_eq!(push.status(), if token == "new" { StatusCode::CONFLICT } else { StatusCode::OK });
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(remaining, i64::from(token == "new"));
        let resp = logout(ConnectInfo(addr), State(state.clone()), headers, empty_logout()).await;
        assert!(!resp.headers().contains_key(header::SET_COOKIE));
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if token == "new" {
            assert_eq!(result["session_changed"], true);
            assert_eq!(state.current_session_cache_epoch(), epoch);
            assert_eq!(state.resolve_active_user_session("old").await, Some(uid));
        } else {
            assert_eq!(result["ok"], true);
            assert_eq!(state.resolve_active_user_session("old").await, None);
        }
        assert_eq!(state.resolve_active_user_session("new").await, Some(uid));
    }
}

#[tokio::test]
async fn admin_logout_is_bound_to_screen_and_never_clears_cookie() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let cookie = |token: &str| {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_str(&format!("seiryokuzu_admin_session={token}")).unwrap());
        h
    };
    for token in ["old", "new"] {
        sqlx::query("INSERT INTO admin_sessions (token,admin_id,created_at,expires_at_unix)
                     VALUES (?, 'admin', ?, unixepoch()+3600)")
            .bind(hash_session_token(token)).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
    }
    let me = admin_me(ConnectInfo(addr), State(state.clone()), cookie("old")).await;
    let body = axum::body::to_bytes(me.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = json["logout_id"].as_str().unwrap();
    assert_ne!(id, hash_session_token("old"));
    let logout = |headers| admin_logout(ConnectInfo(addr), State(state.clone()), headers);
    assert_eq!(logout(cookie("new")).await.status(), StatusCode::BAD_REQUEST);
    for (token, expected) in [("new", StatusCode::CONFLICT), ("old", StatusCode::OK), ("old", StatusCode::OK)] {
        let mut h = cookie(token);
        h.insert("x-logout-id", HeaderValue::from_str(id).unwrap());
        let response = logout(h).await;
        assert_eq!(response.status(), expected);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert!(state.resolve_active_admin_session("new").await.unwrap().is_some());
    }
    assert!(state.resolve_active_admin_session("old").await.unwrap().is_none());
}

#[tokio::test]
async fn logout_reports_delete_errors_and_invalidates_caches() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    state.pool.close().await;

    let epoch = state.current_session_cache_epoch();
    let resp = logout(ConnectInfo(addr), State(state.clone()), logout_headers("tok"), empty_logout()).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(state.current_session_cache_epoch(), epoch + 1);

    let epoch = state.current_admin_session_cache_epoch();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm"));
    headers.insert("x-logout-id", HeaderValue::from_str(&hash_session_token("admin-logout:adm")).unwrap());
    let resp = admin_logout(ConnectInfo(addr), State(state.clone()), headers).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(state.current_admin_session_cache_epoch(), epoch + 1);
}

#[tokio::test]
async fn logout_with_unknown_token_does_not_bump_epoch() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let u_epoch0 = state.current_session_cache_epoch();
    let resp = logout(
        ConnectInfo(addr),
        State(state.clone()),
        logout_headers("nonexistent_tok"), empty_logout(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        state.current_session_cache_epoch(),
        u_epoch0,
        "未登録トークンの logout でユーザーセッション世代が進んではいけません"
    );

    let a_epoch0 = state.current_admin_session_cache_epoch();
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("nonexistent_adm"));
    adm_headers.insert("x-logout-id", HeaderValue::from_str(&hash_session_token("admin-logout:nonexistent_adm")).unwrap());
    let adm_resp = admin_logout(ConnectInfo(addr), State(state.clone()), adm_headers).await;
    assert_eq!(adm_resp.status(), StatusCode::OK);
    assert_eq!(
        state.current_admin_session_cache_epoch(),
        a_epoch0,
        "未登録トークンの admin_logout で管理者セッション世代が進んではいけません"
    );

    // 有効セッションが存在する場合は削除され世代が進む
    let _uid = insert_test_user(&state.pool, "logout_u", "valid_tok").await;
    let resp2 = logout(
        ConnectInfo(addr),
        State(state.clone()),
        logout_headers("valid_tok"), empty_logout(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(state.current_session_cache_epoch(), u_epoch0 + 1);
}

#[tokio::test]
async fn logout_and_admin_logout_invalidate_cache_even_when_future_cancelled() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // ユーザーセッションを作成してキャッシュへ載せる
    let uid = insert_test_user(&state.pool, "cancel_logout_u", "cancel_user_tok").await;
    assert_eq!(
        state.resolve_active_user_session("cancel_user_tok").await,
        Some(uid)
    );

    // logout Future を 1 回 poll して直ちに drop（クライアント切断を模擬）
    {
        let fut = logout(
            ConnectInfo(addr),
            State(state.clone()),
            logout_headers("cancel_user_tok"), empty_logout(),
        );
        tokio::pin!(fut);
        let _ = tokio::time::timeout(std::time::Duration::from_nanos(1), &mut fut).await;
    }
    // 独立タスクの完走を待ってキャッシュ・DB 双方から失効していることを確認
    for _ in 0..40 {
        if state
            .resolve_active_user_session("cancel_user_tok")
            .await
            .is_none()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state.resolve_active_user_session("cancel_user_tok").await,
        None,
        "logout がキャンセルされてもユーザーセッションキャッシュが失効すること"
    );

    // 管理者セッションを作成してキャッシュへ載せる
    let now = crate::db::now_rfc3339();
    let expires_at_dt = chrono::Utc::now() + chrono::Duration::seconds(ADMIN_SESSION_TTL_SECS);
    let expires_at_unix = expires_at_dt.timestamp();
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("cancel_admin_tok"))
    .bind("admin")
    .bind(&now)
    .bind(expires_at_unix)
    .execute(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        state.resolve_active_admin_session("cancel_admin_tok").await.unwrap().as_deref(),
        Some("admin")
    );

    {
        let mut adm_headers = HeaderMap::new();
        adm_headers.insert("x-admin-token", HeaderValue::from_static("cancel_admin_tok"));
        adm_headers.insert("x-logout-id", HeaderValue::from_str(&hash_session_token("admin-logout:cancel_admin_tok")).unwrap());
        let fut = admin_logout(ConnectInfo(addr), State(state.clone()), adm_headers);
        tokio::pin!(fut);
        let _ = tokio::time::timeout(std::time::Duration::from_nanos(1), &mut fut).await;
    }
    for _ in 0..40 {
        if state
            .resolve_active_admin_session("cancel_admin_tok")
            .await.unwrap()
            .is_none()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        state.resolve_active_admin_session("cancel_admin_tok").await.unwrap(),
        None,
        "admin_logout がキャンセルされても管理者セッションキャッシュが失効すること"
    );
}

#[test]
fn extract_token_falls_back_when_cookie_is_empty() {
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, HeaderValue::from_static("seiryokuzu_session=; seiryokuzu_admin_session="));
    h.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer user_tok_1"));
    h.insert("x-admin-token", HeaderValue::from_static("adm_tok_1"));

    assert_eq!(extract_token(&h).as_deref(), Some("user_tok_1"));
    assert_eq!(extract_admin_token(&h).as_deref(), Some("adm_tok_1"));

    let mut empty_bearer = HeaderMap::new();
    empty_bearer.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
    assert_eq!(extract_bearer_token(&empty_bearer), None);
}

#[tokio::test]
async fn phase_change_to_active_in_endgame_records_boost_once_and_tick_does_not_duplicate() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    // 終盤ティック帯で Frozen -> Active へ手動切替すると終盤ブースト発動ログが1件記録される
    apply_phase_override_change_at(&state, Some(SeasonPhase::Active), Utc::now())
        .await
        .unwrap();
    assert!(state.endgame_boost_active.load(Ordering::Acquire));

    let count_after_phase: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(count_after_phase, 1);

    // 続いて AP 設定変更・ティック進行を実行しても二重記録されない
    state.cache_admin_session(
        "adm_phase_boost_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_phase_boost_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut next_ap = state.current_ap_config();
    next_ap.refill_min = 7;
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(AdminConfigUpdate { config: next_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.execute_hourly_tick(true).await.unwrap();

    let count_final: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(count_final, 1, "終盤ブースト発動ログは1件のまま維持されるべきです");
}

#[tokio::test]
async fn rules_config_start_minute_change_clears_last_tick_hour_for_same_hour_refill() {
    use chrono::{TimeZone, Timelike};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.season_start_minute = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_hour', 'h', 10, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let jst = crate::season::jst_offset();
    let t_1400 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r1 = state
        .execute_scheduled_tick(
            false,
            t_1400.timestamp() / 60,
            Some((t_1400.timestamp() / 3600, t_1400.hour())),
            t_1400,
        )
        .await
        .unwrap();
    assert!(r1.is_some());
    assert!(crate::db::load_setting(&state.pool, "last_tick_hour")
        .await
        .is_some());

    // 14:05 に開幕分を 0 -> 30 に変更する
    state.cache_admin_session(
        "adm_sched_reset".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_sched_reset"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let gen_before = state.tick_schedule_reset_gen.load(Ordering::Acquire);
    let mut next_rules = state.current_game_rules();
    next_rules.season_start_minute = 30;
    let resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(next_rules),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        state.tick_schedule_reset_gen.load(Ordering::Acquire),
        gen_before + 1
    );
    assert_eq!(
        crate::db::load_setting(&state.pool, "last_tick_hour").await,
        None,
        "開幕分変更時は last_tick_hour がリセットされるべきです"
    );
    // 固定日時のテストなので、ルール変更時の補完禁止境界も 14:05 変更相当（14:06）へ合わせる
    *state.tick_catchup_min_minute.write() =
        Some((t_1400 + chrono::Duration::minutes(5)).timestamp() / 60 + 1);

    // 同じ 14時台の 14:30 スロットでも AP 補充がスキップされず実行されること
    let t_1430 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r2 = state
        .execute_scheduled_tick(
            false,
            t_1430.timestamp() / 60,
            Some((t_1430.timestamp() / 3600, t_1430.hour())),
            t_1430,
        )
        .await
        .unwrap();
    assert!(r2.is_some(), "14:30 の定期ティックが実行されるべきです");

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 30, "14:00(+10) と 14:30(+10) の両方で補充されるべきです");
}

#[tokio::test]
async fn phase_and_rules_exiting_endgame_boost_emit_event() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }
    state.endgame_boost_active.store(true, Ordering::Release);

    state.cache_admin_session(
        "adm_boost_exit".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_boost_exit"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) admin_set_phase("preparation") で終盤ブースト解除 -> endgame_boost_updated ブロードキャスト
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let resp = admin_set_phase(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(DevPhasePayload {
            entity_generation: None,
            phase: "preparation".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));

    let mut found_boost_ev = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "endgame_boost_updated" {
                    assert_eq!(ev["effective_max_ap"], 100);
                    assert_eq!(ev["endgame_boost"], false);
                    found_boost_ev = true;
                }
            }
        }
    }
    assert!(found_boost_ev, "endgame_boost_updated イベントが配信されるべきです");

    // 2) auto モードの終盤ブースト中に rules_config 開幕時刻変更で Preparation へ遷移した場合も解除される
    *state.phase_override.write() = None;
    *state.manual_tick_offset.write() = 0;
    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = 202611;
        rules.season_start_day = 21; // 土曜 00:00 JST
        rules.season_start_hour = 0;
        rules.season_start_minute = 0;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    state.endgame_boost_active.store(true, Ordering::Release);

    let jst = crate::season::jst_offset();
    // 日曜 20:00 JST（土曜00:00開幕基準なら Tick 44 / 48 で終盤）を月曜 00:00 JST 開幕（= 準備フェーズ）へ変更
    let sun_2000 = jst
        .with_ymd_and_hms(2026, 11, 22, 20, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mut next_rules = state.current_game_rules();
    next_rules.season_start_day = 23; // 月曜 00:00 JST（日曜 20:00 JST は準備フェーズ）
    apply_rules_config_change_at(&state, next_rules, sun_2000)
        .await
        .unwrap();
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
}

#[tokio::test]
async fn login_enforces_session_limit_and_rejects_id_reuse_after_reset() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. ユーザー登録し、既存10セッションを登録した状態でログインすると古いセッションが追い出され10件に保たれること
    let reg_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "sess_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    let uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'sess_user'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let valid_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    for i in 0..9 {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch(?))")
            .bind(format!("pre_tok_{}", i))
            .bind(uid)
            .bind(&now)
            .bind(&valid_exp)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    let login_resp = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "sess_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(login_resp.status(), StatusCode::OK);

    let sess_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE user_id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(sess_cnt, 10);

    // 2. シーズンリセットで同じIDが別ユーザーに再割り当てされても、旧パスワードでのログインが
    //    新ユーザーへセッション誤紐付けせず 401 を返すことを検証する
    let guard = state.season_lifecycle_lock.write().await;
    let state_bg = Arc::clone(&state);
    let addr2: SocketAddr = "127.0.0.2:12345".parse().unwrap();
    let login_fut = tokio::spawn(async move {
        login(
            ConnectInfo(addr2),
            State(state_bg),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "sess_user".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await
    });
    // パスワード検証後、ログインがシーズンロックの直前の書き込みロックを取得するまで待つ。
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while state.client_meta_flush_lock.try_read().is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ログインがユーザー再照合前の待機状態に入ること");
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::reset_season_entities_in_tx(&mut tx)
            .await
            .unwrap();
        let other_hash = hash_password("other_password_999").unwrap();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, 'other_user', ?, 30, 0, ?)",
        )
        .bind(uid)
        .bind(&other_hash)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    drop(guard);

    let race_resp = login_fut.await.unwrap();
    assert_eq!(race_resp.status(), StatusCode::UNAUTHORIZED);
    let leaked_sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(leaked_sessions, 0, "別ユーザーへのセッション誤紐付けが起きてはいけません");
}

#[tokio::test]
async fn get_faction_detail_requires_auth_and_same_faction_membership() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "det_l1", "tok_det_l1").await;
    let _m1 = insert_test_user(&state.pool, "det_m1", "tok_det_m1").await;
    let _l2 = insert_test_user(&state.pool, "det_l2", "tok_det_l2").await;
    let _solo = insert_test_user(&state.pool, "det_solo", "tok_det_solo").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l1"),
        Json(CreateFactionPayload { name: "詳細確認国A".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Json(CreateFactionPayload { name: "詳細確認国B".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '詳細確認国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_m1"),
        Path(fid_a),
    )
    .await;

    // 未ログイン -> 401
    let anon_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(fid_a),
    )
    .await;
    assert_eq!(anon_resp.status(), StatusCode::UNAUTHORIZED);

    // 無所属 -> 403
    let solo_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_solo"),
        Path(fid_a),
    )
    .await;
    assert_eq!(solo_resp.status(), StatusCode::FORBIDDEN);

    // 他勢力メンバー -> 403
    let other_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Path(fid_a),
    )
    .await;
    assert_eq!(other_resp.status(), StatusCode::FORBIDDEN);

    // 存在しない勢力IDでも 403（存在有無を漏らさない）
    let missing_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Path(99999),
    )
    .await;
    assert_eq!(missing_resp.status(), StatusCode::FORBIDDEN);

    // 自勢力メンバー -> 200（members と allow_auto_paint が返る）
    let member_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_m1"),
        Path(fid_a),
    )
    .await;
    assert_eq!(member_resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(member_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["id"], fid_a);
    assert!(json["allow_auto_paint"].is_boolean());
    assert_eq!(json["members"].as_array().unwrap().len(), 2);

    // 唯一の接続を占有して認証待ちの間に盤面を進める。
    let conn = state.pool.acquire().await.unwrap();
    let read = get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers("tok_det_m1"), Path(fid_a));
    tokio::pin!(read);
    assert!(futures_util::poll!(&mut read).is_pending());
    {
        let _board = state.board.write();
        state.bump_board_version_n(1);
    }
    drop(conn);
    assert_eq!(read.await.status(), StatusCode::CONFLICT);

    state.cache_user_session("stale".into(), 1, Utc::now().timestamp() + 3600);
    let stale = get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers("stale"), Path(fid_a)).await;
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);

}

#[tokio::test]
async fn register_enforces_invite_code_daily_ip_limit_and_season_user_cap() {
    // 1) 招待コード不一致は 403、一致は 201、日次 IP 上限超過は 429
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.invite_code = Some("secret-invite-2026".into());
    cfg.register_daily_limit_per_ip = 1;
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.10:12345".parse().unwrap();

    let bad_invite = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "inv_u1".into(),
            password: "password123".into(),
            invite_code: Some("wrong-code".into()),
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(bad_invite.status(), StatusCode::FORBIDDEN);

    let ok_invite = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "inv_u1".into(),
            password: "password123".into(),
            invite_code: Some("secret-invite-2026".into()),
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_invite.status(), StatusCode::CREATED);

    let daily_limited = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "inv_u2".into(),
            password: "password123".into(),
            invite_code: Some("secret-invite-2026".into()),
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(daily_limited.status(), StatusCode::TOO_MANY_REQUESTS);

    // 2) シーズン総ユーザー数上限到達時は別 IP でも 503
    let pool2 = init_memory_db().await.unwrap();
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg2 = test_config();
    cfg2.max_users_per_season = 1;
    let state2 = Arc::new(AppState::new(cfg2, pool2, board2, params, 1));
    let addr_a: SocketAddr = "127.0.0.11:12345".parse().unwrap();
    let addr_b: SocketAddr = "127.0.0.12:12345".parse().unwrap();

    let first = register(
        axum::http::Uri::default(),
        ConnectInfo(addr_a),
        State(state2.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "cap_u1".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(first.status(), StatusCode::CREATED);

    let second = register(
        axum::http::Uri::default(),
        ConnectInfo(addr_b),
        State(state2.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "cap_u2".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(second.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn board_snapshot_cache_reuses_same_version_and_refreshes_on_version_bump_or_clear() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let resp1 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let ver1 = resp1
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver1, "0");
    let cached_at_1 = state.snapshot_cache.read().as_ref().unwrap().cached_at;

    // 同一バージョンのまま TTL 2 秒以内の再取得ではキャッシュが再利用される
    let resp_same =
        board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_same.status(), StatusCode::OK);
    let ver_same = resp_same
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver_same, "0");
    let cached_at_same = state.snapshot_cache.read().as_ref().unwrap().cached_at;
    assert_eq!(
        cached_at_1, cached_at_same,
        "同一バージョンの再取得ではキャッシュが再利用されるべきです"
    );

    // 単セル塗抹相当で snapshot_version が進んだ場合は古いキャッシュを返さず再生成する
    state.bump_board_version_n(1);
    let resp2 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let ver2 = resp2
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver2, "1", "バージョン進行後は古いキャッシュを返さず最新スナップショットを再構築するべきです");

    // 明示的キャッシュ破棄（clear_snapshot_cache）後も再構築される
    state.clear_snapshot_cache();
    let resp3 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let ver3 = resp3
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver3, "1", "clear_snapshot_cache() 後は新しいバージョンで再構築されるべきです");
    assert!(state.snapshot_cache.read().is_some());
}

#[tokio::test]
async fn notification_history_mutations_wait_for_announced_rows() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr = ConnectInfo("127.0.0.1:9000".parse::<SocketAddr>().unwrap());
    let session = rand::random::<u128>().to_string();
    let uid = insert_test_user(&state.pool, "通知順序", &session).await;
    for clear in [false, true] {
        // 参加承認等の WS が届いた直後、対応する履歴がまだ保存されていない。
        let announced = state.begin_notification_save();
        let mutation = async {
            let headers = logout_headers(&session);
            if clear {
                clear_notifications(addr, State(state.clone()), headers).await
            } else {
                mark_notifications_read(addr, State(state.clone()), headers,
                    Json(MarkNotificationsReadPayload { all: true, ids: None })).await
            }
        };
        tokio::pin!(mutation);
        tokio::select! {
            biased;
            _ = &mut mutation => panic!("通知保存より先に全件操作が完了した"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(announced.receiver_count(), 2);
        assert!(state.season_lifecycle_lock.try_write().is_ok());
        // 全件操作の開始後に発生した通知の保存は待たない。
        let _later = state.begin_notification_save();
        let rows = AppState::build_bulk_user_notifications(
            &[uid], "join_request", "参加承認", "参加申請が承認されました", None, None, None,
        );
        state.persist_user_notifications_for_season_with_gen_result(1, None, &rows).await.unwrap();
        drop(announced);
        let response = tokio::time::timeout(std::time::Duration::from_secs(3), mutation).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (remaining, unread) = crate::db::list_user_notifications(&state.pool, 1, uid, 30).await.unwrap();
        assert_eq!(unread, 0);
        assert_eq!(remaining.len(), if clear { 0 } else { 1 });
    }
}

#[tokio::test]
async fn notification_history_mutations_skip_new_generation_and_do_not_block_id_reads() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr = ConnectInfo("127.0.0.1:9000".parse::<SocketAddr>().unwrap());
    let session = rand::random::<u128>().to_string();
    let uid = insert_test_user(&state.pool, "通知切替", &session).await;
    let first = state.begin_notification_save();
    let second = state.begin_notification_save();
    let clear = clear_notifications(addr, State(state.clone()), logout_headers(&session));
    tokio::pin!(clear);
    tokio::select! {
        biased;
        _ = &mut clear => panic!("保存待ちの削除が完了した"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(first.receiver_count(), 2);
    assert_eq!(second.receiver_count(), 2);
    drop(second);
    // ID 指定の操作は保存済みの対象に限られるため、待機も書き込みロックの競合もない。
    let by_id = mark_notifications_read(
        addr, State(state.clone()), logout_headers(&session),
        Json(MarkNotificationsReadPayload { all: false, ids: Some(vec![1]) }),
    );
    let response = tokio::time::timeout(std::time::Duration::from_secs(3), by_id).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    {
        let _switch = state.season_lifecycle_lock.try_write().unwrap();
        state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    let rows = AppState::build_bulk_user_notifications(&[uid], "info", "新しい盤面", "", None, None, None);
    crate::db::insert_user_notifications(&state.pool, 1, &rows).await.unwrap();
    drop(first);
    assert_eq!(clear.await.status(), StatusCode::CONFLICT);
    let (_, unread) = crate::db::list_user_notifications(&state.pool, 1, uid, 30).await.unwrap();
    assert_eq!(unread, 1);
}

#[tokio::test]
async fn notifications_api_lifecycle_auth_validation_and_ws_sync() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_lead = insert_test_user(&state.pool, "notif_lead", "tok_n_lead").await;
    let u_member = insert_test_user(&state.pool, "notif_mem", "tok_n_mem").await;
    let u_app = insert_test_user(&state.pool, "notif_app", "tok_n_app").await;
    let u_enemy = insert_test_user(&state.pool, "notif_enemy", "tok_n_enemy").await;

    let addr_for = |octet: u8| -> SocketAddr {
        format!("198.51.100.{}:12345", octet).parse().unwrap()
    };
    let auth_headers = |tok: &str| {
        let mut h = HeaderMap::new();
        h.insert("cookie", HeaderValue::from_str(&format!("seiryokuzu_session={}", tok)).unwrap());
        h.insert("x-logout-id", HeaderValue::from_str(&hash_session_token(&format!("logout:{tok}"))).unwrap());
        h
    };

    // 1) 未認証時は一覧・既読・履歴削除すべて 401
    assert_eq!(
        list_notifications(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
            Query(ListNotificationsQuery { limit: None }),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        mark_notifications_read(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
            Json(MarkNotificationsReadPayload { all: true, ids: None }),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        clear_notifications(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // 許可制勢力 F1（u_lead + 一般メンバー u_member）と敵勢力 F2（u_enemy）を準備
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, join_policy, created_at) VALUES (1, 1, '通知テスト国', 5, ?, 1, ?), (2, 1, '敵対テスト国', 10, ?, 0, ?)",
    )
    .bind(u_lead)
    .bind(&now)
    .bind(u_enemy)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, ?, 0, ?), (1, ?, 0, ?), (2, ?, 0, ?)",
    )
    .bind(u_lead)
    .bind(&now)
    .bind(u_member)
    .bind(&now)
    .bind(u_enemy)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id IN (?, ?)")
        .bind(u_lead)
        .bind(u_member)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 2 WHERE id = ?")
        .bind(u_enemy)
        .execute(&state.pool)
        .await
        .unwrap();

    // u_lead のマルチタブ WS チャネルを2本登録
    let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_lead, "tok_n_lead".to_string(), tx1);
    state.register_ws_user_sender(u_lead, "tok_n_lead".to_string(), tx2);

    // 2) u_app が参加申請 -> 管理者 u_lead のみ action_kind="join_request" が永続化される
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_n_app"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    while rx1.try_recv().is_ok() {}
    while rx2.try_recv().is_ok() {}

    // 共有Cookieだけが別タブで変わった場合も、識別子の欠落時も読み書きしない。
    for missing in [false, true] {
        let mut stale = auth_headers("tok_n_lead");
        if missing {
            stale.remove("x-logout-id");
        } else {
            stale.insert("x-logout-id", auth_headers("tok_n_mem")["x-logout-id"].clone());
        }
        let addr = ConnectInfo(addr_for(12));
        let app = State(state.clone());
        assert_eq!(list_notifications(addr, app.clone(), stale.clone(),
            Query(ListNotificationsQuery { limit: None })).await.status(), StatusCode::CONFLICT);
        assert_eq!(mark_notifications_read(addr, app.clone(), stale.clone(),
            Json(MarkNotificationsReadPayload { all: true, ids: None })).await.status(), StatusCode::CONFLICT);
        assert_eq!(clear_notifications(addr, app, stale).await.status(), StatusCode::CONFLICT);
    }
    assert!(rx1.try_recv().is_err() && rx2.try_recv().is_err());

    let list_resp = list_notifications(
        ConnectInfo(addr_for(3)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Query(ListNotificationsQuery { limit: None }),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_body["unread_count"], 1);
    assert_eq!(list_body["items"].as_array().unwrap().len(), 1);
    let item0 = &list_body["items"][0];
    assert_eq!(item0["kind"], "join_request");
    assert_eq!(item0["action_kind"], "join_request");
    assert_eq!(item0["action_target_id"], u_app);
    assert_eq!(item0["read"], false);
    let nid = item0["id"].as_i64().unwrap();

    // 申請者本人には他人の申請通知は見えないこと
    let app_list_resp = list_notifications(
        ConnectInfo(addr_for(4)),
        State(state.clone()),
        auth_headers("tok_n_app"),
        Query(ListNotificationsQuery { limit: None }),
    )
    .await;
    let app_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(app_list_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(app_body["items"].as_array().unwrap().len(), 0);

    // 3) 不正ペイロードは 400 Bad Request（上限超過を含む）
    for bad_payload in [
        MarkNotificationsReadPayload { all: false, ids: None },
        MarkNotificationsReadPayload { all: false, ids: Some(vec![]) },
        MarkNotificationsReadPayload { all: false, ids: Some(vec![0]) },
        MarkNotificationsReadPayload {
            all: false,
            ids: Some((1..=(crate::db::MAX_NOTIF_TOTAL as i64 + 1)).collect()),
        },
    ] {
        assert_eq!(
            mark_notifications_read(
                ConnectInfo(addr_for(5)),
                State(state.clone()),
                auth_headers("tok_n_mem"),
                Json(bad_payload),
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }

    // 3.5) 全カテゴリ合計上限（120件）のID一括指定は 200 OK で受理される
    assert_eq!(
        mark_notifications_read(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_n_mem"),
            Json(MarkNotificationsReadPayload {
                all: false,
                ids: Some((1..=(crate::db::MAX_NOTIF_TOTAL as i64)).collect()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 4) ID指定既読 -> 両タブ WS に notifications_read が即時配信される
    let read_resp = mark_notifications_read(
        ConnectInfo(addr_for(6)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Json(MarkNotificationsReadPayload {
            all: false,
            ids: Some(vec![nid]),
        }),
    )
    .await;
    assert_eq!(read_resp.status(), StatusCode::OK);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("notifications_read が全接続に届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_read");
        assert_eq!(ev["all"], false);
        assert_eq!(ev["ids"][0], nid);
    }

    // 5) 履歴全削除 -> 両タブ WS に notifications_cleared (up_to_id 付き) が届き DB から消える
    let clr_resp = clear_notifications(
        ConnectInfo(addr_for(7)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
    )
    .await;
    assert_eq!(clr_resp.status(), StatusCode::OK);
    let clr_bytes = axum::body::to_bytes(clr_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let clr_json: serde_json::Value = serde_json::from_slice(&clr_bytes).unwrap();
    let clr_up_to = clr_json["up_to_id"].as_i64().unwrap();
    assert!(clr_up_to >= nid);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("notifications_cleared が全接続に届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_cleared");
        assert_eq!(ev["up_to_id"], clr_up_to);
    }
    let (_, unread_after_clear) = crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
        .await
        .unwrap();
    assert_eq!(unread_after_clear, 0);

    // 5b) 全既読の up_to_id はコミット時点の上限に固定され、後続の新着IDより小さい
    let mut tx_old = state.pool.begin().await.unwrap();
    let _ = crate::db::insert_user_notifications_in_tx(
        &mut tx_old,
        1,
        &[crate::db::NewUserNotification {
            user_id: u_lead,
            kind: "war".to_string(),
            title: "旧通知".to_string(),
            message: "old".to_string(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        }],
    )
    .await
    .unwrap();
    let old_nid = crate::db::max_user_notification_id(&mut tx_old, 1, u_lead)
        .await
        .unwrap();
    tx_old.commit().await.unwrap();
    let read_all_resp = mark_notifications_read(
        ConnectInfo(addr_for(8)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Json(MarkNotificationsReadPayload {
            all: true,
            ids: None,
        }),
    )
    .await;
    assert_eq!(read_all_resp.status(), StatusCode::OK);
    let read_all_bytes = axum::body::to_bytes(read_all_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let read_all_json: serde_json::Value = serde_json::from_slice(&read_all_bytes).unwrap();
    let read_up_to = read_all_json["up_to_id"].as_i64().unwrap();
    assert_eq!(read_up_to, old_nid);
    let mut tx_new = state.pool.begin().await.unwrap();
    let _ = crate::db::insert_user_notifications_in_tx(
        &mut tx_new,
        1,
        &[crate::db::NewUserNotification {
            user_id: u_lead,
            kind: "war".to_string(),
            title: "新着通知".to_string(),
            message: "new".to_string(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        }],
    )
    .await
    .unwrap();
    let new_nid = crate::db::max_user_notification_id(&mut tx_new, 1, u_lead)
        .await
        .unwrap();
    tx_new.commit().await.unwrap();
    assert!(new_nid > read_up_to);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("全既読 notifications_read が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_read");
        assert_eq!(ev["all"], true);
        assert_eq!(ev["up_to_id"], read_up_to);
    }
    let (items_after, unread_after) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(unread_after, 1);
    assert!(items_after.iter().any(|i| i.id == old_nid && i.read));
    assert!(items_after.iter().any(|i| i.id == new_nid && !i.read));

    // 後続ステップのために 5b で追加した通知を片付ける
    assert_eq!(
        clear_notifications(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx1, &mut rx2] {
        let _ = rx.try_recv();
    }

    // 6) 承認解決時に管理者の要対応参加申請通知が自動既読化され、申請者には参加承認が永続化される
    let u_app2 = insert_test_user(&state.pool, "notif_app2", "tok_n_app2").await;
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(11)),
            State(state.clone()),
            auth_headers("tok_n_app2"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_before_acc) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(lead_unread_before_acc, 1);

    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = 1 AND user_id = ?",
    )
    .bind(u_app2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr_for(8)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
            Path((1, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_after_acc) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(
        lead_unread_after_acc, 0,
        "参加承認後に管理者の要対応参加申請通知が自動既読化されるべきです"
    );
    let (app_items, app_unread) = crate::db::list_user_notifications(&state.pool, 1, u_app2, 60)
        .await
        .unwrap();
    assert_eq!(app_unread, 1);
    assert_eq!(app_items[0].title, "参加承認");

    // 7) 停戦提案・却下で、権限者(u_lead)のみ action_kind="ceasefire_offer"、一般メンバー(u_member)は None、却下で自動既読化される
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(9)),
            State(state.clone()),
            {
                let mut h = auth_headers("tok_n_enemy");
                h.insert("x-expected-user-id", u_enemy.to_string().parse().unwrap());
                h.insert("x-expected-faction-id", HeaderValue::from_static("2"));
                h
            },
            Json(CeasefireProposePayload {
                target_faction_id: 1,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (lead_cf_items, lead_cf_unread) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(lead_cf_unread, 1);
    assert_eq!(lead_cf_items[0].action_kind.as_deref(), Some("ceasefire_offer"));
    assert_eq!(lead_cf_items[0].action_target_id, Some(2));

    let (mem_cf_items, _) = crate::db::list_user_notifications(&state.pool, 1, u_member, 60)
        .await
        .unwrap();
    let mem_prop = mem_cf_items
        .iter()
        .find(|n| n.title == "停戦提案")
        .expect("一般メンバーにも停戦提案通知は記録されるべきです");
    assert!(
        mem_prop.action_kind.is_none(),
        "停戦権限のないメンバーには action_kind を付けないべきです"
    );

    let cf_id: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 2 AND to_faction_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
            Path(cf_id),
            Json(CeasefireRespondPayload {
                accept: false,
                expected_proposal_id: None,
                expected_terms_version: None,
                terms_display_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_after_rej) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(
        lead_unread_after_rej, 0,
        "停戦却下後に要対応 ceasefire_offer はサーバー側でも自動既読化されるべきです"
    );
    let (enemy_items, _) = crate::db::list_user_notifications(&state.pool, 1, u_enemy, 60)
        .await
        .unwrap();
    assert_eq!(enemy_items[0].title, "停戦却下");
}

#[tokio::test]
async fn season_status_and_admin_me_return_online_user_count_excluding_anon_and_multi_tab() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 匿名2接続 + ユーザー1が2タブ + ユーザー2が1タブ（総接続5、ログイン中ユニーク2人）
    state.online_count.store(5, Ordering::Release);
    state.anon_online_count.store(2, Ordering::Release);
    let mgen = state.map_generation.load(Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 2);
    state.ws_user_counts.insert((mgen, 2), 1);

    state.cache_admin_session(
        "adm_online_cnt".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_online_cnt"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let season_res = season_status(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(season_res.status(), StatusCode::OK);
    let season_body = axum::body::to_bytes(season_res.into_body(), usize::MAX).await.unwrap();
    let season_json: serde_json::Value = serde_json::from_slice(&season_body).unwrap();
    assert_eq!(season_json["online_count"], 5);
    assert_eq!(season_json["online_user_count"], 2);
    assert!(
        season_json["season_end_unix"].is_i64(),
        "season_status は season_end_unix を整数で返すべきです"
    );

    let admin_res = admin_me(ConnectInfo(addr), State(state), adm_headers).await;
    assert_eq!(admin_res.status(), StatusCode::OK);
    let admin_body = axum::body::to_bytes(admin_res.into_body(), usize::MAX).await.unwrap();
    let admin_json: serde_json::Value = serde_json::from_slice(&admin_body).unwrap();
    assert_eq!(admin_json["online_count"], 5);
    assert_eq!(admin_json["online_user_count"], 2);
}

#[tokio::test]
async fn season_status_reports_invite_required_without_exposing_secret() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let state_open = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        params.clone(),
        1,
    ));
    let res_open = season_status(ConnectInfo(addr), State(state_open), HeaderMap::new()).await;
    assert_eq!(res_open.status(), StatusCode::OK);
    let body_open = axum::body::to_bytes(res_open.into_body(), usize::MAX).await.unwrap();
    let json_open: serde_json::Value = serde_json::from_slice(&body_open).unwrap();
    assert_eq!(json_open["invite_required"], false);

    let mut cfg = test_config();
    cfg.invite_code = Some("secret-invite-xyz".to_string());
    let state_inv = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let res_inv = season_status(ConnectInfo(addr), State(state_inv), HeaderMap::new()).await;
    assert_eq!(res_inv.status(), StatusCode::OK);
    let body_inv = axum::body::to_bytes(res_inv.into_body(), usize::MAX).await.unwrap();
    let text_inv = String::from_utf8_lossy(&body_inv);
    assert!(!text_inv.contains("secret-invite-xyz"));
    let json_inv: serde_json::Value = serde_json::from_slice(&body_inv).unwrap();
    assert_eq!(json_inv["invite_required"], true);
    assert!(json_inv["turnstile_site_key"].is_null());
}

#[tokio::test]
async fn season_status_reports_turnstile_site_key_without_exposing_secret() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut cfg = test_config();
    cfg.turnstile_site_key = Some("site-key-public-123".to_string());
    cfg.turnstile_secret_key = Some("secret-key-private-999".to_string());
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));

    let res = season_status(ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("secret-key-private-999"));
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["turnstile_site_key"], "site-key-public-123");
}

#[tokio::test]
async fn register_enforces_turnstile_verification_when_configured() {
    use axum::routing::post;

    let mock_app = axum::Router::new().route(
        "/siteverify",
        post(|Json(body): Json<serde_json::Value>| async move {
            let tok = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
            if tok == "good-token" {
                Json(serde_json::json!({ "success": true, "error-codes": [] }))
            } else {
                Json(serde_json::json!({
                    "success": false,
                    "error-codes": ["invalid-input-response"]
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.turnstile_site_key = Some("site-key-test".to_string());
    cfg.turnstile_secret_key = Some("secret-key-test".to_string());
    let mut state_inner = AppState::new(cfg, pool, board, params, 1);
    state_inner.turnstile_verify_url = format!("http://{}/siteverify", mock_addr);
    let state = Arc::new(state_inner);
    let addr: SocketAddr = "127.0.0.1:22345".parse().unwrap();

    // 1) トークン未送信は 400 Bad Request
    let r_missing = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "ts_user1".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(r_missing.status(), StatusCode::BAD_REQUEST);

    // 2) 不正トークンは 403 Forbidden
    let r_bad = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "ts_user1".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: Some("bad-token".into()),
        }),
    )
    .await;
    assert_eq!(r_bad.status(), StatusCode::FORBIDDEN);

    // 3) 有効トークンで 201 Created
    let r_ok = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "ts_user1".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: Some("good-token".into()),
        }),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn register_turnstile_consumes_limiter_before_outbound_call_and_refunds_on_unavailable() {
    use axum::routing::post;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let upstream_calls = Arc::new(AtomicUsize::new(0));
    let calls_for_handler = Arc::clone(&upstream_calls);
    let mock_app = axum::Router::new().route(
        "/siteverify",
        post(move |Json(body): Json<serde_json::Value>| {
            let calls = Arc::clone(&calls_for_handler);
            async move {
                let attempt = calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                let tok = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
                if tok == "upstream-down" {
                    if attempt == 0 {
                        (StatusCode::ACCEPTED, Json(serde_json::json!({ "success": true }))).into_response()
                    } else {
                        (StatusCode::INTERNAL_SERVER_ERROR, "down").into_response()
                    }
                } else {
                    Json(serde_json::json!({
                        "success": false,
                        "error-codes": ["invalid-input-response"]
                    }))
                    .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.turnstile_site_key = Some("site-key-test".to_string());
    cfg.turnstile_secret_key = Some("secret-key-test".to_string());
    let mut state_inner = AppState::new(cfg, pool, board, params, 1);
    state_inner.turnstile_verify_url = format!("http://{}/siteverify", mock_addr);
    let state = Arc::new(state_inner);

    // 1) 検証未完了の 202 や上流の 500 では登録せず、枠が返却されるため再試行しても 429 にならない
    let addr_refund: SocketAddr = "127.0.0.1:22346".parse().unwrap();
    for i in 0..4 {
        let r = register(
            axum::http::Uri::default(),
            ConnectInfo(addr_refund),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: format!("ts_refund_{i}"),
                password: "password123".into(),
                invite_code: None,
                turnstile_token: Some("upstream-down".into()),
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users").fetch_one(&state.pool).await.unwrap(), 0);

    // 2) 同一 IP から 5 並行で送信してもバースト上限 (3) を超える分は外部検証前に 429 で弾かれる
    upstream_calls.store(0, Ordering::SeqCst);
    let addr_burst: SocketAddr = "127.0.0.2:22347".parse().unwrap();
    let mut handles = Vec::new();
    for i in 0..5 {
        let st = Arc::clone(&state);
        handles.push(tokio::spawn(async move {
            register(
                axum::http::Uri::default(),
                ConnectInfo(addr_burst),
                State(st),
                HeaderMap::new(),
                Json(AuthPayload {
                    username: format!("ts_burst_{i}"),
                    password: "password123".into(),
                    invite_code: None,
                    turnstile_token: Some("bad-token".into()),
                }),
            )
            .await
            .status()
        }));
    }
    let mut status_403 = 0usize;
    let mut status_429 = 0usize;
    for h in handles {
        match h.await.unwrap() {
            StatusCode::FORBIDDEN => status_403 += 1,
            StatusCode::TOO_MANY_REQUESTS => status_429 += 1,
            other => panic!("unexpected status: {other}"),
        }
    }
    assert_eq!(status_403, 3);
    assert_eq!(status_429, 2);
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 3);

    // 3) 既存ユーザー名でも Turnstile 未提出では 409 を返さず 400 を返し、ユーザー名列挙を防ぐ
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'dummy', 500, 0, ?)",
    )
    .bind("existing_enum_target")
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let addr_enum: SocketAddr = "127.0.0.3:22348".parse().unwrap();
    let enum_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(addr_enum),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "existing_enum_target".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(enum_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn register_refunds_register_limiter_when_argon2_semaphore_is_exhausted() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.4:22349".parse().unwrap();

    // Argon2 セマフォをすべて占有して 503 混雑状態を再現する
    let avail = state.argon2_semaphore.available_permits();
    let held = state
        .argon2_semaphore
        .acquire_many(avail as u32)
        .await
        .unwrap();

    let ip = addr.ip().to_string();
    for _ in 0..9 {
        assert!(state.login_limiter.check_and_consume(&ip));
    }
    let response = login(
        ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
        Json(AuthPayload {
            username: "busy_login".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    ).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(state.login_limiter.check_and_consume(&ip));

    // バースト上限 (3) を超える 4 回連続の 503 でも register_limiter が返却され 429 にならない
    for i in 0..4 {
        let resp = register(
            axum::http::Uri::default(),
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: format!("argon2_busy_{i}"),
                password: "password123".into(),
                invite_code: None,
                turnstile_token: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    drop(held);

    // 混雑解消後はそのまま登録できること
    let ok_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "argon2_recovered".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn register_does_not_refund_register_limiter_on_duplicate_username() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let seed_addr: SocketAddr = "127.0.0.5:22350".parse().unwrap();
    let probe_addr: SocketAddr = "127.0.0.6:22351".parse().unwrap();

    let created = register(
        axum::http::Uri::default(),
        ConnectInfo(seed_addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "existing_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);

    // 重複ユーザー名 (409) では register_limiter を返却せず、バースト上限 (3) を超える 4 回目で 429 になる
    for _ in 0..3 {
        let resp = register(
            axum::http::Uri::default(),
            ConnectInfo(probe_addr),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "existing_user".into(),
                password: "password123".into(),
                invite_code: None,
                turnstile_token: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }
    let blocked = register(
        axum::http::Uri::default(),
        ConnectInfo(probe_addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "existing_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn faction_name_max_len_is_capped_at_16() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    assert_eq!(state.current_faction_name_max_len(), 16);

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let _u1 = insert_test_user(&state.pool, "len16_u1", "tok_len16_u1").await;
    let _u2 = insert_test_user(&state.pool, "len16_u2", "tok_len16_u2").await;

    // 17文字の勢力名は拒否される
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_len16_u1"),
            Json(CreateFactionPayload {
                name: "あいうえおかきくけこさしすせそたち".into(),
                color_id: 1,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 16文字の勢力名は作成できる
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_len16_u2"),
            Json(CreateFactionPayload {
                name: "あいうえおかきくけこさしすせそた".into(),
                color_id: 2,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn secede_from_faction_protects_origin_core_and_dissolve_or_transfer_sets_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "ext_l", "tok_ext_l").await;
    let rebel = insert_test_user(&state.pool, "ext_r", "tok_ext_r").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_l"),
            Json(CreateFactionPayload {
                name: "存続保護国".into(),
                color_id: 5,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_r"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 唯一の中核(10,10)の塗り記録を rebel にし、leader 所有の非中核(11,10)のみ残すと、
    // (10,10) は元勢力残留用に保護されるため新勢力の中核が確保できず 409 拒否される
    {
        let mut b = state.board.write();
        b.set_painter_in_place(10, 10, rebel as u32);
        let idx_n = b.idx(11, 10);
        b.cells[idx_n].faction_id = orig_fid as u16;
        b.cells[idx_n].color_id = 5;
        b.cells[idx_n].layers = 1;
        b.set_painter_in_place(11, 10, leader as u32);
        b.mark_chunk_dirty(11, 10);
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 2, core_count = 1 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev = state.board.read().preview_secession(orig_fid as u16, rebel as u32, min_pct, max_pct);
    let confirm_tok = crate::api::secession::secession_confirmation_token(
        "tok_ext_r",
        state.current_season_id(),
        rebel,
        orig_fid,
        min_pct,
        max_pct,
        prev.estimated_min_secede_cells,
        prev.estimated_max_secede_cells,
    );
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_r"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "拒否新国".into(),
                expected_ap_cost: Some(500),
                color_id: 14,
                confirmation_token: Some(confirm_tok.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // rebel が非中核4マス(12..=15, 10)を追加保有し、管理設定で持ち出し割合を 50〜50% へ変更すると
    // 記録5マスの50%=3マスを持ち出しつつ、(10,10)の中核1マスを元勢力に残して存続・開戦する
    {
        let mut b = state.board.write();
        for x in 12usize..=15 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 5;
            b.cells[idx].layers = 5;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 6, core_count = 1 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut custom_rules = state.current_game_rules();
    custom_rules.secession_min_cluster = 0;
    custom_rules.secession_ap_cost = 0;
    custom_rules.secession_min_ticks = 0;
    custom_rules.secession_territory_min_pct = 50;
    custom_rules.secession_territory_max_pct = 50;
    assert!(custom_rules.validate().is_ok());
    *state.game_rules.write() = custom_rules;

    let mut invalid_rules = custom_rules;
    invalid_rules.secession_territory_min_pct = 70;
    invalid_rules.secession_territory_max_pct = 40;
    assert!(invalid_rules.validate().is_err());

    let prev_50 = state.board.read().preview_secession(orig_fid as u16, rebel as u32, 50, 50);
    let confirm_tok_50 = crate::api::secession::secession_confirmation_token(
        "tok_ext_r",
        state.current_season_id(),
        rebel,
        orig_fid,
        50,
        50,
        prev_50.estimated_min_secede_cells,
        prev_50.estimated_max_secede_cells,
    );
    let resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ext_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "存続分離国".into(),
            expected_ap_cost: Some(0),
            color_id: 14,
            confirmation_token: Some(confirm_tok_50),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["origin_extinct"], false);
    assert_eq!(body["war_declared"], true);
    assert_eq!(body["seceded_cells"], 3);

    // 元勢力存続＆中核(10,10)残留＆(10,10)のrebel記録クリア
    let orig_cores: Option<i64> =
        sqlx::query_scalar("SELECT core_count FROM factions WHERE id = ?")
            .bind(orig_fid)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert_eq!(orig_cores, Some(1));
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, orig_fid as u16);
        assert!(b.cells[b.idx(10, 10)].is_core());
        assert_eq!(b.painter_at(10, 10), 0);
    }

    // 解散・勢力主移譲でも設立クールダウンが付与されることを検証
    // 1) leader の既存クールダウンを消してから移譲ではなく、新規ユーザー3人目で移譲→元勢力主へCD付与確認
    let u3 = insert_test_user(&state.pool, "ext_u3", "tok_ext_u3").await;
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_u3"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query("DELETE FROM faction_create_cooldowns WHERE user_id = ?")
        .bind(leader)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_l"),
            Path(orig_fid),
            Json(TransferLeaderPayload { target_user_id: u3 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let leader_cd_after_transfer: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(leader)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        leader_cd_after_transfer,
        Some(custom_rules.faction_create_cooldown_ticks as i64)
    );

    // 2) u3 のクールダウンが空の状態で解散すると u3 にクールダウンが付与されること
    sqlx::query("DELETE FROM faction_create_cooldowns WHERE user_id = ?")
        .bind(u3)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_u3"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let u3_cd_after_dissolve: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u3)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        u3_cd_after_dissolve,
        Some(custom_rules.faction_create_cooldown_ticks as i64)
    );
}

#[tokio::test]
async fn update_game_rules_clamps_and_clears_existing_old_core_ttl_on_board() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx_high = board.idx(10, 10);
    let idx_low = board.idx(11, 10);
    board.cells[idx_high].old_core_faction = 9;
    board.cells[idx_high].set_old_core_ttl(8);
    board.cells[idx_low].old_core_faction = 9;
    board.cells[idx_low].set_old_core_ttl(3);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let target_cid = state.board.read().chunk_id(10, 10);

    // 1. old_core_ttl_ticks を 10 -> 5 に短縮すると、上限超のセルのみ 5 にクランプされ DB にも保存される
    let mut short_rules = state.current_game_rules();
    short_rules.old_core_ttl_ticks = 5;
    apply_rules_config_change_at(&state, short_rules, Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx_high].old_core_faction, 9);
        assert_eq!(b.cells[idx_high].old_core_ttl(), 5);
        assert_eq!(b.cells[idx_low].old_core_faction, 9);
        assert_eq!(b.cells[idx_low].old_core_ttl(), 3);
    }
    let saved_blob_1: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?")
            .bind(target_cid as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let mut verify_board_1 = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    verify_board_1
        .load_chunk_bytes(target_cid, &saved_blob_1)
        .unwrap();
    assert_eq!(verify_board_1.cells[idx_high].old_core_ttl(), 5);
    assert_eq!(verify_board_1.cells[idx_low].old_core_ttl(), 3);

    // 2. old_core_ttl_ticks を 0（無効）に変更すると、既存の旧中核履歴が即座に全消去され DB にも保存される
    let mut zero_rules = short_rules;
    zero_rules.old_core_ttl_ticks = 0;
    apply_rules_config_change_at(&state, zero_rules, Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx_high].old_core_faction, 0);
        assert_eq!(b.cells[idx_high].old_core_ttl(), 0);
        assert_eq!(b.cells[idx_low].old_core_faction, 0);
        assert_eq!(b.cells[idx_low].old_core_ttl(), 0);
    }
    let saved_blob_2: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?")
            .bind(target_cid as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let mut verify_board_2 = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    verify_board_2
        .load_chunk_bytes(target_cid, &saved_blob_2)
        .unwrap();
    assert_eq!(verify_board_2.cells[idx_high].old_core_faction, 0);
    assert_eq!(verify_board_2.cells[idx_high].old_core_ttl(), 0);
    assert_eq!(verify_board_2.cells[idx_low].old_core_faction, 0);
    assert_eq!(verify_board_2.cells[idx_low].old_core_ttl(), 0);
}

#[tokio::test]
async fn register_and_login_do_not_block_on_action_mutex() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.15:12345".parse().unwrap();

    let reg_resp = state.action_mutex.assert_no_lock(
        register(
            axum::http::Uri::default(),
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "nonblock_u1".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    let login_resp = state.action_mutex.assert_no_lock(
        login(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "nonblock_u1".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
    )
    .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn login_account_limiter_scopes_by_ip_and_consumes_only_on_failure() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let reg_addr: SocketAddr = "198.51.100.1:12345".parse().unwrap();
    let reg_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(reg_addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "scope_u".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    // 別 IP (198.51.100.50) から誤パスワードでログイン失敗を繰り返しアカウント+IP枠を枯渇させる
    let attacker_ip: SocketAddr = "198.51.100.50:12345".parse().unwrap();
    let mut saw_429 = false;
    for _ in 0..12 {
        // login_limiter のIP枠には当たらないよう失敗テスト前にトークン余裕はある（burst 10）
        let resp = login(
            ConnectInfo(attacker_ip),
            State(state.clone()),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "scope_u".into(),
                password: "wrong_password".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await;
        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    assert!(saw_429, "同一 IP+アカウントの連続失敗は制限されるべきです");
    assert!(
        !state
            .login_account_limiter
            .has_token("198.51.100.50|scope_u"),
        "失敗した IP+アカウントキーのトークンが消費されているべきです"
    );

    // 正規ユーザーの別 IP (203.0.113.10) ではブロックされず、また連続成功してもアカウント枠を消費しないこと
    assert!(state
        .login_account_limiter
        .has_token("203.0.113.10|scope_u"));
    let legit_ip: SocketAddr = "203.0.113.10:12345".parse().unwrap();
    for _ in 0..10 {
        let ok_resp = login(
            ConnectInfo(legit_ip),
            State(state.clone()),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "scope_u".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await;
        assert_eq!(ok_resp.status(), StatusCode::OK);
    }
    // 成功10回で login_account_limiter が1トークンも消費されていなければ、初期バースト10回分をすべて消費できる
    for i in 0..10 {
        assert!(
            state
                .login_account_limiter
                .check_and_consume("203.0.113.10|scope_u"),
            "ログイン成功でアカウント枠を消費した可能性 ({}回目)",
            i + 1
        );
    }
}

#[tokio::test]
async fn login_evicting_old_session_caches_new_session() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let reg_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "evict_cache_u".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    let uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'evict_cache_u'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    for i in 0..9 {
        let tok = format!("old_pre_tok_{}", i);
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch(?))")
            .bind(&tok)
            .bind(uid)
            .bind(&now)
            .bind(&exp)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_user_session(tok, uid, Utc::now().timestamp() + 3600);
    }

    let login_resp = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "evict_cache_u".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let new_tok = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("seiryokuzu_session=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    assert!(
        state.session_cache.contains_key(&hash_session_token(&new_tok)),
        "既存セッションの追い出しが発生したログインでも新セッションがキャッシュされるべきです"
    );
}

#[tokio::test]
async fn login_rejects_oversized_username_before_allocating_account_limiter_key() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "198.51.100.77:12345".parse().unwrap();

    let huge_username = "a".repeat(257);
    let resp = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: huge_username,
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        state.login_account_limiter.entry_count_for_test(),
        0,
        "長すぎる username で login_account_limiter のキーを確保してはいけません"
    );
}

#[tokio::test]
async fn rename_faction_validates_name_uniqueness_and_phase() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader_uid = insert_test_user(&state.pool, "rnv_leader", "tok_rnv_leader").await;
    let other_uid = insert_test_user(&state.pool, "rnv_other", "tok_rnv_other").await;
    let addr: SocketAddr = "127.0.0.1:12400".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rnv_leader"),
            Json(CreateFactionPayload {
                name: "検証勢力".into(),
                color_id: 1,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '検証勢力'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (1, '他勢力', 2, ?, ?)",
    )
    .bind(other_uid)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) バリデーションエラー（空文字・上限超過）は 400、重複は 409
    let empty_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "   ".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(empty_res.status(), StatusCode::BAD_REQUEST);

    let too_long_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "あ".repeat(17),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(too_long_res.status(), StatusCode::BAD_REQUEST);

    let dup_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "他勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(dup_res.status(), StatusCode::CONFLICT);

    // 2) 準備フェーズ・凍結フェーズは 403 Forbidden
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    let prep_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "新検証勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(prep_res.status(), StatusCode::FORBIDDEN);

    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let frozen_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "新検証勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(frozen_res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn register_does_not_burn_daily_limit_on_duplicate_username_or_season_cap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut cfg = test_config();
    cfg.register_daily_limit_per_ip = 1;
    cfg.max_users_per_season = 1;
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));

    // 別 IP で 1 名登録し、重複名 + シーズン上限を再現
    let seed_ip: SocketAddr = "198.51.100.10:12345".parse().unwrap();
    let seed_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(seed_ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "taken_name".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(seed_resp.status(), StatusCode::CREATED);

    // 試験対象 IP から 503 (上限) で弾かれても日次枠は消費されない
    let client_ip: SocketAddr = "198.51.100.20:12345".parse().unwrap();
    let cap_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(client_ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "fresh_name".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(cap_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(state.register_daily_limiter.has_token("198.51.100.20"));

    // 別設定（上限2）で重複ユーザー名 (409) を 2 回試しても日次枠 (1) を消費せず、3 回目の別名登録が成功する
    // （一方、register_limiter は消費するため、3 回超の連続重複によるユーザー名列挙は 429 で抑止される）
    let pool2 = init_memory_db().await.unwrap();
    let board2 = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut cfg2 = test_config();
    cfg2.register_daily_limit_per_ip = 1;
    cfg2.max_users_per_season = 2;
    let state2 = Arc::new(AppState::new(cfg2, pool2, board2, params, 1));
    assert_eq!(
        register(
            axum::http::Uri::default(),
            ConnectInfo(seed_ip),
            State(Arc::clone(&state2)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "dup_u".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    for _ in 0..2 {
        let dup = register(
            axum::http::Uri::default(),
            ConnectInfo(client_ip),
            State(Arc::clone(&state2)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "dup_u".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await;
        assert_eq!(dup.status(), StatusCode::CONFLICT);
    }
    let ok = register(
        axum::http::Uri::default(),
        ConnectInfo(client_ip),
        State(Arc::clone(&state2)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "unique_u".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn login_username_limiter_throttles_cross_ip_brute_force_on_single_account() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let reg_ip: SocketAddr = "198.51.100.1:12345".parse().unwrap();
    assert_eq!(
        register(
            axum::http::Uri::default(),
            ConnectInfo(reg_ip),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "victim_leader".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );

    let mut saw_429 = false;
    for i in 10..40u8 {
        let ip: SocketAddr = format!("203.0.113.{i}:12345").parse().unwrap();
        let resp = login(
            ConnectInfo(ip),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "VICTIM_LEADER".into(),
                password: "wrong_password".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        )
        .await;
        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    assert!(
        saw_429,
        "異なる IP からの同一アカウント連続ログイン失敗はユーザー単位制限で 429 になるべきです"
    );

    // ユーザー単位制限が枯渇していても、本人の既知 IP（登録 IP）からは正しいパスワードでログインできること
    let owner_resp = login(
        ConnectInfo(reg_ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "victim_leader".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(
        owner_resp.status(),
        StatusCode::OK,
        "既知IPからの正規ログインは外部からのユーザー名連打で締め出されないべきです"
    );
}

#[tokio::test]
async fn concurrent_register_and_login_respect_limits_across_argon2_wait() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut cfg = test_config();
    cfg.register_daily_limit_per_ip = 1;
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));

    // 1) 同一 IP から 3 並行登録しても日次上限 1 のため成功は 1 件のみになる
    let reg_ip: SocketAddr = "198.51.100.77:12345".parse().unwrap();
    let (r1, r2, r3) = tokio::join!(
        register(
            axum::http::Uri::default(),
            ConnectInfo(reg_ip),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "race_u1".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
        register(
            axum::http::Uri::default(),
            ConnectInfo(reg_ip),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "race_u2".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
        register(
            axum::http::Uri::default(),
            ConnectInfo(reg_ip),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "race_u3".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
    );
    let reg_statuses = [r1.status(), r2.status(), r3.status()];
    assert_eq!(
        reg_statuses.iter().filter(|&&s| s == StatusCode::CREATED).count(),
        1,
        "日次登録上限 1 に対して並行登録成功は 1 件のみであるべきです: {:?}",
        reg_statuses
    );
    assert_eq!(
        reg_statuses
            .iter()
            .filter(|&&s| s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        2
    );

    // 2) admin_global_login_limiter の残枠 1 を複数未知 IP から並行要求しても通過は 1 件のみ
    for _ in 0..14 {
        assert!(state.admin_global_login_limiter.check_and_consume("admin_global"));
    }
    let a_ip1: SocketAddr = "192.0.2.10:12345".parse().unwrap();
    let a_ip2: SocketAddr = "192.0.2.11:12345".parse().unwrap();
    let (a1, a2) = tokio::join!(
        admin_login(
            ConnectInfo(a_ip1),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AdminLoginPayload {
                id: "admin".into(),
                password: "wrong".into(),
            }),
        ),
        admin_login(
            ConnectInfo(a_ip2),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AdminLoginPayload {
                id: "admin".into(),
                password: "wrong".into(),
            }),
        ),
    );
    let admin_statuses = [a1.status(), a2.status()];
    assert_eq!(
        admin_statuses
            .iter()
            .filter(|&&s| s == StatusCode::UNAUTHORIZED)
            .count(),
        1
    );
    assert_eq!(
        admin_statuses
            .iter()
            .filter(|&&s| s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        1
    );

    // 3) login_username_limiter も残枠 1 に対して複数 IP 並行ログインで 1 件しか通過せず、成功時は枠を返却する
    for _ in 0..19 {
        assert!(state.login_username_limiter.check_and_consume("race_u1"));
    }
    let u_ip1: SocketAddr = "203.0.113.51:12345".parse().unwrap();
    let u_ip2: SocketAddr = "203.0.113.52:12345".parse().unwrap();
    let (l1, l2) = tokio::join!(
        login(
            ConnectInfo(u_ip1),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "race_u1".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
        login(
            ConnectInfo(u_ip2),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "race_u1".into(),
                password: "password123".into(),
                invite_code: None,
            turnstile_token: None,
            }),
        ),
    );
    let login_statuses = [l1.status(), l2.status()];
    assert_eq!(
        login_statuses.iter().filter(|&&s| s == StatusCode::OK).count(),
        1
    );
    assert_eq!(
        login_statuses
            .iter()
            .filter(|&&s| s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        1
    );
    assert!(
        state.login_username_limiter.has_token("race_u1"),
        "成功したログインは先取りした枠を返却するべきです"
    );
}

#[tokio::test]
async fn register_enforces_username_length_1_to_16_chars() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr1: SocketAddr = "127.0.0.21:12345".parse().unwrap();
    let addr2: SocketAddr = "127.0.0.22:12345".parse().unwrap();

    // 1文字は登録可能
    let ok_1 = register(
        axum::http::Uri::default(),
        ConnectInfo(addr1),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "あ".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_1.status(), StatusCode::CREATED);

    // 16文字（日本語）も登録可能
    let ok_16 = register(
        axum::http::Uri::default(),
        ConnectInfo(addr2),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "あいうえおかきくけこさしすせそた".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_16.status(), StatusCode::CREATED);

    // 17文字は 400 Bad Request
    let too_long = register(
        axum::http::Uri::default(),
        ConnectInfo(addr2),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "あいうえおかきくけこさしすせそたち".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn me_rechecks_db_identity_after_generation_change_and_reports_db_failure() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let uid = insert_test_user(&state.pool, "before", "old").await;
    state.cache_user_session(hash_session_token("old"), uid, Utc::now().timestamp() + 600);
    let reset = state.season_lifecycle_lock.write().await;
    let me = get_me(ConnectInfo(addr), State(state.clone()), auth_headers("old"));
    tokio::pin!(me);
    assert!(futures_util::poll!(&mut me).is_pending());
    sqlx::query("DELETE FROM sessions").execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET username = 'after'").execute(&state.pool).await.unwrap();
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    drop(reset);
    assert_eq!(me.await.status(), StatusCode::UNAUTHORIZED);
    state.pool.close().await;
    let response = get_me(ConnectInfo(addr), State(state.clone()), auth_headers("old")).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn profile_failure_rolls_back_registration_and_login() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let credentials = |name: &str| Json(AuthPayload {
        username: name.into(), password: "password123".into(), invite_code: None, turnstile_token: None,
    });
    let first = register(axum::http::Uri::default(), ConnectInfo(addr), State(state.clone()),
        HeaderMap::new(), credentials("original")).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let mut headers = HeaderMap::new();
    let cookie = first.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
    headers.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
    sqlx::query("DROP TABLE faction_create_cooldowns").execute(&state.pool).await.unwrap();
    let me = get_me(ConnectInfo(addr), State(state.clone()), headers.clone()).await;
    assert_eq!(me.status(), StatusCode::SERVICE_UNAVAILABLE);
    let signup = register(axum::http::Uri::default(), ConnectInfo(addr), State(state.clone()),
        headers.clone(), credentials("another")).await;
    let signin = login(ConnectInfo(addr), State(state.clone()), headers.clone(), credentials("original")).await;
    for response in [signup, signin] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users").fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions").fetch_one(&state.pool).await.unwrap(), 1);
    assert!(state.try_verify_active_user_session_readonly(&extract_token(&headers).unwrap()).await.unwrap().is_some());
}

#[test]
fn login_verification_settles_limits_after_request_drop() {
    use crate::auth::{LoginLockout, RateLimiter};
    use std::time::Duration;
    use tokio::sync::Semaphore;

    async fn cancel_after_dispatch(
        request: impl std::future::Future<Output = Response>,
        slots: &Semaphore,
    ) {
        let available = slots.available_permits();
        tokio::pin!(request);
        tokio::time::timeout(Duration::from_secs(5), std::future::poll_fn(|cx| {
            assert!(request.as_mut().poll(cx).is_pending());
            if slots.available_permits() < available {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })).await.unwrap();
    }

    // 照合タスクをキューで待たせ、HTTP 側が先に破棄される順序を固定する。
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build().unwrap().block_on(async {
            let pool = init_memory_db().await.unwrap();
            insert_test_user(&pool, "player", &crate::auth::generate_session_token()).await;
            let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
            let mut st = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
            st.argon2_semaphore = Arc::new(Semaphore::new(2));
            st.admin_argon2_semaphore = Arc::new(Semaphore::new(1));
            st.login_account_limiter = RateLimiter::with_burst(1.0, 0.0);
            st.login_username_limiter = RateLimiter::with_burst(1.0, 0.0);
            st.admin_global_login_limiter = RateLimiter::with_burst(1.0, 0.0);
            st.admin_lockout = LoginLockout::new(1, Duration::from_secs(60));
            let state = Arc::new(st);
            let addr: SocketAddr = "192.0.2.10:12345".parse().unwrap();
            let (release, wait) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(15)));

            for name in ["absent", "player"] {
                let request = login(ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
                    Json(AuthPayload {
                        username: name.into(), password: String::new(),
                        invite_code: None, turnstile_token: None,
                    }));
                cancel_after_dispatch(request, &state.argon2_semaphore).await;
            }
            let request = admin_login(ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
                Json(AdminLoginPayload { id: state.config.admin_id.clone(), password: String::new() }));
            cancel_after_dispatch(request, &state.admin_argon2_semaphore).await;

            release.send(()).unwrap();
            blocker.await.unwrap().unwrap();
            // すべての照合が終わり実行枠が返却されてから集計を確認する。
            let _users = tokio::time::timeout(Duration::from_secs(10), state.argon2_semaphore.acquire_many(2))
                .await.unwrap().unwrap();
            let _admin = tokio::time::timeout(Duration::from_secs(10), state.admin_argon2_semaphore.acquire())
                .await.unwrap().unwrap();
            for name in ["absent", "player"] {
                assert!(!state.login_account_limiter.has_token(&format!("192.0.2.10|{name}")));
                assert!(!state.login_username_limiter.has_token(name));
            }
            assert!(!state.admin_global_login_limiter.has_token("admin_global"));
            assert!(state.admin_lockout.is_locked("192.0.2.10"));
        });
}

#[tokio::test]
async fn detached_password_computation_retains_permit_until_done() {
    let slots = Arc::new(tokio::sync::Semaphore::new(1));
    let permit = slots.clone().acquire_owned().await.unwrap();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (finish, wait) = std::sync::mpsc::channel();
    let task = crate::api::spawn_argon2(permit, move || {
        started.send(()).unwrap();
        wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    });
    ready.await.unwrap();
    drop(task);
    assert!(slots.try_acquire().is_err());
    finish.send(()).unwrap();
    let _returned = tokio::time::timeout(std::time::Duration::from_secs(5), slots.acquire())
        .await.unwrap().unwrap();
}

#[tokio::test]
async fn push_status_requires_matching_session_and_keys_without_changing_subscription() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use p256::elliptic_curve::sec1::ToEncodedPoint;

    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    state.init_vapid_keys().await.unwrap();
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let owner = crate::auth::generate_session_token();
    let other = crate::auth::generate_session_token();
    let uid = insert_test_user(&state.pool, "push_status", &owner).await;
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at) SELECT ?, user_id, expires_at_unix, created_at FROM sessions WHERE token = ?")
        .bind(hash_session_token(&other)).bind(hash_session_token(&owner))
        .execute(&state.pool).await.unwrap();
    let key = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
    let sub = || PushSubscribePayload {
        endpoint: "https://fcm.googleapis.com/fcm/send/status".into(),
        p256dh: URL_SAFE_NO_PAD.encode(key.public_key().to_encoded_point(false).as_bytes()),
        auth: URL_SAFE_NO_PAD.encode([1u8; 16]),
    };
    let payload = || PushStatusPayload {
        subscription: sub(),
        application_server_key: state.vapid_public_key_b64().unwrap(),
    };
    let check = |headers, body| push_subscription_status(
        ConnectInfo(addr), State(state.clone()), headers, Json(body),
    );
    async fn active(response: Response) -> bool {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 64).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["active"].as_bool().unwrap()
    }
    assert!(!active(check(logout_headers(&owner), payload()).await).await);
    let saved = subscribe_push(ConnectInfo(addr), State(state.clone()), logout_headers(&owner), Json(sub())).await;
    assert_eq!(saved.status(), StatusCode::OK);
    let row = || sqlx::query_as::<_, (i64, i64, String, String, String, String)>(
        "SELECT id, user_id, session_token, p256dh, auth, updated_at FROM push_subscriptions",
    ).fetch_one(&state.pool);
    let before = row().await.unwrap();
    assert_eq!(before.1, uid);
    assert!(active(check(logout_headers(&owner), payload()).await).await);
    assert!(!active(check(logout_headers(&other), payload()).await).await);
    let mut wrong = payload();
    wrong.subscription.auth = URL_SAFE_NO_PAD.encode([2u8; 16]);
    assert!(!active(check(logout_headers(&owner), wrong).await).await);
    let mut rotated = payload();
    rotated.application_server_key.clear();
    assert!(!active(check(logout_headers(&owner), rotated).await).await);
    assert_eq!(check(auth_headers(&owner), payload()).await.status(), StatusCode::CONFLICT);
    assert!(before == row().await.unwrap());
    sqlx::query("UPDATE push_subscriptions SET session_token = NULL").execute(&state.pool).await.unwrap();
    assert!(!active(check(logout_headers(&owner), payload()).await).await);
}

#[tokio::test]
async fn login_serializes_with_client_meta_flush_and_preserves_newer_pending_meta() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_login_meta_race_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let db_path = temp_dir.join("test.db");
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let hash = crate::auth::hash_password("password123").unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'meta_login_u', ?, 10, 0, ?)",
    )
    .bind(&hash)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let cur_sid = state.current_season_id();
    let cur_mgen = state.map_generation.load(Ordering::Acquire);
    // 古い保留値がある状態でログインし、定期保存と交差してもログイン値で上書きされ、さらに並行到着した新しい保留値が保護されることを確認
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.10".to_string(),
        Some("OldWS/1.0".to_string()),
    );

    // 1) client_meta_flush_lock を保持中は login のDB更新が待機すること（排他順序の一致）
    let held_flush_lock = state.client_meta_flush_lock.write().await;
    let st_login = state.clone();
    let login_task = tokio::spawn(async move {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static("LoginBrowser/2.0"));
        let addr: SocketAddr = "203.0.113.20:44321".parse().unwrap();
        login(
            ConnectInfo(addr),
            State(st_login),
            headers,
            Json(AuthPayload {
                username: "meta_login_u".to_string(),
                password: "password123".to_string(),
                invite_code: None,
                turnstile_token: None,
            }),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !login_task.is_finished(),
        "client_meta_flush_lock 保持中はログインの最終接続情報更新が待機すべきです"
    );
    drop(held_flush_lock);
    let resp = login_task.await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 古い保留値はクリアされ、直後に定期保存を走らせてもログイン時の IP/UA が旧値で上書きされないこと
    assert!(state.pending_client_meta.get(&1).is_none());
    state.flush_pending_client_meta().await.unwrap();
    let (ip, ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ip.as_deref(), Some("203.0.113.20"));
    assert_eq!(ua.as_deref(), Some("LoginBrowser/2.0"));

    // 2) ログイン TX 実行中に並行して新しい保留値が到着した場合（同値であっても更新番号が進む）、条件付き削除で新しい保留値が残ること
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.30".to_string(),
        Some("BeforeLogin/1.0".to_string()),
    );
    // BEGIN IMMEDIATE を一時保持して login が snap_pending 取得後に TX 開始待ちになる瞬間を作る
    let blocker_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let st_login2 = state.clone();
    let login_task2 = tokio::spawn(async move {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static("LoginBrowser/3.0"));
        let addr: SocketAddr = "203.0.113.21:44322".parse().unwrap();
        login(
            ConnectInfo(addr),
            State(st_login2),
            headers,
            Json(AuthPayload {
                username: "meta_login_u".to_string(),
                password: "password123".to_string(),
                invite_code: None,
                turnstile_token: None,
            }),
        )
        .await
    });
    // Argon2id 検証完了後に login が client_meta_flush_lock を取得して begin_immediate 待ちになるまで待機
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut locked = false;
    while tokio::time::Instant::now() < deadline {
        if state.client_meta_flush_lock.try_write().is_err() {
            locked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(locked, "login が client_meta_flush_lock を取得して待機状態に入るべきです");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    // ログイン前と全く同じ IP / UA 値で新しい WS 接続記録が並行到着しても、更新番号で保護されること
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.30".to_string(),
        Some("BeforeLogin/1.0".to_string()),
    );
    blocker_tx.rollback().await.unwrap();
    let resp2 = login_task2.await.unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);

    // 同値であっても新しく到着した保留値が誤削除されずに残っていること
    let remaining = state
        .pending_client_meta
        .get(&1)
        .expect("同値であっても並行到着した新しい保留値は保護されるべきです");
    assert_eq!(remaining.ip.as_deref(), Some("198.51.100.30"));
    assert_eq!(remaining.user_agent.as_deref(), Some("BeforeLogin/1.0"));
    drop(remaining);
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn authenticate_user_with_rate_limit_separates_401_429_and_503() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    let uid = insert_test_user(&state.pool, "auth_503_u", "valid_tok").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. セッション欠落・無効トークンは 401
    let missing = authenticate_user_with_rate_limit(&state, addr, &HeaderMap::new()).await;
    assert_eq!(missing.unwrap_err().status(), StatusCode::UNAUTHORIZED);
    let invalid = authenticate_user_with_rate_limit(&state, addr, &auth_headers("missing_tok")).await;
    assert_eq!(invalid.unwrap_err().status(), StatusCode::UNAUTHORIZED);

    // 2. 有効セッションでアカウント単位レート制限超過時は 429
    for _ in 0..30 {
        let _ = state.account_limiter.check_and_consume(&uid.to_string());
    }
    let rate_limited = authenticate_user_with_rate_limit(
        &state,
        "127.0.0.2:12345".parse().unwrap(),
        &auth_headers("valid_tok"),
    )
    .await;
    assert_eq!(rate_limited.unwrap_err().status(), StatusCode::TOO_MANY_REQUESTS);

    // 3. DB 障害によるセッション照会失敗は 401/429 ではなく 503
    state.invalidate_all_user_sessions();
    state.pool.close().await;
    let db_err = authenticate_user_with_rate_limit(
        &state,
        "127.0.0.3:12345".parse().unwrap(),
        &auth_headers("valid_tok"),
    )
    .await;
    assert_eq!(db_err.unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn login_refunds_rate_limits_before_verify_and_returns_503_on_known_ip_db_error() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.10:12345".parse().unwrap();

    // 1. check_rate_limit (ip_limiter) で 429 になった場合、直前に予約した login_limiter が返却されること
    while state.login_limiter.check_and_consume("127.0.0.10") {}
    state.login_limiter.refund("127.0.0.10"); // 残り1枠
    while state.ip_limiter.check_and_consume("127.0.0.10") {}
    let resp_ip_429 = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "refund_u".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(resp_ip_429.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        state.login_limiter.check_and_consume("127.0.0.10"),
        "照合前の ip_limiter 429 で login_limiter の仮予約が返却されるべき"
    );

    // 2. login_username_limiter 枯渇後の既知 IP 確認で DB 障害が起きた場合、429 ではなく 503 を返し仮予約を返却すること
    let addr2: SocketAddr = "127.0.0.11:12345".parse().unwrap();
    while state.login_limiter.check_and_consume("127.0.0.11") {}
    state.login_limiter.refund("127.0.0.11"); // 残り1枠
    while state
        .login_account_limiter
        .check_and_consume("127.0.0.11|db_err_user")
    {}
    state
        .login_account_limiter
        .refund("127.0.0.11|db_err_user"); // 残り1枠
    while state.login_username_limiter.check_and_consume("db_err_user") {}
    state.pool.close().await;

    let resp_503 = login(
        ConnectInfo(addr2),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "db_err_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(
        resp_503.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "既知IP確認のDB障害を429に変換せず503を返すべき"
    );
    assert!(
        state.login_limiter.check_and_consume("127.0.0.11"),
        "DB障害時に login_limiter の仮予約が返却されるべき"
    );
    assert!(
        state
            .login_account_limiter
            .check_and_consume("127.0.0.11|db_err_user"),
        "DB障害時に login_account_limiter の仮予約が返却されるべき"
    );
}

#[tokio::test]
async fn login_ignores_stale_generation_pending_ua_and_preserves_current_generation_ch_details() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();

    // 現行の map_generation を 1 にしてユーザーを登録する
    state
        .map_generation
        .store(1, std::sync::atomic::Ordering::Release);
    let base_ua = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/120.0.0.0 Mobile Safari/537.36";
    let mut reg_headers = HeaderMap::new();
    reg_headers.insert(header::HOST, "example.com".parse().unwrap());
    reg_headers.insert(header::USER_AGENT, base_ua.parse().unwrap());
    let reg_resp = register(
        axum::http::Uri::from_static("/api/auth/register"),
        ConnectInfo(addr),
        State(state.clone()),
        reg_headers,
        Json(AuthPayload {
            username: "ch_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'ch_user'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 1. 旧世代 (map_generation=0) の同一 uid の保留UAが残っていても、現行世代の再ログインには混ぜない
    state.pending_client_meta.insert(
        uid,
        crate::state::PendingClientMeta {
            season_id: 1,
            map_generation: 0,
            ip: None,
            ip_seq: 0,
            user_agent: Some(format!("{base_ua} [CH: Android 13; OldDevice]")),
            ua_seq: 1,
        },
    );
    let mut login_headers = HeaderMap::new();
    login_headers.insert(header::USER_AGENT, base_ua.parse().unwrap());
    let resp1 = login(
        ConnectInfo(addr),
        State(state.clone()),
        login_headers.clone(),
        Json(AuthPayload {
            username: "ch_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let saved_ua_1: Option<String> =
        sqlx::query_scalar("SELECT last_user_agent FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(
        saved_ua_1.as_deref(),
        Some(base_ua),
        "旧世代の保留UAは現行世代の再ログインへ混入させてはいけない"
    );

    // 2. 現行世代 (map_generation=1) の保留UAにAndroid CH詳細がある場合、
    //    Client Hintsなしの同一ベースUAで再ログインしても端末詳細を保持し、DBへ反映する
    let current_ch_ua = format!("{base_ua} [CH: Android 14; Pixel 8]");
    state.pending_client_meta.insert(
        uid,
        crate::state::PendingClientMeta {
            season_id: 1,
            map_generation: 1,
            ip: None,
            ip_seq: 0,
            user_agent: Some(current_ch_ua.clone()),
            ua_seq: 2,
        },
    );
    let resp2 = login(
        ConnectInfo(addr),
        State(state.clone()),
        login_headers.clone(),
        Json(AuthPayload {
            username: "ch_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let saved_ua_2: Option<String> =
        sqlx::query_scalar("SELECT last_user_agent FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(saved_ua_2.as_deref(), Some(current_ch_ua.as_str()));
    assert!(
        state.pending_client_meta.get(&uid).is_none(),
        "一致した ua_seq の保留UAは処理済みとしてクリアされるべき"
    );

    // 3. DB保存済みの状態から再びClient Hintsなしの同一ベースUAで再ログインしても端末詳細が消えない
    let resp3 = login(
        ConnectInfo(addr),
        State(state.clone()),
        login_headers,
        Json(AuthPayload {
            username: "ch_user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let saved_ua_3: Option<String> =
        sqlx::query_scalar("SELECT last_user_agent FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(saved_ua_3.as_deref(), Some(current_ch_ua.as_str()));
}

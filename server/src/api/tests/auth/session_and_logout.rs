use super::*;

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

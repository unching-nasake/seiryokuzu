use super::*;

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
                if matches!(tok, "invalid-input-secret" | "missing-input-secret") {
                    Json(serde_json::json!({"success": false, "error-codes": [tok]})).into_response()
                } else if tok == "internal" {
                    Json(serde_json::json!({"success": false, "error-codes": ["internal-error"]})).into_response()
                } else if tok == "recovered" {
                    Json(serde_json::json!({"success": true})).into_response()
                } else if tok == "upstream-down" {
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

    for token in ["internal", "invalid-input-secret", "missing-input-secret", "invalid-input-secret", "recovered"] {
        let response = register(
            axum::http::Uri::default(), ConnectInfo(addr_refund), State(Arc::clone(&state)),
            HeaderMap::new(),
            Json(AuthPayload {
                username: "ts_recovered".into(), password: "password123".into(),
                invite_code: None, turnstile_token: Some(token.into()),
            }),
        ).await;
        assert_eq!(response.status(), if token == "recovered" {
            StatusCode::CREATED
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        });
    }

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

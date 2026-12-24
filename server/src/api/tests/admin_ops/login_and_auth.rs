use super::*;

#[tokio::test]
async fn admin_auth_distinguishes_invalid_credentials_from_unavailable_storage() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let headers = auth_headers("unknown");
    let me = || admin_me(ConnectInfo(addr), State(state.clone()), headers.clone());
    assert_eq!(me().await.status(), StatusCode::UNAUTHORIZED);
    state.cache_admin_session("unknown".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    assert_eq!(me().await.status(), StatusCode::OK);
    sqlx::query("ALTER TABLE admin_sessions RENAME TO unavailable").execute(&state.pool).await.unwrap();
    for response in [
        me().await,
        admin_access_stats(ConnectInfo(addr), State(state.clone()), headers.clone()).await,
        admin_online_stream(ConnectInfo(addr), State(state.clone()), headers).await,
    ] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json["error"].is_string());
        assert_eq!(json.as_object().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn trusted_admin_ip_refresh_at_capacity_preserves_other_logins() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    let oldest = "192.0.2.10";
    let earlier = std::time::Instant::now() - std::time::Duration::from_secs(1);
    state.admin_trusted_ips.write().insert(oldest.into(), earlier);
    for n in 1..admin::MAX_TRUSTED_ADMIN_IPS {
        admin::record_trusted_admin_ip(&state, format!("10.0.{}.{}", n / 256, n % 256));
    }

    // 既存 IP の再ログインでは、他の有効な記録を追い出さない。
    admin::record_trusted_admin_ip(&state, "10.0.0.1".into());
    assert!(admin::is_trusted_admin_login_ip(&state, oldest));
    assert_eq!(state.admin_trusted_ips.read().len(), admin::MAX_TRUSTED_ADMIN_IPS);

    // 新規 IP の追加時だけ最古の記録を入れ替える。
    admin::record_trusted_admin_ip(&state, "192.0.2.11".into());
    assert!(!admin::is_trusted_admin_login_ip(&state, oldest));
    assert!(admin::is_trusted_admin_login_ip(&state, "192.0.2.11"));
    assert_eq!(state.admin_trusted_ips.read().len(), admin::MAX_TRUSTED_ADMIN_IPS);

    // 異なる接続元の初回ログインが重なっても上限を維持する。
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for host in 20..28 {
            let start = &start;
            let state = &state;
            scope.spawn(move || {
                start.wait();
                admin::record_trusted_admin_ip(state, format!("192.0.2.{host}"));
            });
        }
    });
    assert_eq!(state.admin_trusted_ips.read().len(), admin::MAX_TRUSTED_ADMIN_IPS);
}

#[tokio::test]
async fn admin_login_global_limiter_consumes_only_on_failure_and_allows_trusted_admin_ip() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut st = AppState::new(test_config(), pool, board, params, 1);
    st.admin_password_hash = Some(hash_password("AdminSecret123!").unwrap());
    // Argon2 の処理時間にかかわらず、初期枠の消費と成功時の返却だけを検証する。
    st.admin_global_login_limiter.disable_refill_for_test();
    let state = Arc::new(st);
    let admin_id = state.config.admin_id.clone();

    let trusted_admin_addr: SocketAddr = "203.0.113.10:12345".parse().unwrap();
    // 1) 管理者 IP が一度正規ログインすると信頼 IP として記録され、グローバルバケットも消費しない
    let ok_resp = admin_login(
        ConnectInfo(trusted_admin_addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: admin_id.clone(),
            password: "AdminSecret123!".into(),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert!(admin::is_trusted_admin_login_ip(&state, "203.0.113.10"));

    // 2) 複数の未知外部 IP から誤パスワードを連打してグローバル制限 (burst=15) を枯渇させる
    for i in 1..=16u8 {
        let attacker_addr: SocketAddr = format!("198.51.100.{i}:12345").parse().unwrap();
        let resp = admin_login(
            ConnectInfo(attacker_addr),
            State(state.clone()),
            HeaderMap::new(),
            Json(AdminLoginPayload {
                id: admin_id.clone(),
                password: "wrong_password".into(),
            }),
        )
        .await;
        if i <= 15 {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        }
    }
    assert!(!state.admin_global_login_limiter.has_token("admin_global"));

    // 3) グローバル枯渇後も、別の未知外部 IP からは遮断され続ける
    let unknown_addr: SocketAddr = "192.0.2.99:12345".parse().unwrap();
    let blocked_resp = admin_login(
        ConnectInfo(unknown_addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: admin_id.clone(),
            password: "AdminSecret123!".into(),
        }),
    )
    .await;
    assert_eq!(blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    // グローバル制限で拒否されたIPの5回分は残る。
    for _ in 0..5 {
        assert!(state.admin_login_limiter.check_and_consume("192.0.2.99"));
    }

    // 4) 一方、既知管理者 IP とループバックからは正規パスワードで引き続きログインできる
    let trusted_retry = admin_login(
        ConnectInfo(trusted_admin_addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: admin_id.clone(),
            password: "AdminSecret123!".into(),
        }),
    )
    .await;
    assert_eq!(trusted_retry.status(), StatusCode::OK);

    let loopback_addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let loopback_login = admin_login(
        ConnectInfo(loopback_addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: admin_id,
            password: "AdminSecret123!".into(),
        }),
    )
    .await;
    assert_eq!(loopback_login.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_login_proxy_fallback_does_not_trust_loopback_or_consume_proxy_ip_lockout() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut cfg = test_config();
    cfg.trust_proxy = true;
    cfg.trusted_proxies = crate::config::default_loopback_proxies();
    let admin_id = cfg.admin_id.clone();
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));

    // 1) グローバル制限を事前に枯渇させる
    for _ in 0..20 {
        let _ = state.admin_global_login_limiter.check_and_consume("admin_global");
    }
    assert!(!state.admin_global_login_limiter.has_token("admin_global"));

    // 2) 信頼プロキシ(127.0.0.1)経由だが XFF/X-Real-IP が欠落しフォールバックした場合は
    //    127.0.0.1 の信頼扱いを適用せずグローバル制限(429)で拒否する
    let loopback_proxy: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let fallback_resp = admin_login(
        ConnectInfo(loopback_proxy),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: admin_id.clone(),
            password: "admin".into(),
        }),
    )
    .await;
    assert_eq!(fallback_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    // 3) 転送されたループバックも自動では信頼しない
    let mut real_ip_headers = HeaderMap::new();
    real_ip_headers.insert("x-real-ip", HeaderValue::from_static("127.0.0.1"));
    let forwarded = admin_login(
        ConnectInfo(loopback_proxy),
        State(state.clone()),
        real_ip_headers,
        Json(AdminLoginPayload {
            id: admin_id,
            password: "admin".into(),
        }),
    )
    .await;
    assert_eq!(forwarded.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn admin_login_enforces_lockout_and_session_limit_of_5() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr_fail: SocketAddr = "127.0.0.10:12351".parse().unwrap();

    // 5 回失敗後はロックアウトで 429 になること
    for _ in 0..5 {
        let resp = admin_login(
            ConnectInfo(addr_fail),
            State(state.clone()),
            HeaderMap::new(),
            Json(AdminLoginPayload {
                id: "admin".into(),
                password: "wrong-password".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let locked = admin_login(
        ConnectInfo(addr_fail),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: "admin".into(),
            password: "admin".into(),
        }),
    )
    .await;
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);

    // 別 IP 群で 6 回ログイン成功すると管理者セッションは最大 5 件に保たれ最古が失効すること
    let mut tokens: Vec<String> = Vec::new();
    for i in 0..6u8 {
        let addr_ok = SocketAddr::from(([127, 0, 0, 20 + i], 12351));
        let resp = admin_login(
            ConnectInfo(addr_ok),
            State(state.clone()),
            HeaderMap::new(),
            Json(AdminLoginPayload {
                id: "admin".into(),
                password: "admin".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let set_cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        let tok = set_cookie
            .strip_prefix("seiryokuzu_admin_session=")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        tokens.push(tok);
    }
    assert!(
        state.resolve_active_admin_session(&tokens[0]).await.unwrap().is_none(),
        "6回目ログイン後は最古の管理者セッションが失効するべきです"
    );
    assert!(
        state.resolve_active_admin_session(&tokens[5]).await.unwrap().is_some(),
        "最新の管理者セッションは有効であるべきです"
    );
}

#[tokio::test]
async fn admin_login_succeeds_even_when_public_argon2_semaphore_is_exhausted() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut st = AppState::new(test_config(), pool, board, params, 1);
    st.admin_password_hash = Some(hash_password("AdminSecret123!").unwrap());
    let state = Arc::new(st);

    let _public_permits = state
        .argon2_semaphore
        .acquire_many(crate::state::MAX_CONCURRENT_ARGON2 as u32)
        .await
        .unwrap();

    let admin_addr: SocketAddr = "127.0.0.1:12370".parse().unwrap();
    let resp = admin_login(
        ConnectInfo(admin_addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Json(AdminLoginPayload {
            id: state.config.admin_id.clone(),
            password: "AdminSecret123!".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_mutations_reject_mismatched_session_header_and_lock_wait_revoked_session() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let uid = insert_test_user(&state.pool, "sess_guard_user", "tok_sgu").await;
    state
        .cache_admin_session("adm_sess_a".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;

    // 1) X-Admin-Session-Id が別セッション ID の場合は 409 で拒否され変更されないこと
    let mut wrong_session_headers = HeaderMap::new();
    wrong_session_headers.insert("x-admin-token", HeaderValue::from_static("adm_sess_a"));
    wrong_session_headers.insert("x-admin-session-id", HeaderValue::from_static("different-session-id"));

    let mismatch_resp = admin_update_game_title(
        ConnectInfo(addr),
        State(state.clone()),
        wrong_session_headers,
        Json(AdminUpdateGameTitlePayload {
            game_title: "変更されてはいけないタイトル".into(),
            expected_game_title: None,
        }),
    )
    .await;
    assert_eq!(mismatch_resp.status(), StatusCode::CONFLICT);
    let mismatch_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(mismatch_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(mismatch_json["code"], "admin_session_changed");
    assert_ne!(*state.game_title.read(), "変更されてはいけないタイトル");

    // 2) ロック待ちの間に管理セッションが失効した場合、ロック取得後の確定境界で 401 となり変更・削除されないこと
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_sess_a"));
    let del_payload = delete_user_payload(&state, uid).await;

    let auth_before = state.admin_auth_resolved_count.load(Ordering::Acquire);
    let lock_before = state.admin_lock_wait_count.load(Ordering::Acquire);
    let held_guard = state.action_mutex.lock().await;
    let st_title = Arc::clone(&state);
    let hdr_title = adm_headers.clone();
    let title_task = tokio::spawn(async move {
        admin_update_game_title(
            ConnectInfo(addr),
            State(st_title),
            hdr_title,
            Json(AdminUpdateGameTitlePayload {
                game_title: "失効後タイトル".into(),
                expected_game_title: None,
            }),
        )
        .await
    });
    let st_del = Arc::clone(&state);
    let del_task = tokio::spawn(async move {
        admin_delete_user(
            ConnectInfo(addr),
            State(st_del),
            adm_headers,
            Path(uid),
            del_payload,
        )
        .await
    });

    // 両タスクの初期認証完了と action_mutex 取得試行を決定的に観測してからセッションを失効させる
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.wait_for_admin_auth_resolved(auth_before + 2),
    )
    .await
    .expect("両タスクの初期認証完了を観測できませんでした");
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.wait_for_admin_lock_waits(lock_before + 2),
    )
    .await
    .expect("両タスクの action_mutex 待ち到達を観測できませんでした");
    // セッションを DB から失効させてからロック解放
    let tok_hash = hash_session_token("adm_sess_a");
    sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
        .bind(&tok_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    state.invalidate_admin_session(&tok_hash);
    drop(held_guard);

    let title_resp = title_task.await.unwrap();
    let del_resp = del_task.await.unwrap();
    assert_eq!(title_resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(del_resp.status(), StatusCode::UNAUTHORIZED);

    // タイトルもユーザーも変更・削除されていないこと
    assert_ne!(*state.game_title.read(), "失効後タイトル");
    let remain_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(remain_cnt, 1);
}

#[tokio::test]
async fn admin_ops_reauthorize_after_lock_without_mutating_state() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let exp = Utc::now().timestamp() + 3600;
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(hash_session_token("adm_ops_tok"))
        .bind(crate::db::now_rfc3339())
        .bind(exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session("adm_ops_tok".into(), "admin".into(), exp).await;

    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_ops_tok"));
    headers.insert(
        "x-admin-session-id",
        HeaderValue::from_str(&admin::admin_session_id("adm_ops_tok")).unwrap(),
    );

    let before_gen = state.map_generation.load(Ordering::Acquire);
    let before_seed = state.current_map_params().seed;
    let before_phase_ov = state.current_phase_override();
    let before_tl_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let before_tick_offset = *state.manual_tick_offset.read();

    let held_guard = state.action_mutex.lock().await;

    let st_regen = Arc::clone(&state);
    let hdr_regen = headers.clone();
    let next_params = MapGenParams::default_with_seed(999);
    let regen_task = tokio::spawn(async move {
        admin_regenerate_map(
            ConnectInfo(addr),
            State(st_regen.clone()),
            hdr_regen,
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(st_regen.current_entity_generation().await.unwrap()),
                width: next_params.width,
                height: next_params.height,
                land_ratio_pct: next_params.land_ratio_pct,
                continent_ratio_pct: next_params.continent_ratio_pct,
                max_island_count: next_params.max_island_count,
                max_lake_count: next_params.max_lake_count,
                max_lake_area_pct: next_params.max_lake_area_pct,
                seed: Some(next_params.seed),
                require_empty_users: false,
            }),
        )
        .await
    });

    let st_phase = Arc::clone(&state);
    let hdr_phase = headers.clone();
    let phase_task = tokio::spawn(async move {
        admin_set_phase(
            ConnectInfo(addr),
            State(st_phase),
            hdr_phase,
            Json(DevPhasePayload {
                entity_generation: None,
                phase: "frozen".into(),
            }),
        )
        .await
    });

    let st_tick = Arc::clone(&state);
    let mut hdr_tick = headers.clone();
    hdr_tick.insert("x-idempotency-key", HeaderValue::from_static("op-revoked-1"));
    let tick_gen = state.current_entity_generation().await.unwrap();
    let tick_season = state.current_season_id();
    let tick_task = tokio::spawn(async move {
        admin_trigger_tick(
            ConnectInfo(addr),
            State(st_tick),
            hdr_tick,
            Some(Json(AdminTriggerTickPayload {
                lookup_only: false,
                expected_tick_number: None,
                expected_max_ticks: None,
                expected_season_id: tick_season,
                entity_generation: tick_gen,
            })),
        )
        .await
    });

    let st_tl = Arc::clone(&state);
    let hdr_tl = headers.clone();
    let tl_task = tokio::spawn(async move {
        admin_capture_timelapse(ConnectInfo(addr), State(st_tl), hdr_tl).await
    });

    // 4つの操作すべてが初期認証を通過し action_mutex 待ちに到達するまで待機
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        state.wait_for_admin_lock_waits(4),
    )
    .await
    .expect("管理者操作タスクがロック待ちに到達しませんでした");

    // DB とキャッシュからセッションを失効させてからロック解放
    let tok_hash = hash_session_token("adm_ops_tok");
    sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
        .bind(&tok_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    state.invalidate_admin_session(&tok_hash);
    drop(held_guard);

    assert_eq!(regen_task.await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(phase_task.await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(tick_task.await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(tl_task.await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // いずれの状態も変更されていないこと（クールダウンも復元されていること）
    assert_eq!(state.map_generation.load(Ordering::Acquire), before_gen);
    assert_eq!(state.current_map_params().seed, before_seed);
    assert_eq!(state.current_phase_override(), before_phase_ov);
    assert_eq!(*state.manual_tick_offset.read(), before_tick_offset);
    let after_tl_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(after_tl_cnt, before_tl_cnt);
    assert!(
        state.timelapse_manual_cooldown.lock().is_none(),
        "再認可失敗時は手動撮影クールダウンが復元される必要があります"
    );
}

async fn manual_tick_admin_fixture() -> (Arc<AppState>, SocketAddr, HeaderMap) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(42);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12399".parse().unwrap();

    // 管理者セッション登録
    let now_str = Utc::now().to_rfc3339();
    let exp_unix = Utc::now().timestamp() + 3600;
    let tok_hash = hash_session_token("adm_guard_tok");
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)",
    )
    .bind(&tok_hash)
    .bind(&now_str)
    .bind(exp_unix)
    .execute(&state.pool)
    .await
    .unwrap();
    state
        .cache_admin_session("adm_guard_tok".into(), "admin".into(), exp_unix)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_guard_tok"));

    (state, addr, adm_headers)
}

#[tokio::test]
async fn manual_tick_rejects_corrupt_history_without_advancing_or_overwriting() {
    let (state, addr, headers) = manual_tick_admin_fixture().await;
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, created_at)
                 VALUES (1, 'tick-user', 'h', 0, ?)")
        .bind(Utc::now().to_rfc3339())
        .execute(&state.pool).await.unwrap();
    let generation = state.current_entity_generation().await.unwrap();
    let tick = |id: &'static str, lookup_only| {
        let mut headers = headers.clone();
        headers.insert("x-idempotency-key", HeaderValue::from_static(id));
        admin_trigger_tick(
            ConnectInfo(addr), State(state.clone()), headers,
            Some(Json(AdminTriggerTickPayload {
                lookup_only,
                expected_tick_number: None,
                expected_max_ticks: None,
                expected_season_id: 1,
                entity_generation: generation.clone(),
            })),
        )
    };
    assert_eq!(tick("first", false).await.status(), StatusCode::OK);
    let snapshot = || sqlx::query_as::<_, (String, i64, String)>(
        "SELECT (SELECT value FROM game_settings WHERE key = 'manual_tick_offset'),
                ap, (SELECT value FROM game_settings WHERE key = 'manual_tick_idempotency')
         FROM users WHERE id = 1",
    );
    let (offset, ap, valid) = snapshot().fetch_one(&state.pool).await.unwrap();
    let before = state.current_tick_number();
    let mut entries: Vec<serde_json::Value> = serde_json::from_str(&valid).unwrap();
    entries.push(serde_json::json!({"op_id": "broken"}));
    let corrupt = serde_json::to_string_pretty(&entries).unwrap();
    let replace_history = |value: String| sqlx::query(
        "UPDATE game_settings SET value = ? WHERE key = 'manual_tick_idempotency'",
    ).bind(value);
    replace_history(corrupt.clone()).execute(&state.pool).await.unwrap();
    let expected = (offset, ap, corrupt);
    for (id, lookup) in [("first", true), ("first", false), ("second", false)] {
        assert_eq!(tick(id, lookup).await.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(state.current_tick_number(), before);
        assert_eq!(snapshot().fetch_one(&state.pool).await.unwrap(), expected);
    }
    replace_history(valid.clone()).execute(&state.pool).await.unwrap();
    // 事前照合後に履歴が壊れた場合も、確定 TX 全体がロールバックされる。
    sqlx::query("CREATE TRIGGER break_tick_history AFTER UPDATE ON game_settings
                 WHEN NEW.key = 'manual_tick_offset' BEGIN
                 UPDATE game_settings SET value = '[' WHERE key = 'manual_tick_idempotency';
                 END")
        .execute(&state.pool).await.unwrap();
    assert_eq!(tick("second", false).await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(tick("first", false).await.status(), StatusCode::OK);
    assert_eq!(snapshot().fetch_one(&state.pool).await.unwrap(), (expected.0, ap, valid));
    assert_eq!(state.current_tick_number(), before);
}

#[tokio::test]
async fn admin_tick_and_rename_reject_stale_board_generation_and_scope_idempotency() {
    let (state, addr, adm_headers) = manual_tick_admin_fixture().await;
    let now_str = Utc::now().to_rfc3339();
    // admin_me から初期の season_id と entity_generation を取得
    let me_res = admin_me(ConnectInfo(addr), State(state.clone()), adm_headers.clone()).await;
    assert_eq!(me_res.status(), StatusCode::OK);
    let me_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(me_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let old_season_id = me_json["season_id"].as_i64().unwrap();
    let old_entity_gen = me_json["entity_generation"].as_str().unwrap().to_string();
    assert!(!old_entity_gen.is_empty());

    // 勢力を作成
    let fid = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (?, '旧国A', 1, 1, ?)",
    )
    .bind(old_season_id)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    // 1) 同一盤面での手動Tickは成功し、同一操作IDでの再試行は重複実行されず同一結果を返す
    let mut tick_hdrs = adm_headers.clone();
    tick_hdrs.insert("x-idempotency-key", HeaderValue::from_static("mtick-same-board"));
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    let t1 = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        tick_hdrs.clone(),
        Some(Json(AdminTriggerTickPayload {
            lookup_only: false,
            expected_tick_number: Some(state.current_tick_number()),
            expected_max_ticks: Some(state.current_game_rules().max_ticks),
            expected_season_id: old_season_id,
            entity_generation: old_entity_gen.clone(),
        })),
    )
    .await;
    assert_eq!(t1.status(), StatusCode::OK);
    let t1_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(t1.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let t1_num = t1_json["tick_number"].as_u64().unwrap();
    assert_eq!(t1_json["replayed"], false);

    let t1_retry = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        tick_hdrs.clone(),
        Some(Json(AdminTriggerTickPayload {
            lookup_only: true,
            expected_tick_number: Some(0),
            expected_max_ticks: Some(1),
            expected_season_id: old_season_id,
            entity_generation: old_entity_gen.clone(),
        })),
    )
    .await;
    assert_eq!(t1_retry.status(), StatusCode::OK);
    let t1_retry_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(t1_retry.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(t1_retry_json["tick_number"].as_u64().unwrap(), t1_num);
    assert_eq!(t1_retry_json["replayed"], true);

    // 別の操作IDでは、同じ盤面でも確認後にTickが進んだ場合や上限が変わった場合に実行しない。
    let current_tick = state.current_tick_number();
    let max_ticks = state.current_game_rules().max_ticks;
    // 照合画面から送信後にフェーズが開催中に戻っていても、新規実行にはならない。
    let mut lookup_headers = adm_headers.clone();
    lookup_headers.insert("x-idempotency-key", HeaderValue::from_static("unconfirmed-tick"));
    let missing = admin_trigger_tick(
        ConnectInfo(addr), State(state.clone()), lookup_headers,
        Some(Json(AdminTriggerTickPayload {
            expected_season_id: old_season_id,
            entity_generation: old_entity_gen.clone(),
            expected_tick_number: Some(current_tick),
            expected_max_ticks: Some(max_ticks),
            lookup_only: true,
        })),
    ).await;
    assert_eq!(missing.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_tick_number(), current_tick);
    for (expected_tick, expected_max) in [(current_tick - 1, max_ticks), (current_tick, max_ticks + 1)] {
        let stale = admin_trigger_tick(
            ConnectInfo(addr), State(state.clone()), adm_headers.clone(),
            Some(Json(serde_json::from_value(serde_json::json!({
                "expected_season_id": old_season_id, "entity_generation": old_entity_gen,
                "expected_tick_number": expected_tick, "expected_max_ticks": expected_max,
            })).unwrap())),
        ).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(state.current_tick_number(), current_tick);
    }

    // 2) 勢力改名で旧名称が不一致なら 409 (entity_target_mismatch)
    let bad_name_res = admin_rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(fid),
        Json(AdminRenameFactionPayload {
            name: "改名失敗国".into(),
            expected_season_id: Some(old_season_id),
            entity_generation: old_entity_gen.clone(),
            expected_name: Some("別名".into()),
        }),
    )
    .await;
    assert_eq!(bad_name_res.status(), StatusCode::CONFLICT);
    let bad_name_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(bad_name_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(bad_name_json["code"], "entity_target_mismatch");

    // 3) マップ再生成で永続盤面世代を進める
    state
        .regenerate_map(MapGenParams::default_with_seed(99))
        .await
        .unwrap();
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let new_season_id = state.current_season_id();
    let new_entity_gen = state.current_entity_generation().await.unwrap();
    assert_ne!(new_entity_gen, old_entity_gen);

    // 再生成後の盤面で同じID(1)になりうる新勢力を作成
    let new_fid = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (?, '旧国A', 2, 1, ?)",
    )
    .bind(new_season_id)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    // 4) 旧盤面世代での手動Tickは既実行の操作IDでも 409 で拒否され、新盤面へ作用しない
    let before_offset = *state.manual_tick_offset.read();
    let stale_tick = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        tick_hdrs.clone(),
        Some(Json(AdminTriggerTickPayload {
            lookup_only: false,
            expected_tick_number: None,
            expected_max_ticks: None,
            expected_season_id: old_season_id,
            entity_generation: old_entity_gen.clone(),
        })),
    )
    .await;
    assert_eq!(stale_tick.status(), StatusCode::CONFLICT);
    let stale_tick_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_tick.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_tick_json["code"], "entity_generation_mismatch");
    assert_eq!(*state.manual_tick_offset.read(), before_offset);

    // 5) 新盤面世代で同じ操作IDを送った場合も旧盤面キャッシュを返さず新盤面で新規実行される
    let new_board_tick = admin_trigger_tick(
        ConnectInfo(addr),
        State(state.clone()),
        tick_hdrs,
        Some(Json(AdminTriggerTickPayload {
            lookup_only: false,
            expected_tick_number: None,
            expected_max_ticks: None,
            expected_season_id: new_season_id,
            entity_generation: new_entity_gen.clone(),
        })),
    )
    .await;
    assert_eq!(new_board_tick.status(), StatusCode::OK);
    assert_eq!(*state.manual_tick_offset.read(), before_offset + 1);

    // 6) 旧盤面世代での勢力改名は 409 (entity_generation_mismatch) で拒否される
    let stale_rename = admin_rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(new_fid),
        Json(AdminRenameFactionPayload {
            name: "誤改名国".into(),
            expected_season_id: Some(old_season_id),
            entity_generation: old_entity_gen,
            expected_name: Some("旧国A".into()),
        }),
    )
    .await;
    assert_eq!(stale_rename.status(), StatusCode::CONFLICT);
    let stale_rename_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_rename.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_rename_json["code"], "entity_generation_mismatch");

    // 7) 新盤面世代と正しい旧名称なら改名成功
    let ok_rename = admin_rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(new_fid),
        Json(AdminRenameFactionPayload {
            name: "新盤面改名国".into(),
            expected_season_id: Some(new_season_id),
            entity_generation: new_entity_gen,
            expected_name: Some("旧国A".into()),
        }),
    )
    .await;
    assert_eq!(ok_rename.status(), StatusCode::OK);
    let cur_name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id = ?")
        .bind(new_fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cur_name, "新盤面改名国");
}

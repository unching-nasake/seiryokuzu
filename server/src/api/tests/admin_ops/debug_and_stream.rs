use super::*;

#[tokio::test]
async fn admin_impersonate_blocked_in_prod_and_display_name_sanitized() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut prod_cfg = test_config();
    prod_cfg.dev_mode = false;
    let state = Arc::new(AppState::new(prod_cfg, pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid = insert_test_user(&state.pool, "valid_u", "tok_u").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // dev_mode=false では admin_debug_impersonate が 403 を返すこと
    let imp_resp = admin_debug_impersonate(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminImpersonatePayload { user_id: uid, entity_generation: None, for_bot: false }),
    )
    .await;
    assert_eq!(imp_resp.status(), StatusCode::FORBIDDEN);

    // 制御文字・ゼロ幅文字を含むユーザー名登録や勢力設立が 400 を返すこと
    let reg_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "bad\u{200B}user".into(),
            password: "password123".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::BAD_REQUEST);

    let fac_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_u"),
        Json(CreateFactionPayload { name: "bad\nfac".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(fac_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn admin_debug_impersonate_preserves_old_session_when_target_missing() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let caller_uid = insert_test_user(&state.pool, "caller_u", "tok_caller_keep").await;
    state.cache_user_session(
        "tok_caller_keep".to_string(),
        caller_uid,
        Utc::now().timestamp() + 3600,
    );
    state.cache_admin_session(
        "adm_tok_keep".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;

    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer adm_tok_keep"),
    );
    headers.insert(
        header::COOKIE,
        HeaderValue::from_static("seiryokuzu_session=tok_caller_keep"),
    );

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let resp = admin_debug_impersonate(
        ConnectInfo(addr),
        State(state.clone()),
        headers,
        Json(AdminImpersonatePayload { user_id: 999_999, entity_generation: None, for_bot: false }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        state.resolve_active_user_session("tok_caller_keep").await,
        Some(caller_uid),
        "対象ユーザー不在時に呼び出し元の既存セッションを破棄してはいけません"
    );
}

#[tokio::test]
async fn admin_get_logs_requires_auth_and_returns_all_faction_private_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "aud_u1", "tok_aud_u1").await;
    let u2 = insert_test_user(&state.pool, "aud_u2", "tok_aud_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 未認証時は 401
    let unauth = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: None,
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 勢力1・勢力2それぞれの勢力限定ログと公開ログを挿入
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "aud_u1", 1, "faction", "勢力1の内部権限変更").with_visibility(LOG_VISIBILITY_FACTION),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "aud_u2", 2, "faction", "勢力2の参加申請拒否").with_visibility(LOG_VISIBILITY_FACTION),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "aud_u1", 1, "territory", "(5, 5) の空き地を塗った (-1 AP)"),
    ).await;
    // 別シーズンのログ
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 0, "システム", 0, "system", "シーズン #2 が開始された"),
    ).await;

    let adm_tok = "adm_audit_tok".to_string();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token(&adm_tok))
        .bind(Utc::now().to_rfc3339())
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session(adm_tok.clone(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(header::COOKIE, HeaderValue::from_str(&format!("seiryokuzu_admin_session={}", adm_tok)).unwrap());

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 2) visibility=faction で全勢力の限定ログが取得できる
    let priv_json = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                faction_id: None,
                visibility: Some("faction".into()),
                season_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let priv_summaries: Vec<String> = priv_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(priv_summaries.len(), 2);
    assert!(priv_summaries.iter().any(|s| s == "勢力1の内部権限変更"));
    assert!(priv_summaries.iter().any(|s| s == "勢力2の参加申請拒否"));

    // 3) season_id=0 で全シーズン検索、available_seasons に [2, 1] が含まれる
    let all_seasons_json = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            axum::extract::Query(AdminLogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                faction_id: None,
                visibility: None,
                season_id: Some(0),
                q: Some("シーズン #2".into()),
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(all_seasons_json["logs"].as_array().unwrap().len(), 1);
    assert_eq!(all_seasons_json["logs"][0]["season_id"], 2);
    let seasons: Vec<i64> = all_seasons_json["available_seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert!(seasons.contains(&1) && seasons.contains(&2));
}

#[tokio::test]
async fn admin_get_logs_enforces_search_rate_limit_before_db_queries() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.cache_admin_session(
        "adm_rl_pre_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_rl_pre_tok"));
    let addr: SocketAddr = "10.0.0.211:12345".parse().unwrap();

    for _ in 0..8 {
        let r = admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None,
                limit: Some(10),
                before_id: None,
                after_id: None,
                faction_id: None,
                visibility: None,
                season_id: None,
                q: Some("test".into()),
                order: None,
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    // DB プールをクローズしても、検索レートリミット超過時は DB 照会前に 429 が返る
    state.pool.close().await;
    let limited = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(10),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: None,
            q: Some("test".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn admin_get_logs_cross_season_union_and_allow_auto_paint_private_notification() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 3));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 複数シーズンのログを挿入
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 1, "u1", 10, "diplomacy", "S1開戦").with_target(20),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 1, "u1", 10, "territory", "S1塗抹"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 2, "u2", 30, "diplomacy", "S2被宣戦").with_target(10),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(3, 3, "u3", 10, "diplomacy", "S3停戦").with_target(40),
    ).await;

    state.cache_admin_session(
        "adm_cross_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_cross_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // season_id=0 + faction_id=10 + category=diplomacy でページネーション (DESC)
    let p1 = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: Some("diplomacy".into()),
                limit: Some(2),
                before_id: None,
                after_id: None,
                faction_id: Some(10),
                visibility: None,
                season_id: Some(0),
                q: None,
                order: Some("desc".into()),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(p1["has_more"], true);
    let p1_summaries: Vec<&str> = p1["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap())
        .collect();
    assert_eq!(p1_summaries, vec!["S3停戦", "S2被宣戦"]);
    let next_before = p1["next_before_id"].as_i64().unwrap();

    let p2 = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: Some("diplomacy".into()),
                limit: Some(2),
                before_id: Some(next_before),
                after_id: None,
                faction_id: Some(10),
                visibility: None,
                season_id: Some(0),
                q: None,
                order: Some("desc".into()),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(p2["has_more"], false);
    let p2_summaries: Vec<&str> = p2["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap())
        .collect();
    assert_eq!(p2_summaries, vec!["S1開戦"]);

    // allow_auto_paint のみ変更した際は broadcast_tx に載らず、自勢力メンバーにのみ faction_only: true が届く
    let leader = insert_test_user(&state.pool, "ap_lead", "tok_ap_lead").await;
    let member = insert_test_user(&state.pool, "ap_mem", "tok_ap_mem").await;
    let outsider = insert_test_user(&state.pool, "ap_out", "tok_ap_out").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ap_lead"),
            Json(CreateFactionPayload { name: "限定通知藩".into(), color_id: 9, x: Some(99), y: Some(9), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE leader_user_id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ap_mem"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(16);
    let (tx_o, mut rx_o) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_ap_lead".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_ap_mem".to_string(), tx_m);
    state.register_ws_user_sender(outsider, "tok_ap_out".to_string(), tx_o);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ap_lead"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    assert!(bcast_rx.try_recv().is_err(), "allow_auto_paint のみ変更では全体ブロードキャストしないべきです");
    assert!(rx_o.try_recv().is_err(), "部外者には通知されないべきです");
    let ev_l: serde_json::Value = serde_json::from_slice(&rx_l.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_l["type"], "faction_updated");
    assert_eq!(ev_l["faction_only"], true);

    let m_events: Vec<serde_json::Value> = std::iter::from_fn(|| rx_m.try_recv().ok())
        .map(|f| serde_json::from_slice(&f[1..]).unwrap())
        .collect();
    assert!(m_events.iter().any(|ev| ev["type"] == "faction_settings_updated"));
    assert!(m_events.iter().any(|ev| ev["type"] == "faction_updated" && ev["faction_only"] == true));
}

#[tokio::test]
async fn admin_grant_ap_add_preserves_over_cap_and_subtracts_negative_delta() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.ap_config.write().max_ap = 100;

    let u_over = insert_test_user(&state.pool, "u_over_add", "tok_oa").await;
    let u_norm = insert_test_user(&state.pool, "u_norm_add", "tok_na").await;
    sqlx::query("UPDATE users SET ap = 150 WHERE id = ?")
        .bind(u_over)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 40 WHERE id = ?")
        .bind(u_norm)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_add_over".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_add_over"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 個別 +10: 上限超過ユーザー(150)は減少しない
    let r1 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(u_over),
            amount: 10,
            mode: Some("add".into()),
            operation_id: None,
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_over)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 150);

    // 2) 個別 -10: 150 -> 140
    let r2 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(u_over),
            amount: -10,
            mode: Some("add".into()),
            operation_id: None,
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_over)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap2, 140);

    // 3) 全体 +10: 超過ユーザー(140)は維持、通常ユーザー(40)は50になる
    let r3 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: None,
            amount: 10,
            mode: Some("add".into()),
            operation_id: None,
        }),
    )
    .await;
    assert_eq!(r3.status(), StatusCode::OK);
    let ap3_over: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_over)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap3_norm: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_norm)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap3_over, 140);
    assert_eq!(ap3_norm, 50);

    // 4) 全体 -10: 140 -> 130, 50 -> 40
    let r4 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: None,
            amount: -10,
            mode: Some("add".into()),
            operation_id: None,
        }),
    )
    .await;
    assert_eq!(r4.status(), StatusCode::OK);
    let ap4_over: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_over)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap4_norm: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_norm)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap4_over, 130);
    assert_eq!(ap4_norm, 40);

    // 5) 指定値と実際の増減が異なるときも、応答・通知・ログは確定した増減を示す。
    let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(u_over, String::new(), sender.clone());
    state.register_ws_user_sender(u_norm, String::new(), sender);
    for (uid, amount, next, delta, summary) in [
        (u_over, 10, 130, 0, "変化なし"),
        (u_norm, -80, 0, -40, "AP調整 -40"),
        (u_norm, 95, 95, 95, "AP調整 +95"),
        (u_norm, 10, 100, 5, "AP調整 +5"),
    ] {
        let response = admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(uid),
                amount,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let event: serde_json::Value =
            serde_json::from_slice(&receiver.try_recv().unwrap()[1..]).unwrap();
        assert_eq!(event["type"], "ap_granted");
        assert_eq!(event["delta"], amount);
        for result in [body, event] {
            assert_eq!(result["applied_delta"], delta);
            assert_eq!(result["ap"], next);
        }
        let log: String = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE category = 'ap' AND user_id = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert!(log.contains(summary), "{log}");
    }
}

#[tokio::test]
async fn admin_grant_ap_operation_id_deduplicates_retries_and_rejects_mismatched_reuse() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid = insert_test_user(&state.pool, "idem_user", "tok_idem_user").await;
    sqlx::query("UPDATE users SET ap = 20 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    state
        .cache_admin_session("adm_idem".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_idem"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 初回 +10 AP (operation_id = "op-1"): 20 -> 30
    let r1 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(uid),
            amount: 10,
            mode: Some("add".into()),
            operation_id: Some("op-1".into()),
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let b1: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r1.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(b1["ap"], 30);
    assert_eq!(b1.get("replayed"), None);

    // 2) 同一 operation_id で再送: 二重加算されず確定結果 (ap=30, replayed=true) を返し、ログも増えない
    let r2 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(uid),
            amount: 10,
            mode: Some("add".into()),
            operation_id: Some("op-1".into()),
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
    let b2: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r2.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(b2["ap"], 30);
    assert_eq!(b2["applied_delta"], 10);
    assert_eq!(b2["replayed"], true);
    let ap_after_retry: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_retry, 30);
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE category = 'ap'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(log_cnt, 1);

    // 3) 同一 operation_id を異なる増減値で再利用すると 409 Conflict
    let r_conflict = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(uid),
            amount: 30,
            mode: Some("add".into()),
            operation_id: Some("op-1".into()),
        }),
    )
    .await;
    assert_eq!(r_conflict.status(), StatusCode::CONFLICT);

    // 4) 別の operation_id なら意図的な別操作として加算される: 30 -> 40
    let r3 = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(uid),
            amount: 10,
            mode: Some("add".into()),
            operation_id: Some("op-2".into()),
        }),
    )
    .await;
    assert_eq!(r3.status(), StatusCode::OK);
    let ap_final: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_final, 40);
}

#[tokio::test]
async fn admin_debug_list_accounts_includes_online_status_last_disconnected_and_role_sort() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "acc_leader", "tok_acc_l").await;
    let member = insert_test_user(&state.pool, "acc_member", "tok_acc_m").await;
    let vice = insert_test_user(&state.pool, "acc_vice", "tok_acc_v").await;
    let solo_never = insert_test_user(&state.pool, "acc_solo", "tok_acc_s").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_acc_l"),
        Json(CreateFactionPayload {
            name: "表示順テスト国".into(),
            color_id: 1,
            x: Some(99),
            y: Some(1),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '表示順テスト国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_acc_m"),
        Path(fid),
    )
    .await;
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_acc_v"),
        Path(fid),
    )
    .await;
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();

    // leader はオンライン（DB に古い切断時刻があっても null になる）
    // member はオフライン（DB=1000, pending=5000 -> 5000 が採用される）
    // vice はオフライン（DB=3000 -> 3000 が採用される）
    // solo_never はオフラインかつ未接続（null）
    sqlx::query("UPDATE users SET last_disconnected_at = 2000 WHERE id = ?")
        .bind(leader)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET last_disconnected_at = 1000 WHERE id = ?")
        .bind(member)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET last_disconnected_at = 3000 WHERE id = ?")
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();

    state.ws_user_counts.insert((state.map_generation.load(Ordering::Acquire), leader), 1);
    state.pending_last_disconnected.insert(
        member,
        (
            state.current_season_id(),
            state.map_generation.load(Ordering::Acquire),
            5000,
        ),
    );

    state.cache_admin_session(
        "adm_list_acc".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_list_acc"));

    let mut stale = adm_headers.clone();
    stale.insert("x-admin-session-id", "another-session".parse().unwrap());
    let rejected_read = resolve_admin(&state, &stale).await.unwrap_err();
    assert_eq!(rejected_read.status(), StatusCode::CONFLICT);
    let rejected = admin_debug_list_accounts(ConnectInfo(addr), State(state.clone()), stale).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);

    let resp = admin_debug_list_accounts(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["admin_id"], "admin");
    let expected = admin::admin_session_id(&extract_admin_token(&adm_headers).unwrap());
    assert_eq!(json["logout_id"], expected);
    adm_headers.insert("x-admin-session-id", expected.parse().unwrap());
    assert_eq!(resolve_admin(&state, &adm_headers).await.unwrap(), "admin");
    let accounts = json["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 4);

    // 同一勢力内で 勢力主 -> 副主 -> 一般メンバー の順に並び、無所属が末尾になる
    assert_eq!(accounts[0]["id"], leader);
    assert_eq!(accounts[0]["is_leader"], true);
    assert_eq!(accounts[0]["is_vice_leader"], false);
    assert_eq!(accounts[0]["is_online"], true);
    assert!(accounts[0]["last_disconnected_at"].is_null());

    assert_eq!(accounts[1]["id"], vice);
    assert_eq!(accounts[1]["is_leader"], false);
    assert_eq!(accounts[1]["is_vice_leader"], true);
    assert_eq!(accounts[1]["is_online"], false);
    assert_eq!(accounts[1]["last_disconnected_at"], 3000);

    assert_eq!(accounts[2]["id"], member);
    assert_eq!(accounts[2]["is_leader"], false);
    assert_eq!(accounts[2]["is_vice_leader"], false);
    assert_eq!(accounts[2]["is_online"], false);
    assert_eq!(accounts[2]["last_disconnected_at"], 5000);

    assert_eq!(accounts[3]["id"], solo_never);
    assert_eq!(accounts[3]["is_online"], false);
    assert!(accounts[3]["last_disconnected_at"].is_null());
}

#[tokio::test]
async fn admin_debug_seed_factions_skips_active_old_core_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    // 海(0)ベースで、有効な空き陸地1マス(10,10)と有効な旧中核跡2マス(11,10),(12,10)を用意
    let mut terrain = vec![0u8; 100 * 100];
    for x in 10..=12 {
        terrain[10 * 100 + x] = 1;
    }
    let mut board = Board::from_terrain(100, 100, &terrain);
    for x in [11usize, 12usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].old_core_faction = 99;
        board.cells[idx].set_old_core_ttl(6);
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.cache_admin_session(
        "adm_tok_seed_old_core".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let adm_headers = auth_headers("adm_tok_seed_old_core");
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 2勢力を生成: 通常の空き陸地 (10,10) には1勢力のみ配置され、旧中核跡 (11,10),(12,10) は保護される
    let resp1 = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(2),
            members_per_faction: Some(1),
            initial_ap: Some(10),
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp1.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body1["created_count"], 2);
    assert_eq!(body1["placed_cores"], 1);

    {
        let b = state.board.read();
        let c10 = b.cells[b.idx(10, 10)];
        assert_ne!(c10.faction_id, 0);
        assert!(c10.is_core());
        for x in [11usize, 12usize] {
            let c_old = b.cells[b.idx(x, 10)];
            assert_eq!(c_old.faction_id, 0);
            assert!(!c_old.is_core());
            assert_eq!(c_old.old_core_faction, 99);
            assert_eq!(c_old.old_core_ttl(), 6);
        }
    }

    // 全空き陸地が有効な旧中核跡のみの状態で追加生成すると placed_cores == 0 になること
    let resp2 = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(1),
            members_per_faction: Some(1),
            initial_ap: Some(10),
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp2.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body2["created_count"], 1);
    assert_eq!(body2["placed_cores"], 0);
}

#[tokio::test]
async fn apply_cleared_faction_board_clears_cell_encirclement_even_when_painter_is_zero() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let idx = board.idx(12, 12);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 1;
    board.cells[idx].layers = 1;
    board.cell_painters[idx] = 0; // painter == 0 の割譲/自動塗り相当セル
    board.cell_encirclement.insert(
        idx,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 4,
        },
    );
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let mut next_cell = state.board.read().cells[idx];
    next_cell.faction_id = 2;
    next_cell.color_id = 2;

    let start_ver = apply_cleared_faction_board_with_painters_in_memory(
        &state,
        &[(12, 12, next_cell)],
        &[0],
        &[],
        &[],
    );
    assert!(start_ver.is_some());
    let b = state.board.read();
    assert!(
        !b.cell_encirclement.contains_key(&idx),
        "painter == 0 の割譲・分離独立セルでも cell_encirclement が即時除去されるべきです"
    );
}

#[tokio::test]
async fn admin_debug_list_accounts_includes_client_meta_and_reverse_dns_validates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let admin_tok = "adm_tok_client_meta";
    let exp_unix = (Utc::now() + chrono::Duration::hours(1)).timestamp();
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)",
    )
    .bind(hash_session_token(admin_tok))
    .bind(Utc::now().to_rfc3339())
    .bind(exp_unix)
    .execute(&state.pool)
    .await
    .unwrap();

    // 新規登録時に registered_ip / last_ip / last_user_agent が保存される
    let reg_addr: SocketAddr = "203.0.113.10:12345".parse().unwrap();
    let mut reg_headers = HeaderMap::new();
    reg_headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Mozilla/5.0 (Windows NT 10.0) Chrome/131.0"),
    );
    let reg_resp = register(
        axum::http::Uri::default(),
        ConnectInfo(reg_addr),
        State(Arc::clone(&state)),
        reg_headers,
        Json(AuthPayload {
            username: "ip_meta_user".into(),
            password: "password1234".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::CREATED);

    // 別 IP でログインする直前に古い WS 未フラッシュ接続情報が残っていても、ログイン後に上書きされない
    let uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'ip_meta_user'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    state.record_user_client_meta(
        uid,
        state.current_season_id(),
        state.map_generation.load(Ordering::Acquire),
        "203.0.113.10".to_string(),
        Some("OldWSBrowser/1.0".to_string()),
    );

    // 別 IP でログインすると last_ip / last_user_agent のみ更新され registered_ip は維持される
    let login_addr: SocketAddr = "198.51.100.20:54321".parse().unwrap();
    let mut login_headers = HeaderMap::new();
    login_headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X) Safari/605.1"),
    );
    let login_resp = login(
        ConnectInfo(login_addr),
        State(Arc::clone(&state)),
        login_headers,
        Json(AuthPayload {
            username: "ip_meta_user".into(),
            password: "password1234".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 0);

    // キャッシュ済み逆引き結果があれば一覧にも反映される
    state.reverse_dns_cache.insert(
        "198.51.100.20".to_string(),
        (Some("host20.example.net".to_string()), std::time::Instant::now()),
    );

    let mut admin_hdrs = HeaderMap::new();
    admin_hdrs.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("seiryokuzu_admin_session={}", admin_tok)).unwrap(),
    );
    let list_resp = admin_debug_list_accounts(
        ConnectInfo("127.0.0.1:9999".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs.clone(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = axum::body::to_bytes(list_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    let acc = list_json["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["username"] == "ip_meta_user")
        .unwrap();
    assert_eq!(acc["registered_ip"], "203.0.113.10");
    assert_eq!(acc["last_ip"], "198.51.100.20");
    assert_eq!(
        acc["last_user_agent"],
        "Mozilla/5.0 (Macintosh; Intel Mac OS X) Safari/605.1"
    );
    assert_eq!(acc["last_remote_host"], "host20.example.net");
    assert!(acc["registered_remote_host"].is_null());
    assert!(acc["created_at"].as_str().is_some_and(|s| !s.is_empty()));

    // 未フラッシュの有効 IP がある状態で 127.0.0.1 からログインしても、未フラッシュ IP は消えずフラッシュで反映される
    state.record_user_client_meta(
        uid,
        state.current_season_id(),
        state.map_generation.load(Ordering::Acquire),
        "198.51.100.30".to_string(),
        Some("OldWSBrowser/2.0".to_string()),
    );
    let loopback_login_addr: SocketAddr = "127.0.0.1:54322".parse().unwrap();
    let mut loopback_login_headers = HeaderMap::new();
    loopback_login_headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("LocalLoginBrowser/1.0"),
    );
    let loopback_login_resp = login(
        ConnectInfo(loopback_login_addr),
        State(Arc::clone(&state)),
        loopback_login_headers,
        Json(AuthPayload {
            username: "ip_meta_user".into(),
            password: "password1234".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(loopback_login_resp.status(), StatusCode::OK);
    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 1);
    let (flushed_ip, flushed_ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(flushed_ip.as_deref(), Some("198.51.100.30"));
    assert_eq!(flushed_ua.as_deref(), Some("LocalLoginBrowser/1.0"));

    // /api/admin/dns/reverse: 未認証は 401
    let unauth_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9999".parse().unwrap()),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "127.0.0.1".to_string(),
        }),
    )
    .await;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 不正な IP は 400
    let bad_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9999".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs.clone(),
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "not-an-ip".to_string(),
        }),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // プライベート/ループバック IP は DNS 問い合わせをスキップし hostname: null を返す
    let priv_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9999".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs.clone(),
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "127.0.0.1".to_string(),
        }),
    )
    .await;
    assert_eq!(priv_resp.status(), StatusCode::OK);
    let priv_body = axum::body::to_bytes(priv_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let priv_json: serde_json::Value = serde_json::from_slice(&priv_body).unwrap();
    assert_eq!(priv_json["ip"], "127.0.0.1");
    assert!(priv_json["hostname"].is_null());
    assert_eq!(priv_json["cached"], false);

    // キャッシュ済み IP は即座に cached: true で返る
    let cached_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9999".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs.clone(),
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "198.51.100.20".to_string(),
        }),
    )
    .await;
    assert_eq!(cached_resp.status(), StatusCode::OK);
    let cached_body = axum::body::to_bytes(cached_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let cached_json: serde_json::Value = serde_json::from_slice(&cached_body).unwrap();
    assert_eq!(cached_json["ip"], "198.51.100.20");
    assert_eq!(cached_json["hostname"], "host20.example.net");
    assert_eq!(cached_json["cached"], true);

    // 確認済みホスト名なしキャッシュは 200 OK (hostname: null, cached: true) で返る
    state
        .reverse_dns_cache
        .insert("198.51.100.21".to_string(), (None, std::time::Instant::now()));
    let no_ptr_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9998".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs.clone(),
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "198.51.100.21".to_string(),
        }),
    )
    .await;
    assert_eq!(no_ptr_resp.status(), StatusCode::OK);
    let no_ptr_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(no_ptr_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert!(no_ptr_json["hostname"].is_null());
    assert_eq!(no_ptr_json["cached"], true);

    // セマフォ閉鎖（待機失敗・一時失敗）は 503 Service Unavailable となりキャッシュされない
    state.reverse_dns_sem.close();
    let temp_fail_resp = admin_reverse_dns(
        ConnectInfo("127.0.0.1:9997".parse().unwrap()),
        State(Arc::clone(&state)),
        admin_hdrs,
        axum::extract::Query(AdminReverseDnsQuery {
            ip: "8.8.8.8".to_string(),
        }),
    )
    .await;
    assert_eq!(temp_fail_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        state.get_cached_reverse_dns("8.8.8.8").is_none(),
        "一時失敗は逆引きキャッシュへ記録してはいけません"
    );
}

#[tokio::test]
async fn admin_debug_list_accounts_stays_consistent_with_pending_client_meta_flush() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let uid = insert_test_user(&state.pool, "flush_sync_u", "tok_flush_sync").await;

    sqlx::query("UPDATE users SET last_ip = '203.0.113.1', last_user_agent = 'OldBrowser/1.0' WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    state.record_user_client_meta(
        uid,
        state.current_season_id(),
        state.map_generation.load(Ordering::Acquire),
        Some("203.0.113.99".into()),
        Some("NewBrowser/2.0".into()),
    );

    // flush 側の書き込みロック保持中は管理一覧の読み取りが待機し、コミット＋保留削除直後に最新 DB 値を読むこと
    let write_guard = state.client_meta_flush_lock.write().await;
    let st_reader = Arc::clone(&state);
    let read_task = tokio::spawn(async move {
        crate::api::admin_debug::build_admin_debug_accounts(&st_reader).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!read_task.is_finished(), "定期保存中は管理一覧読み取りが待機すべきです");

    // 定期保存のコミットと pending 削除を模擬してからロック解放
    sqlx::query("UPDATE users SET last_ip = '203.0.113.99', last_user_agent = 'NewBrowser/2.0' WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();
    state.pending_client_meta.remove(&uid);
    drop(write_guard);

    let accounts = read_task.await.unwrap().expect("管理一覧取得が成功すべきです");
    let acc = accounts.iter().find(|a| a.id == uid).unwrap();
    assert_eq!(acc.last_ip.as_deref(), Some("203.0.113.99"));
    assert_eq!(acc.last_user_agent.as_deref(), Some("NewBrowser/2.0"));
}

#[tokio::test]
async fn admin_online_stream_requires_auth_and_streams_realtime_updates() {
    use futures_util::StreamExt;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:41001".parse().unwrap();

    // 1. 未認証は 401 Unauthorized
    let unauth = admin_online_stream(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. 管理者セッションを用意して SSE 接続（初期オンラインユーザーを 1 名セット）
    let admin_token = "tok_admin_online_stream";
    let now_str = Utc::now().to_rfc3339();
    let exp_str = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))",
    )
    .bind(hash_session_token(admin_token))
    .bind(&now_str)
    .bind(&exp_str)
    .execute(&state.pool)
    .await
    .unwrap();
    let mut admin_headers = HeaderMap::new();
    admin_headers.insert(
        HeaderName::from_static("x-admin-token"),
        HeaderValue::from_static(admin_token),
    );
    state.ws_user_counts.insert((state.map_generation.load(Ordering::Acquire), 42), 1);

    let mut streams = Vec::new();
    for _ in 0..16 {
        let response = admin_online_stream(ConnectInfo(addr), State(state.clone()), admin_headers.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        streams.push(response);
    }
    let busy = admin_online_stream(ConnectInfo(addr), State(state.clone()), admin_headers).await;
    assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    let initial_pending = streams.pop().unwrap().into_body().into_data_stream();
    let mut update_pending = streams.pop().unwrap().into_body().into_data_stream();
    let resp = streams.pop().unwrap();
    drop(streams);
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    assert!(resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/event-stream")));
    assert_eq!(state.admin_stream_count.load(Ordering::Acquire), 3);

    let mut body_stream = resp.into_body().into_data_stream();

    // 初回イベントにオンライン中ユーザー [42] が含まれること
    let first_chunk = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        body_stream.next(),
    )
    .await
    .expect("初回 SSE イベント待機タイムアウト")
    .expect("初回チャンクが終了しました")
    .expect("初回チャンク読み取り失敗");
    let first_text = String::from_utf8_lossy(&first_chunk);
    assert!(first_text.contains(r#""logout_id":"#));
    assert!(first_text.contains("event: online_users"), "text={}", first_text);
    assert!(first_text.contains(r#""online_user_count":1"#), "text={}", first_text);
    assert!(first_text.contains(r#""online_user_ids":[42]"#), "text={}", first_text);

    // 3. online_users_watch 更新時に後続イベントがリアルタイム配信されること
    state.online_users_watch.send_replace(Arc::new(vec![7, 42]));
    let next_chunk = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        body_stream.next(),
    )
    .await
    .expect("更新 SSE イベント待機タイムアウト")
    .expect("更新チャンクが終了しました")
    .expect("更新チャンク読み取り失敗");
    let next_text = String::from_utf8_lossy(&next_chunk);
    assert!(next_text.contains("event: online_users"), "text={}", next_text);
    assert!(next_text.contains(r#""online_user_count":2"#), "text={}", next_text);
    assert!(next_text.contains(r#""online_user_ids":[7,42]"#), "text={}", next_text);

    update_pending.next().await.unwrap().unwrap();
    // 更新がなくても失効通知だけで終了し、未送信の初回・更新イベントも破棄する。
    sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
        .bind(hash_session_token(admin_token)).execute(&state.pool).await.unwrap();
    state.invalidate_admin_session(&hash_session_token(admin_token));
    let expired = tokio::time::timeout(std::time::Duration::from_secs(2), body_stream.next())
        .await.unwrap().unwrap().unwrap();
    assert!(String::from_utf8_lossy(&expired).contains("event: auth_expired"));
    state.online_users_watch.send_replace(Arc::new(vec![99]));
    for mut stream in [initial_pending, update_pending] {
        let chunk = stream.next().await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&chunk).contains("event: auth_expired"));
        assert!(stream.next().await.is_none());
    }
    assert!(body_stream.next().await.is_none());
    drop(body_stream);
    assert_eq!(state.admin_stream_count.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn admin_debug_seed_factions_idempotent_replay_and_no_password_persistence() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(11);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let mut cfg = test_config();
    cfg.dev_mode = true;
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12401".parse().unwrap();

    let exp = Utc::now().timestamp() + 3600;
    let tok_hash = hash_session_token("adm_seed_op_tok");
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(&tok_hash)
        .bind(crate::db::now_rfc3339())
        .bind(exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session("adm_seed_op_tok".into(), "admin".into(), exp).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_seed_op_tok"));

    let gen = state.current_entity_generation().await.unwrap();
    state.ap_config.write().max_ap = 1000;
    let eff_max_ap = state.effective_max_ap();

    // 許可枠を占有し、元要求が排他を取れない間に照会を完了する。
    let gate = state.argon2_semaphore.acquire_many(state.argon2_semaphore.available_permits() as u32).await.unwrap();
    let request = |lookup| admin_debug_seed_factions(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(4),
            members_per_faction: Some(1),
            initial_ap: Some(100),
            place_initial_core: Some(true),
            operation_id: Some("seed-cancel".into()),
            lookup_only: Some(lookup),
        }),
    );
    let late = request(false);
    tokio::pin!(late);
    tokio::select! {
        biased;
        _ = &mut late => panic!("元要求が先に終了"),
        miss = request(true) => assert_eq!(miss.status(), StatusCode::NOT_FOUND),
    }
    drop(gate);
    assert_eq!(late.await.status(), StatusCode::NOT_FOUND);

    // 初回生成（確定後の応答喪失を想定）
    let first = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(4),
            members_per_faction: Some(1),
            initial_ap: Some(100),
            place_initial_core: Some(true),
            operation_id: Some("seed-op-1".into()),
            lookup_only: Some(false),
        }),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let pw = first_json["generated_password"].as_str().unwrap().to_string();
    assert!(!pw.is_empty());

    let factions_after_first: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let users_after_first: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(factions_after_first, 4);
    assert_eq!(users_after_first, 4);

    // DBにパスワード平文が保存されていないこと
    let stored_json: String = sqlx::query_scalar(
        "SELECT response_json FROM admin_seed_factions_ops WHERE operation_id = 'seed-op-1'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(!stored_json.contains(&pw));
    assert!(!stored_json.contains("generated_password"));

    // 同じ操作IDで再照会 -> 二重作成されず replayed=true でパスワードを含まない
    state.game_rules.write().initial_core_quota = 0;
    state.ap_config.write().max_ap = 1100;
    let replay = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(4),
            members_per_faction: Some(1),
            initial_ap: Some(100),
            place_initial_core: Some(true),
            operation_id: Some("seed-op-1".into()),
            lookup_only: Some(true),
        }),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::OK);
    let replay_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(replay.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(replay_json["replayed"], true);
    assert!(replay_json.get("generated_password").is_none());
    assert_eq!(replay_json["created_count"], 4);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        4
    );

    assert_eq!(replay_json["placed_cores"], 4);
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM admin_seed_factions_ops WHERE response_json <> 'null'"
    ).fetch_one(&state.pool).await.unwrap(), 1);
}

#[tokio::test]
async fn admin_debug_seed_factions_enforces_max_users_per_season() {
    let addr: SocketAddr = "127.0.0.1:12402".parse().unwrap();

    for (max_users, faction_count, members, expected_status, expected_users) in [
        (4usize, 2usize, 2usize, StatusCode::OK, 4i64), // 上限ちょうど
        (3usize, 2usize, 2usize, StatusCode::SERVICE_UNAVAILABLE, 0i64), // 上限超過（全件ロールバック）
        (0usize, 2usize, 2usize, StatusCode::OK, 4i64), // 0 は無制限
    ] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(12);
        let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let mut cfg = test_config();
        cfg.dev_mode = true;
        cfg.max_users_per_season = max_users;
        let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
        *state.phase_override.write() = Some(SeasonPhase::Active);

        let exp = Utc::now().timestamp() + 3600;
        let tok_hash = hash_session_token("adm_seed_lim_tok");
        sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
            .bind(&tok_hash)
            .bind(crate::db::now_rfc3339())
            .bind(exp)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_admin_session("adm_seed_lim_tok".into(), "admin".into(), exp).await;
        let mut headers = HeaderMap::new();
        headers.insert("x-admin-token", HeaderValue::from_static("adm_seed_lim_tok"));

        let gen = state.current_entity_generation().await.unwrap();
        let eff_max_ap = state.effective_max_ap();
        let resp = admin_debug_seed_factions(
            ConnectInfo(addr),
            State(state.clone()),
            headers,
            Json(AdminSeedFactionsPayload {
                entity_generation: Some(gen),
                expected_max_ap: Some(eff_max_ap),
                faction_count: Some(faction_count),
                members_per_faction: Some(members),
                initial_ap: Some(eff_max_ap),
                place_initial_core: Some(true),
                operation_id: None,
                lookup_only: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), expected_status, "max_users={max_users}");
        let users_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(users_cnt, expected_users, "max_users={max_users}");
        let factions_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(
            factions_cnt,
            if expected_status == StatusCode::OK { faction_count as i64 } else { 0 },
            "max_users={max_users}"
        );
    }
}

#[tokio::test]
async fn admin_capture_timelapse_is_idempotent_by_operation_id_and_allows_distinct_ops() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12403".parse().unwrap();

    let exp = Utc::now().timestamp() + 3600;
    let tok_hash = hash_session_token("adm_tl_op_tok");
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(&tok_hash)
        .bind(crate::db::now_rfc3339())
        .bind(exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session("adm_tl_op_tok".into(), "admin".into(), exp).await;

    let gen = state.current_entity_generation().await.unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_tl_op_tok"));
    headers.insert("x-expected-entity-generation", HeaderValue::from_str(&gen).unwrap());
    headers.insert("x-idempotency-key", HeaderValue::from_static("tl-op-1"));

    // 1) 初回撮影
    let r1 = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), headers.clone()).await;
    assert_eq!(r1.status(), StatusCode::OK);
    let j1: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(r1.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(j1["replayed"], false);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );

    // 2) クールダウン中でも同じ操作IDの再試行は再撮影せず replayed=true を返す
    let r1_retry = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), headers.clone()).await;
    assert_eq!(r1_retry.status(), StatusCode::OK);
    let j1_retry: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(r1_retry.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(j1_retry["replayed"], true);
    assert_eq!(j1_retry["tick_number"], j1["tick_number"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );

    // 3) 別操作IDでクールダウン解除後は同一Tick内でも新規撮影される
    *state.timelapse_manual_cooldown.lock() = None;
    let mut h2 = headers;
    h2.insert("x-idempotency-key", HeaderValue::from_static("tl-op-2"));
    let r2 = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), h2).await;
    assert_eq!(r2.status(), StatusCode::OK);
    let j2: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(r2.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(j2["replayed"], false);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn admin_grant_ap_restarts_only_replay_recorded_operations_on_same_board() {
    let pool = init_memory_db().await.unwrap();
    let uid = insert_test_user(&pool, "restart_ap", "restart_token").await;
    let boot = || Arc::new(AppState::new(test_config(), pool.clone(),
        Board::from_terrain(50, 50, &[1u8; 2500]), MapGenParams::default_with_seed(1), 1));
    let first = boot();
    let gen = first.current_entity_generation().await.unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_restart"));
    let request = |state: Arc<AppState>, all: bool, key: &str| admin_debug_grant_ap(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state), headers.clone(),
        Json(AdminGrantApPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: all.then_some(first.effective_max_ap()),
            expected_user_count: all.then_some(1),
            user_id: (!all).then_some(uid),
            amount: if all { first.effective_max_ap() } else { 10 },
            mode: Some(if all { "set" } else { "add" }.into()),
            operation_id: Some(key.into()),
        }),
    );
    for (n, state) in [first.clone(), boot()].into_iter().enumerate() {
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.cache_admin_session("adm_restart".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
        for (all, key) in [(true, "all"), (false, "one")] {
            let res = request(state.clone(), all, key).await;
            assert_eq!(res.status(), StatusCode::OK);
            if n == 0 {
                sqlx::query("UPDATE users SET ap=12").execute(&pool).await.unwrap();
            } else {
                assert_eq!(sqlx::query_scalar::<_,i64>("SELECT ap FROM users").fetch_one(&pool).await.unwrap(), 12);
            }
        }
        if n == 1 {
            assert_eq!(request(state.clone(), false, "new").await.status(), StatusCode::CONFLICT);
            sqlx::query("INSERT OR REPLACE INTO game_settings(key,value,updated_at) VALUES ('entity_generation','8',CURRENT_TIMESTAMP)")
                .execute(&pool).await.unwrap();
            assert_eq!(request(state, true, "all").await.status(), StatusCode::CONFLICT);
        }
    }
}

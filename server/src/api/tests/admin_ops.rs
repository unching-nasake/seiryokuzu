use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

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
        Json(AdminImpersonatePayload { user_id: uid, entity_generation: None }),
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
        Json(AdminImpersonatePayload { user_id: 999_999, entity_generation: None }),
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
async fn admin_rename_and_delete_faction_emit_notification_fields() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "leader_ad", "tok_leader_ad").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_ad"),
            Json(CreateFactionPayload { name: "旧勢力名".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力名'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_rnd_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_rnd_tok"));
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 別名へ改名 -> renamed_by_admin: true, old_name, name が含まれる
    let cur_gen = state.current_entity_generation().await.unwrap();
    let cur_season = state.current_season_id();
    assert_eq!(
        admin_rename_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Path(fid),
            Json(AdminRenameFactionPayload {
                name: "新勢力名".into(),
                expected_season_id: Some(cur_season),
                entity_generation: cur_gen.clone(),
                expected_name: Some("旧勢力名".into()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_ren = bcast_rx.try_recv().unwrap();
    let ev_ren: serde_json::Value = serde_json::from_slice(&f_ren[1..]).unwrap();
    assert_eq!(ev_ren["type"], "faction_updated");
    assert_eq!(ev_ren["faction_id"], fid);
    assert_eq!(ev_ren["name"], "新勢力名");
    assert_eq!(ev_ren["renamed_by_admin"], true);
    assert_eq!(ev_ren["old_name"], "旧勢力名");

    // 2) 同名で再適用 -> renamed_by_admin: false
    assert_eq!(
        admin_rename_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Path(fid),
            Json(AdminRenameFactionPayload {
                name: "新勢力名".into(),
                expected_season_id: Some(cur_season),
                entity_generation: cur_gen,
                expected_name: Some("新勢力名".into()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_same = bcast_rx.try_recv().unwrap();
    let ev_same: serde_json::Value = serde_json::from_slice(&f_same[1..]).unwrap();
    assert_eq!(ev_same["renamed_by_admin"], false);

    // 3) 勢力削除 -> faction_deleted に name が含まれる
    let del_payload = delete_faction_payload(&state, fid).await;
    assert_eq!(
        admin_delete_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(fid),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_del = bcast_rx.try_recv().unwrap();
    let ev_del: serde_json::Value = serde_json::from_slice(&f_del[1..]).unwrap();
    assert_eq!(ev_del["type"], "faction_deleted");
    assert_eq!(ev_del["faction_id"], fid);
    assert_eq!(ev_del["name"], "新勢力名");
}

#[tokio::test]
async fn admin_delete_user_notifies_deleted_user_and_faction_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "del_l", "tok_del_l").await;
    let member = insert_test_user(&state.pool, "del_m", "tok_del_m").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_del_l"),
        Json(CreateFactionPayload { name: "削除通知国".into(), color_id: 12, x: Some(99), y: Some(12), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '削除通知国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_del_m"),
        Path(fid),
    )
    .await;

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(8);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(leader, "tok_del_l".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_del_m".to_string(), tx_m);

    state.cache_admin_session(
        "adm_del_u".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_u"));

    let del_payload = delete_user_payload(&state, member).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(member),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let f_self = rx_m.try_recv().expect("削除本人へ再同期イベントが届くべきです");
    let ev_self: serde_json::Value = serde_json::from_slice(&f_self[1..]).unwrap();
    assert_eq!(ev_self["type"], "metadata_resync_required");

    let f_leader = rx_l.try_recv().expect("残存メンバーへ脱退通知が届くべきです");
    let ev_leader: serde_json::Value = serde_json::from_slice(&f_leader[1..]).unwrap();
    assert_eq!(ev_leader["type"], "faction_member_left");
    assert_eq!(ev_leader["faction_id"], fid);
    assert_eq!(ev_leader["faction_name"], "削除通知国");
    assert_eq!(ev_leader["user_id"], member);
    assert_eq!(ev_leader["username"], "del_m");
    let (notices, _) = crate::db::list_user_notifications(&state.pool, 1, leader, 30).await.unwrap();
    let departures: Vec<_> = notices.iter().filter(|n| n.title == "メンバー脱退").collect();
    assert_eq!(departures.len(), 1);
    assert_eq!(departures[0].message, "del_m が勢力「削除通知国」から脱退しました");
    assert!(!departures[0].read);
    let (removed, _) = crate::db::list_user_notifications(&state.pool, 1, member, 30).await.unwrap();
    assert!(removed.is_empty());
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
        (u_over, 10, 130, 0, "増減なし"),
        (u_norm, -80, 0, -40, "AP が -40 変更された"),
        (u_norm, 95, 95, 95, "AP が +95 変更された"),
        (u_norm, 10, 100, 5, "AP が +5 変更された"),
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
async fn admin_delete_and_recolor_faction_persist_chunks_in_same_tx() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 12,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(15, 15);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 5;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader_uid = insert_test_user(&state.pool, "del_leader", "tok_dl").await;
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, ?, 1, 1, 1, ?)")
        .bind(leader_uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(leader_uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(leader_uid)
        .execute(&state.pool)
        .await
        .unwrap();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_c2"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    // 1. 色変更直後に DB の chunks へ即反映されていること
    let color_resp = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dl"),
        Path(1),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: None,
            color_id: Some(12),
        }),
    )
    .await;
    assert_eq!(color_resp.status(), StatusCode::OK);
    assert!(state.board.read().dirty_chunk_ids().is_empty());
    let (reloaded1, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded1.cells[reloaded1.idx(15, 15)].color_id, 12);

    // 2. 勢力削除直後に DB の chunks が無所属に戻っており、各クールダウンもクリアされること
    state
        .faction_color_cooldown
        .insert(1, std::time::Instant::now());
    state
        .core_attack_alert_cooldown
        .insert((1, 2), std::time::Instant::now());
    state
        .core_attack_alert_cooldown
        .insert((2, 1), std::time::Instant::now());
    state
        .recolor_log_cooldown
        .insert((leader_uid, 1), std::time::Instant::now());

    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_c2"));
    let del_payload = delete_faction_payload(&state, 1).await;
    let del_resp = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(1),
        del_payload,
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(state.board.read().dirty_chunk_ids().is_empty());
    assert!(!state.faction_color_cooldown.contains_key(&1));
    assert!(!state.core_attack_alert_cooldown.contains_key(&(1, 2)));
    assert!(!state.core_attack_alert_cooldown.contains_key(&(2, 1)));
    assert!(!state.recolor_log_cooldown.contains_key(&(leader_uid, 1)));
    let (reloaded2, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded2.cells[reloaded2.idx(15, 15)].faction_id, 0);
}

#[tokio::test]
async fn admin_delete_faction_sends_metadata_resync_to_pending_applicants() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let now_str = Utc::now().to_rfc3339();

    let leader_uid: i64 = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('adm_del_leader', 'h', 10, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let applicant_uid: i64 = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('adm_del_applicant', 'h', 10, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '削除対象勢力', 5, ?, ?)",
    )
    .bind(leader_uid)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(leader_uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (1, ?, ?)")
        .bind(applicant_uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(applicant_uid, "tok_adm_del_app".to_string(), tx_app);
    state.cache_admin_session(
        "adm_del_fac_app".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_fac_app"));

    let del_payload = delete_faction_payload(&state, 1).await;
    let del_resp = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(1),
        del_payload,
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    let mut got_resync = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "metadata_resync_required" {
                got_resync = true;
            }
        }
    }
    assert!(
        got_resync,
        "管理者による勢力削除時にも加入申請中ユーザーへ metadata_resync_required が届くべきです"
    );
}

#[tokio::test]
async fn admin_db_backup_endpoints_validate_auth_memory_db_and_cooldown() {
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. :memory: DB では未認証 401、認証後は 400 Bad Request
    let mem_pool = init_memory_db().await.unwrap();
    let mem_state = Arc::new(AppState::new(
        test_config(),
        mem_pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let now = crate::db::now_rfc3339();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_bk_mem"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&mem_state.pool)
        .await
        .unwrap();
    let unauth = admin_list_db_backups(ConnectInfo(addr), State(mem_state.clone()), HeaderMap::new()).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let mut mem_headers = HeaderMap::new();
    mem_headers.insert("x-admin-token", HeaderValue::from_static("adm_bk_mem"));
    let mem_create = admin_create_db_backup(ConnectInfo(addr), State(mem_state.clone()), mem_headers).await;
    assert_eq!(mem_create.status(), StatusCode::BAD_REQUEST);

    // 2. ファイル DB では作成 200 -> 一覧取得 200 -> 連続実行 429
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_api_backup_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("game.db");
    let backup_dir = tmp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let file_pool = crate::db::init_db(&db_path).await.unwrap();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_bk_file"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&file_pool)
        .await
        .unwrap();
    let mut cfg = test_config();
    cfg.db_path = db_path;
    cfg.backup_dir = backup_dir;
    cfg.backup_keep_count = 3;
    let file_state = Arc::new(AppState::new(
        cfg,
        file_pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut file_headers = HeaderMap::new();
    file_headers.insert("x-admin-token", HeaderValue::from_static("adm_bk_file"));

    file_state.board.read().mark_chunk_dirty_ids(&[0]);
    sqlx::query("CREATE TRIGGER fail_backup BEFORE INSERT ON chunks BEGIN SELECT RAISE(FAIL, 'test'); END")
        .execute(&file_state.pool).await.unwrap();
    let failed = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(failed.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], "backup_pre_publish_failed");
    assert!(crate::db::list_backups(&file_state.config.backup_dir).unwrap().is_empty());
    sqlx::query("DROP TRIGGER fail_backup").execute(&file_state.pool).await.unwrap();

    let created_resp = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(created_resp.status(), StatusCode::OK);
    let created_body = axum::body::to_bytes(created_resp.into_body(), 1024 * 1024).await.unwrap();
    let created_json: serde_json::Value = serde_json::from_slice(&created_body).unwrap();
    assert_eq!(created_json["ok"], true);
    assert!(created_json["backup"]["filename"].as_str().is_some());
    if cfg!(unix) {
        assert_eq!(created_json["auto_prune_applied"], true);
        assert!(created_json["auto_prune_skipped_reason"].is_null());
        assert_eq!(created_json["manual_prune_required"], false);
    } else {
        assert_eq!(created_json["auto_prune_applied"], false);
        assert_eq!(created_json["manual_prune_required"], true);
        let skip_reason = created_json["auto_prune_skipped_reason"].as_str().unwrap_or("");
        assert!(
            skip_reason.contains("非Unix") && skip_reason.contains("手動"),
            "非Unix環境の作成応答に自動整理見送り理由と手動整理案内が含まれること: {}",
            skip_reason
        );
    }

    let list_resp = admin_list_db_backups(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = axum::body::to_bytes(list_resp.into_body(), 1024 * 1024).await.unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    assert_eq!(list_json["backups"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["keep_count"], 3);
    if cfg!(unix) {
        assert_eq!(list_json["auto_prune_enabled"], true);
        assert!(list_json["auto_prune_disabled_reason"].is_null());
        assert_eq!(list_json["manual_prune_required"], false);
    } else {
        assert_eq!(list_json["auto_prune_enabled"], false);
        assert_eq!(list_json["manual_prune_required"], true);
        let disabled_reason = list_json["auto_prune_disabled_reason"].as_str().unwrap_or("");
        assert!(
            disabled_reason.contains("非Unix") && disabled_reason.contains("手動"),
            "非Unix環境の一覧応答に保持上限が自動適用されない理由と手動整理案内が含まれること: {}",
            disabled_reason
        );
    }

    let second_resp = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(second_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = axum::body::to_bytes(second_resp.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"].as_str().unwrap().starts_with("DBバックアップの作成は30秒に1回までです"), "{error}");

    // 世代整理のみ再試行するエンドポイントは30秒コピー用クールダウン中でも新規コピーを増やさず整理だけ実行できる
    let owner_id = crate::db::load_backup_owner_id(&file_state.pool).await.unwrap().unwrap();
    let ns_tag = crate::db::backup_namespace_tag(&owner_id, &file_state.config.db_path);
    for i in 1..=3 {
        let old = file_state
            .config
            .backup_dir
            .join(format!("seiryokuzu_backup_{ns_tag}_2020010{i}_000000_000.db"));
        std::fs::write(&old, b"excess-old").unwrap();
    }
    let rotate_resp = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers.clone(),
    )
    .await;
    assert_eq!(rotate_resp.status(), StatusCode::OK);
    let rotate_body = axum::body::to_bytes(rotate_resp.into_body(), 1024 * 1024).await.unwrap();
    let rotate_json: serde_json::Value = serde_json::from_slice(&rotate_body).unwrap();
    assert_eq!(rotate_json["ok"], true);
    assert_eq!(rotate_json["deleted"], 1);
    let after_rotate = crate::db::list_backups_for_owner(
        &file_state.config.backup_dir,
        &file_state.config.db_path,
        &owner_id,
        None,
    )
    .unwrap();
    assert_eq!(after_rotate.len(), 3, "新規コピーを増やさず保持上限3件に整理されること");

    // 帰属未確認の旧形式（DB内IDだけのタグ・タグなし旧形式）は unverified_legacy_backups として別表示され、
    // 他環境の現行形式は混入せず、世代整理でも自動で移動・削除されないこと
    let legacy_owner_only = file_state
        .config
        .backup_dir
        .join(format!("seiryokuzu_backup_{owner_id}_20240101_000000_000.db"));
    let legacy_untagged = file_state
        .config
        .backup_dir
        .join("seiryokuzu_backup_20230101_000000_000.db");
    let other_env_v2 = file_state
        .config
        .backup_dir
        .join("seiryokuzu_backup_deadbeefcafe_20250101_000000_000.db");
    std::fs::write(&legacy_owner_only, b"legacy-owner-tag").unwrap();
    std::fs::write(&legacy_untagged, b"legacy-untagged").unwrap();
    std::fs::write(&other_env_v2, b"other-env").unwrap();

    let list_with_legacy = admin_list_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers.clone(),
    )
    .await;
    assert_eq!(list_with_legacy.status(), StatusCode::OK);
    let legacy_body = axum::body::to_bytes(list_with_legacy.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let legacy_json: serde_json::Value = serde_json::from_slice(&legacy_body).unwrap();
    assert_eq!(legacy_json["backups"].as_array().unwrap().len(), 3);
    let unverified: Vec<&str> = legacy_json["unverified_legacy_backups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["filename"].as_str().unwrap())
        .collect();
    assert_eq!(unverified.len(), 2);
    assert!(unverified.contains(&format!("seiryokuzu_backup_{owner_id}_20240101_000000_000.db").as_str()));
    assert!(unverified.contains(&"seiryokuzu_backup_20230101_000000_000.db"));
    assert!(!unverified.contains(&"seiryokuzu_backup_deadbeefcafe_20250101_000000_000.db"));

    // 整理を実行しても帰属未確認の旧形式や他環境ファイルは自動で移動・削除されないこと
    let rotate_again = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers,
    )
    .await;
    assert_eq!(rotate_again.status(), StatusCode::OK);
    assert!(legacy_owner_only.exists(), "旧DB内IDタグ形式は自動削除されてはいけません");
    assert!(legacy_untagged.exists(), "タグなし旧形式は自動削除されてはいけません");
    assert!(other_env_v2.exists(), "他環境の現行バックアップは自動削除されてはいけません");

    // 保護情報の確定に失敗した場合は partial_reason=protection_commit_failed / can_retry_rotation=false を返し、
    // 整理のみの再試行を拒否してファイルも削除しないこと
    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_next_protected_commit_failure(&file_state.config.backup_dir, &ns_tag);
    let commit_fail_resp = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(commit_fail_resp.status(), StatusCode::OK);
    let commit_fail_body = axum::body::to_bytes(commit_fail_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let commit_fail_json: serde_json::Value = serde_json::from_slice(&commit_fail_body).unwrap();
    assert_eq!(commit_fail_json["partial"], true);
    assert_eq!(commit_fail_json["partial_reason"], "protection_commit_failed");
    assert_eq!(commit_fail_json["can_retry_rotation"], false);
    assert!(commit_fail_json["warning"].as_str().unwrap().contains("新規バックアップ"));
    let created_uncommitted = commit_fail_json["backup"]["filename"].as_str().unwrap().to_string();

    let blocked_rotate = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(blocked_rotate.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(file_state.config.backup_dir.join(&created_uncommitted).exists());

    // 保護記録の最終同期（リネーム後の同期）に失敗した場合も、可視の committed: が残って整理APIが通ってはいけない
    let old_extra = file_state
        .config
        .backup_dir
        .join(format!("seiryokuzu_backup_{ns_tag}_20190101_000000_000.db"));
    std::fs::write(&old_extra, b"keep-until-confirmed").unwrap();
    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_dir_sync_failure_on_nth_call(&file_state.config.backup_dir, 2);
    let sync_fail_resp = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(sync_fail_resp.status(), StatusCode::OK);
    let sync_fail_body = axum::body::to_bytes(sync_fail_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let sync_fail_json: serde_json::Value = serde_json::from_slice(&sync_fail_body).unwrap();
    assert_eq!(sync_fail_json["partial"], true);
    assert_eq!(sync_fail_json["partial_reason"], "protection_commit_failed");
    assert_eq!(sync_fail_json["can_retry_rotation"], false);
    assert!(old_extra.exists(), "最終同期失敗時は旧コピーを削除してはいけません");

    // 直後に手動整理 API や別プロセスの整理再試行を呼んでも、保護未確認のため削除されないこと
    // 先行10件の共通IP制限が、ここからの整理と公開後エラーの検証に干渉しないようにする。
    let addr = SocketAddr::from(([127, 0, 0, 2], addr.port()));
    let before_rotate = crate::db::list_backups(&file_state.config.backup_dir).unwrap();
    let rotate_after_sync_fail = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    let status = rotate_after_sync_fail.status();
    let body = axum::body::to_bytes(rotate_after_sync_fail.into_body(), 4096).await.unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{}", String::from_utf8_lossy(&body));
    // APIの500本文は汎用メッセージのため、同じ状態で整理処理の失敗理由も確認する。
    let reason = file_state.retry_db_backup_rotation().await.unwrap_err();
    assert!(reason.contains("未確定"), "{reason}");
    assert!(old_extra.exists());
    for backup in before_rotate {
        assert!(file_state.config.backup_dir.join(&backup.filename).is_file(), "{}", backup.filename);
    }
    let ext_rotate_err = crate::db::rotate_backups_with_committed_protection(
        &file_state.config.backup_dir,
        &file_state.config.db_path,
        &owner_id,
        None,
        1,
    )
    .unwrap_err();
    assert!(ext_rotate_err.contains("未確定"), "{ext_rotate_err}");
    assert!(old_extra.exists());

    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_next_post_publish_metadata_failure(&file_state.config.backup_dir);
    let failed = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(failed.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], "backup_post_publish_failed");
    assert!(error["error"].as_str().unwrap().contains("未確定"));
    assert!(old_extra.exists());

    file_state.pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn admin_rotate_db_backups_keeps_backup_lock_until_finished_after_request_timeout() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_rotate_cancel_{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("main.db");
    let backup_dir = tmp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();

    // 1) DB と初回バックアップを作成し、整理対象の余剰旧世代を配置する
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let created = crate::db::create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = crate::db::load_backup_owner_id(&pool)
        .await
        .unwrap()
        .unwrap();
    let ns_tag = crate::db::backup_namespace_tag(&owner_id, &db_path);
    let excess_old = backup_dir.join(format!("seiryokuzu_backup_{ns_tag}_20200101_000000_000.db"));
    std::fs::write(&excess_old, b"old-excess").unwrap();

    let mut cfg = test_config();
    cfg.db_path = db_path.clone();
    cfg.backup_dir = backup_dir.clone();
    cfg.backup_keep_count = 1;
    let state = Arc::new(AppState::new(
        cfg,
        pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let token = "adm_rotate_cancel";
    state
        .cache_admin_session(token.to_string(), "admin".to_string(), Utc::now().timestamp() + 3600)
        .await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let headers = auth_headers(token);

    // 2) 認証通過後に整理タスクが db_backup_lock を取得して一時停止したことをテスト用通知で決定的に同期する
    let entered_lock = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *state.backup_rotate_test_hook.lock() = Some(crate::state::BackupRotateTestHook {
        entered_lock: Arc::clone(&entered_lock),
        release: Arc::clone(&release),
    });

    let entered_wait = entered_lock.notified();
    tokio::pin!(entered_wait);
    let st_req = Arc::clone(&state);
    let hdr_req = headers.clone();
    let mut rotate_fut = Box::pin(async move {
        admin_rotate_db_backups(ConnectInfo(addr), State(st_req), hdr_req).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = &mut rotate_fut => panic!("整理停止中にハンドラが完了してはいけません"),
            _ = &mut entered_wait => {}
        }
    })
    .await
    .expect("認証通過後に整理タスクがロック取得地点へ到達するはずです");

    // 3) 整理が停止している状態でリクエストタイムアウトを模擬してハンドラ Future のみを中断・破棄する
    drop(rotate_fut);
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }

    // 中断後も整理処理が終わるまで db_backup_lock が保持され、次の作成・整理が並行できないこと
    assert!(
        state.db_backup_lock.try_lock().is_err(),
        "リクエスト中断後も整理処理完了まで db_backup_lock が保持されるべきです"
    );

    // 4) 整理タスクを再開させると、終了後にロックが解放されて余剰旧世代が削除される
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let _g = state.db_backup_lock.lock().await;
    })
    .await
    .expect("整理処理完了後に db_backup_lock が解放されるべきです");

    assert!(!excess_old.exists(), "余剰旧世代が削除されていること");
    assert!(backup_dir.join(&created.filename).exists(), "保護対象コピーは維持されること");

    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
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
async fn admin_delete_user_leader_transfers_to_vice_leader_first() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "del_v_leader", "tok_dvl_l").await;
    let member = insert_test_user(&state.pool, "del_v_member", "tok_dvl_m").await;
    let vice = insert_test_user(&state.pool, "del_v_vice", "tok_dvl_v").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_l"),
        Json(CreateFactionPayload {
            name: "副主継承国".into(),
            color_id: 4,
            x: Some(99),
            y: Some(4),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '副主継承国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_m"),
        Path(fid),
    )
    .await;
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_v"),
        Path(fid),
    )
    .await;
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-01T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(member)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1, joined_at = '2026-01-02T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(8);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(8);
    let (tx_v, mut rx_v) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(leader, "tok_dvl_l".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_dvl_m".to_string(), tx_m);
    state.register_ws_user_sender(vice, "tok_dvl_v".to_string(), tx_v);

    state.cache_admin_session(
        "adm_del_leader_v".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_leader_v"));

    let del_payload = delete_user_payload(&state, leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["new_leader_user_id"], vice);
    assert_eq!(json["new_leader_username"], "del_v_vice");

    // DB 上で副主が新勢力主に昇格し、権限が整理されていること
    let cur_leader: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cur_leader, vice);

    let is_vice: i64 = sqlx::query_scalar(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(vice)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(is_vice, 0);

    // 削除ユーザーは users から消えていること
    let deleted_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(deleted_cnt, 0);

    // 削除本人へ metadata_resync_required が届くこと
    let f_self = rx_l.try_recv().expect("削除本人へ再同期イベントが届くべきです");
    let ev_self: serde_json::Value = serde_json::from_slice(&f_self[1..]).unwrap();
    assert_eq!(ev_self["type"], "metadata_resync_required");

    // 残存メンバーへ faction_member_left と faction_leader_transferred が届くこと
    for (rx, label) in [(&mut rx_v, "副主"), (&mut rx_m, "一般メンバー")] {
        let mut got_left = false;
        let mut got_transfer = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if ev["type"] == "faction_member_left" && ev["user_id"] == leader {
                    got_left = true;
                }
                if ev["type"] == "faction_leader_transferred"
                    && ev["faction_id"] == fid
                    && ev["new_leader_user_id"] == vice
                {
                    got_transfer = true;
                }
            }
        }
        assert!(got_left, "{}へ faction_member_left が届くべきです", label);
        assert!(got_transfer, "{}へ faction_leader_transferred が届くべきです", label);
    }

    // 永続通知・行動ログの確認
    let (vice_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, vice, 20)
        .await
        .unwrap();
    assert!(vice_notifs.iter().any(|n| n.title == "勢力主就任"));
    let (member_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, member, 20)
        .await
        .unwrap();
    assert!(member_notifs.iter().any(|n| n.title == "勢力主交代"));
    for notices in [&vice_notifs, &member_notifs] {
        assert_eq!(notices.iter().filter(|n| n.title == "メンバー脱退"
            && n.message == "del_v_leader が勢力「副主継承国」から脱退しました" && !n.read).count(), 1);
    }

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "ユーザー「del_v_leader」（勢力「副主継承国」）を削除した"));
    assert!(summaries.iter().any(|s| s == "勢力「副主継承国」の新リーダーに就任した"));
}

#[tokio::test]
async fn admin_delete_user_leader_transfers_to_oldest_member_when_no_vice() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "del_o_leader", "tok_dol_l").await;
    let newer = insert_test_user(&state.pool, "del_o_newer", "tok_dol_n").await;
    let oldest = insert_test_user(&state.pool, "del_o_oldest", "tok_dol_o").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_l"),
        Json(CreateFactionPayload {
            name: "参加順継承国".into(),
            color_id: 5,
            x: Some(99),
            y: Some(5),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '参加順継承国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_n"),
        Path(fid),
    )
    .await;
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_o"),
        Path(fid),
    )
    .await;
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-05T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(newer)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-01T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(oldest)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_del_leader_o".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_leader_o"));

    let del_payload = delete_user_payload(&state, leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["new_leader_user_id"], oldest);
    assert_eq!(json["new_leader_username"], "del_o_oldest");

    let cur_leader: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cur_leader, oldest);
}

#[tokio::test]
async fn admin_delete_user_solo_leader_dissolves_faction_and_clears_board() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(params.width, params.width, &vec![1u8; params.width * params.width]);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let solo_leader = insert_test_user(&state.pool, "del_solo_l", "tok_dsl_l").await;
    let _other_leader = insert_test_user(&state.pool, "del_solo_other", "tok_dsl_o").await;
    let applicant = insert_test_user(&state.pool, "del_solo_app", "tok_dsl_a").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dsl_l"),
        Json(CreateFactionPayload {
            name: "ソロ解散国".into(),
            color_id: 6,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'ソロ解散国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dsl_o"),
        Json(CreateFactionPayload {
            name: "対戦相手国".into(),
            color_id: 7,
            x: Some(50),
            y: Some(50),
            expected_ap_cost: None,
        }),
    )
    .await;
    let other_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '対戦相手国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 領土・旧中核参照を追加設定
    {
        let mut b = state.board.write();
        let idx_norm = b.idx(11, 10);
        b.cells[idx_norm].faction_id = fid as u16;
        b.cells[idx_norm].color_id = 6;
        b.cells[idx_norm].layers = 2;

        let idx_old = b.idx(51, 50);
        b.cells[idx_old].faction_id = other_fid as u16;
        b.cells[idx_old].color_id = 7;
        b.cells[idx_old].layers = 1;
        b.cells[idx_old].old_core_faction = fid as u16;
        b.cells[idx_old].set_old_core_ttl(5);
    }

    // 戦争レコードと自勢力宛参加申請を作成
    let now_str = crate::db::now_rfc3339();
    let (wa, wb) = crate::db::war_pair(fid as u16, other_fid as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(wa)
        .bind(wb)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(fid)
        .bind(applicant)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(applicant, "tok_dsl_a".to_string(), tx_app);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    state.cache_admin_session(
        "adm_del_solo".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_solo"));

    let del_payload = delete_user_payload(&state, solo_leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(solo_leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["dissolved_faction_id"], fid);
    assert_eq!(json["dissolved_faction_name"], "ソロ解散国");
    assert_eq!(json["cleared_cells"], 3);

    // 勢力・外交・ユーザーが削除され、faction_history は保持されること
    let f_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f_cnt, 0);
    let hist_name: String = sqlx::query_scalar(
        "SELECT name FROM faction_history WHERE season_id = 1 AND faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(hist_name, "ソロ解散国");
    let war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1 AND (faction_a = ? OR faction_b = ?)",
    )
    .bind(fid)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_cnt, 0);
    let u_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(solo_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u_cnt, 0);

    // 盤面セル・旧中核参照がクリアされていること
    {
        let b = state.board.read();
        let c0 = b.cells[b.idx(10, 10)];
        assert_eq!(c0.faction_id, 0);
        assert_eq!(c0.layers, 0);
        assert!(!c0.is_core());
        let c1 = b.cells[b.idx(11, 10)];
        assert_eq!(c1.faction_id, 0);
        let c_old = b.cells[b.idx(51, 50)];
        assert_eq!(c_old.faction_id, other_fid as u16);
        assert_eq!(c_old.old_core_faction, 0);
        assert_eq!(c_old.old_core_ttl(), 0);
    }

    // チャンクも DB に永続化されていること
    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded.cells[reloaded.idx(10, 10)].faction_id, 0);
    assert_eq!(reloaded.cells[reloaded.idx(11, 10)].faction_id, 0);
    assert_eq!(reloaded.cells[reloaded.idx(51, 50)].old_core_faction, 0);

    // 申請者へ metadata_resync_required が届くこと
    let mut app_resync = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "metadata_resync_required" {
                app_resync = true;
            }
        }
    }
    assert!(app_resync, "解散勢力への申請者に metadata_resync_required が届くべきです");

    // faction_deleted ブロードキャストが届くこと
    let mut got_deleted_bcast = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_deleted"
                && ev["faction_id"] == fid
                && ev["reason"] == "admin_deleted"
            {
                got_deleted_bcast = true;
            }
        }
    }
    assert!(got_deleted_bcast, "faction_deleted がブロードキャストされるべきです");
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
async fn admin_merge_user_transfers_password_preserves_target_state_and_revokes_sessions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let old_pw = "old_secret_123";
    let new_pw = "new_secret_456";
    let old_hash = crate::auth::hash_password(old_pw).unwrap();
    let new_hash = crate::auth::hash_password(new_pw).unwrap();
    let now_str = crate::db::now_rfc3339();
    let exp_dt = Utc::now() + chrono::Duration::hours(24);
    let exp_unix = exp_dt.timestamp();

    let target_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES ('orig_alice', ?, 77, 0, 1, 75, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let source_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('recreated_alice', ?, 100, 0, ?)",
    )
    .bind(&new_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    sqlx::query(
        "INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, ?, ?), (?, ?, ?, ?)",
    )
    .bind(hash_session_token("tok_m_target"))
    .bind(target_uid)
    .bind(exp_unix)
    .bind(&now_str)
    .bind(hash_session_token("tok_m_source"))
    .bind(source_uid)
    .bind(exp_unix)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session("tok_m_target".into(), target_uid, exp_unix);
    state.cache_user_session("tok_m_source".into(), source_uid, exp_unix);

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m_target"),
        Json(CreateFactionPayload {
            name: "引き継ぎ検証国".into(),
            color_id: 3,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(target_uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(fid > 0);

    // target の盤面塗り記録・AP・Push 購読を準備
    {
        let mut b = state.board.write();
        let idx = b.idx(20, 20);
        b.cells[idx].faction_id = fid as u16;
        b.cells[idx].color_id = 3;
        b.cells[idx].layers = 2;
        b.set_painter_in_place(20, 20, target_uid as u32);
    }
    sqlx::query("UPDATE users SET ap = 64 WHERE id = ?")
        .bind(target_uid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (?, 'https://push.example/old', 'p', 'a', ?, ?)",
    )
    .bind(target_uid)
    .bind(&now_str)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_t, mut rx_t) = tokio::sync::mpsc::channel(8);
    let (tx_s, mut rx_s) = tokio::sync::mpsc::channel(8);
    let h_t = state.register_ws_user_sender_tracked(
        target_uid,
        "tok_m_target".into(),
        exp_unix,
        tx_t,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );
    let h_s = state.register_ws_user_sender_tracked(
        source_uid,
        "tok_m_source".into(),
        exp_unix,
        tx_s,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );

    state.cache_admin_session(
        "adm_merge_ok".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_ok"));

    let merge_payload = merge_user_payload(&state, target_uid, source_uid).await;
    let resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        merge_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["target_user_id"], target_uid);
    assert_eq!(json["target_username"], "orig_alice");
    assert_eq!(json["source_user_id"], source_uid);
    assert_eq!(json["source_username"], "recreated_alice");

    // source が削除され、target の全状態が維持されていること
    let src_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(source_uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(src_cnt, 0);

    let (uname, ap, cur_fid, ap_en, ap_pct): (String, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT username, ap, faction_id, auto_paint_enabled, auto_paint_pct FROM users WHERE id = ?",
    )
    .bind(target_uid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(uname, "orig_alice");
    assert_eq!(ap, 64);
    assert_eq!(cur_fid, fid);
    assert_eq!(ap_en, 1);
    assert_eq!(ap_pct, 75);

    let leader_id: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(leader_id, target_uid);
    assert_eq!(state.board.read().painter_at(20, 20), target_uid as u32);

    // 両者の旧セッション・target の旧 Push 購読が削除され、WS が失効していること
    let sess_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE user_id IN (?, ?)")
            .bind(target_uid)
            .bind(source_uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(sess_cnt, 0);
    let push_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions WHERE user_id = ?")
            .bind(target_uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(push_cnt, 0);
    assert!(h_t.revoked.load(std::sync::atomic::Ordering::Acquire));
    assert!(h_s.revoked.load(std::sync::atomic::Ordering::Acquire));
    assert!(rx_t.try_recv().is_ok());
    assert!(rx_s.try_recv().is_ok());
    assert!(state
        .resolve_active_user_session("tok_m_target")
        .await
        .is_none());
    assert!(state
        .resolve_active_user_session("tok_m_source")
        .await
        .is_none());

    // 旧パスワードではログインできず、元のユーザー名＋新パスワードでログインできること
    let old_login = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "orig_alice".into(),
            password: old_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);

    let new_login = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "orig_alice".into(),
            password: new_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(new_login.status(), StatusCode::OK);
    let login_bytes = axum::body::to_bytes(new_login.into_body(), usize::MAX)
        .await
        .unwrap();
    let login_json: serde_json::Value = serde_json::from_slice(&login_bytes).unwrap();
    assert_eq!(login_json["user"]["id"], target_uid);
    assert_eq!(login_json["user"]["username"], "orig_alice");
    assert_eq!(login_json["user"]["faction_id"], fid);
    let new_tok = sqlx::query_scalar::<_, String>(
        "SELECT token FROM sessions WHERE user_id = ? ORDER BY rowid DESC LIMIT 1",
    )
    .bind(target_uid)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 管理者監査ログには記録され、一般プレイヤーログ（本人含む）には表示されないこと
    let admin_logs_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("system".into()),
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("all".into()),
            season_id: None,
            q: Some("引き継ぎ統合".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_logs_resp.status(), StatusCode::OK);
    let admin_logs_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_logs_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let admin_logs = admin_logs_json["logs"].as_array().unwrap();
    assert_eq!(admin_logs.len(), 1);
    assert_eq!(admin_logs[0]["visibility"], LOG_VISIBILITY_ADMIN_ONLY);
    assert!(admin_logs[0]["summary"]
        .as_str()
        .unwrap()
        .contains("recreated_alice"));

    // visibility=faction（「勢力限定のみ」）には管理者限定ログが混入しないこと
    let admin_faction_vis_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("system".into()),
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("faction".into()),
            season_id: None,
            q: Some("引き継ぎ統合".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_faction_vis_resp.status(), StatusCode::OK);
    let admin_faction_vis_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_faction_vis_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(admin_faction_vis_json["logs"].as_array().unwrap().is_empty());

    // visibility=admin（「管理者限定のみ」）で引き継ぎ監査ログのみ取得できること
    let admin_only_vis_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("admin".into()),
            season_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_only_vis_resp.status(), StatusCode::OK);
    let admin_only_vis_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_only_vis_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let admin_only_logs = admin_only_vis_json["logs"].as_array().unwrap();
    assert_eq!(admin_only_logs.len(), 1);
    assert_eq!(admin_only_logs[0]["visibility"], LOG_VISIBILITY_ADMIN_ONLY);

    for scope in [None, Some("mine".to_string()), Some("faction".to_string())] {
        let player_logs_resp = get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(&new_tok),
            axum::extract::Query(LogsQuery {
                category: Some("system".into()),
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await;
        assert_eq!(player_logs_resp.status(), StatusCode::OK);
        let player_logs_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(player_logs_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            player_logs_json["logs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| !v["summary"].as_str().unwrap_or("").contains("引き継ぎ統合")),
            "管理者限定ログは一般プレイヤー向けAPIへ表示されないべきです"
        );
    }
}

#[tokio::test]
async fn admin_merge_user_rejects_invalid_and_affiliated_sources() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let target = insert_test_user(&state.pool, "rej_target", "tok_rt").await;
    let leader_src = insert_test_user(&state.pool, "rej_leader_src", "tok_rls").await;
    let member_src = insert_test_user(&state.pool, "rej_member_src", "tok_rms").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rls"),
        Json(CreateFactionPayload {
            name: "拒否検証国".into(),
            color_id: 5,
            x: Some(40),
            y: Some(40),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_src)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rms"),
        Path(fid),
    )
    .await;

    // 1) 未認証
    let unauth_payload = merge_user_payload(&state, target, member_src).await;
    let unauth = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        unauth_payload,
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    state.cache_admin_session(
        "adm_merge_rej".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_rej"));

    // 2) 無効ID・同一ID
    for (t, s) in [(0, member_src), (target, -1), (target, target)] {
        let bad_payload = merge_user_payload(&state, t, s).await;
        let bad = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            bad_payload,
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    // 3) 不在ユーザー
    for (t, s) in [(999999, member_src), (target, 999999)] {
        let nf_payload = merge_user_payload(&state, t, s).await;
        let nf = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            nf_payload,
        )
        .await;
        assert_eq!(nf.status(), StatusCode::NOT_FOUND);
    }

    // 4) source が勢力メンバー / 勢力主
    for aff_src in [member_src, leader_src] {
        let conf_payload = merge_user_payload(&state, target, aff_src).await;
        let conf = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            conf_payload,
        )
        .await;
        assert_eq!(conf.status(), StatusCode::CONFLICT);
    }

    // target の password_hash と両所属ユーザーが残存していること
    let t_hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(target)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(t_hash, "h");
    let remain_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id IN (?, ?)")
            .bind(member_src)
            .bind(leader_src)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remain_cnt, 2);
}

#[tokio::test]
async fn admin_merge_user_resets_login_rate_limit_for_target_username() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let old_hash = crate::auth::hash_password("old_pw_1234").unwrap();
    let new_pw = "new_pw_5678";
    let new_hash = crate::auth::hash_password(new_pw).unwrap();
    let now_str = crate::db::now_rfc3339();

    let target_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('Orig_Alice_RL', ?, 50, 0, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let source_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('New_Alice_RL', ?, 100, 0, ?)",
    )
    .bind(&new_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let _other_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('Other_Bob_RL', ?, 50, 0, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    // 引き継ぎ先（大文字混在）、別ユーザー、および末尾が一致する別名のログイン試行制限を枯渇させる
    for _ in 0..10 {
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|orig_alice_rl"));
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|other_bob_rl"));
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|prefix|orig_alice_rl"));
    }
    for _ in 0..20 {
        assert!(state.login_username_limiter.check_and_consume("orig_alice_rl"));
        assert!(state.login_username_limiter.check_and_consume("other_bob_rl"));
    }

    let limited_before = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Orig_Alice_RL".into(),
            password: "wrong".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(limited_before.status(), StatusCode::TOO_MANY_REQUESTS);

    state.cache_admin_session(
        "adm_merge_rl".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_rl"));

    let merge_payload = merge_user_payload(&state, target_uid, source_uid).await;
    let merge_resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        merge_payload,
    )
    .await;
    assert_eq!(merge_resp.status(), StatusCode::OK);

    // 引き継ぎ直後に新パスワードで即時ログインできること
    let ok_after = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Orig_Alice_RL".into(),
            password: new_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_after.status(), StatusCode::OK);

    // 他ユーザー名のログイン試行制限は維持されること
    let other_still_limited = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Other_Bob_RL".into(),
            password: "old_pw_1234".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(other_still_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        !state
            .login_account_limiter
            .check_and_consume("127.0.0.1|prefix|orig_alice_rl"),
        "似た末尾を持つ別名の試行制限枠は引き継ぎで解除されてはいけない"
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
async fn admin_create_db_backup_rejects_memory_db_and_enforces_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.db_path = std::path::PathBuf::from(":memory:");
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let now = crate::db::now_rfc3339();
    let exp_dt = chrono::Utc::now() + chrono::Duration::seconds(ADMIN_SESSION_TTL_SECS);
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("adm_bak_tok"))
    .bind("admin")
    .bind(&now)
    .bind(exp_dt.timestamp())
    .execute(&state.pool)
    .await
    .unwrap();

    let mut hdrs = HeaderMap::new();
    hdrs.insert("x-admin-token", HeaderValue::from_static("adm_bak_tok"));

    // :memory: DB は 400 Bad Request で拒否
    let resp_mem = admin_create_db_backup(ConnectInfo(addr), State(state.clone()), hdrs.clone()).await;
    assert_eq!(resp_mem.status(), StatusCode::BAD_REQUEST);

    // ファイル DB パスかつクールダウン中は 429 Too Many Requests で拒否
    let pool2 = init_memory_db().await.unwrap();
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg2 = test_config();
    cfg2.db_path = std::path::PathBuf::from("data/dummy_backup_test.db");
    let state2 = Arc::new(AppState::new(cfg2, pool2, board2, MapGenParams::default_with_seed(1), 1));
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("adm_bak_tok2"))
    .bind("admin")
    .bind(&now)
    .bind(exp_dt.timestamp())
    .execute(&state2.pool)
    .await
    .unwrap();
    *state2.db_backup_cooldown.lock() = Some(std::time::Instant::now());
    let mut hdrs2 = HeaderMap::new();
    hdrs2.insert("x-admin-token", HeaderValue::from_static("adm_bak_tok2"));
    let resp_cd = admin_create_db_backup(ConnectInfo(addr), State(state2), hdrs2).await;
    assert_eq!(resp_cd.status(), StatusCode::TOO_MANY_REQUESTS);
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
async fn explicit_backup_id_preserves_listing_when_legacy_id_is_unreadable() {
    let dir = std::env::temp_dir().join(format!("legacy_id_{}", rand::random::<u64>()));
    let mut cfg = test_config();
    cfg.db_path = dir.join("game.db");
    cfg.backup_dir = dir.join("backups");
    cfg.backup_instance_id = Some("abcdef123456".into());
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let pool = crate::db::init_db(&cfg.db_path).await.unwrap();
    let session = rand::random::<u64>().to_string();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch()+3600)")
        .bind(hash_session_token(&session))
        .bind(crate::db::now_rfc3339())
        .execute(&pool).await.unwrap();
    let owner = crate::db::ensure_backup_owner_id(&pool).await.unwrap();
    let tag = crate::db::backup_namespace_tag_for_deploy(
        &owner, cfg.backup_instance_id.as_deref().unwrap(), &cfg.db_path,
    );
    let current = format!("seiryokuzu_backup_{tag}_20260101_000000_000.db");
    let known = "seiryokuzu_backup_20250101_000000_000.db";
    let unknown = "seiryokuzu_backup_0123456789abcdef_20240101_000000_000.db";
    for name in [current.as_str(), known, unknown] {
        std::fs::write(cfg.backup_dir.join(name), b"backup").unwrap();
    }
    std::fs::write(dir.join(".seiryokuzu_deploy_id"), [0xff]).unwrap();
    let state = Arc::new(AppState::new(
        cfg, pool, Board::from_terrain(100, 100, &vec![1u8; 100 * 100]), MapGenParams::default_with_seed(1), 1,
    ));
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_str(&session).unwrap());
    let resp = admin_list_db_backups(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), headers,
    ).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["backups"].as_array().unwrap().len(), 1);
    assert_eq!(json["backups"][0]["filename"], current);
    assert_eq!(json["unverified_legacy_backups"].as_array().unwrap().len(), 1);
    assert_eq!(json["unverified_legacy_backups"][0]["filename"], known);
    assert!(json["legacy_warning"].as_str().unwrap().contains("16桁"));
    crate::db::rotate_backups_for_owner(
        &state.config.backup_dir, &state.config.db_path, &owner,
        state.config.backup_instance_id.as_deref(), 1, Some(&current),
    ).unwrap();
    assert!(state.config.backup_dir.join(unknown).exists());
    state.pool.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn admin_delete_and_merge_reject_stale_entity_generation_across_regenerate_and_restart() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool.clone(), board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let u1 = insert_test_user(&state.pool, "old_alice", "tok_oa").await;
    let u2 = insert_test_user(&state.pool, "old_bob", "tok_ob").await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_oa"),
        Json(CreateFactionPayload {
            name: "旧勢力".into(),
            color_id: 2,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    let old_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state
        .cache_admin_session("adm_gen_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_gen_tok"));

    // 一覧 API から取得した世代・勢力一覧を確認
    let list_resp = admin_debug_list_accounts(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let stale_gen = list_json["entity_generation"].as_str().unwrap().to_string();
    assert!(!stale_gen.is_empty());
    assert_eq!(list_json["factions"].as_array().unwrap().len(), 1);

    // 同一世代でも対象名不一致なら 409 で拒否されること
    let wrong_name_del = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(old_fid),
        Some(Json(AdminDeleteFactionPayload {
            entity_generation: stale_gen.clone(),
            expected_name: "別の勢力名".into(),
        })),
    )
    .await;
    assert_eq!(wrong_name_del.status(), StatusCode::CONFLICT);

    // マップ再生成を実行し、ID が再採番される状態を作る
    state
        .regenerate_map(MapGenParams::default_with_seed(2))
        .await
        .unwrap();

    // 再起動を模擬（新しい AppState を同じ DB 上に構築すると map_generation は 0 に戻るが、
    // boot_nonce と DB 永続の entity_generation により旧世代は識別される）
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let restarted = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        board2,
        MapGenParams::default_with_seed(2),
        1,
    ));
    *restarted.phase_override.write() = Some(SeasonPhase::Active);
    restarted
        .cache_admin_session("adm_gen_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;

    // 世代が異なる同名・同IDのテストデータを作成し、名前一致でも世代照合だけで拒否されることを独立に検証する
    let new_u1 = insert_test_user(&restarted.pool, "old_alice", "tok_na").await;
    let new_u2 = insert_test_user(&restarted.pool, "old_bob", "tok_nb").await;
    assert_eq!(new_u1, u1, "再生成後に同じ user_id が再採番される前提");
    assert_eq!(new_u2, u2);
    create_faction(
        ConnectInfo(addr),
        State(restarted.clone()),
        auth_headers("tok_na"),
        Json(CreateFactionPayload {
            name: "旧勢力".into(),
            color_id: 3,
            x: Some(25),
            y: Some(25),
            expected_ap_cost: None,
        }),
    )
    .await;
    let new_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力'")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    assert_eq!(new_fid, old_fid, "再生成後に同じ faction_id が再採番される前提");

    // 同名・同ID・同所属でも旧世代の勢力削除・ユーザー削除・引き継ぎがすべて世代不一致 (409) で拒否されること
    let stale_fac_del = admin_delete_faction(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Path(old_fid),
        Some(Json(AdminDeleteFactionPayload {
            entity_generation: stale_gen.clone(),
            expected_name: "旧勢力".into(),
        })),
    )
    .await;
    assert_eq!(stale_fac_del.status(), StatusCode::CONFLICT);
    let stale_fac_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_fac_del.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_fac_json["code"], "entity_generation_mismatch");

    let stale_user_del = admin_delete_user(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Path(u1),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: stale_gen.clone(),
            expected_username: "old_alice".into(),
            expected_faction_id: old_fid,
            expected_outcome: ExpectedUserDeleteOutcome::DissolveFaction,
        })),
    )
    .await;
    assert_eq!(stale_user_del.status(), StatusCode::CONFLICT);
    let stale_user_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_user_del.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_user_json["code"], "entity_generation_mismatch");

    let stale_merge = admin_merge_user(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Json(AdminMergeUserPayload {
            target_user_id: u1,
            source_user_id: u2,
            entity_generation: stale_gen,
            expected_target_username: "old_alice".into(),
            expected_source_username: "old_bob".into(),
        }),
    )
    .await;
    assert_eq!(stale_merge.status(), StatusCode::CONFLICT);
    let stale_merge_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_merge.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_merge_json["code"], "entity_generation_mismatch");

    // 新世代のユーザー・勢力がすべて無傷で残っていること
    let user_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    let fac_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    assert_eq!(user_cnt, 2);
    assert_eq!(fac_cnt, 1);
}

#[tokio::test]
async fn admin_delete_user_rejects_unexpected_dissolution_or_affiliation_change() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "guard_leader", "tok_gl").await;
    let member = insert_test_user(&state.pool, "guard_member", "tok_gm").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_gl"),
        Json(CreateFactionPayload {
            name: "解散防止検証国".into(),
            color_id: 4,
            x: Some(30),
            y: Some(30),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '解散防止検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_gm"),
        Path(fid),
    )
    .await;

    state
        .cache_admin_session("adm_out_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_out_tok"));
    let cur_gen = state.current_entity_generation().await.unwrap();

    // メンバーが脱退して勢力主だけになった（引き継ぎ確認後にソロ勢力化）
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_gm"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1) 引き継ぎ前提 (transfer_leader) のまま削除要求すると 409 で拒否され解散されないこと
    let rej_transfer = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(leader),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen.clone(),
            expected_username: "guard_leader".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::TransferLeader,
        })),
    )
    .await;
    assert_eq!(rej_transfer.status(), StatusCode::CONFLICT);
    let rej_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rej_transfer.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(rej_json["code"], "delete_outcome_dissolve_required");

    // 2) 脱退済みメンバーに対して旧所属 (fid) のまま削除要求しても 409 で拒否されること
    let rej_aff = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(member),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen.clone(),
            expected_username: "guard_member".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::UserOnly,
        })),
    )
    .await;
    assert_eq!(rej_aff.status(), StatusCode::CONFLICT);
    let rej_aff_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rej_aff.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(rej_aff_json["code"], "delete_outcome_mismatch");

    // 勢力と両ユーザーが無傷で残っていること
    let fac_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(fac_cnt, 1);

    // 3) 解散を明示確認 (dissolve_faction) して再送すれば成功すること
    let ok_dissolve = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen,
            expected_username: "guard_leader".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::DissolveFaction,
        })),
    )
    .await;
    assert_eq!(ok_dissolve.status(), StatusCode::OK);
    let fac_cnt_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(fac_cnt_after, 0);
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
async fn admin_rotate_db_backups_checks_session_header_and_reauthorizes_after_lock() {
    let dir = std::env::temp_dir().join(format!("rotate_auth_{}", rand::random::<u64>()));
    let mut cfg = test_config();
    cfg.db_path = dir.join("game.db");
    cfg.backup_dir = dir.join("backups");
    cfg.backup_keep_count = 1;
    cfg.backup_instance_id = Some("rotauth12345".into());
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let pool = crate::db::init_db(&cfg.db_path).await.unwrap();
    let owner = crate::db::ensure_backup_owner_id(&pool).await.unwrap();
    let tag = crate::db::backup_namespace_tag_for_deploy(
        &owner,
        cfg.backup_instance_id.as_deref().unwrap(),
        &cfg.db_path,
    );
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(
        cfg.clone(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 保持数(1)を超えるバックアップ世代ファイルを2つ作成
    let f1 = cfg
        .backup_dir
        .join(format!("seiryokuzu_backup_{tag}_20260101_000001_000.db"));
    let f2 = cfg
        .backup_dir
        .join(format!("seiryokuzu_backup_{tag}_20260101_000002_000.db"));
    std::fs::write(&f1, b"b1").unwrap();
    std::fs::write(&f2, b"b2").unwrap();

    let exp = Utc::now().timestamp() + 3600;
    for tok in ["adm_rot_a", "adm_rot_b"] {
        sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
            .bind(hash_session_token(tok))
            .bind(crate::db::now_rfc3339())
            .bind(exp)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_admin_session(tok.into(), "admin".into(), exp).await;
    }

    // 1) 画面セッション不一致 (X-Admin-Session-Id) は 409 で拒否されファイルは削除されない
    let mut mismatch_headers = HeaderMap::new();
    mismatch_headers.insert("x-admin-token", HeaderValue::from_static("adm_rot_b"));
    mismatch_headers.insert(
        "x-admin-session-id",
        HeaderValue::from_str(&admin::admin_session_id("adm_rot_a")).unwrap(),
    );
    let mismatch_resp = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(state.clone()),
        mismatch_headers,
    )
    .await;
    assert_eq!(mismatch_resp.status(), StatusCode::CONFLICT);
    let mismatch_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(mismatch_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(mismatch_json["code"], "admin_session_changed");
    assert!(f1.exists() && f2.exists());

    // 2) db_backup_lock 待ちの間にセッション失効したら、ロック取得後の再認可で 401 となり削除しない
    let mut ok_headers = HeaderMap::new();
    ok_headers.insert("x-admin-token", HeaderValue::from_static("adm_rot_a"));
    ok_headers.insert(
        "x-admin-session-id",
        HeaderValue::from_str(&admin::admin_session_id("adm_rot_a")).unwrap(),
    );
    let held_guard = state.db_backup_lock.lock().await;
    let st_rot = Arc::clone(&state);
    let rot_task = tokio::spawn(async move {
        admin_rotate_db_backups(ConnectInfo(addr), State(st_rot), ok_headers).await
    });

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.wait_for_admin_lock_waits(1),
    )
    .await
    .expect("バックアップ整理タスクがロック待ちに到達しませんでした");

    let tok_hash = hash_session_token("adm_rot_a");
    sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
        .bind(&tok_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    state.invalidate_admin_session(&tok_hash);
    drop(held_guard);

    let rot_resp = rot_task.await.unwrap();
    assert_eq!(rot_resp.status(), StatusCode::UNAUTHORIZED);
    assert!(f1.exists() && f2.exists(), "失効後の整理でバックアップが削除されてはいけません");

    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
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
            State(st_regen),
            hdr_regen,
            Json(AdminRegenerateMapPayload {
                entity_generation: None,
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

#[tokio::test]
async fn admin_tick_and_rename_reject_stale_board_generation_and_scope_idempotency() {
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
    let eff_max_ap = state.effective_max_ap();

    // 初回生成（確定後の応答喪失を想定）
    let first = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(2),
            members_per_faction: Some(2),
            initial_ap: Some(eff_max_ap),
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
    assert_eq!(factions_after_first, 2);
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
    let replay = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen.clone()),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(2),
            members_per_faction: Some(2),
            initial_ap: Some(eff_max_ap),
            place_initial_core: Some(true),
            operation_id: Some("seed-op-1".into()),
            lookup_only: Some(false),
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
    assert_eq!(replay_json["created_count"], 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        4
    );

    // 未実行の操作IDを lookup_only=true で照会 -> 404 で作成されない
    let miss = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        headers,
        Json(AdminSeedFactionsPayload {
            entity_generation: Some(gen),
            expected_max_ap: Some(eff_max_ap),
            faction_count: Some(1),
            members_per_faction: Some(1),
            initial_ap: Some(eff_max_ap),
            place_initial_core: Some(false),
            operation_id: Some("seed-op-missing".into()),
            lookup_only: Some(true),
        }),
    )
    .await;
    assert_eq!(miss.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        2
    );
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
